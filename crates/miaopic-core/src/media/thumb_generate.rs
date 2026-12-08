//! 缩略图与质量档静止 LOD 的单图解码、降采样、WebP 编码与预乘 Alpha 构造。
//!
//! 职责单一：在 3 个取消检查点（出队 / 解码前 / 缩放前）内完成纯图像处理，
//! 与 `thumb_engine.rs` 的 SQLite / 内存 LRU / 懒升级调度解耦（红线 8：单文件 ≤ 400 行）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash_file, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::{self, ToneMapOperator};
use super::magick::{self, DEFAULT_TIMEOUT_SECS};
use super::resize;
use super::thumb_lru::CachedThumbPixels;
use super::thumb_policy::{
    is_basic_raster, plan_thumb_geometry, should_skip_disk_thumb, DisplayTier, ThumbGeometryPlan,
    ThumbTier,
};

/// 单图缩略图生成结果。
pub(crate) struct GeneratedThumb {
    pub pixels: Arc<CachedThumbPixels>,
    /// 若为 `Some`，表示生成并落盘了磁盘 WebP 缩略图，需要写入 SQLite `thumb_cache`
    pub persisted_bytes: Option<u64>,
    /// 新编码生成的 WebP 字节（供 `ThumbEngine` 在低优后台异步回传至 NAS L2.5，不阻塞视口首帧）
    pub webp_bytes: Option<Vec<u8>>,
    pub disk_width: u32,
    pub disk_height: u32,
}

#[inline]
pub(crate) fn check_cancelled(cancel: &AtomicBool) -> MiaoResult<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(MiaoError::Cancelled("缩略图解码任务已取消".into()))
    } else {
        Ok(())
    }
}

