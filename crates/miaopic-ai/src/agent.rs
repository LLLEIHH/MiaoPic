//! 内置 AI 对话侧边栏多轮 Tool-Calling Agent Loop（与 MCP Server 共享 `miaopic-core::agent_tools`）。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::agent_tools::{
    execute_tool, list_tool_specs, ConfirmCallback, MutationNotice, ToolContext,
    UiContextSnapshot,
};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::{ai_chat, pool};
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::mcp_client::{call_external_tool, discover_enabled_external_tools, ExternalToolDef};
use crate::provider_http::{json_headers, normalized_base_url, post_json};
use crate::vision::resolve_slot;

const MAX_TOOL_ROUNDS: usize = 6;

/// 单次工具调用轨迹记录（供侧边栏折叠胶囊展示）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolTraceItem {
    pub tool_name: String,
    pub ok: bool,
    pub summary: String,
    pub batch_id: Option<String>,
}

/// 一轮对话执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurnResult {
    pub session_id: String,
    pub assistant_message: ai_chat::AiChatMessage,
    pub tool_traces: Vec<ToolTraceItem>,
    pub batch_ids: Vec<String>,
}

#[derive(Debug, Clone)]
struct ModelToolCall {
    id: String,
    name: String,
    arguments: Value,
}

#[derive(Debug, Clone)]
struct ModelStepReply {
    text: String,
    tool_calls: Vec<ModelToolCall>,
    raw_assistant_msg: Value,
}

fn check_cancelled(cancel_flag: Option<&Arc<AtomicBool>>) -> MiaoResult<()> {
    if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
        return Err(MiaoError::Cancelled("已取消当前 AI 对话".into()));
    }
    Ok(())
}

/// 执行一轮内置 AI 对话（支持多轮原生 Function Calling、选区图片附着、实时进度与变更推送）。
#[allow(clippy::too_many_arguments)]
pub fn run_chat_turn<FStatus, FMut>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    session_id: &str,
    user_text: &str,
    attach_images: bool,
    ui_context: &UiContextSnapshot,
    confirm_hook: Option<ConfirmCallback>,
    on_status: FStatus,
    on_mutation: FMut,
) -> MiaoResult<AgentTurnResult>
where
    FStatus: FnMut(&str),
    FMut: FnMut(&MutationNotice),
{
    run_chat_turn_cancellable(
        store,
        db_path,
        read_only,
        session_id,
        user_text,
        attach_images,
        ui_context,
        confirm_hook,
        None,
        on_status,
        on_mutation,
    )
}

