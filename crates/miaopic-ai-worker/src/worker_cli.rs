//! MiaoPic 独立本地推理 Sidecar（`miaopic-ai-worker`）
//!
//! - 协议：stdin / stdout 行分隔 NDJSON JSON-RPC；
//! - 显存保护：内置空闲看门狗线程，连续空闲超过 `--idle-secs`（默认 30s）后主动 `exit(0)`，
//!   由操作系统 100% 瞬间回收所有 GPU VRAM 与系统内存；
//! - 引擎路由：当已安装 `onnxruntime.dll` 与 ONNX 权重包时执行真正的 ONNX Runtime（DirectML GPU / CPU）
//!   张量前向推理（SigLIP2 图像/文本编码 + PP-OCRv5 识字）；未安装时自动回退至纯 Rust 离线视觉编码器。

use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use miaopic_core::media::crop::{crop_rgba8, NormalizedCropRect};
use miaopic_core::media::{DecodedImage, Router};

use crate::builtin_vision::{encode_image_builtin, encode_text_builtin};
use crate::ocr_pipeline::{resize_rgba_bilinear, run_ppocr_v5, OcrDictionary};
use crate::onnx_runtime::{OnnxRuntimeProbe, OrtOutputTensor, OrtRuntime, OrtSessionHandle};
use crate::tokenizer::LocalTokenizer;

struct WorkerConfig {
    models_dir: PathBuf,
    tier: String,
    backend: String,
    idle_secs: u64,
}

#[derive(Debug, Clone)]
struct VisionPreprocessSpec {
    width: usize,
    height: usize,
    mean: [f32; 3],
    std: [f32; 3],
}

impl VisionPreprocessSpec {
    fn load(tier_dir: &Path, tier: &str) -> Self {
        let default_size = if tier == "pro" { 384 } else { 224 };
        let mut spec = Self {
            width: default_size,
            height: default_size,
            mean: [0.5, 0.5, 0.5],
            std: [0.5, 0.5, 0.5],
        };
        let cfg_path = tier_dir.join("preprocessor_config.json");
        if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(w) = v.pointer("/size/width").and_then(Value::as_u64) {
                    spec.width = w.clamp(64, 1024) as usize;
                }
                if let Some(h) = v.pointer("/size/height").and_then(Value::as_u64) {
                    spec.height = h.clamp(64, 1024) as usize;
                }
                if let Some(arr) = v.get("image_mean").and_then(Value::as_array) {
                    if arr.len() >= 3 {
                        spec.mean = [
                            arr[0].as_f64().unwrap_or(0.5) as f32,
                            arr[1].as_f64().unwrap_or(0.5) as f32,
                            arr[2].as_f64().unwrap_or(0.5) as f32,
                        ];
                    }
                }
                if let Some(arr) = v.get("image_std").and_then(Value::as_array) {
                    if arr.len() >= 3 {
                        spec.std = [
                            arr[0].as_f64().unwrap_or(0.5).max(1e-5) as f32,
                            arr[1].as_f64().unwrap_or(0.5).max(1e-5) as f32,
                            arr[2].as_f64().unwrap_or(0.5).max(1e-5) as f32,
                        ];
                    }
                }
            }
        }
        spec
    }
}

/// 懒加载的 ONNX 推理会话缓存（注意字段声明顺序：Session 必须先于 `runtime` Drop）。
struct InferenceCache {
    vision_session: Option<OrtSessionHandle>,
    text_session: Option<OrtSessionHandle>,
    ocr_det_session: Option<OrtSessionHandle>,
    ocr_rec_session: Option<OrtSessionHandle>,
    tokenizer: Option<LocalTokenizer>,
    ocr_dict: Option<OcrDictionary>,
    preprocess: VisionPreprocessSpec,
    runtime: Option<OrtRuntime>,
    runtime_init_attempted: bool,
    vision_init_attempted: bool,
    text_init_attempted: bool,
    ocr_init_attempted: bool,
    runtime_init_error: Option<String>,
    vision_init_error: Option<String>,
    text_init_error: Option<String>,
}

