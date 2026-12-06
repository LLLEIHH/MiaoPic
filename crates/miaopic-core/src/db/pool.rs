//! 每库轻量 SQLite 连接池：复用 1 条读写连接 + 至多 2 条只读连接，严格收敛页缓存内存。
//!
//! 设计动机：
//! - 此前每次 FFI 请求都重新 `Db::open` 并分配 64 MB `cache_size`，并发 4 路查询瞬间吃掉 256 MB 堆且频繁销毁重建 B-Tree 页缓存；
//! - 本连接池按规范化库路径缓存 1 条 RW 连接（16 MB `cache_size`）与至多 2 条 RO 连接（各 8 MB `cache_size`），总页缓存峰值 ≤ 32 MB；
//! - 在 `checkpoint_truncate`、`close_library` 与切库时必须先调用 [`evict`] 关闭全部池化句柄，确保无残留读事务阻塞 `PRAGMA wal_checkpoint(TRUNCATE)`。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;

use crate::error::MiaoResult;

use super::conn::{Db, OpenMode};
use super::indexed_fs::normalize_path_key;

/// 池化读写连接页缓存上限（16 MB）。
pub const POOL_RW_CACHE_KB: i64 = 16_000;
/// 池化只读连接页缓存上限（8 MB）。
pub const POOL_RO_CACHE_KB: i64 = 8_000;
/// 溢出临时只读连接页缓存上限（4 MB，用完即关闭）。
const OVERFLOW_RO_CACHE_KB: i64 = 4_000;
/// 每个库最多保留的空闲只读连接数。
const MAX_IDLE_RO_CONNS: usize = 2;

struct PoolEntry {
    db_path: PathBuf,
    rw: Mutex<Option<Db>>,
    ro: Mutex<Vec<Db>>,
}

impl PoolEntry {
    fn new(db_path: PathBuf) -> Self {
        Self {
            db_path,
            rw: Mutex::new(None),
            ro: Mutex::new(Vec::new()),
        }
    }

    fn close_all(&self) {
        if let Some(db) = self.rw.lock().take() {
            let _ = db.close();
        }
        let ros = std::mem::take(&mut *self.ro.lock());
        for db in ros {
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
            for db in guard.iter() {
                db.shrink_memory();
            }
        }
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
/// 优先借用空闲 RO 连接（8 MB `cache_size`）；当并发读超过 2 路时打开临时 RO 连接（4 MB）用完即释放。
pub fn with_ro<T>(db_path: &Path, f: impl FnOnce(&Db) -> MiaoResult<T>) -> MiaoResult<T> {
    let (key, entry) = entry_for(db_path);
    let pooled = entry.ro.lock().pop();
    let (db, can_return) = match pooled {
        Some(d) => (d, true),
        None => {
            // 若当前已无空闲池连接，先按池规格打开，归还时再受 MAX_IDLE_RO_CONNS 上限裁剪
            let cache_kb = if entry_still_registered(&key, &entry) {
                POOL_RO_CACHE_KB
            } else {
                OVERFLOW_RO_CACHE_KB
            };
            (Db::open_with_cache_kb(&entry.db_path, OpenMode::ReadOnly, cache_kb)?, true)
        }
    };

    let res = f(&db);

    if can_return && ensure_clean_autocommit(&db) && entry_still_registered(&key, &entry) {
        let mut idle = entry.ro.lock();
        if idle.len() < MAX_IDLE_RO_CONNS && entry_still_registered(&key, &entry) {
            idle.push(db);
            return res;
        }
    }
    let _ = db.close();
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
    if !healthy || !entry_still_registered(&key, &entry) {
        if let Some(old) = slot.take() {
            let _ = old.close();
        }
    }
    res
}

/// 立即驱逐并关闭指定库的全部池化连接（切库、关库及 WAL checkpoint 前必须调用）。
pub fn evict(db_path: &Path) {
    let key = normalize_path_key(db_path);
    let removed = pools().lock().remove(&key);
    if let Some(entry) = removed {
        entry.close_all();
    }
}

/// 关闭全部已缓存的数据库连接。
pub fn evict_all() {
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
}
