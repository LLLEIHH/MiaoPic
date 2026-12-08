//! 内置原生图片格式转换与 HDR→SDR 管线（供软件内置右键「转换格式」与插件 `media.exportImage` 共用）。
//!
//! 能力清单：
//! - 常见格式纯 Rust 原生编码：`webp`（有损 1~100 / 无损）、`jpg`、`png`、`bmp`、`tiff`、`gif`
//! - 配置 ImageMagick Tier 2 后额外支持输出：`avif`、`heic`、`jxl`、`ico`
//! - 完整 HDR → SDR 色调映射（Tier 1 线性 HDR / Ultra HDR JPEG / Tier 2 PFM + AgX / BT.2390 / ACES / Reinhard + EV 补偿）
//! - 支持三种输出策略：保存到原图目录（自动防重名）、另存为（单图文件/批量目录）、覆盖原图（强制二次确认 + 原子替换 + SQLite 同步）

use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{ColorType, ImageEncoder};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::db::asset_detail;
use crate::db::conn::{Db, OpenMode};
use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{self, DecodedImage};
use crate::media::format::{self as media_format, ImageFormat};
use crate::media::hdr::{self, HdrKind, ToneMapOperator};
use crate::media::magick::{self, MagickSidecar};
use crate::media::router_hdr::decode_tier2_pfm_image;
use crate::plugin::job_object::ProcessIsolationGuard;

/// 单张图像转码请求参数。
#[derive(Debug, Clone)]
pub struct ConvertSingleParams {
    pub src_path: PathBuf,
    pub output_path: PathBuf,
    pub asset_id: Option<String>,
    pub format: String,
    pub quality: u8,
    pub lossless: bool,
    pub max_edge: u32,
    pub hdr_to_sdr: bool,
    pub tone_map: String,
    pub exposure_ev: f32,
    pub background_hex: Option<String>,
    pub overwrite_original: bool,
    pub overwrite_confirmed: bool,
}

/// 单张图像转码结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertSingleResult {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub format: String,
    pub hdr_converted: bool,
    pub source_hdr_kind: String,
    pub tone_map_used: Option<String>,
    pub overwritten: bool,
    pub removed_original_path: Option<String>,
    pub mutated_library: bool,
}

/// 批量格式转换请求（供 FFI 与右键「转换格式」弹窗调用）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchRequest {
    pub asset_ids: Vec<String>,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "default_quality")]
    pub quality: u8,
    #[serde(default)]
    pub lossless: bool,
    #[serde(default)]
    pub max_edge: u32,
    #[serde(default = "default_true")]
    pub hdr_to_sdr: bool,
    #[serde(default = "default_tone_map")]
    pub tone_map: String,
    #[serde(default)]
    pub exposure_ev: f32,
    #[serde(default)]
    pub background_hex: Option<String>,
    #[serde(default = "default_save_mode")]
    pub save_mode: String,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub overwrite_confirmed: bool,
    #[serde(default)]
    pub filename_suffix: Option<String>,
}

