//! 缩略图与质量档静止 LOD 的统一解码、降采样、WebP 编码与预乘 Alpha 构造（供前景引擎与后台预生成共用）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash_file, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::{self, ToneMapOperator};
use super::resize;
use super::router::color_meta;
use super::thumb_lru::CachedThumbPixels;
use super::thumb_policy::{
    is_basic_raster, plan_thumb_geometry, should_skip_disk_thumb, DisplayTier, ThumbGeometryPlan,
    ThumbTier,
};

pub(crate) struct GeneratedThumb {
    pub pixels: Arc<CachedThumbPixels>,
    pub persisted_bytes: Option<u64>,
    pub webp_bytes: Option<Vec<u8>>,
    pub disk_width: u32,
    pub disk_height: u32,
}

/// 统一磁盘桶生成结果（`need_pixels == false` 时跳过内存像素解码与预乘，供后台预生成零内存污染复用）。
pub(crate) struct DiskThumbOutcome {
    pub pixels: Option<Arc<CachedThumbPixels>>,
    pub persisted_bytes: Option<u64>,
    pub webp_bytes: Option<Vec<u8>>,
    pub disk_width: u32,
    pub disk_height: u32,
    pub is_cropped: bool,
    pub source_hash: String,
    pub reused_existing: bool,
}

#[inline]
pub(crate) fn check_cancelled(cancel: &AtomicBool) -> MiaoResult<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(MiaoError::Cancelled("缩略图解码任务已取消".into()))
    } else {
        Ok(())
    }
}

/// 前景/懒升级缩略图生成入口（同时返回预乘 Alpha 内存像素与已落盘 WebP 元信息）。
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
    let out = generate_bucket_thumb_core(
        source,
        cache,
        bucket,
        tier,
        display_tier,
        requested_edge,
        file_mtime_ns,
        overwrite_existing,
        true,
        cancel,
    )?;
    let pixels = out
        .pixels
        .ok_or_else(|| MiaoError::Unknown("缩略图生成未返回像素缓冲".into()))?;
    Ok(GeneratedThumb {
        pixels,
        persisted_bytes: out.persisted_bytes,
        webp_bytes: out.webp_bytes,
        disk_width: out.disk_width,
        disk_height: out.disk_height,
    })
}

