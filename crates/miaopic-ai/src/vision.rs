//! VLM 多模态视觉理解引擎：批量自动打标+摘要+OCR、空间图钉批注（Grounding）、反推提示词。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::agent_tools::{
    execute_tool, PermissionConfig, ToolContext, UiContextSnapshot,
};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::{asset_detail, pool, query, tags};
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};

/// 批量视觉任务模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionBatchMode {
    TagOcr,
    PinAnnotations,
    ReversePrompt,
}

impl VisionBatchMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s.trim() {
            "tag_ocr" | "tag" | "analyze" => Ok(Self::TagOcr),
            "pins" | "pin_annotations" | "annotations" => Ok(Self::PinAnnotations),
            "reverse_prompt" | "prompt" => Ok(Self::ReversePrompt),
            other => Err(MiaoError::InvalidArgs(format!("未知视觉处理模式: {other}"))),
        }
    }
}

/// 批量视觉分析汇总报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisionBatchReport {
    pub mode: String,
    pub total: usize,
    pub processed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
    pub batch_ids: Vec<String>,
    pub errors: Vec<String>,
    /// 受控词表拦截并转入建议标签审核池的新标签数（E3）
    #[serde(default)]
    pub suggested_tags_queued: usize,
}

/// 解析指定能力槽位对应的 Provider、API Key、模型名与最大图像长边。
pub fn resolve_slot(
    store: &AiConfigStore,
    slot: &str,
) -> MiaoResult<(AiProviderConfig, Option<String>, String, u32)> {
    let cfg = store.load()?;
    let binding = match slot {
        "vlm" => cfg.slots.vlm.as_ref(),
        "llm" => cfg.slots.llm.as_ref().or(cfg.slots.vlm.as_ref()),
        "embedding" => cfg.slots.embedding.as_ref(),
        "imageGen" | "image_gen" => cfg.slots.image_gen.as_ref(),
        "comfyui" => cfg.slots.comfyui.as_ref(),
        _ => cfg.slots.vlm.as_ref(),
    };

    let (provider, model, max_edge) = if let Some(b) = binding {
        let p = cfg
            .providers
            .iter()
            .find(|p| p.id == b.provider_id && p.enabled)
            .cloned()
            .ok_or_else(|| {
                MiaoError::InvalidArgs(format!(
                    "能力槽位 {slot} 指向的服务商 {} 未启用或不存在，请在「偏好设置 → AI 模型中心」检查",
                    b.provider_id
                ))
            })?;
        let m = if b.model.trim().is_empty() {
            p.default_model.clone()
        } else {
            b.model.clone()
        };
        (p, m, b.max_image_edge.clamp(256, 2048))
    } else {
        let p = cfg
            .providers
            .iter()
            .find(|p| p.enabled && !matches!(p.protocol, AiProtocol::Comfyui | AiProtocol::LocalOnnx))
            .cloned()
            .ok_or_else(|| {
                MiaoError::InvalidArgs("尚未配置可用的 AI 模型服务商，请先前往「偏好设置 → AI 模型中心」设置".into())
            })?;
        let m = p.default_model.clone();
        (p, m, 1024)
    };

    if model.trim().is_empty() && provider.protocol != AiProtocol::Comfyui {
        return Err(MiaoError::InvalidArgs(format!(
            "服务商「{}」未填写默认模型名称",
            provider.name
        )));
    }
    let key = store.get_provider_api_key(&provider.id)?;
    Ok((provider, key, model, max_edge))
}