/// 生成或直通读取缩略图（完整覆盖 3 处取消检查点、直通跳过、极端长宽比防糊、双档位 WebP 编码与预乘 Alpha）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_thumb_pixels(
    source: &Path,
    cache: &CacheStore,
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    cancel: &AtomicBool,
) -> MiaoResult<GeneratedThumb> {
    // 检查点 1：出队 / 读盘前
    check_cancelled(cancel)?;

    // 64 KB 流式算哈希 + 魔数探针：命中磁盘桶缓存或走 Tier 2 ImageMagick 时零整文件加载（百 MB PSD/PSB/PDF 峰值仅 64 KB）
    let (source_hash, file_size, probe_buf) = content_hash_file(source, format::MAGIC_PROBE_LEN)?;
    if file_size == 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "源文件为空：{}",
            source.display()
        )));
    }
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let probe = probe_buf.as_slice();

    // 检查点 2：解码前
    check_cancelled(cancel)?;

    // 复用同内容哈希的磁盘桶缓存（置于 Tier 2 早退之前，使 .psb/.ai/.pdf 等专业格式也能零成本复用本地桶缓存）
    if !overwrite_existing {
        if let Some(existing_webp) = cache.read_bucket_thumb(bucket, &source_hash) {
            let cache_path = cache.bucket_thumb_path(bucket, &source_hash)?;
            check_cancelled(cancel)?;
            if let Ok(decoded_webp) = decode::decode_webp_fast(&existing_webp) {
                let (disk_w, disk_h) = (decoded_webp.width, decoded_webp.height);
                let display_img = downscale_if_requested(decoded_webp, requested_edge, tier)?;
                let pixels = pack_premultiplied(
                    display_img,
                    disk_w,
                    disk_h,
                    8,
                    "RGB".to_string(),
                    source_hash,
                    cache_path,
                    bucket,
                    tier,
                    false,
                    file_mtime_ns,
                )?;
                let byte_len = existing_webp.len() as u64;
                return Ok(GeneratedThumb {
                    pixels,
                    persisted_bytes: Some(byte_len),
                    webp_bytes: Some(existing_webp),
                    disk_width: disk_w,
                    disk_height: disk_h,
                });
            }
        }
    }

    let fmt = match format::detect_format(source, probe) {
        Ok(f) => f,
        Err(detect_err) => {
            if format::is_tier2_ext(&ext) {
                return generate_via_tier2(
                    source,
                    &ext,
                    cache,
                    &source_hash,
                    bucket,
                    tier,
                    requested_edge,
                    file_mtime_ns,
                    cancel,
                );
            }
            return Err(detect_err);
        }
    };

    // PSD 真流式解码快路径：直接传 BufReader<File> 给 psd::decode_reader，seek 跳过 80%~95% 图层区，
    // 百 MB 电商多图层 PSD 峰值内存直降 300~500 MB（零整文件 Vec<u8> 分配）。
    if fmt == ImageFormat::PsdRgb8 {
        check_cancelled(cancel)?;
        let psd_out = match super::psd::decode_file(source) {
            Ok(out) => out,
            Err(tier1_err) => {
                if magick::current_sidecar().is_some() {
                    return generate_via_tier2(
                        source,
                        &ext,
                        cache,
                        &source_hash,
                        bucket,
                        tier,
                        requested_edge,
                        file_mtime_ns,
                        cancel,
                    );
                }
                return Err(tier1_err);
            }
        };
        check_cancelled(cancel)?;
        let (nat_w, nat_h) = (psd_out.info.width, psd_out.info.height);
        let color_mode = psd_out.info.color_mode.to_string();
        let bit_depth = psd_out.info.bit_depth as u8;
        let plan = plan_thumb_geometry(psd_out.image.width, psd_out.image.height, bucket, tier);
        let resized = resize::resize_for_thumb_owned(psd_out.image, &plan, tier)?;

        let (disk_w, disk_h) = (resized.width, resized.height);
        let webp_bytes = resize::encode_webp_with_config(&resized, tier.webp_config());
        let byte_len = webp_bytes.len() as u64;
        let cache_path =
            cache.write_bucket_thumb(bucket, &source_hash, &webp_bytes, overwrite_existing)?;
        let display_img = downscale_if_requested(resized, requested_edge, tier)?;
        let pixels = pack_premultiplied(
            display_img,
            nat_w,
            nat_h,
            bit_depth,
            color_mode,
            source_hash,
            cache_path,
            bucket,
            tier,
            plan.is_cropped,
            file_mtime_ns,
        )?;
        return Ok(GeneratedThumb {
            pixels,
            persisted_bytes: Some(byte_len),
            webp_bytes: Some(webp_bytes),
            disk_width: disk_w,
            disk_height: disk_h,
        });
    }

    // 确认走非 PSD Tier 1 进程内解码后才读入源文件字节
    check_cancelled(cancel)?;
    let bytes = std::fs::read(source)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed(format!(
            "源文件为空：{}",
            source.display()
        )));
    }

    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
    let is_hdr = hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr());

    // 直通跳过规则（§2.1）：基础位图小图且 < 512KB 且非 HDR，不生成磁盘 WebP 缩略图
    if is_basic_raster(fmt) && !is_hdr {
        if let Some((pw, ph)) = decode::probe_fast_dimensions(fmt, &bytes) {
            if should_skip_disk_thumb(fmt, pw, ph, file_size, false, display_tier) {
                check_cancelled(cancel)?;
                let (mut img, nat_w, nat_h) = decode::decode_for_tier(fmt, &bytes, tier, None)?;
                check_cancelled(cancel)?;
                img = downscale_if_requested(img, requested_edge, tier)?;
                let pixels = pack_premultiplied(
                    img,
                    nat_w,
                    nat_h,
                    8,
                    "RGB".to_string(),
                    source_hash,
                    source.to_path_buf(),
                    bucket,
                    tier,
                    false,
                    file_mtime_ns,
                )?;
                return Ok(GeneratedThumb {
                    pixels,
                    persisted_bytes: None,
                    webp_bytes: None,
                    disk_width: nat_w,
                    disk_height: nat_h,
                });
            }
        }
    }

    // Tier 1 解码（先解码原图、立刻提取色域/位深并释放原始字节，缩放到目标桶后再做 ICC 色彩管理，速度提升 30×+ 且大幅降低峰值堆内存）
    let svg_hint = if fmt.is_vector() { Some(bucket) } else { None };
    let (decoded, nat_w, nat_h, deferred_icc) = match decode::decode_raw_with_icc(fmt, &bytes, tier, svg_hint) {
        Ok(res) => res,
        Err(tier1_err) => {
            if magick::current_sidecar().is_some() {
                if is_hdr {
                    if let Ok(res) = generate_hdr_via_tier2(
                        source,
                        fmt,
                        &ext,
                        &bytes,
                        cache,
                        &source_hash,
                        bucket,
                        tier,
                        requested_edge,
                        file_mtime_ns,
                        cancel,
                    ) {
                        return Ok(res);
                    }
                }
                return generate_via_tier2(
                    source,
                    &ext,
                    cache,
                    &source_hash,
                    bucket,
                    tier,
                    requested_edge,
                    file_mtime_ns,
                    cancel,
                );
            }
            return Err(tier1_err);
        }
    };

    let (color_mode, bit_depth) = detect_color_and_depth(fmt, &bytes, hdr_meta.as_ref());
    // 尽早释放整文件原始字节缓冲（大 PNG/PSD/RAW 可达数十 MB），避免与缩放/编码缓冲叠加
    drop(bytes);

    // 检查点 3：缩放与 WebP 编码前
    check_cancelled(cancel)?;

    let plan = plan_thumb_geometry(decoded.width, decoded.height, bucket, tier);
    // 交出所有权，在含透明通道时原地 premultiply，消除一次全尺寸缓冲克隆并立刻释放全分辨率原图
    let mut resized = resize::resize_for_thumb_owned(decoded, &plan, tier)?;

    if tier.is_quality() {
        if let Some(icc_bytes) = deferred_icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut resized.rgba, &icc_bytes);
        }
    }

    let (disk_w, disk_h) = (resized.width, resized.height);

    let webp_bytes = resize::encode_webp_with_config(&resized, tier.webp_config());
    let byte_len = webp_bytes.len() as u64;
    let cache_path = cache.write_bucket_thumb(bucket, &source_hash, &webp_bytes, overwrite_existing)?;

    let display_img = downscale_if_requested(resized, requested_edge, tier)?;
    let pixels = pack_premultiplied(
        display_img,
        nat_w,
        nat_h,
        bit_depth,
        color_mode,
        source_hash,
        cache_path,
        bucket,
        tier,
        plan.is_cropped,
        file_mtime_ns,
    )?;

    Ok(GeneratedThumb {
        pixels,
        persisted_bytes: Some(byte_len),
        webp_bytes: Some(webp_bytes),
        disk_width: disk_w,
        disk_height: disk_h,
    })
}