/// 可取消版本的内置 AI 对话入口（供 FFI 后台取消注册表在每轮 LLM 请求与工具执行前响应中止）。
#[allow(clippy::too_many_arguments)]
pub fn run_chat_turn_cancellable<FStatus, FMut>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    session_id: &str,
    user_text: &str,
    attach_images: bool,
    ui_context: &UiContextSnapshot,
    confirm_hook: Option<ConfirmCallback>,
    cancel_flag: Option<Arc<AtomicBool>>,
    mut on_status: FStatus,
    mut on_mutation: FMut,
) -> MiaoResult<AgentTurnResult>
where
    FStatus: FnMut(&str),
    FMut: FnMut(&MutationNotice),
{
    check_cancelled(cancel_flag.as_ref())?;
    let clean_text = user_text.trim();
    if clean_text.is_empty() {
        return Err(MiaoError::InvalidArgs("请输入消息内容".into()));
    }

    let cfg = store.load()?;
    let slot_name = if attach_images { "vlm" } else { "llm" };
    let (provider, api_key, model, max_edge) = resolve_slot(store, slot_name)?;

    let mut perms = cfg.mcp.permissions.clone();
    perms.read = true;
    perms.organize = !read_only;
    perms.board = !read_only;
    perms.max_batch_items_without_confirm = cfg.limits.max_batch_items_without_confirm.max(1);

    let tool_ctx = ToolContext {
        db_path: Some(db_path),
        read_only,
        source: ActionSource::Sidebar,
        client_name: &format!("Sidebar/{model}"),
        permissions: &perms,
        ui_context,
        confirm_hook,
        write_guard: None,
    };

    // 1) 持久化用户消息 & 自动为新会话命名
    let attachments = json!({
        "selectedAssetIds": ui_context.selected_asset_ids,
        "activeBoardId": ui_context.active_board_id,
        "attachImages": attach_images,
    });
    let history = pool::with_rw(db_path, |db| {
        let prev = ai_chat::list_messages(db.conn(), session_id, 20)?;
        if prev.is_empty() {
            let title: String = clean_text.chars().take(24).collect();
            let _ = ai_chat::rename_session(db.conn(), session_id, &title);
        }
        ai_chat::append_message(db.conn(), session_id, "user", clean_text, &attachments, &json!([]), None)?;
        Ok(prev)
    })?;

    // 2) 若勾选「附带画面看图」，最多附着前 4 张当前选中素材的 L2 缩略图
    let mut attached_imgs: Vec<(String, Vec<u8>)> = Vec::new();
    if attach_images && !ui_context.selected_asset_ids.is_empty() {
        on_status("正在编码当前选中素材缩略图...");
        for aid in ui_context.selected_asset_ids.iter().take(4) {
            check_cancelled(cancel_flag.as_ref())?;
            if let Ok(out) = execute_tool(
                &tool_ctx,
                "inspect_asset_image",
                json!({ "assetId": aid, "maxEdge": max_edge.min(768), "format": "jpeg" }),
            ) {
                if let Some(img) = out.image {
                    attached_imgs.push((img.mime_type, img.bytes));
                }
            }
        }
    }

    let system_prompt = format!(
        "你是 MiaoPic 内置视觉素材库与 Moodboard 白板 AI 助手。\n\
         当前桌面实时上下文：{}\n\
         规则：\n\
         - 请直接调用工具完成检索、打标、分类、图钉批注、创建与编排白板等操作，不要空口编造不存在的素材 ID。\n\
         - 执行写操作后，请简洁总结改动内容；系统会自动为你的写操作提供一键撤销按钮。\n\
         - 回复请使用简洁清晰的中文。",
        serde_json::to_string(ui_context).unwrap_or_else(|_| "{}".into())
    );

    check_cancelled(cancel_flag.as_ref())?;
    let tool_specs = list_tool_specs();
    let ext_tools = discover_enabled_external_tools(store);
    let mut tool_traces = Vec::new();
    let mut batch_ids = Vec::new();

    let final_reply_text = match provider.protocol {
        AiProtocol::OpenaiCompatible => run_openai_tool_loop(
            store,
            &provider,
            api_key.as_deref(),
            &model,
            &system_prompt,
            &history,
            clean_text,
            &attached_imgs,
            &tool_specs,
            &ext_tools,
            &tool_ctx,
            cancel_flag.as_ref(),
            &mut tool_traces,
            &mut batch_ids,
            &mut on_status,
            &mut on_mutation,
        )?,
        AiProtocol::Gemini => run_gemini_tool_loop(
            store,
            &provider,
            api_key.as_deref(),
            &model,
            &system_prompt,
            &history,
            clean_text,
            &attached_imgs,
            &tool_specs,
            &ext_tools,
            &tool_ctx,
            cancel_flag.as_ref(),
            &mut tool_traces,
            &mut batch_ids,
            &mut on_status,
            &mut on_mutation,
        )?,
        _ => {
            // 其他协议（如 Anthropic）保留近期历史上下文走无工具直答兜底
            let prompt_with_history = if history.is_empty() {
                clean_text.to_string()
            } else {
                let mut buf = String::from("以下是最近对话历史：\n");
                for m in history.iter().rev().take(10).rev() {
                    if m.role == "user" || m.role == "assistant" {
                        let who = if m.role == "assistant" { "助手" } else { "用户" };
                        buf.push_str(who);
                        buf.push('：');
                        buf.push_str(&m.content);
                        buf.push('\n');
                    }
                }
                buf.push_str("\n当前用户消息：\n");
                buf.push_str(clean_text);
                buf
            };
            crate::vision::call_vision_text(
                &provider,
                api_key.as_deref(),
                &model,
                &system_prompt,
                &prompt_with_history,
                &attached_imgs,
            )?
        }
    };

    let last_batch_id = batch_ids.last().cloned();
    let assistant_message = pool::with_rw(db_path, |db| {
        ai_chat::append_message(
            db.conn(),
            session_id,
            "assistant",
            &final_reply_text,
            &json!([]),
            &serde_json::to_value(&tool_traces).unwrap_or_else(|_| json!([])),
            last_batch_id.as_deref(),
        )
    })?;

    Ok(AgentTurnResult {
        session_id: session_id.to_string(),
        assistant_message,
        tool_traces,
        batch_ids,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_openai_tool_loop<FStatus, FMut>(
    store: &AiConfigStore,
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    system_prompt: &str,
    history: &[ai_chat::AiChatMessage],
    user_text: &str,
    attached_imgs: &[(String, Vec<u8>)],
    tool_specs: &[miaopic_core::agent_tools::ToolSpec],
    ext_tools: &[ExternalToolDef],
    tool_ctx: &ToolContext<'_>,
    cancel_flag: Option<&Arc<AtomicBool>>,
    tool_traces: &mut Vec<ToolTraceItem>,
    batch_ids: &mut Vec<String>,
    on_status: &mut FStatus,
    on_mutation: &mut FMut,
) -> MiaoResult<String>
where
    FStatus: FnMut(&str),
    FMut: FnMut(&MutationNotice),
{
    let base = normalized_base_url(provider)?;
    let headers = json_headers(provider.protocol, api_key);

    let mut tools_json: Vec<Value> = tool_specs
        .iter()
        .filter(|t| tool_ctx.permissions.allows(t.tier))
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema
                }
            })
        })
        .collect();
    for et in ext_tools {
        tools_json.push(json!({
            "type": "function",
            "function": {
                "name": et.namespaced_name,
                "description": et.description,
                "parameters": et.input_schema
            }
        }));
    }

    let mut messages = vec![json!({ "role": "system", "content": system_prompt })];
    for m in history.iter().rev().take(10).rev() {
        if m.role == "user" || m.role == "assistant" {
            messages.push(json!({ "role": m.role, "content": m.content }));
        }
    }
    if attached_imgs.is_empty() {
        messages.push(json!({ "role": "user", "content": user_text }));
    } else {
        let mut parts = vec![json!({ "type": "text", "text": user_text })];
        for (mime, bytes) in attached_imgs {
            parts.push(json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{mime};base64,{}", BASE64.encode(bytes)) }
            }));
        }
        messages.push(json!({ "role": "user", "content": parts }));
    }

    for _round in 0..MAX_TOOL_ROUNDS {
        check_cancelled(cancel_flag)?;
        on_status("正在思考并规划操作...");
        let mut payload = json!({
            "model": model,
            "messages": messages
        });
        if !tools_json.is_empty() {
            payload["tools"] = Value::Array(tools_json.clone());
            payload["tool_choice"] = Value::String("auto".into());
        }
        let v = post_json(
            format!("{base}/chat/completions"),
            headers.clone(),
            &payload,
            90_000,
            "AI 对话请求",
        )?;
        check_cancelled(cancel_flag)?;
        let step = parse_openai_step(&v)?;
        if step.tool_calls.is_empty() {
            return Ok(step.text);
        }

        // 模型已在本轮检视历史消息中的图像附件，移除重复的多 MB Base64 载荷，避免后续工具轮反复重传
        trim_seen_openai_images(&mut messages);
        messages.push(step.raw_assistant_msg);
        let mut tool_followup_imgs: Vec<(String, String, Vec<u8>)> = Vec::new();
        for tc in step.tool_calls {
            check_cancelled(cancel_flag)?;
            on_status(&format!("正在执行工具：{}...", tc.name));
            let (ok, content_str, bid) = if let Some(ext) =
                ext_tools.iter().find(|e| e.namespaced_name == tc.name)
            {
                match call_external_tool(store, ext, tc.arguments) {
                    Ok(v) => (true, truncate_json(&v.to_string(), 8000), None),
                    Err(e) => (false, json!({ "error": e.to_string() }).to_string(), None),
                }
            } else {
                match execute_tool(tool_ctx, &tc.name, tc.arguments) {
                    Ok(out) => {
                        if let Some(notice) = &out.mutation {
                            on_mutation(notice);
                            batch_ids.push(notice.batch_id.clone());
                        }
                        if let Some(img) = out.image {
                            if !img.bytes.is_empty() {
                                tool_followup_imgs.push((tc.name.clone(), img.mime_type, img.bytes));
                            }
                        }
                        let bid = out.mutation.as_ref().map(|m| m.batch_id.clone());
                        let s = serde_json::to_string(&out.data).unwrap_or_else(|_| "{}".into());
                        (true, truncate_json(&s, 8000), bid)
                    }
                    Err(e) => (false, json!({ "error": e.to_string() }).to_string(), None),
                }
            };
            tool_traces.push(ToolTraceItem {
                tool_name: tc.name.clone(),
                ok,
                summary: if ok { "执行成功".into() } else { "执行失败".into() },
                batch_id: bid,
            });
            messages.push(json!({
                "role": "tool",
                "tool_call_id": tc.id,
                "content": content_str
            }));
        }
        // 将 inspect_asset_image 等工具返回的视觉帧注入多模态用户轮，避免丢失图像字节
        if !tool_followup_imgs.is_empty() {
            let mut img_parts = vec![json!({
                "type": "text",
                "text": "以下是上述工具返回的素材预览图像，请结合图像内容继续回答："
            })];
            for (_tname, mime, bytes) in tool_followup_imgs {
                img_parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{}", BASE64.encode(bytes)) }
                }));
            }
            messages.push(json!({ "role": "user", "content": img_parts }));
        }
    }

    Ok("已完成全部工具调用步骤。".into())
}

