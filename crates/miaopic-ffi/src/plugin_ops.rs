//! Sidecar 插件宿主 FFI 核心业务逻辑（发现 / 动作执行与取消 / 扩展元数据查询 / Tier 2 配置 / 清理）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use miaopic_core::db::conn::{Db, OpenMode};
use miaopic_core::db::plugin_store;
use miaopic_core::media::magick;
use miaopic_core::plugin::{
    discover_plugins, load_merged_plugin_settings, run_plugin_action, DiscoveredPlugin,
    PluginActionContrib, PluginFormatContrib, PluginInspectorPanelContrib,
    PluginSearchFieldContrib, PluginSettingContrib, PluginRunOptions, DEFAULT_ACTION_TIMEOUT_SECS,
};
use miaopic_core::search::{self, RegisteredSearchField};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::clipboard_import::guard_writable;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

static ACTIVE_ACTION_CANCELS: LazyLock<Mutex<HashMap<u64, Arc<AtomicBool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn cancel_plugin_action(request_id: u64) -> bool {
    let Ok(map) = ACTIVE_ACTION_CANCELS.lock() else {
        return false;
    };
    if let Some(tok) = map.get(&request_id) {
        tok.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginListReq {
    #[serde(default)]
    official_dirs: Vec<String>,
    #[serde(default)]
    user_dirs: Vec<String>,
    #[serde(default)]
    bin_dirs: Vec<String>,
    #[serde(default)]
    disabled_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginRunReq {
    plugin_id: String,
    action_id: String,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    placement: Option<String>,
    #[serde(default)]
    current_folder_id: Option<String>,
    #[serde(default)]
    data_dir: Option<String>,
    #[serde(default)]
    official_dirs: Vec<String>,
    #[serde(default)]
    user_dirs: Vec<String>,
    #[serde(default)]
    bin_dirs: Vec<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    options: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MagickConfigReq {
    #[serde(default)]
    user_path: Option<String>,
    #[serde(default)]
    plugin_dir: Option<String>,
    #[serde(default)]
    max_concurrency: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginSummaryDto {
    id: String,
    name: String,
    version: String,
    description: String,
    author: Option<String>,
    license: Option<String>,
    homepage: Option<String>,
    official: bool,
    runtime: String,
    plugin_dir: String,
    entry_resolved: bool,
    entry_path: Option<String>,
    entry_error: Option<String>,
    timeout_ms: Option<u64>,
    meta_labels: BTreeMap<String, String>,
    permissions: Vec<String>,
    actions: Vec<PluginActionContrib>,
    formats: Vec<PluginFormatContrib>,
    inspector_panels: Vec<PluginInspectorPanelContrib>,
    settings: Vec<PluginSettingContrib>,
    setting_values: Value,
    search_fields: Vec<PluginSearchFieldContrib>,
}

impl PluginSummaryDto {
    fn from_plugin(p: &DiscoveredPlugin, db_path: Option<&Path>) -> Self {
        let setting_values = if p.manifest.contributes.settings.is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            load_merged_plugin_settings(p, db_path)
        };
        Self {
            id: p.manifest.id.clone(),
            name: p.manifest.name.clone(),
            version: p.manifest.version.clone(),
            description: p.manifest.description.clone(),
            author: p.manifest.author.clone(),
            license: p.manifest.license.clone(),
            homepage: p.manifest.homepage.clone(),
            official: p.official,
            runtime: p.runtime.as_str().to_string(),
            plugin_dir: p.plugin_dir.to_string_lossy().into_owned(),
            entry_resolved: p.entry_exe.is_some(),
            entry_path: p
                .entry_file
                .as_ref()
                .or(p.entry_exe.as_ref())
                .map(|e| e.to_string_lossy().into_owned()),
            entry_error: p.entry_error.clone(),
            timeout_ms: p.manifest.timeout_ms,
            meta_labels: p.manifest.meta_labels.clone(),
            permissions: p.manifest.permissions.clone(),
            actions: p.manifest.contributes.actions.clone(),
            formats: p.manifest.contributes.formats.clone(),
            inspector_panels: p.manifest.contributes.inspector_panels.clone(),
            settings: p.manifest.contributes.settings.clone(),
            setting_values,
            search_fields: p.manifest.contributes.search_fields.clone(),
        }
    }
}

fn collect_plugins(
    official_dirs: &[String],
    user_dirs: &[String],
    bin_dirs: &[String],
) -> Vec<DiscoveredPlugin> {
    let mut roots = Vec::new();
    for d in official_dirs {
        if !d.trim().is_empty() {
            roots.push((PathBuf::from(d), true));
        }
    }
    for d in user_dirs {
        if !d.trim().is_empty() {
            roots.push((PathBuf::from(d), false));
        }
    }
    let bins: Vec<PathBuf> = bin_dirs
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    discover_plugins(&roots, &bins)
}

fn sync_omni_search_fields(discovered: &[DiscoveredPlugin], disabled_ids: &[String]) {
    let disabled: HashSet<&str> = disabled_ids.iter().map(String::as_str).collect();
    let mut fields = Vec::new();
    for p in discovered {
        if disabled.contains(p.manifest.id.as_str()) {
            continue;
        }
        if !p.manifest.has_permission("search:extend") {
            continue;
        }
        for sf in &p.manifest.contributes.search_fields {
            fields.push(RegisteredSearchField {
                plugin_id: p.manifest.id.clone(),
                field_key: sf.field_key.clone(),
                label: sf.label.clone(),
                meta_key: sf.meta_key.clone(),
                value_type: sf.value_type.clone(),
                supported_ops: sf.supported_ops.clone(),
                hint: sf.hint.clone(),
            });
        }
    }
    search::set_registered_search_fields(fields);
}

fn magick_status_json() -> Value {
    let st = magick::global_status();
    json!({
        "available": st.available,
        "binPath": st.bin_path,
        "source": st.source,
        "configDir": st.config_dir,
        "maxConcurrency": st.max_concurrency,
    })
}

pub(crate) fn plugin_list_sync(request_json: &str, db_path: Option<&Path>) -> MiaoFfiResult {
    let req: PluginListReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_list request_json 解析失败: {e}"),
            );
        }
    };
    let discovered = collect_plugins(&req.official_dirs, &req.user_dirs, &req.bin_dirs);
    sync_omni_search_fields(&discovered, &req.disabled_ids);

    // 若库中保存了用户自定义的 ImageMagick 配置，在首次列出插件时自动恢复
    if let Some(dbp) = db_path {
        if let Ok(db) = Db::open(dbp, OpenMode::ReadOnly) {
            if let Ok(Some(cfg_raw)) =
                plugin_store::kv_get(db.conn(), "miaopic.format-imagemagick", "config")
            {
                if let Ok(cfg) = serde_json::from_str::<Value>(&cfg_raw) {
                    let up = cfg
                        .get("userPath")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from);
                    let mc = cfg
                        .get("maxConcurrency")
                        .and_then(Value::as_u64)
                        .map(|v| v as usize);
                    let im_dir = discovered
                        .iter()
                        .find(|p| p.manifest.id == "miaopic.format-imagemagick")
                        .map(|p| p.plugin_dir.as_path());
                    let _ = magick::register_global(up.as_deref(), im_dir, mc);
                }
            }
            let _ = db.close();
        }
    }

    let items: Vec<PluginSummaryDto> = discovered
        .iter()
        .map(|p| PluginSummaryDto::from_plugin(p, db_path))
        .collect();
    json_ok(&json!({
        "plugins": items,
        "magickStatus": magick_status_json(),
        "registeredSearchFields": search::list_registered_search_fields(),
    }))
}