/// 发起带多图输入的多模态文本推理（兼容 OpenAI / Ollama / Gemini / Anthropic）。
pub fn call_vision_text(
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
    images: &[(String, Vec<u8>)],
) -> MiaoResult<String> {
    let base = provider.base_url.trim().trim_end_matches('/');
    match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            let mut headers = vec![("Content-Type".into(), "application/json".into())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                headers.push(("Authorization".into(), format!("Bearer {k}")));
            }
            let mut content = vec![json!({ "type": "text", "text": user_prompt })];
            for (mime, bytes) in images {
                content.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{mime};base64,{}", BASE64.encode(bytes)) }
                }));
            }
            let payload = json!({
                "model": model,
                "temperature": 0.2,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": content }
                ]
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url: format!("{base}/chat/completions"),
                headers,
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 90_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "VLM 请求失败 HTTP {}: {}",
                    resp.status,
                    truncate_str(&resp.body_text(), 240)
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 VLM JSON 失败: {e}")))?;
            v.pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| MiaoError::InvalidArgs("VLM 响应缺少文本内容".into()))
        }
        AiProtocol::Gemini => {
            let mut url = format!("{base}/models/{model}:generateContent");
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                url.push_str(&format!("?key={k}"));
            }
            let mut parts = vec![json!({ "text": user_prompt })];
            for (mime, bytes) in images {
                parts.push(json!({
                    "inlineData": { "mimeType": mime, "data": BASE64.encode(bytes) }
                }));
            }
            let payload = json!({
                "systemInstruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "role": "user", "parts": parts }],
                "generationConfig": { "temperature": 0.2 }
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 90_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "Gemini VLM 请求失败 HTTP {}: {}",
                    resp.status,
                    truncate_str(&resp.body_text(), 240)
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 Gemini 响应失败: {e}")))?;
            v.pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| MiaoError::InvalidArgs("Gemini 响应缺少文本内容".into()))
        }
        AiProtocol::Anthropic => {
            let mut headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("anthropic-version".into(), "2023-06-01".into()),
            ];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                headers.push(("x-api-key".into(), k.to_string()));
            }
            let mut content = Vec::new();
            for (mime, bytes) in images {
                content.push(json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": mime,
                        "data": BASE64.encode(bytes)
                    }
                }));
            }
            content.push(json!({ "type": "text", "text": user_prompt }));
            let payload = json!({
                "model": model,
                "max_tokens": 1536,
                "system": system_prompt,
                "messages": [{ "role": "user", "content": content }]
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url: format!("{base}/messages"),
                headers,
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 90_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "Anthropic VLM 请求失败 HTTP {}: {}",
                    resp.status,
                    truncate_str(&resp.body_text(), 240)
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 Anthropic 响应失败: {e}")))?;
            v.pointer("/content/0/text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| MiaoError::InvalidArgs("Anthropic 响应缺少文本内容".into()))
        }
        other => Err(MiaoError::InvalidArgs(format!(
            "协议 {:?} 不支持多模态视觉理解",
            other
        ))),
    }
}

/// 从模型回复文本中提取 JSON 对象（自动剥离 Markdown 代码围栏与前后说明文字）。
pub fn extract_json_value(raw: &str) -> MiaoResult<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    // 尝试提取 ```json ... ``` 或最外层 { ... } / [ ... ]
    let cleaned = if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let after_lang = after.find('\n').map(|i| &after[i + 1..]).unwrap_or(after);
        after_lang.rfind("```").map(|end| &after_lang[..end]).unwrap_or(after_lang).trim()
    } else {
        trimmed
    };
    if let Ok(v) = serde_json::from_str::<Value>(cleaned) {
        return Ok(v);
    }
    let first_arr = cleaned.find('[');
    let first_obj = cleaned.find('{');
    let try_arr_first = match (first_arr, first_obj) {
        (Some(a), Some(o)) => a < o,
        (Some(_), None) => true,
        _ => false,
    };
    if try_arr_first {
        if let (Some(s), Some(e)) = (first_arr, cleaned.rfind(']')) {
            if e > s {
                if let Ok(v) = serde_json::from_str::<Value>(&cleaned[s..=e]) {
                    return Ok(v);
                }
            }
        }
    }
    if let (Some(s), Some(e)) = (first_obj, cleaned.rfind('}')) {
        if e > s {
            if let Ok(v) = serde_json::from_str::<Value>(&cleaned[s..=e]) {
                return Ok(v);
            }
        }
    }
    if !try_arr_first {
        if let (Some(s), Some(e)) = (first_arr, cleaned.rfind(']')) {
            if e > s {
                if let Ok(v) = serde_json::from_str::<Value>(&cleaned[s..=e]) {
                    return Ok(v);
                }
            }
        }
    }
    Err(MiaoError::InvalidArgs(format!(
        "无法从模型回复中解析 JSON：{}",
        truncate_str(trimmed, 160)
    )))
}

