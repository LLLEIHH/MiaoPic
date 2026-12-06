//! Step 2.2 多库切换与无服务端增量同步 FFI 核心实现（OpLog + LWW + BLAKE3 CAS + 瘦客户端按需原图）。

use std::fs;
use std::path::{Path, PathBuf};

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::plugin_store;
use miaopic_core::db::roots::{self, NewLibraryRoot, RootMode};
use miaopic_core::sync::backend::FsSyncBackend;
use miaopic_core::sync::{self, SyncRunReport, SyncStatusSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

const SYNC_KV_PLUGIN_ID: &str = "miaopic.sync";
const SYNC_KV_CONFIG_KEY: &str = "config";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncConfigDto {
    #[serde(default = "default_backend_type")]
    pub backend_type: String,
    #[serde(default)]
    pub remote_path: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub thin_client: bool,
    #[serde(default)]
    pub auto_sync: bool,
}

fn default_backend_type() -> String {
    "fs".to_string()
}

impl Default for SyncConfigDto {
    fn default() -> Self {
        Self {
            backend_type: default_backend_type(),
            remote_path: String::new(),
            device_id: default_device_id(),
            thin_client: false,
            auto_sync: false,
        }
    }
}

fn default_device_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop".to_string());
    let clean: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if clean.is_empty() {
        "miaopic-dev".to_string()
    } else {
        format!("dev-{}", clean.to_ascii_lowercase())
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ConfigureSyncReq {
    backend_type: String,
    remote_path: String,
    device_id: String,
    thin_client: bool,
    auto_sync: bool,
    ensure_managed_root: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyncNowReq {
    backend_type: Option<String>,
    remote_path: Option<String>,
    device_id: Option<String>,
    thin_client: Option<bool>,
}

fn parse_sync_now_req(request_json: &str, label: &str) -> Result<SyncNowReq, MiaoFfiResult> {
    if request_json.trim().is_empty() {
        return Ok(SyncNowReq::default());
    }
    serde_json::from_str(request_json).map_err(|e| {
        MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("{label} request_json 解析失败: {e}"))
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncStatusDto {
    is_managed_library: bool,
    is_nas_shared: bool,
    managed_root_id: Option<String>,
    managed_root_path: Option<String>,
    nas_root_path: Option<String>,
    last_synced_at: i64,
    tracked_devices: u32,
    config: SyncConfigDto,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncReportDto {
    device_id: String,
    pushed_ops: u32,
    pulled_segments: u32,
    pulled_ops: u32,
    applied_ops: u32,
    thumbs_uploaded: u32,
    thumbs_downloaded: u32,
    blobs_uploaded: u32,
    blobs_downloaded: u32,
    disk_folders_added: u32,
    disk_added: u32,
    disk_restored: u32,
    disk_offline: u32,
    thin_client: bool,
    elapsed_ms: u64,
}

impl From<SyncRunReport> for SyncReportDto {
    fn from(r: SyncRunReport) -> Self {
        Self {
            device_id: r.device_id,
            pushed_ops: r.pushed_ops,
            pulled_segments: r.pulled_segments,
            pulled_ops: r.pulled_ops,
            applied_ops: r.applied_ops,
            thumbs_uploaded: r.thumbs_uploaded,
            thumbs_downloaded: r.thumbs_downloaded,
            blobs_uploaded: r.blobs_uploaded,
            blobs_downloaded: r.blobs_downloaded,
            disk_folders_added: r.disk_folders_added,
            disk_added: r.disk_added,
            disk_restored: r.disk_restored,
            disk_offline: r.disk_offline,
            thin_client: r.thin_client,
            elapsed_ms: r.elapsed_ms,
        }
    }
}

fn load_config_from_db(db_path: &Path) -> SyncConfigDto {
    let mut cfg = SyncConfigDto::default();
    if !db_path.is_file() {
        return cfg;
    }
    if let Ok(db) = Db::open(db_path, OpenMode::ReadOnly) {
        if let Ok(Some(raw)) =
            plugin_store::kv_get(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY)
        {
            if let Ok(parsed) = serde_json::from_str::<SyncConfigDto>(&raw) {
                cfg = parsed;
            }
        }
        let _ = db.close();
    }
    if cfg.device_id.trim().is_empty() {
        cfg.device_id = default_device_id();
    }
    if cfg.backend_type.trim().is_empty() {
        cfg.backend_type = default_backend_type();
    }
    cfg
}

fn build_status_dto(snap: SyncStatusSnapshot, cfg: SyncConfigDto) -> SyncStatusDto {
    SyncStatusDto {
        is_managed_library: snap.is_managed_library,
        is_nas_shared: snap.is_nas_shared,
        managed_root_id: snap.managed_root_id,
        managed_root_path: snap.managed_root_path,
        nas_root_path: snap.nas_root_path,
        last_synced_at: snap.last_synced_at,
        tracked_devices: snap.tracked_devices,
        config: cfg,
    }
}

fn ensure_managed_root_inner(db_path: &Path, name_hint: Option<&str>) -> Result<String, MiaoFfiResult> {
    let db = Db::open(db_path, OpenMode::ReadWrite)
        .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let all = roots::list(db.conn()).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    if let Some(existing) = all.into_iter().find(|r| r.mode == RootMode::Managed) {
        let _ = db.close();
        return Ok(existing.root_path);
    }

    let lib_dir = db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let assets_dir = lib_dir.join("assets");
    fs::create_dir_all(&assets_dir).map_err(|e| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::IoPermission,
            format!("创建托管素材目录失败: {e}"),
        )
    })?;
    let root_name = name_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("托管素材库");
    let root_path_str = assets_dir.to_string_lossy().into_owned();
    roots::create(
        db.conn(),
        NewLibraryRoot {
            name: root_name,
            root_path: &root_path_str,
            volume_id: None,
            mode: RootMode::Managed,
        },
    )
    .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let _ = db.close();
    Ok(root_path_str)
}

fn open_backend(backend_type: &str, remote_path: &str) -> Result<FsSyncBackend, MiaoFfiResult> {
    let kind = backend_type.trim().to_ascii_lowercase();
    if kind != "fs" && !kind.is_empty() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!(
                "当前构建已内置本地/SMB/NAS 目录同步后端（fs）；远端协议 {kind} 请挂载为本地目录后选择 fs 后端"
            ),
        ));
    }
    let cleaned = remote_path.trim();
    if cleaned.is_empty() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "请先配置远端同步目录（本地共享文件夹 / SMB / NAS / 网盘同步盘目录）",
        ));
    }
    FsSyncBackend::new(cleaned).map_err(|e| MiaoFfiResult::from_core_error(&e))
}