#[allow(clippy::too_many_arguments)]
fn run_gemini_tool_loop<FStatus, FMut>(
    store: &AiConfigStore,
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    system_prompt: &str,
    history: &[ai_chat::AiChatMessage],
    user_text: &str,
    attached_imgs: &[(String, Vec<u8>)],
    tool_specs: &[miaopic_core::agent_tools::ToolSpec],
    ext_tools: &[ExternalToolDef],
    tool_ctx: &ToolContext<'_>,
    cancel_flag: Option<&Arc<AtomicBool>>,
    tool_traces: &mut Vec<ToolTraceItem>,
    batch_ids: &mut Vec<String>,
    on_status: &mut FStatus,
    on_mutation: &mut FMut,
) -> MiaoResult<String>
where
    FStatus: FnMut(&str),
    FMut: FnMut(&MutationNotice),
{
    let base = normalized_base_url(provider)?;
    let url = format!("{base}/models/{model}:generateContent");
    let headers = json_headers(provider.protocol, api_key);

    let mut decls: Vec<Value> = tool_specs
        .iter()
        .filter(|t| tool_ctx.permissions.allows(t.tier))
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "parameters": sanitize_schema_for_gemini(&t.input_schema)
            })
        })
        .collect();
    for et in ext_tools {
        decls.push(json!({
            "name": et.namespaced_name,
            "description": et.description,
            "parameters": sanitize_schema_for_gemini(&et.input_schema)
        }));
    }

    let mut contents = Vec::new();
    for m in history.iter().rev().take(10).rev() {
        if m.role == "user" || m.role == "assistant" {
            let role = if m.role == "assistant" { "model" } else { "user" };
            contents.push(json!({ "role": role, "parts": [{ "text": m.content }] }));
        }
    }
    let mut user_parts = vec![json!({ "text": user_text })];
    for (mime, bytes) in attached_imgs {
        user_parts.push(json!({
            "inlineData": { "mimeType": mime, "data": BASE64.encode(bytes) }
        }));
    }
    contents.push(json!({ "role": "user", "parts": user_parts }));

    for _round in 0..MAX_TOOL_ROUNDS {
        check_cancelled(cancel_flag)?;
        on_status("Gemini 正在思考并规划操作...");
        let mut payload = json!({
            "systemInstruction": { "parts": [{ "text": system_prompt }] },
            "contents": contents
        });
        if !decls.is_empty() {
            payload["tools"] = json!([{ "functionDeclarations": decls }]);
        }
        let v = post_json(url.clone(), headers.clone(), &payload, 90_000, "Gemini 对话请求")?;
        check_cancelled(cancel_flag)?;

        let parts = v
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut text_out = String::new();
        let mut fcalls = Vec::new();
        for p in &parts {
            if p.get("thought").and_then(Value::as_bool) != Some(true) {
                if let Some(t) = p.get("text").and_then(Value::as_str) {
                    text_out.push_str(t);
                }
            }
            if let Some(fc) = p.get("functionCall") {
                if let Some(name) = fc.get("name").and_then(Value::as_str) {
                    fcalls.push((
                        name.to_string(),
                        fc.get("args").cloned().unwrap_or_else(|| json!({})),
                    ));
                }
            }
        }

        if fcalls.is_empty() {
            return Ok(text_out);
        }

        // 模型已在本轮检视历史消息中的 inlineData 图像，清理已检视的 Base64 字节避免后续轮次重复上传
        trim_seen_gemini_images(&mut contents);
        contents.push(json!({ "role": "model", "parts": parts }));
        let mut resp_parts = Vec::new();
        let mut gemini_tool_imgs: Vec<(String, Vec<u8>)> = Vec::new();
        for (name, args) in fcalls {
            check_cancelled(cancel_flag)?;
            on_status(&format!("正在执行工具：{name}..."));
            let (ok, resp_val, bid) = if let Some(ext) =
                ext_tools.iter().find(|e| e.namespaced_name == name)
            {
                match call_external_tool(store, ext, args) {
                    Ok(v) => (true, cap_gemini_tool_response(v, 8000), None),
                    Err(e) => (false, json!({ "error": e.to_string() }), None),
                }
            } else {
                match execute_tool(tool_ctx, &name, args) {
                    Ok(out) => {
                        if let Some(notice) = &out.mutation {
                            on_mutation(notice);
                            batch_ids.push(notice.batch_id.clone());
                        }
                        if let Some(img) = out.image {
                            if !img.bytes.is_empty() {
                                gemini_tool_imgs.push((img.mime_type, img.bytes));
                            }
                        }
                        let bid = out.mutation.as_ref().map(|m| m.batch_id.clone());
                        (true, cap_gemini_tool_response(out.data, 8000), bid)
                    }
                    Err(e) => (false, json!({ "error": e.to_string() }), None),
                }
            };
            tool_traces.push(ToolTraceItem {
                tool_name: name.clone(),
                ok,
                summary: if ok { "执行成功".into() } else { "执行失败".into() },
                batch_id: bid,
            });
            resp_parts.push(json!({
                "functionResponse": {
                    "name": name,
                    "response": { "result": resp_val }
                }
            }));
        }
        for (mime, bytes) in gemini_tool_imgs {
            resp_parts.push(json!({
                "inlineData": { "mimeType": mime, "data": BASE64.encode(bytes) }
            }));
        }
        contents.push(json!({ "role": "user", "parts": resp_parts }));
    }

    Ok("已完成全部工具调用步骤。".into())
}

