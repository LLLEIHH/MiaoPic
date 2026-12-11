//! 内置原生图片格式转换与 HDR→SDR 管线（供右键「转换格式」与插件 `media.exportImage` 共用）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::ColorType;
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::color::parse_hex;
use crate::db::asset_detail;
use crate::db::indexed_fs::normalize_path_key;
use crate::db::migrate::now_ms;
use crate::db::pool;
use crate::db::util::write_part_atomic;
use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{self, DecodedImage};
use crate::media::format::{self as media_format, ImageFormat};
use crate::media::hdr::{self, HdrKind, HdrLinearImage, ToneMapOperator};
use crate::media::hdr_export::{
    convert_sdr_to_export_color_space, encode_clean_jpeg, encode_clean_png, encode_clean_tiff,
    hdr_to_sdr_export_pixels, ExportColorSpace, ExportPixelBuffer,
};
use crate::media::lossless_ops::{
    inject_webp_icc, lossless_rotate_orientation, lossless_scrub_bytes, ScrubOptions,
};
use crate::media::mem_budget::{global_transcode_budget, precheck_image_header_64k};
use crate::media::resize;
use crate::media::thumb_policy::recommended_worker_threads;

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
    pub color_space: String,
    pub strip_metadata: bool,
    pub rotate_degrees: i32,
}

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
    #[serde(default)]
    pub color_space: String,
    #[serde(default = "default_true")]
    pub strip_metadata: bool,
    #[serde(default)]
    pub rotate_degrees: i32,
}

fn default_format() -> String { "webp".to_string() }
fn default_quality() -> u8 { 88 }
fn default_true() -> bool { true }
fn default_tone_map() -> String { "auto".to_string() }
fn default_save_mode() -> String { "same_dir".to_string() }

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertBatchError {
    pub asset_id: String,
    pub file_name: String,
    pub error: String,
}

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

fn check_overwrite_guard(confirmed: bool, read_only: bool) -> MiaoResult<()> {
    if !confirmed {
        return Err(MiaoError::InvalidArgs(
            "覆盖原图属于不可撤销操作，必须先完成二次确认（overwriteConfirmed=true）".into(),
        ));
    }
    if read_only {
        return Err(MiaoError::InvalidArgs("当前素材库处于只读模式，禁止覆盖原图".into()));
    }
    Ok(())
}

