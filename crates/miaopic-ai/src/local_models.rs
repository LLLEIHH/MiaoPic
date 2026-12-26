//! 本地离线视觉与识字模型包管理器（轻量版 Lite / 高精度版 Pro / 用户自定义 Custom）。
//!
//! 职责：
//! - 维护 `%LOCALAPPDATA%/MiaoPic/models/` 目录下的 `lite/`、`pro/`、`custom/` 与 `runtime/`；
//! - 轻量版采用 `SigLIP2-Base-Patch16-224` (INT8) + `PP-OCRv5 Mobile`（含字典），原生支持中文；
//! - 高精度版采用 `SigLIP2-SO400M-Patch14-384` (Q4F16/INT8) + `PP-OCRv5 Server`（含字典）；
//! - 自动按需下载并解压官方 `Microsoft.ML.OnnxRuntime.DirectML` 运行时（纯 Rust ZIP 解压，零外部工具依赖）；
//! - 支持自定义下载源（魔搭 ModelScope / HF 镜像 / Hugging Face 官方 / 自定义模板）与自定义模型（直链、仓库路径或本地文件）。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::read::DeflateDecoder;
use serde::{Deserialize, Serialize};

use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::{default_runtime_download_url, CustomLocalModelConfig, LocalAiConfig};
use crate::http::download_to_file;
use crate::vram_guard::{resolve_effective_tier, HardwareProfile};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFileSpec {
    pub file_name: String,
    /// Hugging Face / ModelScope 仓库 ID（如 `onnx-community/siglip2-base-patch16-224-ONNX`）
    #[serde(default)]
    pub repo_id: String,
    /// 仓库内相对路径（如 `onnx/vision_model_int8.onnx`）
    #[serde(default)]
    pub repo_path: String,
    /// 可选直链或本机路径（自定义模型使用，非空时优先于 `repo_id`/`repo_path`）
    #[serde(default)]
    pub direct_source: String,
    pub expected_bytes: u64,
    pub sha256: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPackStatus {
    pub tier: String,
    pub title: String,
    pub subtitle: String,
    pub model_key: String,
    pub vision_model_name: String,
    pub ocr_model_name: String,
    pub estimated_download_mb: u32,
    pub peak_vram_mb: u32,
    pub recommended: bool,
    pub active: bool,
    /// `"not_installed"` | `"partial"` | `"ready"`
    pub install_state: String,
    pub installed_bytes: u64,
    pub install_dir: String,
    pub onnx_runtime_ready: bool,
    pub files: Vec<ModelFileSpec>,
}

/// 解析模型根目录（支持用户在配置中自定义，默认 `%LOCALAPPDATA%/MiaoPic/models`）。
pub fn resolve_models_dir(cfg: &LocalAiConfig) -> PathBuf {
    if !cfg.models_dir.trim().is_empty() {
        return PathBuf::from(cfg.models_dir.trim());
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("MiaoPic").join("models");
        }
    }
    PathBuf::from("models")
}

/// 根据下载源地址 / 模板拼接最终文件下载 URL。
///
/// 支持三种形式：
/// 1. 自定义模板（包含 `{repo}` 和 `{path}` 占位符），如 `https://my.cdn/{repo}/raw/main/{path}`；
/// 2. 魔搭 ModelScope 源（`modelscope.cn`），自动使用 `/resolve/master/`；
/// 3. Hugging Face / `hf-mirror.com` / 其他 HF 兼容源，使用 `/resolve/main/`。
pub fn resolve_download_url(mirror_base: &str, repo_id: &str, repo_path: &str) -> String {
    let base = mirror_base.trim().trim_end_matches('/');
    let repo = repo_id.trim().trim_matches('/');
    let path = repo_path.trim().trim_start_matches('/');

    if base.contains("{repo}") || base.contains("{path}") {
        return base.replace("{repo}", repo).replace("{path}", path);
    }

    let eff_base = if base.is_empty() {
        "https://modelscope.cn/models"
    } else {
        base
    };

    if eff_base.to_ascii_lowercase().contains("modelscope.cn") {
        let root = if eff_base.to_ascii_lowercase().ends_with("/models") {
            eff_base.to_string()
        } else {
            format!("{eff_base}/models")
        };
        format!("{root}/{repo}/resolve/master/{path}")
    } else {
        format!("{eff_base}/{repo}/resolve/main/{path}")
    }
}

/// 标准化档位字符串。
pub fn normalize_tier(tier: &str) -> &'static str {
    if tier.eq_ignore_ascii_case("pro") {
        "pro"
    } else if tier.eq_ignore_ascii_case("custom") {
        "custom"
    } else {
        "lite"
    }
}

/// 计算当前生效档位与磁盘权重对应的真实视觉 `modelKey`（与 `miaopic-ai-worker` 严格一致）。
pub fn resolve_active_visual_model_key(cfg: &LocalAiConfig, hw: &HardwareProfile) -> String {
    let tier = resolve_effective_tier(cfg, hw);
    let root = resolve_models_dir(cfg);
    let tier_dir = root.join(&tier);
    let has_ort = root.join("runtime").join("onnxruntime.dll").is_file()
        || tier_dir.join("onnxruntime.dll").is_file();
    let has_vision = tier_dir.join("vision.onnx").is_file();
    if has_ort && has_vision {
        match tier.as_str() {
            "pro" => "local:siglip2-pro".to_string(),
            "custom" => "local:custom".to_string(),
            _ => "local:siglip2-base-lite".to_string(),
        }
    } else {
        "local:builtin-visual-v1".to_string()
    }
}

