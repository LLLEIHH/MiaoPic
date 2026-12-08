//! 统一托管库与 NAS 共享索引库的增量同步引擎（Phase 5）。
//!
//! 两种模式共用同一套基于 `sync_change_log`（SQLite 触发器）+ HLC 水位 + 延迟外键收敛的内核：
//! 1. **短 RW 锁（Pull 前）**：采集 `seq <= captured_seq` 的本机待推增量并预写 `sync_field_hlc` 水位；
//! 2. **无锁 Pull**：拉取其他设备未应用的 `oplogs/` 分片；
//! 3. **短 RW 锁（合并 + 可选 NAS 扫盘）**：先吸收 Pull 期间新增的并发 UI 编辑并预写水位，
//!    再在 `with_sync_suppressed` 下按 HLC 全序合并远端 OpLog（含多轮 FK 收敛与漂移过滤）；
//!    NAS 模式紧接着在未屏蔽触发器状态下执行增量扫盘，自动将新发现文件/目录纳入本次待推增量；
//! 4. **无锁 Push + 短 RW 提交**：原子推送本次 OpLog 分片后，**仅删除 `seq <= captured_seq`**，
//!    确保 Push 期间发生的任何并发 UI 编辑（`seq > captured_seq`）毫发无损留待下轮推送；
//! 5. **无锁 CAS 同步**：托管模式流式同步缩略图与原图（遵守 `thin_client`），NAS 模式增量共享桶缩略图。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::params;

use crate::db::pool;
use crate::error::{MiaoError, MiaoResult};
use crate::media::CacheStore;
use crate::sync::backend::SyncBackend;
use crate::sync::cas;
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::merge;
use crate::sync::nas_scan;
use crate::sync::oplog::{decode_jsonl, encode_jsonl, oplog_segment_key, OpEntry};
use crate::sync::tracker;
use crate::sync::SyncRunReport;

/// NAS 模式每轮同步最多增量探测上传的本地桶缩略图数量，避免阻塞 OpLog 同步。
const MAX_SYNC_THUMB_PROBES: u32 = 64;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("统一同步引擎 SQLite 错误: {e}"))
}

/// 统一同步引擎运行模式。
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
            SyncMode::Managed { root_id, .. } | SyncMode::NasIndexed { root_id, .. } => root_id,
        }
    }

    fn thin_client(&self) -> bool {
        match self {
            SyncMode::Managed { thin_client, .. } => *thin_client,
            SyncMode::NasIndexed { .. } => false,
        }
    }
}