/// 执行批量素材格式转换。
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
        check_overwrite_guard(req.overwrite_confirmed, read_only)?;
    }

    let save_as_raw = req.output_path.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let save_as_trailing_sep = save_as_raw.is_some_and(|s| s.ends_with('/') || s.ends_with('\\'));
    let save_as_target = save_as_raw.map(PathBuf::from);
    if save_mode == SaveMode::SaveAs && save_as_target.is_none() {
        return Err(MiaoError::InvalidArgs("选择「另存为」时必须先选择目标文件或目标目录".into()));
    }

    let assets = pool::with_ro(db_path, |db| {
        Ok(req
            .asset_ids
            .iter()
            .filter_map(|aid| asset_detail::asset_detail(db.conn(), aid).ok().flatten())
            .collect::<Vec<_>>())
    })?;
    if assets.is_empty() {
        return Err(MiaoError::AssetNotFound("未找到待转换的素材记录".into()));
    }

    let suffix = req.filename_suffix.as_deref().map(str::trim).unwrap_or("");
    let total = assets.len();
    let disk_ext = output_disk_ext(target_fmt);
    let (mut used_targets, mut errors) = (HashSet::new(), Vec::new());

    // 预解析非冲突输出路径（顺序确保同名编号确定性）
    let mut jobs: Vec<(usize, String, String, ConvertSingleParams)> = Vec::with_capacity(total);
    for (idx, asset) in assets.iter().enumerate() {
        if asset.is_offline || asset.abs_path.trim().is_empty() {
            errors.push(ConvertBatchError {
                asset_id: asset.id.clone(),
                file_name: asset.file_name.clone(),
                error: "素材所在卷离线或原文件路径缺失".into(),
            });
            continue;
        }
        let src_path = PathBuf::from(&asset.abs_path);
        match resolve_target_path(
            &src_path,
            &asset.file_name,
            total,
            disk_ext,
            save_mode,
            save_as_target.as_deref(),
            save_as_trailing_sep,
            suffix,
            &mut used_targets,
        ) {
            Ok(target_path) => jobs.push((
                idx,
                asset.id.clone(),
                asset.file_name.clone(),
                ConvertSingleParams {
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
                    color_space: req.color_space.clone(),
                    strip_metadata: req.strip_metadata,
                    rotate_degrees: req.rotate_degrees,
                },
            )),
            Err(e) => errors.push(ConvertBatchError {
                asset_id: asset.id.clone(),
                file_name: asset.file_name.clone(),
                error: e.to_string(),
            }),
        }
    }

    // 受全局 512 MiB 像素字节预算与 min(物理核数, 4) 并发上限保护的批量转码执行器
    let worker_count = if jobs.len() <= 1 || save_mode == SaveMode::Overwrite {
        1
    } else {
        recommended_worker_threads().min(jobs.len())
    };
    let mut results: Vec<(usize, String, String, MiaoResult<ConvertSingleResult>)> =
        Vec::with_capacity(jobs.len());
    if worker_count <= 1 {
        for (idx, aid, fname, single) in jobs {
            let res = convert_single_image(&single, Some(db_path), read_only);
            results.push((idx, aid, fname, res));
        }
    } else {
        let next_idx = std::sync::atomic::AtomicUsize::new(0);
        let collected = parking_lot::Mutex::new(Vec::with_capacity(jobs.len()));
        std::thread::scope(|s| {
            for _ in 0..worker_count {
                s.spawn(|| loop {
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((orig_idx, aid, fname, single)) = jobs.get(i) else { break };
                    let res = convert_single_image(single, Some(db_path), read_only);
                    collected.lock().push((*orig_idx, aid.clone(), fname.clone(), res));
                });
            }
        });
        results = collected.into_inner();
        results.sort_by_key(|(idx, _, _, _)| *idx);
    }

    let (mut outputs, mut hdr_converted, mut total_bytes) = (Vec::new(), 0usize, 0usize);
    for (_, aid, fname, res) in results {
        match res {
            Ok(ok) => {
                hdr_converted += usize::from(ok.hdr_converted);
                total_bytes += ok.bytes;
                outputs.push(ok.output_path);
            }
            Err(err) => errors.push(ConvertBatchError {
                asset_id: aid,
                file_name: fname,
                error: err.to_string(),
            }),
        }
    }

    let (converted, failed) = (outputs.len(), errors.len());
    let fmt_upper = target_fmt.to_ascii_uppercase();
    let size_text = format_byte_size(total_bytes);
    let hdr_note = if hdr_converted > 0 { format!("，含 {hdr_converted} 张 HDR→SDR") } else { String::new() };
    let summary = if converted == 0 {
        let first = errors.first().map(|e| e.error.as_str()).unwrap_or("未知错误");
        format!("格式转换失败（{failed} 张失败）：{first}")
    } else if failed > 0 {
        format!("{}（{fmt_upper}）：成功 {converted} 张{hdr_note}，失败 {failed} 张，共 {size_text}", save_mode.label())
    } else {
        format!("{}（{fmt_upper}）：已转换 {converted} 张{hdr_note}，共 {size_text}", save_mode.label())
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
        check_overwrite_guard(params.overwrite_confirmed, read_only)?;
    }
    let target_fmt = normalize_output_format(&params.format)?;
    if params.output_path.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("outputPath 不能为空".into()));
    }
    if !params.overwrite_original && paths_refer_to_same_file(&params.src_path, &params.output_path) {
        return Err(MiaoError::InvalidArgs("非覆盖模式下输出路径不得与原图路径相同".into()));
    }
    if let Some(parent) = params.output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let tone_map_op = parse_tone_map(&params.tone_map)?;
    let target_cs = ExportColorSpace::parse(&params.color_space)?;
    let exposure_ev = params.exposure_ev.clamp(-4.0, 4.0);
    let rot_deg = params.rotate_degrees.rem_euclid(360);
    if rot_deg % 90 != 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "旋转角度仅支持 90° 倍数，实际 {}°",
            params.rotate_degrees
        )));
    }
    let bg_rgb = params
        .background_hex
        .as_deref()
        .and_then(parse_hex)
        .map(|(r, g, b)| [r, g, b])
        .unwrap_or([255, 255, 255]);

    // 64 KB 文件头预检防解压炸弹 + 全局 512 MiB 像素字节预算信号量护栏
    let src_ext = media_format::lower_ext(&params.src_path);
    let precheck = match precheck_image_header_64k(&params.src_path) {
        Ok(p) => Some(p),
        Err(err) => {
            if !src_ext.is_empty() && !crate::media::l3_host::codecs_for_decode(&src_ext, 0).is_empty() {
                None
            } else {
                return Err(err);
            }
        }
    };
    if let Some(ref p) = precheck {
        if p.is_progressive_jpeg_bomb() {
            return Err(MiaoError::DecodeFailed(format!(
                "已拦截超大 Progressive JPEG 解压炸弹（{}×{}），避免全量 DCT 缓冲 OOM",
                p.width, p.height
            )));
        }
    }
    let estimated_bytes = precheck.map_or(32 * 1024 * 1024, |p| p.estimated_decode_bytes);
    let _budget_permit = global_transcode_budget().acquire(estimated_bytes);

    let (w, h, encoded_bytes, hdr_converted, source_hdr_kind, tone_map_used) =
        if target_fmt == "ultrahdr" {
            encode_ultrahdr_export(&params.src_path, params, tone_map_op, exposure_ev, target_cs)?
        } else if let Some(fast) = precheck
            .map(|p| {
                try_zero_decode_fast_path(
                    &params.src_path,
                    p.format,
                    target_fmt,
                    target_cs,
                    params,
                    tone_map_op,
                    exposure_ev,
                    rot_deg,
                )
            })
            .transpose()?
            .flatten()
        {
            fast
        } else {
            let decoded_out = decode_source_for_export(
                &params.src_path,
                params.hdr_to_sdr,
                tone_map_op,
                exposure_ev,
                target_cs,
            )?;
            let export_buf = resize_and_rotate_export_buf(decoded_out.pixels, params.max_edge, rot_deg)?;
            let (ew, eh) = (export_buf.width, export_buf.height);
            let enc = encode_export_buffer(
                &export_buf,
                target_fmt,
                params.quality.clamp(1, 100),
                params.lossless,
                bg_rgb,
            )?;
            (ew, eh, enc, decoded_out.hdr_converted, decoded_out.source_hdr_kind, decoded_out.tone_map_used)
        };

    let file_hash = blake3::hash(&encoded_bytes).to_hex().to_string();
    let written_bytes = encoded_bytes.len();
    let overwrite_aid = params
        .overwrite_original
        .then(|| params.asset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .flatten();

    if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        precheck_overwrite_conflict(dbp, aid, &params.output_path)?;
    }
    write_part_atomic(&params.output_path, &encoded_bytes)?;

    let mut mutated_library = false;
    let same_file = paths_refer_to_same_file(&params.src_path, &params.output_path);
    if let (Some(aid), Some(dbp)) = (overwrite_aid, db_path) {
        let mtime_ms = file_mtime_ms(&params.output_path).unwrap_or_else(now_ms);
        sync_overwritten_asset_db(
            dbp,
            aid,
            &params.output_path,
            output_disk_ext(target_fmt),
            &file_hash,
            written_bytes as i64,
            w as i64,
            h as i64,
            mtime_ms,
            target_cs,
            target_fmt == "ultrahdr",
        )?;
        mutated_library = true;
    }

    let removed_original_path = (params.overwrite_original && !same_file && params.src_path.is_file())
        .then(|| fs::remove_file(&params.src_path).ok().map(|()| params.src_path.to_string_lossy().into_owned()))
        .flatten();

    Ok(ConvertSingleResult {
        output_path: params.output_path.to_string_lossy().into_owned(),
        width: w,
        height: h,
        bytes: written_bytes,
        format: target_fmt.to_string(),
        hdr_converted,
        source_hdr_kind,
        tone_map_used,
        overwritten: params.overwrite_original,
        removed_original_path,
        mutated_library,
    })
}

