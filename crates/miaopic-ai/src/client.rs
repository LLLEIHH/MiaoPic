//! 多协议 AI 客户端：连通性测试、模型发现与多模态推理（OpenAI 兼容 / Ollama / Gemini / Anthropic / ComfyUI）。

use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};

/// Provider 连通性检测结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTestResult {
    pub ok: bool,
    pub provider_id: String,
    pub status_code: u16,
    pub latency_ms: u64,
    pub message: String,
    pub discovered_models: Vec<String>,
}

/// 测试指定 Provider 的连通性并尽量拉取可用模型列表。
pub fn test_provider_connection(
    store: &AiConfigStore,
    provider_id: &str,
) -> MiaoResult<ProviderTestResult> {
    let cfg = store.load()?;
    let provider = cfg
        .providers
        .iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| MiaoError::InvalidArgs(format!("未找到 AI Provider: {provider_id}")))?;
    let api_key = store.get_provider_api_key(provider_id)?;
    test_provider_direct(provider, api_key.as_deref())
}

/// 直接使用传入的 Provider 定义和可选 API Key 执行连通性测试。
pub fn test_provider_direct(
    provider: &AiProviderConfig,
    api_key: Option<&str>,
) -> MiaoResult<ProviderTestResult> {
    let base = provider.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(MiaoError::InvalidArgs("Base URL 不能为空".into()));
    }

    let started = Instant::now();
    let (url, headers) = match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            let mut h = vec![("Accept".into(), "application/json".into())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                h.push(("Authorization".into(), format!("Bearer {k}")));
            }
            (format!("{base}/models"), h)
        }
        AiProtocol::Gemini => {
            let mut url = format!("{base}/models");
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                url.push_str(&format!("?key={k}"));
            }
            (url, vec![("Accept".into(), "application/json".into())])
        }
        AiProtocol::Anthropic => {
            let mut h = vec![
                ("Accept".into(), "application/json".into()),
                ("anthropic-version".into(), "2023-06-01".into()),
            ];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                h.push(("x-api-key".into(), k.to_string()));
            }
            (format!("{base}/models"), h)
        }
        AiProtocol::Comfyui => {
            (format!("{base}/system_stats"), vec![("Accept".into(), "application/json".into())])
        }
        AiProtocol::LocalOnnx => {
            return Ok(ProviderTestResult {
                ok: true,
                provider_id: provider.id.clone(),
                status_code: 200,
                latency_ms: 0,
                message: "本地 ONNX 运行包槽位已预留（将于 M2 支持按需下载）".into(),
                discovered_models: Vec::new(),
            });
        }
    };

    let resp = send_request(&HttpRequest {
        method: "GET".into(),
        url,
        headers,
        body: None,
        timeout_ms: 12_000,
    })?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let ok = (200..300).contains(&resp.status);

    let mut models = Vec::new();
    if ok {
        if let Ok(v) = serde_json::from_slice::<Value>(&resp.body) {
            // OpenAI / Anthropic: { "data": [{ "id": "..." }] }
            if let Some(arr) = v.get("data").and_then(Value::as_array) {
                for item in arr.iter().take(64) {
                    if let Some(id) = item.get("id").and_then(Value::as_str) {
                        models.push(id.to_string());
                    }
                }
            }
            // Gemini: { "models": [{ "name": "models/gemini-..." }] }
            if let Some(arr) = v.get("models").and_then(Value::as_array) {
                for item in arr.iter().take(64) {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        models.push(name.trim_start_matches("models/").to_string());
                    }
                }
            }
        }
    }

    let message = if ok {
        match provider.protocol {
            AiProtocol::Comfyui => format!("ComfyUI 服务在线（延迟 {latency_ms}ms）"),
            _ => format!("连接成功，发现 {} 个模型（延迟 {latency_ms}ms）", models.len()),
        }
    } else {
        let preview = resp.body_text();
        let short: String = preview.chars().take(180).collect();
        format!("HTTP {}：{}", resp.status, short)
    };

    Ok(ProviderTestResult {
        ok,
        provider_id: provider.id.clone(),
        status_code: resp.status,
        latency_ms,
        message,
        discovered_models: models,
    })
}

/// 最小化文本补全入口（供 M1 烟测及后续 M2/M3 复用）。
pub fn complete_text(
    provider: &AiProviderConfig,
    api_key: Option<&str>,
    model: &str,
    system_prompt: &str,
    user_prompt: &str,
) -> MiaoResult<String> {
    let base = provider.base_url.trim().trim_end_matches('/');
    let eff_model = if model.trim().is_empty() { provider.default_model.as_str() } else { model.trim() };
    if eff_model.is_empty() {
        return Err(MiaoError::InvalidArgs("未指定模型名称".into()));
    }

    match provider.protocol {
        AiProtocol::OpenaiCompatible => {
            let mut headers = vec![("Content-Type".into(), "application/json".into())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                headers.push(("Authorization".into(), format!("Bearer {k}")));
            }
            let payload = json!({
                "model": eff_model,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ]
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url: format!("{base}/chat/completions"),
                headers,
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 45_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "模型调用失败 HTTP {}: {}",
                    resp.status,
                    resp.body_text()
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析模型响应失败: {e}")))?;
            v.pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| MiaoError::InvalidArgs("响应中缺少 choices[0].message.content".into()))
        }
        AiProtocol::Gemini => {
            let mut url = format!("{base}/models/{eff_model}:generateContent");
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                url.push_str(&format!("?key={k}"));
            }
            let payload = json!({
                "systemInstruction": { "parts": [{ "text": system_prompt }] },
                "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }]
            });
            let resp = send_request(&HttpRequest {
                method: "POST".into(),
                url,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: Some(serde_json::to_vec(&payload).unwrap_or_default()),
                timeout_ms: 45_000,
            })?;
            if !(200..300).contains(&resp.status) {
                return Err(MiaoError::IoPermission(format!(
                    "Gemini 调用失败 HTTP {}: {}",
                    resp.status,
                    resp.body_text()
                )));
            }
            let v: Value = serde_json::from_slice(&resp.body)
                .map_err(|e| MiaoError::InvalidArgs(format!("解析 Gemini 响应失败: {e}")))?;
            v.pointer("/candidates/0/content/parts/0/text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| MiaoError::InvalidArgs("Gemini 响应中缺少文本内容".into()))
        }
        other => Err(MiaoError::InvalidArgs(format!(
            "协议 {:?} 暂不支持通用文本补全",
            other
        ))),
    }
}
