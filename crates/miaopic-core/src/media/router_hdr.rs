//! Lightbox 线性 scRGB `RGBA16F` 与 UltraHDR 双模预览编排。

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::math::{srgb_u8_to_f16_bits_lut, u8_to_f16_bits_lut};
use super::hdr::ultrahdr::GainMapDualImage;
use super::hdr::{self, HdrKind, HdrLinearImage};
use super::mem_budget::{global_preview_budget, precheck_image_header_bytes};
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE};
use super::tile_codecs::{decode_png_scaled_streaming, PngStreamOutcome};

#[inline]
pub(crate) fn check_cancelled_msg(cancel: Option<&AtomicBool>, msg: &str) -> MiaoResult<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(MiaoError::Cancelled(msg.into()))
    } else {
        Ok(())
    }
}

fn finish_srgb_to_linear(
    decoded: DecodedImage,
    target_edge: u32,
    kind: HdrKind,
    bit_depth: u8,
    label: &str,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrLinearImage> {
    check_cancelled_msg(cancel, "HDR 预览解码已取消")?;
    let resized = resize::fit_and_resize(decoded, target_edge)?;
    check_cancelled_msg(cancel, "HDR 预览解码已取消")?;
    Ok(srgb_decoded_to_linear(&resized, kind, bit_depth, label))
}

/// Lightbox GPU 预览解码输出：普通 HDR/广色域为线性 `RGBA16F`，UltraHDR 为零 CPU 合成双纹理 8-bit 载荷。
#[derive(Clone, Debug)]
pub enum HdrPreviewFrame {
    Linear(HdrLinearImage),
    GainMapDual(GainMapDualImage),
}

fn open_and_read_head_64k(source: &Path) -> MiaoResult<(File, Vec<u8>)> {
    let mut file = File::open(source)?;
    let mut head = Vec::with_capacity(8192);
    (&mut file).take(64 * 1024).read_to_end(&mut head)?;
    if head.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
    }
    Ok((file, head))
}

fn read_rest_from_open_file(mut file: File, mut head: Vec<u8>) -> MiaoResult<Vec<u8>> {
    if let Ok(meta) = file.metadata() {
        let len = meta.len() as usize;
        if len > head.len() {
            head.reserve(len - head.len());
        }
    }
    file.read_to_end(&mut head)?;
    Ok(head)
}