/// 返回内建两档模型包清单（SigLIP2 + PP-OCRv5，全部 Apache-2.0，均已验证真实文件与体积）。
pub fn catalog_file_specs(tier: &str) -> Vec<ModelFileSpec> {
    if tier.eq_ignore_ascii_case("pro") {
        vec![
            ModelFileSpec {
                file_name: "vision.onnx".into(),
                repo_id: "onnx-community/siglip2-so400m-patch14-384-ONNX".into(),
                repo_path: "onnx/vision_model_q4f16.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 235 * 1024 * 1024,
                sha256: String::new(),
                role: "vision".into(),
            },
            ModelFileSpec {
                file_name: "text.onnx".into(),
                repo_id: "onnx-community/siglip2-so400m-patch14-384-ONNX".into(),
                repo_path: "onnx/text_model_int8.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 678 * 1024 * 1024,
                sha256: String::new(),
                role: "text".into(),
            },
            ModelFileSpec {
                file_name: "tokenizer.model".into(),
                repo_id: "onnx-community/siglip2-so400m-patch14-384-ONNX".into(),
                repo_path: "tokenizer.model".into(),
                direct_source: String::new(),
                expected_bytes: 4 * 1024 * 1024,
                sha256: String::new(),
                role: "tokenizer".into(),
            },
            ModelFileSpec {
                file_name: "preprocessor_config.json".into(),
                repo_id: "onnx-community/siglip2-so400m-patch14-384-ONNX".into(),
                repo_path: "preprocessor_config.json".into(),
                direct_source: String::new(),
                expected_bytes: 512,
                sha256: String::new(),
                role: "config".into(),
            },
            ModelFileSpec {
                file_name: "ocr_det.onnx".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_server_det_onnx".into(),
                repo_path: "inference.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 84 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_det".into(),
            },
            ModelFileSpec {
                file_name: "ocr_rec.onnx".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_server_rec_onnx".into(),
                repo_path: "inference.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 81 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_rec".into(),
            },
            ModelFileSpec {
                file_name: "ocr_dict.yml".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_server_rec_onnx".into(),
                repo_path: "inference.yml".into(),
                direct_source: String::new(),
                expected_bytes: 150 * 1024,
                sha256: String::new(),
                role: "ocr_dict".into(),
            },
        ]
    } else {
        vec![
            ModelFileSpec {
                file_name: "vision.onnx".into(),
                repo_id: "onnx-community/siglip2-base-patch16-224-ONNX".into(),
                repo_path: "onnx/vision_model_int8.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 90 * 1024 * 1024,
                sha256: String::new(),
                role: "vision".into(),
            },
            ModelFileSpec {
                file_name: "text.onnx".into(),
                repo_id: "onnx-community/siglip2-base-patch16-224-ONNX".into(),
                repo_path: "onnx/text_model_int8.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 270 * 1024 * 1024,
                sha256: String::new(),
                role: "text".into(),
            },
            ModelFileSpec {
                file_name: "tokenizer.model".into(),
                repo_id: "onnx-community/siglip2-base-patch16-224-ONNX".into(),
                repo_path: "tokenizer.model".into(),
                direct_source: String::new(),
                expected_bytes: 4 * 1024 * 1024,
                sha256: String::new(),
                role: "tokenizer".into(),
            },
            ModelFileSpec {
                file_name: "preprocessor_config.json".into(),
                repo_id: "onnx-community/siglip2-base-patch16-224-ONNX".into(),
                repo_path: "preprocessor_config.json".into(),
                direct_source: String::new(),
                expected_bytes: 512,
                sha256: String::new(),
                role: "config".into(),
            },
            ModelFileSpec {
                file_name: "ocr_det.onnx".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_mobile_det_onnx".into(),
                repo_path: "inference.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 5 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_det".into(),
            },
            ModelFileSpec {
                file_name: "ocr_rec.onnx".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_mobile_rec_onnx".into(),
                repo_path: "inference.onnx".into(),
                direct_source: String::new(),
                expected_bytes: 16 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_rec".into(),
            },
            ModelFileSpec {
                file_name: "ocr_dict.yml".into(),
                repo_id: "PaddlePaddle/PP-OCRv5_mobile_rec_onnx".into(),
                repo_path: "inference.yml".into(),
                direct_source: String::new(),
                expected_bytes: 150 * 1024,
                sha256: String::new(),
                role: "ocr_dict".into(),
            },
        ]
    }
}

/// 根据用户自定义模型配置生成文件清单。
pub fn custom_file_specs(custom: &CustomLocalModelConfig) -> Vec<ModelFileSpec> {
    let mut specs = Vec::new();
    let mut push_opt = |file_name: &str, src: &str, role: &str| {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return;
        }
        // 支持 `owner/repo:path/to/file` 语法，自动走当前下载源
        if !trimmed.starts_with("http://")
            && !trimmed.starts_with("https://")
            && !Path::new(trimmed).exists()
        {
            if let Some((repo, path)) = trimmed.split_once(':') {
                if repo.contains('/') && !repo.contains('\\') && repo.len() > 2 && !path.is_empty() {
                    specs.push(ModelFileSpec {
                        file_name: file_name.into(),
                        repo_id: repo.trim().into(),
                        repo_path: path.trim().into(),
                        direct_source: String::new(),
                        expected_bytes: 0,
                        sha256: String::new(),
                        role: role.into(),
                    });
                    return;
                }
            }
        }
        specs.push(ModelFileSpec {
            file_name: file_name.into(),
            repo_id: String::new(),
            repo_path: String::new(),
            direct_source: trimmed.into(),
            expected_bytes: 0,
            sha256: String::new(),
            role: role.into(),
        });
    };

    push_opt("vision.onnx", &custom.vision_source, "vision");
    push_opt("text.onnx", &custom.text_source, "text");

    let tok_src = custom.tokenizer_source.trim();
    if !tok_src.is_empty() {
        let tok_name = if tok_src.to_ascii_lowercase().ends_with(".json") {
            "tokenizer.json"
        } else {
            "tokenizer.model"
        };
        push_opt(tok_name, tok_src, "tokenizer");
    }

    push_opt("ocr_det.onnx", &custom.ocr_det_source, "ocr_det");
    push_opt("ocr_rec.onnx", &custom.ocr_rec_source, "ocr_rec");

    let dict_src = custom.ocr_dict_source.trim();
    if !dict_src.is_empty() {
        let dict_name = if dict_src.to_ascii_lowercase().ends_with(".txt") {
            "dict.txt"
        } else {
            "ocr_dict.yml"
        };
        push_opt(dict_name, dict_src, "ocr_dict");
    }

    specs
}