pub(crate) fn sync_status_sync(db_path: &Path) -> MiaoFfiResult {
    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let cfg = load_config_from_db(db_path);
    json_ok(&build_status_dto(snap, cfg))
}

pub(crate) fn ensure_managed_root_sync(db_path: &Path, name_hint: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let path = match ensure_managed_root_inner(db_path, name_hint) {
        Ok(p) => p,
        Err(err) => return err,
    };
    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let cfg = load_config_from_db(db_path);
    json_ok(&json!({
        "managedRootPath": path,
        "status": build_status_dto(snap, cfg),
    }))
}

fn ensure_indexed_root_inner(db_path: &Path, name_hint: Option<&str>) -> Result<(String, String), MiaoFfiResult> {
    let lib_dir = db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&lib_dir).map_err(|e| {
        MiaoFfiResult::err(
            MiaoFfiErrorCode::IoPermission,
            format!("创建索引素材库目录失败: {e}"),
        )
    })?;
    let root_path_str = lib_dir.to_string_lossy().replace('\\', "/");
    let default_name = lib_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "索引素材库".to_string());
    let root_name = name_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_name);

    let db = Db::open(db_path, OpenMode::ReadWrite)
        .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let all = roots::list(db.conn()).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    if let Some(existing) = all.into_iter().find(|r| {
        r.mode == RootMode::Indexed
            && r.root_path.replace('\\', "/").eq_ignore_ascii_case(&root_path_str)
    }) {
        let _ = db.close();
        return Ok((existing.root_path, existing.name));
    }

    let created = roots::create(
        db.conn(),
        NewLibraryRoot {
            name: &root_name,
            root_path: &root_path_str,
            volume_id: None,
            mode: RootMode::Indexed,
        },
    )
    .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    let _ = db.close();
    Ok((created.root_path, created.name))
}