fn default_format() -> String {
    "webp".to_string()
}
fn default_quality() -> u8 {
    88
}
fn default_true() -> bool {
    true
}
fn default_tone_map() -> String {
    "auto".to_string()
}
fn default_save_mode() -> String {
    "same_dir".to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchError {
    pub asset_id: String,
    pub file_name: String,
    pub error: String,
}

/// 批量格式转换报告。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchReport {
    pub format: String,
    pub save_mode: String,
    pub converted: usize,
    pub failed: usize,
    pub hdr_converted: usize,
    pub total_bytes: usize,
    pub overwritten: bool,
    pub summary: String,
    pub outputs: Vec<String>,
    pub errors: Vec<ConvertBatchError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveMode {
    SameDir,
    SaveAs,
    Overwrite,
}

impl SaveMode {
    fn parse(raw: &str) -> MiaoResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "same_dir" | "samedir" => Ok(Self::SameDir),
            "save_as" | "saveas" => Ok(Self::SaveAs),
            "overwrite" | "replace" => Ok(Self::Overwrite),
            other => Err(MiaoError::InvalidArgs(format!(
                "不支持的保存方式: {other}（可选 same_dir / save_as / overwrite）"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::SameDir => "same_dir",
            Self::SaveAs => "save_as",
            Self::Overwrite => "overwrite",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::SameDir => "保存到原图目录",
            Self::SaveAs => "另存为",
            Self::Overwrite => "覆盖原图",
        }
    }
}

/// 执行批量素材格式转换（软件原生内置功能入口）。
pub fn convert_assets_batch(
    db_path: &Path,
    read_only: bool,
    req: &ConvertBatchRequest,
) -> MiaoResult<ConvertBatchReport> {
    if req.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("请先选择至少一张图片".into()));
    }
    let target_fmt = normalize_output_format(&req.format)?;
    let save_mode = SaveMode::parse(&req.save_mode)?;
    if save_mode == SaveMode::Overwrite {
        if !req.overwrite_confirmed {
            return Err(MiaoError::InvalidArgs(
                "覆盖原图属于不可撤销操作，必须先完成二次确认".into(),
            ));
        }
        if read_only {
            return Err(MiaoError::InvalidArgs(
                "当前素材库处于只读模式，禁止覆盖原图".into(),
            ));
        }
    }

    let save_as_raw = req
        .output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let save_as_trailing_sep =
        save_as_raw.is_some_and(|s| s.ends_with('/') || s.ends_with('\\'));
    let save_as_target = save_as_raw.map(PathBuf::from);
    if save_mode == SaveMode::SaveAs && save_as_target.is_none() {
        return Err(MiaoError::InvalidArgs(
            "选择「另存为」时必须先选择目标文件或目标目录".into(),
        ));
    }

    // 预先读取待转换素材详情
    let db = Db::open(db_path, OpenMode::ReadOnly)?;
    let mut assets = Vec::with_capacity(req.asset_ids.len());
    for aid in &req.asset_ids {
        if let Ok(Some(detail)) = asset_detail::asset_detail(db.conn(), aid) {
            assets.push(detail);
        }
    }
    let _ = db.close();

    if assets.is_empty() {
        return Err(MiaoError::AssetNotFound("未找到待转换的素材记录".into()));
    }

    let suffix = req
        .filename_suffix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    let total = assets.len();
    let mut used_targets: HashSet<String> = HashSet::new();
    let mut outputs = Vec::new();
    let mut errors = Vec::new();
    let mut hdr_converted = 0usize;
    let mut total_bytes = 0usize;

    for asset in &assets {
        if asset.is_offline || asset.abs_path.trim().is_empty() {
            errors.push(ConvertBatchError {
                asset_id: asset.id.clone(),
                file_name: asset.file_name.clone(),
                error: "素材所在卷离线或原文件路径缺失".into(),
            });
            continue;
        }

        let src_path = PathBuf::from(&asset.abs_path);
        let target_path = match resolve_target_path(
            &src_path,
            &asset.file_name,
            total,
            target_fmt,
            save_mode,
            save_as_target.as_deref(),
            save_as_trailing_sep,
            suffix,
            &mut used_targets,
        ) {
            Ok(p) => p,
            Err(e) => {
                errors.push(ConvertBatchError {
                    asset_id: asset.id.clone(),
                    file_name: asset.file_name.clone(),
                    error: e.to_string(),
                });
                continue;
            }
        };

        let single = ConvertSingleParams {
            src_path,
            output_path: target_path,
            asset_id: Some(asset.id.clone()),
            format: target_fmt.to_string(),
            quality: req.quality.clamp(1, 100),
            lossless: req.lossless,
            max_edge: req.max_edge,
            hdr_to_sdr: req.hdr_to_sdr,
            tone_map: req.tone_map.clone(),
            exposure_ev: req.exposure_ev,
            background_hex: req.background_hex.clone(),
            overwrite_original: save_mode == SaveMode::Overwrite,
            overwrite_confirmed: save_mode == SaveMode::Overwrite && req.overwrite_confirmed,
        };

        match convert_single_image(&single, Some(db_path), read_only) {
            Ok(res) => {
                if res.hdr_converted {
                    hdr_converted += 1;
                }
                total_bytes += res.bytes;
                outputs.push(res.output_path);
            }
            Err(err) => {
                errors.push(ConvertBatchError {
                    asset_id: asset.id.clone(),
                    file_name: asset.file_name.clone(),
                    error: err.to_string(),
                });
            }
        }
    }

    let converted = outputs.len();
    let failed = errors.len();
    let fmt_upper = target_fmt.to_ascii_uppercase();
    let size_text = format_byte_size(total_bytes);
    let hdr_note = if hdr_converted > 0 {
        format!("，含 {hdr_converted} 张 HDR→SDR")
    } else {
        String::new()
    };

    let summary = if converted == 0 {
        let first_err = errors
            .first()
            .map(|e| e.error.as_str())
            .unwrap_or("未知错误");
        format!("格式转换失败（{failed} 张失败）：{first_err}")
    } else if failed > 0 {
        format!(
            "{}（{}）：成功 {converted} 张{hdr_note}，失败 {failed} 张，共 {size_text}",
            save_mode.label(),
            fmt_upper
        )
    } else {
        format!(
            "{}（{}）：已转换 {converted} 张{hdr_note}，共 {size_text}",
            save_mode.label(),
            fmt_upper
        )
    };

    Ok(ConvertBatchReport {
        format: target_fmt.to_string(),
        save_mode: save_mode.as_str().to_string(),
        converted,
        failed,
        hdr_converted,
        total_bytes,
        overwritten: save_mode == SaveMode::Overwrite && converted > 0,
        summary,
        outputs,
        errors,
    })
}

