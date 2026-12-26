//! M3 业务逻辑实现：ComfyUI 模板 CRUD、统一生图/修图与白板自动落位、衍生血缘查询、外部 MCP Client 与插件 `ai.*` 桥接。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};

use miaopic_ai::{
    call_vision_text, external_mcp_secret_key, resolve_slot, run_image_generation,
    test_external_mcp_server, AiConfigStore, ExternalMcpServerConfig, ImageGenRequest,
};
use miaopic_core::agent_tools::{execute_tool, PermissionConfig, ToolContext, UiContextSnapshot};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::comfy_templates::{self, ComfyParamBinding};
use miaopic_core::db::pool;
use miaopic_core::error::MiaoError;
use miaopic_core::plugin::register_plugin_ai_bridge;

use crate::ai_mcp_ops::emit_qt_event;
use crate::clipboard_import::effective_read_only;
use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::json_ok as ok_json;

/// 将宿主配置目录挂载到 Sidecar 插件 `ai.*` 桥接器，使插件免密钥安全调用宿主模型槽位。
pub fn install_plugin_ai_bridge(config_dir: PathBuf) {
    register_plugin_ai_bridge(Some(Arc::new(move |method, params, db_path| {
        let store = AiConfigStore::in_dir(&config_dir);
        match method {
            "ai.capabilities" => {
                let cfg = store.load()?;
                Ok(json!({
                    "hasVlm": cfg.slots.vlm.is_some(),
                    "hasLlm": cfg.slots.llm.is_some(),
                    "hasEmbedding": cfg.slots.embedding.is_some(),
                    "hasImageGen": cfg.slots.image_gen.is_some(),
                    "hasComfyUi": cfg.slots.comfyui.is_some(),
                }))
            }
            "ai.complete" => {
                let slot = params.get("slot").and_then(Value::as_str).unwrap_or("vlm");
                let system_prompt = params
                    .get("systemPrompt")
                    .and_then(Value::as_str)
                    .unwrap_or("你是 MiaoPic 插件调用的视觉与文本推理助手。");
                let user_prompt = params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .ok_or_else(|| MiaoError::InvalidArgs("ai.complete 缺少 prompt 参数".into()))?;
                let (provider, api_key, model, max_edge) = resolve_slot(&store, slot)?;

                let mut imgs = Vec::new();
                if let (Some(dbp), Some(arr)) = (db_path, params.get("assetIds").and_then(Value::as_array)) {
                    let perms = PermissionConfig::default();
                    let ui = UiContextSnapshot::default();
                    let tctx = ToolContext {
                        db_path: Some(dbp),
                        read_only: true,
                        source: ActionSource::BuiltinAction,
                        client_name: "PluginAI",
                        permissions: &perms,
                        ui_context: &ui,
                        confirm_hook: None,
                        write_guard: None,
                    };
                    for aid_val in arr.iter().take(4) {
                        if let Some(aid) = aid_val.as_str() {
                            if let Ok(out) = execute_tool(
                                &tctx,
                                "inspect_asset_image",
                                json!({ "assetId": aid, "maxEdge": max_edge.min(1024), "format": "jpeg" }),
                            ) {
                                if let Some(img) = out.image {
                                    imgs.push((img.mime_type, img.bytes));
                                }
                            }
                        }
                    }
                }
                let text = call_vision_text(&provider, api_key.as_deref(), &model, system_prompt, user_prompt, &imgs)?;
                Ok(json!({ "text": text, "model": model, "providerId": provider.id }))
            }
            other => Err(MiaoError::InvalidArgs(format!("未知插件 AI RPC: {other}"))),
        }
    })));
}

