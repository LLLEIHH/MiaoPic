//! 本地 SSD 缩略图元数据 SQLite 索引（`thumb_cache` 表，对齐方案 §6.3）。
//!
//! 独立存放于 `{local_cache_root}/thumb_cache.db`，彻底隔离 NAS/只读素材库锁竞争，
//! 并免除海量小文件的 `stat()` 系统调用，支持按 `last_accessed_at` 后台磁盘配额 LRU 淘汰。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::error::MiaoResult;

use super::cache::CacheStore;
use super::thumb_policy::ThumbTier;

/// 当前色彩与缩略图管线版本号（用于旧缓存平滑懒升级，避免破坏既有磁盘缓存）。
pub const COLOR_PIPE_VERSION: u8 = 1;

const TOUCH_FLUSH_THRESHOLD: usize = 128;
const EVICT_BATCH_LIMIT: i64 = 256;
const MAX_READER_CONNS: usize = 4;

const SQL_COUNT_REFS: &str =
    "SELECT COUNT(*) FROM thumb_cache WHERE bucket_size = ?1 AND source_hash = ?2";

/// 淘汰阶段一：优先淘汰历史低档位或非当前活跃像素桶（含历史退役 1024 桶或降档后旧高桶）记录；
/// 使用 `+bucket_size` 抑制 `idx_thumb_hash_bucket` 抢占索引，强制沿 `idx_thumb_lru(last_accessed_at)` 顺序扫描（零 TEMP B-TREE）。
pub(crate) const SQL_EVICT_STALE_CANDIDATES: &str =
    "SELECT asset_id, bucket_size, source_hash, byte_size, last_accessed_at
     FROM thumb_cache
     WHERE +tier < ?1 OR +bucket_size != ?2
     ORDER BY last_accessed_at ASC
     LIMIT ?3";

/// 淘汰阶段二：若当前配额仍超限，再沿 `idx_thumb_lru(last_accessed_at)` 顺序淘汰当前活跃桶最久未用记录（零 TEMP B-TREE）。
pub(crate) const SQL_EVICT_ACTIVE_CANDIDATES: &str =
    "SELECT asset_id, bucket_size, source_hash, byte_size, last_accessed_at
     FROM thumb_cache
     WHERE +tier >= ?1 AND +bucket_size = ?2
     ORDER BY last_accessed_at ASC
     LIMIT ?3";

type EvictCandidate = (String, u32, String, u64, i64);

/// `thumb_cache` 单条元数据记录（精确对齐方案 §6.3 字段定义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbCacheRecord {
    pub asset_id: String,
    pub file_mtime_ns: i64,
    pub bucket_size: u32,
    pub tier: ThumbTier,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub is_cropped: bool,
    pub byte_size: u64,
    pub last_accessed_at: i64,
    /// 内容哈希（用于按 `thumbs/{bucket}/{h0..2}/{hash}.webp` 定位磁盘文件）
    pub source_hash: String,
    /// 色彩管线版本（`0` = 旧版升级前记录；`< COLOR_PIPE_VERSION` 时在线触发后台懒升级）
    pub color_pipe_ver: u8,
}

/// 磁盘缩略图缓存统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ThumbDiskStats {
    pub file_count: u64,
    pub total_bytes: u64,
}

/// 磁盘 LRU 淘汰结果。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EvictReport {
    pub evicted_files: u64,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

/// 本地 SSD `thumb_cache.db` 线程安全句柄（WAL 并发只读池 + 单写连接，零增加常驻内存）。
pub struct ThumbCacheIndex {
    db_path: PathBuf,
    /// 串行化物理文件 `(bucket_size, source_hash)` 的写入/复用索引与 GC unlink，彻底消除 TOCTOU 误删竞态。
    /// 严格锁序：始终先持 `hash_gc_lock`，再持 `conn`（严禁反向获取）。
    hash_gc_lock: Mutex<()>,
    conn: Mutex<Connection>,
    read_pool: Mutex<Vec<Connection>>,
    pending_touches: Mutex<HashMap<String, i64>>,
    cached_file_count: AtomicU64,
    cached_total_bytes: AtomicU64,
}

impl std::fmt::Debug for ThumbCacheIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbCacheIndex")
            .field("db_path", &self.db_path)
            .finish()
    }
}

