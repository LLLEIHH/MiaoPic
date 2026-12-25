//! 每库轻量 SQLite 连接池：复用 1 条读写连接（16 MB）+ 至多 2 条只读连接（各 8 MB），
//! 溢出读使用 4 MB 临时连接；支持每库维护闸门确保 `evict` / `wal_checkpoint(TRUNCATE)` 独占无阻塞。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, RwLock};

use crate::error::MiaoResult;

use super::conn::{Db, OpenMode};
use super::util::normalize_path_key;

/// 池化读写连接页缓存上限（16 MB）。
pub const POOL_RW_CACHE_KB: i64 = 16_000;
/// 池化只读连接页缓存上限（8 MB）。
pub const POOL_RO_CACHE_KB: i64 = 8_000;
/// 溢出临时只读连接页缓存上限（4 MB，用完即关闭）。
pub const OVERFLOW_RO_CACHE_KB: i64 = 4_000;
const MAX_IDLE_RO_CONNS: usize = 2;
/// `evict()` 等待在途 RO 连接归还关闭的最大安全兜底时长。
const EVICT_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

struct RoPoolState {
    idle: Vec<Db>,
    in_flight: usize,
    checked_out_pooled: usize,
    evicted: bool,
}

impl RoPoolState {
    fn finish_lease(&mut self, is_pooled: bool, drained: &Condvar) {
        self.in_flight = self.in_flight.saturating_sub(1);
        if is_pooled {
            self.checked_out_pooled = self.checked_out_pooled.saturating_sub(1);
        }
        if self.in_flight == 0 {
            drained.notify_all();
        }
    }
}

/// 全局单调写代数分配器（从 1 开始，确保驱逐重建后不会与旧缓存键碰撞）。
static NEXT_WRITE_GEN: AtomicU64 = AtomicU64::new(1);

struct PoolEntry {
    db_path: PathBuf,
    rw: Mutex<Option<Db>>,
    ro: Mutex<RoPoolState>,
    ro_drained: Condvar,
    write_gen: AtomicU64,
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
            write_gen: AtomicU64::new(NEXT_WRITE_GEN.fetch_add(1, Ordering::Relaxed)),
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
        if let Some(db) = self.rw.lock().take() {
            let _ = db.close();
        }

        // 等待全部在途 RO 闭包完成并关闭句柄，防止 WAL checkpoint(TRUNCATE) 被残留读事务阻塞
        let deadline = Instant::now() + EVICT_DRAIN_TIMEOUT;
        let mut state = self.ro.lock();
        while state.in_flight > 0 && Instant::now() < deadline {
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
            for db in &guard.idle {
                db.shrink_memory();
            }
        }
    }
}

/// RAII 借出守护：无论失败或 panic，均在连接实际关闭后再扣减 `in_flight` 并唤醒 `evict()`。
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
                state.finish_lease(true, &self.entry.ro_drained);
                None
            } else {
                Some(db)
            }
        };
        // 延迟扣减 in_flight，直到锁外完成 db.close() 后再唤醒 evict()
        if let Some(db) = to_close {
            let _ = db.close();
            self.entry.ro.lock().finish_lease(self.is_pooled, &self.entry.ro_drained);
        }
        self.active = false;
    }
}

impl Drop for RoLeaseGuard {
    fn drop(&mut self) {
        if self.active {
            self.entry.ro.lock().finish_lease(self.is_pooled, &self.entry.ro_drained);
            self.active = false;
        }
    }
}

fn pools() -> &'static Mutex<HashMap<String, Arc<PoolEntry>>> {
    static POOLS: OnceLock<Mutex<HashMap<String, Arc<PoolEntry>>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn gates() -> &'static Mutex<HashMap<String, Arc<RwLock<()>>>> {
    static GATES: OnceLock<Mutex<HashMap<String, Arc<RwLock<()>>>>> = OnceLock::new();
    GATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 每库维护闸门：常规读写持共享 `read_recursive`，维护/驱逐持独占 `write`。
fn maint_lock_for(key: &str) -> Arc<RwLock<()>> {
    gates()
        .lock()
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(RwLock::new(())))
        .clone()
}

/// 在已释放 `RwLockWriteGuard` 后回收不再被任何池条目或其它调用方引用的 `GATES` 键。
fn prune_unused_gate(key: &str, gate: Arc<RwLock<()>>) {
    let mut gmap = gates().lock();
    let in_pool = pools().lock().contains_key(key);
    if !in_pool
        && gmap
            .get(key)
            .is_some_and(|cur| Arc::ptr_eq(cur, &gate) && Arc::strong_count(cur) == 2)
    {
        gmap.remove(key);
    }
}

/// RAII 读写槽守卫：闭包 panic 或残留未提交事务时强制回滚并丢弃脏连接。
struct RwSlotGuard<'a> {
    slot: &'a mut Option<Db>,
    key: &'a str,
    entry: &'a Arc<PoolEntry>,
}