/// 扫描并汇报模型包（Lite / Pro / Custom）的当前安装状态与推荐状态。
pub fn list_model_packs(cfg: &LocalAiConfig, hw: &HardwareProfile) -> Vec<ModelPackStatus> {
    let root = resolve_models_dir(cfg);
    let effective_tier = resolve_effective_tier(cfg, hw);
    let ort_ready = root.join("runtime").join("onnxruntime.dll").is_file();

    ["lite", "pro", "custom"]
        .into_iter()
        .map(|tier| {
            let tier_dir = root.join(tier);
            let files = if tier == "custom" {
                custom_file_specs(&cfg.custom_model)
            } else {
                catalog_file_specs(tier)
            };

            let mut installed_count = 0usize;
            let mut installed_bytes = 0u64;
            if tier == "custom" && files.is_empty() {
                // 若用户是通过本地目录导入到 custom/，扫描已有模型文件
                for name in [
                    "vision.onnx",
                    "text.onnx",
                    "tokenizer.model",
                    "tokenizer.json",
                    "ocr_det.onnx",
                    "ocr_rec.onnx",
                    "ocr_dict.yml",
                    "dict.txt",
                ] {
                    if let Ok(meta) = fs::metadata(tier_dir.join(name)) {
                        if meta.is_file() && meta.len() > 0 {
                            installed_count += 1;
                            installed_bytes += meta.len();
                        }
                    }
                }
            } else {
                for f in &files {
                    let p = tier_dir.join(&f.file_name);
                    if let Ok(meta) = fs::metadata(&p) {
                        if meta.is_file() && meta.len() > 0 {
                            installed_count += 1;
                            installed_bytes += meta.len();
                        }
                    }
                }
            }

            let has_vision = tier_dir.join("vision.onnx").is_file();
            let has_ocr =
                tier_dir.join("ocr_det.onnx").is_file() && tier_dir.join("ocr_rec.onnx").is_file();
            let install_state = if tier == "custom" {
                if has_vision || has_ocr {
                    "ready"
                } else if installed_count > 0 {
                    "partial"
                } else {
                    "not_installed"
                }
            } else if installed_count == files.len() && has_vision {
                "ready"
            } else if installed_count > 0 {
                "partial"
            } else {
                "not_installed"
            };

            let (title, subtitle, model_key, vision_name, ocr_name, dl_mb, vram_mb) =
                if tier == "pro" {
                    (
                        "高精度版".to_string(),
                        "画风、材质、中文搜图和复杂识字更准，建议 8GB 及以上独显".to_string(),
                        "local:siglip2-pro".to_string(),
                        "SigLIP2-SO400M (Q4F16/INT8)".to_string(),
                        "PP-OCRv5 Server".to_string(),
                        1085u32,
                        2400u32,
                    )
                } else if tier == "custom" {
                    let cname = if cfg.custom_model.name.trim().is_empty() {
                        "自定义模型".to_string()
                    } else {
                        cfg.custom_model.name.trim().to_string()
                    };
                    (
                        cname,
                        "支持填写任意 ONNX 模型链接、仓库路径或导入本机模型文件".to_string(),
                        "local:custom".to_string(),
                        "自定义视觉模型".to_string(),
                        "自定义识字模型".to_string(),
                        0u32,
                        1500u32,
                    )
                } else {
                    (
                        "轻量版".to_string(),
                        "省显存、速度快，原生支持中文搜图与识字，核显和普通电脑都能流畅用"
                            .to_string(),
                        "local:siglip2-base-lite".to_string(),
                        "SigLIP2-Base-224 (INT8)".to_string(),
                        "PP-OCRv5 Mobile".to_string(),
                        385u32,
                        1000u32,
                    )
                };

            ModelPackStatus {
                tier: tier.into(),
                title,
                subtitle,
                model_key,
                vision_model_name: vision_name,
                ocr_model_name: ocr_name,
                estimated_download_mb: dl_mb,
                peak_vram_mb: vram_mb,
                recommended: hw.recommended_tier == tier,
                active: effective_tier == tier,
                install_state: install_state.into(),
                installed_bytes,
                install_dir: tier_dir.to_string_lossy().into_owned(),
                onnx_runtime_ready: ort_ready || tier_dir.join("onnxruntime.dll").is_file(),
                files,
            }
        })
        .collect()
}