fn parse_openai_step(v: &Value) -> MiaoResult<ModelStepReply> {
    let msg = v
        .pointer("/choices/0/message")
        .ok_or_else(|| MiaoError::InvalidArgs("响应缺少 choices[0].message".into()))?;
    let text = msg.get("content").and_then(Value::as_str).unwrap_or("").to_string();
    let mut tool_calls = Vec::new();
    if let Some(arr) = msg.get("tool_calls").and_then(Value::as_array) {
        for tc in arr {
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("call_0").to_string();
            let name = tc.pointer("/function/name").and_then(Value::as_str).unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let arguments = match tc.pointer("/function/arguments") {
                None | Some(Value::Null) => json!({}),
                Some(v @ Value::Object(_)) => v.clone(),
                Some(Value::String(raw)) if raw.trim().is_empty() => json!({}),
                Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).map_err(|e| {
                    MiaoError::InvalidArgs(format!(
                        "模型返回的工具 {name} 参数 JSON 格式无效: {e}"
                    ))
                })?,
                Some(other) => {
                    return Err(MiaoError::InvalidArgs(format!(
                        "模型返回的工具 {name} 参数类型无效: {other}"
                    )));
                }
            };
            tool_calls.push(ModelToolCall { id, name, arguments });
        }
    }
    Ok(ModelStepReply { text, tool_calls, raw_assistant_msg: msg.clone() })
}