impl InferenceCache {
    fn new(tier_dir: &Path, tier: &str) -> Self {
        Self {
            vision_session: None,
            text_session: None,
            ocr_det_session: None,
            ocr_rec_session: None,
            tokenizer: None,
            ocr_dict: None,
            preprocess: VisionPreprocessSpec::load(tier_dir, tier),
            runtime: None,
            runtime_init_attempted: false,
            vision_init_attempted: false,
            text_init_attempted: false,
            ocr_init_attempted: false,
            runtime_init_error: None,
            vision_init_error: None,
            text_init_error: None,
        }
    }

    fn ensure_runtime(&mut self, probe: &OnnxRuntimeProbe) -> Option<&OrtRuntime> {
        if !self.runtime_init_attempted {
            self.runtime_init_attempted = true;
            if let Some(dll) = &probe.dll_path {
                match OrtRuntime::load_with_library(dll, probe.probed_library()) {
                    Ok(rt) => self.runtime = Some(rt),
                    Err(e) => {
                        eprintln!("[miaopic-ai-worker] 初始化 ONNX Runtime 失败: {e}");
                        self.runtime_init_error = Some(e);
                    }
                }
            } else {
                self.runtime_init_error =
                    Some("未找到 ONNX Runtime 动态库 (onnxruntime.dll)".to_string());
            }
        }
        self.runtime.as_ref()
    }

    fn prefer_dml(cfg: &WorkerConfig) -> bool {
        !cfg.backend.eq_ignore_ascii_case("cpu")
    }

    fn ensure_vision(
        &mut self,
        cfg: &WorkerConfig,
        probe: &OnnxRuntimeProbe,
    ) -> Option<(&OrtSessionHandle, &VisionPreprocessSpec)> {
        if !self.vision_init_attempted {
            self.vision_init_attempted = true;
            let model_path = cfg.models_dir.join(&cfg.tier).join("vision.onnx");
            if model_path.is_file() {
                let prefer_dml = Self::prefer_dml(cfg);
                if self.ensure_runtime(probe).is_some() {
                    let rt = self.runtime.as_ref().unwrap();
                    match rt.create_session(&model_path, prefer_dml) {
                        Ok(sess) => self.vision_session = Some(sess),
                        Err(e) => {
                            eprintln!("[miaopic-ai-worker] 加载 vision.onnx 失败: {e}");
                            self.vision_init_error = Some(e);
                        }
                    }
                } else {
                    self.vision_init_error = self.runtime_init_error.clone();
                }
            }
        }
        self.vision_session.as_ref().map(|s| (s, &self.preprocess))
    }

    fn ensure_text(
        &mut self,
        cfg: &WorkerConfig,
        probe: &OnnxRuntimeProbe,
    ) -> Option<(&OrtSessionHandle, &LocalTokenizer)> {
        if !self.text_init_attempted {
            self.text_init_attempted = true;
            let tier_dir = cfg.models_dir.join(&cfg.tier);
            let model_path = tier_dir.join("text.onnx");
            if model_path.is_file() {
                match LocalTokenizer::load_from_dir(&tier_dir) {
                    Ok(tok) => {
                        self.tokenizer = Some(tok);
                        let prefer_dml = Self::prefer_dml(cfg);
                        if self.ensure_runtime(probe).is_some() {
                            let rt = self.runtime.as_ref().unwrap();
                            match rt.create_session(&model_path, prefer_dml) {
                                Ok(sess) => self.text_session = Some(sess),
                                Err(e) => {
                                    eprintln!("[miaopic-ai-worker] 加载 text.onnx 失败: {e}");
                                    self.text_init_error = Some(e);
                                }
                            }
                        } else {
                            self.text_init_error = self.runtime_init_error.clone();
                        }
                    }
                    Err(e) => {
                        eprintln!("[miaopic-ai-worker] 加载分词器失败: {e}");
                        self.text_init_error = Some(format!("加载分词器失败: {e}"));
                    }
                }
            }
        }
        match (self.text_session.as_ref(), self.tokenizer.as_ref()) {
            (Some(s), Some(t)) => Some((s, t)),
            _ => None,
        }
    }

