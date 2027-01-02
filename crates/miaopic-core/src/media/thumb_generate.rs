//! 缩略图与质量档静止 LOD 的统一解码、降采样、WebP 编码与预乘 Alpha 构造（供前景引擎与后台预生成共用）。

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

use super::asset_enrich::{build_enrichment_from_decoded, AssetEnrichPayload};
use super::cache::{content_hash, content_hash_file, read_webp_header_dims_and_len, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::{self, ToneMapOperator};
use super::resize;
use super::router::color_meta;
use super::thumb_db::ThumbCacheIndex;
use super::thumb_engine::{is_unc_path, ClearFence};
use super::thumb_lru::CachedThumbPixels;
use super::thumb_policy::{
    compute_area_balanced_dims, is_basic_raster, plan_thumb_geometry, should_skip_disk_thumb,
    DisplayTier, SourceCropRect, ThumbGeometryPlan, ThumbTier, QUALITY_EXTREME_MAX_LONG_EDGE,
};

pub(crate) struct GeneratedThumb {
    pub pixels: Arc<CachedThumbPixels>,
    pub persisted_bytes: Option<u64>,
    pub webp_bytes: Option<Vec<u8>>,
    pub disk_width: u32,
    pub disk_height: u32,
    pub enrichment: Option<AssetEnrichPayload>,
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
    pub enrichment: Option<AssetEnrichPayload>,
}

#[inline]
pub(crate) fn check_cancelled(cancel: &AtomicBool) -> MiaoResult<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(MiaoError::Cancelled("缩略图解码任务已取消".into()))
    } else {
        Ok(())
    }
}

/// 前景/懒升级缩略图生成入口（同时返回预乘 Alpha 内存像素、已落盘 WebP 元信息与可选单遍元数据富化载荷）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_thumb_pixels(
    source: &Path,
    known_file_hash: Option<&str>,
    enrich_asset_id: Option<&str>,
    cache: &CacheStore,
    index: Option<&ThumbCacheIndex>,
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    clear_fence: Option<(&ClearFence, u64)>,
    cancel: &AtomicBool,
) -> MiaoResult<GeneratedThumb> {
    let out = generate_bucket_thumb_core(
        source,
        known_file_hash,
        enrich_asset_id,
        cache,
        index,
        bucket,
        tier,
        display_tier,
        requested_edge,
        file_mtime_ns,
        overwrite_existing,
        true,
        clear_fence,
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
        enrichment: out.enrichment,
    })
}