/// 批量视觉处理流水线（支持中途取消、实时进度推送、批次可撤销写入）。
pub fn run_vision_batch<F>(
    store: &AiConfigStore,
    db_path: &Path,
    read_only: bool,
    asset_ids: &[String],
    mode: VisionBatchMode,
    cancel_flag: Arc<AtomicBool>,
    mut on_progress: F,
) -> MiaoResult<VisionBatchReport>
where
    F: FnMut(usize, usize, &str),
{
    if read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止写入 AI 视觉分析结果".into()));
    }
    if asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("请先选择至少 1 项素材".into()));
    }
    let (provider, api_key, model, max_edge) = resolve_slot(store, "vlm")?;

    // 读取库内现有高频标签与目录名，引导 AI 对齐已有分类词表
    let (existing_tags, existing_folders) = pool::with_ro(db_path, |db| {
        let mut t = tags::list_tags(db.conn())?;
        t.sort_by(|a, b| b.asset_count.cmp(&a.asset_count));
        let tag_names: Vec<String> = t.into_iter().take(40).map(|x| x.name).collect();
        let f_tree = query::folder_tree(db.conn())?;
        let folder_names: Vec<String> = f_tree.into_iter().take(25).map(|f| f.name).collect();
        Ok((tag_names, folder_names))
    })?;

    let perms = PermissionConfig {
        read: true,
        organize: true,
        board: false,
        generate_export: false,
        max_batch_items_without_confirm: usize::MAX,
        allowed_export_dirs: Vec::new(),
        approval_mode: "trust".into(),
    };
    let ui = UiContextSnapshot::default();
    let tool_ctx = ToolContext {
        db_path: Some(db_path),
        read_only,
        source: ActionSource::BuiltinAction,
        client_name: &format!("VLM/{model}"),
        permissions: &perms,
        ui_context: &ui,
        confirm_hook: None,
    };

    let mut report = VisionBatchReport {
        mode: match mode {
            VisionBatchMode::TagOcr => "tag_ocr".into(),
            VisionBatchMode::PinAnnotations => "pin_annotations".into(),
            VisionBatchMode::ReversePrompt => "reverse_prompt".into(),
        },
        total: asset_ids.len(),
        processed: 0,
        skipped: 0,
        failed: 0,
        cancelled: false,
        batch_ids: Vec::new(),
        errors: Vec::new(),
        suggested_tags_queued: 0,
    };

    for (idx, aid) in asset_ids.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            report.cancelled = true;
            break;
        }
        let detail = match pool::with_ro(db_path, |db| asset_detail::asset_detail(db.conn(), aid))? {
            Some(d) if !d.is_offline => d,
            _ => {
                report.skipped += 1;
                on_progress(idx + 1, asset_ids.len(), "已跳过离线/缺失素材");
                continue;
            }
        };
        on_progress(idx, asset_ids.len(), &detail.file_name);

        // L2 缩图预处理（兼容 PSD/RAW/HDR 自动色调映射，节省 Token）
        let img_out = match execute_tool(
            &tool_ctx,
            "inspect_asset_image",
            json!({ "assetId": aid, "maxEdge": max_edge, "format": "jpeg" }),
        ) {
            Ok(o) => o,
            Err(e) => {
                report.failed += 1;
                report.errors.push(format!("{}: {e}", detail.file_name));
                continue;
            }
        };
        let Some(rendered) = img_out.image else {
            report.failed += 1;
            continue;
        };
        let imgs = vec![(rendered.mime_type, rendered.bytes)];

        let res: MiaoResult<(Vec<String>, usize)> = match mode {
            VisionBatchMode::TagOcr => process_tag_ocr(
                &tool_ctx,
                &provider,
                api_key.as_deref(),
                &model,
                &detail.id,
                &detail.file_name,
                &existing_tags,
                &existing_folders,
                &imgs,
            ),
            VisionBatchMode::PinAnnotations => process_pin_annotations(
                &tool_ctx,
                &provider,
                api_key.as_deref(),
                &model,
                &detail.id,
                &imgs,
            )
            .map(|b| (b, 0)),
            VisionBatchMode::ReversePrompt => process_reverse_prompt(
                &tool_ctx,
                &provider,
                api_key.as_deref(),
                &model,
                &detail.id,
                &imgs,
            )
            .map(|b| (b, 0)),
        };

        match res {
            Ok((bids, queued)) => {
                report.processed += 1;
                report.suggested_tags_queued += queued;
                report.batch_ids.extend(bids);
            }
            Err(e) => {
                report.failed += 1;
                report.errors.push(format!("{}: {e}", detail.file_name));
            }
        }
        on_progress(idx + 1, asset_ids.len(), &detail.file_name);
    }

    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn process_tag_ocr(
    ctx: &ToolContext<'_>,
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    asset_id: &str,
    file_name: &str,
    existing_tags: &[String],
    existing_folders: &[String],
    imgs: &[(String, Vec<u8>)],
) -> MiaoResult<(Vec<String>, usize)> {
    let sys = "你是专业视觉素材整理助手。请严格只返回一个合法 JSON 对象，不要包含额外解释。";
    let prompt = format!(
        "请分析这张图片（文件名：{file_name}），优先复用已有标签词表：{:?}；参考已有目录：{:?}。\n\
         严格返回以下 JSON 结构：\n\
         {{\n\
           \"tags\": [\"3~8个精炼中文标签（题材/风格/构图/色调）\"],\n\
           \"summary\": \"1~2句简洁中文画面描述\",\n\
           \"ocrText\": \"图中可读文字（海报文案/UI文字等，无文字则为空字符串）\",\n\
           \"style\": \"画风或设计风格（如 赛博朋克/极简/写实摄影/二次元）\",\n\
           \"mood\": \"画面情绪氛围（如 治愈/冷峻/科技感）\"\n\
         }}",
        existing_tags, existing_folders
    );

    let reply = call_vision_text(provider, api_key, model, sys, &prompt, imgs)?;
    let parsed = extract_json_value(&reply)?;

    let add_tags: Vec<String> = parsed
        .get("tags")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(10)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let summary = parsed.get("summary").and_then(Value::as_str).unwrap_or("").trim();
    let ocr = parsed.get("ocrText").and_then(Value::as_str).unwrap_or("").trim();
    let style = parsed.get("style").and_then(Value::as_str).unwrap_or("").trim();
    let mood = parsed.get("mood").and_then(Value::as_str).unwrap_or("").trim();

    let mut note_lines = Vec::new();
    if !summary.is_empty() {
        note_lines.push(format!("[AI 摘要] {summary}"));
    }
    if !ocr.is_empty() {
        note_lines.push(format!("[AI OCR] {ocr}"));
    }
    let note_append = if note_lines.is_empty() { None } else { Some(note_lines.join("\n")) };

    let mut batch_ids = Vec::new();
    let upd = execute_tool(
        ctx,
        "update_assets_metadata",
        json!({
            "assetIds": [asset_id],
            "addTags": add_tags,
            "note": note_append,
            "noteMode": "append",
            "reason": format!("VLM 视觉打标与 OCR ({file_name})")
        }),
    )?;
    if let Some(bid) = upd.data.get("batchId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        batch_ids.push(bid.to_string());
    }
    let suggested_queued = upd
        .data
        .get("suggestedTagsQueued")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;

    let mut meta_entries = Vec::new();
    if !style.is_empty() {
        meta_entries.push(json!({ "key": "ai.style", "value": style }));
    }
    if !mood.is_empty() {
        meta_entries.push(json!({ "key": "ai.mood", "value": mood }));
    }
    if !ocr.is_empty() {
        meta_entries.push(json!({ "key": "ai.ocr", "value": ocr }));
    }
    if !meta_entries.is_empty() {
        let m_out = execute_tool(
            ctx,
            "set_asset_custom_meta",
            json!({ "assetId": asset_id, "namespace": "miaopic.ai", "entries": meta_entries }),
        )?;
        if let Some(bid) = m_out.data.get("batchId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            batch_ids.push(bid.to_string());
        }
    }
    Ok((batch_ids, suggested_queued))
}

