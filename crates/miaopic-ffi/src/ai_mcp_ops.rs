//! AI 配置中心与混合形态 MCP Server 的 FFI 业务实现、实时事件推送与高危确认门控。

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use miaopic_ai::{test_provider_connection, AiConfigStore, AiGlobalConfig};
use miaopic_core::agent_tools::{
    execute_tool, ConfirmRequest, PermissionConfig, ToolContext, UiContextSnapshot,
};
use miaopic_core::db::ai_audit::{self, ActionSource};
use miaopic_core::db::pool;
use miaopic_core::error::MiaoError;
use miaopic_mcp::{
    default_discovery_path, CreatedPinterestSession, McpHttpServerHandle, McpRuntimeState,
    PinterestSearchServerHandle,
};

use crate::clipboard_import::effective_read_only;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok as ok_json;
use crate::runtime::MiaoFfiEventCallback;

type RawEventFn = extern "C" fn(*const c_char, *const c_char, *mut c_void);

struct EventTarget {
    func: RawEventFn,
    user_data: usize,
}

static MCP_STATE: LazyLock<Arc<McpRuntimeState>> =
    LazyLock::new(|| Arc::new(McpRuntimeState::new(ActionSource::McpHttp)));
static MCP_SERVER: LazyLock<Mutex<Option<McpHttpServerHandle>>> = LazyLock::new(|| Mutex::new(None));
static PINTEREST_SERVER: LazyLock<Mutex<Option<Arc<PinterestSearchServerHandle>>>> =
    LazyLock::new(|| Mutex::new(None));
static MCP_EVENT_TARGET: LazyLock<RwLock<Option<EventTarget>>> = LazyLock::new(|| RwLock::new(None));
static PENDING_CONFIRMS: LazyLock<Mutex<HashMap<String, mpsc::Sender<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_CONFIRM_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn emit_qt_event<T: Serialize + ?Sized>(event_type: &str, payload: &T) {
    let target = {
        let guard = MCP_EVENT_TARGET.read().unwrap_or_else(|p| p.into_inner());
        guard.as_ref().map(|t| (t.func, t.user_data))
    };
    let Some((func, ud)) = target else {
        return;
    };
    let Ok(ev_c) = CString::new(event_type) else { return };
    let Ok(json_str) = serde_json::to_string(payload) else { return };
    let Ok(pay_c) = CString::new(json_str) else { return };
    func(ev_c.as_ptr(), pay_c.as_ptr(), ud as *mut c_void);
}

pub(crate) fn set_event_listener(event_cb: MiaoFfiEventCallback, event_ud: usize) {
    let mut target = MCP_EVENT_TARGET.write().unwrap_or_else(|p| p.into_inner());
    *target = event_cb.map(|func| EventTarget { func, user_data: event_ud });
    drop(target);
    if event_cb.is_none() {
        MCP_STATE.pairing.cancel_all();
        MCP_STATE.set_pair_hook(None);
        MCP_STATE.set_pair_cancel_hook(None);
    }
}

pub(crate) fn current_ui_context() -> UiContextSnapshot {
    MCP_STATE.ui_context.read().clone()
}