pub fn normalize_output_format(raw: &str) -> MiaoResult<&'static str> {
    match raw.trim().to_ascii_lowercase().trim_start_matches('.') {
        "webp" => Ok("webp"),
        "jpg" | "jpeg" => Ok("jpg"),
        "ultrahdr" | "uhdr" => Ok("ultrahdr"),
        "png" => Ok("png"),
        "bmp" => Ok("bmp"),
        "tiff" | "tif" => Ok("tiff"),
        "gif" => Ok("gif"),
        "avif" => Ok("avif"),
        "heic" | "heif" => Ok("heic"),
        "jxl" => Ok("jxl"),
        "ico" => Ok("ico"),
        other => Err(MiaoError::InvalidArgs(format!(
            "不支持的目标格式: {other}（内置支持 webp/jpg/ultrahdr/png/bmp/tiff/gif；安装对应 L3 编解码插件后额外支持 avif/heic/jxl/ico）"
        ))),
    }
}

fn output_disk_ext(target_fmt: &str) -> &str {
    if target_fmt == "ultrahdr" { "jpg" } else { target_fmt }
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

struct DecodeOutcome {
    pixels: ExportPixelBuffer,
    hdr_converted: bool,
    source_hdr_kind: String,
    tone_map_used: Option<String>,
}

type ExportResultTuple = (u32, u32, Vec<u8>, bool, String, Option<String>);

#[allow(clippy::too_many_arguments)]
fn try_zero_decode_fast_path(
    src_path: &Path,
    src_fmt: ImageFormat,
    target_fmt: &str,
    target_cs: ExportColorSpace,
    params: &ConvertSingleParams,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    rot_deg: i32,
) -> MiaoResult<Option<ExportResultTuple>> {
    // 0) L3 `libjxl` JPEG ⇄ JXL 无损逐字节可逆重打包快车道（15%–22% 体积缩减）
    if matches!(
        (src_fmt, target_fmt),
        (ImageFormat::Jpeg, "jxl") | (ImageFormat::Jxl, "jpg")
    ) && target_cs == ExportColorSpace::Srgb
        && params.max_edge == 0
        && rot_deg == 0
        && exposure_ev.abs() < 1e-4
        && (params.lossless || target_fmt == "jpg")
    {
        let bytes = fs::read(src_path)?;
        if let Some(Ok((repacked, _plugin_name))) = crate::media::l3_dispatch::try_transcode_lossless_via_l3(
            &bytes,
            src_fmt.ext(),
            target_fmt,
        ) {
            let (w, h) = if src_fmt == ImageFormat::Jpeg {
                decode::probe_fast_dimensions(ImageFormat::Jpeg, &bytes).unwrap_or((0, 0))
            } else {
                decode::probe_fast_dimensions(ImageFormat::Jpeg, &repacked).unwrap_or((0, 0))
            };
            return Ok(Some((w, h, repacked, false, "none".to_string(), Some("l3_jpeg_jxl_lossless".to_string()))));
        }
    }

    let same_fmt = matches!(
        (src_fmt, target_fmt),
        (ImageFormat::Jpeg, "jpg") | (ImageFormat::Png, "png") | (ImageFormat::WebP, "webp")
    );
    if !same_fmt || target_cs != ExportColorSpace::Srgb || params.max_edge != 0 || exposure_ev.abs() >= 1e-4 {
        return Ok(None);
    }
    let bytes = fs::read(src_path)?;
    // UltraHDR JPEG → SDR JPEG 且 EV == 0 + Auto：若主图已是 sRGB，零重编码直剥 Gain Map
    if src_fmt == ImageFormat::Jpeg && hdr::ultrahdr::probe_ultrahdr(&bytes).is_some() {
        if !(params.hdr_to_sdr && tone_map_op == ToneMapOperator::Auto && rot_deg == 0) {
            return Ok(None);
        }
        let primary = hdr::ultrahdr::extract_ultrahdr_primary_jpeg(&bytes).unwrap_or(&bytes);
        let (icc, _) = crate::color_core::extract_jpeg_icc_and_exif_adobe_rgb(primary);
        let is_srgb_base = icc.as_deref().is_none_or(crate::color_core::ColorCore::is_identity_srgb_icc);
        if is_srgb_base && decode::extract_exif_orientation(ImageFormat::Jpeg, primary) == 1 {
            let scrubbed = lossless_scrub_bytes(
                ImageFormat::Jpeg,
                primary,
                ScrubOptions { keep_icc: true, strip_hdr: true, strip_privacy: params.strip_metadata },
            )?;
            let (w, h) = decode::probe_fast_dimensions(ImageFormat::Jpeg, &scrubbed).unwrap_or((0, 0));
            return Ok(Some((
                w,
                h,
                scrubbed,
                true,
                "gain_map".to_string(),
                Some("sdr_base_lossless".to_string()),
            )));
        }
        return Ok(None);
    }

    // 常规同格式无损清洗/无损旋转（非 HDR、且源非广色域 ICC）
    let ext = media_format::lower_ext(src_path);
    if hdr::probe_hdr_metadata(src_fmt, &ext, &bytes).is_some_and(|m| m.kind.is_hdr()) {
        return Ok(None);
    }
    if !(params.strip_metadata || rot_deg != 0) {
        return Ok(None);
    }
    // 仅在质量接近无损意图（无显式重压缩降质）或请求无损旋转时走零解码快车道
    if target_fmt == "jpg" && rot_deg == 0 && params.quality < 95 {
        return Ok(None);
    }
    if target_fmt == "webp" && !params.lossless && rot_deg == 0 {
        return Ok(None);
    }
    let mut cur = bytes;
    if params.strip_metadata {
        cur = lossless_scrub_bytes(
            src_fmt,
            &cur,
            ScrubOptions { keep_icc: true, strip_hdr: true, strip_privacy: true },
        )?;
    }
    if rot_deg != 0 {
        cur = lossless_rotate_orientation(src_fmt, &cur, rot_deg)?;
    }
    let (w, h) = decode::probe_fast_dimensions(src_fmt, &cur).unwrap_or((0, 0));
    Ok(Some((w, h, cur, false, "none".to_string(), None)))
}

fn encode_ultrahdr_export(
    src_path: &Path,
    params: &ConvertSingleParams,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<ExportResultTuple> {
    if target_cs == ExportColorSpace::Cmyk {
        return Err(MiaoError::InvalidArgs("UltraHDR JPEG 仅支持 sRGB 或 Display P3 基图色域".into()));
    }
    let router = crate::media::Router::new(std::env::temp_dir().join("miaopic-uhdr-export"));
    let mut hdr_img = router.decode_hdr_preview(src_path, params.max_edge, false)?;
    if params.max_edge > 0 {
        hdr_img = hdr_img.resize_max_edge(params.max_edge)?;
    }
    let sdr_buf = hdr_to_sdr_export_pixels(&hdr_img, tone_map_op, exposure_ev, target_cs)?;
    let sdr_img = DecodedImage::new(sdr_buf.width, sdr_buf.height, sdr_buf.pixels)?;
    let icc = target_cs.icc_bytes();
    let encoded = hdr::ultrahdr_encode::encode_ultrahdr_jpeg(
        &hdr_img,
        &sdr_img,
        params.quality.clamp(1, 100),
        (!icc.is_empty()).then_some(icc.as_slice()),
        target_cs == ExportColorSpace::DisplayP3,
    )?;
    Ok((
        hdr_img.width,
        hdr_img.height,
        encoded,
        false,
        hdr_img.kind.as_db_str().to_string(),
        Some("ultrahdr_gainmap".to_string()),
    ))
}

fn outcome_from_hdr(
    hdr_img: HdrLinearImage,
    hdr_to_sdr: bool,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<DecodeOutcome> {
    let kind = hdr_img.kind;
    let apply_tm = hdr_to_sdr && kind.is_hdr();
    let pixels = hdr_to_sdr_export_pixels(
        &hdr_img,
        if apply_tm { tone_map_op } else { ToneMapOperator::LinearClamp },
        if apply_tm { exposure_ev } else { 0.0 },
        target_cs,
    )?;
    Ok(DecodeOutcome {
        pixels,
        hdr_converted: apply_tm,
        source_hdr_kind: kind.as_db_str().to_string(),
        tone_map_used: apply_tm.then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
    })
}

fn decode_source_for_export(
    src_path: &Path,
    hdr_to_sdr: bool,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<DecodeOutcome> {
    let probe = decode::read_probe(src_path)?;
    if probe.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let ext = media_format::lower_ext(src_path);
    let fmt = match media_format::detect_format(src_path, &probe) {
        Ok(f) => f,
        Err(detect_err) => {
            if !ext.is_empty() && !crate::media::l3_host::codecs_for_decode(&ext, 0).is_empty() {
                let bytes = fs::read(src_path)?;
                if let Some(Ok((decoded, _, _, icc))) = crate::media::l3_dispatch::try_decode_srgb8_with_icc(
                    ImageFormat::Png,
                    Some(&ext),
                    &bytes,
                    None,
                    tone_map_op,
                ) {
                    return Ok(DecodeOutcome {
                        pixels: convert_sdr_to_export_color_space(decoded, icc.as_deref(), target_cs)?,
                        hdr_converted: false,
                        source_hdr_kind: "none".to_string(),
                        tone_map_used: None,
                    });
                }
            }
            return Err(detect_err);
        }
    };

    if fmt == ImageFormat::PsdRgb8 {
        let psd_out = crate::media::psd::decode_file(src_path)
            .map_err(|e| MiaoError::DecodeFailed(format!("PSD 解码失败: {e}")))?;
        return Ok(DecodeOutcome {
            pixels: convert_sdr_to_export_color_space(psd_out.image, None, target_cs)?,
            hdr_converted: false,
            source_hdr_kind: "none".to_string(),
            tone_map_used: None,
        });
    }

    let bytes = fs::read(src_path)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);

    if hdr_to_sdr {
        if fmt == ImageFormat::Jpeg && hdr::ultrahdr::probe_ultrahdr(&bytes).is_some() {
            // Step 1：Gain Map HDR 且未调曝光（EV==0, Auto）时优先直出内嵌原生 SDR Base + ICC 归一化
            if exposure_ev.abs() < 1e-4 && tone_map_op == ToneMapOperator::Auto {
                let (base_raw, base_icc) = hdr::ultrahdr::decode_ultrahdr_sdr_base_with_icc(&bytes, true)?;
                let oriented = decode::apply_exif_orientation(
                    base_raw,
                    decode::extract_exif_orientation(ImageFormat::Jpeg, &bytes),
                );
                let pixels = convert_sdr_to_export_color_space(oriented, base_icc.as_deref(), target_cs)?;
                return Ok(DecodeOutcome {
                    pixels,
                    hdr_converted: true,
                    source_hdr_kind: "gain_map".to_string(),
                    tone_map_used: Some("sdr_base_extract".to_string()),
                });
            }
            if let Ok(Some(hdr_img)) = hdr::ultrahdr::decode_ultrahdr_linear_scaled(&bytes, 1.0, u32::MAX) {
                if hdr_img.kind.is_hdr() {
                    return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
                }
            }
        }
        if let Ok(Some(hdr_img)) = hdr::decode_hdr_linear_tier1(fmt, &bytes) {
            if hdr_img.kind.is_hdr() {
                return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
            }
        }
        if matches!(fmt, ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::CameraRaw)
            && (hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr()) || fmt == ImageFormat::CameraRaw)
        {
            let req_caps = if fmt == ImageFormat::CameraRaw {
                miaopic_codec_abi::caps::RAW_LINEAR_16BIT
            } else {
                0
            };
            if let Some(Ok(hdr_img)) = crate::media::l3_dispatch::try_decode_hdr_linear(&ext, &bytes, 0, req_caps) {
                return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
            }
        }
    }

    match decode::decode_raw_with_icc(fmt, &bytes, crate::media::thumb_policy::ThumbTier::Quality, None) {
        Ok((decoded, _, _, icc)) => Ok(DecodeOutcome {
            pixels: convert_sdr_to_export_color_space(decoded, icc.as_deref(), target_cs)?,
            hdr_converted: false,
            source_hdr_kind: hdr_meta.map(|m| m.kind.as_db_str().to_string()).unwrap_or_else(|| "none".into()),
            tone_map_used: None,
        }),
        Err(tier1_err) => Err(MiaoError::DecodeFailed(format!(
            "解码失败（若为 AVIF/HEIC/JXL/RAW 请先安装对应 L3 原生编解码插件）: {tier1_err}"
        ))),
    }
}

fn resize_and_rotate_export_buf(
    buf: ExportPixelBuffer,
    max_edge: u32,
    rot_deg: i32,
) -> MiaoResult<ExportPixelBuffer> {
    let mut img = DecodedImage::new(buf.width, buf.height, buf.pixels)?;
    if max_edge > 0 {
        img = resize::fit_and_resize(img, max_edge)?;
    }
    if rot_deg != 0 {
        let orient = match rot_deg {
            90 => 6,
            180 => 3,
            270 => 8,
            _ => 1,
        };
        img = decode::apply_exif_orientation(img, orient);
    }
    Ok(ExportPixelBuffer {
        width: img.width,
        height: img.height,
        color_space: buf.color_space,
        pixels: img.rgba,
    })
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

fn encode_export_buffer(
    buf: &ExportPixelBuffer,
    fmt: &str,
    quality: u8,
    lossless: bool,
    bg_rgb: [u8; 3],
) -> MiaoResult<Vec<u8>> {
    let (w, h, pixels, cs) = (buf.width, buf.height, buf.pixels.as_slice(), buf.color_space);
    if cs == ExportColorSpace::Cmyk && !matches!(fmt, "jpg" | "tiff") {
        return Err(MiaoError::InvalidArgs(format!(
            "导出 CMYK 色域仅支持 JPEG (.jpg) 与 TIFF (.tiff)，当前目标格式为 .{fmt}"
        )));
    }
    let mut out = Vec::new();
    match fmt {
        "png" => return encode_clean_png(pixels, w, h, cs),
        "jpg" => {
            if cs != ExportColorSpace::Cmyk {
                let icc = cs.icc_bytes();
                let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
                if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                    pixels, w, h, "jpg", quality, lossless, icc_opt,
                ) {
                    return Ok(l3_bytes);
                }
            }
            return encode_clean_jpeg(pixels, w, h, quality, bg_rgb, cs);
        }
        "webp" => {
            let icc = cs.icc_bytes();
            let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
            if !lossless {
                if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                    pixels, w, h, "webp", quality, false, icc_opt,
                ) {
                    return Ok(if cs == ExportColorSpace::DisplayP3 {
                        inject_webp_icc(&l3_bytes, &icc, w, h)
                    } else {
                        l3_bytes
                    });
                }
            }
            let enc = webp::Encoder::from_rgba(pixels, w, h);
            let raw = if lossless {
                enc.encode_lossless().to_vec()
            } else {
                enc.encode(f32::from(quality)).to_vec()
            };
            return Ok(if cs == ExportColorSpace::DisplayP3 {
                inject_webp_icc(&raw, &icc, w, h)
            } else {
                raw
            });
        }
        "bmp" => {
            let rgb = flatten_rgba_to_rgb(pixels, w, h, bg_rgb);
            image::codecs::bmp::BmpEncoder::new(&mut out)
                .encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("BMP 编码失败: {e}")))?;
        }
        "tiff" => return encode_clean_tiff(pixels, w, h, cs),
        "gif" => image::codecs::gif::GifEncoder::new(&mut out)
            .encode(pixels, w, h, ColorType::Rgba8.into())
            .map_err(|e| MiaoError::DecodeFailed(format!("GIF 编码失败: {e}")))?,
        "avif" | "heic" | "jxl" | "ico" => {
            let icc = cs.icc_bytes();
            let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
            if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                pixels, w, h, fmt, quality, lossless, icc_opt,
            ) {
                return Ok(l3_bytes);
            }
            return Err(MiaoError::UnsupportedFormat(format!(
                "输出 .{fmt} 格式需要安装对应 L3 原生编解码插件（codecs-l3）"
            )));
        }
        other => return Err(MiaoError::UnsupportedFormat(format!("不支持的导出格式: {other}"))),
    }
    Ok(out)
}