/// 质量档静止原图 LOD 降采样（§4.3：零污染磁盘缩略图，仅进内存 LRU；PSD 走真流式 seek，支持 Tier 2 ImageMagick 回退）。
pub(crate) fn generate_lod_pixels(
    source: &Path,
    lod_max_edge: u32,
    bucket: u32,
    file_mtime_ns: i64,
    cancel: &AtomicBool,
) -> MiaoResult<Arc<CachedThumbPixels>> {
    check_cancelled(cancel)?;
    let (source_hash, file_size, probe_buf) = content_hash_file(source, format::MAGIC_PROBE_LEN)?;
    if file_size == 0 {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let probe = probe_buf.as_slice();
    let safe_lod = lod_max_edge.clamp(512, 2560);

    let fmt_opt = format::detect_format(source, probe).ok();

    // PSD 走真流式 BufReader<File> 解码（seek 跳过 80%~95% 图层区，零整文件读入）
    if fmt_opt == Some(ImageFormat::PsdRgb8) {
        check_cancelled(cancel)?;
        let (decoded, nat_w, nat_h, color_mode, bit_depth) = match super::psd::decode_file(source) {
            Ok(psd_out) => (
                psd_out.image,
                psd_out.info.width,
                psd_out.info.height,
                psd_out.info.color_mode.to_string(),
                psd_out.info.bit_depth as u8,
            ),
            Err(tier1_err) => {
                let Some(sidecar) = magick::current_sidecar() else {
                    return Err(tier1_err);
                };
                check_cancelled(cancel)?;
                let hdr_img = super::router_hdr::decode_tier2_pfm_image_cancellable(
                    &sidecar,
                    source,
                    ImageFormat::PsdRgb8,
                    &ext,
                    probe,
                    safe_lod,
                    false,
                    Some(cancel),
                )?;
                let sdr = hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)?;
                let cm = if hdr_img.kind.is_hdr() {
                    "HDR".to_string()
                } else {
                    "RGB".to_string()
                };
                (sdr, hdr_img.width, hdr_img.height, cm, hdr_img.bit_depth)
            }
        };
        check_cancelled(cancel)?;
        let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, safe_lod);
        let plan = ThumbGeometryPlan {
            target_w: tw,
            target_h: th,
            crop_src: None,
            is_cropped: false,
        };
        let resized = resize::resize_for_thumb_owned(decoded, &plan, ThumbTier::Quality)?;
        return pack_premultiplied(
            resized,
            nat_w,
            nat_h,
            bit_depth,
            color_mode,
            source_hash,
            source.to_path_buf(),
            bucket,
            ThumbTier::Quality,
            false,
            file_mtime_ns,
        );
    }

    // 纯 Tier 2 专业格式（.psb/.ai/.pdf 等）也无需把百 MB 原文件读进 Vec<u8>
    if fmt_opt.is_none() {
        let Some(sidecar) = magick::current_sidecar() else {
            return Err(MiaoError::UnsupportedFormat(format!(
                "格式 .{ext} 需通过 Tier 2 ImageMagick 解码"
            )));
        };
        check_cancelled(cancel)?;
        let hdr_img = super::router_hdr::decode_tier2_pfm_image_cancellable(
            &sidecar,
            source,
            ImageFormat::Tiff,
            &ext,
            probe,
            safe_lod,
            false,
            Some(cancel),
        )?;
        let sdr = hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)?;
        let (tw, th) = resize::fit_dimensions(sdr.width, sdr.height, safe_lod);
        let plan = ThumbGeometryPlan {
            target_w: tw,
            target_h: th,
            crop_src: None,
            is_cropped: false,
        };
        let resized = resize::resize_for_thumb(&sdr, &plan, ThumbTier::Quality)?;
        let cm = if hdr_img.kind.is_hdr() {
            "HDR".to_string()
        } else {
            "RGB".to_string()
        };
        return pack_premultiplied(
            resized,
            hdr_img.width,
            hdr_img.height,
            hdr_img.bit_depth,
            cm,
            source_hash,
            source.to_path_buf(),
            bucket,
            ThumbTier::Quality,
            false,
            file_mtime_ns,
        );
    }

    let bytes = std::fs::read(source)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let hdr_meta = fmt_opt.and_then(|f| hdr::probe_hdr_metadata(f, &ext, &bytes));

    check_cancelled(cancel)?;
    let tier1_res = match fmt_opt {
        Some(fmt) => {
            let svg_hint = if fmt.is_vector() { Some(safe_lod) } else { None };
            decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, svg_hint)
        }
        None => Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{ext} 需通过 Tier 2 ImageMagick 解码"
        ))),
    };

    let (decoded, nat_w, nat_h, color_mode, bit_depth, deferred_icc) = match tier1_res {
        Ok((dec, nw, nh, icc)) => {
            let (cm, bd) = fmt_opt
                .map(|f| detect_color_and_depth(f, &bytes, hdr_meta.as_ref()))
                .unwrap_or_else(|| ("RGB".to_string(), 8));
            (dec, nw, nh, cm, bd, icc)
        }
        Err(tier1_err) => {
            let Some(sidecar) = magick::current_sidecar() else {
                return Err(tier1_err);
            };
            check_cancelled(cancel)?;
            let is_raw = fmt_opt == Some(ImageFormat::CameraRaw);
            let hdr_img = super::router_hdr::decode_tier2_pfm_image_cancellable(
                &sidecar,
                source,
                fmt_opt.unwrap_or(ImageFormat::Tiff),
                &ext,
                &bytes,
                safe_lod,
                is_raw,
                Some(cancel),
            )?;
            let sdr = hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)?;
            let cm = if hdr_img.kind.is_hdr() {
                "HDR".to_string()
            } else {
                "RGB".to_string()
            };
            (sdr, hdr_img.width, hdr_img.height, cm, hdr_img.bit_depth, None)
        }
    };
    drop(bytes);

    check_cancelled(cancel)?;
    let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, safe_lod);
    let plan = ThumbGeometryPlan {
        target_w: tw,
        target_h: th,
        crop_src: None,
        is_cropped: false,
    };
    let mut resized = resize::resize_for_thumb_owned(decoded, &plan, ThumbTier::Quality)?;
    if let Some(icc_bytes) = deferred_icc {
        decode::apply_rgb_icc_to_srgb_rgba8(&mut resized.rgba, &icc_bytes);
    }

    pack_premultiplied(
        resized,
        nat_w,
        nat_h,
        bit_depth,
        color_mode,
        source_hash,
        source.to_path_buf(),
        bucket,
        ThumbTier::Quality,
        false,
        file_mtime_ns,
    )
}