pub(crate) fn make_confirm_hook(source_label: &'static str) -> miaopic_core::agent_tools::ConfirmCallback {
    Arc::new(move |req: &ConfirmRequest| {
        let has_ui = MCP_EVENT_TARGET.read().unwrap_or_else(|p| p.into_inner()).is_some();
        if !has_ui {
            return Err(MiaoError::InvalidArgs(
                "ERR_CONFIRMATION_REQUIRED: 桌面端未注册确认监听器".into(),
            ));
        }
        let req_id = format!("cfm_{}", NEXT_CONFIRM_ID.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        {
            let mut map = PENDING_CONFIRMS.lock().unwrap_or_else(|p| p.into_inner());
            map.insert(req_id.clone(), tx);
        }

        emit_qt_event(
            "agent.confirm_required",
            &json!({
                "requestId": req_id,
                "source": source_label,
                "title": req.title,
                "summary": req.summary,
                "affectedCount": req.affected_count,
                "riskLevel": req.risk_level,
                "previewItems": req.preview_items,
            }),
        );

        let decision = rx.recv_timeout(Duration::from_secs(60));
        {
            let mut map = PENDING_CONFIRMS.lock().unwrap_or_else(|p| p.into_inner());
            map.remove(&req_id);
        }
        match decision {
            Ok(approved) => Ok(approved),
            Err(_) => Err(MiaoError::InvalidArgs("ERR_CONFIRMATION_TIMEOUT: 桌面确认弹窗等待超时（60s）".into())),
        }
    })
}

fn install_hooks() {
    MCP_STATE.set_mutation_hook(Some(Arc::new(|notice| {
        emit_qt_event("mcp.library_mutated", notice);
    })));
    MCP_STATE.set_proposal_hook(Some(Arc::new(|notice| {
        emit_qt_event("agent.proposal_created", notice);
    })));
    MCP_STATE.set_confirm_hook(Some(make_confirm_hook("mcp")));
    let has_ui = MCP_EVENT_TARGET.read().unwrap_or_else(|p| p.into_inner()).is_some();
    if has_ui {
        MCP_STATE.set_pair_hook(Some(Arc::new(|ev| {
            let ver_suffix = if ev.extension_version.is_empty() {
                String::new()
            } else {
                format!(" v{}", ev.extension_version)
            };
            emit_qt_event(
                "agent.confirm_required",
                &json!({
                    "requestId": ev.request_id,
                    "kind": "browser_pairing",
                    "source": "browser_extension",
                    "title": "允许浏览器扩展连接 MiaoPic？",
                    "summary": format!(
                        "来自 {} 的「{}{}」正在请求自动连接本机 MiaoPic 素材库（仅首次需要确认）。",
                        ev.browser, ev.client_name, ver_suffix
                    ),
                    "browser": ev.browser,
                    "clientName": ev.client_name,
                    "extensionVersion": ev.extension_version,
                    "origin": ev.origin,
                    "expiresInSec": ev.expires_in_sec,
                    "riskLevel": "low",
                }),
            );
        })));
        MCP_STATE.set_pair_cancel_hook(Some(Arc::new(|req_id| {
            emit_qt_event("agent.confirm_cancelled", &json!({ "requestId": req_id }));
        })));
    } else {
        MCP_STATE.set_pair_hook(None);
        MCP_STATE.set_pair_cancel_hook(None);
    }
}

pub fn resolve_confirm(request_id: &str, approved: bool) -> bool {
    if request_id.starts_with("pair_") {
        return MCP_STATE.pairing.resolve(request_id, approved);
    }
    let tx = {
        let mut map = PENDING_CONFIRMS.lock().unwrap_or_else(|p| p.into_inner());
        map.remove(request_id)
    };
    if let Some(sender) = tx {
        let _ = sender.send(approved);
        true
    } else {
        false
    }
}

pub fn cancel_pending_confirms() {
    let mut pending = PENDING_CONFIRMS.lock().unwrap_or_else(|p| p.into_inner());
    for (_, tx) in pending.drain() {
        let _ = tx.send(false);
    }
}

pub fn shutdown_mcp_server() {
    {
        let mut target = MCP_EVENT_TARGET.write().unwrap_or_else(|p| p.into_inner());
        *target = None;
    }
    MCP_STATE.set_library(None, true);
    cancel_pending_confirms();
    MCP_STATE.pairing.cancel_all();
    MCP_STATE.set_pair_hook(None);
    MCP_STATE.set_pair_cancel_hook(None);
    let mut guard = MCP_SERVER.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(mut srv) = guard.take() {
        srv.stop();
    }
    if let Ok(mut pguard) = PINTEREST_SERVER.lock() {
        if let Some(psrv) = pguard.take() {
            psrv.stop();
        }
    }
    crate::e4_ops::shutdown_watch_inboxes();
}

/// 关库前立即推进 MCP 会话代次并撤销在途确认，阻断慢网络请求在释放 `.miaopic-lock` 后无锁写旧库。
pub(crate) fn notify_library_closing(closing_db: Option<&Path>) {
    let should_clear = match (closing_db, MCP_STATE.snapshot().db_path) {
        (None, Some(_)) => true,
        (Some(closing), Some(active)) => {
            miaopic_core::db::util::normalize_path_key(closing)
                == miaopic_core::db::util::normalize_path_key(&active)
        }
        _ => false,
    };
    if should_clear {
        MCP_STATE.set_library(None, true);
        cancel_pending_confirms();
    }
}

/// 惰性启动本机 Pinterest 相似图搜索服务并为指定素材注册一次性浏览器会话。
pub(crate) fn start_pinterest_search_session(
    db_path: &Path,
    cache_root: &Path,
    asset_id: &str,
) -> miaopic_core::error::MiaoResult<CreatedPinterestSession> {
    if MCP_STATE.snapshot().db_path.is_none() {
        MCP_STATE.set_library(Some(db_path.to_path_buf()), effective_read_only(db_path, false));
    }
    if MCP_STATE.mutation_hook.read().is_none() {
        install_hooks();
    }
    let srv = {
        let mut guard = PINTEREST_SERVER.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.as_ref() {
            Arc::clone(existing)
        } else {
            let started = Arc::new(PinterestSearchServerHandle::start(Arc::clone(&MCP_STATE))?);
            *guard = Some(Arc::clone(&started));
            started
        }
    };
    srv.create_session_for_asset(db_path, cache_root, asset_id)
}

pub fn load_config_sync(config_dir: &Path) -> MiaoFfiResult {
    crate::ai_m3_ops::install_plugin_ai_bridge(config_dir.to_path_buf());
    MCP_STATE.set_config_dir(Some(config_dir.to_path_buf()));
    let store = AiConfigStore::in_dir(config_dir);
    let cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let token = match store.ensure_mcp_token() {
        Ok(t) => t,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let ingest_token = match store.ensure_ingest_token() {
        Ok(t) => t,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    MCP_STATE.set_ingest_token(Some(ingest_token.clone()));
    let (running, port, endpoint) = current_server_info();
    let effective_port = if port > 0 { port } else { cfg.mcp.port };
    let payload = json!({
        "config": cfg,
        "mcpToken": token,
        "ingestToken": ingest_token,
        "ingestEndpointBase": format!("http://127.0.0.1:{effective_port}"),
        "mcpRunning": running,
        "mcpPort": port,
        "mcpEndpoint": endpoint,
    });
    ok_json(&payload)
}

pub fn save_config_sync(config_dir: &Path, config_json: &str) -> MiaoFfiResult {
    let cfg: AiGlobalConfig = match serde_json::from_str(config_json) {
        Ok(c) => c,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("AI 配置 JSON 解析失败: {e}"));
        }
    };
    let store = AiConfigStore::in_dir(config_dir);
    if let Err(e) = store.save(&cfg) {
        return MiaoFfiResult::from_core_error(&e);
    }
    // 实时同步权限与批量阈值到运行中的 MCP Server；若权限变动则立即取消全部在途待确认弹窗
    let mut perms = cfg.mcp.permissions.clone();
    perms.max_batch_items_without_confirm = cfg.limits.max_batch_items_without_confirm.max(1);
    if MCP_STATE.set_permissions(perms) {
        cancel_pending_confirms();
    }

    load_config_sync(config_dir)
}

pub fn set_provider_key_sync(config_dir: &Path, provider_id: &str, api_key: &str) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    if let Err(e) = store.set_provider_api_key(provider_id, api_key) {
        return MiaoFfiResult::from_core_error(&e);
    }
    ok_json(&json!({ "ok": true, "providerId": provider_id, "hasApiKey": !api_key.trim().is_empty() }))
}

