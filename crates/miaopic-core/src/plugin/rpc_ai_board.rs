//! Sidecar 插件 `apiVersion = "1.1"` 扩展宿主 RPC：`board.*`、`annotation.*`、`smartFolder.*` 与 `ai.*`。
//!
//! `ai.*` 采用宿主注入的 `PluginAiBridge` 回调，使 `miaopic-core` 与 `miaopic-ai` 保持单向无环依赖，
//! 同时确保任何 Sidecar 插件永远接触不到明文 API Key。

use std::sync::{Arc, LazyLock, RwLock};

use serde_json::{json, Value};

use crate::agent_tools::{execute_tool, PermissionConfig, ToolContext, UiContextSnapshot};
use crate::db::ai_audit::ActionSource;
use crate::error::MiaoResult;

use super::protocol::{RpcRequest, RpcResponse, RPC_ERR_INTERNAL, RPC_ERR_READ_ONLY};
use super::rpc_dispatch::{miao_err_to_rpc, require_perm, run_rpc, HostRpcContext};

/// 宿主注入的插件 AI 桥接回调（由 `miaopic-ffi` 在引擎初始化时注册）。
pub type PluginAiBridgeFn = Arc<dyn Fn(&str, Value, Option<&std::path::Path>) -> MiaoResult<Value> + Send + Sync>;

static PLUGIN_AI_BRIDGE: LazyLock<RwLock<Option<PluginAiBridgeFn>>> =
    LazyLock::new(|| RwLock::new(None));

/// 注册宿主 AI RPC 桥接器（支持 `ai.capabilities` / `ai.complete`）。
pub fn register_plugin_ai_bridge(bridge: Option<PluginAiBridgeFn>) {
    let mut guard = PLUGIN_AI_BRIDGE.write().unwrap_or_else(|p| p.into_inner());
    *guard = bridge;
}

pub(super) fn dispatch_v1_1_rpc(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> Option<RpcResponse> {
    match req.method.as_str() {
        "board.list" => Some(forward_tool(ctx, req, "board:read", false, "list_boards")),
        "board.get" => Some(forward_tool(ctx, req, "board:read", false, "get_board_contents")),
        "board.create" => Some(forward_tool(ctx, req, "board:write", true, "create_board")),
        "board.mutateNodes" => Some(forward_tool(ctx, req, "board:write", true, "mutate_board_nodes")),
        "board.arrange" => Some(forward_tool(ctx, req, "board:write", true, "arrange_board_layout")),
        "annotation.list" => Some(forward_tool(ctx, req, "library:read", false, "list_annotations")),
        "annotation.add" => Some(forward_tool(ctx, req, "annotation:write", true, "add_asset_annotations")),
        "smartFolder.list" => Some(forward_tool(ctx, req, "library:read", false, "list_smart_folders")),
        "smartFolder.upsert" => Some(forward_tool(ctx, req, "library:write", true, "upsert_smart_folder")),
        "ai.capabilities" | "ai.complete" => Some(handle_ai_rpc(ctx, req)),
        _ => None,
    }
}

fn forward_tool(
    ctx: &HostRpcContext<'_>,
    req: &RpcRequest,
    perm: &str,
    is_write: bool,
    tool_name: &str,
) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, perm)?;
        if is_write && ctx.read_only {
            return Err(RpcResponse::err(
                req.id,
                RPC_ERR_READ_ONLY,
                "当前素材库处于只读模式，禁止插件执行写操作",
            ));
        }
        let perms = PermissionConfig {
            read: true,
            organize: true,
            board: true,
            generate_export: false,
            max_batch_items_without_confirm: usize::MAX,
            allowed_export_dirs: Vec::new(),
            approval_mode: "trust".into(),
        };
        let ui = UiContextSnapshot::default();
        let tctx = ToolContext {
            db_path: ctx.db_path,
            read_only: ctx.read_only,
            source: ActionSource::BuiltinAction,
            client_name: &format!("Plugin:{}", ctx.manifest.id),
            permissions: &perms,
            ui_context: &ui,
            confirm_hook: None,
            write_guard: None,
        };
        let out = execute_tool(&tctx, tool_name, req.params.clone())
            .map_err(|e| miao_err_to_rpc(req.id, e))?;
        if is_write {
            ctx.mutated_library.set(true);
        }
        Ok(out.data)
    })
}

fn handle_ai_rpc(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, "ai:invoke")?;
        if req.method == "ai.complete"
            && req
                .params
                .get("assetIds")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
        {
            require_perm(ctx, req.id, "library:read")?;
        }
        let bridge = PLUGIN_AI_BRIDGE
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(func) = bridge else {
            return Err(RpcResponse::err(
                req.id,
                RPC_ERR_INTERNAL,
                "当前宿主运行环境未挂载 AI 模型服务（请在 MiaoPic 桌面端配置 AI 模型中心）",
            ));
        };
        func(&req.method, req.params.clone(), ctx.db_path)
            .map_err(|e| miao_err_to_rpc(req.id, e))
            .map(|v| if v.is_null() { json!({}) } else { v })
    })
}