/// 统一单图缩略图磁盘桶生成核心（前景视口解码、懒升级与后台预生成共用唯一实现）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_bucket_thumb_core(
    source: &Path,
    cache: &CacheStore,
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    need_pixels: bool,
    cancel: &AtomicBool,
) -> MiaoResult<DiskThumbOutcome> {
    check_cancelled(cancel)?;
    let (source_hash, file_size, probe_buf) = content_hash_file(source, format::MAGIC_PROBE_LEN)?;
    if file_size == 0 {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
    }
    let ext = format::lower_ext(source);
    let probe = probe_buf.as_slice();
    check_cancelled(cancel)?;

    // 1) 同内容哈希若本地已有现成 WebP 桶文件：前景解 WebP 返回像素，后台预生成仅读 30B 尺寸头零解码
    if !overwrite_existing {
        if let Some(existing_webp) = cache.read_bucket_thumb(bucket, &source_hash) {
            let cache_path = cache.bucket_thumb_path(bucket, &source_hash)?;
            check_cancelled(cancel)?;
            if !need_pixels {
                let (tw, th) = decode::probe_fast_dimensions(ImageFormat::WebP, &existing_webp).unwrap_or((0, 0));
                return Ok(DiskThumbOutcome {
                    pixels: None,
                    persisted_bytes: Some(existing_webp.len() as u64),
                    webp_bytes: None,
                    disk_width: tw,
                    disk_height: th,
                    is_cropped: false,
                    source_hash,
                    reused_existing: true,
                });
            }
            if let Ok(decoded_webp) = decode::decode_webp_fast(&existing_webp) {
                let (disk_w, disk_h) = (decoded_webp.width, decoded_webp.height);
                let display_img = downscale_if_requested(decoded_webp, requested_edge, tier)?;
                let pixels = pack_premultiplied(
                    display_img, disk_w, disk_h, 8, "RGB".into(), source_hash.clone(), cache_path,
                    bucket, tier, false, file_mtime_ns,
                )?;
                return Ok(DiskThumbOutcome {
                    pixels: Some(pixels),
                    persisted_bytes: Some(existing_webp.len() as u64),
                    webp_bytes: Some(existing_webp),
                    disk_width: disk_w,
                    disk_height: disk_h,
                    is_cropped: false,
                    source_hash,
                    reused_existing: true,
                });
            }
        }
    }

    let fmt = match format::detect_format(source, probe) {
        Ok(f) => f,
        Err(detect_err) => {
            if !ext.is_empty() && !super::l3_host::codecs_for_decode(&ext, 0).is_empty() {
                check_cancelled(cancel)?;
                let bytes = std::fs::read(source)?;
                if !bytes.is_empty() {
                    let hdr_op = if tier.is_quality() { ToneMapOperator::Auto } else { ToneMapOperator::FastReinhard };
                    if let Some(Ok((decoded, nat_w, nat_h, icc))) =
                        super::l3_dispatch::try_decode_srgb8_with_icc(
                            ImageFormat::Png,
                            Some(&ext),
                            &bytes,
                            Some(bucket),
                            hdr_op,
                        )
                    {
                        return persist_decoded_to_bucket(
                            ImageFormat::Png, decoded, nat_w, nat_h, 8, "RGB".to_string(), icc, cache,
                            source_hash, bucket, tier, requested_edge, file_mtime_ns, overwrite_existing,
                            need_pixels, cancel,
                        );
                    }
                }
            }
            return Err(detect_err);
        }
    };

    // 2) PSD 真流式解码快路径（BufReader<File> + seek 跳过 80%~95% 图层区；大图缩略图前置平面降采样后再走 moxcms）
    if fmt == ImageFormat::PsdRgb8 {
        check_cancelled(cancel)?;
        let psd_out = super::psd::decode_file_for_thumb(source, bucket)?;
        return persist_decoded_to_bucket(
            fmt,
            psd_out.image,
            psd_out.info.width,
            psd_out.info.height,
            psd_out.info.bit_depth as u8,
            psd_out.info.color_mode.to_string(),
            None,
            cache,
            source_hash,
            bucket,
            tier,
            requested_edge,
            file_mtime_ns,
            overwrite_existing,
            need_pixels,
            cancel,
        );
    }

    // 2b) 商业设计工程容器（Sketch / Figma / Affinity / Blender / C4D / KRA / ORA）流式提取内嵌预览图
    if fmt == ImageFormat::DesignContainer {
        check_cancelled(cancel)?;
        let (img, nat_w, nat_h) = super::container::decode_design_container_file(source)?;
        return persist_decoded_to_bucket(
            fmt, img, nat_w, nat_h, 8, "RGB".to_string(), None, cache, source_hash, bucket, tier,
            requested_edge, file_mtime_ns, overwrite_existing, need_pixels, cancel,
        );
    }

    // 3) 非 PSD/工程包格式读入字节
    check_cancelled(cancel)?;
    let bytes = std::fs::read(source)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
    }
    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
    let is_hdr = hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr());

    // 4) 小尺寸基础位图直通跳过磁盘 WebP（§2.1）
    if is_basic_raster(fmt) && !is_hdr {
        if let Some((pw, ph)) = decode::probe_fast_dimensions(fmt, &bytes) {
            if should_skip_disk_thumb(fmt, pw, ph, file_size, false, display_tier) {
                if !need_pixels {
                    return Ok(DiskThumbOutcome {
                        pixels: None,
                        persisted_bytes: None,
                        webp_bytes: None,
                        disk_width: pw,
                        disk_height: ph,
                        is_cropped: false,
                        source_hash,
                        reused_existing: false,
                    });
                }
                check_cancelled(cancel)?;
                let (img, nat_w, nat_h) = decode::decode_for_tier(fmt, &bytes, tier, None)?;
                check_cancelled(cancel)?;
                let img = downscale_if_requested(img, requested_edge, tier)?;
                let pixels = pack_premultiplied(
                    img, nat_w, nat_h, 8, "RGB".into(), source_hash.clone(), source.to_path_buf(),
                    bucket, tier, false, file_mtime_ns,
                )?;
                return Ok(DiskThumbOutcome {
                    pixels: Some(pixels),
                    persisted_bytes: None,
                    webp_bytes: None,
                    disk_width: nat_w,
                    disk_height: nat_h,
                    is_cropped: false,
                    source_hash,
                    reused_existing: false,
                });
            }
        }
    }

    // 5) 原生/L3 解码
    let svg_hint = fmt.is_vector().then_some(bucket);
    let (decoded, nat_w, nat_h, deferred_icc) = decode::decode_raw_with_icc(fmt, &bytes, tier, svg_hint)?;

    let (color_mode, bit_depth, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
    drop(bytes);

    persist_decoded_to_bucket(
        fmt, decoded, nat_w, nat_h, bit_depth, color_mode, deferred_icc, cache, source_hash, bucket,
        tier, requested_edge, file_mtime_ns, overwrite_existing, need_pixels, cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_decoded_to_bucket(
    fmt: ImageFormat,
    decoded: DecodedImage,
    nat_w: u32,
    nat_h: u32,
    bit_depth: u8,
    color_mode: String,
    deferred_icc: Option<Vec<u8>>,
    cache: &CacheStore,
    source_hash: String,
    bucket: u32,
    tier: ThumbTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    need_pixels: bool,
    cancel: &AtomicBool,
) -> MiaoResult<DiskThumbOutcome> {
    check_cancelled(cancel)?;
    let plan = plan_thumb_geometry(decoded.width, decoded.height, bucket, tier);
    // 非 sRGB ICC 严禁先套用 sRGB 伪线性化映射：先直通预乘缩放，再在极小缩略图上做 moxcms 转换
    let has_non_srgb_icc = deferred_icc
        .as_deref()
        .is_some_and(|b| !b.is_empty() && !decode::is_identity_srgb_icc(b));
    let mut resized = resize::resize_for_thumb_owned_with_icc(decoded, &plan, tier, has_non_srgb_icc)?;
    check_cancelled(cancel)?;
    if has_non_srgb_icc {
        if let Some(icc_bytes) = deferred_icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut resized.rgba, &icc_bytes);
        }
    }

    let (disk_w, disk_h) = (resized.width, resized.height);
    let webp_bytes = resize::encode_webp_for_thumb(fmt, &resized, tier.webp_config());
    let byte_len = webp_bytes.len() as u64;
    let cache_path = cache.write_bucket_thumb(bucket, &source_hash, &webp_bytes, overwrite_existing)?;

    let pixels = if need_pixels {
        let display_img = downscale_if_requested(resized, requested_edge, tier)?;
        Some(pack_premultiplied(
            display_img, nat_w, nat_h, bit_depth, color_mode, source_hash.clone(), cache_path,
            bucket, tier, plan.is_cropped, file_mtime_ns,
        )?)
    } else {
        None
    };

    Ok(DiskThumbOutcome {
        pixels,
        persisted_bytes: Some(byte_len),
        webp_bytes: Some(webp_bytes),
        disk_width: disk_w,
        disk_height: disk_h,
        is_cropped: plan.is_cropped,
        source_hash,
        reused_existing: false,
    })
}

