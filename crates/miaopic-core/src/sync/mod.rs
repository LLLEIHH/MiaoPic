//! Phase 2.3：无服务端增量同步引擎（HLC + Append-only OpLog + 字段级 LWW + BLAKE3 CAS + 瘦客户端按需加载）。
//!
//! 严格遵守 `miaopic_v1_3.md §八` 的三层分离与模式边界：
//! - **绝不同步 `.db` / `.db-wal` / `.db-shm`**，只同步设备隔离的 `oplogs/{device_id}/`、
//!   `thumbs/` 与 `blobs/`
//! - 仅面向**托管库模式（`mode = 'managed'`）**，本地索引库直接返回 `ERR_INVALID_ARGS`
//! - 瘦客户端模式（`thin_client = true`）仅拉取 OpLog 元数据与 WebP 缩略图，
//!   原图在用户双击预览或拖出时经 [`fetch_original_on_demand`] 按需下载并校验 BLAKE3。

pub mod backend;
pub mod cas;
pub mod export;
pub mod hlc;
pub mod merge;
pub mod nas_indexed;
pub mod oplog;

use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{params, OptionalExtension};

use crate::db::roots::{self, RootMode};
use crate::db::{Db, OpenMode};
use crate::error::{MiaoError, MiaoResult};
use crate::media::CacheStore;
use crate::sync::backend::SyncBackend;
use crate::sync::export::export_local_ops;
use crate::sync::hlc::{system_now_ms, HlcClock, HlcTimestamp};
use crate::sync::oplog::{decode_jsonl, encode_jsonl, oplog_segment_key, OpEntry};

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::Unknown(format!("同步引擎 SQLite 错误: {e}"))
}

/// 同步状态诊断快照。
#[derive(Debug, Clone)]
pub struct SyncStatusSnapshot {
    pub is_managed_library: bool,
    pub is_nas_shared: bool,
    pub managed_root_id: Option<String>,
    pub managed_root_path: Option<String>,
    pub nas_root_path: Option<String>,
    pub last_synced_at: i64,
    pub tracked_devices: u32,
}

/// 单次同步执行结果报告。
#[derive(Debug, Clone, Default)]
pub struct SyncRunReport {
    pub device_id: String,
    pub pushed_ops: u32,
    pub pulled_segments: u32,
    pub pulled_ops: u32,
    pub applied_ops: u32,
    pub thumbs_uploaded: u32,
    pub thumbs_downloaded: u32,
    pub blobs_uploaded: u32,
    pub blobs_downloaded: u32,
    pub disk_folders_added: u32,
    pub disk_added: u32,
    pub disk_restored: u32,
    pub disk_offline: u32,
    pub thin_client: bool,
    pub elapsed_ms: u64,
}

/// 按需下载原图结果。
#[derive(Debug, Clone)]
pub struct FetchOriginalOutcome {
    pub asset_id: String,
    pub abs_path: String,
    pub downloaded: bool,
}

/// 查询当前库同步就绪状态（区分托管库、NAS 共享索引库与纯本地索引库）。
pub fn inspect_sync_status(db_path: &Path) -> MiaoResult<SyncStatusSnapshot> {
    if !db_path.is_file() {
        return Ok(SyncStatusSnapshot {
            is_managed_library: false,
            is_nas_shared: false,
            managed_root_id: None,
            managed_root_path: None,
            nas_root_path: None,
            last_synced_at: 0,
            tracked_devices: 0,
        });
    }
    let db = Db::open(db_path, OpenMode::ReadOnly)?;
    let all_roots = roots::list(db.conn())?;
    let managed = all_roots.into_iter().find(|r| r.mode == RootMode::Managed);
    let nas_shared = crate::db::indexed_fs::nas_shared_root(db.conn())?;

    let (last_synced_at, tracked_devices): (i64, u32) = db
        .conn()
        .query_row(
            "SELECT COALESCE(MAX(last_synced_at), 0), COUNT(*) FROM sync_state",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u32)),
        )
        .unwrap_or((0, 0));

    Ok(SyncStatusSnapshot {
        is_managed_library: managed.is_some(),
        is_nas_shared: nas_shared.is_some(),
        managed_root_id: managed.as_ref().map(|r| r.id.clone()),
        managed_root_path: managed.as_ref().map(|r| r.root_path.clone()),
        nas_root_path: nas_shared.map(|(r, _)| r.root_path),
        last_synced_at,
        tracked_devices,
    })
}

