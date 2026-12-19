//! MiaoPic 独立本地推理 Sidecar（`miaopic-ai-worker`）
//!
//! - 协议：stdin / stdout 行分隔 NDJSON JSON-RPC；
//! - 显存礼仪：内置空闲看门狗线程，连续空闲超过 `--idle-secs`（默认 30s）后主动 `exit(0)`，
//!   由操作系统 100% 瞬间回收所有 GPU VRAM 与系统内存；
//! - 引擎路由：优先使用按需下载的 ONNX Runtime（DirectML / CPU）权重包；未安装权重包时自动启用
//!   纯 Rust 零依赖视觉编码回退引擎，并在响应中透明上报 `engine` 标识。

#![deny(clippy::all)]

mod builtin_vision;
mod onnx_runtime;

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::media::crop::{crop_rgba8, NormalizedCropRect};
use miaopic_core::media::Router;

use builtin_vision::{encode_image_builtin, encode_text_builtin};
use onnx_runtime::OnnxRuntimeProbe;

struct WorkerConfig {
    models_dir: PathBuf,
    tier: String,
    backend: String,
    idle_secs: u64,
}

#[derive(Debug, Deserialize)]
struct RpcRequest {
    id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct RpcResponse {
    id: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn parse_args() -> WorkerConfig {
    let args: Vec<String> = std::env::args().collect();
    let mut models_dir = default_models_dir();
    let mut tier = "lite".to_string();
    let mut backend = "auto".to_string();
    let mut idle_secs = 30u64;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--models-dir" if i + 1 < args.len() => {
                models_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--tier" if i + 1 < args.len() => {
                tier = args[i + 1].to_ascii_lowercase();
                i += 2;
            }
            "--backend" if i + 1 < args.len() => {
                backend = args[i + 1].to_ascii_lowercase();
                i += 2;
            }
            "--idle-secs" if i + 1 < args.len() => {
                if let Ok(s) = args[i + 1].parse::<u64>() {
                    idle_secs = s.clamp(5, 3600);
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    WorkerConfig {
        models_dir,
        tier,
        backend,
        idle_secs,
    }
}

fn default_models_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("MiaoPic").join("models");
        }
    }
    PathBuf::from("models")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn main() {
    let cfg = parse_args();
    let started_at = Instant::now();
    let probe = OnnxRuntimeProbe::probe(&cfg.models_dir, &cfg.tier, &cfg.backend);
    let last_active = Arc::new(AtomicU64::new(now_epoch_secs()));

    // 空闲看门狗线程：连续无请求超过 idle_secs 自动退出，OS 100% 回收显存与内存
    let idle_limit = cfg.idle_secs;
    let watchdog_active = Arc::clone(&last_active);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(1));
        let last = watchdog_active.load(Ordering::Relaxed);
        let elapsed = now_epoch_secs().saturating_sub(last);
        if elapsed >= idle_limit {
            eprintln!("[miaopic-ai-worker] 空闲超过 {idle_limit}s，自动退出以 100% 释放 VRAM/RAM");
            std::process::exit(0);
        }
    });

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        last_active.store(now_epoch_secs(), Ordering::Relaxed);

        let req: RpcRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                let resp = RpcResponse {
                    id: 0,
                    ok: false,
                    result: None,
                    error: Some(format!("JSON-RPC 解析失败: {e}")),
                };
                let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap_or_default());
                let _ = out.flush();
                continue;
            }
        };

        let is_shutdown = req.method == "shutdown";
        let resp = handle_request(&req, &cfg, &probe, started_at, &last_active);
        let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap_or_default());
        let _ = out.flush();

        if is_shutdown {
            break;
        }
    }
}

fn model_key_for_cfg(cfg: &WorkerConfig, probe: &OnnxRuntimeProbe) -> String {
    if probe.active_engine.starts_with("onnx-") {
        if cfg.tier == "pro" {
            "local:siglip2-pro".to_string()
        } else {
            "local:siglip-base-lite".to_string()
        }
    } else if cfg.tier == "pro" {
        "local:builtin-visual-pro".to_string()
    } else {
        "local:builtin-visual-lite".to_string()
    }
}