pub fn comfy_list_templates_sync(db_path: &Path) -> MiaoFfiResult {
    match pool::with_ro(db_path, |db| comfy_templates::list_templates(db.conn())) {
        Ok(list) => ok_json(&json!({ "templates": list })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpsertComfyPayload {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    description: String,
    workflow_json: Value,
    #[serde(default)]
    bindings: Vec<ComfyParamBinding>,
    #[serde(default)]
    output_nodes: Vec<String>,
}

pub fn comfy_upsert_template_sync(db_path: &Path, read_only: bool, payload_json: &str) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止保存工作流模板");
    }
    let p: UpsertComfyPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("模板 JSON 解析失败: {e}")),
    };
    match pool::with_rw(db_path, |db| {
        comfy_templates::upsert_template(
            db.conn(),
            p.id.as_deref(),
            &p.name,
            &p.category,
            &p.description,
            &p.workflow_json,
            &p.bindings,
            &p.output_nodes,
        )
    }) {
        Ok(tpl) => ok_json(&json!({ "template": tpl })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn comfy_delete_template_sync(db_path: &Path, read_only: bool, template_id: &str) -> MiaoFfiResult {
    if effective_read_only(db_path, read_only) {
        return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, "只读素材库禁止删除模板");
    }
    match pool::with_rw(db_path, |db| comfy_templates::delete_template(db.conn(), template_id)) {
        Ok(deleted) => ok_json(&json!({ "deleted": deleted })),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

pub fn generate_image_sync(
    config_dir: &Path,
    db_path: &Path,
    read_only: bool,
    request_json: &str,
) -> MiaoFfiResult {
    let req: ImageGenRequest = match serde_json::from_str(request_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("生图参数 JSON 无效: {e}")),
    };
    let store = AiConfigStore::in_dir(config_dir);
    let cancel_guard = crate::ai_m2_ops::begin_bg_task_cancel();
    let cancel = cancel_guard.token();

    let read_only = effective_read_only(db_path, read_only);
    match run_image_generation(&store, db_path, read_only, &req, cancel, |msg| {
        emit_qt_event(
            "ai.task_progress",
            &json!({ "label": "AI 生图 / ComfyUI", "done": 0, "total": 1, "item": msg }),
        );
    }) {
        Ok(outcome) => {
            emit_qt_event(
                "mcp.library_mutated",
                &json!({
                    "batchId": outcome.batch_id.clone().unwrap_or_default(),
                    "scopes": ["assets", "board"],
                    "boardId": outcome.board_id,
                    "assetIds": outcome.generated_asset_ids,
                }),
            );
            ok_json(&outcome)
        }
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveExtMcpPayload {
    server: ExternalMcpServerConfig,
    #[serde(default)]
    auth_token: Option<String>,
}

pub fn ext_mcp_save_server_sync(config_dir: &Path, payload_json: &str) -> MiaoFfiResult {
    let mut p: SaveExtMcpPayload = match serde_json::from_str(payload_json) {
        Ok(v) => v,
        Err(e) => return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("外部 MCP 配置无效: {e}")),
    };
    let store = AiConfigStore::in_dir(config_dir);
    let mut cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    let secret_key = external_mcp_secret_key(&p.server.id);
    if !p.server.has_auth_token {
        let _ = store.secrets().delete(&secret_key);
    } else if let Some(tok) = p.auth_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if let Err(e) = store.secrets().set(&secret_key, tok) {
            return MiaoFfiResult::from_core_error(&e);
        }
        p.server.has_auth_token = true;
    }
    if let Some(existing) = cfg.external_mcp_servers.iter_mut().find(|s| s.id == p.server.id) {
        *existing = p.server;
    } else {
        cfg.external_mcp_servers.push(p.server);
    }
    if let Err(e) = store.save(&cfg) {
        return MiaoFfiResult::from_core_error(&e);
    }
    miaopic_ai::mcp_client::invalidate_external_tools_cache(&store);
    crate::ai_mcp_ops::load_config_sync(config_dir)
}

pub fn ext_mcp_delete_server_sync(config_dir: &Path, server_id: &str) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    let mut cfg = match store.load() {
        Ok(c) => c,
        Err(e) => return MiaoFfiResult::from_core_error(&e),
    };
    cfg.external_mcp_servers.retain(|s| s.id != server_id);
    let _ = store.secrets().delete(&external_mcp_secret_key(server_id));
    if let Err(e) = store.save(&cfg) {
        return MiaoFfiResult::from_core_error(&e);
    }
    miaopic_ai::mcp_client::invalidate_external_tools_cache(&store);
    crate::ai_mcp_ops::load_config_sync(config_dir)
}

pub fn ext_mcp_test_server_sync(config_dir: &Path, server_id: &str) -> MiaoFfiResult {
    let store = AiConfigStore::in_dir(config_dir);
    match test_external_mcp_server(&store, server_id) {
        Ok(res) => ok_json(&res),
        Err(e) => MiaoFfiResult::from_core_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ext_mcp_save_clears_secret_when_has_auth_token_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        let save_with_tok = json!({
            "server": {
                "id": "srv_auth",
                "name": "Auth MCP",
                "transport": "http",
                "endpoint": "http://127.0.0.1:19876/mcp",
                "enabled": true,
                "hasAuthToken": true
            },
            "authToken": "tok_old_secret"
        })
        .to_string();
        let r1 = ext_mcp_save_server_sync(tmp.path(), &save_with_tok);
        assert_eq!(r1.code, MiaoFfiErrorCode::Ok);
        unsafe { crate::miaopic_ffi_result_free(r1) };

        let store = AiConfigStore::in_dir(tmp.path());
        assert_eq!(
            store
                .secrets()
                .get(&external_mcp_secret_key("srv_auth"))
                .unwrap()
                .as_deref(),
            Some("tok_old_secret")
        );

        let clear_tok = json!({
            "server": {
                "id": "srv_auth",
                "name": "Auth MCP",
                "transport": "http",
                "endpoint": "http://127.0.0.1:19876/mcp",
                "enabled": true,
                "hasAuthToken": false
            },
            "authToken": ""
        })
        .to_string();
        let r2 = ext_mcp_save_server_sync(tmp.path(), &clear_tok);
        assert_eq!(r2.code, MiaoFfiErrorCode::Ok);
        unsafe { crate::miaopic_ffi_result_free(r2) };

        assert_eq!(
            store
                .secrets()
                .get(&external_mcp_secret_key("srv_auth"))
                .unwrap(),
            None
        );
    }
}