/// 单张图像核心转换函数（原生内置与插件 `media.exportImage` 共享唯一实现）。
pub fn convert_single_image(
    params: &ConvertSingleParams,
    db_path: Option<&Path>,
    read_only: bool,
) -> MiaoResult<ConvertSingleResult> {
    if params.overwrite_original {
        if !params.overwrite_confirmed {
            return Err(MiaoError::InvalidArgs(
                "覆盖原图属于不可撤销操作，必须先完成用户二次确认（overwriteConfirmed=true）".into(),
            ));
        }
        if read_only {
            return Err(MiaoError::InvalidArgs(
                "当前素材库处于只读模式，禁止覆盖原图".into(),
            ));
        }
    }

    let target_fmt = normalize_output_format(&params.format)?;
    if params.output_path.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("outputPath 不能为空".into()));
    }
    if let Some(parent) = params.output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let tone_map_op = parse_tone_map(&params.tone_map)?;
    let exposure_ev = params.exposure_ev.clamp(-4.0, 4.0);
    let bg_rgb = parse_bg_hex(params.background_hex.as_deref()).unwrap_or([255, 255, 255]);

    let decoded_out = decode_source_for_export(
        &params.src_path,
        params.hdr_to_sdr,
        tone_map_op,
        exposure_ev,
    )?;

    let (rgba, w, h) = maybe_resize_rgba(decoded_out.decoded, params.max_edge)?;
    let quality = params.quality.clamp(1, 100);
    let encoded_bytes = encode_to_bytes(
        &rgba,
        w,
        h,
        target_fmt,
        quality,
        params.lossless,
        bg_rgb,
        &params.output_path,
    )?;

    let file_hash = blake3::hash(&encoded_bytes).to_hex().to_string();
    let written_bytes = encoded_bytes.len();

    let overwrite_aid = if params.overwrite_original {
        params
            .asset_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        precheck_overwrite_conflict(dbp, aid, &params.output_path)?;
    }

    atomic_write_file(&params.output_path, &encoded_bytes)?;

    let mut mutated_library = false;
    let same_file = paths_refer_to_same_file(&params.src_path, &params.output_path);

    if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        let mtime_ms = file_mtime_ms(&params.output_path).unwrap_or_else(now_ms);
        sync_overwritten_asset_db(
            dbp,
            aid,
            &params.output_path,
            target_fmt,
            &file_hash,
            written_bytes as i64,
            w as i64,
            h as i64,
            mtime_ms,
        )?;
        mutated_library = true;
    }

    let mut removed_original: Option<String> = None;
    if params.overwrite_original && !same_file && params.src_path.is_file() {
        if fs::remove_file(&params.src_path).is_ok() {
            removed_original = Some(params.src_path.to_string_lossy().into_owned());
        }
    }

    Ok(ConvertSingleResult {
        output_path: params.output_path.to_string_lossy().into_owned(),
        width: w,
        height: h,
        bytes: written_bytes,
        format: target_fmt.to_string(),
        hdr_converted: decoded_out.hdr_converted,
        source_hdr_kind: decoded_out.source_hdr_kind,
        tone_map_used: decoded_out.tone_map_used,
        overwritten: params.overwrite_original,
        removed_original_path: removed_original,
        mutated_library,
    })
}

pub fn normalize_output_format(raw: &str) -> MiaoResult<&'static str> {
    match raw.trim().to_ascii_lowercase().trim_start_matches('.') {
        "webp" => Ok("webp"),
        "jpg" | "jpeg" => Ok("jpg"),
        "png" => Ok("png"),
        "bmp" => Ok("bmp"),
        "tiff" | "tif" => Ok("tiff"),
        "gif" => Ok("gif"),
        "avif" => Ok("avif"),
        "heic" | "heif" => Ok("heic"),
        "jxl" => Ok("jxl"),
        "ico" => Ok("ico"),
        other => Err(MiaoError::InvalidArgs(format!(
            "不支持的目标格式: {other}（内置支持 webp/jpg/png/bmp/tiff/gif；配置 ImageMagick 后额外支持 avif/heic/jxl/ico）"
        ))),
    }
}

fn parse_tone_map(raw: &str) -> MiaoResult<ToneMapOperator> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(ToneMapOperator::Auto),
        "agx" => Ok(ToneMapOperator::AgX),
        "bt2390" | "bt.2390" => Ok(ToneMapOperator::Bt2390),
        "aces" => Ok(ToneMapOperator::Aces),
        "reinhard" | "fast_reinhard" => Ok(ToneMapOperator::FastReinhard),
        "clamp" | "linear" | "linear_clamp" => Ok(ToneMapOperator::LinearClamp),
        other => Err(MiaoError::InvalidArgs(format!(
            "不支持的色调映射算子: {other}（可选 auto / agx / bt2390 / aces / reinhard / clamp）"
        ))),
    }
}

fn effective_tone_map_label(op: ToneMapOperator, kind: HdrKind) -> &'static str {
    match op {
        ToneMapOperator::Auto => match kind {
            HdrKind::SceneLinear => "agx",
            HdrKind::DisplayPQ | HdrKind::DisplayHLG | HdrKind::GainMap => "bt2390",
            HdrKind::None => "clamp",
        },
        ToneMapOperator::AgX => "agx",
        ToneMapOperator::Bt2390 => "bt2390",
        ToneMapOperator::Aces => "aces",
        ToneMapOperator::FastReinhard => "reinhard",
        ToneMapOperator::LinearClamp => "clamp",
    }
}