/// 限制 Gemini `functionResponse` 载荷体积，防止大工具输出撑爆上下文窗口（对齐 OpenAI 8KB 上限）。
fn cap_gemini_tool_response(val: Value, max_bytes: usize) -> Value {
    let s = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    if s.len() <= max_bytes {
        val
    } else {
        json!({
            "truncated": true,
            "preview": truncate_json(&s, max_bytes),
        })
    }
}

/// 剥离 Gemini `functionDeclarations` 不支持的 JSON Schema 关键字（如 `default` / 联合类型数组）。
fn sanitize_schema_for_gemini(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                if matches!(k.as_str(), "default" | "minItems" | "maxItems" | "minimum" | "maximum") {
                    continue;
                }
                if k == "type" {
                    if let Some(arr) = val.as_array() {
                        let first = arr
                            .iter()
                            .filter_map(Value::as_str)
                            .find(|s| *s != "null")
                            .unwrap_or("string");
                        out.insert(k.clone(), Value::String(first.to_string()));
                        continue;
                    }
                }
                out.insert(k.clone(), sanitize_schema_for_gemini(val));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_schema_for_gemini).collect()),
        other => other.clone(),
    }
}

fn truncate_json(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...(已截断)", &s[..end])
}

const SEEN_IMAGE_PLACEHOLDER: &str = "[已检视的图像附件，为节省上下文已省略重复字节]";