#[inline]
fn sanitize_known_hash(h: Option<&str>) -> Option<&str> {
    h.map(str::trim).filter(|s| {
        s.len() >= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

#[allow(clippy::too_many_arguments)]
fn try_reuse_existing_bucket_thumb(
    cache: &CacheStore,
    index: Option<&ThumbCacheIndex>,
    bucket: u32,
    tier: ThumbTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    need_pixels: bool,
    source_hash: &str,
    cancel: &AtomicBool,
) -> MiaoResult<Option<DiskThumbOutcome>> {
    let Ok(cache_path) = cache.bucket_thumb_path(bucket, source_hash) else {
        return Ok(None);
    };
    if !need_pixels {
        let header = match index {
            Some(idx) => idx.with_hash_gc(|| read_webp_header_dims_and_len(&cache_path)),
            None => read_webp_header_dims_and_len(&cache_path),
        };
        let Some((tw, th, byte_len)) = header else {
            return Ok(None);
        };
        return Ok(Some(DiskThumbOutcome {
            pixels: None,
            persisted_bytes: Some(byte_len),
            webp_bytes: None,
            disk_width: tw,
            disk_height: th,
            is_cropped: false,
            source_hash: source_hash.to_string(),
            reused_existing: true,
            enrichment: None,
        }));
    }
    let existing_webp = match index {
        Some(idx) => idx.with_hash_gc(|| cache.read_bucket_thumb(bucket, source_hash)),
        None => cache.read_bucket_thumb(bucket, source_hash),
    };
    let Some(existing_webp) = existing_webp else {
        return Ok(None);
    };
    check_cancelled(cancel)?;
    let Ok(pixels) = decode_cached_webp_to_pixels(
        &existing_webp,
        cache_path,
        source_hash.to_string(),
        bucket,
        tier,
        false,
        requested_edge,
        file_mtime_ns,
        cancel,
    ) else {
        return Ok(None);
    };
    let (disk_w, disk_h) = (pixels.natural_width, pixels.natural_height);
    Ok(Some(DiskThumbOutcome {
        pixels: Some(pixels),
        persisted_bytes: Some(existing_webp.len() as u64),
        webp_bytes: Some(existing_webp),
        disk_width: disk_w,
        disk_height: disk_h,
        is_cropped: false,
        source_hash: source_hash.to_string(),
        reused_existing: true,
        enrichment: None,
    }))
}

/// 统一单图缩略图磁盘桶生成核心（前景视口解码、懒升级与后台预生成共用唯一实现；先探 64B 魔数避免非流式格式二次全文件读取）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_bucket_thumb_core(
    source: &Path,
    known_file_hash: Option<&str>,
    enrich_asset_id: Option<&str>,
    cache: &CacheStore,
    index: Option<&ThumbCacheIndex>,
    bucket: u32,
    tier: ThumbTier,
    display_tier: DisplayTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    need_pixels: bool,
    clear_fence: Option<(&ClearFence, u64)>,
    cancel: &AtomicBool,
) -> MiaoResult<DiskThumbOutcome> {
    check_cancelled(cancel)?;
    let known_hash = sanitize_known_hash(known_file_hash);

    // 1) 若已知可靠哈希、不要求覆写且无需顺手富化元数据，先查本机同桶缓存（零原图读取）
    if !overwrite_existing && enrich_asset_id.is_none() {
        if let Some(kh) = known_hash {
            if let Some(hit) = try_reuse_existing_bucket_thumb(
                cache,
                index,
                bucket,
                tier,
                requested_edge,
                file_mtime_ns,
                need_pixels,
                kh,
                cancel,
            )? {
                return Ok(hit);
            }
        }
    }

    // 仅先读 64B 头部魔数探针，区分流式格式（PSD / 商业工程容器）与内存一次性读取格式
    let probe_buf = decode::read_probe(source)?;
    if probe_buf.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
    }
    let ext = format::lower_ext(source);
    let fmt_res = format::detect_format(source, &probe_buf);
    check_cancelled(cancel)?;

    // 2) PSD / 商业设计工程容器 / 视频：真流式通道（无已知哈希时仅流式哈希一次，严禁整文件读入内存）
    if let Ok(fmt @ (ImageFormat::PsdRgb8 | ImageFormat::DesignContainer | ImageFormat::Video)) = fmt_res {
        let source_hash = match known_hash {
            Some(kh) => kh.to_string(),
            None => {
                let (h, file_size, _) = content_hash_file(source, 0)?;
                if file_size == 0 {
                    return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
                }
                h
            }
        };
        check_cancelled(cancel)?;
        if !overwrite_existing && known_hash.is_none() && enrich_asset_id.is_none() {
            if let Some(hit) = try_reuse_existing_bucket_thumb(
                cache,
                index,
                bucket,
                tier,
                requested_edge,
                file_mtime_ns,
                need_pixels,
                &source_hash,
                cancel,
            )? {
                return Ok(hit);
            }
        }
        if fmt == ImageFormat::Video {
            check_cancelled(cancel)?;
            let (img, probe) = super::video::extract_video_frame_rgba(source, -1, bucket.max(768))?;
            let nat_w = if probe.width > 0 { probe.width } else { img.width };
            let nat_h = if probe.height > 0 { probe.height } else { img.height };
            let video_bit_depth = probe.inferred_bit_depth();
            let video_color_mode = if probe.is_hdr() { "HDR".to_string() } else { "RGB".to_string() };
            let video_hdr_type = probe.hdr_type_str().to_string();
            let mut outcome = persist_decoded_to_bucket(
                fmt,
                source,
                None,
                enrich_asset_id,
                img,
                nat_w,
                nat_h,
                video_bit_depth,
                video_color_mode,
                None,
                video_hdr_type,
                None,
                cache,
                source_hash.clone(),
                bucket,
                tier,
                requested_edge,
                file_mtime_ns,
                overwrite_existing,
                need_pixels,
                clear_fence,
                cancel,
            )?;
            if let Some(ref mut enrich) = outcome.enrichment {
                let bare_id = enrich_asset_id
                    .map(super::asset_enrich::strip_asset_key_prefix)
                    .unwrap_or("");
                enrich.video_meta = Some(crate::db::video_meta::AssetVideoMetadata::from_probe(
                    bare_id,
                    &source_hash,
                    &probe,
                ));
            }
            return Ok(outcome);
        }
        if fmt == ImageFormat::PsdRgb8 {
            check_cancelled(cancel)?;
            let psd_out = super::psd::decode_file_for_thumb(source, bucket)?;
            return persist_decoded_to_bucket(
                fmt,
                source,
                None,
                enrich_asset_id,
                psd_out.image,
                psd_out.info.width,
                psd_out.info.height,
                psd_out.info.bit_depth as u8,
                psd_out.info.color_mode.to_string(),
                None,
                "none".to_string(),
                None,
                cache,
                source_hash,
                bucket,
                tier,
                requested_edge,
                file_mtime_ns,
                overwrite_existing,
                need_pixels,
                clear_fence,
                cancel,
            );
        }
        check_cancelled(cancel)?;
        let (img, nat_w, nat_h) = super::container::decode_design_container_file(source)?;
        return persist_decoded_to_bucket(
            fmt, source, None, enrich_asset_id, img, nat_w, nat_h, 8, "RGB".to_string(), None,
            "none".to_string(), None, cache, source_hash, bucket, tier,
            requested_edge, file_mtime_ns, overwrite_existing, need_pixels, clear_fence, cancel,
        );
    }

    // 2b) 大尺寸非交错未裁切 SDR PNG：流式边哈希边 Lanczos3 条带降采样，彻底消除 8K PNG 450MB 缩略图峰值
    let mut cached_png_precheck = None;
    if let Ok(ImageFormat::Png) = fmt_res {
        if let Ok(pre) = super::mem_budget::precheck_image_header_64k(source) {
            if pre.width > 0 && pre.height > 0 {
                let pre_plan = plan_thumb_geometry(pre.width, pre.height, bucket, tier);
                let planned_long = pre_plan.target_w.max(pre_plan.target_h);
                let decode_edge = if tier.is_quality() {
                    planned_long.saturating_mul(2)
                } else {
                    planned_long
                };
                let px = u64::from(pre.width).saturating_mul(u64::from(pre.height));
                if !pre_plan.is_cropped && px >= 4_000_000 && pre.width.max(pre.height) > decode_edge {
                    if let Some((decoded, nat_w, nat_h, deferred_icc, source_hash)) =
                        super::tile_codecs::decode_png_scaled_streaming_file_with_hash(
                            source,
                            decode_edge,
                            4_000_000,
                            Some(cancel),
                            "缩略图解码任务已取消",
                        )?
                    {
                        if !overwrite_existing
                            && known_hash != Some(source_hash.as_str())
                            && enrich_asset_id.is_none()
                        {
                            if let Some(hit) = try_reuse_existing_bucket_thumb(
                                cache,
                                index,
                                bucket,
                                tier,
                                requested_edge,
                                file_mtime_ns,
                                need_pixels,
                                &source_hash,
                                cancel,
                            )? {
                                return Ok(hit);
                            }
                        }
                        return persist_decoded_to_bucket(
                            ImageFormat::Png,
                            source,
                            None,
                            enrich_asset_id,
                            decoded,
                            nat_w,
                            nat_h,
                            8,
                            "RGB".to_string(),
                            None,
                            "none".to_string(),
                            deferred_icc,
                            cache,
                            source_hash,
                            bucket,
                            tier,
                            requested_edge,
                            file_mtime_ns,
                            overwrite_existing,
                            need_pixels,
                            clear_fence,
                            cancel,
                        );
                    }
                }
            }
            cached_png_precheck = Some(pre);
        }
    }

    // 3) 其余所有格式：单次 File::open 先读前 64KB 执行头预检与内存预算申请，再沿同一句柄读完剩余字节（省去冗余 open 与重复 BLAKE3）
    check_cancelled(cancel)?;
    let mut file = File::open(source)?;
    let file_len_hint = file.metadata().ok().map(|m| m.len() as usize).unwrap_or(0);
    let mut bytes = Vec::with_capacity(file_len_hint.min(64 * 1024));
    (&mut file).take(64 * 1024).read_to_end(&mut bytes)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
    }
    let pre_opt = cached_png_precheck.or_else(|| {
        fmt_res
            .as_ref()
            .ok()
            .map(|&f| super::mem_budget::precheck_image_header_bytes(f, &bytes))
    });
    let precheck_permit = if let Some(pre) = pre_opt {
        if pre.is_progressive_jpeg_bomb() {
            return Err(MiaoError::DecodeFailed(format!(
                "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
                pre.width, pre.height
            )));
        }
        let eff_budget_bytes = if pre.format == ImageFormat::Jpeg && !pre.is_progressive_jpeg {
            if let Some((_, _, div)) =
                decode::jpeg_idct_prescale_min_dims(pre.width, pre.height, tier, Some(bucket))
            {
                (pre.estimated_decode_bytes / ((div * div) as usize)).max(4 * 1024 * 1024)
            } else {
                pre.estimated_decode_bytes
            }
        } else {
            pre.estimated_decode_bytes
        };
        Some(super::mem_budget::global_thumb_fg_budget().acquire_cancellable(
            eff_budget_bytes,
            Some(cancel),
            "缩略图解码任务已取消",
        )?)
    } else {
        None
    };
    check_cancelled(cancel)?;
    if file_len_hint > bytes.len() {
        bytes.reserve(file_len_hint - bytes.len());
    }
    file.read_to_end(&mut bytes)?;
    let file_size = bytes.len() as u64;
    let source_hash = if !overwrite_existing {
        known_hash.map(str::to_owned).unwrap_or_else(|| content_hash(&bytes))
    } else {
        content_hash(&bytes)
    };
    check_cancelled(cancel)?;

    if !overwrite_existing
        && known_hash != Some(source_hash.as_str())
        && enrich_asset_id.is_none()
    {
        if let Some(hit) = try_reuse_existing_bucket_thumb(
            cache,
            index,
            bucket,
            tier,
            requested_edge,
            file_mtime_ns,
            need_pixels,
            &source_hash,
            cancel,
        )? {
            return Ok(hit);
        }
    }

    let fmt = match fmt_res {
        Ok(f) => f,
        Err(detect_err) => {
            if super::l3_host::has_decode_codec(&ext) {
                check_cancelled(cancel)?;
                let hdr_op = if tier.is_quality() { ToneMapOperator::Auto } else { ToneMapOperator::FastReinhard };
                if let Some((decoded, nat_w, nat_h, icc)) =
                    super::l3_dispatch::try_decode_unknown_ext_via_l3(
                        &ext,
                        &bytes,
                        Some(bucket),
                        hdr_op,
                    )
                {
                    return persist_decoded_to_bucket(
                        ImageFormat::Png, source, Some(&bytes), enrich_asset_id, decoded, nat_w, nat_h,
                        8, "RGB".to_string(), None, "none".to_string(), icc, cache,
                        source_hash, bucket, tier, requested_edge, file_mtime_ns, overwrite_existing,
                        need_pixels, clear_fence, cancel,
                    );
                }
            }
            return Err(detect_err);
        }
    };

    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
    let is_hdr = hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr());

    // 4) 本地极小尺寸基础位图直通跳过磁盘 WebP（严格受目标 bucket、显示档位与 <128KB 共同约束，防 UNC/大原图挤爆 LRU）
    if !is_unc_path(source) && is_basic_raster(fmt) && !is_hdr {
        if let Some((pw, ph)) = decode::probe_fast_dimensions(fmt, &bytes) {
            if pw.max(ph) <= bucket
                && should_skip_disk_thumb(fmt, pw, ph, file_size, false, display_tier)
            {
                if !need_pixels {
                    let enrichment = if let Some(aid) = enrich_asset_id {
                        check_cancelled(cancel)?;
                        let (img, nat_w, nat_h) = decode::decode_for_tier(fmt, &bytes, tier, None)?;
                        let (cm, bd, hdr_t, icc_prof) = color_meta(fmt, &bytes, hdr_meta.as_ref());
                        Some(build_enrichment_from_decoded(
                            aid,
                            source,
                            Some(&bytes),
                            fmt,
                            &img,
                            nat_w,
                            nat_h,
                            &source_hash,
                            cm,
                            bd,
                            icc_prof,
                            hdr_t,
                        ))
                    } else {
                        None
                    };
                    return Ok(DiskThumbOutcome {
                        pixels: None,
                        persisted_bytes: None,
                        webp_bytes: None,
                        disk_width: pw,
                        disk_height: ph,
                        is_cropped: false,
                        source_hash,
                        reused_existing: false,
                        enrichment,
                    });
                }
                check_cancelled(cancel)?;
                let (img, nat_w, nat_h) = decode::decode_for_tier(fmt, &bytes, tier, None)?;
                check_cancelled(cancel)?;
                let enrichment = enrich_asset_id.map(|aid| {
                    let (cm, bd, hdr_t, icc_prof) = color_meta(fmt, &bytes, hdr_meta.as_ref());
                    build_enrichment_from_decoded(
                        aid,
                        source,
                        Some(&bytes),
                        fmt,
                        &img,
                        nat_w,
                        nat_h,
                        &source_hash,
                        cm,
                        bd,
                        icc_prof,
                        hdr_t,
                    )
                });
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
                    enrichment,
                });
            }
        }
    }

    // 5) 原生/L3 解码（PDF/AI 直接共享 Arc<Vec<u8>> 给 hayro，消除整文件二次拷贝）
    if matches!(fmt, ImageFormat::Pdf | ImageFormat::Ai) {
        let is_ai = fmt == ImageFormat::Ai;
        let hdr_op = if tier.is_quality() { ToneMapOperator::Auto } else { ToneMapOperator::FastReinhard };
        let shared_pdf = Arc::new(bytes);
        let (decoded, nat_w, nat_h, deferred_icc) =
            match super::pdf_ai::decode_pdf_or_ai_scaled_arc(Arc::clone(&shared_pdf), Some(bucket), is_ai) {
                Ok((img, nw, nh)) => (img, nw, nh, None),
                Err(l1_err) => {
                    if let Some(Ok(l3_res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        if is_ai { "ai" } else { "pdf" },
                        &shared_pdf,
                        Some(bucket),
                        hdr_op,
                    ) {
                        l3_res
                    } else {
                        return Err(l1_err);
                    }
                }
            };
        drop(shared_pdf);
        return persist_decoded_to_bucket(
            fmt, source, None, enrich_asset_id, decoded, nat_w, nat_h, 8, "RGB".to_string(), None,
            "none".to_string(), deferred_icc, cache, source_hash, bucket,
            tier, requested_edge, file_mtime_ns, overwrite_existing, need_pixels, clear_fence, cancel,
        );
    }

    let edge_hint = Some(bucket);
    let (decoded, nat_w, nat_h, deferred_icc) = decode::decode_raw_with_icc(fmt, &bytes, tier, edge_hint)?;

    let (color_mode, bit_depth, hdr_type, icc_profile) = color_meta(fmt, &bytes, hdr_meta.as_ref());
    // 非富化路径立即释放原图原始字节，保持与既有峰值内存一致；富化路径复用同一份字节解析 EXIF/AI 免二次读盘
    let enrich_bytes = if enrich_asset_id.is_some() {
        Some(bytes)
    } else {
        drop(bytes);
        None
    };
    drop(precheck_permit);

    persist_decoded_to_bucket(
        fmt, source, enrich_bytes.as_deref(), enrich_asset_id, decoded, nat_w, nat_h, bit_depth,
        color_mode, icc_profile, hdr_type, deferred_icc, cache, source_hash, bucket,
        tier, requested_edge, file_mtime_ns, overwrite_existing, need_pixels, clear_fence, cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_decoded_to_bucket(
    fmt: ImageFormat,
    source: &Path,
    raw_bytes: Option<&[u8]>,
    enrich_asset_id: Option<&str>,
    decoded: DecodedImage,
    nat_w: u32,
    nat_h: u32,
    bit_depth: u8,
    color_mode: String,
    icc_profile: Option<String>,
    hdr_type: String,
    deferred_icc: Option<Vec<u8>>,
    cache: &CacheStore,
    source_hash: String,
    bucket: u32,
    tier: ThumbTier,
    requested_edge: u32,
    file_mtime_ns: i64,
    overwrite_existing: bool,
    need_pixels: bool,
    clear_fence: Option<(&ClearFence, u64)>,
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

    // 与缩略图编码共享同一份已转 sRGB 的 RGBA8 缓冲：零二次解码提取 8 色主色调 + 64-bit dHash + EXIF/AI
    let enrichment = enrich_asset_id.map(|aid| {
        build_enrichment_from_decoded(
            aid,
            source,
            raw_bytes,
            fmt,
            &resized,
            nat_w,
            nat_h,
            &source_hash,
            color_mode.clone(),
            bit_depth,
            icc_profile,
            hdr_type,
        )
    });

    let (disk_w, disk_h) = (resized.width, resized.height);
    let webp_bytes = resize::encode_webp_for_thumb(fmt, &resized, tier.webp_config());
    let byte_len = webp_bytes.len() as u64;
    let (cache_path, persisted_bytes) = if let Some((fence, start_gen)) = clear_fence {
        match fence.run_if_current(start_gen, || {
            cache.write_bucket_thumb(bucket, &source_hash, &webp_bytes, overwrite_existing)
        }) {
            Some(res) => (res?, Some(byte_len)),
            None => (cache.bucket_thumb_path(bucket, &source_hash)?, None),
        }
    } else {
        (
            cache.write_bucket_thumb(bucket, &source_hash, &webp_bytes, overwrite_existing)?,
            Some(byte_len),
        )
    };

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
        persisted_bytes,
        webp_bytes: persisted_bytes.map(|_| webp_bytes),
        disk_width: disk_w,
        disk_height: disk_h,
        is_cropped: plan.is_cropped,
        source_hash,
        reused_existing: false,
        enrichment,
    })
}

