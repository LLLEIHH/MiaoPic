//! 统一托管库与 NAS 共享索引库的增量同步引擎：
//! 1. 短 RW 锁采集 `seq <= captured_seq` 本机待推增量并预写水位；
//! 2. 无锁 Pull 远端 OpLog 分片；
//! 3. 短 RW 锁吸收并发 UI 编辑 + `with_sync_suppressed` 合并远端 OpLog；
//! 4. NAS 模式无锁两阶段增量扫盘 + 短 RW 锁吸收新增增量；
//! 5. 无锁 Push + 短 RW 锁仅清理 `seq <= captured_seq`；
//! 6. 无锁 CAS 缩略图/原图同步（遵守 `thin_client` 与 `sync_pushed_*` 缓存）。

use std::collections::HashSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use rusqlite::{params, Connection};

use crate::db::pool;
use crate::error::{MiaoError, MiaoResult};
use crate::media::CacheStore;
use crate::sync::backend::SyncBackend;
use crate::sync::cas;
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::merge;
use crate::sync::nas_scan;
use crate::sync::oplog::{decode_jsonl, encode_jsonl, oplog_segment_key, OpEntry, OpKind};
use crate::sync::tracker;
use crate::sync::SyncRunReport;

const MAX_SYNC_THUMB_PROBES: u32 = 64;

static SYNC_IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

struct SyncRunGuard(String);

impl SyncRunGuard {
    fn acquire(db_path: &Path) -> MiaoResult<Self> {
        let key = crate::db::indexed_fs::normalize_path_key(db_path);
        let mut set = SYNC_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        if !set.insert(key.clone()) {
            return Err(MiaoError::DbLocked("该素材库已有同步任务正在执行，请稍后再试".into()));
        }
        Ok(Self(key))
    }
}

impl Drop for SyncRunGuard {
    fn drop(&mut self) {
        let mut set = SYNC_IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(&self.0);
    }
}

pub(crate) enum SyncMode {
    Managed {
        root_id: String,
        root_path: String,
        thin_client: bool,
    },
    NasIndexed {
        root_id: String,
        root_path: String,
        nas_library_id: String,
    },
}

impl SyncMode {
    fn root_id(&self) -> &str {
        match self {
            Self::Managed { root_id, .. } | Self::NasIndexed { root_id, .. } => root_id,
        }
    }

    fn thin_client(&self) -> bool {
        matches!(self, Self::Managed { thin_client: true, .. })
    }
}

fn is_delete_op(kind: &OpKind) -> bool {
    matches!(
        kind,
        OpKind::AssetDelete { .. }
            | OpKind::FolderDelete { .. }
            | OpKind::BoardDelete { .. }
            | OpKind::BoardNodeDelete { .. }
            | OpKind::AnnotationDelete { .. }
            | OpKind::AssetTagSet { present: false, .. }
            | OpKind::AssetFolderSet { present: false, .. }
            | OpKind::PluginMetaSet { present: false, .. }
    )
}

/// 吸收 `(captured_seq, max_seq]` 新增并发变更并提前写入水位，保护其不被更旧远端 OpLog 覆盖，同时精确记录本根目录已消费的日志序号。
fn absorb_dirty_since(
    conn: &mut Connection,
    root_id: &str,
    captured_seq: &mut i64,
    clock: &mut HlcClock,
    dev: &str,
    local_ops: &mut Vec<OpEntry>,
    consumed_seqs: &mut Vec<i64>,
) -> MiaoResult<()> {
    let cur_seq = tracker::max_change_seq(conn)?;
    if cur_seq > *captured_seq {
        let extra =
            tracker::materialize_dirty_ops_scoped(conn, root_id, *captured_seq, cur_seq, clock, dev)?;
        consumed_seqs.extend_from_slice(&extra.consumed_seqs);
        if !extra.ops.is_empty() {
            let tx = conn.transaction()?;
            merge::record_local_op_watermarks(&tx, &extra.ops)?;
            tx.commit()?;
            local_ops.extend(extra.ops);
        }
        *captured_seq = cur_seq;
    }
    Ok(())
}

