//! 每库轻量 SQLite 连接池：复用 1 条读写连接 + 至多 2 条只读连接，严格收敛页缓存内存。
//!
//! 设计动机：
//! - 此前每次 FFI 请求都重新 `Db::open` 并分配 64 MB `cache_size`，并发 4 路查询瞬间吃掉 256 MB 堆且频繁销毁重建 B-Tree 页缓存；
//! - 本连接池按规范化库路径缓存 1 条 RW 连接（16 MB `cache_size`）与至多 2 条 RO 连接（各 8 MB `cache_size`），总页缓存峰值 ≤ 32 MB；
//! - 在 `checkpoint_truncate`、`close_library` 与切库时必须先调用 [`evict`] 关闭全部池化句柄，确保无残留读事务阻塞 `PRAGMA wal_checkpoint(TRUNCATE)`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use crate::error::MiaoResult;

use super::conn::{Db, OpenMode};
use super::indexed_fs::normalize_path_key;

/// 池化读写连接页缓存上限（16 MB）。
pub const POOL_RW_CACHE_KB: i64 = 16_000;
/// 池化只读连接页缓存上限（8 MB）。
pub const POOL_RO_CACHE_KB: i64 = 8_000;
/// 溢出临时只读连接页缓存上限（4 MB，用完即关闭）。
pub const OVERFLOW_RO_CACHE_KB: i64 = 4_000;
/// 每个库最多保留的空闲只读连接数。
const MAX_IDLE_RO_CONNS: usize = 2;
/// `evict()` 等待在途 RO 连接归还关闭的最大安全兜底时长（防极端错误重入永久死锁）。
const EVICT_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

struct RoPoolState {
    idle: Vec<Db>,
    /// 当前正在执行中的全部 RO 借出数（含池槽位与溢出临时连接）。
    in_flight: usize,
    /// 当前被借出占用的池内 RO 槽位数（`idle.len() + checked_out_pooled <= MAX_IDLE_RO_CONNS`）。
    checked_out_pooled: usize,
    /// 已被 `evict` 驱逐：禁止新借出复用池槽位，也禁止归还至 `idle`。
    evicted: bool,
}

struct PoolEntry {
    db_path: PathBuf,
    rw: Mutex<Option<Db>>,
    ro: Mutex<RoPoolState>,
    ro_drained: Condvar,
}

impl PoolEntry {
    fn new(db_path: PathBuf) -> Self {
        Self {
            db_path,
            rw: Mutex::new(None),
            ro: Mutex::new(RoPoolState {
                idle: Vec::new(),
                in_flight: 0,
                checked_out_pooled: 0,
                evicted: false,
            }),
            ro_drained: Condvar::new(),
        }
    }

    fn is_evicted(&self) -> bool {
        self.ro.lock().evicted
    }

    fn close_all(&self) {
        let idle_ros = {
            let mut state = self.ro.lock();
            state.evicted = true;
            std::mem::take(&mut state.idle)
        };
        for db in idle_ros {
            let _ = db.close();
        }

        // 等待在途 RW 闭包结束并关闭句柄
        if let Some(db) = self.rw.lock().take() {
            let _ = db.close();
        }

        // 等待全部在途 RO 闭包完成并关闭句柄，防止 WAL checkpoint(TRUNCATE) 被残留读事务阻塞
        let deadline = Instant::now() + EVICT_DRAIN_TIMEOUT;
        let mut state = self.ro.lock();
        while state.in_flight > 0 {
            if Instant::now() >= deadline {
                break;
            }
            let _ = self.ro_drained.wait_until(&mut state, deadline);
        }
        let leftovers = std::mem::take(&mut state.idle);
        drop(state);
        for db in leftovers {
            let _ = db.close();
        }
    }

    fn shrink_idle(&self) {
        if let Some(guard) = self.rw.try_lock() {
            if let Some(db) = guard.as_ref() {
                db.shrink_memory();
            }
        }
        if let Some(guard) = self.ro.try_lock() {
            for db in guard.idle.iter() {
                db.shrink_memory();
            }
        }
    }
}

/// RAII 借出守护：保证无论 `Db::open` 失败还是用户闭包 panic，
/// 都在连接句柄实际关闭后正确扣减 `in_flight` 并唤醒等待中的 `evict()`。
struct RoLeaseGuard {
    entry: Arc<PoolEntry>,
    is_pooled: bool,
    active: bool,
}