/// 质量档静止原图 LOD 降采样（零污染磁盘缩略图，仅进内存 LRU；PSD 走前置平面降采样避免全分辨率解码）。
pub(crate) fn generate_lod_pixels(
    source: &Path,
    known_file_hash: Option<&str>,
    lod_max_edge: u32,
    bucket: u32,
    file_mtime_ns: i64,
    cancel: &AtomicBool,
) -> MiaoResult<Arc<CachedThumbPixels>> {
    check_cancelled(cancel)?;
    let probe_buf = decode::read_probe(source)?;
    if probe_buf.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let ext = format::lower_ext(source);
    let safe_lod = lod_max_edge.clamp(512, 2560);
    let fmt_opt = format::detect_format(source, &probe_buf).ok();
    let known_hash = sanitize_known_hash(known_file_hash);

    let (source_hash, decoded, nat_w, nat_h, color_mode, bit_depth, deferred_icc) = match fmt_opt {
        Some(ImageFormat::PsdRgb8) => {
            check_cancelled(cancel)?;
            let source_hash = match known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled(cancel)?;
            let p = super::psd::decode_file_for_thumb(source, safe_lod)?;
            (source_hash, p.image, p.info.width, p.info.height, p.info.color_mode.to_string(), p.info.bit_depth as u8, None)
        }
        Some(ImageFormat::DesignContainer) => {
            check_cancelled(cancel)?;
            let source_hash = match known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled(cancel)?;
            let (img, nw, nh) = super::container::decode_design_container_file(source)?;
            (source_hash, img, nw, nh, "RGB".to_string(), 8, None)
        }
        Some(ImageFormat::Video) => {
            check_cancelled(cancel)?;
            let source_hash = match known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled(cancel)?;
            let (img, probe) = super::video::extract_video_frame_rgba(source, -1, safe_lod)?;
            let nw = if probe.width > 0 { probe.width } else { img.width };
            let nh = if probe.height > 0 { probe.height } else { img.height };
            let cm = if probe.is_hdr() { "HDR".to_string() } else { "RGB".to_string() };
            (source_hash, img, nw, nh, cm, probe.inferred_bit_depth(), None)
        }
        None => {
            if super::l3_host::has_decode_codec(&ext) {
                check_cancelled(cancel)?;
                let bytes = std::fs::read(source)?;
                if bytes.is_empty() {
                    return Err(MiaoError::DecodeFailed("源文件为空".into()));
                }
                let source_hash = known_hash.map(str::to_owned).unwrap_or_else(|| content_hash(&bytes));
                if let Some((dec, nw, nh, icc)) = super::l3_dispatch::try_decode_unknown_ext_via_l3(
                    &ext,
                    &bytes,
                    Some(safe_lod),
                    ToneMapOperator::Auto,
                ) {
                    (source_hash, dec, nw, nh, "RGB".to_string(), 8, icc)
                } else {
                    return Err(MiaoError::UnsupportedFormat(format!("格式 .{ext} 需要安装对应 L3 原生编解码插件才能预览")));
                }
            } else {
                return Err(MiaoError::UnsupportedFormat(format!("格式 .{ext} 需要安装对应 L3 原生编解码插件才能预览")));
            }
        }
        Some(ImageFormat::Png) => {
            check_cancelled(cancel)?;
            let pre_opt = super::mem_budget::precheck_image_header_64k(source).ok();
            let stream_decode_edge = pre_opt.and_then(|pre| {
                if pre.width == 0 || pre.height == 0 {
                    return None;
                }
                let pre_plan = plan_lod_geometry(pre.width, pre.height, safe_lod, bucket);
                (!pre_plan.is_cropped)
                    .then(|| pre_plan.target_w.max(pre_plan.target_h).saturating_mul(2))
            });
            let streamed = if let Some(decode_edge) = stream_decode_edge {
                super::tile_codecs::decode_png_scaled_streaming_file_with_hash(
                    source,
                    decode_edge,
                    4_000_000,
                    Some(cancel),
                    "缩略图解码任务已取消",
                )?
            } else {
                None
            };
            if let Some((dec, nw, nh, icc, computed_hash)) = streamed {
                let source_hash = known_hash.map(str::to_owned).unwrap_or(computed_hash);
                (source_hash, dec, nw, nh, "RGB".to_string(), 8, icc)
            } else {
                let est = pre_opt
                    .map(|p| p.estimated_decode_bytes)
                    .unwrap_or(32 * 1024 * 1024);
                let _permit = super::mem_budget::global_thumb_fg_budget().acquire_cancellable(
                    est,
                    Some(cancel),
                    "缩略图解码任务已取消",
                )?;
                let bytes = std::fs::read(source)?;
                if bytes.is_empty() {
                    return Err(MiaoError::DecodeFailed("源文件为空".into()));
                }
                let source_hash = known_hash.map(str::to_owned).unwrap_or_else(|| content_hash(&bytes));
                let hdr_meta = hdr::probe_hdr_metadata(ImageFormat::Png, &ext, &bytes);
                check_cancelled(cancel)?;
                let (dec, nw, nh, icc) =
                    decode::decode_raw_with_icc(ImageFormat::Png, &bytes, ThumbTier::Quality, Some(safe_lod))?;
                let (cm, bd, _, _) = color_meta(ImageFormat::Png, &bytes, hdr_meta.as_ref());
                drop(bytes);
                (source_hash, dec, nw, nh, cm, bd, icc)
            }
        }
        Some(fmt) => {
            let est = super::mem_budget::precheck_image_header_64k(source)
                .map(|p| {
                    if p.format == ImageFormat::Jpeg && !p.is_progressive_jpeg {
                        if let Some((_, _, div)) = decode::jpeg_idct_prescale_min_dims(
                            p.width,
                            p.height,
                            ThumbTier::Quality,
                            Some(safe_lod),
                        ) {
                            return (p.estimated_decode_bytes / ((div * div) as usize))
                                .max(4 * 1024 * 1024);
                        }
                    }
                    p.estimated_decode_bytes
                })
                .unwrap_or(32 * 1024 * 1024);
            let _permit = super::mem_budget::global_thumb_fg_budget().acquire_cancellable(
                est,
                Some(cancel),
                "缩略图解码任务已取消",
            )?;
            let bytes = std::fs::read(source)?;
            if bytes.is_empty() {
                return Err(MiaoError::DecodeFailed("源文件为空".into()));
            }
            let source_hash = known_hash.map(str::to_owned).unwrap_or_else(|| content_hash(&bytes));
            let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
            check_cancelled(cancel)?;
            let (dec, nw, nh, icc) =
                decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(safe_lod))?;
            let (cm, bd, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
            drop(bytes);
            (source_hash, dec, nw, nh, cm, bd, icc)
        }
    };

    check_cancelled(cancel)?;
    let plan = plan_lod_geometry(decoded.width, decoded.height, safe_lod, bucket);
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
        bucket, ThumbTier::Quality, plan.is_cropped, file_mtime_ns,
    )
}

