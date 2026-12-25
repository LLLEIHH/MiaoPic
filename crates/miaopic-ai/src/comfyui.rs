//! ComfyUI HTTP API 客户端：工作流参数槽位注入、参考图 multipart 上传、队列提交与历史轮询拉图。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rand::Rng;
use serde_json::{json, Value};

use miaopic_core::db::comfy_templates::ComfyParamBinding;
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::http::{send_request, HttpRequest};

/// 清洗 multipart `filename` 参数，剔除双引号、路径分隔符、CRLF 与控制字符，防范头部注入。
pub(crate) fn sanitize_multipart_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '"' | '\\' | '/' | '\r' | '\n' | '\0') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "upload.png".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 将 PNG 字节以 `multipart/form-data` 上传至 ComfyUI `/upload/image`，返回服务器登记的文件名。
pub fn upload_image_multipart(
    base_url: &str,
    filename: &str,
    png_bytes: &[u8],
) -> MiaoResult<String> {
    let base = base_url.trim().trim_end_matches('/');
    let boundary = format!("----MiaoPicBoundary{}", miaopic_core::db::ids::new_id());
    let safe_filename = sanitize_multipart_filename(filename);

    let mut body = Vec::with_capacity(png_bytes.len() + 512);
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"image\"; filename=\"{safe_filename}\"\r\n\
             Content-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(png_bytes);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(b"Content-Disposition: form-data; name=\"overwrite\"\r\n\r\ntrue\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url: format!("{base}/upload/image"),
        headers: vec![(
            "Content-Type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        )],
        body: Some(body),
        timeout_ms: 30_000,
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(MiaoError::IoPermission(format!(
            "ComfyUI 上传参考图失败 HTTP {}: {}",
            resp.status,
            resp.body_text()
        )));
    }
    let v: Value = serde_json::from_slice(&resp.body)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析 ComfyUI 上传响应失败: {e}")))?;
    v.get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| MiaoError::InvalidArgs("ComfyUI /upload/image 响应缺少 name 字段".into()))
}

/// 根据模板参数槽位绑定，把表单/Agent 参数与已上传图片名安全注入 ComfyUI API Workflow JSON。
pub fn inject_workflow_bindings(
    base_workflow: &Value,
    bindings: &[ComfyParamBinding],
    params: &HashMap<String, Value>,
    uploaded_images: &HashMap<String, String>,
) -> MiaoResult<Value> {
    let mut wf = base_workflow.clone();
    let Some(root) = wf.as_object_mut() else {
        return Err(MiaoError::InvalidArgs("ComfyUI 工作流 JSON 顶层必须为对象".into()));
    };

    for b in bindings {
        let Some(node) = root.get_mut(&b.node_id).and_then(Value::as_object_mut) else {
            continue;
        };
        let inputs = node
            .entry("inputs")
            .or_insert_with(|| Value::Object(Default::default()))
            .as_object_mut();
        let Some(inputs) = inputs else {
            continue;
        };

        let val = match b.param_type.as_str() {
            "asset_image" => {
                if let Some(uploaded) = uploaded_images.get(&b.param_key) {
                    Value::String(uploaded.clone())
                } else if let Some(first) = uploaded_images.values().next() {
                    Value::String(first.clone())
                } else {
                    continue;
                }
            }
            "seed" => {
                let requested = params
                    .get(&b.param_key)
                    .and_then(Value::as_i64)
                    .or_else(|| b.default_value.as_i64())
                    .unwrap_or(-1);
                let eff_seed = if requested < 0 {
                    (rand::rng().next_u64() & 0x0000_FFFF_FFFF_FFFF) as i64
                } else {
                    requested
                };
                json!(eff_seed)
            }
            "integer" => {
                let n = params
                    .get(&b.param_key)
                    .and_then(Value::as_i64)
                    .or_else(|| b.default_value.as_i64());
                match n {
                    Some(v) => json!(v),
                    None => continue,
                }
            }
            "number" => {
                let n = params
                    .get(&b.param_key)
                    .and_then(Value::as_f64)
                    .or_else(|| b.default_value.as_f64());
                match n {
                    Some(v) => json!(v),
                    None => continue,
                }
            }
            _ => {
                if let Some(v) = params.get(&b.param_key) {
                    v.clone()
                } else if !b.default_value.is_null() {
                    b.default_value.clone()
                } else {
                    continue;
                }
            }
        };
        inputs.insert(b.input_key.clone(), val);
    }

    Ok(wf)
}