/// 执行一次完整的统一双向增量同步（适用于托管库与 NAS 共享索引库）。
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
    let started = Instant::now();
    let mut report = SyncRunReport {
        device_id: dev.to_string(),
        thin_client: mode.thin_client(),
        ..Default::default()
    };
    let mut clock = HlcClock::new(dev);
    let root_id = mode.root_id().to_string();

    // ---- 1. 短 RW 锁：准备同步表、采集 Pull 前本机增量并预写本机水位 ----
    let (mut captured_seq, mut local_ops, applied_keys) = pool::with_rw(db_path, |db| {
        merge::ensure_sync_tables(db.conn())?;
        merge::seed_hlc_clock(db.conn(), &mut clock);

        let seq = tracker::max_change_seq(db.conn())?;
        let bootstrapped = tracker::is_bootstrapped(db.conn())?;
        let ops = if !bootstrapped {
            // 首次同步：一次性扫描既有行作为初始引导（跳过默认零值），同时包含已产生的增量删除
            let mut init_ops = tracker::collect_bootstrap_ops(db.conn(), &root_id, &mut clock, dev)?;
            if seq > 0 {
                let extra = tracker::materialize_dirty_ops(
                    db.conn(),
                    &root_id,
                    0,
                    seq,
                    &mut clock,
                    dev,
                )?;
                for op in extra {
                    if matches!(
                        op.kind,
                        crate::sync::oplog::OpKind::AssetDelete { .. }
                            | crate::sync::oplog::OpKind::FolderDelete { .. }
                            | crate::sync::oplog::OpKind::BoardDelete { .. }
                            | crate::sync::oplog::OpKind::BoardNodeDelete { .. }
                            | crate::sync::oplog::OpKind::AnnotationDelete { .. }
                            | crate::sync::oplog::OpKind::AssetTagSet { present: false, .. }
                            | crate::sync::oplog::OpKind::AssetFolderSet { present: false, .. }
                            | crate::sync::oplog::OpKind::PluginMetaSet { present: false, .. }
                    ) {
                        init_ops.push(op);
                    }
                }
            }
            init_ops
        } else {
            tracker::materialize_dirty_ops(db.conn(), &root_id, 0, seq, &mut clock, dev)?
        };

        if !ops.is_empty() {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            merge::record_local_op_watermarks(&tx, &ops)?;
            tx.commit().map_err(db_err)?;
        }

        let mut stmt = db
            .conn()
            .prepare("SELECT segment_key FROM sync_applied_logs")
            .map_err(db_err)?;
        let keys: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(db_err)?;

        Ok((seq, ops, keys))
    })?;

    // ---- 2a. 无锁 Pull：拉取其他设备尚未应用的 OpLog 分片 ----
    let remote_logs = backend.list_prefix("oplogs")?;
    let mut pending_segments: Vec<(String, Vec<OpEntry>)> = Vec::new();
    for key in remote_logs {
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

    // ---- 2b. 短 RW 锁：吸收 Pull 期间的并发 UI 编辑 → 屏蔽触发器合并远端 OpLog → 可选 NAS 扫盘 → 准备 Push 载荷 ----
    let push_payload = pool::with_rw(db_path, |db| {
        // 先检查 Pull 期间是否有并发 UI 写入（seq > captured_seq），提前物化并落水位保护其不被旧远端覆盖
        let mid_seq = tracker::max_change_seq(db.conn())?;
        if mid_seq > captured_seq {
            let concurrent_ops = tracker::materialize_dirty_ops(
                db.conn(),
                &root_id,
                captured_seq,
                mid_seq,
                &mut clock,
                dev,
            )?;
            if !concurrent_ops.is_empty() {
                let tx = db.conn_mut().transaction().map_err(db_err)?;
                merge::record_local_op_watermarks(&tx, &concurrent_ops)?;
                tx.commit().map_err(db_err)?;
                local_ops.extend(concurrent_ops);
            }
            captured_seq = mid_seq;
        }

        // 无论本次是否有新远端分片，若历史延迟队列非空也一并尝试收敛
        let has_deferred: bool = db
            .conn()
            .query_row("SELECT EXISTS(SELECT 1 FROM sync_deferred_ops)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            != 0;

        if !pending_segments.is_empty() || has_deferred {
            let now_ms = system_now_ms();
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            let mut flat: Vec<OpEntry> = Vec::new();
            let mut seg_keys: Vec<String> = Vec::new();
            for (k, entries) in pending_segments {
                seg_keys.push(k);
                flat.extend(entries);
            }
            let applied = tracker::with_sync_suppressed(&tx, || {
                merge::apply_remote_batch(&tx, &root_id, flat, &mut clock, now_ms)
            })?;
            report.applied_ops += applied;

            for k in &seg_keys {
                tx.execute(
                    "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                    params![k, now_ms as i64],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
        }

        // NAS 模式：在触发器保持激活状态下执行增量扫盘，自动将新目录/新图/替换图记入 sync_change_log
        if let SyncMode::NasIndexed {
            ref root_path,
            ref nas_library_id,
            ..
        } = mode
        {
            let disk_stats = nas_scan::scan_nas_disk(
                db.conn_mut(),
                &root_id,
                Path::new(root_path),
                nas_library_id,
            )?;
            report.disk_folders_added = disk_stats.folders_added;
            report.disk_added = disk_stats.assets_added;
            report.disk_restored = disk_stats.assets_restored;
            report.disk_offline = disk_stats.assets_marked_offline;

            let post_scan_seq = tracker::max_change_seq(db.conn())?;
            if post_scan_seq > captured_seq {
                let scan_ops = tracker::materialize_dirty_ops(
                    db.conn(),
                    &root_id,
                    captured_seq,
                    post_scan_seq,
                    &mut clock,
                    dev,
                )?;
                if !scan_ops.is_empty() {
                    let tx = db.conn_mut().transaction().map_err(db_err)?;
                    merge::record_local_op_watermarks(&tx, &scan_ops)?;
                    tx.commit().map_err(db_err)?;
                    local_ops.extend(scan_ops);
                }
                captured_seq = post_scan_seq;
            }
        }

        // 若多阶段产生了同 HLC 顺序调整，确保输出按规范 HLC 升序
        local_ops.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.hlc, &b.hlc));

        let payload = if !local_ops.is_empty() {
            let now_ms = system_now_ms();
            let seq = merge::next_segment_seq(db.conn(), dev, now_ms);
            let seg_key = oplog_segment_key(dev, now_ms, seq);
            let bytes = encode_jsonl(&local_ops)?;
            Some((seg_key, now_ms, bytes, local_ops.len() as u32))
        } else {
            None
        };
        Ok(payload)
    })?;

    // ---- 3. 无锁 Push + 短 RW 锁提交游标（仅删除 seq <= captured_seq，保留 Push 期间新并发编辑！）----
    if let Some((seg_key, now_ms, bytes, pushed_count)) = push_payload {
        backend.put_atomic(&seg_key, &bytes)?;
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            tracker::clear_change_log_up_to(&tx, captured_seq)?;
            tracker::mark_bootstrapped(&tx)?;
            tx.execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![seg_key, now_ms as i64],
            )
            .map_err(db_err)?;
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET
                   last_oplog_key = excluded.last_oplog_key,
                   last_synced_at = excluded.last_synced_at",
                params![dev, seg_key, now_ms as i64],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })?;
        report.pushed_ops = pushed_count;
    } else {
        let now_ms = system_now_ms();
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            tracker::clear_change_log_up_to(&tx, captured_seq)?;
            tracker::mark_bootstrapped(&tx)?;
            tx.execute(
                "INSERT INTO sync_state (device_id, last_oplog_key, last_synced_at)
                 VALUES (?1, COALESCE((SELECT last_oplog_key FROM sync_state WHERE device_id = ?1), ''), ?2)
                 ON CONFLICT(device_id) DO UPDATE SET
                   last_synced_at = excluded.last_synced_at",
                params![dev, now_ms as i64],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })?;
    }

    // ---- 4. 无锁 CAS 传输 ----
    match mode {
        SyncMode::Managed {
            root_id,
            root_path,
            thin_client,
        } => {
            sync_managed_cas(
                db_path,
                cache_root,
                backend,
                &root_id,
                Path::new(&root_path),
                thin_client,
                &mut report,
            )?;
        }
        SyncMode::NasIndexed { root_id, .. } => {
            sync_nas_thumbs(db_path, cache_root, backend, &root_id, &mut report)?;
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// 托管库模式：流式同步缩略图与原图（遵守 `thin_client` 边界，跳过已确认上传的不可变 CAS 对象）。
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
    let (assets, known_pushed_blobs): (Vec<(String, String, String)>, HashSet<String>) =
        pool::with_ro(db_path, |db| {
            let mut stmt = db
                .conn()
                .prepare(
                    "SELECT file_hash, ext, rel_path FROM assets
                     WHERE root_id = ?1 AND is_trashed = 0 AND file_hash != ''",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![managed_root_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;

            let mut bstmt = db
                .conn()
                .prepare("SELECT blob_key FROM sync_pushed_blobs")
                .map_err(db_err)?;
            let pushed: HashSet<String> = bstmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<Result<HashSet<_>, _>>()
                .map_err(db_err)?;
            Ok((rows, pushed))
        })?;

    let mut newly_confirmed_blobs: Vec<String> = Vec::new();
    for (hash, ext, rel_path) in assets {
        let local_thumb = cache
            .find_any_thumb(&hash)
            .map(|(_, p, _)| p)
            .unwrap_or_else(|| {
                cache
                    .path_for(crate::media::CacheKind::Thumb, &hash)
                    .unwrap_or_default()
            });
        if !local_thumb.as_os_str().is_empty() {
            if cas::upload_thumb_if_missing(backend, &hash, &local_thumb)? {
                report.thumbs_uploaded += 1;
            } else if cas::download_thumb_if_missing(backend, &hash, &local_thumb)? {
                report.thumbs_downloaded += 1;
            }
        }

        let local_orig = managed_dir.join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Ok(bkey) = cas::blob_key(&hash, &ext) else {
            continue;
        };

        if local_orig.is_file() {
            if !known_pushed_blobs.contains(&bkey) {
                if cas::upload_blob_if_missing(backend, &hash, &ext, &local_orig)? {
                    report.blobs_uploaded += 1;
                }
                newly_confirmed_blobs.push(bkey);
            }
        } else if !thin_client
            && backend.exists(&bkey)?
            && cas::download_blob_on_demand(backend, &hash, &ext, &local_orig)?
        {
            report.blobs_downloaded += 1;
            if !known_pushed_blobs.contains(&bkey) {
                newly_confirmed_blobs.push(bkey);
            }
        }
    }

    if !newly_confirmed_blobs.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            {
                let mut ins = tx
                    .prepare("INSERT OR IGNORE INTO sync_pushed_blobs (blob_key) VALUES (?1)")
                    .map_err(db_err)?;
                for k in &newly_confirmed_blobs {
                    let _ = ins.execute(params![k]);
                }
            }
            tx.commit().map_err(db_err)?;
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
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT DISTINCT a.file_hash
                 FROM assets a
                 LEFT JOIN sync_pushed_thumbs s ON s.file_hash = a.file_hash
                 WHERE a.root_id = ?1 AND a.is_trashed = 0 AND a.is_offline = 0
                   AND a.file_hash != '' AND s.file_hash IS NULL
                 ORDER BY a.imported_at DESC
                 LIMIT ?2",
            )
            .map_err(db_err)?;
        let rows: Vec<String> = stmt
            .query_map(
                params![nas_root_id, i64::from(MAX_SYNC_THUMB_PROBES)],
                |r| r.get(0),
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        Ok(rows)
    })?;

    if unpushed_hashes.is_empty() {
        return Ok(());
    }

    let mut newly_recorded: Vec<(String, u32)> = Vec::new();
    for hash in unpushed_hashes {
        let mut local_best: Option<(u32, PathBuf)> = None;
        for &b in crate::media::STANDARD_BUCKETS.iter().rev() {
            if cache.contains_bucket_thumb(b, &hash) {
                if let Ok(p) = cache.bucket_thumb_path(b, &hash) {
                    local_best = Some((b, p));
                    break;
                }
            }
        }
        if let Some((local_bucket, local_path)) = local_best {
            if let Ok(uploaded) =
                cas::upload_bucket_thumb_if_missing(backend, local_bucket, &hash, &local_path)
            {
                if uploaded {
                    report.thumbs_uploaded += 1;
                }
                newly_recorded.push((hash, local_bucket));
            }
        }
    }

    if !newly_recorded.is_empty() {
        pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction().map_err(db_err)?;
            {
                let mut ins = tx
                    .prepare(
                        "INSERT INTO sync_pushed_thumbs (file_hash, bucket) VALUES (?1, ?2)
                         ON CONFLICT(file_hash) DO UPDATE SET bucket = MAX(bucket, excluded.bucket)",
                    )
                    .map_err(db_err)?;
                for (h, b) in newly_recorded {
                    let _ = ins.execute(params![h, i64::from(b)]);
                }
            }
            tx.commit().map_err(db_err)?;
            Ok(())
        })?;
    }

    Ok(())
}