fn parse_bg_hex(raw: Option<&str>) -> Option<[u8; 3]> {
    let hex = raw?.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

struct DecodeOutcome {
    decoded: DecodedImage,
    hdr_converted: bool,
    source_hdr_kind: String,
    tone_map_used: Option<String>,
}

fn decode_source_for_export(
    src_path: &Path,
    hdr_to_sdr: bool,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
) -> MiaoResult<DecodeOutcome> {
    let probe = decode::read_probe(src_path)?;
    if probe.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let fmt = media_format::detect_format(src_path, &probe)?;

    // PSD 走真流式 BufReader<File> + seek() 解码，避免将几百 MB 多图层 PSD 整体读入内存
    if fmt == ImageFormat::PsdRgb8 {
        return match crate::media::psd::decode_file(src_path) {
            Ok(psd_out) => Ok(DecodeOutcome {
                decoded: psd_out.image,
                hdr_converted: false,
                source_hdr_kind: "none".to_string(),
                tone_map_used: None,
            }),
            Err(tier1_err) => {
                if let Some(sidecar) = magick::current_sidecar() {
                    let hdr_img =
                        decode_tier2_pfm_image(&sidecar, src_path, fmt, &ext, &probe, 0, false)?;
                    let kind = hdr_img.kind;
                    let apply_tm = hdr_to_sdr && kind.is_hdr();
                    let sdr = hdr_img.to_srgb_rgba8(
                        if apply_tm {
                            tone_map_op
                        } else {
                            ToneMapOperator::LinearClamp
                        },
                        if apply_tm { exposure_ev } else { 0.0 },
                    )?;
                    return Ok(DecodeOutcome {
                        decoded: sdr,
                        hdr_converted: apply_tm,
                        source_hdr_kind: kind.as_db_str().to_string(),
                        tone_map_used: apply_tm
                            .then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
                    });
                }
                Err(MiaoError::DecodeFailed(format!(
                    "PSD 解码失败（可配置 ImageMagick Tier 2 兜底）: {tier1_err}"
                )))
            }
        };
    }

    let bytes = fs::read(src_path)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);

    if hdr_to_sdr {
        if fmt == ImageFormat::Jpeg {
            if let Ok(Some(hdr_img)) =
                hdr::ultrahdr::decode_ultrahdr_linear_scaled(&bytes, 1.0, u32::MAX)
            {
                if hdr_img.kind.is_hdr() {
                    let kind = hdr_img.kind;
                    let sdr = hdr_img.to_srgb_rgba8(tone_map_op, exposure_ev)?;
                    return Ok(DecodeOutcome {
                        decoded: sdr,
                        hdr_converted: true,
                        source_hdr_kind: kind.as_db_str().to_string(),
                        tone_map_used: Some(effective_tone_map_label(tone_map_op, kind).to_string()),
                    });
                }
            }
        }

        match hdr::decode_hdr_linear_tier1(fmt, &bytes) {
            Ok(Some(hdr_img)) if hdr_img.kind.is_hdr() => {
                let kind = hdr_img.kind;
                let sdr = hdr_img.to_srgb_rgba8(tone_map_op, exposure_ev)?;
                return Ok(DecodeOutcome {
                    decoded: sdr,
                    hdr_converted: true,
                    source_hdr_kind: kind.as_db_str().to_string(),
                    tone_map_used: Some(effective_tone_map_label(tone_map_op, kind).to_string()),
                });
            }
            Ok(_) => {}
            Err(_) => {
                if let Some(sidecar) = magick::current_sidecar() {
                    if let Ok(hdr_img) =
                        decode_tier2_pfm_image(&sidecar, src_path, fmt, &ext, &bytes, 0, false)
                    {
                        let kind = hdr_img.kind;
                        let sdr = hdr_img.to_srgb_rgba8(tone_map_op, exposure_ev)?;
                        return Ok(DecodeOutcome {
                            decoded: sdr,
                            hdr_converted: kind.is_hdr(),
                            source_hdr_kind: kind.as_db_str().to_string(),
                            tone_map_used: kind
                                .is_hdr()
                                .then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
                        });
                    }
                }
            }
        }

        if matches!(
            fmt,
            ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::CameraRaw
        ) && (hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr())
            || fmt == ImageFormat::CameraRaw)
        {
            if let Some(sidecar) = magick::current_sidecar() {
                if let Ok(hdr_img) = decode_tier2_pfm_image(
                    &sidecar,
                    src_path,
                    fmt,
                    &ext,
                    &bytes,
                    0,
                    fmt == ImageFormat::CameraRaw,
                ) {
                    let kind = hdr_img.kind;
                    let sdr = hdr_img.to_srgb_rgba8(tone_map_op, exposure_ev)?;
                    return Ok(DecodeOutcome {
                        decoded: sdr,
                        hdr_converted: kind.is_hdr(),
                        source_hdr_kind: kind.as_db_str().to_string(),
                        tone_map_used: kind
                            .is_hdr()
                            .then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
                    });
                }
            }
        }
    }

    match decode::decode(fmt, &bytes) {
        Ok(decoded) => Ok(DecodeOutcome {
            decoded,
            hdr_converted: false,
            source_hdr_kind: hdr_meta
                .map(|m| m.kind.as_db_str().to_string())
                .unwrap_or_else(|| "none".to_string()),
            tone_map_used: None,
        }),
        Err(tier1_err) => {
            if let Some(sidecar) = magick::current_sidecar() {
                let hdr_img =
                    decode_tier2_pfm_image(&sidecar, src_path, fmt, &ext, &bytes, 0, false)?;
                let kind = hdr_img.kind;
                let apply_tm = hdr_to_sdr && kind.is_hdr();
                let sdr = hdr_img.to_srgb_rgba8(
                    if apply_tm {
                        tone_map_op
                    } else {
                        ToneMapOperator::LinearClamp
                    },
                    if apply_tm { exposure_ev } else { 0.0 },
                )?;
                return Ok(DecodeOutcome {
                    decoded: sdr,
                    hdr_converted: apply_tm,
                    source_hdr_kind: kind.as_db_str().to_string(),
                    tone_map_used: apply_tm
                        .then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
                });
            }
            Err(MiaoError::DecodeFailed(format!(
                "解码失败（若为 AVIF/HEIC/JXL/RAW 请先在插件管理配置 ImageMagick）: {tier1_err}"
            )))
        }
    }
}