impl ThumbCacheIndex {
    /// 打开或初始化 `{cache_root}/thumb_cache.db`。
    pub fn open(cache_root: &Path) -> MiaoResult<Self> {
        fs::create_dir_all(cache_root)?;
        let db_path = cache_root.join("thumb_cache.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -1024;
             PRAGMA temp_store = MEMORY;
             PRAGMA busy_timeout = 3000;
             CREATE TABLE IF NOT EXISTS thumb_cache (
                 asset_id         TEXT    PRIMARY KEY,
                 file_mtime_ns    INTEGER NOT NULL,
                 bucket_size      INTEGER NOT NULL,
                 tier             INTEGER NOT NULL,
                 thumb_width      INTEGER NOT NULL,
                 thumb_height     INTEGER NOT NULL,
                 is_cropped       INTEGER NOT NULL DEFAULT 0,
                 byte_size        INTEGER NOT NULL,
                 last_accessed_at INTEGER NOT NULL,
                 source_hash      TEXT    NOT NULL DEFAULT '',
                 color_pipe_ver   INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_thumb_lru ON thumb_cache(last_accessed_at);
             CREATE INDEX IF NOT EXISTS idx_thumb_hash_bucket ON thumb_cache(bucket_size, source_hash);",
        )?;
        ensure_schema_columns(&conn)?;
        let (init_count, init_bytes) = query_disk_stats_locked(&conn);

        Ok(Self {
            db_path,
            hash_gc_lock: Mutex::new(()),
            conn: Mutex::new(conn),
            read_pool: Mutex::new(Vec::with_capacity(MAX_READER_CONNS)),
            pending_touches: Mutex::new(HashMap::with_capacity(TOUCH_FLUSH_THRESHOLD)),
            cached_file_count: AtomicU64::new(init_count),
            cached_total_bytes: AtomicU64::new(init_bytes),
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    fn checkout_reader(&self) -> Option<Connection> {
        if let Some(c) = self.read_pool.lock().pop() {
            return Some(c);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let c = Connection::open_with_flags(&self.db_path, flags).ok()?;
        let _ = c.execute_batch(
            "PRAGMA query_only = ON;
             PRAGMA cache_size = -512;
             PRAGMA temp_store = MEMORY;
             PRAGMA busy_timeout = 1000;",
        );
        Some(c)
    }

    fn return_reader(&self, c: Connection) {
        let mut pool = self.read_pool.lock();
        if pool.len() < MAX_READER_CONNS {
            pool.push(c);
        }
    }

    /// 按 `asset_id` 查询当前已落盘缩略图规格（WAL 并发只读连接 + `prepare_cached`，不阻塞写入也不与其他工作线程互斥）。
    pub fn get(&self, asset_id: &str) -> Option<ThumbCacheRecord> {
        if let Some(reader) = self.checkout_reader() {
            let res = query_record(&reader, asset_id);
            self.return_reader(reader);
            return res;
        }
        query_record(&self.conn.lock(), asset_id)
    }

    /// 在内容寻址 GC 互斥锁保护下执行短时磁盘复用读取/探头，防止并发淘汰在读取中途删除物理文件。
    /// 调用方严禁在闭包内回调本 `ThumbCacheIndex` 的写方法（避免重入死锁）。
    pub(crate) fn with_hash_gc<T>(&self, f: impl FnOnce() -> T) -> T {
        let _gc = self.hash_gc_lock.lock();
        f()
    }

    /// 写入或更新一条缩略图元数据记录，并维护 O(1) 原子统计。
    pub fn upsert(&self, rec: &ThumbCacheRecord) -> MiaoResult<()> {
        self.upsert_inner(rec, None, None, false).map(|_| ())
    }

    /// 写入或更新一条记录，并在升桶/换哈希后自动清理不再被任何资产引用的旧磁盘文件（防孤儿文件累积）。
    pub fn upsert_with_gc(&self, cache: &CacheStore, rec: &ThumbCacheRecord) -> MiaoResult<()> {
        self.upsert_inner(rec, Some(cache), None, false).map(|_| ())
    }

    /// 写入或更新记录并在 GC 锁保护下确保目标物理 WebP 存在（若落盘与入库间恰遭并发淘汰则原地补写），并回收旧孤儿文件。
    pub fn upsert_with_gc_and_bytes(
        &self,
        cache: &CacheStore,
        rec: &ThumbCacheRecord,
        webp_bytes: Option<&[u8]>,
    ) -> MiaoResult<()> {
        self.upsert_inner(rec, Some(cache), webp_bytes, false).map(|_| ())
    }

    /// 仅当目标物理 WebP 文件在 GC 锁保护下仍存在于磁盘时才写入索引行（供无内存字节复用的预生成避免悬空引用）。
    pub fn upsert_with_gc_if_present(
        &self,
        cache: &CacheStore,
        rec: &ThumbCacheRecord,
    ) -> MiaoResult<bool> {
        self.upsert_inner(rec, Some(cache), None, true)
    }

    /// 在 GC 互斥锁下原子完成“确保物理文件写入 + 写入 SQLite 引用 + 回收旧孤儿”，彻底消除写盘与并发淘汰竞态。
    pub fn write_and_upsert(
        &self,
        cache: &CacheStore,
        rec: &ThumbCacheRecord,
        webp_bytes: &[u8],
    ) -> MiaoResult<()> {
        self.upsert_inner(rec, Some(cache), Some(webp_bytes), false).map(|_| ())
    }

    fn upsert_inner(
        &self,
        rec: &ThumbCacheRecord,
        gc_cache: Option<&CacheStore>,
        ensure_webp: Option<&[u8]>,
        require_existing_file: bool,
    ) -> MiaoResult<bool> {
        // 严格锁序：始终先持 hash_gc_lock，再持 self.conn；使并发淘汰与新引用入库严格串行。
        let _gc_guard = self.hash_gc_lock.lock();
        if let Some(cache) = gc_cache.filter(|c| {
            !rec.source_hash.is_empty()
                && !c.contains_bucket_thumb(rec.bucket_size, &rec.source_hash)
        }) {
            if let Some(bytes) = ensure_webp {
                let _ = cache.write_bucket_thumb(rec.bucket_size, &rec.source_hash, bytes, false);
            } else if require_existing_file {
                return Ok(false);
            }
        }

        let mut unlink_target: Option<(u32, String)> = None;
        {
            let conn = self.conn.lock();
            let prev: Option<(u32, String, u64)> = conn
                .prepare_cached(
                    "SELECT bucket_size, source_hash, byte_size FROM thumb_cache WHERE asset_id = ?1",
                )
                .ok()
                .and_then(|mut s| {
                    s.query_row(params![rec.asset_id], |r| {
                        Ok((
                            r.get::<_, i64>(0)?.max(0) as u32,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    })
                    .optional()
                    .ok()
                    .flatten()
                });

            conn.prepare_cached(
                "INSERT INTO thumb_cache (
                     asset_id, file_mtime_ns, bucket_size, tier, thumb_width, thumb_height,
                     is_cropped, byte_size, last_accessed_at, source_hash, color_pipe_ver
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(asset_id) DO UPDATE SET
                     file_mtime_ns    = excluded.file_mtime_ns,
                     bucket_size      = excluded.bucket_size,
                     tier             = excluded.tier,
                     thumb_width      = excluded.thumb_width,
                     thumb_height     = excluded.thumb_height,
                     is_cropped       = excluded.is_cropped,
                     byte_size        = excluded.byte_size,
                     last_accessed_at = excluded.last_accessed_at,
                     source_hash      = excluded.source_hash,
                     color_pipe_ver   = excluded.color_pipe_ver",
            )?
            .execute(params![
                rec.asset_id,
                rec.file_mtime_ns,
                i64::from(rec.bucket_size),
                i64::from(rec.tier.as_u8()),
                i64::from(rec.thumb_width),
                i64::from(rec.thumb_height),
                i64::from(u8::from(rec.is_cropped)),
                rec.byte_size as i64,
                rec.last_accessed_at,
                rec.source_hash,
                i64::from(rec.color_pipe_ver),
            ])?;

            if let Some((old_bucket, old_hash, old_bytes)) = prev {
                let same_phys = !old_hash.is_empty()
                    && old_bucket == rec.bucket_size
                    && old_hash == rec.source_hash;
                if same_phys {
                    if rec.byte_size != old_bytes {
                        let other_max: u64 = conn
                            .prepare_cached(
                                "SELECT COALESCE(MAX(byte_size), 0) FROM thumb_cache
                                 WHERE bucket_size = ?1 AND source_hash = ?2 AND asset_id != ?3",
                            )
                            .ok()
                            .and_then(|mut s| {
                                s.query_row(
                                    params![i64::from(rec.bucket_size), &rec.source_hash, &rec.asset_id],
                                    |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
                                )
                                .ok()
                            })
                            .unwrap_or(0);
                        let old_phys = other_max.max(old_bytes);
                        let new_phys = other_max.max(rec.byte_size);
                        if new_phys > old_phys {
                            self.cached_total_bytes
                                .fetch_add(new_phys - old_phys, Ordering::Relaxed);
                        } else if old_phys > new_phys {
                            atomic_sub(&self.cached_total_bytes, old_phys - new_phys);
                        }
                    }
                } else {
                    let old_orphaned =
                        old_hash.is_empty() || count_hash_refs(&conn, old_bucket, &old_hash) == 0;
                    if old_orphaned {
                        atomic_sub(&self.cached_file_count, 1);
                        atomic_sub(&self.cached_total_bytes, old_bytes);
                        if gc_cache.is_some() && !old_hash.is_empty() {
                            unlink_target = Some((old_bucket, old_hash));
                        }
                    }
                    let new_unique = rec.source_hash.is_empty()
                        || count_hash_refs(&conn, rec.bucket_size, &rec.source_hash) == 1;
                    if new_unique {
                        self.cached_file_count.fetch_add(1, Ordering::Relaxed);
                        self.cached_total_bytes.fetch_add(rec.byte_size, Ordering::Relaxed);
                    }
                }
            } else {
                let new_unique = rec.source_hash.is_empty()
                    || count_hash_refs(&conn, rec.bucket_size, &rec.source_hash) == 1;
                if new_unique {
                    self.cached_file_count.fetch_add(1, Ordering::Relaxed);
                    self.cached_total_bytes.fetch_add(rec.byte_size, Ordering::Relaxed);
                }
            }
        }

        self.pending_touches.lock().remove(&rec.asset_id);
        if let (Some(cache), Some((old_bucket, old_hash))) = (gc_cache, unlink_target) {
            // 仍在 _gc_guard 保护下复核引用计数为 0 后再执行物理 unlink，杜绝并发误删
            let still_zero = count_hash_refs(&self.conn.lock(), old_bucket, &old_hash) == 0;
            if still_zero {
                let _ = cache.remove_bucket_thumb(old_bucket, &old_hash);
            }
        }
        Ok(true)
    }

    /// 在 `hash_gc_lock` 保护下复核每个候选 `(bucket, hash)` 仍无任何 DB 引用后再删除物理文件，
    /// 彻底消除 `evict_to_quota` 释放 `conn` 后与并发 `upsert` 之间的 TOCTOU 误删。
    fn unlink_if_unreferenced(&self, cache: &CacheStore, targets: &[(u32, String)]) {
        if targets.is_empty() {
            return;
        }
        let _gc_guard = self.hash_gc_lock.lock();
        let still_orphaned: Vec<(u32, &str)> = {
            let conn = self.conn.lock();
            let mut out: Vec<(u32, &str)> = Vec::with_capacity(targets.len());
            for (bucket, hash) in targets {
                if !hash.is_empty()
                    && !out.iter().any(|(b, h)| *b == *bucket && *h == hash.as_str())
                    && count_hash_refs(&conn, *bucket, hash) == 0
                {
                    out.push((*bucket, hash.as_str()));
                }
            }
            out
        };
        for (bucket, hash) in still_orphaned {
            let _ = cache.remove_bucket_thumb(bucket, hash);
        }
    }

    /// 缓冲刷新最近访问时间戳（满批统一落盘，避免每次磁盘命中写放大与 SQLite 锁竞争）。
    pub fn touch_accessed(&self, asset_id: &str, now_ms: i64) {
        let should_flush = {
            let mut map = self.pending_touches.lock();
            map.entry(asset_id.to_string())
                .and_modify(|ts| *ts = (*ts).max(now_ms))
                .or_insert(now_ms);
            map.len() >= TOUCH_FLUSH_THRESHOLD
        };
        if should_flush {
            self.flush_touches();
        }
    }

    /// 将内存中缓冲的 `last_accessed_at` 更新批量刷入 SQLite（仅单调前进，禁止旧时间戳回退新记录）。
    pub fn flush_touches(&self) {
        let batch = {
            let mut map = self.pending_touches.lock();
            if map.is_empty() {
                return;
            }
            std::mem::take(&mut *map)
        };
        let mut conn = self.conn.lock();
        if let Ok(tx) = conn.transaction() {
            if let Ok(mut stmt) = tx.prepare_cached(
                "UPDATE thumb_cache SET last_accessed_at = ?1 WHERE asset_id = ?2 AND last_accessed_at < ?1",
            ) {
                for (id, ts) in batch {
                    let _ = stmt.execute(params![ts, id]);
                }
            }
            let _ = tx.commit();
        };
    }

    /// 删除单条元数据记录，并在哈希引用归零时返回孤儿 `(bucket, source_hash)` 供上层回收磁盘文件。
    pub fn remove_with_gc(
        &self,
        cache: &super::cache::CacheStore,
        asset_id: &str,
    ) -> Option<(u32, String)> {
        self.pending_touches.lock().remove(asset_id);
        let _gc_guard = self.hash_gc_lock.lock();
        let orphan = {
            let conn = self.conn.lock();
            let prev: Option<(u32, String, u64)> = conn
                .query_row(
                    "SELECT bucket_size, source_hash, byte_size FROM thumb_cache WHERE asset_id = ?1",
                    params![asset_id],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?.max(0) as u32,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    },
                )
                .optional()
                .ok()
                .flatten();
            let _ = conn.execute("DELETE FROM thumb_cache WHERE asset_id = ?1", params![asset_id]);
            prev.and_then(|(bucket, hash, bytes)| {
                if hash.is_empty() || count_hash_refs(&conn, bucket, &hash) == 0 {
                    atomic_sub(&self.cached_file_count, 1);
                    atomic_sub(&self.cached_total_bytes, bytes);
                    (!hash.is_empty()).then_some((bucket, hash))
                } else {
                    None
                }
            })
        };
        if let Some((bucket, ref hash)) = orphan {
            let _ = cache.remove_bucket_thumb(bucket, hash);
        }
        orphan
    }

    /// 删除单条元数据记录。
    pub fn remove(&self, asset_id: &str) {
        self.pending_touches.lock().remove(asset_id);
        let conn = self.conn.lock();
        let prev: Option<(u32, String, u64)> = conn
            .query_row(
                "SELECT bucket_size, source_hash, byte_size FROM thumb_cache WHERE asset_id = ?1",
                params![asset_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?.max(0) as u32,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let _ = conn.execute("DELETE FROM thumb_cache WHERE asset_id = ?1", params![asset_id]);
        if let Some((bucket, hash, bytes)) = prev {
            if hash.is_empty() || count_hash_refs(&conn, bucket, &hash) == 0 {
                atomic_sub(&self.cached_file_count, 1);
                atomic_sub(&self.cached_total_bytes, bytes);
            }
        }
    }

    /// 清空全部元数据记录（用户手动清空缩略图缓存时调用）。
    pub fn clear_all(&self) -> MiaoResult<()> {
        let _gc_guard = self.hash_gc_lock.lock();
        self.pending_touches.lock().clear();
        self.conn.lock().execute("DELETE FROM thumb_cache", [])?;
        self.cached_file_count.store(0, Ordering::Relaxed);
        self.cached_total_bytes.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// 标记全部记录的色彩管线版本为过期（用户切换默认 CMYK ICC 后平滑后台刷新，保留旧图作占位）。
    pub fn mark_color_pipeline_stale(&self) -> MiaoResult<()> {
        self.conn
            .lock()
            .execute("UPDATE thumb_cache SET color_pipe_ver = 0", [])?;
        Ok(())
    }

    /// O(1) 无锁查询当前索引记录的缩略图数量与总字节数（零磁盘扫描、零 SQLite 全表聚合）。
    pub fn disk_stats(&self) -> ThumbDiskStats {
        ThumbDiskStats {
            file_count: self.cached_file_count.load(Ordering::Relaxed),
            total_bytes: self.cached_total_bytes.load(Ordering::Relaxed),
        }
    }

    /// 按磁盘配额执行后台分批 LRU 淘汰（§6.3）：
    /// 优先清理历史低档位/旧桶条目，其次按 `last_accessed_at ASC` 淘汰至配额 90%；
    /// 事务内复核行版本避免 TOCTOU，先按 `(bucket_size, source_hash)` 收集待删物理文件列表、
    /// 释放 `self.conn` 互斥锁后再执行 `fs::remove_file`，避免磁盘 unlink 阻塞读写事务。
    pub fn evict_to_quota(
        &self,
        cache: &CacheStore,
        quota_bytes: u64,
        active_bucket: u32,
        active_tier: ThumbTier,
    ) -> MiaoResult<EvictReport> {
        self.flush_touches();
        if quota_bytes == 0 {
            return Ok(EvictReport {
                evicted_files: 0,
                freed_bytes: 0,
                remaining_bytes: self.disk_stats().total_bytes,
            });
        }

        let target_bytes = quota_bytes.saturating_mul(9) / 10;
        let (active_tier_i64, active_bucket_i64) =
            (i64::from(active_tier.as_u8()), i64::from(active_bucket));
        let (mut evicted_files, mut freed_bytes, mut stale_exhausted) = (0u64, 0u64, false);

        let mut remaining_bytes = {
            let conn = self.conn.lock();
            let (cur_count, cur_bytes) = query_disk_stats_locked(&conn);
            self.cached_file_count.store(cur_count, Ordering::Relaxed);
            self.cached_total_bytes.store(cur_bytes, Ordering::Relaxed);
            if cur_bytes <= quota_bytes {
                return Ok(EvictReport {
                    evicted_files: 0,
                    freed_bytes: 0,
                    remaining_bytes: cur_bytes,
                });
            }
            cur_bytes
        };

        loop {
            let (files_to_unlink, batch_deleted_rows, batch_freed_files, batch_freed_bytes) = {
                let mut conn = self.conn.lock();
                let mut candidates = Vec::with_capacity(EVICT_BATCH_LIMIT as usize);
                // 阶段 1：优先沿 `idx_thumb_lru` 淘汰旧档位/小桶（无 CASE 排序，避免全表 TEMP B-TREE）
                if !stale_exhausted
                    && fetch_evict_candidates(
                        &conn,
                        SQL_EVICT_STALE_CANDIDATES,
                        active_tier_i64,
                        active_bucket_i64,
                        EVICT_BATCH_LIMIT,
                        &mut candidates,
                    )? < EVICT_BATCH_LIMIT as usize
                {
                    stale_exhausted = true;
                }
                // 阶段 2：旧档位不足一整批时，沿 `idx_thumb_lru` 补足当前档位最久未访问记录
                let remain_limit = EVICT_BATCH_LIMIT - candidates.len() as i64;
                if remain_limit > 0 {
                    let _ = fetch_evict_candidates(
                        &conn,
                        SQL_EVICT_ACTIVE_CANDIDATES,
                        active_tier_i64,
                        active_bucket_i64,
                        remain_limit,
                        &mut candidates,
                    )?;
                }
                if candidates.is_empty() {
                    return Ok(EvictReport {
                        evicted_files,
                        freed_bytes,
                        remaining_bytes,
                    });
                }

                let mut files_to_unlink: Vec<(u32, String)> = Vec::new();
                let mut batch_deleted_rows = 0u64;
                let mut batch_freed_files = 0u64;
                let mut batch_freed_bytes = 0u64;
                let tx = conn.transaction()?;
                {
                    let mut del = tx.prepare(
                        "DELETE FROM thumb_cache
                         WHERE asset_id = ?1 AND bucket_size = ?2 AND source_hash = ?3 AND last_accessed_at = ?4",
                    )?;
                    let mut cnt = tx.prepare(SQL_COUNT_REFS)?;
                    for (asset_id, bucket, hash, byte_size, last_acc) in candidates {
                        if remaining_bytes <= target_bytes {
                            break;
                        }
                        if del
                            .execute(params![asset_id, i64::from(bucket), &hash, last_acc])
                            .unwrap_or(0)
                            > 0
                        {
                            batch_deleted_rows += 1;
                            if hash.is_empty() {
                                remaining_bytes = remaining_bytes.saturating_sub(byte_size);
                                batch_freed_bytes = batch_freed_bytes.saturating_add(byte_size);
                                batch_freed_files += 1;
                            } else {
                                let refs: i64 = cnt
                                    .query_row(params![i64::from(bucket), &hash], |r| r.get(0))
                                    .unwrap_or(1);
                                if refs == 0 {
                                    remaining_bytes = remaining_bytes.saturating_sub(byte_size);
                                    batch_freed_bytes = batch_freed_bytes.saturating_add(byte_size);
                                    batch_freed_files += 1;
                                    files_to_unlink.push((bucket, hash));
                                }
                            }
                        }
                    }
                }
                tx.commit()?;

                if batch_freed_files > 0 {
                    atomic_sub(&self.cached_file_count, batch_freed_files);
                }
                if batch_freed_bytes > 0 {
                    atomic_sub(&self.cached_total_bytes, batch_freed_bytes);
                }
                (files_to_unlink, batch_deleted_rows, batch_freed_files, batch_freed_bytes)
            };

            // 在 hash_gc_lock 保护下复核引用计数为 0 后再执行物理 unlink，杜绝与并发 upsert 的 TOCTOU 误删
            self.unlink_if_unreferenced(cache, &files_to_unlink);
            evicted_files += batch_freed_files;
            freed_bytes = freed_bytes.saturating_add(batch_freed_bytes);

            if remaining_bytes <= target_bytes || batch_deleted_rows == 0 {
                return Ok(EvictReport {
                    evicted_files,
                    freed_bytes,
                    remaining_bytes,
                });
            }
        }
    }
}

fn query_record(conn: &Connection, asset_id: &str) -> Option<ThumbCacheRecord> {
    const SQL: &str = "SELECT asset_id, file_mtime_ns, bucket_size, tier, thumb_width, thumb_height,
                              is_cropped, byte_size, last_accessed_at, source_hash, color_pipe_ver
                       FROM thumb_cache WHERE asset_id = ?1";
    conn.prepare_cached(SQL)
        .ok()?
        .query_row(params![asset_id], |r| {
            Ok(ThumbCacheRecord {
                asset_id: r.get(0)?,
                file_mtime_ns: r.get(1)?,
                bucket_size: r.get::<_, i64>(2)?.max(0) as u32,
                tier: ThumbTier::from_u8(r.get::<_, i64>(3)?.clamp(0, 1) as u8),
                thumb_width: r.get::<_, i64>(4)?.max(0) as u32,
                thumb_height: r.get::<_, i64>(5)?.max(0) as u32,
                is_cropped: r.get::<_, i64>(6)? != 0,
                byte_size: r.get::<_, i64>(7)?.max(0) as u64,
                last_accessed_at: r.get(8)?,
                source_hash: r.get(9)?,
                color_pipe_ver: r.get::<_, i64>(10).unwrap_or(0).clamp(0, 255) as u8,
            })
        })
        .optional()
        .ok()
        .flatten()
}

fn count_hash_refs(conn: &Connection, bucket: u32, hash: &str) -> i64 {
    conn.prepare_cached(SQL_COUNT_REFS)
        .ok()
        .and_then(|mut s| s.query_row(params![i64::from(bucket), hash], |r| r.get(0)).ok())
        .unwrap_or(1)
}

fn fetch_evict_candidates(
    conn: &Connection,
    sql: &str,
    active_tier: i64,
    active_bucket: i64,
    limit: i64,
    out: &mut Vec<EvictCandidate>,
) -> MiaoResult<usize> {
    let mut stmt = conn.prepare_cached(sql)?;
    let before = out.len();
    let rows = stmt.query_map(params![active_tier, active_bucket, limit], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?.max(0) as u32,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?.max(0) as u64,
            r.get::<_, i64>(4)?,
        ))
    })?;
    out.extend(rows.flatten());
    Ok(out.len() - before)
}

/// 按物理文件键 `(bucket_size, source_hash)` 去重统计本地缩略图文件数与磁盘占用字节，
/// 避免多个重复素材引用同一内容寻址 WebP 文件时被重复计费。
fn query_disk_stats_locked(conn: &Connection) -> (u64, u64) {
    conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(phys_bytes), 0)
         FROM (
             SELECT MAX(byte_size) AS phys_bytes
             FROM thumb_cache
             GROUP BY bucket_size, CASE WHEN source_hash = '' THEN asset_id ELSE source_hash END
         )",
        [],
        |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, i64>(1)?.max(0) as u64)),
    )
    .unwrap_or((0, 0))
}

fn ensure_schema_columns(conn: &Connection) -> MiaoResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(thumb_cache)")?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    if !cols.iter().any(|c| c == "source_hash") {
        conn.execute_batch(
            "ALTER TABLE thumb_cache ADD COLUMN source_hash TEXT NOT NULL DEFAULT '';",
        )?;
    }
    if !cols.iter().any(|c| c == "color_pipe_ver") {
        conn.execute_batch(
            "ALTER TABLE thumb_cache ADD COLUMN color_pipe_ver INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    Ok(())
}

/// 以只读方式查询本地 `{cache_root}/thumb_cache.db` 中已落盘缩略图的 `(source_hash, max_bucket_size)` 列表。
/// 供 NAS 同步补传缩略图与 `sync_pushed_thumbs` 做差集，彻底消除前 64 条未生成资产导致的长尾饥饿。
pub fn list_cached_hash_buckets(cache_root: &Path) -> Vec<(String, u32)> {
    let db_path = cache_root.join("thumb_cache.db");
    if !db_path.is_file() {
        return Vec::new();
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(&db_path, flags) else {
        return Vec::new();
    };
    let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA busy_timeout = 1000;");
    let Ok(mut stmt) = conn.prepare(
        "SELECT source_hash, MAX(bucket_size)
         FROM thumb_cache
         WHERE source_hash != '' AND bucket_size > 0
         GROUP BY source_hash",
    ) else {
        return Vec::new();
    };
    stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u32))
    })
    .ok()
    .map(|rows| rows.flatten().collect())
    .unwrap_or_default()
}