/// 将已缓存的 WebP 字节解码并可选缩放到 `requested_edge`，转换为预乘 Alpha 缓存结构。
#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_cached_webp_to_pixels(
    webp_bytes: &[u8],
    cache_path: PathBuf,
    source_hash: String,
    bucket: u32,
    tier: ThumbTier,
    is_cropped: bool,
    requested_edge: u32,
    file_mtime_ns: i64,
    cancel: &AtomicBool,
) -> MiaoResult<Arc<CachedThumbPixels>> {
    check_cancelled(cancel)?;
    let decoded = decode::decode_webp_fast(webp_bytes)?;
    let (w, h) = (decoded.width, decoded.height);
    check_cancelled(cancel)?;
    let display_img = downscale_if_requested(decoded, requested_edge, tier)?;
    pack_premultiplied(
        display_img,
        w,
        h,
        8,
        "RGB".to_string(),
        source_hash,
        cache_path,
        bucket,
        tier,
        is_cropped,
        file_mtime_ns,
    )
}

#[allow(clippy::too_many_arguments)]
fn generate_via_tier2(
    source: &Path,
    ext: &str,
    cache: &CacheStore,
    source_hash: &str,
    bucket: u32,
    tier: ThumbTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    cancel: &AtomicBool,
) -> MiaoResult<GeneratedThumb> {
    let Some(sidecar) = magick::current_sidecar() else {
        return Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{ext} 需要「全格式增强插件」(ImageMagick) 才能预览"
        )));
    };
    check_cancelled(cancel)?;
    let target_path = cache.bucket_thumb_path(bucket, source_hash)?;
    let meta = sidecar.generate_webp_blocking_cancellable(
        source,
        ext,
        &target_path,
        bucket,
        DEFAULT_TIMEOUT_SECS,
        Some(cancel),
    )?;
    check_cancelled(cancel)?;
    let webp_bytes = std::fs::read(&target_path)?;
    let decoded = decode::decode_webp_fast(&webp_bytes)?;
    let (disk_w, disk_h) = (decoded.width, decoded.height);
    let display_img = downscale_if_requested(decoded, requested_edge, tier)?;
    let pixels = pack_premultiplied(
        display_img,
        meta.natural_width,
        meta.natural_height,
        meta.bit_depth,
        meta.color_mode,
        source_hash.to_string(),
        target_path,
        bucket,
        tier,
        false,
        file_mtime_ns,
    )?;
    let byte_len = webp_bytes.len() as u64;
    Ok(GeneratedThumb {
        pixels,
        persisted_bytes: Some(byte_len),
        webp_bytes: Some(webp_bytes),
        disk_width: disk_w,
        disk_height: disk_h,
    })
}

