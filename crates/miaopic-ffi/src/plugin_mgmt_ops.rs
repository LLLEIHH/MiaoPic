//! 插件包预检、导入、卸载与声明式设置持久化 FFI 核心逻辑。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use miaopic_core::db::{plugin_store, pool};
use miaopic_core::plugin::{
    discover_plugins, inspect_plugin_source, install_plugin, uninstall_plugin,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{core_result_json, json_ok, parse_req, rw_json_op};

fn default_true() -> bool { true }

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

fn non_empty_paths(items: &[String]) -> Vec<PathBuf> {
    items.iter().filter(|s| !s.trim().is_empty()).map(PathBuf::from).collect()
}

fn collect_official_ids(official_dirs: &[String], bins: &[PathBuf]) -> HashSet<String> {
    let roots: Vec<(PathBuf, bool)> = non_empty_paths(official_dirs).into_iter().map(|p| (p, true)).collect();
    discover_plugins(&roots, bins).into_iter().map(|p| p.manifest.id).collect()
}

pub(crate) fn plugin_inspect_source_sync(request_json: &str) -> MiaoFfiResult {
    let req: InspectSourceReq = match parse_req(request_json, "plugin_inspect_source request_json") { Ok(v) => v, Err(e) => return e };
    let bins = non_empty_paths(&req.bin_dirs);
    let official_ids = collect_official_ids(&req.official_dirs, &bins);
    let user_dir = req.user_plugins_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    core_result_json(inspect_plugin_source(Path::new(req.source_path.trim()), user_dir.as_deref(), &official_ids, &bins))
}

pub(crate) fn plugin_import_sync(request_json: &str) -> MiaoFfiResult {
    let req: ImportPluginReq = match parse_req(request_json, "plugin_import request_json") { Ok(v) => v, Err(e) => return e };
    let user_dir = PathBuf::from(req.user_plugins_dir.trim());
    if user_dir.as_os_str().is_empty() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "userPluginsDir 不能为空");
    }
    let bins = non_empty_paths(&req.bin_dirs);
    let official_ids = collect_official_ids(&req.official_dirs, &bins);
    // 若正在覆盖安装/更新原生视频播放引擎插件，先释放 Rust 侧动态库句柄避免 Windows 文件锁占用
    if let Ok(preview) = inspect_plugin_source(Path::new(req.source_path.trim()), Some(&user_dir), &official_ids, &bins) {
        if preview.manifest.id == "miaopic-video-ffmpeg"
            || preview.runtime == "native-library"
        {
            miaopic_core::media::video::unload_video_bridge();
        }
    }
    core_result_json(install_plugin(Path::new(req.source_path.trim()), &user_dir, &official_ids, &bins, req.overwrite))
}

pub(crate) fn plugin_uninstall_sync(db_path: Option<&Path>, request_json: &str) -> MiaoFfiResult {
    let req: UninstallPluginReq = match parse_req(request_json, "plugin_uninstall request_json") { Ok(v) => v, Err(e) => return e };
    let user_dir = PathBuf::from(req.user_plugins_dir.trim());
    if user_dir.as_os_str().is_empty() {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "userPluginsDir 不能为空");
    }
    if req.plugin_id == "miaopic-video-ffmpeg" {
        miaopic_core::media::video::unload_video_bridge();
    }
    let removed = match uninstall_plugin(&req.plugin_id, &user_dir) {
        Ok(r) => r,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let (mut kv_deleted, mut meta_deleted) = (0u32, 0u32);
    if req.cleanup_data {
        if let Some(dbp) = db_path.filter(|p| !miaopic_core::db::sync_safety::is_read_only_for(p)) {
            if let Ok(rep) = pool::with_rw(dbp, |db| plugin_store::cleanup_plugin_data(db.conn_mut(), &req.plugin_id)) {
                kv_deleted = rep.kv_deleted;
                meta_deleted = rep.meta_deleted;
            }
        }
    }
    json_ok(&json!({ "pluginId": req.plugin_id, "removed": removed, "kvDeleted": kv_deleted, "metaDeleted": meta_deleted }))
}

pub(crate) fn plugin_save_settings_sync(db_path: &Path, request_json: &str) -> MiaoFfiResult {
    let req: SaveSettingsReq = match parse_req(request_json, "plugin_save_settings request_json") { Ok(v) => v, Err(e) => return e };
    let raw = match serde_json::to_string(&req.settings) {
        Ok(s) => s,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("序列化插件设置失败: {e}")),
    };
    rw_json_op(db_path, |db| {
        plugin_store::kv_set(db.conn(), &req.plugin_id, "settings", &raw)?;
        Ok(json!({ "pluginId": req.plugin_id, "ok": true }))
    })
}