#[inline]
fn atomic_sub(val: &AtomicU64, delta: u64) {
    let mut cur = val.load(Ordering::Relaxed);
    while val
        .compare_exchange_weak(
            cur,
            cur.saturating_sub(delta),
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .is_err()
    {
        cur = val.load(Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn make_record(asset_id: &str, bucket: u32, hash: &str, bytes: u64, ts: i64) -> ThumbCacheRecord {
        ThumbCacheRecord {
            asset_id: asset_id.to_string(),
            file_mtime_ns: 1,
            bucket_size: bucket,
            tier: ThumbTier::Speed,
            thumb_width: 256,
            thumb_height: 256,
            is_cropped: false,
            byte_size: bytes,
            last_accessed_at: ts,
            source_hash: hash.to_string(),
            color_pipe_ver: COLOR_PIPE_VERSION,
        }
    }

    #[test]
    fn concurrent_evict_and_upsert_same_hash_never_leaves_missing_disk_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = Arc::new(CacheStore::new(tmp.path()));
        let index = Arc::new(ThumbCacheIndex::open(tmp.path()).unwrap());

        let shared_hash = "deadbeef01234567";
        let alt_hash = "cafebabe89abcdef";
        let payload = vec![0x52u8; 4096];

        // 预写入热点共享哈希与大量触发配额淘汰的旧条目
        cache.write_bucket_thumb(512, shared_hash, &payload, true).unwrap();
        cache.write_bucket_thumb(512, alt_hash, &payload, true).unwrap();
        index.upsert(&make_record("seed_shared", 512, shared_hash, 4096, 1)).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let idx_evict = Arc::clone(&index);
        let cache_evict = Arc::clone(&cache);
        let stop_evict = Arc::clone(&stop);

        // 淘汰线程持续按小配额（16 KiB，目标 90% = 14.4 KiB，约保留 3 个最新 4 KiB 文件）循环淘汰
        let evictor = std::thread::spawn(move || {
            let mut rounds = 0usize;
            while !stop_evict.load(Ordering::Relaxed) || rounds < 20 {
                let _ = idx_evict.evict_to_quota(&cache_evict, 16 * 1024, 512, ThumbTier::Speed);
                rounds += 1;
            }
        });

        // 切换线程反复在 shared_hash 与 alt_hash 之间做 upsert_with_gc 触发旧文件 GC
        let idx_flip = Arc::clone(&index);
        let cache_flip = Arc::clone(&cache);
        let payload_flip = payload.clone();
        let flipper = std::thread::spawn(move || {
            for i in 0..120i64 {
                let h = if i % 2 == 0 { shared_hash } else { alt_hash };
                let rec = make_record("flip_asset", 512, h, 4096, 10_000 + i);
                idx_flip.write_and_upsert(&cache_flip, &rec, &payload_flip).unwrap();
            }
        });

        // 写入线程持续向同一 (512, shared_hash) 写入新资产行与背景填充行
        for i in 0..160i64 {
            let filler_hash = format!("fill{i:012x}");
            let filler_rec = make_record(&format!("filler_{i}"), 512, &filler_hash, 4096, 100 + i);
            index.write_and_upsert(&cache, &filler_rec, &payload).unwrap();

            let shared_rec =
                make_record(&format!("live_shared_{i}"), 512, shared_hash, 4096, 50_000 + i);
            index.write_and_upsert(&cache, &shared_rec, &payload).unwrap();
        }

        flipper.join().unwrap();
        stop.store(true, Ordering::Relaxed);
        evictor.join().unwrap();

        // 核心不变量：所有仍在 thumb_cache 表中存活的记录，其对应的内容寻址 WebP 文件必须仍存在于磁盘
        let surviving: Vec<(String, u32, String)> = {
            let conn = index.conn.lock();
            let mut stmt = conn
                .prepare("SELECT asset_id, bucket_size, source_hash FROM thumb_cache WHERE source_hash != ''")
                .unwrap();
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?.max(0) as u32,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap()
            .filter_map(Result::ok)
            .collect()
        };
        assert!(!surviving.is_empty(), "应存在存活缩略图记录");
        for (asset_id, bucket, hash) in surviving {
            assert!(
                cache.contains_bucket_thumb(bucket, &hash),
                "存活记录 asset_id={asset_id} 指向的 ({bucket}, {hash}) 磁盘文件被并发淘汰误删"
            );
        }
    }
}