    fn ensure_ocr(
        &mut self,
        cfg: &WorkerConfig,
        probe: &OnnxRuntimeProbe,
    ) -> Option<(&OrtSessionHandle, &OrtSessionHandle, &OcrDictionary)> {
        if !self.ocr_init_attempted {
            self.ocr_init_attempted = true;
            let tier_dir = cfg.models_dir.join(&cfg.tier);
            let det_path = tier_dir.join("ocr_det.onnx");
            let rec_path = tier_dir.join("ocr_rec.onnx");
            if det_path.is_file() && rec_path.is_file() {
                match OcrDictionary::load_from_dir(&tier_dir) {
                    Ok(dict) => {
                        self.ocr_dict = Some(dict);
                        let prefer_dml = Self::prefer_dml(cfg);
                        if self.ensure_runtime(probe).is_some() {
                            let rt = self.runtime.as_ref().unwrap();
                            match (
                                rt.create_session(&det_path, prefer_dml),
                                rt.create_session(&rec_path, prefer_dml),
                            ) {
                                (Ok(det), Ok(rec)) => {
                                    self.ocr_det_session = Some(det);
                                    self.ocr_rec_session = Some(rec);
                                }
                                (Err(e), _) | (_, Err(e)) => {
                                    eprintln!("[miaopic-ai-worker] 加载 OCR 模型失败: {e}");
                                }
                            }
                        }
                    }
                    Err(e) => eprintln!("[miaopic-ai-worker] 加载 OCR 字典失败: {e}"),
                }
            }
        }
        match (
            self.ocr_det_session.as_ref(),
            self.ocr_rec_session.as_ref(),
            self.ocr_dict.as_ref(),
        ) {
            (Some(d), Some(r), Some(dict)) => Some((d, r, dict)),
            _ => None,
        }
    }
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

pub fn run_from_env() -> i32 {
    let cfg = parse_args();
    let started_at = Instant::now();
    let probe = OnnxRuntimeProbe::probe(&cfg.models_dir, &cfg.tier, &cfg.backend);
    let tier_dir = cfg.models_dir.join(&cfg.tier);
    let mut cache = InferenceCache::new(&tier_dir, &cfg.tier);
    let last_active = Arc::new(AtomicU64::new(now_epoch_secs()));
    let in_flight = Arc::new(AtomicUsize::new(0));

    // 空闲看门狗线程：连续无请求且无在途推理超过 idle_secs 自动退出，OS 100% 回收显存与内存
    let idle_limit = cfg.idle_secs;
    let watchdog_active = Arc::clone(&last_active);
    let watchdog_inflight = Arc::clone(&in_flight);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(1));
        if watchdog_inflight.load(Ordering::Acquire) > 0 {
            continue;
        }
        let last = watchdog_active.load(Ordering::Acquire);
        let elapsed = now_epoch_secs().saturating_sub(last);
        if elapsed >= idle_limit && watchdog_inflight.load(Ordering::Acquire) == 0 {
            eprintln!("[miaopic-ai-worker] 空闲超过 {idle_limit}s，自动退出以 100% 释放显存");
            std::process::exit(0);
        }
    });

    struct InFlightGuard<'a> {
        counter: &'a AtomicUsize,
        last_active: &'a AtomicU64,
        track_activity: bool,
    }
    impl Drop for InFlightGuard<'_> {
        fn drop(&mut self) {
            if self.track_activity {
                self.last_active.store(now_epoch_secs(), Ordering::Release);
            }
            self.counter.fetch_sub(1, Ordering::Release);
        }
    }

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

        let is_health = req.method.eq_ignore_ascii_case("health");
        let should_exit = req.method.eq_ignore_ascii_case("shutdown");
        // health 轮询不刷新空闲计时器，避免 UI 状态刷新永久阻止显存释放；
        // 所有请求期间均抬高 in_flight，严禁看门狗在推理或首次模型加载中途强退
        if !is_health {
            last_active.store(now_epoch_secs(), Ordering::Release);
        }
        in_flight.fetch_add(1, Ordering::AcqRel);
        let _guard = InFlightGuard {
            counter: &in_flight,
            last_active: &last_active,
            track_activity: !is_health,
        };
        let resp = handle_request(&req, &cfg, &probe, &mut cache, started_at, &last_active);
        drop(_guard);
        let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap_or_default());
        let _ = out.flush();

        if should_exit {
            break;
        }
    }

    0
}

