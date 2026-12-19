//! 两档本地视觉与 OCR 模型包管理器（Lite 轻量流畅档 / Pro 高精度多语档）。
//!
//! 职责：
//! - 维护 `%LOCALAPPDATA%/MiaoPic/models/` 目录下的 `manifest.json`；
//! - 结合 [`crate::vram_guard::HardwareProfile`] 自动标注硬件推荐档位；
//! - 支持流式按需下载（带进度回调、可取消、支持镜像源替换、`.part` 原子落盘与 SHA-256 校验）；
//! - 支持离线本地目录一键导入与一键卸载清理磁盘。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use miaopic_core::db::util::write_part_atomic;
use miaopic_core::error::{MiaoError, MiaoResult};

use crate::config::LocalAiConfig;
use crate::http::{send_request, HttpRequest};
use crate::vram_guard::{resolve_effective_tier, HardwareProfile};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFileSpec {
    pub file_name: String,
    pub rel_url: String,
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

/// 返回两档模型包定义清单（Lite 轻量流畅档 vs Pro 高精度多语档）。
pub fn catalog_file_specs(tier: &str) -> Vec<ModelFileSpec> {
    if tier.eq_ignore_ascii_case("pro") {
        vec![
            ModelFileSpec {
                file_name: "vision.onnx".into(),
                rel_url: "/onnx-community/siglip2-so400m-patch14-384-ONNX/resolve/main/onnx/vision_model_q4f16.onnx".into(),
                expected_bytes: 380 * 1024 * 1024,
                sha256: String::new(),
                role: "vision".into(),
            },
            ModelFileSpec {
                file_name: "text.onnx".into(),
                rel_url: "/onnx-community/siglip2-so400m-patch14-384-ONNX/resolve/main/onnx/text_model_q4f16.onnx".into(),
                expected_bytes: 160 * 1024 * 1024,
                sha256: String::new(),
                role: "text".into(),
            },
            ModelFileSpec {
                file_name: "tokenizer.json".into(),
                rel_url: "/onnx-community/siglip2-so400m-patch14-384-ONNX/resolve/main/tokenizer.json".into(),
                expected_bytes: 4 * 1024 * 1024,
                sha256: String::new(),
                role: "tokenizer".into(),
            },
            ModelFileSpec {
                file_name: "ocr_det.onnx".into(),
                rel_url: "/monkt/paddleocr-onnx/resolve/main/detection/v4/det.onnx".into(),
                expected_bytes: 5 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_det".into(),
            },
            ModelFileSpec {
                file_name: "ocr_rec.onnx".into(),
                rel_url: "/monkt/paddleocr-onnx/resolve/main/languages/chinese/rec.onnx".into(),
                expected_bytes: 12 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_rec".into(),
            },
        ]
    } else {
        vec![
            ModelFileSpec {
                file_name: "vision.onnx".into(),
                rel_url: "/onnx-community/siglip-base-patch16-224-ONNX/resolve/main/onnx/vision_model_int8.onnx".into(),
                expected_bytes: 115 * 1024 * 1024,
                sha256: String::new(),
                role: "vision".into(),
            },
            ModelFileSpec {
                file_name: "text.onnx".into(),
                rel_url: "/onnx-community/siglip-base-patch16-224-ONNX/resolve/main/onnx/text_model_int8.onnx".into(),
                expected_bytes: 95 * 1024 * 1024,
                sha256: String::new(),
                role: "text".into(),
            },
            ModelFileSpec {
                file_name: "tokenizer.json".into(),
                rel_url: "/onnx-community/siglip-base-patch16-224-ONNX/resolve/main/tokenizer.json".into(),
                expected_bytes: 2 * 1024 * 1024,
                sha256: String::new(),
                role: "tokenizer".into(),
            },
            ModelFileSpec {
                file_name: "ocr_det.onnx".into(),
                rel_url: "/monkt/paddleocr-onnx/resolve/main/detection/v4/det.onnx".into(),
                expected_bytes: 5 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_det".into(),
            },
            ModelFileSpec {
                file_name: "ocr_rec.onnx".into(),
                rel_url: "/monkt/paddleocr-onnx/resolve/main/languages/chinese/rec.onnx".into(),
                expected_bytes: 12 * 1024 * 1024,
                sha256: String::new(),
                role: "ocr_rec".into(),
            },
        ]
    }
}

/// 扫描并汇报两档模型包的当前安装状态与硬件推荐状态。
pub fn list_model_packs(cfg: &LocalAiConfig, hw: &HardwareProfile) -> Vec<ModelPackStatus> {
    let root = resolve_models_dir(cfg);
    let effective_tier = resolve_effective_tier(cfg, hw);
    let ort_ready = root.join("runtime").join("onnxruntime.dll").is_file();

    ["lite", "pro"]
        .into_iter()
        .map(|tier| {
            let tier_dir = root.join(tier);
            let files = catalog_file_specs(tier);
            let mut installed_count = 0usize;
            let mut installed_bytes = 0u64;
            for f in &files {
                let p = tier_dir.join(&f.file_name);
                if let Ok(meta) = fs::metadata(&p) {
                    if meta.is_file() && meta.len() > 0 {
                        installed_count += 1;
                        installed_bytes += meta.len();
                    }
                }
            }
            let has_vision = tier_dir.join("vision.onnx").is_file();
            let install_state = if installed_count == files.len() && has_vision {
                "ready"
            } else if installed_count > 0 {
                "partial"
            } else {
                "not_installed"
            };

            let (title, subtitle, model_key, vision_name, ocr_name, dl_mb, vram_mb) =
                if tier == "pro" {
                    (
                        "高精度多语档（Pro）",
                        "适合 ≥ 8GB 独立显存 · 中英文艺术风格/材质/构图对齐更精准",
                        "local:siglip2-pro",
                        "SigLIP2-SO400M Multilingual (Q4F16)",
                        "PP-OCRv4 完整识别模型",
                        560u32,
                        2200u32,
                    )
                } else {
                    (
                        "轻量流畅档（Lite）",
                        "适合核显 / ≤ 6GB 显存 / 纯 CPU · 体积小、峰值显存 < 1GB",
                        "local:siglip-base-lite",
                        "SigLIP-Base-Patch16 (INT8)",
                        "PP-OCRv4-mobile",
                        230u32,
                        900u32,
                    )
                };

            ModelPackStatus {
                tier: tier.into(),
                title: title.into(),
                subtitle: subtitle.into(),
                model_key: model_key.into(),
                vision_model_name: vision_name.into(),
                ocr_model_name: ocr_name.into(),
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

/// 按需下载指定档位模型包（支持镜像地址、断点跳过已存在文件、SHA-256 校验、进度回调与中途取消）。
pub fn download_model_pack<F>(
    cfg: &LocalAiConfig,
    tier: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> MiaoResult<PathBuf>
where
    F: FnMut(usize, usize, &str),
{
    let tier_norm = if tier.eq_ignore_ascii_case("pro") { "pro" } else { "lite" };
    let root = resolve_models_dir(cfg);
    let tier_dir = root.join(tier_norm);
    fs::create_dir_all(&tier_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建模型目录失败: {e}")))?;

    let mirror = cfg.mirror_base_url.trim().trim_end_matches('/');
    let base_url = if mirror.is_empty() { "https://huggingface.co" } else { mirror };
    let specs = catalog_file_specs(tier_norm);
    let total = specs.len();

    for (idx, spec) in specs.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(MiaoError::Cancelled("用户已取消模型包下载".into()));
        }
        on_progress(idx, total, &spec.file_name);
        let target_path = tier_dir.join(&spec.file_name);
        if target_path.is_file() && fs::metadata(&target_path).map(|m| m.len() > 0).unwrap_or(false) {
            on_progress(idx + 1, total, &spec.file_name);
            continue;
        }
        let url = format!("{base_url}{}", spec.rel_url);
        let resp = send_request(&HttpRequest {
            method: "GET".into(),
            url: url.clone(),
            headers: vec![("User-Agent".into(), "MiaoPic/3.0".into())],
            body: None,
            timeout_ms: 120_000,
        })?;
        if !(200..300).contains(&resp.status) {
            return Err(MiaoError::IoPermission(format!(
                "下载模型文件 {} 失败 (HTTP {})，可切换镜像源或在离线环境手动导入模型目录",
                spec.file_name, resp.status
            )));
        }
        if !spec.sha256.is_empty() {
            let actual = sha256_hex(&resp.body);
            if !actual.eq_ignore_ascii_case(&spec.sha256) {
                return Err(MiaoError::InvalidArgs(format!(
                    "模型文件 {} SHA-256 校验不匹配",
                    spec.file_name
                )));
            }
        }
        write_part_atomic(&target_path, &resp.body)?;
        on_progress(idx + 1, total, &spec.file_name);
    }

    write_manifest(&root, tier_norm)?;
    Ok(tier_dir)
}

/// 从用户本机已有目录离线导入模型文件到指定档位目录（自动识别 `*.onnx` / `tokenizer.json` / `onnxruntime.dll`）。
pub fn import_local_model_dir(
    cfg: &LocalAiConfig,
    tier: &str,
    src_dir: &Path,
) -> MiaoResult<usize> {
    if !src_dir.is_dir() {
        return Err(MiaoError::InvalidArgs("指定的模型源目录不存在".into()));
    }
    let tier_norm = if tier.eq_ignore_ascii_case("pro") { "pro" } else { "lite" };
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
        let dest = if lower == "onnxruntime.dll" || lower == "directml.dll" {
            runtime_dir.join(name)
        } else if lower.ends_with(".onnx") || lower == "tokenizer.json" || lower.ends_with(".txt") {
            tier_dir.join(name)
        } else {
            continue;
        };
        fs::copy(&path, &dest)?;
        copied += 1;
    }

    if copied == 0 {
        return Err(MiaoError::InvalidArgs(
            "源目录中未找到 .onnx / tokenizer.json / onnxruntime.dll 文件".into(),
        ));
    }
    write_manifest(&root, tier_norm)?;
    Ok(copied)
}

/// 卸载指定档位模型包并释放磁盘空间。
pub fn uninstall_model_pack(cfg: &LocalAiConfig, tier: &str) -> MiaoResult<()> {
    let tier_norm = if tier.eq_ignore_ascii_case("pro") { "pro" } else { "lite" };
    let tier_dir = resolve_models_dir(cfg).join(tier_norm);
    if tier_dir.exists() {
        fs::remove_dir_all(&tier_dir)
            .map_err(|e| MiaoError::IoPermission(format!("清理模型目录失败: {e}")))?;
    }
    Ok(())
}

fn write_manifest(root: &Path, tier: &str) -> MiaoResult<()> {
    let manifest_path = root.join("manifest.json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let payload = serde_json::json!({
        "version": 1,
        "lastUpdatedTier": tier,
        "updatedAt": now,
    });
    let bytes = serde_json::to_vec_pretty(&payload).unwrap_or_default();
    write_part_atomic(&manifest_path, &bytes)
}

/// 纯 Rust 标准 FIPS 180-4 SHA-256（零额外 crate 依赖）。
pub fn sha256_hex(data: &[u8]) -> String {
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
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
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
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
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
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sha256_matches_standard_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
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

        let mut cfg = LocalAiConfig::default();
        cfg.models_dir = models.to_string_lossy().into_owned();
        let hw = crate::vram_guard::probe_hardware(&cfg);

        let before = list_model_packs(&cfg, &hw);
        assert_eq!(before[0].install_state, "not_installed");

        let copied = import_local_model_dir(&cfg, "lite", &src).unwrap();
        assert_eq!(copied, 6);

        let after = list_model_packs(&cfg, &hw);
        assert_eq!(after[0].install_state, "ready");
        assert!(after[0].onnx_runtime_ready);

        uninstall_model_pack(&cfg, "lite").unwrap();
        let cleaned = list_model_packs(&cfg, &hw);
        assert_eq!(cleaned[0].install_state, "not_installed");
    }
}