fn process_pin_annotations(
    ctx: &ToolContext<'_>,
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    asset_id: &str,
    imgs: &[(String, Vec<u8>)],
) -> MiaoResult<Vec<String>> {
    let sys = "你是资深视觉设计评审与构图分析专家。请严格只返回 JSON 数组，不要包含额外说明。";
    let prompt = "请在这张图中定位 3~5 个最关键的视觉观察点（构图焦点、主光源、版式/UI 亮点或潜在瑕疵），\n\
                  使用归一化坐标 xNorm, yNorm（范围 0.0~1.0，左上角为 0,0），严格返回 JSON 数组：\n\
                  [{\"xNorm\": 0.5, \"yNorm\": 0.4, \"content\": \"简短中文评注\", \"color\": \"#FF5A1F\"}]";
    let reply = call_vision_text(provider, api_key, model, sys, prompt, imgs)?;
    let parsed = extract_json_value(&reply)?;
    let arr = parsed
        .as_array()
        .or_else(|| parsed.get("pins").and_then(Value::as_array))
        .ok_or_else(|| MiaoError::InvalidArgs("模型未返回合法的图钉批注数组".into()))?;

    let mut pins = Vec::new();
    for item in arr.iter().take(8) {
        let x = item.get("xNorm").or_else(|| item.get("x")).and_then(Value::as_f64);
        let y = item.get("yNorm").or_else(|| item.get("y")).and_then(Value::as_f64);
        let content = item.get("content").and_then(Value::as_str).map(str::trim).unwrap_or("");
        if let (Some(xv), Some(yv)) = (x, y) {
            if !content.is_empty() {
                pins.push(json!({
                    "xNorm": xv.clamp(0.0, 1.0),
                    "yNorm": yv.clamp(0.0, 1.0),
                    "content": content,
                    "color": item.get("color").and_then(Value::as_str).unwrap_or("#FF5A1F"),
                }));
            }
        }
    }
    if pins.is_empty() {
        return Err(MiaoError::InvalidArgs("未能提取到有效坐标图钉".into()));
    }
    let out = execute_tool(ctx, "add_asset_annotations", json!({ "assetId": asset_id, "pins": pins }))?;
    Ok(out.data.get("batchId").and_then(Value::as_str).map(|s| vec![s.to_string()]).unwrap_or_default())
}