fn record_pushed_thumbs(tx: &Connection, thumbs: &[(String, u32)]) -> MiaoResult<()> {
    if thumbs.is_empty() {
        return Ok(());
    }
    let mut stmt = tx.prepare_cached(
        "INSERT INTO sync_pushed_thumbs (file_hash, bucket) VALUES (?1, ?2)
         ON CONFLICT(file_hash) DO UPDATE SET bucket = MAX(bucket, excluded.bucket)",
    )?;
    for (h, b) in thumbs {
        let _ = stmt.execute(params![h, i64::from(*b)]);
    }
    Ok(())
}

/// 执行一次完整的统一双向增量同步。
pub(crate) fn run_incremental_sync(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
    mode: SyncMode,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }
    let _sync_guard = SyncRunGuard::acquire(db_path)?;
    let started = Instant::now();
    let mut report = SyncRunReport {
        device_id: dev.to_string(),
        thin_client: mode.thin_client(),
        ..Default::default()
    };
    let mut clock = HlcClock::new(dev);
    let root_id = mode.root_id().to_string();

    // 1. 短 RW 锁：准备同步表、采集 Pull 前本机增量并预写水位
    let (mut captured_seq, mut local_ops, mut consumed_seqs, applied_keys) =
        pool::with_rw(db_path, |db| {
            merge::ensure_sync_tables(db.conn())?;
            merge::seed_hlc_clock(db.conn(), &mut clock);

            let seq = tracker::max_change_seq(db.conn())?;
            let (ops, seqs) = if !tracker::is_bootstrapped_for_root(db.conn(), &root_id)? {
                let mut init =
                    tracker::collect_bootstrap_ops(db.conn(), &root_id, &mut clock, dev)?;
                let mut c_seqs = Vec::new();
                if seq > 0 {
                    let extra = tracker::materialize_dirty_ops_scoped(
                        db.conn(),
                        &root_id,
                        0,
                        seq,
                        &mut clock,
                        dev,
                    )?;
                    c_seqs = extra.consumed_seqs;
                    init.extend(extra.ops.into_iter().filter(|op| is_delete_op(&op.kind)));
                }
                (init, c_seqs)
            } else {
                let mat = tracker::materialize_dirty_ops_scoped(
                    db.conn(),
                    &root_id,
                    0,
                    seq,
                    &mut clock,
                    dev,
                )?;
                (mat.ops, mat.consumed_seqs)
            };

            if !ops.is_empty() {
                let tx = db.conn_mut().transaction()?;
                merge::record_local_op_watermarks(&tx, &ops)?;
                tx.commit()?;
            }

            let mut stmt = db.conn().prepare("SELECT segment_key FROM sync_applied_logs")?;
            let keys: HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<_, _>>()?;
            Ok((seq, ops, seqs, keys))
        })?;

    // 2a. 无锁 Pull 远端未应用 OpLog 分片
    let mut pending_segments: Vec<(String, Vec<OpEntry>)> = Vec::new();
    for key in backend.list_prefix("oplogs")? {
        if !key.ends_with(".jsonl") || applied_keys.contains(&key) {
            continue;
        }
        if let Some(bytes) = backend.get(&key)? {
            let entries = decode_jsonl(&bytes)?;
            report.pulled_segments += 1;
            report.pulled_ops += entries.len() as u32;
            pending_segments.push((key, entries));
        }
    }

    // 2b. 短 RW 锁：吸收 Pull 期间并发编辑 → 屏蔽触发器合并远端 OpLog
    pool::with_rw(db_path, |db| {
        absorb_dirty_since(
            db.conn_mut(),
            &root_id,
            &mut captured_seq,
            &mut clock,
            dev,
            &mut local_ops,
            &mut consumed_seqs,
        )?;
        let has_deferred = db
            .conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM sync_deferred_ops)", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            != 0;
        if !pending_segments.is_empty() || has_deferred {
            let now_ms = system_now_ms();
            let tx = db.conn_mut().transaction()?;
            let mut flat = Vec::new();
            let mut seg_keys = Vec::with_capacity(pending_segments.len());
            for (k, entries) in pending_segments {
                seg_keys.push(k);
                flat.extend(entries);
            }
            report.applied_ops += tracker::with_sync_suppressed(&tx, || {
                merge::apply_remote_batch(&tx, &root_id, flat, &mut clock, now_ms)
            })?;
            for k in &seg_keys {
                tx.execute(
                    "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                    params![k, now_ms as i64],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    })?;

    // 2c. NAS 模式：无锁两阶段增量扫盘
    if let SyncMode::NasIndexed { ref root_path, ref nas_library_id, .. } = mode {
        let s = nas_scan::scan_nas_disk_pooled(db_path, &root_id, Path::new(root_path), nas_library_id)?;
        report.disk_folders_added = s.folders_added;
        report.disk_added = s.assets_added;
        report.disk_restored = s.assets_restored;
        report.disk_offline = s.assets_marked_offline;
    }

    // 2d. 短 RW 锁：吸收扫盘/并发编辑新增增量并准备 Push 载荷
    let push_payload = pool::with_rw(db_path, |db| {
        absorb_dirty_since(
            db.conn_mut(),
            &root_id,
            &mut captured_seq,
            &mut clock,
            dev,
            &mut local_ops,
            &mut consumed_seqs,
        )?;
        local_ops.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.hlc, &b.hlc));
        if local_ops.is_empty() {
            return Ok(None);
        }
        let now_ms = system_now_ms();
        let seq = merge::next_segment_seq(db.conn(), dev, now_ms);
        let seg_key = oplog_segment_key(dev, now_ms, seq);
        Ok(Some((seg_key, now_ms, encode_jsonl(&local_ops)?, local_ops.len() as u32)))
    })?;

    // 3. 无锁 Push + 短 RW 锁提交游标（仅精确删除本根目录已消费的 seq，保留其他根目录未推编辑）
    let pushed_meta = if let Some((seg_key, now_ms, bytes, count)) = push_payload {
        backend.put_atomic(&seg_key, &bytes)?;
        report.pushed_ops = count;
        Some((seg_key, now_ms))
    } else {
        None
    };
    let state_now = pushed_meta.as_ref().map_or_else(system_now_ms, |(_, t)| *t) as i64;
    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        tracker::clear_change_log_seqs(&tx, &consumed_seqs)?;
        tracker::mark_bootstrapped_for_root(&tx, &root_id)?;
        if let Some((ref seg_key, _)) = pushed_meta {
            tx.execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![seg_key, state_now],
            )?;
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET last_oplog_key = excluded.last_oplog_key, last_synced_at = excluded.last_synced_at",
                params![dev, seg_key, state_now],
            )?;
        } else {
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, COALESCE((SELECT last_oplog_key FROM sync_state WHERE device_id = ?1), ''), ?2)
                 ON CONFLICT(device_id) DO UPDATE SET last_synced_at = excluded.last_synced_at",
                params![dev, state_now],
            )?;
        }
        tx.commit()?;
        Ok(())
    })?;

    // 4. 无锁 CAS 传输
    match mode {
        SyncMode::Managed { root_id, root_path, thin_client } => {
            sync_managed_cas(db_path, cache_root, backend, &root_id, Path::new(&root_path), thin_client, &mut report)?;
        }
        SyncMode::NasIndexed { root_id, .. } => {
            sync_nas_thumbs(db_path, cache_root, backend, &root_id, &mut report)?;
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// 托管库模式：流式同步缩略图与原图（遵守 `thin_client` 边界与已推送缓存）。
fn sync_managed_cas(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    managed_root_id: &str,
    managed_dir: &Path,
    thin_client: bool,
    report: &mut SyncRunReport,
) -> MiaoResult<()> {
    let cache = CacheStore::new(cache_root);
    let (assets, known_pushed_blobs, known_pushed_thumbs) = pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare_cached(
            "SELECT file_hash, ext, rel_path, file_size FROM assets WHERE root_id = ?1 AND is_trashed = 0 AND file_hash != ''",
        )?;
        let rows: Vec<(String, String, String, i64)> = stmt
            .query_map(params![managed_root_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        let pushed_blobs: HashSet<String> = db
            .conn()
            .prepare_cached("SELECT blob_key FROM sync_pushed_blobs")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let pushed_thumbs: HashSet<String> = db
            .conn()
            .prepare_cached("SELECT file_hash FROM sync_pushed_thumbs")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok((rows, pushed_blobs, pushed_thumbs))
    })?;

    let mut newly_blobs = Vec::new();
    let mut newly_thumbs = Vec::new();
    for (hash, ext, rel_path, expected_size) in assets {
        // 仅 stat 探测本地缩略图（零字节读盘）
        if let Some((local_bucket, local_thumb)) = cache.find_any_thumb_path(&hash) {
            if !known_pushed_thumbs.contains(&hash) {
                if cas::upload_thumb_if_missing(backend, &hash, &local_thumb)? {
                    report.thumbs_uploaded += 1;
                }
                newly_thumbs.push((hash.clone(), local_bucket));
            }
        } else if let Ok(target_thumb) = cache.path_for(crate::media::CacheKind::Thumb, &hash) {
            if cas::download_thumb_if_missing(backend, &hash, &target_thumb)? {
                report.thumbs_downloaded += 1;
                if !known_pushed_thumbs.contains(&hash) {
                    newly_thumbs.push((hash.clone(), 384));
                }
            }
        }

        let (Ok(local_orig), Ok(bkey)) = (super::safe_join_root(managed_dir, &rel_path), cas::blob_key(&hash, &ext)) else {
            continue;
        };
        let is_known_blob = known_pushed_blobs.contains(&bkey);
        if let Some(fs_meta) = std::fs::metadata(&local_orig).ok().filter(|m| m.is_file()) {
            if is_known_blob {
                // 已入 CAS 且记录于 sync_pushed_blobs 的不可变对象：仅校验 stat 尺寸，避免每轮同步全库重哈希
                if thin_client
                    || expected_size <= 0
                    || fs_meta.len() == expected_size as u64
                    || cas::file_matches_hash(&local_orig, &hash).unwrap_or(false)
                {
                    continue;
                }
            } else {
                match cas::upload_blob_single_pass(backend, &hash, &ext, &local_orig)? {
                    cas::BlobUploadState::Uploaded => {
                        report.blobs_uploaded += 1;
                        newly_blobs.push(bkey);
                        continue;
                    }
                    cas::BlobUploadState::AlreadyRemote => {
                        newly_blobs.push(bkey);
                        continue;
                    }
                    cas::BlobUploadState::LocalMismatch => {}
                }
            }
        }
        // 本地缺失或陈旧字节：非瘦客户端在远端存在时拉取覆盖
        if !thin_client
            && backend.exists(&bkey)?
            && cas::download_blob_on_demand(backend, &hash, &ext, &local_orig)?
        {
            report.blobs_downloaded += 1;
            if !is_known_blob {
                newly_blobs.push(bkey);
            }
        }
    }

    if !newly_blobs.is_empty() || !newly_thumbs.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            if !newly_blobs.is_empty() {
                let mut ins = tx.prepare_cached("INSERT OR IGNORE INTO sync_pushed_blobs (blob_key) VALUES (?1)")?;
                for k in &newly_blobs {
                    let _ = ins.execute(params![k]);
                }
            }
            record_pushed_thumbs(&tx, &newly_thumbs)?;
            tx.commit()?;
            Ok(())
        })?;
    }
    Ok(())
}

