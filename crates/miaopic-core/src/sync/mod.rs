//! Phase 2.3 + Phase 5：无服务端统一增量同步引擎（本地变更跟踪 + HLC + Append-only OpLog + 字段级 LWW + 流式 BLAKE3 CAS + 瘦客户端按需加载）。
//!
//! 严格遵守三层分离与模式边界：
//! - **绝不同步 `.db` / `.db-wal` / `.db-shm`**，只同步设备隔离的 `oplogs/{device_id}/`、
//!   `thumbs/` 与 `blobs/`
//! - 支持**托管库模式（`mode = 'managed'`）**与 **NAS 共享索引库**，纯本地索引库直接返回 `ERR_INVALID_ARGS`
//! - 瘦客户端模式（`thin_client = true`）仅拉取 OpLog 元数据与 WebP 缩略图，
//!   原图在用户双击预览或拖出时经 [`fetch_original_on_demand`] 流式按需下载并校验 BLAKE3。

pub mod backend;
pub mod cas;
pub mod engine;
pub mod export;
pub mod hlc;
pub mod merge;
pub mod nas_indexed;
pub mod nas_manifest;
pub mod nas_scan;
pub mod oplog;
pub mod tracker;

use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};

use crate::db::pool;
use crate::db::roots::{self, RootMode};
use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;
use crate::sync::engine::{run_incremental_sync, SyncMode};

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
    pool::with_ro(db_path, |db| {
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
    })
}

/// 执行一次完整的双向增量同步：统一驱动托管库与 NAS 共享索引库。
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

    let mode = pool::with_ro(db_path, |db| {
        if let Some((nas_root, nas_library_id)) = crate::db::indexed_fs::nas_shared_root(db.conn())?
        {
            return Ok(SyncMode::NasIndexed {
                root_id: nas_root.id,
                root_path: nas_root.root_path,
                nas_library_id,
            });
        }
        let managed = roots::list(db.conn())?
            .into_iter()
            .find(|r| r.mode == RootMode::Managed)
            .ok_or_else(|| {
                MiaoError::InvalidArgs(
                    "跨端增量同步仅支持托管库模式（当前为本地索引库，专注单机高速管理）".into(),
                )
            })?;
        Ok(SyncMode::Managed {
            root_id: managed.id,
            root_path: managed.root_path,
            thin_client,
        })
    })?;

    run_incremental_sync(db_path, cache_root, backend, dev, mode)
}

/// 瘦客户端按需流式拉取单张原图（双击看原图 / 拖出外部软件时触发）。
pub fn fetch_original_on_demand(
    db_path: &Path,
    backend: &dyn SyncBackend,
    asset_id: &str,
) -> MiaoResult<FetchOriginalOutcome> {
    let row: Option<(String, String, String, String, String)> = pool::with_ro(db_path, |db| {
        db.conn()
            .query_row(
                "SELECT a.file_hash, a.ext, a.rel_path, r.root_path, r.mode
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                params![asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(db_err)
    })?;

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
