//! Sidecar 插件宿主 FFI 核心业务逻辑（发现 / 动作执行与取消 / 扩展元数据查询 / 清理）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use miaopic_core::db::plugin_store;
use miaopic_core::plugin::{
    discover_plugins, load_merged_plugin_settings, run_plugin_action, DiscoveredPlugin,
    PluginRunOptions, DEFAULT_ACTION_TIMEOUT_SECS,
};
use miaopic_core::search::{self, RegisteredSearchField};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{core_result_json, json_ok, parse_req, ro_json_op, rw_json_op};

static ACTIVE_ACTION_CANCELS: LazyLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn preregister_plugin_cancel(request_id: u64) -> Option<Arc<AtomicBool>> {
    if request_id == 0 { return None; }
    let tok = Arc::new(AtomicBool::new(false));
    ACTIVE_ACTION_CANCELS.lock().unwrap_or_else(|p| p.into_inner()).insert(request_id, Arc::clone(&tok));
    Some(tok)
}

pub(crate) fn unregister_plugin_cancel(request_id: u64) {
    if request_id != 0 {
        ACTIVE_ACTION_CANCELS.lock().unwrap_or_else(|p| p.into_inner()).remove(&request_id);
    }
}

pub(crate) fn cancel_all_plugin_actions() {
    for tok in ACTIVE_ACTION_CANCELS.lock().unwrap_or_else(|p| p.into_inner()).values() {
        tok.store(true, Ordering::Relaxed);
    }
}

struct PluginCancelGuard(u64);
impl Drop for PluginCancelGuard {
    fn drop(&mut self) { unregister_plugin_cancel(self.0); }
}

pub(crate) fn cancel_plugin_action(request_id: u64) -> bool {
    ACTIVE_ACTION_CANCELS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&request_id)
        .is_some_and(|tok| { tok.store(true, Ordering::Relaxed); true })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginListReq {
    #[serde(default)] official_dirs: Vec<String>,
    #[serde(default)] user_dirs: Vec<String>,
    #[serde(default)] bin_dirs: Vec<String>,
    #[serde(default)] disabled_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginRunReq {
    plugin_id: String,
    action_id: String,
    #[serde(default)] asset_ids: Vec<String>,
    #[serde(default)] placement: Option<String>,
    #[serde(default)] current_folder_id: Option<String>,
    #[serde(default)] data_dir: Option<String>,
    #[serde(default)] official_dirs: Vec<String>,
    #[serde(default)] user_dirs: Vec<String>,
    #[serde(default)] bin_dirs: Vec<String>,
    #[serde(default)] timeout_ms: Option<u64>,
    #[serde(default)] options: Value,
}

fn opt_trimmed_path(opt: Option<&str>) -> Option<PathBuf> {
    opt.map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn plugin_summary_json(p: &DiscoveredPlugin, db_path: Option<&Path>) -> Value {
    let setting_values = if p.manifest.contributes.settings.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        load_merged_plugin_settings(p, db_path)
    };
    let entry_path = p.entry_file.as_ref().or(p.entry_exe.as_ref()).map(|e| e.to_string_lossy().into_owned());
    json!({
        "id": p.manifest.id,
        "name": p.manifest.name,
        "version": p.manifest.version,
        "description": p.manifest.description,
        "author": p.manifest.author,
        "license": p.manifest.license,
        "homepage": p.manifest.homepage,
        "official": p.official,
        "runtime": p.runtime.as_str(),
        "pluginDir": p.plugin_dir.to_string_lossy(),
        "entryResolved": p.entry_exe.is_some(),
        "entryPath": entry_path,
        "entryError": p.entry_error,
        "timeoutMs": p.manifest.timeout_ms,
        "metaLabels": p.manifest.meta_labels,
        "permissions": p.manifest.permissions,
        "actions": p.manifest.contributes.actions,
        "inspectorPanels": p.manifest.contributes.inspector_panels,
        "settings": p.manifest.contributes.settings,
        "settingValues": setting_values,
        "searchFields": p.manifest.contributes.search_fields,
    })
}

fn collect_plugins(official_dirs: &[String], user_dirs: &[String], bin_dirs: &[String]) -> Vec<DiscoveredPlugin> {
    let roots: Vec<(PathBuf, bool)> = official_dirs
        .iter()
        .map(|s| (s, true))
        .chain(user_dirs.iter().map(|s| (s, false)))
        .filter(|(s, _)| !s.trim().is_empty())
        .map(|(s, official)| (PathBuf::from(s), official))
        .collect();
    let bins: Vec<PathBuf> = bin_dirs.iter().filter(|s| !s.trim().is_empty()).map(PathBuf::from).collect();
    discover_plugins(&roots, &bins)
}

