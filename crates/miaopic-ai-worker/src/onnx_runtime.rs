//! ONNX Runtime 动态加载探测与 C API 桥接层（零静态重型依赖，按需加载 `%LOCALAPPDATA%/MiaoPic/models/runtime/onnxruntime.dll`）。
//!
//! 当用户按需下载了 Lite / Pro ONNX 模型包与 `onnxruntime.dll`（含 DirectML 支持）后，
//! 自动切换至 ONNX Runtime 推理；未安装权重包时优雅回退至内建纯 Rust 视觉编码器，
//! 并在 `health` / 推理结果中如实上报 `engine` 标识。

use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::{Path, PathBuf};

use libloading::{Library, Symbol};

#[derive(Debug, Clone)]
pub struct OnnxRuntimeProbe {
    pub dll_path: Option<PathBuf>,
    pub ort_version: Option<String>,
    pub directml_available: bool,
    pub vision_model_ready: bool,
    pub text_model_ready: bool,
    pub ocr_model_ready: bool,
    pub active_engine: String,
}

impl OnnxRuntimeProbe {
    pub fn probe(models_dir: &Path, tier: &str, requested_backend: &str) -> Self {
        let tier_dir = models_dir.join(tier);
        let vision_model_ready = tier_dir.join("vision.onnx").is_file();
        let text_model_ready = tier_dir.join("text.onnx").is_file();
        let ocr_model_ready =
            tier_dir.join("ocr_det.onnx").is_file() && tier_dir.join("ocr_rec.onnx").is_file();

        let dll_candidates = [
            models_dir.join("runtime").join("onnxruntime.dll"),
            tier_dir.join("onnxruntime.dll"),
            PathBuf::from("onnxruntime.dll"),
        ];

        let mut dll_path = None;
        let mut ort_version = None;
        let mut directml_available = false;

        for cand in dll_candidates {
            if !cand.is_file() && cand != Path::new("onnxruntime.dll") {
                continue;
            }
            if let Ok(lib) = unsafe { Library::new(&cand) } {
                // 尝试读取 OrtGetApiBase()->GetVersionString() 验证合法 ORT 动态库
                let ver = probe_ort_version(&lib);
                // 检测 DirectML EP 符号是否存在
                let has_dml = unsafe {
                    lib.get::<*const std::ffi::c_void>(b"OrtSessionOptionsAppendExecutionProvider_DML\0")
                        .is_ok()
                };
                dll_path = Some(cand);
                ort_version = ver;
                directml_available = has_dml;
                break;
            }
        }

        let active_engine = if dll_path.is_some() && vision_model_ready {
            if requested_backend.eq_ignore_ascii_case("cpu") || !directml_available {
                "onnx-cpu".to_string()
            } else {
                "onnx-directml".to_string()
            }
        } else {
            "builtin-visual-fallback".to_string()
        };

        Self {
            dll_path,
            ort_version,
            directml_available,
            vision_model_ready,
            text_model_ready,
            ocr_model_ready,
            active_engine,
        }
    }
}

#[repr(C)]
struct OrtApiBase {
    get_api: extern "C" fn(version: u32) -> *const std::ffi::c_void,
    get_version_string: extern "C" fn() -> *const c_char,
}

fn probe_ort_version(lib: &Library) -> Option<String> {
    unsafe {
        let sym: Symbol<unsafe extern "C" fn() -> *const OrtApiBase> =
            lib.get(b"OrtGetApiBase\0").ok()?;
        let base = sym();
        if base.is_null() {
            return None;
        }
        let ver_ptr = ((*base).get_version_string)();
        if ver_ptr.is_null() {
            return None;
        }
        CStr::from_ptr(ver_ptr).to_str().ok().map(str::to_string)
    }
}
