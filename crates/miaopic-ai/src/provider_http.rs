//! AI Provider 统一 HTTP 协议封装（鉴权头构造、Base URL 校验、JSON POST 派发与错误体截断）。
//!
//! 将 OpenAI 兼容 / Gemini / Anthropic / ComfyUI 在 `client`、`vision`、`agent`、`embedding`、
//! `image_gen` 中重复出现的请求头构造、状态码校验与响应解析收敛为单一真相源。

use serde_json::Value;

use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{AiProtocol, AiProviderConfig};
use crate::http::{send_request, HttpRequest};

/// 归一化并校验 Provider Base URL（剔除首尾空白与尾部 `/`）。
pub(crate) fn normalized_base_url(provider: &AiProviderConfig) -> MiaoResult<&str> {
    let base = provider.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(MiaoError::InvalidArgs("Base URL 不能为空".into()));
    }
    Ok(base)
}

/// 按协议构造基础头与鉴权头（Gemini 始终通过 `x-goog-api-key` 请求头传参，绝不拼入 URL Query）。
pub(crate) fn auth_headers(
    protocol: AiProtocol,
    api_key: Option<&str>,
    extra: &[(&str, &str)],
) -> Vec<(String, String)> {
    let mut headers: Vec<(String, String)> =
        extra.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
    let key = api_key.filter(|s| !s.is_empty());
    match protocol {
        AiProtocol::OpenaiCompatible => {
            if let Some(k) = key {
                headers.push(("Authorization".into(), format!("Bearer {k}")));
            }
        }
        AiProtocol::Gemini => {
            if let Some(k) = key {
                headers.push(("x-goog-api-key".into(), k.to_string()));
            }
        }
        AiProtocol::Anthropic => {
            headers.push(("anthropic-version".into(), "2023-06-01".into()));
            if let Some(k) = key {
                headers.push(("x-api-key".into(), k.to_string()));
            }
        }
        AiProtocol::Comfyui => {}
    }
    headers
}

/// 构造 `Content-Type: application/json` + 协议鉴权头。
pub(crate) fn json_headers(
    protocol: AiProtocol,
    api_key: Option<&str>,
) -> Vec<(String, String)> {
    auth_headers(protocol, api_key, &[("Content-Type", "application/json")])
}

/// 按字符数安全截断错误响应预览，防止大段 HTML/JSON 错误页污染 UI 提示与日志。
pub(crate) fn truncate_preview(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// 发送 JSON POST 请求，校验 2xx 状态码并反序列化为 `serde_json::Value`。
pub(crate) fn post_json(
    url: String,
    headers: Vec<(String, String)>,
    payload: &Value,
    timeout_ms: u32,
    context_label: &str,
) -> MiaoResult<Value> {
    let body = serde_json::to_vec(payload)
        .map_err(|e| MiaoError::InvalidArgs(format!("序列化{context_label}请求失败: {e}")))?;
    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url,
        headers,
        body: Some(body),
        timeout_ms,
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(MiaoError::IoPermission(format!(
            "{context_label}失败 HTTP {}: {}",
            resp.status,
            truncate_preview(&resp.body_text(), 240)
        )));
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析{context_label}响应失败: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_headers_match_each_protocol() {
        let openai = json_headers(AiProtocol::OpenaiCompatible, Some("sk-1"));
        assert!(openai.contains(&("Content-Type".into(), "application/json".into())));
        assert!(openai.contains(&("Authorization".into(), "Bearer sk-1".into())));

        let gemini = json_headers(AiProtocol::Gemini, Some("gk-2"));
        assert!(gemini.contains(&("x-goog-api-key".into(), "gk-2".into())));

        let anthropic = json_headers(AiProtocol::Anthropic, Some("ak-3"));
        assert!(anthropic.contains(&("anthropic-version".into(), "2023-06-01".into())));
        assert!(anthropic.contains(&("x-api-key".into(), "ak-3".into())));

        let comfy = auth_headers(AiProtocol::Comfyui, Some("ignored"), &[("Accept", "application/json")]);
        assert_eq!(comfy, vec![("Accept".into(), "application/json".into())]);
    }

    #[test]
    fn truncate_preview_handles_multibyte_utf8() {
        assert_eq!(truncate_preview("你好世界ABC", 4), "你好世界");
        assert_eq!(truncate_preview("short", 20), "short");
    }
}