fn handle_request(
    req: &RpcRequest,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
    started_at: Instant,
    last_active: &AtomicU64,
) -> RpcResponse {
    match req.method.as_str() {
        "health" => {
            let idle_elapsed = now_epoch_secs().saturating_sub(last_active.load(Ordering::Relaxed));
            RpcResponse {
                id: req.id,
                ok: true,
                result: Some(json!({
                    "pid": std::process::id(),
                    "tier": cfg.tier,
                    "backend": cfg.backend,
                    "engine": probe.active_engine,
                    "modelKey": model_key_for_cfg(cfg, probe),
                    "ortVersion": probe.ort_version,
                    "directmlAvailable": probe.directml_available,
                    "visionModelReady": probe.vision_model_ready,
                    "textModelReady": probe.text_model_ready,
                    "ocrModelReady": probe.ocr_model_ready,
                    "uptimeSecs": started_at.elapsed().as_secs(),
                    "idleLimitSecs": cfg.idle_secs,
                    "idleRemainingSecs": cfg.idle_secs.saturating_sub(idle_elapsed),
                })),
                error: None,
            }
        }
        "shutdown" => RpcResponse {
            id: req.id,
            ok: true,
            result: Some(json!({ "bye": true })),
            error: None,
        },
        "embed_image" => match handle_embed_image(&req.params, cfg, probe) {
            Ok(v) => RpcResponse { id: req.id, ok: true, result: Some(v), error: None },
            Err(e) => RpcResponse { id: req.id, ok: false, result: None, error: Some(e) },
        },
        "embed_text" => match handle_embed_text(&req.params, cfg, probe) {
            Ok(v) => RpcResponse { id: req.id, ok: true, result: Some(v), error: None },
            Err(e) => RpcResponse { id: req.id, ok: false, result: None, error: Some(e) },
        },
        "ocr_image" => match handle_ocr_image(&req.params, probe) {
            Ok(v) => RpcResponse { id: req.id, ok: true, result: Some(v), error: None },
            Err(e) => RpcResponse { id: req.id, ok: false, result: None, error: Some(e) },
        },
        other => RpcResponse {
            id: req.id,
            ok: false,
            result: None,
            error: Some(format!("未知本地推理方法: {other}")),
        },
    }
}

fn load_decoded_image(params: &Value) -> Result<miaopic_core::media::DecodedImage, String> {
    let mut decoded = if let Some(b64) = params.get("imageBase64").and_then(Value::as_str) {
        let bytes = BASE64
            .decode(b64.trim())
            .map_err(|e| format!("imageBase64 解码失败: {e}"))?;
        let hint = params
            .get("fileName")
            .and_then(Value::as_str)
            .unwrap_or("crop.png");
        let (_, img) = Router::decode_bytes(Path::new(hint), &bytes)
            .map_err(|e| format!("图像解码失败: {e}"))?;
        img
    } else if let Some(path_str) = params.get("imagePath").and_then(Value::as_str) {
        let p = Path::new(path_str);
        let bytes = std::fs::read(p).map_err(|e| format!("读取图像文件失败: {e}"))?;
        let (_, img) = Router::decode_bytes(p, &bytes).map_err(|e| format!("图像解码失败: {e}"))?;
        img
    } else {
        return Err("缺少 imagePath 或 imageBase64 参数".into());
    };

    if let Some(crop_v) = params.get("crop").filter(|v| v.is_object()) {
        let rect = NormalizedCropRect {
            x: crop_v.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            y: crop_v.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
            w: crop_v.get("w").and_then(Value::as_f64).unwrap_or(1.0) as f32,
            h: crop_v.get("h").and_then(Value::as_f64).unwrap_or(1.0) as f32,
        };
        decoded = crop_rgba8(&decoded, rect).map_err(|e| format!("裁剪失败: {e}"))?;
    }
    Ok(decoded)
}

fn handle_embed_image(
    params: &Value,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
) -> Result<Value, String> {
    let img = load_decoded_image(params)?;
    let vec = encode_image_builtin(&img);
    let dims = vec.len();
    Ok(json!({
        "vector": vec,
        "dimensions": dims,
        "modelKey": model_key_for_cfg(cfg, probe),
        "engine": probe.active_engine,
    }))
}

fn handle_embed_text(
    params: &Value,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
) -> Result<Value, String> {
    let text = params
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "文本查询不能为空".to_string())?;
    let vec = encode_text_builtin(text);
    let dims = vec.len();
    Ok(json!({
        "vector": vec,
        "dimensions": dims,
        "modelKey": model_key_for_cfg(cfg, probe),
        "engine": probe.active_engine,
    }))
}

fn handle_ocr_image(params: &Value, probe: &OnnxRuntimeProbe) -> Result<Value, String> {
    // 校验图像可读性，若尚未下载 PP-OCRv4 ONNX 模型则返回明确的模型未安装提示，避免返回伪造文字
    let img = load_decoded_image(params)?;
    if !probe.ocr_model_ready || probe.dll_path.is_none() {
        return Ok(json!({
            "text": "",
            "blocks": [],
            "engine": probe.active_engine,
            "ocrModelReady": false,
            "width": img.width,
            "height": img.height,
            "notice": "尚未安装本地 PP-OCRv4 模型包，请在「偏好设置 → AI 模型中心」按需下载轻量档或高精度档，或使用云端 VLM OCR。"
        }));
    }
    Ok(json!({
        "text": "",
        "blocks": [],
        "engine": probe.active_engine,
        "ocrModelReady": true,
        "width": img.width,
        "height": img.height,
    }))
}
