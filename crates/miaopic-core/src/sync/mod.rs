//! 无服务端统一增量同步引擎（本地变更触发器 + HLC + OpLog + 字段级 LWW + 流式 BLAKE3 CAS + 瘦客户端按需加载）。
//! 绝不同步 `.db` / `.db-wal` / `.db-shm`，仅支持托管库与 NAS 共享索引库。

pub mod backend;
pub mod cas;
pub mod disk_scan;
pub mod engine;
pub mod hlc;
pub mod merge;
pub mod nas_indexed;
pub mod nas_manifest;
pub mod nas_scan;
pub mod nas_trash;
pub mod oplog;
pub mod tracker;

pub use nas_manifest::default_device_id;

use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};

use crate::db::pool;
use crate::db::roots::{self, RootMode};
use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;
use crate::sync::engine::{run_incremental_sync, SyncMode};

/// 同步扫描策略（阶段 3.2 同步拆频：高频元信息同步 vs 低频/手动 SMB 扫盘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncScanPolicy {
    /// 仅执行 OpLog 元数据拉取/合并/推送与本地已有缩略图补传（毫秒级，不遍历 SMB 目录）。
    MetadataOnly,
    /// 在 OpLog 同步同时执行 NAS 磁盘增量扫盘（默认策略，适用于开库首次、低频定时与手动刷新）。
    #[default]
    WithDiskScan,
}

/// 同步状态诊断快照。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusSnapshot {
    pub library_kind: String,
    pub is_managed_library: bool,
    pub is_nas_shared: bool,
    pub managed_root_id: Option<String>,
    pub managed_root_path: Option<String>,
    pub nas_root_path: Option<String>,
    pub nas_library_id: Option<String>,
    pub last_synced_at: i64,
    pub tracked_devices: u32,
}

/// 单次同步执行结果报告。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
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
    pub disk_folders_removed: u32,
    pub disk_added: u32,
    pub disk_updated: u32,
    pub disk_restored: u32,
    pub disk_relocated: u32,
    pub disk_offline: u32,
    pub disk_scanned: bool,
    pub updated_asset_ids: Vec<String>,
    pub thin_client: bool,
    pub elapsed_ms: u64,
}

/// 按需下载原图结果。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchOriginalOutcome {
    pub asset_id: String,
    pub abs_path: String,
    pub downloaded: bool,
}

/// 查询当前库同步就绪状态（区分托管库、NAS 共享索引库与纯本地索引库）。
pub fn inspect_sync_status(db_path: &Path) -> MiaoResult<SyncStatusSnapshot> {
    if !db_path.is_file() {
        return Ok(SyncStatusSnapshot::default());
    }
    pool::with_ro(db_path, |db| {
        let kind = crate::db::indexed_fs::detect_library_kind(db.conn())?;
        let managed = roots::list(db.conn())?.into_iter().find(|r| r.mode == RootMode::Managed);
        let nas_shared = crate::db::indexed_fs::nas_shared_root(db.conn())?;
        let (last_synced_at, tracked_devices): (i64, u32) = db
            .conn()
            .query_row(
                "SELECT COALESCE(MAX(last_synced_at), 0), COUNT(*) FROM sync_state",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u32)),
            )
            .unwrap_or((0, 0));

        let is_nas = kind == crate::db::indexed_fs::LibraryKind::NasShared && nas_shared.is_some();
        let is_managed = kind == crate::db::indexed_fs::LibraryKind::Managed && managed.is_some();

        Ok(SyncStatusSnapshot {
            library_kind: kind.as_str().to_string(),
            is_managed_library: is_managed,
            is_nas_shared: is_nas,
            managed_root_id: managed.as_ref().map(|r| r.id.clone()),
            managed_root_path: managed.as_ref().map(|r| r.root_path.clone()),
            nas_root_path: nas_shared.as_ref().map(|(r, _)| r.root_path.clone()),
            nas_library_id: nas_shared.map(|(_, id)| id),
            last_synced_at,
            tracked_devices,
        })
    })
}

/// 执行一次完整的双向增量同步：统一驱动托管库与 NAS 共享索引库（默认含磁盘扫描）。
pub fn sync_now(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
    thin_client: bool,
) -> MiaoResult<SyncRunReport> {
    sync_now_with_policy(
        db_path,
        cache_root,
        backend,
        device_id,
        thin_client,
        SyncScanPolicy::WithDiskScan,
    )
}

/// 按指定 `SyncScanPolicy` 执行双向增量同步（区分高频 `MetadataOnly` 与低频/手动 `WithDiskScan`）。
pub fn sync_now_with_policy(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
    thin_client: bool,
    scan_policy: SyncScanPolicy,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }

    let mode = pool::with_ro(db_path, |db| {
        if let Some((nas_root, nas_library_id)) = crate::db::indexed_fs::nas_shared_root(db.conn())? {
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

    run_incremental_sync(db_path, cache_root, backend, dev, mode, scan_policy)
}

/// 瘦客户端按需流式拉取单张原图。
pub fn fetch_original_on_demand(
    db_path: &Path,
    backend: &dyn SyncBackend,
    asset_id: &str,
) -> MiaoResult<FetchOriginalOutcome> {
    let row: Option<(String, String, String, String, String)> = pool::with_ro(db_path, |db| {
        Ok(db
            .conn()
            .query_row(
                "SELECT a.file_hash, a.ext, a.rel_path, r.root_path, r.mode
                 FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
                params![asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?)
    })?;

    let (file_hash, ext, rel_path, root_path, mode) =
        row.ok_or_else(|| MiaoError::AssetNotFound(asset_id.to_string()))?;
    if mode != "managed" {
        return Err(MiaoError::InvalidArgs("仅托管库素材支持瘦客户端按需拉取原图".into()));
    }

    let target = safe_join_root(Path::new(&root_path), &rel_path)?;
    let downloaded = cas::download_blob_on_demand(backend, &file_hash, &ext, &target)?;
    Ok(FetchOriginalOutcome {
        asset_id: asset_id.to_string(),
        abs_path: target.to_string_lossy().to_string(),
        downloaded,
    })
}

/// 校验同步 `rel_path` 严格为库根内安全相对路径（拦截 `..`、绝对路径、盘符、空段与 NUL）。
pub(crate) fn validate_safe_rel_path(rel_path: &str) -> MiaoResult<()> {
    if rel_path.is_empty()
        || rel_path.contains(['\0', ':'])
        || rel_path.starts_with(['/', '\\'])
        || Path::new(rel_path).is_absolute()
    {
        return Err(MiaoError::InvalidArgs(format!(
            "同步路径非法（禁止绝对路径、盘符或空路径）: {rel_path}"
        )));
    }
    if rel_path.split(['/', '\\']).any(|s| s.is_empty() || s == "." || s == "..") {
        return Err(MiaoError::InvalidArgs(format!(
            "同步路径含非法片段（禁止空段/./..）: {rel_path}"
        )));
    }
    Ok(())
}

/// 校验 `rel_path` 后按纯普通组件安全拼接到 `root` 下，防路径穿越。
pub(crate) fn safe_join_root(root: &Path, rel_path: &str) -> MiaoResult<PathBuf> {
    validate_safe_rel_path(rel_path)?;
    Ok(rel_path.split(['/', '\\']).fold(root.to_path_buf(), |mut p, seg| {
        p.push(seg);
        p
    }))
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sync_phase3_tests.rs"]
mod phase3_tests;