fn sanitize_filename_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect();
    cleaned.trim().trim_end_matches(['.', ' ']).trim().to_string()
}

fn extract_original_stem(display_file_name: &str, fallback_src: &Path) -> String {
    let trimmed = display_file_name.trim();
    if !trimmed.is_empty() {
        let candidate = match trimmed.rfind('.') {
            Some(dot) if dot > 0 => &trimmed[..dot],
            _ => trimmed,
        };
        let safe = sanitize_filename_stem(candidate);
        if !safe.is_empty() {
            return safe;
        }
    }
    fallback_src
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_filename_stem)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "image".to_string())
}

fn is_known_image_ext(ext: &str) -> bool {
    let e = ext.to_ascii_lowercase();
    e == "ico" || media_format::format_from_ext(&e).is_some() || media_format::is_tier2_ext(&e)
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
        SaveMode::Overwrite => src_dir.join(format!("{disk_stem}.{target_fmt}")),
        SaveMode::SameDir => {
            let direct = src_dir.join(format!("{original_stem}.{target_fmt}"));
            let k = normalize_path_key(&direct);
            if !direct.exists() && k != normalize_path_key(src) && !used_targets.contains(&k) {
                direct
            } else {
                pick_non_colliding_path(src_dir, &original_stem, suffix, target_fmt, used_targets)
            }
        }
        SaveMode::SaveAs => {
            let chosen = save_as_target.ok_or_else(|| MiaoError::InvalidArgs("未提供另存为目标路径".into()))?;
            let chosen_ext = media_format::lower_ext(chosen);
            if total == 1 && !chosen.is_dir() && !save_as_trailing_sep {
                if !chosen_ext.is_empty() && is_known_image_ext(&chosen_ext) {
                    let norm = match chosen_ext.as_str() {
                        "jpeg" => "jpg",
                        "tif" => "tiff",
                        "heif" => "heic",
                        other => other,
                    };
                    if norm == target_fmt { chosen.to_path_buf() } else { chosen.with_extension(target_fmt) }
                } else {
                    let mut os = chosen.as_os_str().to_os_string();
                    os.push(".");
                    os.push(target_fmt);
                    PathBuf::from(os)
                }
            } else {
                let target_dir = if chosen.is_dir() || save_as_trailing_sep || !is_known_image_ext(&chosen_ext) {
                    chosen
                } else {
                    chosen.parent().unwrap_or(chosen)
                };
                let direct = target_dir.join(format!("{original_stem}.{target_fmt}"));
                if !direct.exists() && !used_targets.contains(&normalize_path_key(&direct)) {
                    direct
                } else {
                    pick_non_colliding_path(target_dir, &original_stem, "", target_fmt, used_targets)
                }
            }
        }
    };
    used_targets.insert(normalize_path_key(&path));
    Ok(path)
}