/// 规划质量档静止 LOD 几何尺寸：
/// - 常规比例走无裁切 `fit_dimensions(..., safe_lod)`；
/// - 极端超长/超宽图若按长边 `safe_lod` 等比缩放后短边反而低于基础 `bucket` 缩略图短边（例如 1000×6000 压成 213×1280），
///   则自动提升短边保底并结合 `QUALITY_EXTREME_MAX_LONG_EDGE (3072)` 防糊裁切，彻底杜绝停滚 LOD 反向变糊。
pub(crate) fn plan_lod_geometry(
    src_w: u32,
    src_h: u32,
    safe_lod: u32,
    bucket: u32,
) -> ThumbGeometryPlan {
    if src_w == 0 || src_h == 0 {
        return ThumbGeometryPlan { target_w: 1, target_h: 1, crop_src: None, is_cropped: false };
    }
    let (fit_w, fit_h) = resize::fit_dimensions(src_w, src_h, safe_lod);
    let base_plan = plan_thumb_geometry(src_w, src_h, bucket, ThumbTier::Quality);
    let base_short = base_plan.target_w.min(base_plan.target_h);
    if fit_w.min(fit_h) >= base_short {
        return ThumbGeometryPlan { target_w: fit_w, target_h: fit_h, crop_src: None, is_cropped: false };
    }

    let (short_src, long_src) = (src_w.min(src_h), src_w.max(src_h));
    let desired_short = base_short.max(safe_lod / 2).min(short_src).max(1);
    let scale = f64::from(desired_short) / f64::from(short_src);
    let scaled_long = ((f64::from(long_src) * scale).round().max(1.0) as u32).min(long_src);
    let hard_cap = QUALITY_EXTREME_MAX_LONG_EDGE;

    if scaled_long <= hard_cap {
        let (tw, th) = if src_h >= src_w {
            (desired_short, scaled_long)
        } else {
            (scaled_long, desired_short)
        };
        return ThumbGeometryPlan { target_w: tw, target_h: th, crop_src: None, is_cropped: false };
    }

    let crop_long = ((f64::from(hard_cap) / scale).round() as u32).clamp(1, long_src);
    if src_h >= src_w {
        ThumbGeometryPlan {
            target_w: desired_short,
            target_h: hard_cap,
            crop_src: Some(SourceCropRect { x: 0, y: 0, w: src_w, h: crop_long }),
            is_cropped: true,
        }
    } else {
        ThumbGeometryPlan {
            target_w: hard_cap,
            target_h: desired_short,
            crop_src: Some(SourceCropRect {
                x: src_w.saturating_sub(crop_long) / 2,
                y: 0,
                w: crop_long,
                h: src_h,
            }),
            is_cropped: true,
        }
    }
}