impl RoLeaseGuard {
    fn release(mut self, db: Db) {
        let can_keep = self.is_pooled && ensure_clean_autocommit(&db);
        let to_close = {
            let mut state = self.entry.ro.lock();
            if can_keep && !state.evicted && state.idle.len() < MAX_IDLE_RO_CONNS {
                state.idle.push(db);
                state.in_flight = state.in_flight.saturating_sub(1);
                state.checked_out_pooled = state.checked_out_pooled.saturating_sub(1);
                if state.in_flight == 0 {
                    self.entry.ro_drained.notify_all();
                }
                None
            } else {
                // 延迟扣减 in_flight，直到锁外完成 db.close() 后再唤醒 evict()
                Some(db)
            }
        };

        if let Some(db) = to_close {
            let _ = db.close();
            let mut state = self.entry.ro.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
            if self.is_pooled {
                state.checked_out_pooled = state.checked_out_pooled.saturating_sub(1);
            }
            if state.in_flight == 0 {
                self.entry.ro_drained.notify_all();
            }
        }
        self.active = false;
    }
}

impl Drop for RoLeaseGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = self.entry.ro.lock();
        state.in_flight = state.in_flight.saturating_sub(1);
        if self.is_pooled {
            state.checked_out_pooled = state.checked_out_pooled.saturating_sub(1);
        }
        if state.in_flight == 0 {
            self.entry.ro_drained.notify_all();
        }
        self.active = false;
    }
}

fn pools() -> &'static Mutex<HashMap<String, Arc<PoolEntry>>> {
    static POOLS: OnceLock<Mutex<HashMap<String, Arc<PoolEntry>>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn entry_for(db_path: &Path) -> (String, Arc<PoolEntry>) {
    let key = normalize_path_key(db_path);
    let mut map = pools().lock();
    let entry = map
        .entry(key.clone())
        .or_insert_with(|| Arc::new(PoolEntry::new(db_path.to_path_buf())))
        .clone();
    (key, entry)
}

fn entry_still_registered(key: &str, entry: &Arc<PoolEntry>) -> bool {
    let map = pools().lock();
    map.get(key).is_some_and(|cur| Arc::ptr_eq(cur, entry))
}

fn ensure_clean_autocommit(db: &Db) -> bool {
    if db.conn().is_autocommit() {
        return true;
    }
    let _ = db.conn().execute_batch("ROLLBACK;");
    db.conn().is_autocommit()
}

/// 在池化只读连接上执行闭包。
///
/// 优先借用空闲 RO 连接（8 MB `cache_size`）；当并发活跃 RO 超过 `MAX_IDLE_RO_CONNS` (2) 路时，
/// 溢出请求打开 4 MB (`OVERFLOW_RO_CACHE_KB`) 临时只读连接，用完即关闭不入空闲池。
pub fn with_ro<T>(db_path: &Path, f: impl FnOnce(&Db) -> MiaoResult<T>) -> MiaoResult<T> {
    let (_key, entry) = entry_for(db_path);

    let (pooled_db, is_pooled) = {
        let mut state = entry.ro.lock();
        if let Some(d) = state.idle.pop() {
            state.in_flight += 1;
            state.checked_out_pooled += 1;
            (Some(d), true)
        } else if !state.evicted && state.checked_out_pooled < MAX_IDLE_RO_CONNS {
            state.in_flight += 1;
            state.checked_out_pooled += 1;
            (None, true)
        } else {
            state.in_flight += 1;
            (None, false)
        }
    };

    // 声明顺序至关重要：lease 先于 db，若 f(&db) panic，db 先 drop 关闭句柄，lease 再扣减 in_flight 并通知 evict()
    let lease = RoLeaseGuard {
        entry: Arc::clone(&entry),
        is_pooled,
        active: true,
    };

    let db = match pooled_db {
        Some(d) => d,
        None => {
            let cache_kb = if is_pooled {
                POOL_RO_CACHE_KB
            } else {
                OVERFLOW_RO_CACHE_KB
            };
            Db::open_with_cache_kb(&entry.db_path, OpenMode::ReadOnly, cache_kb)?
        }
    };

    let res = f(&db);
    lease.release(db);
    res
}