fn maybe_resize_rgba(decoded: DecodedImage, max_edge: u32) -> MiaoResult<(Vec<u8>, u32, u32)> {
    if max_edge == 0 || (decoded.width <= max_edge && decoded.height <= max_edge) {
        return Ok((decoded.rgba, decoded.width, decoded.height));
    }
    let scale = f64::from(max_edge) / f64::from(decoded.width.max(decoded.height));
    let dw = ((f64::from(decoded.width) * scale).round() as u32).max(1);
    let dh = ((f64::from(decoded.height) * scale).round() as u32).max(1);
    let src_img = FirImage::from_vec_u8(decoded.width, decoded.height, decoded.rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构造缩放源图失败: {e}")))?;
    let mut dst_img = FirImage::new(dw, dh, PixelType::U8x4);
    let mut resizer = Resizer::new();
    resizer
        .resize(
            &src_img,
            &mut dst_img,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("缩放失败: {e}")))?;
    Ok((dst_img.into_vec(), dw, dh))
}

fn flatten_rgba_to_rgb(rgba: &[u8], w: u32, h: u32, bg: [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    let (bg_r, bg_g, bg_b) = (u16::from(bg[0]), u16::from(bg[1]), u16::from(bg[2]));
    for px in rgba.chunks_exact(4) {
        let a = u16::from(px[3]);
        let inv = 255 - a;
        rgb.push(((u16::from(px[0]) * a + bg_r * inv) / 255) as u8);
        rgb.push(((u16::from(px[1]) * a + bg_g * inv) / 255) as u8);
        rgb.push(((u16::from(px[2]) * a + bg_b * inv) / 255) as u8);
    }
    rgb
}

#[allow(clippy::too_many_arguments)]
fn encode_to_bytes(
    rgba: &[u8],
    w: u32,
    h: u32,
    fmt: &str,
    quality: u8,
    lossless: bool,
    bg_rgb: [u8; 3],
    dest_hint: &Path,
) -> MiaoResult<Vec<u8>> {
    match fmt {
        "png" => {
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(rgba, w, h, ColorType::Rgba8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码失败: {e}")))?;
            Ok(out)
        }
        "jpg" => {
            let rgb = flatten_rgba_to_rgb(rgba, w, h, bg_rgb);
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                .encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 编码失败: {e}")))?;
            Ok(out)
        }
        "webp" => {
            let enc = webp::Encoder::from_rgba(rgba, w, h);
            if lossless {
                Ok(enc.encode_lossless().to_vec())
            } else {
                Ok(enc.encode(f32::from(quality)).to_vec())
            }
        }
        "bmp" => {
            let rgb = flatten_rgba_to_rgb(rgba, w, h, bg_rgb);
            let mut out = Vec::new();
            image::codecs::bmp::BmpEncoder::new(&mut out)
                .encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("BMP 编码失败: {e}")))?;
            Ok(out)
        }
        "tiff" => {
            let mut out = Vec::new();
            image::codecs::tiff::TiffEncoder::new(Cursor::new(&mut out))
                .write_image(rgba, w, h, ColorType::Rgba8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 编码失败: {e}")))?;
            Ok(out)
        }
        "gif" => {
            let mut out = Vec::new();
            {
                let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
                enc.encode(rgba, w, h, ColorType::Rgba8.into())
                    .map_err(|e| MiaoError::DecodeFailed(format!("GIF 编码失败: {e}")))?;
            }
            Ok(out)
        }
        "avif" | "heic" | "jxl" | "ico" => {
            let sidecar = magick::current_sidecar().ok_or_else(|| {
                MiaoError::UnsupportedFormat(format!(
                    "输出 .{fmt} 格式需要配置 ImageMagick Tier 2（请先在「插件管理」中指定 magick.exe）"
                ))
            })?;
            encode_via_magick(&sidecar, rgba, w, h, fmt, quality, dest_hint)
        }
        other => Err(MiaoError::UnsupportedFormat(format!(
            "不支持的导出格式: {other}"
        ))),
    }
}

fn encode_via_magick(
    sidecar: &MagickSidecar,
    rgba: &[u8],
    w: u32,
    h: u32,
    fmt: &str,
    quality: u8,
    dest_hint: &Path,
) -> MiaoResult<Vec<u8>> {
    let mut png_buf = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png_buf)
        .write_image(rgba, w, h, ColorType::Rgba8.into())
        .map_err(|e| MiaoError::DecodeFailed(format!("构造 ImageMagick 中间 PNG 失败: {e}")))?;

    let tmp_dir = dest_hint
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let token = Ulid::generate();
    let in_png = tmp_dir.join(format!(".miaopic_im_in_{token}.png"));
    let out_tmp = tmp_dir.join(format!(".miaopic_im_out_{token}.{fmt}"));
    fs::write(&in_png, &png_buf)?;

    let mut cmd = Command::new(sidecar.bin_path());
    cmd.env("MAGICK_CONFIGURE_PATH", sidecar.config_dir())
        .arg("-limit")
        .arg("memory")
        .arg("512MiB")
        .arg("-limit")
        .arg("time")
        .arg("30")
        .arg(&in_png);
    if fmt == "ico" && (w > 256 || h > 256) {
        cmd.arg("-resize").arg("256x256>");
    }
    cmd.arg("-quality")
        .arg(quality.to_string())
        .arg(&out_tmp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|e| {
        let _ = fs::remove_file(&in_png);
        MiaoError::DecodeFailed(format!("启动 ImageMagick 编码进程失败: {e}"))
    })?;
    let (_guard, shared_child) = ProcessIsolationGuard::new(child);
    let output = match shared_child.lock().take() {
        Some(c) => c.wait_with_output().map_err(|e| {
            let _ = fs::remove_file(&in_png);
            let _ = fs::remove_file(&out_tmp);
            MiaoError::DecodeFailed(format!("等待 ImageMagick 编码进程失败: {e}"))
        })?,
        None => {
            let _ = fs::remove_file(&in_png);
            let _ = fs::remove_file(&out_tmp);
            return Err(MiaoError::Cancelled("ImageMagick 编码进程已中止".into()));
        }
    };
    let _ = fs::remove_file(&in_png);

    if !output.status.success() {
        let _ = fs::remove_file(&out_tmp);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(MiaoError::DecodeFailed(format!(
            "ImageMagick 编码 .{fmt} 失败: {}",
            stderr.trim()
        )));
    }

    let encoded = fs::read(&out_tmp)?;
    let _ = fs::remove_file(&out_tmp);
    Ok(encoded)
}