/// 执行一次完整的双向增量同步：支持托管库同步与 NAS 共享索引库协同同步。
pub fn sync_now(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
    thin_client: bool,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }
    {
        let probe_db = Db::open(db_path, OpenMode::ReadOnly)?;
        if crate::db::indexed_fs::nas_shared_root(probe_db.conn())?.is_some() {
            let _ = probe_db.close();
            return nas_indexed::sync_nas_indexed_now(db_path, cache_root, backend, dev);
        }
        let _ = probe_db.close();
    }
    let started = Instant::now();
    let mut db = Db::open(db_path, OpenMode::ReadWrite)?;
    merge::ensure_sync_tables(db.conn())?;

    // 模式边界：仅面向托管库模式（miaopic_v1_3.md §八.3）
    let managed = roots::list(db.conn())?
        .into_iter()
        .find(|r| r.mode == RootMode::Managed)
        .ok_or_else(|| {
            MiaoError::InvalidArgs(
                "跨端增量同步仅支持托管库模式（当前为本地索引库，专注单机高速管理）".into(),
            )
        })?;

    let mut report = SyncRunReport {
        device_id: dev.to_string(),
        thin_client,
        ..Default::default()
    };
    let mut clock = HlcClock::new(dev);
    merge::seed_hlc_clock(db.conn(), &mut clock);

    // ---- 1. Pull：拉取其他设备尚未应用的 OpLog 分片，按 HLC 全序合并 ----
    let remote_logs = backend.list_prefix("oplogs")?;
    let mut pending_ops: Vec<(String, Vec<OpEntry>)> = Vec::new();
    for key in remote_logs {
        if !key.ends_with(".jsonl") {
            continue;
        }
        let already: Option<i64> = db
            .conn()
            .query_row(
                "SELECT 1 FROM sync_applied_logs WHERE segment_key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if already.is_some() {
            continue;
        }
        if let Some(bytes) = backend.get(&key)? {
            let entries = decode_jsonl(&bytes)?;
            report.pulled_segments += 1;
            report.pulled_ops += entries.len() as u32;
            pending_ops.push((key, entries));
        }
    }

    if !pending_ops.is_empty() {
        let now_ms = system_now_ms();
        let tx = db.conn_mut().transaction().map_err(db_err)?;
        let mut flat: Vec<OpEntry> = Vec::new();
        let mut seg_keys: Vec<String> = Vec::new();
        for (k, entries) in pending_ops {
            seg_keys.push(k);
            flat.extend(entries);
        }
        flat.sort_by(|a, b| HlcTimestamp::compare_canonical(&a.hlc, &b.hlc));
        for op in &flat {
            if let Ok(parsed) = op.hlc.parse::<HlcTimestamp>() {
                clock.receive(&parsed, now_ms);
            }
            if merge::apply_op(&tx, &managed.id, op)? {
                report.applied_ops += 1;
            }
        }
        for k in &seg_keys {
            tx.execute(
                "INSERT OR IGNORE INTO sync_applied_logs (segment_key, applied_at) VALUES (?1, ?2)",
                params![k, now_ms as i64],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
    }

    // ---- 2. Push：导出本地托管库变更并写入设备隔离目录 `oplogs/{device_id}/` ----
    let local_ops = export_local_ops(db.conn(), &managed.id, &mut clock, dev)?;
    if !local_ops.is_empty() {
        let now_ms = system_now_ms();
        let seq = merge::next_segment_seq(db.conn(), dev, now_ms);
        let seg_key = oplog_segment_key(dev, now_ms, seq);
        let bytes = encode_jsonl(&local_ops)?;
        backend.put_atomic(&seg_key, &bytes)?;
        let tx = db.conn_mut().transaction().map_err(db_err)?;
        merge::record_local_op_watermarks(&tx, &local_ops)?;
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
        report.pushed_ops = local_ops.len() as u32;
    }

    // ---- 3. CAS：同步缩略图与原图（瘦客户端跳过原图批量下载，留待按需拉取） ----
    let cache = CacheStore::new(cache_root);
    let managed_dir = PathBuf::from(&managed.root_path);
    let assets: Vec<(String, String, String)> = {
        let mut stmt = db
            .conn()
            .prepare(
                "SELECT file_hash, ext, rel_path FROM assets
                 WHERE root_id = ?1 AND is_trashed = 0",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![managed.id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        rows
    };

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
        if cas::upload_blob_if_missing(backend, &hash, &ext, &local_orig)? {
            report.blobs_uploaded += 1;
        } else if !thin_client
            && !local_orig.is_file()
            && backend.exists(&cas::blob_key(&hash, &ext)?)?
            && cas::download_blob_on_demand(backend, &hash, &ext, &local_orig)?
        {
            report.blobs_downloaded += 1;
        }
    }

    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// 瘦客户端按需拉取单张原图（双击看原图 / 拖出外部软件时触发）。
pub fn fetch_original_on_demand(
    db_path: &Path,
    backend: &dyn SyncBackend,
    asset_id: &str,
) -> MiaoResult<FetchOriginalOutcome> {
    let db = Db::open(db_path, OpenMode::ReadOnly)?;
    let row: Option<(String, String, String, String, String)> = db
        .conn()
        .query_row(
            "SELECT a.file_hash, a.ext, a.rel_path, r.root_path, r.mode
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1",
            params![asset_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(db_err)?;

    let Some((file_hash, ext, rel_path, root_path, mode)) = row else {
        return Err(MiaoError::AssetNotFound(asset_id.to_string()));
    };
    if mode != "managed" {
        return Err(MiaoError::InvalidArgs(
            "仅托管库素材支持瘦客户端按需拉取原图".into(),
        ));
    }

    let target = PathBuf::from(&root_path).join(rel_path.replace('/', std::path::MAIN_SEPARATOR_STR));
    let downloaded = cas::download_blob_on_demand(backend, &file_hash, &ext, &target)?;
    Ok(FetchOriginalOutcome {
        asset_id: asset_id.to_string(),
        abs_path: target.to_string_lossy().to_string(),
        downloaded,
    })
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
