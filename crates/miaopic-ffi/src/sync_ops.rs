//! Step 2.2 多库切换与无服务端增量同步 FFI 核心实现（OpLog + LWW + BLAKE3 CAS + 瘦客户端按需原图）。

use std::fs;
use std::path::{Path, PathBuf};

use miaopic_core::db::roots::{self, NewLibraryRoot, RootMode};
use miaopic_core::db::{plugin_store, pool};
use miaopic_core::sync::backend::FsSyncBackend;
use miaopic_core::sync::{self, SyncStatusSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::clipboard_import::guard_writable_for;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{core_result_json, json_ok, parse_opt_req, parse_req};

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

fn default_backend_type() -> String { "fs".to_string() }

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
    if clean.is_empty() { "miaopic-dev".to_string() } else { format!("dev-{}", clean.to_ascii_lowercase()) }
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncStatusDto {
    #[serde(flatten)]
    snap: SyncStatusSnapshot,
    config: SyncConfigDto,
}

fn load_config_from_db(db_path: &Path) -> SyncConfigDto {
    let mut cfg = SyncConfigDto::default();
    if db_path.is_file() {
        if let Ok(Some(raw)) = pool::with_ro(db_path, |db| plugin_store::kv_get(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY)) {
            if let Ok(parsed) = serde_json::from_str::<SyncConfigDto>(&raw) {
                cfg = parsed;
            }
        }
    }
    if cfg.device_id.trim().is_empty() { cfg.device_id = default_device_id(); }
    if cfg.backend_type.trim().is_empty() { cfg.backend_type = default_backend_type(); }
    cfg
}

fn status_dto(db_path: &Path, cfg: SyncConfigDto) -> Result<SyncStatusDto, MiaoFfiResult> {
    let snap = sync::inspect_sync_status(db_path).map_err(|e| MiaoFfiResult::from_core_error(&e))?;
    Ok(SyncStatusDto { snap, config: cfg })
}

fn ensure_managed_root_inner(db_path: &Path, name_hint: Option<&str>) -> Result<String, MiaoFfiResult> {
    if let Some(p) = pool::with_ro(db_path, |db| {
        Ok(roots::list(db.conn())?.into_iter().find(|r| r.mode == RootMode::Managed).map(|r| r.root_path))
    })
    .map_err(|e| MiaoFfiResult::from_core_error(&e))?
    {
        return Ok(p);
    }
    let assets_dir = db_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")).join("assets");
    fs::create_dir_all(&assets_dir)
        .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::IoPermission, format!("创建托管素材目录失败: {e}")))?;
    let root_name = name_hint.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("托管素材库");
    let root_path_str = assets_dir.to_string_lossy().into_owned();
    pool::with_rw(db_path, |db| {
        if let Some(existing) = roots::list(db.conn())?.into_iter().find(|r| r.mode == RootMode::Managed) {
            return Ok(existing.root_path);
        }
        roots::create(db.conn(), NewLibraryRoot { name: root_name, root_path: &root_path_str, volume_id: None, mode: RootMode::Managed })?;
        Ok(root_path_str.clone())
    })
    .map_err(|e| MiaoFfiResult::from_core_error(&e))
}

fn ensure_indexed_root_inner(db_path: &Path, name_hint: Option<&str>) -> Result<(String, String), MiaoFfiResult> {
    let lib_dir = db_path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&lib_dir)
        .map_err(|e| MiaoFfiResult::err(MiaoFfiErrorCode::IoPermission, format!("创建索引素材库目录失败: {e}")))?;
    let root_path_str = lib_dir.to_string_lossy().replace('\\', "/");
    let default_name = lib_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "索引素材库".to_string());
    let root_name = name_hint.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string).unwrap_or(default_name);
    pool::with_rw(db_path, |db| {
        if let Some(existing) = roots::list(db.conn())?.into_iter().find(|r| {
            r.mode == RootMode::Indexed && r.root_path.replace('\\', "/").eq_ignore_ascii_case(&root_path_str)
        }) {
            return Ok((existing.root_path, existing.name));
        }
        let created = roots::create(db.conn(), NewLibraryRoot { name: &root_name, root_path: &root_path_str, volume_id: None, mode: RootMode::Indexed })?;
        Ok((created.root_path, created.name))
    })
    .map_err(|e| MiaoFfiResult::from_core_error(&e))
}

fn open_backend(backend_type: &str, remote_path: &str) -> Result<FsSyncBackend, MiaoFfiResult> {
    let kind = backend_type.trim().to_ascii_lowercase();
    if kind != "fs" && !kind.is_empty() {
        return Err(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("当前构建已内置本地/SMB/NAS 目录同步后端（fs）；远端协议 {kind} 请挂载为本地目录后选择 fs 后端"),
        ));
    }
    let cleaned = remote_path.trim();
    if cleaned.is_empty() {
        return Err(MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "请先配置远端同步目录（本地共享文件夹 / SMB / NAS / 网盘同步盘目录）"));
    }
    FsSyncBackend::new(cleaned).map_err(|e| MiaoFfiResult::from_core_error(&e))
}