#[cfg(test)]
pub(crate) fn plugin_run_action_sync(db_path: Option<&Path>, request_json: &str) -> MiaoFfiResult {
    plugin_run_action_with_req_id(0, db_path, request_json)
}

pub(crate) fn plugin_run_action_with_req_id(
    request_id: u64,
    db_path: Option<&Path>,
    request_json: &str,
) -> MiaoFfiResult {
    let req: PluginRunReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("plugin_run request_json 解析失败: {e}"),
            );
        }
    };
    let discovered = collect_plugins(&req.official_dirs, &req.user_dirs, &req.bin_dirs);
    let Some(plugin) = discovered.into_iter().find(|p| p.manifest.id == req.plugin_id) else {
        return MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("未找到插件 {}", req.plugin_id),
        );
    };

    let read_only = miaopic_core::db::sync_safety::is_current_read_only();
    let timeout = req
        .timeout_ms
        .map(Duration::from_millis)
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_ACTION_TIMEOUT_SECS));

    let cancel_token = if request_id != 0 {
        let tok = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = ACTIVE_ACTION_CANCELS.lock() {
            map.insert(request_id, Arc::clone(&tok));
        }
        Some(tok)
    } else {
        None
    };

    let opts = PluginRunOptions {
        timeout,
        read_only,
        placement: req.placement,
        current_folder_id: req.current_folder_id,
        data_dir: req
            .data_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        settings: Value::Null,
        extra_options: req.options,
        cancel_token,
        progress_cb: None,
    };

    let run_res = run_plugin_action(&plugin, &req.action_id, &req.asset_ids, db_path, &opts);
    if request_id != 0 {
        if let Ok(mut map) = ACTIVE_ACTION_CANCELS.lock() {
            map.remove(&request_id);
        }
    }

    match run_res {
        Ok(outcome) => json_ok(&json!({
            "ok": outcome.ok,
            "summary": outcome.summary,
            "details": outcome.details,
            "refreshInspector": outcome.refresh_inspector,
            "refreshLibrary": outcome.refresh_library,
            "toastTone": outcome.toast_tone,
            "magickStatus": magick_status_json(),
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn plugin_asset_meta_sync(db_path: &Path, asset_id: &str) -> MiaoFfiResult {
    let db = match Db::open(db_path, OpenMode::ReadOnly) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = plugin_store::meta_list_for_asset(db.conn(), asset_id, None);
    let _ = db.close();
    match res {
        Ok(rows) => {
            let items: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "assetId": r.asset_id,
                        "pluginId": r.plugin_id,
                        "metaKey": r.meta_key,
                        "metaValue": r.meta_value,
                        "numValue": r.num_value,
                        "updatedAt": r.updated_at,
                    })
                })
                .collect();
            json_ok(&json!({ "items": items }))
        }
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}

pub(crate) fn plugin_configure_magick_sync(
    db_path: Option<&Path>,
    request_json: &str,
) -> MiaoFfiResult {
    let req: MagickConfigReq = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("magick_config request_json 解析失败: {e}"),
            );
        }
    };
    let user_pb = req
        .user_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let plugin_pb = req
        .plugin_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let conc = req.max_concurrency.map(|c| c.clamp(1, 4));

    let status = match magick::register_global(user_pb.as_deref(), plugin_pb.as_deref(), conc) {
        Ok(st) => st,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };

    if let Some(dbp) = db_path {
        if !miaopic_core::db::sync_safety::is_current_read_only() {
            if let Ok(db) = Db::open(dbp, OpenMode::ReadWrite) {
                let cfg_str = json!({
                    "userPath": req.user_path.unwrap_or_default(),
                    "maxConcurrency": status.max_concurrency,
                })
                .to_string();
                let _ = plugin_store::kv_set(
                    db.conn(),
                    "miaopic.format-imagemagick",
                    "config",
                    &cfg_str,
                );
                let _ = db.close();
            }
        }
    }

    json_ok(&json!({
        "available": status.available,
        "binPath": status.bin_path,
        "source": status.source,
        "configDir": status.config_dir,
        "maxConcurrency": status.max_concurrency,
    }))
}

pub(crate) fn plugin_cleanup_data_sync(db_path: &Path, plugin_id: &str) -> MiaoFfiResult {
    if let Some(ro) = guard_writable() {
        return ro;
    }
    let mut db = match Db::open(db_path, OpenMode::ReadWrite) {
        Ok(d) => d,
        Err(err) => return MiaoFfiResult::from_core_error(&err),
    };
    let res = plugin_store::cleanup_plugin_data(db.conn_mut(), plugin_id);
    let _ = db.close();
    match res {
        Ok(r) => json_ok(&json!({
            "pluginId": plugin_id,
            "kvDeleted": r.kv_deleted,
            "metaDeleted": r.meta_deleted,
        })),
        Err(err) => MiaoFfiResult::from_core_error(&err),
    }
}