fn sanitize_filename_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned
        .trim()
        .trim_end_matches(['.', ' '])
        .trim()
        .to_string()
}

/// 优先从数据库素材原始文件名 `assets.file_name` 提取安全主文件名（托管库磁盘文件为内容哈希，严禁把哈希当作输出文件名）。
fn extract_original_stem(display_file_name: &str, fallback_src: &Path) -> String {
    let trimmed = display_file_name.trim();
    if !trimmed.is_empty() {
        // 直接按最后一个 `.` 剥离扩展名（避免 `Path::file_stem` 把原始文件名中的 `/` 或 `\` 误当目录截断）
        let candidate = match trimmed.rfind('.') {
            Some(dot) if dot > 0 => &trimmed[..dot],
            _ => trimmed,
        };
        let safe = sanitize_filename_stem(candidate);
        if !safe.is_empty() {
            return safe;
        }
    }
    if let Some(fb) = fallback_src.file_stem().and_then(|s| s.to_str()) {
        let safe = sanitize_filename_stem(fb);
        if !safe.is_empty() {
            return safe;
        }
    }
    "image".to_string()
}

fn is_known_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "webp"
            | "jpg"
            | "jpeg"
            | "png"
            | "bmp"
            | "tif"
            | "tiff"
            | "gif"
            | "avif"
            | "heic"
            | "heif"
            | "jxl"
            | "ico"
            | "psd"
            | "psb"
            | "exr"
            | "hdr"
            | "svg"
    )
}

fn append_format_extension(path: &Path, target_fmt: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".");
    os.push(target_fmt);
    PathBuf::from(os)
}

#[allow(clippy::too_many_arguments)]
fn resolve_target_path(
    src: &Path,
    display_file_name: &str,
    total: usize,
    target_fmt: &str,
    save_mode: SaveMode,
    save_as_target: Option<&Path>,
    save_as_trailing_sep: bool,
    suffix: &str,
    used_targets: &mut HashSet<String>,
) -> MiaoResult<PathBuf> {
    let src_dir = src
        .parent()
        .ok_or_else(|| MiaoError::InvalidArgs(format!("无法解析原图目录: {}", src.display())))?;
    let original_stem = extract_original_stem(display_file_name, src);
    let disk_stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&original_stem);

    let path = match save_mode {
        // 覆盖原图保留磁盘原存储布局（托管库保持内容哈希文件名、索引库保持原名），并在 DB 同步时保留人类可读原始文件名
        SaveMode::Overwrite => src_dir.join(format!("{disk_stem}.{target_fmt}")),
        SaveMode::SameDir => {
            let direct = src_dir.join(format!("{original_stem}.{target_fmt}"));
            let collision = direct.exists() || path_key(&direct) == path_key(src);
            if !collision && !used_targets.contains(&path_key(&direct)) {
                direct
            } else {
                pick_non_colliding_path(src_dir, &original_stem, suffix, target_fmt, used_targets)
            }
        }
        SaveMode::SaveAs => {
            let chosen = save_as_target
                .ok_or_else(|| MiaoError::InvalidArgs("未提供另存为目标路径".into()))?;
            if total == 1 && !chosen.is_dir() && !save_as_trailing_sep {
                // 单图另存为：完整保留用户自定义文件名（无论用户输入是否带扩展名、或文件名中含版本号点号如 `作品 v1.2`）
                let chosen_ext = chosen
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !chosen_ext.is_empty() && is_known_image_ext(&chosen_ext) {
                    let norm_chosen = match chosen_ext.as_str() {
                        "jpeg" => "jpg",
                        "tif" => "tiff",
                        "heif" => "heic",
                        other => other,
                    };
                    if norm_chosen == target_fmt {
                        chosen.to_path_buf()
                    } else {
                        chosen.with_extension(target_fmt)
                    }
                } else {
                    append_format_extension(chosen, target_fmt)
                }
            } else {
                let chosen_ext = chosen
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                let target_dir = if chosen.is_dir()
                    || save_as_trailing_sep
                    || !is_known_image_ext(chosen_ext)
                {
                    chosen
                } else {
                    chosen.parent().unwrap_or(chosen)
                };
                let direct = target_dir.join(format!("{original_stem}.{target_fmt}"));
                if !direct.exists() && !used_targets.contains(&path_key(&direct)) {
                    direct
                } else {
                    pick_non_colliding_path(target_dir, &original_stem, "", target_fmt, used_targets)
                }
            }
        }
    };

    used_targets.insert(path_key(&path));
    Ok(path)
}