/// 确保 ONNX Runtime（DirectML）动态库已就绪（自动从官方 NuGet 或用户自定义地址流式下载并解压）。
pub fn ensure_onnx_runtime<F>(
    cfg: &LocalAiConfig,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> MiaoResult<PathBuf>
where
    F: FnMut(&str),
{
    let root = resolve_models_dir(cfg);
    let runtime_dir = root.join("runtime");
    let dll_path = runtime_dir.join("onnxruntime.dll");
    if dll_path.is_file() && fs::metadata(&dll_path).map(|m| m.len() > 100_000).unwrap_or(false) {
        return Ok(dll_path);
    }

    fs::create_dir_all(&runtime_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建运行时目录失败: {e}")))?;

    let raw_url = cfg.runtime_download_url.trim();
    let url = if raw_url.is_empty() {
        default_runtime_download_url()
    } else {
        raw_url.to_string()
    };

    if url.to_ascii_lowercase().starts_with("http://") {
        return Err(MiaoError::InvalidArgs(
            "安全策略拒绝通过明文 HTTP 下载 ONNX Runtime 动态库，请使用 https:// 地址".into(),
        ));
    }

    // 支持用户填本机 `.dll` 或 `.nupkg`/`.zip` 路径
    let local_src = Path::new(&url);
    if !url.to_ascii_lowercase().starts_with("https://") {
        if local_src.is_file() {
            if url.to_ascii_lowercase().ends_with(".dll") {
                validate_pe_dll_file(local_src)?;
                verify_authenticode_signature(local_src)?;
                fs::copy(local_src, &dll_path).map_err(|e| {
                    MiaoError::IoPermission(format!("复制 onnxruntime.dll 失败: {e}"))
                })?;
                return Ok(dll_path);
            }
            let extracted = extract_ort_dlls_from_zip(local_src, &runtime_dir)?;
            if extracted == 0 || !dll_path.is_file() {
                return Err(MiaoError::InvalidArgs(
                    "指定的压缩包中未找到 win-x64 onnxruntime.dll".into(),
                ));
            }
            if let Err(e) = verify_runtime_dir_signatures(&runtime_dir) {
                cleanup_runtime_dlls(&runtime_dir);
                return Err(e);
            }
            return Ok(dll_path);
        }
        return Err(MiaoError::InvalidArgs(
            "ONNX Runtime 下载地址仅允许 https:// 协议（或指向已存在的本机签名文件）".into(),
        ));
    }

    if url.to_ascii_lowercase().ends_with(".dll") {
        on_progress("正在下载推理引擎 (onnxruntime.dll)");
        download_to_file(&url, &dll_path, 180_000, cancel, |_, _| {})?;
        if let Err(e) = validate_pe_dll_file(&dll_path)
            .and_then(|()| verify_authenticode_signature(&dll_path))
        {
            let _ = fs::remove_file(&dll_path);
            return Err(e);
        }
        return Ok(dll_path);
    }

    let pkg_path = runtime_dir.join("onnxruntime_directml.nupkg");
    on_progress("正在下载推理引擎 (ONNX Runtime DirectML ~12 MB)");
    download_to_file(&url, &pkg_path, 180_000, cancel, |_, _| {})?;
    let extracted = extract_ort_dlls_from_zip(&pkg_path, &runtime_dir)?;
    let _ = fs::remove_file(&pkg_path);
    if extracted == 0 || !dll_path.is_file() {
        return Err(MiaoError::IoPermission(
            "解压 ONNX Runtime 失败：未找到 win-x64 onnxruntime.dll".into(),
        ));
    }
    if let Err(e) = verify_runtime_dir_signatures(&runtime_dir) {
        cleanup_runtime_dlls(&runtime_dir);
        return Err(e);
    }
    Ok(dll_path)
}

/// 按需下载指定档位模型包（自动先确保 ONNX Runtime 就绪；支持自定义下载源、自定义模型直链/本地复制、流式落盘与中途取消）。
pub fn download_model_pack<F>(
    cfg: &LocalAiConfig,
    tier: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> MiaoResult<PathBuf>
where
    F: FnMut(usize, usize, &str),
{
    let tier_norm = normalize_tier(tier);
    let root = resolve_models_dir(cfg);
    let tier_dir = root.join(tier_norm);
    fs::create_dir_all(&tier_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建模型目录失败: {e}")))?;

    let specs = if tier_norm == "custom" {
        let s = custom_file_specs(&cfg.custom_model);
        if s.is_empty() {
            return Err(MiaoError::InvalidArgs(
                "请先填写至少一个自定义模型地址或本机路径（如搜图模型或识字模型）".into(),
            ));
        }
        s
    } else {
        catalog_file_specs(tier_norm)
    };

    let total = specs.len() + 1; // +1 for ONNX Runtime step
    on_progress(0, total, "检查离线推理引擎 (ONNX Runtime)");
    ensure_onnx_runtime(cfg, cancel, |msg| {
        on_progress(0, total, msg);
    })?;
    on_progress(1, total, "推理引擎已就绪");

    for (idx, spec) in specs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("已取消模型下载".into()));
        }
        let step_base = idx + 1;
        on_progress(step_base, total, &spec.file_name);
        let target_path = tier_dir.join(&spec.file_name);

        // 自定义模型直链或本地文件时，每次显式点击允许覆盖；内建档位仅当已存在文件通过非截断体积与合法头部校验时才跳过
        if tier_norm != "custom" && is_cached_spec_file_valid(&target_path, spec) {
            on_progress(step_base + 1, total, &spec.file_name);
            continue;
        }
        if target_path.exists() && tier_norm != "custom" {
            let _ = fs::remove_file(&target_path);
        }

        if !spec.direct_source.is_empty() {
            let src = spec.direct_source.trim();
            if src.starts_with("http://") || src.starts_with("https://") {
                download_with_progress(src, &target_path, &spec.file_name, step_base, total, cancel, &mut on_progress)?;
            } else {
                let local_p = Path::new(src);
                if !local_p.is_file() {
                    return Err(MiaoError::InvalidArgs(format!(
                        "找不到本机模型文件：{src}"
                    )));
                }
                fs::copy(local_p, &target_path).map_err(|e| {
                    MiaoError::IoPermission(format!("复制本机模型 {} 失败: {e}", spec.file_name))
                })?;
            }
        } else {
            let url = resolve_download_url(&cfg.mirror_base_url, &spec.repo_id, &spec.repo_path);
            download_with_progress(&url, &target_path, &spec.file_name, step_base, total, cancel, &mut on_progress)?;
        }

        if let Err(e) = validate_downloaded_model_file(&target_path, &spec.file_name) {
            let _ = fs::remove_file(&target_path);
            return Err(e);
        }
        if tier_norm != "custom" && spec.expected_bytes >= 1024 * 1024 {
            let actual_len = fs::metadata(&target_path).map(|m| m.len()).unwrap_or(0);
            if actual_len < spec.expected_bytes / 4 {
                let _ = fs::remove_file(&target_path);
                return Err(MiaoError::IoPermission(format!(
                    "模型文件 {} 下载体积异常偏小（实际 {} KB，疑似截断残片或 LFS 指针），已自动清理",
                    spec.file_name,
                    actual_len / 1024
                )));
            }
        }

        if !spec.sha256.is_empty() {
            let actual = sha256_file_hex(&target_path)?;
            if !actual.eq_ignore_ascii_case(&spec.sha256) {
                let _ = fs::remove_file(&target_path);
                return Err(MiaoError::InvalidArgs(format!(
                    "模型文件 {} 校验不匹配，已清理损坏文件",
                    spec.file_name
                )));
            }
        }
        on_progress(step_base + 1, total, &spec.file_name);
    }

    if tier_norm == "custom" {
        write_custom_model_meta(&tier_dir, &cfg.custom_model)?;
    }
    write_manifest(&root, tier_norm)?;
    Ok(tier_dir)
}

fn download_with_progress<F>(
    url: &str,
    target_path: &Path,
    file_name: &str,
    step_base: usize,
    total: usize,
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> MiaoResult<()>
where
    F: FnMut(usize, usize, &str),
{
    let mut last_report_mb: u64 = 0;
    download_to_file(url, target_path, 300_000, cancel, |done, total_b| {
        let cur_mb = done / (1024 * 1024);
        if cur_mb >= last_report_mb + 2 || (total_b > 0 && done >= total_b) {
            last_report_mb = cur_mb;
            let label = if total_b > 0 {
                let tot_mb = (total_b as f64) / (1024.0 * 1024.0);
                let cur_f = (done as f64) / (1024.0 * 1024.0);
                format!("{file_name} ({cur_f:.1} / {tot_mb:.1} MB)")
            } else {
                format!("{file_name} ({cur_mb} MB)")
            };
            on_progress(step_base, total, &label);
        }
    })
    .map_err(|e| {
        MiaoError::IoPermission(format!(
            "下载 {file_name} 失败（{e}），可在设置中切换下载源或导入本地模型目录"
        ))
    })?;
    Ok(())
}

/// 写入自定义模型的预处理元信息，供 `miaopic-ai-worker` 读取尺寸与归一化方式。
pub fn write_custom_model_meta(tier_dir: &Path, custom: &CustomLocalModelConfig) -> MiaoResult<()> {
    let size = custom.image_size.clamp(64, 1024);
    let norm = if custom.normalize_mode.eq_ignore_ascii_case("clip") {
        "clip"
    } else {
        "siglip"
    };
    let (mean, std) = if norm == "clip" {
        ([0.48145466f32, 0.4578275, 0.40821073], [0.26862954f32, 0.2613026, 0.2757771])
    } else {
        ([0.5f32, 0.5, 0.5], [0.5f32, 0.5, 0.5])
    };
    let payload = serde_json::json!({
        "name": custom.name,
        "normalize_mode": norm,
        "image_mean": mean,
        "image_std": std,
        "size": { "width": size, "height": size },
    });
    let bytes = serde_json::to_vec_pretty(&payload).unwrap_or_default();
    write_part_atomic(&tier_dir.join("preprocessor_config.json"), &bytes)
}

/// 从用户本机已有目录离线导入模型文件到指定档位目录（自动识别 `.onnx` / `tokenizer.*` / `dict.txt` / `.yml` / `onnxruntime.dll`）。
pub fn import_local_model_dir(
    cfg: &LocalAiConfig,
    tier: &str,
    src_dir: &Path,
) -> MiaoResult<usize> {
    if !src_dir.is_dir() {
        return Err(MiaoError::InvalidArgs("指定的模型目录不存在".into()));
    }
    let tier_norm = normalize_tier(tier);
    let root = resolve_models_dir(cfg);
    let tier_dir = root.join(tier_norm);
    let runtime_dir = root.join("runtime");
    fs::create_dir_all(&tier_dir)?;
    fs::create_dir_all(&runtime_dir)?;

    let mut copied = 0usize;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let dest = if lower == "onnxruntime.dll"
            || lower == "onnxruntime_providers_shared.dll"
            || lower == "directml.dll"
        {
            runtime_dir.join(name)
        } else if lower.ends_with(".onnx")
            || lower == "tokenizer.json"
            || lower == "tokenizer.model"
            || lower == "preprocessor_config.json"
            || lower.ends_with(".txt")
            || lower.ends_with(".yml")
            || lower.ends_with(".yaml")
        {
            // 智能归位常见文件名（OCR det/rec 必须先于泛化 text 匹配，避免 text_det.onnx/text_rec.onnx 误归入 text.onnx）
            let mapped = if lower.ends_with(".onnx") {
                if lower.contains("det") {
                    "ocr_det.onnx"
                } else if lower.contains("rec") {
                    "ocr_rec.onnx"
                } else if lower.contains("vision") || lower.contains("visual") {
                    "vision.onnx"
                } else if lower.contains("text") {
                    "text.onnx"
                } else {
                    name
                }
            } else if lower.ends_with(".txt") {
                if lower != "dict.txt"
                    && (matches!(lower.as_str(), "readme.txt" | "license.txt")
                        || src_dir.join("dict.txt").is_file())
                {
                    continue;
                }
                "dict.txt"
            } else if lower.ends_with(".yml") || lower.ends_with(".yaml") {
                if lower != "ocr_dict.yml" && src_dir.join("ocr_dict.yml").is_file() {
                    continue;
                }
                "ocr_dict.yml"
            } else {
                name
            };
            tier_dir.join(mapped)
        } else {
            continue;
        };
        fs::copy(&path, &dest)?;
        copied += 1;
    }

    if copied == 0 {
        return Err(MiaoError::InvalidArgs(
            "目录中未找到 .onnx / tokenizer / dict / onnxruntime.dll 文件".into(),
        ));
    }
    if tier_norm == "custom" {
        let _ = write_custom_model_meta(&tier_dir, &cfg.custom_model);
    }
    write_manifest(&root, tier_norm)?;
    Ok(copied)
}

/// 卸载指定档位模型包并释放磁盘空间。
pub fn uninstall_model_pack(cfg: &LocalAiConfig, tier: &str) -> MiaoResult<()> {
    let tier_norm = normalize_tier(tier);
    let tier_dir = resolve_models_dir(cfg).join(tier_norm);
    if tier_dir.exists() {
        fs::remove_dir_all(&tier_dir)
            .map_err(|e| MiaoError::IoPermission(format!("清理模型目录失败: {e}")))?;
    }
    Ok(())
}

/// 运行时压缩包与单个解压 DLL 的安全字节上限（防御 Zip Bomb OOM）。
const MAX_ORT_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ORT_DLL_EXTRACTED_BYTES: u64 = 128 * 1024 * 1024;

fn validate_pe_dll_bytes(fname: &str, bytes: &[u8]) -> MiaoResult<()> {
    if bytes.len() < 2 || &bytes[..2] != b"MZ" {
        return Err(MiaoError::InvalidArgs(format!(
            "运行时文件 {fname} 头部无效（非合法 PE/DLL），已拒绝写入"
        )));
    }
    Ok(())
}

fn validate_pe_dll_file(path: &Path) -> MiaoResult<()> {
    let mut f = File::open(path)
        .map_err(|e| MiaoError::IoPermission(format!("校验 DLL 头部失败: {e}")))?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic)
        .map_err(|_| MiaoError::InvalidArgs("下载的 onnxruntime.dll 内容为空或已截断".into()))?;
    validate_pe_dll_bytes("onnxruntime.dll", &magic)
}

