//! 按库缓存的通用内存索引 LRU 容器（统一 `color::index` 与 `vector::index` 的失效、驱逐、指针 ABA 防护与指纹校验骨架）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use rusqlite::Connection;

use crate::error::MiaoResult;

use super::util::normalize_path_key;

struct CachedEntry<T> {
    index: Arc<T>,
    loaded_gen: u64,
    last_used_tick: u64,
    seen_conns: HashMap<usize, (i64, u64)>,
}

struct CacheState<T> {
    entries: HashMap<String, CachedEntry<T>>,
    gens: HashMap<String, u64>,
    /// 全局单调驱逐代数下限：`evict_all` 或 `gens` 压缩时单调推进，杜绝代次重置回 `0` 导致在途旧加载回填脏缓存。
    evict_all_gen: u64,
    tick: u64,
}

impl<T> Default for CacheState<T> {
    fn default() -> Self {
        Self { entries: HashMap::new(), gens: HashMap::new(), evict_all_gen: 0, tick: 0 }
    }
}

impl<T> CacheState<T> {
    fn effective_gen(&self, key: &str) -> u64 {
        self.gens
            .get(key)
            .copied()
            .unwrap_or(self.evict_all_gen)
            .max(self.evict_all_gen)
    }
}

/// 进程级按库 LRU 索引缓存（支持 `PRAGMA data_version` + `total_changes` + 表指纹三重一致性校验）。
pub struct LibraryIndexCache<T: Send + Sync + 'static> {
    max_libraries: usize,
    store: OnceLock<Mutex<CacheState<T>>>,
    global_gen: AtomicU64,
}

impl<T: Send + Sync + 'static> LibraryIndexCache<T> {
    pub const fn new(max_libraries: usize) -> Self {
        Self {
            max_libraries,
            store: OnceLock::new(),
            global_gen: AtomicU64::new(1),
        }
    }

    fn state(&self) -> &Mutex<CacheState<T>> {
        self.store.get_or_init(|| Mutex::new(CacheState::default()))
    }

    pub fn invalidate_key(&self, key: String) {
        let next = self.global_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let mut state = self.state().lock();
        state.gens.insert(key.clone(), next);
        state.entries.remove(&key);
    }

    pub fn invalidate(&self, db_path: &Path) {
        self.invalidate_key(normalize_path_key(db_path));
    }

    pub fn invalidate_conn(&self, conn: &Connection) {
        if let Some(key) = db_file_key(conn) {
            self.invalidate_key(key);
        }
    }

    pub fn evict(&self, db_path: &Path) {
        let next = self.global_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let key = normalize_path_key(db_path);
        let mut state = self.state().lock();
        state.entries.remove(&key);
        state.gens.insert(key, next);
        if state.gens.len() > 256 {
            state.evict_all_gen = state.evict_all_gen.max(next);
            state.entries.clear();
            state.gens.clear();
        }
    }

    pub fn forget_conn(&self, conn: &Connection) {
        let ptr = (conn as *const Connection) as usize;
        let mut state = self.state().lock();
        for entry in state.entries.values_mut() {
            entry.seen_conns.remove(&ptr);
        }
    }

    pub fn evict_all(&self) {
        let next = self.global_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let mut state = self.state().lock();
        state.entries.clear();
        state.gens.clear();
        state.evict_all_gen = state.evict_all_gen.max(next);
    }

    /// 按需读取或重建库内存索引：
    /// - `satisfies`: 判断现有缓存条目是否满足本次查询需求（如全色板 vs 仅主色）；
    /// - `existing_stronger`: 判断现有缓存条目是否比新加载的更强（防止弱视图覆盖强视图）；
    /// - `entry_fp`: 读取条目自身记录的表指纹；
    /// - `read_fp`: 从 SQLite 读取当前表指纹；
    /// - `load_fn`: 冷加载构建索引。
    pub fn load_for_conn(
        &self,
        conn: &Connection,
        satisfies: impl Fn(&T) -> bool,
        existing_stronger: impl Fn(&T, &T) -> bool,
        entry_fp: impl Fn(&T) -> (i64, i64),
        read_fp: impl Fn(&Connection) -> MiaoResult<(i64, i64)>,
        load_fn: impl FnOnce(&Connection) -> MiaoResult<T>,
    ) -> MiaoResult<Arc<T>> {
        let Some(key) = db_file_key(conn) else {
            return Ok(Arc::new(load_fn(conn)?));
        };

        let (conn_ptr, data_ver, total_changes) = conn_state_token(conn);

        // 1. 快路径：命中同连接同版本直接克隆 Arc，新连接走表指纹轻量验证
        let (gen_before, fp_candidate) = {
            let mut guard = self.state().lock();
            let state = &mut *guard;
            let cur_gen = state.effective_gen(&key);
            if let Some(entry) = state
                .entries
                .get_mut(&key)
                .filter(|e| e.loaded_gen == cur_gen && satisfies(&e.index))
            {
                match entry.seen_conns.get(&conn_ptr) {
                    Some(&prev) if prev == (data_ver, total_changes) => {
                        state.tick += 1;
                        entry.last_used_tick = state.tick;
                        return Ok(Arc::clone(&entry.index));
                    }
                    None => (cur_gen, Some((Arc::clone(&entry.index), entry_fp(&entry.index)))),
                    Some(_) => (cur_gen, None),
                }
            } else {
                (cur_gen, None)
            }
        };

        if let Some((cached_idx, cached_fp)) = fp_candidate {
            if read_fp(conn)? == cached_fp {
                let mut guard = self.state().lock();
                let state = &mut *guard;
                let cur_gen = state.effective_gen(&key);
                if cur_gen == gen_before {
                    if let Some(e) = state
                        .entries
                        .get_mut(&key)
                        .filter(|e| e.loaded_gen == cur_gen && satisfies(&e.index))
                    {
                        state.tick += 1;
                        e.last_used_tick = state.tick;
                        e.seen_conns.insert(conn_ptr, (data_ver, total_changes));
                        return Ok(Arc::clone(&e.index));
                    }
                    return Ok(cached_idx);
                }
            }
        }

        // 2. 缓存未命中：锁外执行完整加载，再在代次未变时原子回填并执行 LRU 淘汰
        let load_gen = self.state().lock().effective_gen(&key);
        let fresh = Arc::new(load_fn(conn)?);
        let (conn_ptr2, data_ver2, total_changes2) = conn_state_token(conn);

        let mut state = self.state().lock();
        let cur_gen = state.effective_gen(&key);
        if cur_gen == load_gen {
            let keep_old = state
                .entries
                .get(&key)
                .is_some_and(|e| e.loaded_gen == cur_gen && existing_stronger(&e.index, &fresh));
            if !keep_old {
                state.tick += 1;
                let now_tick = state.tick;
                state.entries.insert(
                    key.clone(),
                    CachedEntry {
                        index: Arc::clone(&fresh),
                        loaded_gen: cur_gen,
                        last_used_tick: now_tick,
                        seen_conns: HashMap::from([(conn_ptr2, (data_ver2, total_changes2))]),
                    },
                );
            }
        }

        while state.entries.len() > self.max_libraries {
            let Some(old_k) = state
                .entries
                .iter()
                .filter(|(k, _)| *k != &key)
                .min_by_key(|(_, v)| v.last_used_tick)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            state.entries.remove(&old_k);
        }

        Ok(fresh)
    }
}