/// 提交 ComfyUI 工作流、轮询 `/history/{prompt_id}` 直到生成完成并下载输出图像字节。
pub fn submit_and_fetch_images<F>(
    base_url: &str,
    workflow: &Value,
    output_node_ids: &[String],
    cancel_flag: Arc<AtomicBool>,
    mut on_progress: F,
) -> MiaoResult<Vec<Vec<u8>>>
where
    F: FnMut(&str),
{
    let base = base_url.trim().trim_end_matches('/');
    let client_id = format!("miaopic_{}", miaopic_core::db::ids::new_id());
    on_progress("正在向 ComfyUI 提交工作流...");

    let submit_payload = json!({
        "prompt": workflow,
        "client_id": client_id
    });
    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url: format!("{base}/prompt"),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: Some(serde_json::to_vec(&submit_payload).unwrap_or_default()),
        timeout_ms: 20_000,
    })?;
    if !(200..300).contains(&resp.status) {
        return Err(MiaoError::IoPermission(format!(
            "ComfyUI /prompt 提交失败 HTTP {}: {}",
            resp.status,
            resp.body_text()
        )));
    }
    let v: Value = serde_json::from_slice(&resp.body)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析 ComfyUI /prompt 响应失败: {e}")))?;
    let prompt_id = v
        .get("prompt_id")
        .and_then(Value::as_str)
        .ok_or_else(|| MiaoError::InvalidArgs("ComfyUI 响应缺少 prompt_id".into()))?
        .to_string();

    let started = Instant::now();
    let max_wait = Duration::from_secs(180);
    let mut outputs_obj: Option<Value> = None;
    const MAX_HISTORY_POLL_RETRIES: u32 = 3;
    let mut consecutive_poll_errors = 0u32;

    while started.elapsed() < max_wait {
        if cancel_flag.load(Ordering::Relaxed) {
            let _ = send_request(&HttpRequest {
                method: "POST".into(),
                url: format!("{base}/interrupt"),
                headers: vec![],
                body: None,
                timeout_ms: 5_000,
            });
            return Err(MiaoError::Cancelled("ComfyUI 生图任务已被用户中止".into()));
        }

        on_progress(&format!(
            "ComfyUI 渲染中（已等待 {}s）...",
            started.elapsed().as_secs()
        ));
        let hist = match send_request(&HttpRequest {
            method: "GET".into(),
            url: format!("{base}/history/{prompt_id}"),
            headers: vec![("Accept".into(), "application/json".into())],
            body: None,
            timeout_ms: 10_000,
        }) {
            Ok(resp) => {
                consecutive_poll_errors = 0;
                resp
            }
            Err(e) => {
                consecutive_poll_errors += 1;
                if consecutive_poll_errors > MAX_HISTORY_POLL_RETRIES {
                    return Err(e);
                }
                thread::sleep(Duration::from_millis(800));
                continue;
            }
        };
        if (200..300).contains(&hist.status) {
            if let Ok(hv) = serde_json::from_slice::<Value>(&hist.body) {
                if let Some(entry) = hv.get(&prompt_id) {
                    if let Some(status_obj) = entry.get("status") {
                        let status_str = status_obj
                            .get("status_str")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if status_str.eq_ignore_ascii_case("error")
                            || status_str.eq_ignore_ascii_case("failed")
                        {
                            let detail = status_obj
                                .get("messages")
                                .map(|m| m.to_string())
                                .unwrap_or_default();
                            return Err(MiaoError::InvalidArgs(format!(
                                "ComfyUI 工作流执行失败（{status_str}）: {}",
                                detail.chars().take(320).collect::<String>()
                            )));
                        }
                    }
                    if let Some(outs) = entry.get("outputs") {
                        if outs.as_object().is_some_and(|m| !m.is_empty()) {
                            outputs_obj = Some(outs.clone());
                            break;
                        }
                    }
                    if entry
                        .pointer("/status/completed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        return Err(MiaoError::InvalidArgs(
                            "ComfyUI 工作流已结束但未生成任何输出图像".into(),
                        ));
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(800));
    }

    let Some(outs) = outputs_obj else {
        return Err(MiaoError::IoPermission("等待 ComfyUI 渲染结果超时（180s）".into()));
    };

    on_progress("正在拉取 ComfyUI 输出图像...");
    let mut images = Vec::new();
    if let Some(map) = outs.as_object() {
        for (node_id, node_out) in map {
            if !output_node_ids.is_empty() && !output_node_ids.contains(node_id) {
                continue;
            }
            if let Some(arr) = node_out.get("images").and_then(Value::as_array) {
                for img_meta in arr {
                    if cancel_flag.load(Ordering::Relaxed) {
                        return Err(MiaoError::Cancelled("ComfyUI 生图任务已被用户中止".into()));
                    }
                    let Some(fname) = img_meta.get("filename").and_then(Value::as_str) else {
                        continue;
                    };
                    let subfolder = img_meta.get("subfolder").and_then(Value::as_str).unwrap_or("");
                    let img_type = img_meta.get("type").and_then(Value::as_str).unwrap_or("output");
                    let view_url = format!(
                        "{base}/view?filename={}&subfolder={}&type={}",
                        url_encode_basic(fname),
                        url_encode_basic(subfolder),
                        url_encode_basic(img_type)
                    );
                    let dl = send_request(&HttpRequest {
                        method: "GET".into(),
                        url: view_url,
                        headers: vec![],
                        body: None,
                        timeout_ms: 30_000,
                    })?;
                    if (200..300).contains(&dl.status) && !dl.body.is_empty() {
                        images.push(dl.body);
                    }
                }
            }
        }
    }

    if images.is_empty() {
        return Err(MiaoError::InvalidArgs("ComfyUI 工作流已完成，但未产生任何输出图像".into()));
    }
    Ok(images)
}