impl Drop for RwSlotGuard<'_> {
    fn drop(&mut self) {
        let should_drop = self.slot.as_ref().is_some_and(|db| {
            !ensure_clean_autocommit(db)
                || std::thread::panicking()
                || self.entry.is_evicted()
                || !entry_still_registered(self.key, self.entry)
        });
        if should_drop {
            if let Some(old) = self.slot.take() {
                let _ = old.close();
            }
        }
    }
}

fn entry_for(db_path: &Path) -> Arc<PoolEntry> {
    let key = normalize_path_key(db_path);
    pools()
        .lock()
        .entry(key)
        .or_insert_with(|| Arc::new(PoolEntry::new(db_path.to_path_buf())))
        .clone()
}

fn entry_still_registered(key: &str, entry: &Arc<PoolEntry>) -> bool {
    pools().lock().get(key).is_some_and(|cur| Arc::ptr_eq(cur, entry))
}

fn ensure_clean_autocommit(db: &Db) -> bool {
    if db.conn().is_autocommit() {
        return true;
    }
    let _ = db.conn().execute_batch("ROLLBACK;");
    db.conn().is_autocommit()
}

/// 在池化只读连接上执行闭包（池满 2 路时自动开 4 MB 溢出只读连接，用完即关闭）。
pub fn with_ro<T>(db_path: &Path, f: impl FnOnce(&Db) -> MiaoResult<T>) -> MiaoResult<T> {
    let gate = maint_lock_for(&normalize_path_key(db_path));
    let _maint = gate.read_recursive();

    let (entry, pooled_db, is_pooled) = loop {
        let entry = entry_for(db_path);
        let mut state = entry.ro.lock();
        if state.evicted {
            continue;
        }
        state.in_flight += 1;
        let (db_opt, pooled) = if let Some(d) = state.idle.pop() {
            state.checked_out_pooled += 1;
            (Some(d), true)
        } else if state.checked_out_pooled < MAX_IDLE_RO_CONNS {
            state.checked_out_pooled += 1;
            (None, true)
        } else {
            (None, false)
        };
        drop(state);
        break (entry, db_opt, pooled);
    };

    // 声明顺序至关重要：lease 先于 db，panic 展开时 db 先 drop 关闭句柄，lease 再扣减 in_flight 通知 evict()
    let lease = RoLeaseGuard { entry: Arc::clone(&entry), is_pooled, active: true };
    let db = match pooled_db {
        Some(d) => d,
        None => {
            let cache_kb = if is_pooled { POOL_RO_CACHE_KB } else { OVERFLOW_RO_CACHE_KB };
            Db::open_with_cache_kb(&entry.db_path, OpenMode::ReadOnly, cache_kb)?
        }
    };

    let res = f(&db);
    lease.release(db);
    res
}

/// 在池化唯一读写连接上串行执行闭包（16 MB `cache_size`）。
pub fn with_rw<T>(db_path: &Path, f: impl FnOnce(&mut Db) -> MiaoResult<T>) -> MiaoResult<T> {
    let key = normalize_path_key(db_path);
    let gate = maint_lock_for(&key);
    let _maint = gate.read_recursive();

    loop {
        let entry = entry_for(db_path);
        if entry.is_evicted() {
            continue;
        }
        let mut slot = entry.rw.lock();
        if slot.is_none() {
            *slot = Some(Db::open_with_cache_kb(&entry.db_path, OpenMode::ReadWrite, POOL_RW_CACHE_KB)?);
        }
        let guard = RwSlotGuard { slot: &mut slot, key: &key, entry: &entry };
        // 写前/写后双推进（seqlock 语义）：消除 SQLite 提交与代数递增之间的竞态窗口，确保只读快照线性一致
        entry
            .write_gen
            .store(NEXT_WRITE_GEN.fetch_add(1, Ordering::Relaxed), Ordering::Release);
        let res = f(guard.slot.as_mut().expect("rw connection initialized"));
        entry
            .write_gen
            .store(NEXT_WRITE_GEN.fetch_add(1, Ordering::Relaxed), Ordering::Release);
        return res;
    }
}

/// 返回指定数据库在当前连接池中的单调写代数；未在池中或已驱逐时返回 `0`。
pub fn db_write_gen(db_path: &Path) -> u64 {
    let key = normalize_path_key(db_path);
    pools()
        .lock()
        .get(&key)
        .map(|e| e.write_gen.load(Ordering::Acquire))
        .unwrap_or(0)
}