pub(crate) fn ensure_indexed_root_sync(db_path: &Path, name_hint: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let (path, name) = match ensure_indexed_root_inner(db_path, name_hint) {
        Ok(v) => v,
        Err(err) => return err,
    };
    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let cfg = load_config_from_db(db_path);
    json_ok(&json!({
        "indexedRootPath": path,
        "libraryName": name,
        "status": build_status_dto(snap, cfg),
    }))
}

pub(crate) fn init_nas_shared_sync(
    db_path: &Path,
    nas_dir: &Path,
    name_hint: Option<&str>,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let init = match sync::nas_indexed::init_nas_shared_library(db_path, nas_dir, name_hint) {
        Ok(v) => v,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let cfg = load_config_from_db(db_path);
    json_ok(&json!({
        "libraryId": init.library_id,
        "libraryName": init.library_name,
        "nasRootPath": init.nas_root_path,
        "syncDirPath": init.sync_dir_path,
        "rootId": init.root_id,
        "status": build_status_dto(snap, cfg),
    }))
}

pub(crate) fn sync_configure_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: ConfigureSyncReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("sync_configure request_json 解析失败: {e}"),
            );
        }
    };
    if req.ensure_managed_root {
        if let Err(err) = ensure_managed_root_inner(db_path, None) {
            return err;
        }
    }

    let cfg = SyncConfigDto {
        backend_type: if req.backend_type.trim().is_empty() {
            default_backend_type()
        } else {
            req.backend_type.trim().to_ascii_lowercase()
        },
        remote_path: req.remote_path.trim().to_string(),
        device_id: if req.device_id.trim().is_empty() {
            default_device_id()
        } else {
            req.device_id.trim().to_string()
        },
        thin_client: req.thin_client,
        auto_sync: req.auto_sync,
    };
    let cfg_json = match serde_json::to_string(&cfg) {
        Ok(s) => s,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, e.to_string()),
    };

    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let save_res = plugin_store::kv_set(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY, &cfg_json);
    let _ = db.close();
    if let Err(err) = save_res {
        return MiaoFfiResult::from_core_error(&err);
    }

    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    json_ok(&build_status_dto(snap, cfg))
}

pub(crate) fn sync_now_sync(
    db_path: &Path,
    cache_root: &Path,
    request_json: &str,
) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req = match parse_sync_now_req(request_json, "sync_now") {
        Ok(v) => v,
        Err(err) => return err,
    };

    let saved = load_config_from_db(db_path);
    let backend_type = req.backend_type.unwrap_or(saved.backend_type.clone());
    let remote_path = req.remote_path.unwrap_or(saved.remote_path.clone());
    let device_id = req
        .device_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(saved.device_id.clone());
    let thin_client = req.thin_client.unwrap_or(saved.thin_client);

    let backend = match open_backend(&backend_type, &remote_path) {
        Ok(b) => b,
        Err(err) => return err,
    };
    let report = match sync::sync_now(db_path, cache_root, &backend, &device_id, thin_client) {
        Ok(r) => r,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let snap = match sync::inspect_sync_status(db_path) {
        Ok(s) => s,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let effective_cfg = SyncConfigDto {
        backend_type,
        remote_path,
        device_id,
        thin_client,
        auto_sync: saved.auto_sync,
    };

    json_ok(&json!({
        "report": SyncReportDto::from(report),
        "status": build_status_dto(snap, effective_cfg),
    }))
}

pub(crate) fn sync_fetch_original_sync(
    db_path: &Path,
    asset_id: &str,
    request_json: &str,
) -> MiaoFfiResult {
    let req = match parse_sync_now_req(request_json, "fetch_original") {
        Ok(v) => v,
        Err(err) => return err,
    };

    let saved = load_config_from_db(db_path);
    let backend_type = req.backend_type.unwrap_or(saved.backend_type);
    let remote_path = req.remote_path.unwrap_or(saved.remote_path);
    let backend = match open_backend(&backend_type, &remote_path) {
        Ok(b) => b,
        Err(err) => return err,
    };

    match sync::fetch_original_on_demand(db_path, &backend, asset_id) {
        Ok(out) => json_ok(&json!({
            "assetId": out.asset_id,
            "absPath": out.abs_path,
            "downloaded": out.downloaded,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