fn process_reverse_prompt(
    ctx: &ToolContext<'_>,
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    asset_id: &str,
    imgs: &[(String, Vec<u8>)],
) -> MiaoResult<Vec<String>> {
    let sys = "你是资深 AIGC 提示词工程师（精通 Flux / SDXL / Midjourney）。请严格只返回 JSON 对象。";
    let prompt = "请为这张参考图反推高质量英文生图提示词，严格返回 JSON：\n\
                  {\n\
                    \"prompt\": \"详细英文正向提示词（主体、材质、光影、镜头、构图、画质）\",\n\
                    \"negativePrompt\": \"精炼英文负向提示词\",\n\
                    \"tags\": [\"2~5个中文风格标签\"]\n\
                  }";
    let reply = call_vision_text(provider, api_key, model, sys, prompt, imgs)?;
    let parsed = extract_json_value(&reply)?;
    let pos = parsed.get("prompt").and_then(Value::as_str).unwrap_or("").trim();
    let neg = parsed.get("negativePrompt").and_then(Value::as_str).unwrap_or("").trim();
    if pos.is_empty() {
        return Err(MiaoError::InvalidArgs("模型未生成有效提示词".into()));
    }

    let mut entries = vec![json!({ "key": "ai.prompt", "value": pos })];
    if !neg.is_empty() {
        entries.push(json!({ "key": "ai.negative_prompt", "value": neg }));
    }
    let out = execute_tool(
        ctx,
        "set_asset_custom_meta",
        json!({ "assetId": asset_id, "namespace": "miaopic.ai", "entries": entries }),
    )?;
    Ok(out.data.get("batchId").and_then(Value::as_str).map(|s| vec![s.to_string()]).unwrap_or_default())
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_json_handles_fenced_and_raw_objects() {
        let fenced = "这里是分析结果：\n```json\n{\"tags\": [\"赛博\", \"夜景\"], \"summary\": \"雨夜霓虹\"}\n```";
        let v = extract_json_value(fenced).unwrap();
        assert_eq!(v["tags"][0], "赛博");
        assert_eq!(v["summary"], "雨夜霓虹");

        let arr = extract_json_value("说明：[{\"xNorm\": 0.5, \"yNorm\": 0.3, \"content\": \"主光源\"}]").unwrap();
        assert_eq!(arr[0]["content"], "主光源");
    }
}