pub(crate) fn sync_status_sync(db_path: &Path) -> MiaoFfiResult {
    match status_dto(db_path, load_config_from_db(db_path)) {
        Ok(dto) => json_ok(&dto),
        Err(e) => e,
    }
}

pub(crate) fn ensure_managed_root_sync(db_path: &Path, name_hint: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) { return ro; }
    let path = match ensure_managed_root_inner(db_path, name_hint) { Ok(p) => p, Err(e) => return e };
    let st = match status_dto(db_path, load_config_from_db(db_path)) { Ok(s) => s, Err(e) => return e };
    json_ok(&json!({ "managedRootPath": path, "status": st }))
}

pub(crate) fn ensure_indexed_root_sync(db_path: &Path, name_hint: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) { return ro; }
    let (path, name) = match ensure_indexed_root_inner(db_path, name_hint) { Ok(v) => v, Err(e) => return e };
    let st = match status_dto(db_path, load_config_from_db(db_path)) { Ok(s) => s, Err(e) => return e };
    json_ok(&json!({ "indexedRootPath": path, "libraryName": name, "status": st }))
}

pub(crate) fn init_nas_shared_sync(db_path: &Path, nas_dir: &Path, name_hint: Option<&str>) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) { return ro; }
    let init = match sync::nas_indexed::init_nas_shared_library(db_path, nas_dir, name_hint) {
        Ok(v) => v,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let st = match status_dto(db_path, load_config_from_db(db_path)) { Ok(s) => s, Err(e) => return e };
    json_ok(&json!({
        "libraryId": init.library_id,
        "libraryName": init.library_name,
        "nasRootPath": init.nas_root_path,
        "syncDirPath": init.sync_dir_path,
        "rootId": init.root_id,
        "status": st,
    }))
}

pub(crate) fn sync_configure_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) { return ro; }
    let req: ConfigureSyncReq = match parse_req(request_json, "sync_configure request_json") { Ok(v) => v, Err(e) => return e };
    if req.ensure_managed_root {
        if let Err(err) = ensure_managed_root_inner(db_path, None) { return err; }
    }
    let cfg = SyncConfigDto {
        backend_type: if req.backend_type.trim().is_empty() { default_backend_type() } else { req.backend_type.trim().to_ascii_lowercase() },
        remote_path: req.remote_path.trim().to_string(),
        device_id: if req.device_id.trim().is_empty() { default_device_id() } else { req.device_id.trim().to_string() },
        thin_client: req.thin_client,
        auto_sync: req.auto_sync,
    };
    let cfg_json = match serde_json::to_string(&cfg) {
        Ok(s) => s,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::Unknown, e.to_string()),
    };
    if let Err(err) = pool::with_rw(db_path, |db| plugin_store::kv_set(db.conn(), SYNC_KV_PLUGIN_ID, SYNC_KV_CONFIG_KEY, &cfg_json)) {
        return MiaoFfiResult::from_core_error(&err);
    }
    match status_dto(db_path, cfg) { Ok(dto) => json_ok(&dto), Err(e) => e }
}

pub(crate) fn sync_now_sync(db_path: &Path, cache_root: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable_for(db_path) { return ro; }
    let req: SyncNowReq = match parse_opt_req(request_json, "sync_now request_json") { Ok(v) => v, Err(e) => return e };
    let saved = load_config_from_db(db_path);
    let backend_type = req.backend_type.unwrap_or(saved.backend_type);
    let remote_path = req.remote_path.unwrap_or(saved.remote_path);
    let device_id = req.device_id.filter(|s| !s.trim().is_empty()).unwrap_or(saved.device_id);
    let thin_client = req.thin_client.unwrap_or(saved.thin_client);
    let backend = match open_backend(&backend_type, &remote_path) { Ok(b) => b, Err(e) => return e };
    let report = match sync::sync_now(db_path, cache_root, &backend, &device_id, thin_client) {
        Ok(r) => r,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let st = match status_dto(db_path, SyncConfigDto { backend_type, remote_path, device_id, thin_client, auto_sync: saved.auto_sync }) {
        Ok(s) => s,
        Err(e) => return e,
    };
    json_ok(&json!({ "report": report, "status": st }))
}

pub(crate) fn sync_fetch_original_sync(db_path: &Path, asset_id: &str, request_json: &str) -> MiaoFfiResult {
    let req: SyncNowReq = match parse_opt_req(request_json, "fetch_original request_json") { Ok(v) => v, Err(e) => return e };
    let saved = load_config_from_db(db_path);
    let backend = match open_backend(
        req.backend_type.as_deref().unwrap_or(&saved.backend_type),
        req.remote_path.as_deref().unwrap_or(&saved.remote_path),
    ) {
        Ok(b) => b,
        Err(e) => return e,
    };
    core_result_json(sync::fetch_original_on_demand(db_path, &backend, asset_id))
}
