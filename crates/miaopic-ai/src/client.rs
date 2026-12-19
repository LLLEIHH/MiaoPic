//! 多协议 AI 客户端：连通性测试、模型发现与多模态推理（OpenAI 兼容 / Ollama / Gemini / Anthropic / ComfyUI）。

use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{AiConfigStore, AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};
use crate::provider_http::{auth_headers, normalized_base_url, truncate_preview};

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
    let base = normalized_base_url(provider)?;

    let started = Instant::now();
    let url = match provider.protocol {
        AiProtocol::Comfyui => format!("{base}/system_stats"),
        _ => format!("{base}/models"),
    };
    let headers = auth_headers(provider.protocol, api_key, &[("Accept", "application/json")]);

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
        format!("HTTP {}：{}", resp.status, truncate_preview(&preview, 180))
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