/// 按等像素面积 + 连续短边保护计算 `requested_edge` 对应的缩放目标尺寸（不放大且消除 0.4/2.5 断层）。
/// `Quality` 档下设 `1.28×` 最小缩放死区，屏蔽近 1:1 伽马盒式重采样柔化，同时完整保留标准跨桶缩放（`768→512/384`、`512→384`）。
pub(crate) fn compute_requested_scale_dims(
    src_w: u32,
    src_h: u32,
    requested_edge: u32,
    tier: ThumbTier,
) -> Option<(u32, u32)> {
    if requested_edge == 0 || src_w == 0 || src_h == 0 {
        return None;
    }
    let (tw, th) = compute_area_balanced_dims(src_w, src_h, requested_edge);
    if tw >= src_w && th >= src_h {
        return None;
    }
    if tier.is_quality() {
        let long_src = f64::from(src_w.max(src_h));
        let long_dst = f64::from(tw.max(th)).max(1.0);
        if (long_src / long_dst) < 1.28 {
            return None;
        }
    }
    Some((tw, th))
}

/// 将已缓存的 WebP 字节解码并可选缩放到 `requested_edge`，转换为预乘 Alpha 缓存结构（单遍 `libwebp` SIMD 直出预乘）。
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
    let scale_dims = super::router::webp_dimensions(webp_bytes)
        .and_then(|(dw, dh)| compute_requested_scale_dims(dw, dh, requested_edge, tier));
    if let Some((dw, dh, display_img)) = decode::decode_webp_premul_scaled(webp_bytes, scale_dims)?
    {
        return Ok(wrap_already_premultiplied(
            display_img,
            dw,
            dh,
            8,
            "RGB".into(),
            source_hash,
            cache_path,
            bucket,
            tier,
            is_cropped,
            file_mtime_ns,
        ));
    }

    let decoded = decode::decode_webp_fast(webp_bytes)?;
    let (dw, dh) = (decoded.width, decoded.height);
    check_cancelled(cancel)?;
    let display_img = downscale_if_requested(decoded, requested_edge, tier)?;
    pack_premultiplied(
        display_img,
        dw,
        dh,
        8,
        "RGB".into(),
        source_hash,
        cache_path,
        bucket,
        tier,
        is_cropped,
        file_mtime_ns,
    )
}

fn downscale_if_requested(
    img: DecodedImage,
    requested_edge: u32,
    tier: ThumbTier,
) -> MiaoResult<DecodedImage> {
    let Some((tw, th)) = compute_requested_scale_dims(img.width, img.height, requested_edge, tier)
    else {
        return Ok(img);
    };
    let plan = ThumbGeometryPlan { target_w: tw, target_h: th, crop_src: None, is_cropped: false };
    resize::resize_for_thumb_owned(img, &plan, tier)
}

#[allow(clippy::too_many_arguments)]
fn wrap_already_premultiplied(
    img: DecodedImage,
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
) -> Arc<CachedThumbPixels> {
    Arc::new(CachedThumbPixels {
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
    })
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
    Ok(wrap_already_premultiplied(
        img,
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
    ))
}