/// 质量档静止原图 LOD 降采样（零污染磁盘缩略图，仅进内存 LRU）。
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
    let ext = format::lower_ext(source);
    let probe = probe_buf.as_slice();
    let safe_lod = lod_max_edge.clamp(512, 2560);
    let fmt_opt = format::detect_format(source, probe).ok();

    let (decoded, nat_w, nat_h, color_mode, bit_depth, deferred_icc) = match fmt_opt {
        Some(ImageFormat::PsdRgb8) => {
            check_cancelled(cancel)?;
            let p = super::psd::decode_file(source)?;
            (p.image, p.info.width, p.info.height, p.info.color_mode.to_string(), p.info.bit_depth as u8, None)
        }
        Some(ImageFormat::DesignContainer) => {
            check_cancelled(cancel)?;
            let (img, nw, nh) = super::container::decode_design_container_file(source)?;
            (img, nw, nh, "RGB".to_string(), 8, None)
        }
        None => {
            if !ext.is_empty() && !super::l3_host::codecs_for_decode(&ext, 0).is_empty() {
                check_cancelled(cancel)?;
                let bytes = std::fs::read(source)?;
                if let Some(Ok((dec, nw, nh, icc))) = super::l3_dispatch::try_decode_srgb8_with_icc(
                    ImageFormat::Png,
                    Some(&ext),
                    &bytes,
                    Some(safe_lod),
                    ToneMapOperator::Auto,
                ) {
                    (dec, nw, nh, "RGB".to_string(), 8, icc)
                } else {
                    return Err(MiaoError::UnsupportedFormat(format!("格式 .{ext} 需要安装对应 L3 原生编解码插件才能预览")));
                }
            } else {
                return Err(MiaoError::UnsupportedFormat(format!("格式 .{ext} 需要安装对应 L3 原生编解码插件才能预览")));
            }
        }
        Some(fmt) => {
            let bytes = std::fs::read(source)?;
            if bytes.is_empty() {
                return Err(MiaoError::DecodeFailed("源文件为空".into()));
            }
            let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
            check_cancelled(cancel)?;
            let svg_hint = fmt.is_vector().then_some(safe_lod);
            let (dec, nw, nh, icc) = decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, svg_hint)?;
            let (cm, bd, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
            (dec, nw, nh, cm, bd, icc)
        }
    };

    check_cancelled(cancel)?;
    let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, safe_lod);
    let plan = ThumbGeometryPlan { target_w: tw, target_h: th, crop_src: None, is_cropped: false };
    let has_non_srgb_icc = deferred_icc
        .as_deref()
        .is_some_and(|b| !b.is_empty() && !decode::is_identity_srgb_icc(b));
    let mut resized =
        resize::resize_for_thumb_owned_with_icc(decoded, &plan, ThumbTier::Quality, has_non_srgb_icc)?;
    if has_non_srgb_icc {
        if let Some(icc_bytes) = deferred_icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut resized.rgba, &icc_bytes);
        }
    }
    pack_premultiplied(
        resized, nat_w, nat_h, bit_depth, color_mode, source_hash, source.to_path_buf(),
        bucket, ThumbTier::Quality, false, file_mtime_ns,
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
        display_img, w, h, 8, "RGB".into(), source_hash, cache_path, bucket, tier, is_cropped, file_mtime_ns,
    )
}

fn downscale_if_requested(img: DecodedImage, requested_edge: u32, tier: ThumbTier) -> MiaoResult<DecodedImage> {
    if requested_edge == 0 || img.width == 0 || img.height == 0 {
        return Ok(img);
    }
    let ratio = f64::from(img.width) / f64::from(img.height);
    let (tw, th) = if !(0.4..=2.5).contains(&ratio) {
        let short_edge = img.width.min(img.height);
        let desired_short = ((f64::from(requested_edge) * 0.75).round() as u32).max(1);
        if short_edge <= desired_short {
            return Ok(img);
        }
        let scale = f64::from(desired_short) / f64::from(short_edge);
        ((f64::from(img.width) * scale).round().max(1.0) as u32, (f64::from(img.height) * scale).round().max(1.0) as u32)
    } else {
        if img.width.max(img.height) <= requested_edge {
            return Ok(img);
        }
        resize::fit_dimensions(img.width, img.height, requested_edge)
    };
    let plan = ThumbGeometryPlan { target_w: tw, target_h: th, crop_src: None, is_cropped: false };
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
        rgba_premul: Arc::from(img.rgba.into_boxed_slice()),
    }))
}