/// 供 Qt6 `QRhi` 使用的双模预览解码：UltraHDR 零 CPU 拆分直出双纹理，其余走线性 `RGBA16F`（单次 `File::open` 复用已读头字节避免 SMB/NAS 多次开文件）。
pub fn decode_hdr_preview_frame_cancellable(
    source: &Path,
    max_edge: u32,
    raw_linear_develop: bool,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrPreviewFrame> {
    let cancel_msg = "HDR 预览解码已取消";
    check_cancelled_msg(cancel, cancel_msg)?;
    let (file, head) = open_and_read_head_64k(source)?;
    let target_edge = if max_edge == 0 { DEFAULT_PREVIEW_MAX_EDGE } else { max_edge };
    let ext = format::lower_ext(source);
    let fmt_res = format::detect_format(source, &head[..head.len().min(format::MAGIC_PROBE_LEN)]);
    if let Ok(ImageFormat::Jpeg) = fmt_res {
        let est_bytes = precheck_image_header_bytes(ImageFormat::Jpeg, &head).estimated_decode_bytes;
        let _budget = global_preview_budget().acquire_cancellable(est_bytes, cancel, cancel_msg)?;
        let bytes = read_rest_from_open_file(file, head)?;
        check_cancelled_msg(cancel, cancel_msg)?;
        if let Some(dual) = hdr::ultrahdr::decode_ultrahdr_dual_scaled(&bytes, target_edge)? {
            return Ok(HdrPreviewFrame::GainMapDual(dual));
        }
        return decode_hdr_preview_from_bytes(
            source,
            ImageFormat::Jpeg,
            &ext,
            bytes,
            target_edge,
            raw_linear_develop,
            cancel,
            true,
        )
        .map(HdrPreviewFrame::Linear);
    }
    decode_hdr_preview_with_open_head(
        source,
        file,
        head,
        &ext,
        fmt_res,
        target_edge,
        raw_linear_develop,
        cancel,
    )
    .map(HdrPreviewFrame::Linear)
}

/// 为 Lightbox 实时解码线性 scRGB `RGBA16F` 图像缓冲（`max_edge = 0` 默认 `2560`）。
pub fn decode_hdr_preview(
    source: &Path,
    max_edge: u32,
    raw_linear_develop: bool,
) -> MiaoResult<HdrLinearImage> {
    decode_hdr_preview_cancellable(source, max_edge, raw_linear_develop, None)
}

/// 可中断版本的 Lightbox HDR 线性预览解码。
pub fn decode_hdr_preview_cancellable(
    source: &Path,
    max_edge: u32,
    raw_linear_develop: bool,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrLinearImage> {
    let cancel_msg = "HDR 预览解码已取消";
    check_cancelled_msg(cancel, cancel_msg)?;
    let (file, head) = open_and_read_head_64k(source)?;
    check_cancelled_msg(cancel, cancel_msg)?;
    let ext = format::lower_ext(source);
    let target_edge = if max_edge == 0 { DEFAULT_PREVIEW_MAX_EDGE } else { max_edge };
    let fmt_res = format::detect_format(source, &head[..head.len().min(format::MAGIC_PROBE_LEN)]);
    decode_hdr_preview_with_open_head(
        source,
        file,
        head,
        &ext,
        fmt_res,
        target_edge,
        raw_linear_develop,
        cancel,
    )
}

#[allow(clippy::too_many_arguments)]
fn decode_hdr_preview_with_open_head(
    source: &Path,
    file: File,
    head: Vec<u8>,
    ext: &str,
    fmt_res: MiaoResult<ImageFormat>,
    target_edge: u32,
    raw_linear_develop: bool,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrLinearImage> {
    let cancel_msg = "HDR 预览解码已取消";
    let fmt = match fmt_res {
        Ok(f) => f,
        Err(detect_err) => {
            if super::l3_host::has_decode_codec(ext) {
                let _budget = global_preview_budget().acquire_cancellable(
                    64 * 1024 * 1024,
                    cancel,
                    cancel_msg,
                )?;
                let bytes = read_rest_from_open_file(file, head)?;
                check_cancelled_msg(cancel, cancel_msg)?;
                if let Some(Ok(hdr_img)) = super::l3_dispatch::try_decode_hdr_linear(ext, &bytes, target_edge, 0) {
                    drop(bytes);
                    return hdr_img.into_resized_max_edge(target_edge);
                }
            }
            return Err(detect_err);
        }
    };

    let pre = precheck_image_header_bytes(fmt, &head);
    let est_bytes = if matches!(fmt, ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::Exr) {
        pre.estimated_decode_bytes.max(160 * 1024 * 1024)
    } else {
        pre.estimated_decode_bytes
    };
    let _budget = global_preview_budget().acquire_cancellable(est_bytes, cancel, cancel_msg)?;

    // PSD 真流式解码：CMYK / 16-bit / 广色域 ICC 走轨 B Linear Display P3 FP16，普通 8-bit sRGB 走轻路径
    if fmt == ImageFormat::PsdRgb8 {
        drop(file);
        drop(head);
        if let Some(p3_img) = super::track_b::try_decode_wide_sdr_linear_p3(fmt, source, None, target_edge, cancel)? {
            return Ok(p3_img);
        }
        let decoded = super::psd::decode_file(source)?.image;
        return finish_srgb_to_linear(decoded, target_edge, HdrKind::None, 8, "sRGB", cancel);
    }

    let bytes = read_rest_from_open_file(file, head)?;
    check_cancelled_msg(cancel, cancel_msg)?;
    decode_hdr_preview_from_bytes(source, fmt, ext, bytes, target_edge, raw_linear_develop, cancel, false)
}

#[allow(clippy::too_many_arguments)]
fn decode_hdr_preview_from_bytes(
    source: &Path,
    fmt: ImageFormat,
    ext: &str,
    bytes: Vec<u8>,
    target_edge: u32,
    raw_linear_develop: bool,
    cancel: Option<&AtomicBool>,
    skip_ultrahdr: bool,
) -> MiaoResult<HdrLinearImage> {
    let cancel_msg = "HDR 预览解码已取消";

    // 相机 RAW：线性显影优先走 L3 `rawler`，未装插件时走内置纯 Rust `rawler` 16-bit 线性原片；
    // 默认预览优先 0ms 机内 JPEG，若无内嵌 JPEG 则自动回退至内置 16-bit 线性显影
    if fmt == ImageFormat::CameraRaw {
        if raw_linear_develop {
            if let Some(Ok(hdr_img)) = super::l3_dispatch::try_decode_hdr_linear(
                ext,
                &bytes,
                target_edge,
                miaopic_codec_abi::caps::RAW_LINEAR_16BIT,
            ) {
                drop(bytes);
                check_cancelled_msg(cancel, cancel_msg)?;
                return hdr_img.into_resized_max_edge(target_edge);
            }
            let hdr_img = hdr::raw::decode_camera_raw_linear(ext, &bytes)?;
            drop(bytes);
            check_cancelled_msg(cancel, cancel_msg)?;
            return hdr_img.into_resized_max_edge(target_edge);
        }
        if let Ok(decoded) = decode::decode(fmt, &bytes) {
            drop(bytes);
            let label = format!("RAW 机内预览 ({})", ext.to_ascii_uppercase());
            return finish_srgb_to_linear(decoded, target_edge, HdrKind::None, 8, &label, cancel);
        }
        let hdr_img = hdr::raw::decode_camera_raw_linear(ext, &bytes)?;
        drop(bytes);
        check_cancelled_msg(cancel, cancel_msg)?;
        return hdr_img.into_resized_max_edge(target_edge);
    }

    // DDS / TGA：若用户显式加载了 L3 插件则优先委托 L3，否则走内置 Tier 1（含 DX10 RGBA16F HDR）
    if matches!(fmt, ImageFormat::Dds | ImageFormat::Tga) {
        if let Some(Ok(hdr_img)) = super::l3_dispatch::try_decode_hdr_linear(ext, &bytes, target_edge, 0) {
            drop(bytes);
            check_cancelled_msg(cancel, cancel_msg)?;
            return hdr_img.into_resized_max_edge(target_edge);
        }
    }

    if fmt == ImageFormat::Jpeg && !skip_ultrahdr {
        if let Some(hdr_img) = hdr::ultrahdr::decode_ultrahdr_linear_scaled(&bytes, 1.0, target_edge)? {
            return Ok(hdr_img);
        }
    }

    if fmt == ImageFormat::Avif {
        match hdr::avif::decode_avif_hdr_scaled(&bytes, target_edge) {
            Ok(Some(hdr_img)) => return Ok(hdr_img),
            Ok(None) => {}
            Err(tier1_err) => {
                if let Some(Ok(hdr_img)) =
                    super::l3_dispatch::try_decode_hdr_linear(ext, &bytes, target_edge, 0)
                {
                    drop(bytes);
                    check_cancelled_msg(cancel, cancel_msg)?;
                    return hdr_img.into_resized_max_edge(target_edge);
                }
                return Err(tier1_err);
            }
        }
    } else {
        match hdr::decode_hdr_linear_tier1(fmt, &bytes) {
            Ok(Some(hdr_img)) => {
                drop(bytes);
                check_cancelled_msg(cancel, cancel_msg)?;
                return hdr_img.into_resized_max_edge(target_edge);
            }
            Ok(None) => {}
            Err(tier1_err) => {
                if let Some(Ok(hdr_img)) =
                    super::l3_dispatch::try_decode_hdr_linear(ext, &bytes, target_edge, 0)
                {
                    drop(bytes);
                    check_cancelled_msg(cancel, cancel_msg)?;
                    return hdr_img.into_resized_max_edge(target_edge);
                }
                return Err(tier1_err);
            }
        }
    }

    // 轨 B 广色域 SDR / CMYK / 16-bit：直接转 Linear Display P3 FP16 并线性光缩放（零 8-bit 截断）
    if let Some(p3_img) = super::track_b::try_decode_wide_sdr_linear_p3(fmt, source, Some(&bytes), target_edge, cancel)? {
        return Ok(p3_img);
    }

    // 软打样等场景落入此路径的大尺寸 8-bit sRGB PNG 走条带流式降采样
    if fmt == ImageFormat::Png {
        if let PngStreamOutcome::Decoded { mut image, icc, .. } = decode_png_scaled_streaming(
            Cursor::new(&bytes),
            target_edge,
            4_000_000,
            cancel,
            cancel_msg,
        )? {
            drop(bytes);
            if let Some(icc_bytes) = icc {
                decode::apply_rgb_icc_to_srgb_rgba8(&mut image.rgba, &icc_bytes);
            }
            return finish_srgb_to_linear(image, target_edge, HdrKind::None, 8, "sRGB", cancel);
        }
    }

    let decoded = decode::decode(fmt, &bytes)?;
    drop(bytes);
    finish_srgb_to_linear(decoded, target_edge, HdrKind::None, 8, "sRGB", cancel)
}

/// 将 8-bit sRGB `DecodedImage` 通过 256 项 LUT 直出线性 scRGB `RGBA16F`（零中间 `f32` 缓冲）。
pub(crate) fn srgb_decoded_to_linear(
    img: &DecodedImage,
    kind: HdrKind,
    bit_depth: u8,
    label: &str,
) -> HdrLinearImage {
    let n = (img.width as usize) * (img.height as usize);
    let (rgb_lut, alpha_lut) = (srgb_u8_to_f16_bits_lut(), u8_to_f16_bits_lut());
    let mut rgba16f = vec![0u16; n * 4];
    let map_px = |(dst, px): (&mut [u16], &[u8])| {
        dst[0] = rgb_lut[px[0] as usize];
        dst[1] = rgb_lut[px[1] as usize];
        dst[2] = rgb_lut[px[2] as usize];
        dst[3] = alpha_lut[px[3] as usize];
    };
    if n >= 65_536 {
        const CHUNK_PX: usize = 4096;
        rgba16f
            .par_chunks_mut(CHUNK_PX * 4)
            .zip(img.rgba.par_chunks(CHUNK_PX * 4))
            .for_each(|(dst_chunk, src_chunk)| {
                dst_chunk
                    .chunks_exact_mut(4)
                    .zip(src_chunk.chunks_exact(4))
                    .for_each(map_px);
            });
    } else {
        rgba16f.chunks_exact_mut(4).zip(img.rgba.chunks_exact(4)).for_each(map_px);
    }
    HdrLinearImage {
        width: img.width,
        height: img.height,
        kind,
        color_space: hdr::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits: 203.0,
        profile_label: label.to_string(),
    }
}