fn pick_non_colliding_path(
    dir: &Path,
    stem: &str,
    suffix: &str,
    ext: &str,
    used_targets: &HashSet<String>,
) -> PathBuf {
    if !suffix.is_empty() {
        let first = dir.join(format!("{stem}{suffix}.{ext}"));
        if !first.exists() && !used_targets.contains(&path_key(&first)) {
            return first;
        }
    }
    for n in 2..=9999 {
        let cand = if suffix.is_empty() {
            dir.join(format!("{stem}_{n}.{ext}"))
        } else {
            dir.join(format!("{stem}{suffix}_{n}.{ext}"))
        };
        if !cand.exists() && !used_targets.contains(&path_key(&cand)) {
            return cand;
        }
    }
    dir.join(format!("{stem}_out.{ext}"))
}

fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        s
    }
}

fn atomic_write_file(dest: &Path, bytes: &[u8]) -> MiaoResult<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let token = Ulid::generate();
    let tmp_path = parent.join(format!(".miaopic_conv_{token}.tmp"));
    fs::write(&tmp_path, bytes)?;

    if !dest.exists() {
        return fs::rename(&tmp_path, dest).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            MiaoError::from(e)
        });
    }

    let bak_path = parent.join(format!(".miaopic_bak_{token}.tmp"));
    if let Err(e) = fs::rename(dest, &bak_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(MiaoError::from(e));
    }
    if let Err(e) = fs::rename(&tmp_path, dest) {
        let _ = fs::rename(&bak_path, dest);
        let _ = fs::remove_file(&tmp_path);
        return Err(MiaoError::from(e));
    }
    let _ = fs::remove_file(&bak_path);
    Ok(())
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .replace('\\', "/")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('\\', "/"))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_millis() as i64)
}