fn model_key_for_cfg(cfg: &WorkerConfig, used_onnx: bool) -> String {
    if used_onnx {
        match cfg.tier.as_str() {
            "pro" => "local:siglip2-pro".to_string(),
            "custom" => "local:custom".to_string(),
            _ => "local:siglip2-base-lite".to_string(),
        }
    } else {
        "local:builtin-visual-v1".to_string()
    }
}

fn handle_request(
    req: &RpcRequest,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
    cache: &mut InferenceCache,
    started_at: Instant,
    last_active: &AtomicU64,
) -> RpcResponse {
    match req.method.as_str() {
        "health" => {
            let idle_elapsed = now_epoch_secs().saturating_sub(last_active.load(Ordering::Acquire));
            let idle_remaining = cfg.idle_secs.saturating_sub(idle_elapsed);
            RpcResponse {
                id: req.id,
                ok: true,
                result: Some(json!({
                    "pid": std::process::id(),
                    "tier": cfg.tier,
                    "backend": cfg.backend,
                    "engine": probe.active_engine,
                    "modelKey": model_key_for_cfg(cfg, probe.active_engine.starts_with("onnx")),
                    "onnxRuntimeReady": probe.dll_path.is_some(),
                    "onnxRuntimeVersion": probe.ort_version,
                    "directmlAvailable": probe.directml_available,
                    "visionModelReady": probe.vision_model_ready,
                    "textModelReady": probe.text_model_ready && probe.tokenizer_ready,
                    "ocrModelReady": probe.ocr_model_ready,
                    "uptimeSecs": started_at.elapsed().as_secs(),
                    "idleSecs": idle_elapsed,
                    "idleRemainingSecs": idle_remaining,
                    "idleLimitSecs": cfg.idle_secs,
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
        "embed_image" => match handle_embed_image(&req.params, cfg, probe, cache) {
            Ok(v) => RpcResponse {
                id: req.id,
                ok: true,
                result: Some(v),
                error: None,
            },
            Err(e) => RpcResponse {
                id: req.id,
                ok: false,
                result: None,
                error: Some(e),
            },
        },
        "embed_text" => match handle_embed_text(&req.params, cfg, probe, cache) {
            Ok(v) => RpcResponse {
                id: req.id,
                ok: true,
                result: Some(v),
                error: None,
            },
            Err(e) => RpcResponse {
                id: req.id,
                ok: false,
                result: None,
                error: Some(e),
            },
        },
        "ocr_image" => match handle_ocr_image(&req.params, cfg, probe, cache) {
            Ok(v) => RpcResponse {
                id: req.id,
                ok: true,
                result: Some(v),
                error: None,
            },
            Err(e) => RpcResponse {
                id: req.id,
                ok: false,
                result: None,
                error: Some(e),
            },
        },
        other => RpcResponse {
            id: req.id,
            ok: false,
            result: None,
            error: Some(format!("未知本地推理方法: {other}")),
        },
    }
}

/// Worker 进程（4 GiB Job Object 沙箱）单张图像读取与 Base64 载荷安全上限，防止超大 PSD/PSB/TIFF 引发 OOM 强杀。
const MAX_WORKER_IMAGE_FILE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_WORKER_BASE64_BYTES: usize = 64 * 1024 * 1024;

fn load_decoded_image(params: &Value, default_max_edge: u32) -> Result<DecodedImage, String> {
    let has_crop = params.get("crop").is_some_and(Value::is_object);
    let target_edge = if has_crop { default_max_edge.max(2048) } else { default_max_edge };

    let mut decoded = if let Some(b64) = params.get("imageBase64").and_then(Value::as_str) {
        let trimmed = b64.trim();
        if trimmed.len() > MAX_WORKER_BASE64_BYTES {
            return Err(format!(
                "imageBase64 载荷超过 {}MB 安全上限",
                MAX_WORKER_BASE64_BYTES / (1024 * 1024)
            ));
        }
        let bytes = BASE64
            .decode(trimmed)
            .map_err(|e| format!("imageBase64 解码失败: {e}"))?;
        let hint = params
            .get("fileName")
            .and_then(Value::as_str)
            .unwrap_or("crop.png");
        let (_, img) = Router::decode_bytes_for_target(Path::new(hint), &bytes, target_edge)
            .map_err(|e| format!("图像解码失败: {e}"))?;
        img
    } else if let Some(path_str) = params.get("imagePath").and_then(Value::as_str) {
        let p = Path::new(path_str);
        let file = std::fs::File::open(p).map_err(|e| format!("读取图像文件失败: {e}"))?;
        let file_len = file
            .metadata()
            .map(|m| m.len())
            .map_err(|e| format!("读取图像文件元数据失败: {e}"))?;
        if file_len > MAX_WORKER_IMAGE_FILE_BYTES {
            return Err(format!(
                "图像文件体积 ({}MB) 超过本地推理 {}MB 安全上限，已跳过以防止 OOM",
                file_len / (1024 * 1024),
                MAX_WORKER_IMAGE_FILE_BYTES / (1024 * 1024)
            ));
        }
        let mut bytes = Vec::with_capacity(file_len as usize);
        file.take(MAX_WORKER_IMAGE_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("读取图像文件失败: {e}"))?;
        if (bytes.len() as u64) > MAX_WORKER_IMAGE_FILE_BYTES {
            return Err(format!(
                "图像文件超过本地推理 {}MB 安全上限",
                MAX_WORKER_IMAGE_FILE_BYTES / (1024 * 1024)
            ));
        }
        let (_, img) = Router::decode_bytes_for_target(p, &bytes, target_edge)
            .map_err(|e| format!("图像解码失败: {e}"))?;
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

fn prepare_vision_nchw(img: &DecodedImage, spec: &VisionPreprocessSpec) -> Vec<f32> {
    let plane = spec.width * spec.height;
    let exact_match = img.width as usize == spec.width
        && img.height as usize == spec.height
        && img.rgba.len() >= plane * 4;
    let owned_resized;
    let rgba: &[u8] = if exact_match {
        &img.rgba
    } else {
        owned_resized =
            resize_rgba_bilinear(img, 0, 0, img.width, img.height, spec.width, spec.height);
        &owned_resized
    };
    let mut tensor = vec![0.0f32; 3 * plane];
    for i in 0..plane {
        let r = rgba[i * 4] as f32 / 255.0;
        let g = rgba[i * 4 + 1] as f32 / 255.0;
        let b = rgba[i * 4 + 2] as f32 / 255.0;
        tensor[i] = (r - spec.mean[0]) / spec.std[0];
        tensor[plane + i] = (g - spec.mean[1]) / spec.std[1];
        tensor[2 * plane + i] = (b - spec.mean[2]) / spec.std[2];
    }
    tensor
}

fn extract_pooled_embedding(outputs: &[OrtOutputTensor], preferred_names: &[&str]) -> Option<Vec<f32>> {
    // 1. 优先按命名匹配（SigLIP2 / CLIP 常见输出名：image_embeds / text_embeds / pooler_output）
    for &pref in preferred_names {
        if let Some(t) = outputs.iter().find(|o| o.name.eq_ignore_ascii_case(pref)) {
            if let Some(v) = flatten_or_mean_pool(t) {
                return Some(v);
            }
        }
    }
    // 2. 退而寻找任意 2D `[1, D]` 张量
    if let Some(t) = outputs
        .iter()
        .find(|o| o.shape.len() == 2 && o.shape[0] == 1 && o.shape[1] >= 32)
    {
        if let Some(v) = flatten_or_mean_pool(t) {
            return Some(v);
        }
    }
    // 3. 最后对首个输出做均值池化
    outputs.first().and_then(flatten_or_mean_pool)
}

fn flatten_or_mean_pool(t: &OrtOutputTensor) -> Option<Vec<f32>> {
    let mut vec = match t.shape.as_slice() {
        [1, d] if *d > 0 => t.data[..(*d as usize).min(t.data.len())].to_vec(),
        [d] if *d > 0 => t.data[..(*d as usize).min(t.data.len())].to_vec(),
        [1, seq, d] if *seq > 0 && *d > 0 => {
            let s = *seq as usize;
            let dim = *d as usize;
            let mut acc = vec![0.0f32; dim];
            let mut used = 0usize;
            for step in 0..s {
                let off = step * dim;
                if off + dim > t.data.len() {
                    break;
                }
                for (acc_val, &val) in acc.iter_mut().zip(&t.data[off..off + dim]) {
                    *acc_val += val;
                }
                used += 1;
            }
            if used == 0 {
                return None;
            }
            let inv = 1.0 / (used as f32);
            for v in &mut acc {
                *v *= inv;
            }
            acc
        }
        _ => return None,
    };

    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for x in &mut vec {
            *x /= norm;
        }
    }
    Some(vec)
}

fn handle_embed_image(
    params: &Value,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
    cache: &mut InferenceCache,
) -> Result<Value, String> {
    let img = load_decoded_image(params, 512)?;
    let is_builtin_tier = cfg.tier.eq_ignore_ascii_case("builtin");
    let vision_path = cfg.models_dir.join(&cfg.tier).join("vision.onnx");

    if !is_builtin_tier && vision_path.is_file() {
        let Some((sess, spec)) = cache.ensure_vision(cfg, probe) else {
            let reason = cache
                .vision_init_error
                .as_deref()
                .unwrap_or("无法初始化 ONNX 视觉会话（请检查 onnxruntime.dll 与模型完整性）");
            return Err(format!("加载离线视觉模型 vision.onnx 失败: {reason}"));
        };
        let tensor = prepare_vision_nchw(&img, spec);
        let outputs = sess
            .run_f32(
                Some("pixel_values"),
                &tensor,
                &[1, 3, spec.height as i64, spec.width as i64],
            )
            .map_err(|e| format!("ONNX 视觉模型推理失败: {e}"))?;
        let vec = extract_pooled_embedding(
            &outputs,
            &["pooler_output", "image_embeds", "image_features", "embeddings"],
        )
        .ok_or_else(|| {
            "ONNX 视觉模型输出张量维度不支持（需为 [1, D]、[D] 或 [1, N, D] 特征向量）".to_string()
        })?;
        let dims = vec.len();
        let engine = if sess.used_directml {
            "onnx-directml"
        } else {
            "onnx-cpu"
        };
        return Ok(json!({
            "vector": vec,
            "dimensions": dims,
            "modelKey": model_key_for_cfg(cfg, true),
            "engine": engine,
        }));
    }

    let vec = encode_image_builtin(&img);
    let dims = vec.len();
    Ok(json!({
        "vector": vec,
        "dimensions": dims,
        "modelKey": model_key_for_cfg(cfg, false),
        "engine": "builtin-visual-fallback",
    }))
}

fn handle_embed_text(
    params: &Value,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
    cache: &mut InferenceCache,
) -> Result<Value, String> {
    let text = params
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "文本查询不能为空".to_string())?;

    let is_builtin_tier = cfg.tier.eq_ignore_ascii_case("builtin");
    let tier_dir = cfg.models_dir.join(&cfg.tier);
    let text_path = tier_dir.join("text.onnx");
    let vision_path = tier_dir.join("vision.onnx");

    if !is_builtin_tier && text_path.is_file() {
        let Some((sess, tok)) = cache.ensure_text(cfg, probe) else {
            let reason = cache
                .text_init_error
                .as_deref()
                .unwrap_or("无法初始化 ONNX 文本会话或分词器");
            return Err(format!("加载离线文本编码模型 text.onnx 失败: {reason}"));
        };
        let ids = tok.encode_fixed(text);
        let len = ids.len() as i64;
        let outputs = sess
            .run_i64(Some("input_ids"), &ids, &[1, len])
            .map_err(|e| format!("ONNX 文本模型推理失败: {e}"))?;
        let vec = extract_pooled_embedding(
            &outputs,
            &["pooler_output", "text_embeds", "text_features", "embeddings"],
        )
        .ok_or_else(|| {
            "ONNX 文本模型输出张量维度不支持（需为 [1, D]、[D] 或 [1, N, D] 特征向量）".to_string()
        })?;
        let dims = vec.len();
        let engine = if sess.used_directml {
            "onnx-directml"
        } else {
            "onnx-cpu"
        };
        return Ok(json!({
            "vector": vec,
            "dimensions": dims,
            "modelKey": model_key_for_cfg(cfg, true),
            "engine": engine,
        }));
    }

    if !is_builtin_tier && vision_path.is_file() {
        if cfg.tier.eq_ignore_ascii_case("custom") {
            return Err(
                "当前自定义视觉模型未配置文本塔 text.onnx，暂不支持文本跨模态搜图（可使用以图搜图）"
                    .to_string(),
            );
        }
        return Err(format!(
            "当前 {} 离线模型包缺少文本编码模型 text.onnx，请在 AI 设置中重新下载完整模型包",
            cfg.tier
        ));
    }

    let vec = encode_text_builtin(text);
    let dims = vec.len();
    Ok(json!({
        "vector": vec,
        "dimensions": dims,
        "modelKey": model_key_for_cfg(cfg, false),
        "engine": "builtin-visual-fallback",
    }))
}

fn handle_ocr_image(
    params: &Value,
    cfg: &WorkerConfig,
    probe: &OnnxRuntimeProbe,
    cache: &mut InferenceCache,
) -> Result<Value, String> {
    let img = load_decoded_image(params, 1920)?;
    if let Some((det_sess, rec_sess, dict)) = cache.ensure_ocr(cfg, probe) {
        let (text, blocks) = run_ppocr_v5(&img, det_sess, rec_sess, dict)?;
        let engine = if det_sess.used_directml || rec_sess.used_directml {
            "onnx-directml"
        } else {
            "onnx-cpu"
        };
        return Ok(json!({
            "text": text,
            "blocks": blocks,
            "engine": engine,
            "ocrModelReady": true,
            "width": img.width,
            "height": img.height,
        }));
    }

    Ok(json!({
        "text": "",
        "blocks": [],
        "engine": probe.active_engine,
        "ocrModelReady": false,
        "width": img.width,
        "height": img.height,
        "notice": "尚未下载离线识字模型，请在「偏好设置 → AI 设置」中点击下载离线模型"
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_vision_onnx_and_missing_custom_text_onnx_return_explicit_errors() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("miaopic_worker_cli_ut_{nonce}"));
        let custom_dir = root.join("custom");
        std::fs::create_dir_all(&custom_dir).unwrap();
        // 放置损坏的 vision.onnx 且不提供 text.onnx
        std::fs::write(custom_dir.join("vision.onnx"), b"corrupt_onnx_bytes").unwrap();

        let cfg = WorkerConfig {
            models_dir: root.clone(),
            tier: "custom".into(),
            backend: "cpu".into(),
            idle_secs: 30,
        };
        let probe = OnnxRuntimeProbe::probe(&cfg.models_dir, &cfg.tier, &cfg.backend);
        let mut cache = InferenceCache::new(&custom_dir, &cfg.tier);

        // 1) custom 存在 vision.onnx 但缺少 text.onnx：必须明确报错而非静默回退 256 维内置特征
        let txt_err = handle_embed_text(&json!({ "text": "蓝色海滩" }), &cfg, &probe, &mut cache)
            .expect_err("custom vision-only model without text.onnx must return clear error");
        assert!(txt_err.contains("text.onnx"));

        // 2) 磁盘存在 vision.onnx 但加载失败：必须明确报错，严禁混写 local:builtin-visual-v1
        // 构造最小 1x1 BMP 字节流用于触发图像解码后进入 ONNX 会话检查
        let bmp_1x1: [u8; 58] = [
            b'B', b'M', 58, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0,
            1, 0, 24, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            255, 0, 0, 0,
        ];
        let img_err = handle_embed_image(
            &json!({ "imageBase64": BASE64.encode(bmp_1x1), "fileName": "t.bmp" }),
            &cfg,
            &probe,
            &mut cache,
        )
        .expect_err("corrupt or unrunnable vision.onnx on disk must fail explicitly");
        assert!(img_err.contains("vision.onnx"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
