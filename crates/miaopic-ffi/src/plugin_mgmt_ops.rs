//! 插件包预检、导入、卸载与声明式设置持久化 FFI 核心逻辑（从 `plugin_ops.rs` 拆出，严守 ≤ 400 行）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::plugin_store;
use miaopic_core::plugin::{
    discover_plugins, inspect_plugin_source, install_plugin, uninstall_plugin,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectSourceReq {
    source_path: String,
    #[serde(default)]
    official_dirs: Vec<String>,
    #[serde(default)]
    user_plugins_dir: Option<String>,
    #[serde(default)]
    bin_dirs: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportPluginReq {
    source_path: String,
    user_plugins_dir: String,
    #[serde(default)]
    official_dirs: Vec<String>,
    #[serde(default)]
    bin_dirs: Vec<String>,
    #[serde(default = "default_true")]
    overwrite: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UninstallPluginReq {
    plugin_id: String,
    user_plugins_dir: String,
    #[serde(default = "default_true")]
    cleanup_data: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveSettingsReq {
    plugin_id: String,
    settings: Value,
}

fn collect_official_ids(official_dirs: &[String], bin_dirs: &[String]) -> HashSet<String> {
    let roots: Vec<(PathBuf, bool)> = official_dirs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| (PathBuf::from(s), true))
        .collect();
    let bins: Vec<PathBuf> = bin_dirs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    discover_plugins(&roots, &bins)
        .into_iter()
        .map(|p| p.manifest.id)
        .collect()
}

pub(crate) fn plugin_inspect_source_sync(request_json: &str) -> MiaoFfiResult {
    let req: InspectSourceReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_inspect_source request_json 解析失败: {e}"),
            );
        }
    };
    let official_ids = collect_official_ids(&req.official_dirs, &req.bin_dirs);
    let user_dir = req
        .user_plugins_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let bins: Vec<PathBuf> = req
        .bin_dirs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .collect();

    match inspect_plugin_source(
        Path::new(req.source_path.trim()),
        user_dir.as_deref(),
        &official_ids,
        &bins,
    ) {
        Ok(preview) => json_ok(&preview),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn plugin_import_sync(request_json: &str) -> MiaoFfiResult {
    let req: ImportPluginReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_import request_json 解析失败: {e}"),
            );
        }
    };
    let user_dir = PathBuf::from(req.user_plugins_dir.trim());
    if user_dir.as_os_str().is_empty() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "userPluginsDir 不能为空");
    }
    let official_ids = collect_official_ids(&req.official_dirs, &req.bin_dirs);
    let bins: Vec<PathBuf> = req
        .bin_dirs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .collect();

    match install_plugin(
        Path::new(req.source_path.trim()),
        &user_dir,
        &official_ids,
        &bins,
        req.overwrite,
    ) {
        Ok(report) => json_ok(&report),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn plugin_uninstall_sync(db_path: Option<&Path>, request_json: &str) -> MiaoFfiResult {
    let req: UninstallPluginReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_uninstall request_json 解析失败: {e}"),
            );
        }
    };
    let user_dir = PathBuf::from(req.user_plugins_dir.trim());
    if user_dir.as_os_str().is_empty() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "userPluginsDir 不能为空");
    }

    let removed = match uninstall_plugin(&req.plugin_id, &user_dir) {
        Ok(r) => r,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    let mut kv_deleted = 0u32;
    let mut meta_deleted = 0u32;
    if req.cleanup_data {
        if let Some(dbp) = db_path {
            if !miaopic_core::db::sync_safety::is_current_read_only() {
                if let Ok(mut db) = Db::open(dbp, OpenMode::ReadWrite) {
                    if let Ok(rep) = plugin_store::cleanup_plugin_data(db.conn_mut(), &req.plugin_id)
                    {
                        kv_deleted = rep.kv_deleted;
                        meta_deleted = rep.meta_deleted;
                    }
                    let _ = db.close();
                }
            }
        }
    }

    json_ok(&json!({
        "pluginId": req.plugin_id,
        "removed": removed,
        "kvDeleted": kv_deleted,
        "metaDeleted": meta_deleted,
    }))
}

pub(crate) fn plugin_save_settings_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let req: SaveSettingsReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_save_settings request_json 解析失败: {e}"),
            );
        }
    };
    let raw = match serde_json::to_string(&req.settings) {
        Ok(s) => s,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("序列化插件设置失败: {e}"),
            );
        }
    };
    let db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = plugin_store::kv_set(db.conn(), &req.plugin_id, "settings", &raw);
    let _ = db.close();
    match res {
        Ok(()) => json_ok(&json!({
            "pluginId": req.plugin_id,
            "ok": true,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