fn compute_rel_path(root_path: &str, abs_path: &Path) -> Option<String> {
    let root = Path::new(root_path);
    if let Ok(rel) = abs_path.strip_prefix(root) {
        let norm = rel.to_string_lossy().replace('\\', "/");
        if !norm.is_empty() {
            return Some(norm);
        }
    }
    let norm_root = root_path.replace('\\', "/");
    let norm_root = norm_root.trim_end_matches('/');
    let norm_abs = abs_path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        if norm_abs.len() > norm_root.len()
            && norm_abs[..norm_root.len()].eq_ignore_ascii_case(norm_root)
            && norm_abs.as_bytes().get(norm_root.len()) == Some(&b'/')
        {
            return Some(norm_abs[norm_root.len() + 1..].to_string());
        }
    } else if let Some(rest) = norm_abs.strip_prefix(norm_root) {
        if let Some(trimmed) = rest.strip_prefix('/') {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn precheck_overwrite_conflict(db_path: &Path, asset_id: &str, out_path: &Path) -> MiaoResult<()> {
    let db = Db::open(db_path, OpenMode::ReadOnly)?;
    let row: Option<(String, String)> = db
        .conn()
        .query_row(
            "SELECT a.root_id, r.root_path
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((root_id, root_path)) = row else {
        let _ = db.close();
        return Ok(());
    };
    if let Some(new_rel) = compute_rel_path(&root_path, out_path) {
        let conflict: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM assets WHERE root_id = ?1 AND rel_path = ?2 AND id != ?3",
                params![root_id, new_rel, asset_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if conflict > 0 {
            let _ = db.close();
            return Err(MiaoError::InvalidArgs(format!(
                "目标路径 {new_rel} 在素材库中已存在其他素材，已中止覆盖以防冲突"
            )));
        }
    }
    let _ = db.close();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sync_overwritten_asset_db(
    db_path: &Path,
    asset_id: &str,
    out_path: &Path,
    target_fmt: &str,
    file_hash: &str,
    file_size: i64,
    width: i64,
    height: i64,
    mtime_ms: i64,
) -> MiaoResult<()> {
    let mut db = Db::open(db_path, OpenMode::ReadWrite)?;
    let row: Option<(String, String, String)> = db
        .conn()
        .query_row(
            "SELECT a.rel_path, r.root_path, a.file_name
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();

    let Some((old_rel, root_path, old_file_name)) = row else {
        let _ = db.close();
        return Ok(());
    };
    let new_rel = compute_rel_path(&root_path, out_path).unwrap_or(old_rel);
    // 保留原素材人类可读主文件名（仅替换扩展名为目标格式），杜绝托管库覆盖后把 `file_name` 改写为磁盘内容哈希
    let stem = extract_original_stem(&old_file_name, out_path);
    let file_name = format!("{stem}.{target_fmt}");
    let aspect_ratio = if height > 0 {
        (width as f64) / (height as f64)
    } else {
        1.0
    };
    let now = now_ms();

    db.conn_mut()
        .execute(
            "UPDATE assets
             SET rel_path = ?1,
                 file_name = ?2,
                 ext = ?3,
                 file_size = ?4,
                 file_hash = ?5,
                 natural_width = ?6,
                 natural_height = ?7,
                 aspect_ratio = ?8,
                 color_mode = 'RGB',
                 bit_depth = 8,
                 icc_profile = 'sRGB',
                 hdr_type = 'none',
                 mtime_ms = ?9,
                 updated_at = ?10
             WHERE id = ?11",
            params![
                new_rel,
                file_name,
                target_fmt,
                file_size,
                file_hash,
                width,
                height,
                aspect_ratio,
                mtime_ms,
                now,
                asset_id
            ],
        )
        .map_err(|e| MiaoError::Unknown(format!("同步覆盖后素材库记录失败: {e}")))?;

    let _ = db.close();
    Ok(())
}

fn format_byte_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_stem_and_managed_hash_target_resolution() {
        let tmp = tempfile::TempDir::new().unwrap();
        let managed_dir = tmp.path().join("images").join("01");
        let export_dir = tmp.path().join("exports");
        fs::create_dir_all(&managed_dir).unwrap();
        fs::create_dir_all(&export_dir).unwrap();

        let src = managed_dir.join("01877e0215419b01.png");
        fs::write(&src, b"dummy").unwrap();
        let display_name = "角色原画_v1.2.png";

        // 1) 保存到原图目录：应使用原始人类可读名，而非磁盘内容哈希
        let mut used = HashSet::new();
        let same = resolve_target_path(
            &src,
            display_name,
            1,
            "webp",
            SaveMode::SameDir,
            None,
            false,
            "",
            &mut used,
        )
        .unwrap();
        assert_eq!(
            same.file_name().and_then(|n| n.to_str()),
            Some("角色原画_v1.2.webp")
        );

        // 2) 另存为到目录：保留原名
        let mut used2 = HashSet::new();
        let to_dir = resolve_target_path(
            &src,
            display_name,
            1,
            "jpg",
            SaveMode::SaveAs,
            Some(&export_dir),
            false,
            "",
            &mut used2,
        )
        .unwrap();
        assert_eq!(
            to_dir.file_name().and_then(|n| n.to_str()),
            Some("角色原画_v1.2.jpg")
        );

        // 3) 另存为自定义文件名（不含扩展名但含版本号点号）：绝不误截断 `.0`
        let custom_no_ext = export_dir.join("自定义封面 v2.0");
        let mut used3 = HashSet::new();
        let out_custom = resolve_target_path(
            &src,
            display_name,
            1,
            "jpg",
            SaveMode::SaveAs,
            Some(&custom_no_ext),
            false,
            "",
            &mut used3,
        )
        .unwrap();
        assert_eq!(
            out_custom.file_name().and_then(|n| n.to_str()),
            Some("自定义封面 v2.0.jpg")
        );

        // 4) 另存为自定义文件名（带扩展名）：保留用户精确命名
        let custom_with_ext = export_dir.join("我的作品.jpg");
        let mut used4 = HashSet::new();
        let out_exact = resolve_target_path(
            &src,
            display_name,
            1,
            "jpg",
            SaveMode::SaveAs,
            Some(&custom_with_ext),
            false,
            "",
            &mut used4,
        )
        .unwrap();
        assert_eq!(
            out_exact.file_name().and_then(|n| n.to_str()),
            Some("我的作品.jpg")
        );

        // 5) 覆盖原图保持托管磁盘哈希布局（DB file_name 同步时由 sync_overwritten_asset_db 保留原名）
        let mut used5 = HashSet::new();
        let out_ow = resolve_target_path(
            &src,
            display_name,
            1,
            "jpg",
            SaveMode::Overwrite,
            None,
            false,
            "",
            &mut used5,
        )
        .unwrap();
        assert_eq!(
            out_ow.file_name().and_then(|n| n.to_str()),
            Some("01877e0215419b01.jpg")
        );
    }

    #[test]
    fn sanitize_illegal_chars_in_original_stem() {
        let fb = Path::new("fallback.png");
        assert_eq!(extract_original_stem("概念图:01/草稿?.png", fb), "概念图_01_草稿_");
        assert_eq!(extract_original_stem("   ", fb), "fallback");
    }
}