#[allow(clippy::too_many_arguments)]
fn generate_hdr_via_tier2(
    source: &Path,
    fmt: ImageFormat,
    ext: &str,
    bytes: &[u8],
    cache: &CacheStore,
    source_hash: &str,
    bucket: u32,
    tier: ThumbTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    cancel: &AtomicBool,
) -> MiaoResult<GeneratedThumb> {
    let Some(sidecar) = magick::current_sidecar() else {
        return Err(MiaoError::UnsupportedFormat("ImageMagick 未就绪".into()));
    };
    check_cancelled(cancel)?;
    let hdr_img = super::router_hdr::decode_tier2_pfm_image_cancellable(
        &sidecar,
        source,
        fmt,
        ext,
        bytes,
        bucket,
        fmt == ImageFormat::CameraRaw,
        Some(cancel),
    )?;
    check_cancelled(cancel)?;
    let op = if tier.is_quality() {
        ToneMapOperator::Auto
    } else {
        ToneMapOperator::FastReinhard
    };
    let sdr = hdr_img.to_srgb_rgba8(op, 0.0)?;
    let plan = plan_thumb_geometry(sdr.width, sdr.height, bucket, tier);
    let resized = resize::resize_for_thumb(&sdr, &plan, tier)?;
    let (disk_w, disk_h) = (resized.width, resized.height);
    let webp_bytes = resize::encode_webp_with_config(&resized, tier.webp_config());
    let byte_len = webp_bytes.len() as u64;
    let cache_path = cache.write_bucket_thumb(bucket, source_hash, &webp_bytes, true)?;

    let display_img = downscale_if_requested(resized, requested_edge, tier)?;
    let pixels = pack_premultiplied(
        display_img,
        hdr_img.width,
        hdr_img.height,
        hdr_img.bit_depth,
        if hdr_img.kind.is_hdr() {
            "HDR".to_string()
        } else {
            "RGB".to_string()
        },
        source_hash.to_string(),
        cache_path,
        bucket,
        tier,
        plan.is_cropped,
        file_mtime_ns,
    )?;
    Ok(GeneratedThumb {
        pixels,
        persisted_bytes: Some(byte_len),
        webp_bytes: Some(webp_bytes),
        disk_width: disk_w,
        disk_height: disk_h,
    })
}