/// 独占维护闸门：驱逐并关闭指定库的全部池化连接后，在无任何并发池化连接可打开的窗口内执行闭包。
pub fn with_exclusive_maintenance<T>(db_path: &Path, f: impl FnOnce() -> MiaoResult<T>) -> MiaoResult<T> {
    let key = normalize_path_key(db_path);
    let gate = maint_lock_for(&key);
    let res = {
        let _maint = gate.write();
        if let Some(entry) = pools().lock().remove(&key) {
            entry.close_all();
        }
        // 在独占维护闸门内同步驱逐全部库级内存索引（色彩 + 向量）与同步运行时缓存，防跨库内存泄漏
        super::cache::evict_all_library_indexes(db_path);
        crate::sync::engine::evict_runtime_caches_for_db(db_path);
        f()
    };
    prune_unused_gate(&key, gate);
    res
}

/// 立即驱逐并关闭指定库的全部池化连接（切库、关库及 WAL checkpoint 前必须调用）。
pub fn evict(db_path: &Path) {
    let _ = with_exclusive_maintenance(db_path, || Ok(()));
}

/// 关闭全部已缓存的数据库连接（逐库获取独占维护闸门后先闭池并驱逐库级缓存，再回收已空闲的 `GATES` 条目）。
pub fn evict_all() {
    let mut keys: Vec<String> = pools().lock().keys().cloned().collect();
    keys.sort();
    for key in keys {
        let gate = maint_lock_for(&key);
        {
            let _maint = gate.write();
            if let Some(entry) = pools().lock().remove(&key) {
                entry.close_all();
            }
            let key_path = Path::new(&key);
            super::cache::evict_all_library_indexes(key_path);
            crate::sync::engine::evict_runtime_caches_for_db(key_path);
        }
        prune_unused_gate(&key, gate);
    }
    super::cache::evict_all_indexes();
    crate::sync::engine::evict_all_runtime_caches();
    let mut gmap = gates().lock();
    let pmap = pools().lock();
    gmap.retain(|k, g| pmap.contains_key(k) || Arc::strong_count(g) > 1);
}

/// 对所有空闲池化连接执行 `PRAGMA shrink_memory`，向 OS 归还 SQLite 页缓存。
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

    #[test]
    fn panic_inside_with_rw_rolls_back_and_drops_dirty_connection() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("panic_rw.db");

        with_rw(&db_path, |db| {
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();

        // 在 with_rw 内部开启未提交事务后直接 panic，验证 RwSlotGuard 回滚并丢弃脏连接
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: MiaoResult<()> = with_rw(&db_path, |db| {
                db.conn()
                    .execute_batch("BEGIN IMMEDIATE;")
                    .map_err(|e| crate::error::MiaoError::DbMigration(e.to_string()))?;
                crate::db::tags::find_or_create(db.conn(), "ghost_uncommitted_tag")?;
                panic!("simulated panic mid-transaction");
            });
        }));
        assert!(res.is_err(), "闭包内模拟 panic 应被 catch_unwind 捕获");

        // 后续 with_rw 必须拿到干净的新连接，且先前未提交行已被回滚
        let tag_cnt: i64 = with_rw(&db_path, |db| {
            assert!(db.conn().is_autocommit(), "新借出的 RW 连接必须处于干净 autocommit 态");
            let c: i64 = db
                .conn()
                .query_row(
                    "SELECT COUNT(*) FROM tags WHERE name = 'ghost_uncommitted_tag'",
                    [],
                    |r| r.get(0),
                )
                .map_err(|e| crate::error::MiaoError::DbMigration(e.to_string()))?;
            Ok(c)
        })
        .unwrap();
        assert_eq!(tag_cnt, 0, "panic 展开时未提交事务必须被回滚");
        evict(&db_path);
    }

    #[test]
    fn evict_prunes_unused_gate_entry() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("prune_gate_test.db");
        let key = normalize_path_key(&db_path);

        with_rw(&db_path, |db| {
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();
        assert!(gates().lock().contains_key(&key));

        evict(&db_path);
        assert!(
            !gates().lock().contains_key(&key),
            "evict 完成后无并发引用时应回收 GATES 条目"
        );
    }

    #[test]
    fn write_gen_bumps_on_rw_stays_stable_on_ro_and_resets_on_evict() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("write_gen_test.db");
        assert_eq!(db_write_gen(&db_path), 0);

        with_rw(&db_path, |db| {
            crate::db::migrate::migrate(db.conn_mut())?;
            Ok(())
        })
        .unwrap();
        let g1 = db_write_gen(&db_path);
        assert!(g1 > 0);

        with_ro(&db_path, |_| Ok(())).unwrap();
        assert_eq!(db_write_gen(&db_path), g1, "只读查询不应推进写代数");

        with_rw(&db_path, |_| Ok(())).unwrap();
        let g2 = db_write_gen(&db_path);
        assert!(g2 > g1, "with_rw 后写代数应严格单调递增");

        evict(&db_path);
        assert_eq!(db_write_gen(&db_path), 0, "evict 后应清理该库写代数条目");

        with_ro(&db_path, |_| Ok(())).unwrap();
        let g3 = db_write_gen(&db_path);
        assert!(g3 > g2, "驱逐重开后写代数不得回退碰撞旧缓存");
        evict(&db_path);
    }
}