fn url_encode_basic(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_binding_injection_replaces_prompt_seed_and_image() {
        let wf = json!({
            "3": { "class_type": "KSampler", "inputs": { "seed": 1, "denoise": 0.8 } },
            "6": { "class_type": "CLIPTextEncode", "inputs": { "text": "" } },
            "10": { "class_type": "LoadImage", "inputs": { "image": "" } }
        });
        let bindings = vec![
            ComfyParamBinding { param_key: "prompt".into(), label: "P".into(), param_type: "string".into(), node_id: "6".into(), input_key: "text".into(), default_value: json!("") },
            ComfyParamBinding { param_key: "seed".into(), label: "S".into(), param_type: "seed".into(), node_id: "3".into(), input_key: "seed".into(), default_value: json!(-1) },
            ComfyParamBinding { param_key: "referenceImage".into(), label: "I".into(), param_type: "asset_image".into(), node_id: "10".into(), input_key: "image".into(), default_value: json!("") },
        ];
        let mut params = HashMap::new();
        params.insert("prompt".into(), json!("cyberpunk tea shop"));
        let mut uploaded = HashMap::new();
        uploaded.insert("referenceImage".into(), "ref_01.png".into());

        let patched = inject_workflow_bindings(&wf, &bindings, &params, &uploaded).unwrap();
        assert_eq!(patched["6"]["inputs"]["text"], "cyberpunk tea shop");
        assert_eq!(patched["10"]["inputs"]["image"], "ref_01.png");
        assert!(patched["3"]["inputs"]["seed"].as_i64().unwrap() >= 0);
    }

    #[test]
    fn sanitize_multipart_filename_strips_quotes_crlf_and_paths() {
        assert_eq!(
            sanitize_multipart_filename("evil\"\r\nX-Injected: 1/..\\pic.png"),
            "evil___X-Injected: 1_.._pic.png"
        );
        assert_eq!(sanitize_multipart_filename("   "), "upload.png");
        assert_eq!(sanitize_multipart_filename("miaopic_ref_1.png"), "miaopic_ref_1.png");
    }
}