fn pick_non_colliding_path(
    dir: &Path,
    stem: &str,
    suffix: &str,
    ext: &str,
    used_targets: &HashSet<String>,
) -> PathBuf {
    let available = |p: &Path| !p.exists() && !used_targets.contains(&normalize_path_key(p));
    if !suffix.is_empty() {
        let first = dir.join(format!("{stem}{suffix}.{ext}"));
        if available(&first) {
            return first;
        }
    }
    for n in 2..=9999 {
        let cand = dir.join(format!("{stem}{suffix}_{n}.{ext}"));
        if available(&cand) {
            return cand;
        }
    }
    dir.join(format!("{stem}_out.{ext}"))
}

pub(crate) fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    cfg!(windows) && normalize_path_key(a) == normalize_path_key(b)
}

fn file_mtime_ms(path: &Path) -> Option<i64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

fn compute_rel_path(root_path: &str, abs_path: &Path) -> Option<String> {
    if let Ok(rel) = abs_path.strip_prefix(Path::new(root_path)) {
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
            && norm_abs.is_char_boundary(norm_root.len())
            && norm_abs[..norm_root.len()].eq_ignore_ascii_case(norm_root)
            && norm_abs.as_bytes().get(norm_root.len()) == Some(&b'/')
        {
            return Some(norm_abs[norm_root.len() + 1..].to_string());
        }
    } else if let Some(trimmed) = norm_abs.strip_prefix(norm_root).and_then(|r| r.strip_prefix('/')) {
        return Some(trimmed.to_string());
    }
    None
}