/// 将 OpenAI 消息数组中已被上一轮模型检视过的 `image_url` 部件替换为轻量占位文本。
fn trim_seen_openai_images(messages: &mut [Value]) {
    for msg in messages {
        let Some(parts) = msg.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            if part.get("type").and_then(Value::as_str) == Some("image_url") {
                *part = json!({ "type": "text", "text": SEEN_IMAGE_PLACEHOLDER });
            }
        }
    }
}

/// 将 Gemini `contents` 数组中已被上一轮模型检视过的 `inlineData` 部件替换为轻量占位文本。
fn trim_seen_gemini_images(contents: &mut [Value]) {
    for item in contents {
        let Some(parts) = item.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            if part.get("inlineData").is_some() {
                *part = json!({ "text": SEEN_IMAGE_PLACEHOLDER });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_round_image_trim_strips_seen_payloads_and_preserves_text() {
        let mut oai_msgs = vec![
            json!({ "role": "system", "content": "sys" }),
            json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "看这张图" },
                    { "type": "image_url", "image_url": { "url": "data:image/jpeg;base64,AAAA" } }
                ]
            }),
        ];
        trim_seen_openai_images(&mut oai_msgs);
        let parts = oai_msgs[1]["content"].as_array().unwrap();
        assert_eq!(parts[0]["text"], "看这张图");
        assert_eq!(parts[1]["type"], "text");
        assert_eq!(parts[1]["text"], SEEN_IMAGE_PLACEHOLDER);

        let mut gem_contents = vec![json!({
            "role": "user",
            "parts": [
                { "text": "看这张图" },
                { "inlineData": { "mimeType": "image/jpeg", "data": "BBBB" } }
            ]
        })];
        trim_seen_gemini_images(&mut gem_contents);
        let gparts = gem_contents[0]["parts"].as_array().unwrap();
        assert_eq!(gparts[0]["text"], "看这张图");
        assert!(gparts[1].get("inlineData").is_none());
        assert_eq!(gparts[1]["text"], SEEN_IMAGE_PLACEHOLDER);
    }

    #[test]
    fn parse_openai_step_rejects_malformed_args_and_accepts_object_or_json_string() {
        let bad = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_1",
                        "function": { "name": "update_assets_metadata", "arguments": "{bad json" }
                    }]
                }
            }]
        });
        assert!(parse_openai_step(&bad).is_err());

        let good_str = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_2",
                        "function": { "name": "search_assets", "arguments": "{\"query\":\"cat\"}" }
                    }]
                }
            }]
        });
        let step_str = parse_openai_step(&good_str).unwrap();
        assert_eq!(step_str.tool_calls[0].arguments["query"], "cat");

        let good_obj = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_3",
                        "function": { "name": "search_assets", "arguments": { "query": "dog" } }
                    }]
                }
            }]
        });
        let step_obj = parse_openai_step(&good_obj).unwrap();
        assert_eq!(step_obj.tool_calls[0].arguments["query"], "dog");
    }

    #[test]
    fn cap_gemini_tool_response_truncates_oversized_payload_and_cancel_flag_works() {
        let small = json!({ "count": 3 });
        assert_eq!(cap_gemini_tool_response(small.clone(), 8000), small);

        let huge = json!({ "items": "x".repeat(12_000) });
        let capped = cap_gemini_tool_response(huge, 256);
        assert_eq!(capped["truncated"], true);
        assert!(capped["preview"].as_str().unwrap().len() <= 300);

        let flag = Arc::new(AtomicBool::new(false));
        assert!(check_cancelled(Some(&flag)).is_ok());
        flag.store(true, Ordering::SeqCst);
        assert!(matches!(check_cancelled(Some(&flag)), Err(MiaoError::Cancelled(_))));
    }
}