pub fn test_provider_sync(config_dir: &Path, provider_id: &str) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    match test_provider_connection(&store, provider_id) {
        Ok(res) => ok_json(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn start_mcp_server_sync(
    config_dir: &Path,
    db_path: Option<&Path>,
    read_only: bool,
    event_cb: MiaoFfiEventCallback,
    event_ud: usize,
) -> MiaoFfiResult {
    MCP_STATE.set_config_dir(Some(config_dir.to_path_buf()));
    let store = AiConfigStore::in_dir(config_dir);
    let cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let token = match store.ensure_mcp_token() {
        Ok(t) => t,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    if let Ok(ingest_tok) = store.ensure_ingest_token() {
        MCP_STATE.set_ingest_token(Some(ingest_tok));
    }

    if let Some(func) = event_cb {
        let mut target = MCP_EVENT_TARGET.write().unwrap_or_else(|p| p.into_inner());
        *target = Some(EventTarget { func, user_data: event_ud });
    }
    install_hooks();

    let mut perms = cfg.mcp.permissions.clone();
    perms.max_batch_items_without_confirm = cfg.limits.max_batch_items_without_confirm.max(1);
    MCP_STATE.set_permissions(perms);
    if let Some(dbp) = db_path {
        MCP_STATE.set_library(Some(dbp.to_path_buf()), effective_read_only(dbp, read_only));
    }

    let mut guard = MCP_SERVER.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = guard.as_ref() {
        return ok_json(&json!({
            "running": true,
            "port": existing.port(),
            "endpoint": existing.endpoint(),
            "token": existing.token(),
        }));
    }

    match McpHttpServerHandle::start(
        cfg.mcp.port,
        token.clone(),
        Arc::clone(&MCP_STATE),
        Some(default_discovery_path()),
    ) {
        Ok(srv) => {
            let port = srv.port();
            let endpoint = srv.endpoint();
            *guard = Some(srv);
            ok_json(&json!({
                "running": true,
                "port": port,
                "endpoint": endpoint,
                "token": token,
            }))
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn stop_mcp_server_sync() -> MiaoFfiResult {
    MCP_STATE.pairing.cancel_all();
    let mut guard = MCP_SERVER.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(mut srv) = guard.take() {
        srv.stop();
    }
    ok_json(&json!({ "running": false }))
}

pub fn rotate_mcp_token_sync(config_dir: &Path) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let fresh = match store.rotate_mcp_token() {
        Ok(t) => t,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };

    // 若服务正在运行则平滑重启以切换至新令牌
    let mut guard = MCP_SERVER.lock().unwrap_or_else(|p| p.into_inner());
    let mut running = false;
    let mut port = 0u16;
    let mut endpoint = String::new();
    if let Some(mut old) = guard.take() {
        let old_port = old.port();
        old.stop();
        match McpHttpServerHandle::start(
            old_port,
            fresh.clone(),
            Arc::clone(&MCP_STATE),
            Some(default_discovery_path()),
        ) {
            Ok(new_srv) => {
                running = true;
                port = new_srv.port();
                endpoint = new_srv.endpoint();
                *guard = Some(new_srv);
            }
            Err(e) => {
                return MiaoFfiResult::err(
                    MiaoFfiErrorCode::from(&e),
                    format!("MCP 令牌已轮换，但重启本地 MCP 服务失败: {e}"),
                );
            }
        }
    }

    ok_json(&json!({
        "token": fresh,
        "running": running,
        "port": port,
        "endpoint": endpoint,
    }))
}

pub fn rotate_ingest_token_sync(config_dir: &Path) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let fresh = match store.rotate_ingest_token() {
        Ok(t) => t,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    MCP_STATE.set_ingest_token(Some(fresh.clone()));
    let (_running, port, _ep) = current_server_info();
    let effective_port = if port > 0 {
        port
    } else {
        store.load().map(|c| c.mcp.port).unwrap_or(47821)
    };
    ok_json(&json!({
        "ingestToken": fresh,
        "ingestEndpointBase": format!("http://127.0.0.1:{effective_port}"),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiContextSyncPayload {
    #[serde(default)]
    db_path: Option<String>,
    #[serde(default)]
    library_name: Option<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    active_view: String,
    #[serde(default)]
    selected_asset_ids: Vec<String>,
    #[serde(default)]
    active_folder_id: Option<String>,
    #[serde(default)]
    active_board_id: Option<String>,
    #[serde(default)]
    selected_board_node_ids: Vec<String>,
    #[serde(default)]
    theme_mode: String,
    #[serde(default)]
    is_dark_theme: bool,
    #[serde(default)]
    accent_preset: String,
}

pub fn sync_ui_context_sync(context_json: &str) -> MiaoFfiResult {
    let p: UiContextSyncPayload = match serde_json::from_str(context_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("UI 上下文 JSON 无效: {e}"));
        }
    };
    let db_path = p.db_path.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    let eff_ro = db_path.as_deref().map_or(p.read_only, |d| effective_read_only(d, p.read_only));
    let lib_changed = MCP_STATE.set_library(db_path.clone(), eff_ro);
    if lib_changed {
        cancel_pending_confirms();
    }
    MCP_STATE.set_ui_context(UiContextSnapshot {
        desktop_online: true,
        library_path: p.db_path.clone(),
        library_name: p.library_name,
        read_only: eff_ro,
        active_view: p.active_view,
        selected_asset_ids: p.selected_asset_ids,
        active_folder_id: p.active_folder_id,
        active_board_id: p.active_board_id,
        selected_board_node_ids: p.selected_board_node_ids,
        theme_mode: p.theme_mode,
        is_dark_theme: p.is_dark_theme,
        accent_preset: p.accent_preset,
    });
    // 仅在活动库路径或只读状态变化时才刷新发现文件，彻底消除框选期间主线程 sync_data() 磁盘阻塞
    if lib_changed {
        if let Ok(guard) = MCP_SERVER.lock() {
            if let Some(srv) = guard.as_ref() {
                srv.refresh_discovery(p.db_path);
            }
        }
    }
    ok_json(&json!({ "ok": true }))
}

pub fn list_batches_sync(db_path: &Path, limit: usize) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| ai_audit::list_batches(db.conn(), limit)) {
        Ok(batches) => ok_json(&json!({ "batches": batches })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn undo_batch_sync(db_path: &Path, read_only: bool, batch_id: &str) -> MiaoFfiResult {
    let read_only = effective_read_only(db_path, read_only);
    let perms = PermissionConfig { organize: true, board: true, ..Default::default() };
    let ui = MCP_STATE.ui_context.read().clone();
    let ctx = ToolContext {
        db_path: Some(db_path),
        read_only,
        source: ActionSource::BuiltinAction,
        client_name: "MiaoPic-UI",
        permissions: &perms,
        ui_context: &ui,
        confirm_hook: None,
        write_guard: None,
    };
    match execute_tool(&ctx, "undo_action_batch", json!({ "batchId": batch_id })) {
        Ok(out) => {
            if let Some(notice) = &out.mutation {
                emit_qt_event("mcp.library_mutated", notice);
            }
            ok_json(&out.data)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

fn current_server_info() -> (bool, u16, String) {
    let guard = MCP_SERVER.lock().unwrap_or_else(|p| p.into_inner());
    match guard.as_ref() {
        Some(srv) => (true, srv.port(), srv.endpoint()),
        None => (false, 0, String::new()),
    }
}