pub fn db_file_key(conn: &Connection) -> Option<String> {
    let trimmed = conn.path()?.trim();
    (!trimmed.is_empty() && trimmed != ":memory:").then(|| normalize_path_key(Path::new(trimmed)))
}

fn conn_state_token(conn: &Connection) -> (usize, i64, u64) {
    let ptr = (conn as *const Connection) as usize;
    let data_ver = conn
        .prepare_cached("PRAGMA data_version")
        .ok()
        .and_then(|mut s| s.query_row([], |r| r.get(0)).ok())
        .unwrap_or(0);
    (ptr, data_ver, conn.total_changes())
}

/// 切库或关闭库时统一驱逐全部库级内存索引（色彩 + 向量），从机制上杜绝遗漏泄漏。
pub fn evict_all_library_indexes(db_path: &Path) {
    crate::color::index::evict(db_path);
    crate::vector::index::evict(db_path);
}

/// 统一失效全部库级内存索引（用于 `VACUUM` 等改变隐式 `rowid` 的操作）。
pub fn invalidate_conn_all_library_indexes(conn: &Connection) {
    crate::color::index::invalidate_conn(conn);
    crate::vector::index::invalidate_conn(conn);
}

/// 关闭连接前统一注销连接地址，防指针 ABA。
pub fn forget_conn_all_library_indexes(conn: &Connection) {
    crate::color::index::forget_conn(conn);
    crate::vector::index::forget_conn(conn);
}

/// 清空进程内全部库级内存索引。
pub fn evict_all_indexes() {
    crate::color::index::evict_all();
    crate::vector::index::evict_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn evict_and_evict_all_advance_monotonic_gen_blocking_stale_inflight_repopulation() {
        let tmp = tempfile::TempDir::new().unwrap();
        let db_path = tmp.path().join("cache_gen.db");
        let conn = Connection::open(&db_path).unwrap();
        let cache: LibraryIndexCache<usize> = LibraryIndexCache::new(4);
        let load_calls = AtomicUsize::new(0);

        // 模拟在途冷加载期间并发触发 evict(db_path)：旧结果不得回填缓存
        let v1 = cache
            .load_for_conn(
                &conn,
                |_| true,
                |_, _| false,
                |_| (1, 1),
                |_| Ok((1, 1)),
                |_| {
                    load_calls.fetch_add(1, Ordering::Relaxed);
                    cache.evict(&db_path);
                    Ok(100)
                },
            )
            .unwrap();
        assert_eq!(*v1, 100);

        // 紧接着加载应视为缓存未命中，并在本次在途加载期间触发 evict_all()
        let v2 = cache
            .load_for_conn(
                &conn,
                |_| true,
                |_, _| false,
                |_| (1, 1),
                |_| Ok((1, 1)),
                |_| {
                    load_calls.fetch_add(1, Ordering::Relaxed);
                    cache.evict_all();
                    Ok(200)
                },
            )
            .unwrap();
        assert_eq!(*v2, 200);
        assert_eq!(load_calls.load(Ordering::Relaxed), 2);

        // evict_all() 后再次加载仍须重新冷加载，不能命中已被驱逐的 200
        let v3 = cache
            .load_for_conn(
                &conn,
                |_| true,
                |_, _| false,
                |_| (1, 1),
                |_| Ok((1, 1)),
                |_| {
                    load_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(300)
                },
            )
            .unwrap();
        assert_eq!(*v3, 300);
        assert_eq!(load_calls.load(Ordering::Relaxed), 3);

        // 正常回填后应命中缓存（不再触发 load_fn）
        let v4 = cache
            .load_for_conn(
                &conn,
                |_| true,
                |_, _| false,
                |_| (1, 1),
                |_| Ok((1, 1)),
                |_| {
                    load_calls.fetch_add(1, Ordering::Relaxed);
                    Ok(400)
                },
            )
            .unwrap();
        assert_eq!(*v4, 300);
        assert_eq!(load_calls.load(Ordering::Relaxed), 3);
    }
}