/// 在池化唯一读写连接上串行执行闭包（16 MB `cache_size`）。
pub fn with_rw<T>(db_path: &Path, f: impl FnOnce(&mut Db) -> MiaoResult<T>) -> MiaoResult<T> {
    let (key, entry) = entry_for(db_path);
    let mut slot = entry.rw.lock();
    if slot.is_none() {
        *slot = Some(Db::open_with_cache_kb(
            &entry.db_path,
            OpenMode::ReadWrite,
            POOL_RW_CACHE_KB,
        )?);
    }
    let db = slot.as_mut().expect("rw connection initialized");
    let res = f(db);

    let healthy = ensure_clean_autocommit(db);
    if !healthy || entry.is_evicted() || !entry_still_registered(&key, &entry) {
        if let Some(old) = slot.take() {
            let _ = old.close();
        }
    }
    res
}

/// 立即驱逐并关闭指定库的全部池化连接（切库、关库及 WAL checkpoint 前必须调用）。
pub fn evict(db_path: &Path) {
    crate::color::index::evict(db_path);
    let key = normalize_path_key(db_path);
    let removed = pools().lock().remove(&key);
    if let Some(entry) = removed {
        entry.close_all();
    }
}

/// 关闭全部已缓存的数据库连接。
pub fn evict_all() {
    crate::color::index::evict_all();
    let entries: Vec<Arc<PoolEntry>> = pools().lock().drain().map(|(_, e)| e).collect();
    for entry in entries {
        entry.close_all();
    }
}

/// 对所有空闲池化连接执行 `PRAGMA shrink_memory`，主动向 OS 归还 SQLite 页缓存。
pub fn shrink_all() {
    let entries: Vec<Arc<PoolEntry>> = pools().lock().values().cloned().collect();
    for entry in entries {
        entry.shrink_idle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn pool_reuses_connections_and_evicts_cleanly() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("pool_test.db");

        with_rw(&db_path, |db| {
            assert_eq!(db.pragma_i64("cache_size")?, -POOL_RW_CACHE_KB);
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();

        with_ro(&db_path, |db| {
            assert_eq!(db.pragma_i64("cache_size")?, -POOL_RO_CACHE_KB);
            let cnt: i64 = db
                .conn()
                .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
                .unwrap();
            assert_eq!(cnt, 0);
            Ok(())
        })
        .unwrap();

        shrink_all();
        evict(&db_path);
    }

    #[test]
    fn pool_overflow_ro_uses_smaller_cache_when_pooled_slots_busy() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("overflow_test.db");

        with_rw(&db_path, |db| {
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();

        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let p = db_path.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                with_ro(&p, |db| {
                    // 3 个并发读同时到达屏障：前 2 路占满池槽位 (8 MB)，第 3 路触发溢出 (4 MB)
                    b.wait();
                    db.pragma_i64("cache_size")
                })
                .unwrap()
            }));
        }

        let mut sizes: Vec<i64> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        sizes.sort();
        assert_eq!(
            sizes,
            vec![-POOL_RO_CACHE_KB, -POOL_RO_CACHE_KB, -OVERFLOW_RO_CACHE_KB],
            "并发 3 路 RO 时必须有 2 路走池规格 8MB、第 3 路走溢出规格 4MB，实际: {sizes:?}"
        );
        evict(&db_path);
    }

    #[test]
    fn pool_evict_waits_for_inflight_ro_before_returning() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("evict_wait.db");

        with_rw(&db_path, |db| {
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();

        let entered = Arc::new(std::sync::Barrier::new(2));
        let reader_finished = Arc::new(AtomicBool::new(false));
        let p = db_path.clone();
        let b = Arc::clone(&entered);
        let done = Arc::clone(&reader_finished);

        let reader = std::thread::spawn(move || {
            with_ro(&p, |db| {
                b.wait();
                std::thread::sleep(Duration::from_millis(120));
                let _: i64 = db
                    .conn()
                    .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
                    .unwrap();
                done.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        });

        // 等读线程进入 with_ro 持有连接后再发起 evict
        entered.wait();
        evict(&db_path);
        assert!(
            reader_finished.load(Ordering::SeqCst),
            "evict() 必须等待在途 RO 闭包完成并关闭句柄后才返回"
        );
        reader.join().unwrap();
    }
}