/// NAS 共享索引模式：增量补齐未上云的本地桶缩略图（绝不复制原图）。
fn sync_nas_thumbs(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    nas_root_id: &str,
    report: &mut SyncRunReport,
) -> MiaoResult<()> {
    let cache = CacheStore::new(cache_root);
    let unpushed_hashes: Vec<String> = pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare(
            "SELECT DISTINCT a.file_hash
             FROM assets a
             LEFT JOIN sync_pushed_thumbs s ON s.file_hash = a.file_hash
             WHERE a.root_id = ?1 AND a.is_trashed = 0 AND a.is_offline = 0
               AND a.file_hash != '' AND s.file_hash IS NULL
             ORDER BY a.imported_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![nas_root_id, i64::from(MAX_SYNC_THUMB_PROBES)], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    })?;
    if unpushed_hashes.is_empty() {
        return Ok(());
    }

    let mut newly_recorded = Vec::new();
    for hash in unpushed_hashes {
        let local_best = crate::media::STANDARD_BUCKETS
            .iter()
            .rev()
            .find_map(|&b| cache.contains_bucket_thumb(b, &hash).then(|| cache.bucket_thumb_path(b, &hash).ok().map(|p| (b, p))).flatten());
        if let Some((bucket, path)) = local_best {
            if let Ok(uploaded) = cas::upload_bucket_thumb_if_missing(backend, bucket, &hash, &path) {
                if uploaded {
                    report.thumbs_uploaded += 1;
                }
                newly_recorded.push((hash, bucket));
            }
        }
    }

    if !newly_recorded.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            record_pushed_thumbs(&tx, &newly_recorded)?;
            tx.commit()?;
            Ok(())
        })?;
    }
    Ok(())
}