fn sync_omni_search_fields(discovered: &[DiscoveredPlugin], disabled_ids: &[String]) {
    let disabled: HashSet<&str> = disabled_ids.iter().map(String::as_str).collect();
    let fields = discovered
        .iter()
        .filter(|p| !disabled.contains(p.manifest.id.as_str()) && p.manifest.has_permission("search:extend"))
        .flat_map(|p| {
            p.manifest.contributes.search_fields.iter().map(move |sf| RegisteredSearchField {
                plugin_id: p.manifest.id.clone(),
                field_key: sf.field_key.clone(),
                label: sf.label.clone(),
                meta_key: sf.meta_key.clone(),
                value_type: sf.value_type.clone(),
                supported_ops: sf.supported_ops.clone(),
                hint: sf.hint.clone(),
            })
        })
        .collect();
    search::set_registered_search_fields(fields);
}

pub(crate) fn plugin_list_sync(request_json: &str, db_path: Option<&Path>) -> MiaoFfiResult {
    let req: PluginListReq = match parse_req(request_json, "plugin_list request_json") { Ok(v) => v, Err(e) => return e };
    let discovered = collect_plugins(&req.official_dirs, &req.user_dirs, &req.bin_dirs);
    sync_omni_search_fields(&discovered, &req.disabled_ids);

    let items: Vec<Value> = discovered.iter().map(|p| plugin_summary_json(p, db_path)).collect();
    json_ok(&json!({
        "plugins": items,
        "registeredSearchFields": search::list_registered_search_fields(),
    }))
}

#[cfg(test)]
pub(crate) fn plugin_run_action_sync(db_path: Option<&Path>, request_json: &str) -> MiaoFfiResult {
    plugin_run_action_with_req_id(0, db_path, request_json, None)
}

pub(crate) fn plugin_run_action_with_req_id(
    request_id: u64,
    db_path: Option<&Path>,
    request_json: &str,
    progress_cb: Option<miaopic_core::plugin::ProgressCallback>,
) -> MiaoFfiResult {
    let _cancel_guard = PluginCancelGuard(request_id);
    let cancel_token = if request_id != 0 {
        let tok = ACTIVE_ACTION_CANCELS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(request_id)
            .or_insert_with(|| Arc::new(AtomicBool::new(false)))
            .clone();
        if tok.load(Ordering::Relaxed) {
            return MiaoFfiResult::err(MiaoFfiErrorCode::Cancelled, "插件动作在启动前已被取消");
        }
        Some(tok)
    } else {
        None
    };

    let req: PluginRunReq = match parse_req(request_json, "plugin_run request_json") { Ok(v) => v, Err(e) => return e };
    let Some(plugin) = collect_plugins(&req.official_dirs, &req.user_dirs, &req.bin_dirs)
        .into_iter()
        .find(|p| p.manifest.id == req.plugin_id)
    else {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("未找到插件 {}", req.plugin_id));
    };

    let opts = PluginRunOptions {
        timeout: req.timeout_ms.map(Duration::from_millis).unwrap_or_else(|| Duration::from_secs(DEFAULT_ACTION_TIMEOUT_SECS)),
        read_only: db_path.map_or_else(miaopic_core::db::sync_safety::is_current_read_only, miaopic_core::db::sync_safety::is_read_only_for),
        placement: req.placement,
        current_folder_id: req.current_folder_id,
        data_dir: opt_trimmed_path(req.data_dir.as_deref()),
        settings: Value::Null,
        extra_options: req.options,
        cancel_token,
        progress_cb,
        log_cb: None,
    };

    core_result_json(run_plugin_action(&plugin, &req.action_id, &req.asset_ids, db_path, &opts).map(|outcome| {
        json!({
            "ok": outcome.ok,
            "summary": outcome.summary,
            "details": outcome.details,
            "refreshInspector": outcome.refresh_inspector,
            "refreshLibrary": outcome.refresh_library,
            "toastTone": outcome.toast_tone,
        })
    }))
}

pub(crate) fn plugin_asset_meta_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    ro_json_op(db_path, |db| {
        let items: Vec<Value> = plugin_store::meta_list_for_asset(db.conn(), asset_id, None)?
            .into_iter()
            .map(|r| json!({
                "assetId": r.asset_id, "pluginId": r.plugin_id, "metaKey": r.meta_key,
                "metaValue": r.meta_value, "numValue": r.num_value, "updatedAt": r.updated_at,
            }))
            .collect();
        Ok(json!({ "items": items }))
    })
}

pub(crate) fn plugin_cleanup_data_sync(db_path: &Path, plugin_id: &str) -> MiaoFfiResult {
    rw_json_op(db_path, |db| {
        let r = plugin_store::cleanup_plugin_data(db.conn_mut(), plugin_id)?;
        Ok(json!({ "pluginId": plugin_id, "kvDeleted": r.kv_deleted, "metaDeleted": r.meta_deleted }))
    })
}