fn downscale_if_requested(
    img: DecodedImage,
    requested_edge: u32,
    tier: ThumbTier,
) -> MiaoResult<DecodedImage> {
    if requested_edge == 0 || img.width == 0 || img.height == 0 {
        return Ok(img);
    }
    let ratio = f64::from(img.width) / f64::from(img.height);
    // 极端长图/宽全景图按短边对齐（保护防糊缩放成果，绝不把长边压扁成 128px 糊图）
    let (tw, th) = if !(0.4..=2.5).contains(&ratio) {
        let short_edge = img.width.min(img.height);
        let desired_short = ((f64::from(requested_edge) * 0.75).round() as u32).max(1);
        if short_edge <= desired_short {
            return Ok(img);
        }
        let scale = f64::from(desired_short) / f64::from(short_edge);
        let w = (f64::from(img.width) * scale).round().max(1.0) as u32;
        let h = (f64::from(img.height) * scale).round().max(1.0) as u32;
        (w, h)
    } else {
        if img.width.max(img.height) <= requested_edge {
            return Ok(img);
        }
        resize::fit_dimensions(img.width, img.height, requested_edge)
    };
    let plan = ThumbGeometryPlan {
        target_w: tw,
        target_h: th,
        crop_src: None,
        is_cropped: false,
    };
    resize::resize_for_thumb_owned(img, &plan, tier)
}

#[allow(clippy::too_many_arguments)]
fn pack_premultiplied(
    mut img: DecodedImage,
    natural_width: u32,
    natural_height: u32,
    bit_depth: u8,
    color_mode: String,
    source_hash: String,
    cache_path: PathBuf,
    bucket: u32,
    tier: ThumbTier,
    is_cropped: bool,
    file_mtime_ns: i64,
) -> MiaoResult<Arc<CachedThumbPixels>> {
    resize::premultiply_image_inplace(&mut img)?;
    let rgba_premul: Arc<[u8]> = Arc::from(img.rgba.into_boxed_slice());
    Ok(Arc::new(CachedThumbPixels {
        width: img.width,
        height: img.height,
        natural_width,
        natural_height,
        bit_depth,
        color_mode,
        source_hash,
        cache_path,
        bucket,
        tier,
        is_cropped,
        file_mtime_ns,
        rgba_premul,
    }))
}

fn detect_color_and_depth(
    fmt: ImageFormat,
    bytes: &[u8],
    hdr_meta: Option<&hdr::HdrMetadata>,
) -> (String, u8) {
    if let Some(hm) = hdr_meta {
        if hm.kind.is_hdr() {
            return ("HDR".to_string(), hm.bit_depth);
        }
    }
    if fmt == ImageFormat::PsdRgb8 {
        if let Ok(h) = super::psd_header::parse_header(bytes) {
            return (h.color_mode.as_db_str().to_string(), h.depth as u8);
        }
    }
    ("RGB".to_string(), 8)
}