fn precheck_overwrite_conflict(db_path: &Path, asset_id: &str, out_path: &Path) -> MiaoResult<()> {
    pool::with_ro(db_path, |db| {
        let row: Option<(String, String)> = db
            .conn()
            .query_row(
                "SELECT a.root_id, r.root_path FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let Some((root_id, root_path)) = row else { return Ok(()) };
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
                return Err(MiaoError::InvalidArgs(format!(
                    "目标路径 {new_rel} 在素材库中已存在其他素材，已中止覆盖以防冲突"
                )));
            }
        }
        Ok(())
    })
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
    target_cs: ExportColorSpace,
    is_ultrahdr: bool,
) -> MiaoResult<()> {
    pool::with_rw(db_path, |db| {
        let row: Option<(String, String, String)> = db
            .conn()
            .query_row(
                "SELECT a.rel_path, r.root_path, a.file_name FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
                [asset_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();
        let Some((old_rel, root_path, old_file_name)) = row else { return Ok(()) };
        let new_rel = compute_rel_path(&root_path, out_path).unwrap_or(old_rel);
        let file_name = format!("{}.{target_fmt}", extract_original_stem(&old_file_name, out_path));
        let aspect_ratio = if height > 0 { width as f64 / height as f64 } else { 1.0 };
        let color_mode = if is_ultrahdr {
            "HDR"
        } else if target_cs == ExportColorSpace::Cmyk {
            "CMYK"
        } else {
            "RGB"
        };
        let icc_label = target_cs.as_db_label();
        let hdr_type = if is_ultrahdr { "gain_map" } else { "none" };
        let bit_depth: i64 = if is_ultrahdr { 10 } else { 8 };

        db.conn_mut().execute(
            "UPDATE assets
             SET rel_path = ?1, file_name = ?2, ext = ?3, file_size = ?4, file_hash = ?5,
                 natural_width = ?6, natural_height = ?7, aspect_ratio = ?8,
                 color_mode = ?9, bit_depth = ?10, icc_profile = ?11, hdr_type = ?12,
                 mtime_ms = ?13, updated_at = ?14
             WHERE id = ?15",
            params![
                new_rel, file_name, target_fmt, file_size, file_hash, width, height, aspect_ratio,
                color_mode, bit_depth, icc_label, hdr_type, mtime_ms, now_ms(), asset_id
            ],
        )?;
        Ok(())
    })
}

fn format_byte_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.2} MB", b / (1024.0 * 1024.0))
    } else if b >= 1024.0 {
        format!("{:.1} KB", b / 1024.0)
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

        let mut used = HashSet::new();
        let same = resolve_target_path(&src, display_name, 1, "webp", SaveMode::SameDir, None, false, "", &mut used).unwrap();
        assert_eq!(same.file_name().and_then(|n| n.to_str()), Some("角色原画_v1.2.webp"));

        let mut used2 = HashSet::new();
        let to_dir = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&export_dir), false, "", &mut used2).unwrap();
        assert_eq!(to_dir.file_name().and_then(|n| n.to_str()), Some("角色原画_v1.2.jpg"));

        let custom_no_ext = export_dir.join("自定义封面 v2.0");
        let mut used3 = HashSet::new();
        let out_custom = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&custom_no_ext), false, "", &mut used3).unwrap();
        assert_eq!(out_custom.file_name().and_then(|n| n.to_str()), Some("自定义封面 v2.0.jpg"));

        let custom_with_ext = export_dir.join("我的作品.jpg");
        let mut used4 = HashSet::new();
        let out_exact = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::SaveAs, Some(&custom_with_ext), false, "", &mut used4).unwrap();
        assert_eq!(out_exact.file_name().and_then(|n| n.to_str()), Some("我的作品.jpg"));

        let mut used5 = HashSet::new();
        let out_ow = resolve_target_path(&src, display_name, 1, "jpg", SaveMode::Overwrite, None, false, "", &mut used5).unwrap();
        assert_eq!(out_ow.file_name().and_then(|n| n.to_str()), Some("01877e0215419b01.jpg"));
    }

    #[test]
    fn sanitize_illegal_chars_in_original_stem() {
        let fb = Path::new("fallback.png");
        assert_eq!(extract_original_stem("概念图:01/草稿?.png", fb), "概念图_01_草稿_");
        assert_eq!(extract_original_stem("   ", fb), "fallback");
    }
}