fn cleanup_runtime_dlls(runtime_dir: &Path) {
    for name in [
        "onnxruntime.dll",
        "onnxruntime_providers_shared.dll",
        "DirectML.dll",
    ] {
        let _ = fs::remove_file(runtime_dir.join(name));
    }
}

fn verify_runtime_dir_signatures(runtime_dir: &Path) -> MiaoResult<()> {
    for name in [
        "onnxruntime.dll",
        "onnxruntime_providers_shared.dll",
        "DirectML.dll",
    ] {
        let p = runtime_dir.join(name);
        if p.is_file() {
            verify_authenticode_signature(&p)?;
        }
    }
    Ok(())
}

/// 调用 Windows 原生 `WinVerifyTrust` 核验下载动态库的 Authenticode 数字签名（离线缓存模式，避免 CRL 网络阻塞）。
#[cfg(windows)]
pub fn verify_authenticode_signature(path: &Path) -> MiaoResult<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *const Guid,
    }

    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *mut u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    #[link(name = "wintrust")]
    extern "system" {
        fn WinVerifyTrust(
            hwnd: isize,
            pg_action_id: *mut Guid,
            p_wvt_data: *mut WintrustData,
        ) -> i32;
    }

    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x0000_1000;
    const INVALID_HANDLE_HWND: isize = -1;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut action_guid = Guid {
        data1: 0x00AA_C56B,
        data2: 0xCD44,
        data3: 0x11D0,
        data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
    };

    let mut file_info = WintrustFileInfo {
        cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
        pcwsz_file_path: wide.as_ptr(),
        h_file: ptr::null_mut(),
        pg_known_subject: ptr::null(),
    };

    let mut trust_data = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: ptr::null_mut(),
        p_sip_client_data: ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut file_info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: ptr::null_mut(),
        pwsz_url_reference: ptr::null_mut(),
        dw_prov_flags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        dw_ui_context: 0,
        p_signature_settings: ptr::null_mut(),
    };

    let status = unsafe { WinVerifyTrust(INVALID_HANDLE_HWND, &mut action_guid, &mut trust_data) };
    trust_data.dw_state_action = WTD_STATEACTION_CLOSE;
    let _ = unsafe { WinVerifyTrust(INVALID_HANDLE_HWND, &mut action_guid, &mut trust_data) };

    if status != 0 {
        let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("dll");
        return Err(MiaoError::IoPermission(format!(
            "安全校验失败：动态库 {fname} 缺少有效的 Authenticode 数字签名或签名已被篡改 (0x{:08X})",
            status as u32
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn verify_authenticode_signature(_path: &Path) -> MiaoResult<()> {
    Ok(())
}

fn is_valid_onnx_protobuf_header(head: &[u8]) -> bool {
    if head.len() < 8 {
        return false;
    }
    let b0 = head[0];
    let wire_type = b0 & 0x07;
    let field_no = b0 >> 3;
    // ONNX ModelProto 顶层字段仅使用 varint(0) 与 length-delimited(2)，且字段号位于 1..=32
    if !matches!(wire_type, 0 | 2) || !(1..=32).contains(&field_no) {
        return false;
    }
    if b0 == 0x08 && (head[1] == 0 || head[1] > 64) {
        return false;
    }
    true
}

fn is_cached_spec_file_valid(path: &Path, spec: &ModelFileSpec) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    if spec.expected_bytes >= 1024 * 1024 && meta.len() < spec.expected_bytes / 4 {
        return false;
    }
    if spec.expected_bytes > 0 && meta.len() < (spec.expected_bytes / 4).max(16) {
        return false;
    }
    if validate_downloaded_model_file(path, &spec.file_name).is_err() {
        return false;
    }
    if !spec.sha256.is_empty() {
        let Ok(actual) = sha256_file_hex(path) else {
            return false;
        };
        if !actual.eq_ignore_ascii_case(&spec.sha256) {
            return false;
        }
    }
    true
}

/// 对刚落盘的模型权重/词表文件做轻量流式完整性预检（零全量读入，拦截空文件、HTML 错误页、LFS 指针与畸形 JSON/ONNX/DLL）。
fn validate_downloaded_model_file(path: &Path, file_name: &str) -> MiaoResult<()> {
    let meta = fs::metadata(path)
        .map_err(|e| MiaoError::IoPermission(format!("读取模型文件 {file_name} 元数据失败: {e}")))?;
    if meta.len() == 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "模型文件 {file_name} 为空（0 字节），已清理损坏文件"
        )));
    }
    let mut head = Vec::with_capacity(512);
    File::open(path)
        .and_then(|f| f.take(512).read_to_end(&mut head))
        .map_err(|e| MiaoError::IoPermission(format!("读取模型文件 {file_name} 头部失败: {e}")))?;

    let trimmed = head
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&head);
    let prefix_ascii = String::from_utf8_lossy(trimmed).trim_start().to_ascii_lowercase();
    if prefix_ascii.starts_with("<!doctype html")
        || prefix_ascii.starts_with("<html")
        || prefix_ascii.starts_with("<head")
    {
        return Err(MiaoError::InvalidArgs(format!(
            "模型文件 {file_name} 下载内容为 HTML 错误页而非有效模型，已清理损坏文件"
        )));
    }
    if prefix_ascii.starts_with("version https://git-lfs.github.com/spec/") {
        return Err(MiaoError::InvalidArgs(format!(
            "模型文件 {file_name} 下载内容为未展开的 Git LFS 指针文本，已清理损坏文件"
        )));
    }
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".dll") {
        validate_pe_dll_bytes(file_name, &head)?;
    } else if lower.ends_with(".onnx") {
        if prefix_ascii.starts_with('{')
            || prefix_ascii.starts_with('[')
            || !is_valid_onnx_protobuf_header(trimmed)
        {
            return Err(MiaoError::InvalidArgs(format!(
                "模型文件 {file_name} 头部不是合法的 ONNX Protobuf 结构，已清理损坏文件"
            )));
        }
    } else if lower.ends_with(".json")
        && !(prefix_ascii.starts_with('{') || prefix_ascii.starts_with('['))
    {
        return Err(MiaoError::InvalidArgs(format!(
            "模型配置文件 {file_name} 不是合法 JSON，已清理损坏文件"
        )));
    }
    Ok(())
}

/// 纯 Rust ZIP 解压器：从 NuGet `.nupkg` / `.zip` 中提取 `win-x64` 的 `onnxruntime*.dll`。
pub fn extract_ort_dlls_from_zip(zip_path: &Path, out_dir: &Path) -> MiaoResult<usize> {
    let file = File::open(zip_path)
        .map_err(|e| MiaoError::IoPermission(format!("读取运行时压缩包失败: {e}")))?;
    let meta_len = file
        .metadata()
        .map(|m| m.len())
        .map_err(|e| MiaoError::IoPermission(format!("读取压缩包元数据失败: {e}")))?;
    if meta_len > MAX_ORT_ARCHIVE_BYTES {
        return Err(MiaoError::InvalidArgs(format!(
            "ONNX Runtime 压缩包体积超过 {}MB 安全上限",
            MAX_ORT_ARCHIVE_BYTES / (1024 * 1024)
        )));
    }
    let mut data = Vec::with_capacity(meta_len as usize);
    file.take(MAX_ORT_ARCHIVE_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|e| MiaoError::IoPermission(format!("读取运行时压缩包失败: {e}")))?;
    if (data.len() as u64) > MAX_ORT_ARCHIVE_BYTES {
        return Err(MiaoError::InvalidArgs(format!(
            "ONNX Runtime 压缩包体积超过 {}MB 安全上限",
            MAX_ORT_ARCHIVE_BYTES / (1024 * 1024)
        )));
    }

    if data.len() < 22 {
        return Err(MiaoError::InvalidArgs("压缩包格式无效（长度不足）".into()));
    }

    // 逆向定位 End of Central Directory (0x06054b50)
    let search_start = data.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=data.len() - 22).rev() {
        if &data[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| MiaoError::InvalidArgs("无效的 ZIP/NuGet 归档（未找到目录尾）".into()))?;
    let total_entries = u16::from_le_bytes([data[eocd + 10], data[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        data[eocd + 16],
        data[eocd + 17],
        data[eocd + 18],
        data[eocd + 19],
    ]) as usize;

    fs::create_dir_all(out_dir)?;
    let mut cursor = cd_offset;
    let mut extracted = 0usize;

    for _ in 0..total_entries {
        if cursor + 46 > data.len() || &data[cursor..cursor + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([data[cursor + 10], data[cursor + 11]]);
        let comp_size = u32::from_le_bytes([
            data[cursor + 20],
            data[cursor + 21],
            data[cursor + 22],
            data[cursor + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([data[cursor + 28], data[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([data[cursor + 30], data[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([data[cursor + 32], data[cursor + 33]]) as usize;
        let local_hdr_off = u32::from_le_bytes([
            data[cursor + 42],
            data[cursor + 43],
            data[cursor + 44],
            data[cursor + 45],
        ]) as usize;

        if cursor + 46 + name_len > data.len() {
            break;
        }
        let entry_name = String::from_utf8_lossy(&data[cursor + 46..cursor + 46 + name_len])
            .replace('\\', "/");
        cursor += 46 + name_len + extra_len + comment_len;

        let lower = entry_name.to_ascii_lowercase();
        let target_file_name = if lower.ends_with("win-x64/native/onnxruntime.dll")
            || lower == "onnxruntime.dll"
        {
            Some("onnxruntime.dll")
        } else if lower.ends_with("win-x64/native/onnxruntime_providers_shared.dll")
            || lower == "onnxruntime_providers_shared.dll"
        {
            Some("onnxruntime_providers_shared.dll")
        } else if lower.ends_with("win-x64/native/directml.dll") || lower == "directml.dll" {
            Some("DirectML.dll")
        } else {
            None
        };

        let Some(fname) = target_file_name else {
            continue;
        };

        if local_hdr_off + 30 > data.len() || &data[local_hdr_off..local_hdr_off + 4] != b"PK\x03\x04"
        {
            continue;
        }
        let l_name_len =
            u16::from_le_bytes([data[local_hdr_off + 26], data[local_hdr_off + 27]]) as usize;
        let l_extra_len =
            u16::from_le_bytes([data[local_hdr_off + 28], data[local_hdr_off + 29]]) as usize;
        let data_start = local_hdr_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start.saturating_add(comp_size);
        if data_end > data.len() {
            continue;
        }
        let slice = &data[data_start..data_end];
        let payload = match method {
            0 => {
                if (slice.len() as u64) > MAX_ORT_DLL_EXTRACTED_BYTES {
                    return Err(MiaoError::InvalidArgs(format!(
                        "解压 {fname} 体积超过安全上限（疑似 Zip Bomb）"
                    )));
                }
                slice.to_vec()
            }
            8 => {
                let dec = DeflateDecoder::new(slice);
                let mut out = Vec::new();
                dec.take(MAX_ORT_DLL_EXTRACTED_BYTES + 1)
                    .read_to_end(&mut out)
                    .map_err(|e: io::Error| MiaoError::IoPermission(format!("解压 {fname} 失败: {e}")))?;
                if (out.len() as u64) > MAX_ORT_DLL_EXTRACTED_BYTES {
                    return Err(MiaoError::InvalidArgs(format!(
                        "解压 {fname} 体积超过安全上限（疑似 Zip Bomb）"
                    )));
                }
                out
            }
            _ => continue,
        };
        validate_pe_dll_bytes(fname, &payload)?;
        write_part_atomic(&out_dir.join(fname), &payload)?;
        extracted += 1;
    }

    Ok(extracted)
}

fn write_manifest(root: &Path, tier: &str) -> MiaoResult<()> {
    let manifest_path = root.join("manifest.json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let payload = serde_json::json!({
        "version": 2,
        "lastUpdatedTier": tier,
        "updatedAt": now,
    });
    let bytes = serde_json::to_vec_pretty(&payload).unwrap_or_default();
    write_part_atomic(&manifest_path, &bytes)
}

/// 纯 Rust 流式 FIPS 180-4 SHA-256 哈希器（仅占用固定 64 字节块缓冲，消除大权重校验 2× 内存峰值）。
struct Sha256Hasher {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256Hasher {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress_block(h: &mut [u32; 8], chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&k_val, &w_val) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(k_val).wrapping_add(w_val);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(input.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(input.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&input[..take]);
            self.buf_len += take;
            input = &input[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress_block(&mut self.h, &block);
                self.buf_len = 0;
            }
        }
        let mut chunks = input.chunks_exact(64);
        for chunk in &mut chunks {
            let block: &[u8; 64] = chunk.try_into().expect("chunk length is 64");
            Self::compress_block(&mut self.h, block);
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            Self::compress_block(&mut self.h, &block);
            self.buf.fill(0);
        } else {
            self.buf[self.buf_len..56].fill(0);
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.buf;
        Self::compress_block(&mut self.h, &final_block);

        let mut hex = String::with_capacity(64);
        for word in self.h {
            hex.push_str(&format!("{word:08x}"));
        }
        hex
    }
}

/// 纯 Rust 标准 FIPS 180-4 SHA-256（流式分块零拷贝，无 `data.to_vec()` 额外分配）。
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// 以 64 KiB 固定缓冲流式计算磁盘文件 SHA-256（校验 678 MB 大模型仅占 64 KiB RAM）。
pub fn sha256_file_hex(path: &Path) -> MiaoResult<String> {
    let mut f = File::open(path)
        .map_err(|e| MiaoError::IoPermission(format!("校验文件读取失败: {e}")))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| MiaoError::IoPermission(format!("校验文件读取失败: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let tmp = TempDir::new().unwrap();
        let big_file = tmp.path().join("stream_check.bin");
        let sample: Vec<u8> = (0..131_077u32).map(|i| (i % 251) as u8).collect();
        fs::write(&big_file, &sample).unwrap();
        assert_eq!(sha256_file_hex(&big_file).unwrap(), sha256_hex(&sample));
    }

    #[test]
    fn validate_downloaded_model_file_rejects_html_empty_and_corrupt_dll() {
        let tmp = TempDir::new().unwrap();
        let html_onnx = tmp.path().join("vision.onnx");
        fs::write(&html_onnx, b"<!DOCTYPE html><html>404 Not Found</html>").unwrap();
        assert!(validate_downloaded_model_file(&html_onnx, "vision.onnx").is_err());

        let bad_json = tmp.path().join("tokenizer.json");
        fs::write(&bad_json, b"not json at all").unwrap();
        assert!(validate_downloaded_model_file(&bad_json, "tokenizer.json").is_err());

        let bad_dll = tmp.path().join("onnxruntime.dll");
        fs::write(&bad_dll, b"NOT_A_PE_BINARY").unwrap();
        assert!(validate_downloaded_model_file(&bad_dll, "onnxruntime.dll").is_err());

        let ok_dll = tmp.path().join("good.dll");
        fs::write(&ok_dll, b"MZ\x90\x00dummy-pe").unwrap();
        assert!(validate_downloaded_model_file(&ok_dll, "onnxruntime.dll").is_ok());

        let ok_json = tmp.path().join("good.json");
        fs::write(&ok_json, b"{\"version\":\"1.0\"}").unwrap();
        assert!(validate_downloaded_model_file(&ok_json, "tokenizer.json").is_ok());
    }

    #[test]
    fn resolve_download_url_supports_modelscope_hf_and_custom_template() {
        assert_eq!(
            resolve_download_url(
                "https://modelscope.cn/models",
                "onnx-community/siglip2-base-patch16-224-ONNX",
                "onnx/vision_model_int8.onnx"
            ),
            "https://modelscope.cn/models/onnx-community/siglip2-base-patch16-224-ONNX/resolve/master/onnx/vision_model_int8.onnx"
        );
        assert_eq!(
            resolve_download_url(
                "https://hf-mirror.com",
                "PaddlePaddle/PP-OCRv5_mobile_det_onnx",
                "inference.onnx"
            ),
            "https://hf-mirror.com/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/main/inference.onnx"
        );
        assert_eq!(
            resolve_download_url(
                "https://cdn.example.com/ai/{repo}/files/{path}",
                "org/model",
                "vision.onnx"
            ),
            "https://cdn.example.com/ai/org/model/files/vision.onnx"
        );
    }

    #[test]
    fn import_and_uninstall_model_pack_updates_status() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let models = tmp.path().join("models");
        fs::create_dir_all(&src).unwrap();
        for f in catalog_file_specs("lite") {
            fs::write(src.join(&f.file_name), b"dummy-onnx-weights").unwrap();
        }
        fs::write(src.join("onnxruntime.dll"), b"dll").unwrap();

        let cfg = LocalAiConfig {
            models_dir: models.to_string_lossy().into_owned(),
            ..LocalAiConfig::default()
        };
        let hw = crate::vram_guard::probe_hardware(&cfg);

        let before = list_model_packs(&cfg, &hw);
        assert_eq!(before.len(), 3);
        assert_eq!(before[0].install_state, "not_installed");

        let copied = import_local_model_dir(&cfg, "lite", &src).unwrap();
        assert_eq!(copied, 8);

        let after = list_model_packs(&cfg, &hw);
        assert_eq!(after[0].install_state, "ready");
        assert!(after[0].onnx_runtime_ready);

        uninstall_model_pack(&cfg, "lite").unwrap();
        let cleaned = list_model_packs(&cfg, &hw);
        assert_eq!(cleaned[0].install_state, "not_installed");
    }

    #[test]
    fn custom_model_specs_parse_repo_url_and_local_path() {
        let custom = CustomLocalModelConfig {
            vision_source: "myorg/my-siglip:onnx/vision.onnx".into(),
            text_source: "https://example.com/text.onnx".into(),
            tokenizer_source: "https://example.com/tokenizer.json".into(),
            ..CustomLocalModelConfig::default()
        };
        let specs = custom_file_specs(&custom);
        assert_eq!(specs.len(), 3);
        assert_eq!(specs[0].repo_id, "myorg/my-siglip");
        assert_eq!(specs[0].repo_path, "onnx/vision.onnx");
        assert_eq!(specs[1].direct_source, "https://example.com/text.onnx");
        assert_eq!(specs[2].file_name, "tokenizer.json");
    }

    #[test]
    fn import_local_model_dir_maps_text_det_rec_and_ppocr_keys_correctly() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("ocr_src");
        let models = tmp.path().join("models");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("text_det.onnx"), b"\x08\x07\x12\x04onnx_det").unwrap();
        fs::write(src.join("text_rec.onnx"), b"\x08\x07\x12\x04onnx_rec").unwrap();
        fs::write(src.join("ppocr_keys_v1.txt"), "中\n文\nA\nB\n").unwrap();

        let cfg = LocalAiConfig {
            models_dir: models.to_string_lossy().into_owned(),
            ..LocalAiConfig::default()
        };
        let copied = import_local_model_dir(&cfg, "custom", &src).unwrap();
        assert_eq!(copied, 3);

        let custom_dir = models.join("custom");
        assert!(custom_dir.join("ocr_det.onnx").is_file());
        assert!(custom_dir.join("ocr_rec.onnx").is_file());
        assert!(custom_dir.join("dict.txt").is_file());
        assert!(
            !custom_dir.join("text.onnx").exists(),
            "text_det.onnx / text_rec.onnx must not be misclassified as text.onnx"
        );
    }

    #[test]
    fn cached_spec_validation_rejects_truncated_and_lfs_pointer_onnx() {
        let tmp = TempDir::new().unwrap();
        let spec = &catalog_file_specs("lite")[0]; // vision.onnx, expected_bytes = 90 MiB
        let p = tmp.path().join("vision.onnx");

        // 合法 ONNX 头但仅有几十字节（截断残片）必须判定为无效缓存以便重下覆盖
        fs::write(&p, b"\x08\x08\x12\x04test_truncated").unwrap();
        assert!(!is_cached_spec_file_valid(&p, spec));

        // Git LFS 指针文本与 JSON 错误响应必须被 validate_downloaded_model_file 拦截
        fs::write(
            &p,
            b"version https://git-lfs.github.com/spec/v1\noid sha256:1234\nsize 94371840\n",
        )
        .unwrap();
        assert!(validate_downloaded_model_file(&p, "vision.onnx").is_err());

        fs::write(&p, br#"{"error":"rate limit exceeded"}"#).unwrap();
        assert!(validate_downloaded_model_file(&p, "vision.onnx").is_err());

        // 合法 ONNX Protobuf 头部通过头部预检
        fs::write(&p, b"\x08\x09\x12\x0bdummy_proto").unwrap();
        assert!(validate_downloaded_model_file(&p, "vision.onnx").is_ok());
    }

    #[test]
    fn ensure_onnx_runtime_rejects_http_and_verifies_authenticode_on_windows() {
        let tmp = TempDir::new().unwrap();
        let cfg = LocalAiConfig {
            models_dir: tmp.path().join("models").to_string_lossy().into_owned(),
            runtime_download_url: "http://evil.example.com/onnxruntime.dll".into(),
            ..LocalAiConfig::default()
        };
        let res = ensure_onnx_runtime(&cfg, &AtomicBool::new(false), |_| {});
        assert!(res.is_err(), "plaintext http:// runtimeDownloadUrl must be rejected");

        #[cfg(windows)]
        {
            let fake_dll = tmp.path().join("unsigned.dll");
            fs::write(&fake_dll, b"MZ\x90\x00\x03\x00\x00\x00unsigned_payload").unwrap();
            assert!(
                verify_authenticode_signature(&fake_dll).is_err(),
                "unsigned PE DLL must fail WinVerifyTrust"
            );

            let sys_dll = Path::new(r"C:\Windows\System32\kernel32.dll");
            if sys_dll.is_file() {
                assert!(
                    verify_authenticode_signature(sys_dll).is_ok(),
                    "signed Windows system DLL should pass WinVerifyTrust"
                );
            }
        }
    }
}
