//! 统一解码入口（Tier 1 纯 Rust 通道，支持双档位加速、延迟 ICC 转换、EXIF 方向校正与 OOM 上限防线）。

use std::io::Cursor;
use std::ops::ControlFlow;

use crate::error::{MiaoError, MiaoResult};

use super::format::{ImageFormat, MAGIC_PROBE_LEN};
use super::hdr::{self, ToneMapOperator};
use super::thumb_policy::ThumbTier;

pub const MAX_DECODE_DIM: u32 = 16_384;
pub const MAX_DECODE_PIXELS: usize = 64_000_000;
pub const MAX_DECODE_CHANNELS: usize = 64;
pub const MAX_DECODE_ALLOC_BYTES: usize = 512 * 1024 * 1024;

/// 解码后的图像：RGBA8 交错像素（直通 Alpha）。
#[derive(Clone, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub has_alpha: bool,
}

impl PartialEq for DecodedImage {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.rgba == other.rgba
    }
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.len())
            .field("has_alpha", &self.has_alpha)
            .finish()
    }
}

impl DecodedImage {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> MiaoResult<Self> {
        Self::new_with_alpha(width, height, rgba, true)
    }

    pub fn new_opaque(width: u32, height: u32, rgba: Vec<u8>) -> MiaoResult<Self> {
        Self::new_with_alpha(width, height, rgba, false)
    }

    pub fn new_with_alpha(width: u32, height: u32, rgba: Vec<u8>, has_alpha: bool) -> MiaoResult<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| MiaoError::DecodeFailed(format!("图像尺寸溢出：{width}×{height}")))?;
        if rgba.len() != expected {
            return Err(MiaoError::DecodeFailed(format!(
                "像素缓冲区长度不匹配：期望 {expected}，实际 {}",
                rgba.len()
            )));
        }
        if width == 0 || height == 0 {
            return Err(MiaoError::DecodeFailed(format!("图像尺寸非法：{width}×{height}")));
        }
        Ok(Self { width, height, rgba, has_alpha })
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn aspect_ratio(&self) -> f64 {
        f64::from(self.width) / f64::from(self.height)
    }
}

/// 统一校验图像解码尺寸，返回安全像素总数；超限时立即返回结构化 `DecodeFailed`。
pub fn validate_decode_dims(w: u32, h: u32, label: &str) -> MiaoResult<usize> {
    if w == 0 || h == 0 {
        return Err(MiaoError::DecodeFailed(format!("{label} 尺寸非法：{w}×{h}")));
    }
    if w > MAX_DECODE_DIM || h > MAX_DECODE_DIM {
        return Err(MiaoError::DecodeFailed(format!("{label} 边长超限：{w}×{h}（上限 {MAX_DECODE_DIM}）")));
    }
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MiaoError::DecodeFailed(format!("{label} 尺寸溢出：{w}×{h}")))?;
    if pixels > MAX_DECODE_PIXELS {
        return Err(MiaoError::DecodeFailed(format!(
            "{label} 像素总数超限：{w}×{h} = {pixels}（上限 {MAX_DECODE_PIXELS}）"
        )));
    }
    Ok(pixels)
}

pub fn decode(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    decode_for_tier(fmt, bytes, ThumbTier::Quality, None).map(|(img, _, _)| img)
}

pub fn decode_for_tier(
    fmt: ImageFormat,
    bytes: &[u8],
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    let (mut img, nw, nh, icc) = decode_raw_with_icc(fmt, bytes, tier, target_edge_hint)?;
    if let Some(icc_bytes) = icc {
        apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
    }
    Ok((img, nw, nh))
}

fn finish_oriented(
    fmt: ImageFormat,
    bytes: &[u8],
    img: DecodedImage,
    icc: Option<Vec<u8>>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let img = apply_exif_orientation(img, extract_exif_orientation(fmt, bytes));
    let (nw, nh) = (img.width, img.height);
    Ok((img, nw, nh, icc))
}

/// 解码图像并延迟返回内嵌 RGB ICC Profile（便于调用方先缩放到目标尺寸再做 ICC 转换）。
pub(crate) fn decode_raw_with_icc(
    fmt: ImageFormat,
    bytes: &[u8],
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("文件内容为空".into()));
    }
    let hdr_op = if tier.is_quality() { ToneMapOperator::Auto } else { ToneMapOperator::FastReinhard };

    match fmt {
        ImageFormat::Svg => {
            let (img, nw, nh) = decode_svg_scaled(bytes, target_edge_hint)?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::Pdf => {
            match super::pdf_ai::decode_pdf_or_ai_scaled(bytes, target_edge_hint, false) {
                Ok((img, nw, nh)) => Ok((img, nw, nh, None)),
                Err(l1_err) => {
                    if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        "pdf", bytes, target_edge_hint, hdr_op,
                    ) {
                        return Ok(res);
                    }
                    Err(l1_err)
                }
            }
        }
        ImageFormat::Ai => {
            match super::pdf_ai::decode_pdf_or_ai_scaled(bytes, target_edge_hint, true) {
                Ok((img, nw, nh)) => Ok((img, nw, nh, None)),
                Err(l1_err) => {
                    if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        "ai", bytes, target_edge_hint, hdr_op,
                    ) {
                        return Ok(res);
                    }
                    Err(l1_err)
                }
            }
        }
        ImageFormat::Eps => {
            let (img, nw, nh) = super::eps::decode_eps_scaled(bytes, target_edge_hint)?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::DesignContainer => {
            let (img, nw, nh) = super::container::decode_design_container_bytes(bytes, "")?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::Qoi => {
            let img = super::qoi::decode_qoi(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::PsdRgb8 => {
            let p = match target_edge_hint.filter(|&e| e > 0) {
                Some(edge) => super::psd::decode_bytes_for_thumb(bytes, edge)?,
                None => super::psd::decode(bytes)?,
            };
            Ok((p.image, p.info.width, p.info.height, None))
        }
        ImageFormat::Exr => {
            match hdr::exr::decode_exr(bytes).and_then(|h| h.to_srgb_rgba8(hdr_op, 0.0)) {
                Ok(img) => {
                    let (nw, nh) = (img.width, img.height);
                    Ok((img, nw, nh, None))
                }
                Err(l1_err) => {
                    if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        "exr", bytes, target_edge_hint, hdr_op,
                    ) {
                        return Ok(res);
                    }
                    Err(l1_err)
                }
            }
        }
        ImageFormat::RadianceHdr => {
            let img = hdr::raw::decode_radiance_hdr(bytes)?.to_srgb_rgba8(hdr_op, 0.0)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Jxr => {
            let img = hdr::jxr::decode_jxr_srgb(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Png => {
            if let Some((pw, ph)) = probe_png_ihdr_dimensions(bytes) {
                if pw > MAX_DECODE_DIM || ph > MAX_DECODE_DIM || (pw as usize).saturating_mul(ph as usize) > MAX_DECODE_PIXELS {
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
            }
            decode_png_single_pass(bytes, hdr_op)
        }
        ImageFormat::Jpeg => {
            let scan = scan_jpeg_headers_once(bytes);
            if scan.width > 0 && scan.height > 0 {
                if scan.width > MAX_DECODE_DIM
                    || scan.height > MAX_DECODE_DIM
                    || (scan.width as usize).saturating_mul(scan.height as usize) > MAX_DECODE_PIXELS
                {
                    if scan.is_progressive_bomb() {
                        return Err(MiaoError::DecodeFailed(format!(
                            "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
                            scan.width, scan.height
                        )));
                    }
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
                if scan.is_progressive_bomb() {
                    return Err(MiaoError::DecodeFailed(format!(
                        "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
                        scan.width, scan.height
                    )));
                }
            }
            let (img, nat_w, nat_h, icc) =
                if scan.may_be_ultrahdr && hdr::ultrahdr::probe_ultrahdr(bytes).is_some() {
                    // Ultra HDR SDR Base（常为 Display P3）在性能档与质量档均须提取 Base ICC 转 sRGB8
                    let (u_img, u_icc) = hdr::ultrahdr::decode_ultrahdr_sdr_base_with_icc(bytes, true)?;
                    let (uw, uh) = (u_img.width, u_img.height);
                    (u_img, uw, uh, u_icc)
                } else {
                    decode_jpeg_for_hint_with_scan(bytes, true, &scan, tier, target_edge_hint)?
                };
            let img = apply_exif_orientation(img, scan.exif_orientation);
            let (nw, nh) = if scan.exif_orientation >= 5 {
                (nat_h, nat_w)
            } else {
                (nat_w, nat_h)
            };
            Ok((img, nw, nh, icc))
        }
        ImageFormat::WebP => {
            if let Some((ww, wh)) = super::router::webp_dimensions(bytes) {
                if ww > MAX_DECODE_DIM || wh > MAX_DECODE_DIM || (ww as usize).saturating_mul(wh as usize) > MAX_DECODE_PIXELS {
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
                // 超大静态 WebP 缩略图解到 2×目标边长即可保留 Lanczos3 锐度并省去 4×–16× 像素内存（对齐等面积规划，不压扁裁切长图）
                if let Some(edge) = target_edge_hint.filter(|&e| e > 0) {
                    let plan_opt = (edge <= 768)
                        .then(|| super::thumb_policy::plan_thumb_geometry(ww, wh, edge, tier));
                    let skip_prescale = plan_opt.is_some_and(|p| p.is_cropped);
                    if !skip_prescale {
                        let planned_edge = plan_opt
                            .map(|p| p.target_w.max(p.target_h))
                            .unwrap_or(edge);
                        let decode_cap = planned_edge.saturating_mul(2).max(edge);
                        let long_edge = ww.max(wh);
                        if long_edge > decode_cap {
                            let scale = f64::from(decode_cap) / f64::from(long_edge);
                            let tw = ((f64::from(ww) * scale).round() as u32).max(1);
                            let th = ((f64::from(wh) * scale).round() as u32).max(1);
                            if let Ok(scaled) = decode_webp_scaled(bytes, tw, th) {
                                let icc = crate::color_core::extract_webp_icc(bytes);
                                let orient = extract_exif_orientation(fmt, bytes);
                                let oriented = apply_exif_orientation(scaled, orient);
                                let (nat_w, nat_h) = if orient >= 5 { (wh, ww) } else { (ww, wh) };
                                return Ok((oriented, nat_w, nat_h, icc));
                            }
                        }
                    }
                }
            }
            let img = decode_webp_fast(bytes)?;
            let icc = crate::color_core::extract_webp_icc(bytes);
            finish_oriented(fmt, bytes, img, icc)
        }
        ImageFormat::Tiff => {
            decode_tiff_single_pass(bytes, hdr_op, target_edge_hint)
        }
        ImageFormat::CameraRaw => {
            if let Some((img, nw, nh, icc)) =
                hdr::raw::decode_raw_embedded_preview_with_icc(bytes, tier, target_edge_hint)
            {
                return Ok((img, nw, nh, icc));
            }
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                "raw", bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            let img = hdr::raw::decode_camera_raw_linear("raw", bytes)?.to_srgb_rgba8(hdr_op, 0.0)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Avif => {
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt.ext(), bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            hdr::avif::decode_avif_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Jxl => {
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt.ext(), bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            hdr::jxl::decode_jxl_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Heif => {
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt.ext(), bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            hdr::heif::decode_heif_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Dds => {
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                "dds", bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            let img = hdr::dds::decode_dds_srgb8(bytes, hdr_op)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Tga => {
            if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                "tga", bytes, target_edge_hint, hdr_op,
            ) {
                return Ok(res);
            }
            let img = hdr::dds::decode_tga_srgb8(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Video => Err(MiaoError::DecodeFailed(
            "视频素材须通过流式文件路径接口抽取代表帧".into(),
        )),
        other => {
            let img = decode_with_image_crate(other, bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct JpegHeaderScan {
    pub width: u32,
    pub height: u32,
    pub components: u8,
    pub is_progressive: bool,
    pub exif_orientation: u16,
    pub exif_adobe_rgb: bool,
    pub has_adobe_app14: bool,
    pub has_app2_icc: bool,
    pub may_be_ultrahdr: bool,
}

impl Default for JpegHeaderScan {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            components: 0,
            is_progressive: false,
            exif_orientation: 1,
            exif_adobe_rgb: false,
            has_adobe_app14: false,
            has_app2_icc: false,
            may_be_ultrahdr: false,
        }
    }
}

impl JpegHeaderScan {
    pub(crate) fn is_progressive_bomb(&self) -> bool {
        self.is_progressive_bomb_with_limits(
            MAX_DECODE_DIM,
            MAX_DECODE_PIXELS,
            MAX_DECODE_ALLOC_BYTES,
        )
    }

    pub(crate) fn is_progressive_bomb_with_limits(
        &self,
        max_dim: u32,
        max_pixels: usize,
        max_dct_bytes: usize,
    ) -> bool {
        if !self.is_progressive || self.width == 0 || self.height == 0 {
            return false;
        }
        let pixels = (self.width as usize).saturating_mul(self.height as usize);
        // 渐进式 JPEG 需保留每分量 i16 DCT 系数矩阵（2B/样点）；按真实分量数（RGB=3, CMYK=4）估算
        let est = pixels
            .saturating_mul(usize::from(self.components).max(1))
            .saturating_mul(2);
        self.width > max_dim
            || self.height > max_dim
            || pixels > max_pixels
            || est > max_dct_bytes
    }
}

/// JPEG 头部带载荷标记段视图（供全项目所有 JPEG 扫描器复用）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct JpegMarkerSegment<'a> {
    pub marker: u8,
    pub payload_start: usize,
    pub payload: &'a [u8],
}

/// 统一遍历 JPEG 头部所有带长度载荷的标记段（截至 SOS `0xDA` 或 EOI `0xD9`）。
///
/// 回调返回 `ControlFlow::Break(())` 时立即停止并返回 `None`；
/// 自然扫描到 `0xDA`/`0xD9` 时返回 `Some((marker, marker_start))`。
pub(crate) fn for_each_jpeg_marker<'a>(
    bytes: &'a [u8],
    mut visit: impl FnMut(JpegMarkerSegment<'a>) -> ControlFlow<()>,
) -> Option<(u8, usize)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 2 <= bytes.len() {
        if bytes[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker_start = pos;
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            return Some((marker, marker_start));
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        let seg = JpegMarkerSegment {
            marker,
            payload_start: pos + 2,
            payload: &bytes[pos + 2..pos + seg_len],
        };
        if visit(seg).is_break() {
            return None;
        }
        pos += seg_len;
    }
    None
}

/// 单遍扫描 JPEG 头部标记段（截至 SOS `0xDA`），一次提取宽高/渐进标志、EXIF 方向与 Adobe RGB、APP14、APP2 ICC 与 UltraHDR 线索。
pub(crate) fn scan_jpeg_headers_once(bytes: &[u8]) -> JpegHeaderScan {
    let mut out = JpegHeaderScan::default();
    for_each_jpeg_marker(bytes, |seg| {
        match seg.marker {
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
                if out.width == 0 && seg.payload.len() >= 6 =>
            {
                out.height = u32::from(u16::from_be_bytes([seg.payload[1], seg.payload[2]]));
                out.width = u32::from(u16::from_be_bytes([seg.payload[3], seg.payload[4]]));
                out.components = seg.payload[5];
                out.is_progressive = matches!(seg.marker, 0xC2 | 0xC6 | 0xCA | 0xCE);
            }
            0xE1 => {
                if let Some(tiff) = seg.payload.strip_prefix(b"Exif\0\0") {
                    if out.exif_orientation == 1 {
                        if let Some(o) = parse_tiff_orientation(tiff).filter(|&o| (1..=8).contains(&o)) {
                            out.exif_orientation = o;
                        }
                    }
                    if !out.exif_adobe_rgb && crate::color_core::probe::exif_indicates_adobe_rgb(tiff) {
                        out.exif_adobe_rgb = true;
                    }
                } else if !out.may_be_ultrahdr {
                    if let Some(xmp) = seg
                        .payload
                        .strip_prefix(b"http://ns.adobe.com/xap/1.0/\0")
                        .and_then(|r| std::str::from_utf8(r).ok())
                    {
                        if xmp.contains("hdrgm:") || xmp.contains("HDRGainMap") || xmp.contains("GainMap") {
                            out.may_be_ultrahdr = true;
                        }
                    }
                }
            }
            0xE2 => {
                if seg.payload.starts_with(b"ICC_PROFILE\0") {
                    out.has_app2_icc = true;
                } else if seg.payload.starts_with(b"MPF\0")
                    || seg.payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0")
                {
                    out.may_be_ultrahdr = true;
                }
            }
            0xEE if seg.payload.starts_with(b"Adobe") => {
                out.has_adobe_app14 = true;
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    out
}

#[inline]
fn probe_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    None
}

/// 快速探测常规位图头部尺寸（自动结合 EXIF Orientation 校正横竖边长）。
pub fn probe_fast_dimensions(fmt: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    if fmt == ImageFormat::Jpeg {
        let scan = scan_jpeg_headers_once(bytes);
        if scan.width > 0 && scan.height > 0 {
            return Some(if matches!(scan.exif_orientation, 5..=8) {
                (scan.height, scan.width)
            } else {
                (scan.width, scan.height)
            });
        }
    }
    let raw_dims = match fmt {
        ImageFormat::WebP => super::router::webp_dimensions(bytes),
        ImageFormat::Png => probe_png_ihdr_dimensions(bytes).or_else(|| {
            let r = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
            Some((r.info().width, r.info().height))
        }),
        ImageFormat::Jpeg => {
            let opts = zune_jpeg::zune_core::options::DecoderOptions::default()
                .set_max_width(super::tile_engine::MAX_TILE_SOURCE_DIM as usize)
                .set_max_height(super::tile_engine::MAX_TILE_SOURCE_DIM as usize);
            let mut dec = zune_jpeg::JpegDecoder::new_with_options(
                zune_jpeg::zune_core::bytestream::ZCursor::new(bytes),
                opts,
            );
            dec.decode_headers().ok()?;
            dec.info().map(|i| (u32::from(i.width), u32::from(i.height)))
        }
        ImageFormat::Bmp | ImageFormat::Ico => image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok(),
        ImageFormat::Qoi => super::qoi::probe_qoi_dimensions(bytes),
        ImageFormat::Pdf | ImageFormat::Ai => super::pdf_ai::probe_pdf_dimensions(bytes),
        ImageFormat::Avif | ImageFormat::Heif => hdr::isobmff::probe_isobmff(bytes).effective_dimensions(),
        ImageFormat::Jxl => hdr::jxl::probe_jxl_dimensions(bytes),
        ImageFormat::Dds => hdr::dds::probe_dds_dimensions(bytes),
        ImageFormat::Tga => hdr::dds::probe_tga_dimensions(bytes),
        _ => None,
    }?;
    if matches!(extract_exif_orientation(fmt, bytes), 5..=8) {
        Some((raw_dims.1, raw_dims.0))
    } else {
        Some(raw_dims)
    }
}

fn expand_channels_to_rgba(data: &[u8], channels: usize, pixel_count: usize) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    match channels {
        3 => {
            for rgb in data.chunks_exact(3) {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        1 => {
            for &g in data {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        2 => {
            for ga in data.chunks_exact(2) {
                rgba.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
        }
        _ => rgba.extend_from_slice(data),
    }
    rgba
}

/// 静态 WebP 单次直出外部缓冲（支持 `MODE_RGBA` / SIMD 预乘 `MODE_rgbA` 及 `use_scaling` 解码期缩放，零 RGB24→RGBA32 二次拷贝）。
fn decode_webp_libwebp_direct(
    bytes: &[u8],
    scale_dims: Option<(u32, u32)>,
    premultiplied: bool,
) -> MiaoResult<Option<(u32, u32, DecodedImage)>> {
    unsafe {
        let mut config: libwebp_sys::WebPDecoderConfig = std::mem::zeroed();
        if !libwebp_sys::WebPInitDecoderConfig(&mut config) {
            return Ok(None);
        }
        let feat_status =
            libwebp_sys::WebPGetFeatures(bytes.as_ptr(), bytes.len(), &mut config.input);
        if feat_status != libwebp_sys::VP8StatusCode::VP8_STATUS_OK
            || config.input.has_animation != 0
        {
            return Ok(None);
        }
        let orig_w = config.input.width as u32;
        let orig_h = config.input.height as u32;
        validate_decode_dims(orig_w, orig_h, "WebP")?;
        let has_alpha = config.input.has_alpha != 0;

        let (out_w, out_h) = if let Some((req_w, req_h)) = scale_dims {
            let tw = req_w.max(1);
            let th = req_h.max(1);
            validate_decode_dims(tw, th, "WebP")?;
            if tw < orig_w || th < orig_h {
                config.options.use_scaling = 1;
                config.options.scaled_width = tw as i32;
                config.options.scaled_height = th as i32;
                (tw, th)
            } else {
                (orig_w, orig_h)
            }
        } else {
            (orig_w, orig_h)
        };

        let stride = (out_w as usize)
            .checked_mul(4)
            .ok_or_else(|| MiaoError::DecodeFailed("WebP 行跨度溢出".into()))?;
        let total = stride
            .checked_mul(out_h as usize)
            .ok_or_else(|| MiaoError::DecodeFailed("WebP 像素缓冲溢出".into()))?;
        let mut rgba = vec![0u8; total];

        config.output.colorspace = if premultiplied && has_alpha {
            libwebp_sys::WEBP_CSP_MODE::MODE_rgbA
        } else {
            libwebp_sys::WEBP_CSP_MODE::MODE_RGBA
        };
        config.output.is_external_memory = 1;
        config.output.u.RGBA.rgba = rgba.as_mut_ptr();
        config.output.u.RGBA.stride = stride as i32;
        config.output.u.RGBA.size = total;

        let st = libwebp_sys::WebPDecode(bytes.as_ptr(), bytes.len(), &mut config);
        libwebp_sys::WebPFreeDecBuffer(&mut config.output);
        if st == libwebp_sys::VP8StatusCode::VP8_STATUS_OK {
            return Ok(Some((
                orig_w,
                orig_h,
                DecodedImage::new_with_alpha(out_w, out_h, rgba, has_alpha)?,
            )));
        }
    }
    Ok(None)
}

/// 静态 WebP 走 `libwebp` SIMD 零拷贝直出 RGBA8888；动图或异常回退 `image` crate（解码前先验尺寸上限防 OOM）。
pub fn decode_webp_fast(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    if let Some((w, h)) = super::router::webp_dimensions(bytes) {
        validate_decode_dims(w, h, "WebP")?;
    }
    if let Some((_, _, img)) = decode_webp_libwebp_direct(bytes, None, false)? {
        return Ok(img);
    }
    decode_with_image_crate(ImageFormat::WebP, bytes)
}

/// 静态 WebP 解码期直接缩放（`libwebp` `use_scaling = 1`）：消除缓存命中后的整图解码 + 二次缩放（B#11）。
pub fn decode_webp_scaled(bytes: &[u8], target_w: u32, target_h: u32) -> MiaoResult<DecodedImage> {
    if let Some((_, _, img)) = decode_webp_libwebp_direct(bytes, Some((target_w, target_h)), false)?
    {
        return Ok(img);
    }
    decode_webp_fast(bytes)
}

/// 缓存 WebP 缩略图专用：单遍 `libwebp` SIMD 解码 + 可选解码期缩放 + 直出预乘 Alpha RGBA8888（免除后置预乘扫描与多余拷贝）。
pub fn decode_webp_premul_scaled(
    bytes: &[u8],
    scale_dims: Option<(u32, u32)>,
) -> MiaoResult<Option<(u32, u32, DecodedImage)>> {
    decode_webp_libwebp_direct(bytes, scale_dims, true)
}

/// 单遍 PNG 解析与解码快路径（单次 `read_info()` 同时完成尺寸校验、HDR 判别、ICC 提取与 EXIF 方向解析）。
fn decode_png_single_pass(
    bytes: &[u8],
    hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    if let Ok(mut reader) = decoder.read_info() {
        if hdr::png3::is_hdr_png_info(reader.info()) {
            drop(reader);
            if let Some(hdr_img) = hdr::png3::decode_png_hdr(bytes)? {
                let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
                let (nw, nh) = (img.width, img.height);
                return Ok((img, nw, nh, None));
            }
            return decode_png_fast_with_icc(bytes, true)
                .and_then(|(img, icc)| finish_oriented(ImageFormat::Png, bytes, img, icc));
        }

        validate_decode_dims(reader.info().width, reader.info().height, "PNG")?;
        let icc = reader
            .info()
            .icc_profile
            .as_ref()
            .map(|c| c.to_vec())
            .or_else(|| hdr::png3::cicp_wide_gamut_icc(reader.info()));
        let orient = reader
            .info()
            .exif_metadata
            .as_deref()
            .and_then(parse_tiff_orientation)
            .filter(|&o| (1..=8).contains(&o))
            .unwrap_or_else(|| extract_exif_orientation(ImageFormat::Png, bytes));

        if let Some(buf_len) = reader.output_buffer_size() {
            if buf_len > MAX_DECODE_ALLOC_BYTES {
                return Err(MiaoError::DecodeFailed(format!(
                    "PNG 解码缓冲超限：{buf_len} > {MAX_DECODE_ALLOC_BYTES}"
                )));
            }
            let mut raw = vec![0u8; buf_len];
            if let Ok(frame) = reader.next_frame(&mut raw) {
                let (w, h, used) = (frame.width, frame.height, frame.buffer_size());
                let px = (w as usize).saturating_mul(h as usize);
                let maybe = if frame.bit_depth == png::BitDepth::Eight {
                    match frame.color_type {
                        png::ColorType::Rgba if used == px.saturating_mul(4) => {
                            raw.truncate(used);
                            Some((raw, true))
                        }
                        png::ColorType::Rgb if used == px.saturating_mul(3) => {
                            Some((expand_channels_to_rgba(&raw[..used], 3, px), false))
                        }
                        png::ColorType::Grayscale if used == px => {
                            Some((expand_channels_to_rgba(&raw[..used], 1, px), false))
                        }
                        png::ColorType::GrayscaleAlpha if used == px.saturating_mul(2) => {
                            Some((expand_channels_to_rgba(&raw[..used], 2, px), true))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some((rgba, has_alpha)) = maybe {
                    if let Ok(img) = DecodedImage::new_with_alpha(w, h, rgba, has_alpha) {
                        let img = apply_exif_orientation(img, orient);
                        let (nw, nh) = (img.width, img.height);
                        return Ok((img, nw, nh, icc));
                    }
                }
            }
        }
        let img = decode_with_image_crate(ImageFormat::Png, bytes)?;
        let img = apply_exif_orientation(img, orient);
        let (nw, nh) = (img.width, img.height);
        return Ok((img, nw, nh, icc));
    }

    let img = decode_with_image_crate(ImageFormat::Png, bytes)?;
    finish_oriented(ImageFormat::Png, bytes, img, None)
}

/// 单遍 TIFF 解码（单次打开 `tiff::Decoder` 完成超限判定、Orientation/ICC/HDR 标签读取与像素解码）。
fn decode_tiff_single_pass(
    bytes: &[u8],
    hdr_op: ToneMapOperator,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    use tiff::tags::{SampleFormat, Tag};

    if let Some(mut dec) = super::decode_color::open_tiff_decoder(bytes, MAX_DECODE_ALLOC_BYTES) {
        if let Ok((tw, th)) = dec.dimensions() {
            if tw > MAX_DECODE_DIM
                || th > MAX_DECODE_DIM
                || (tw as usize).saturating_mul(th as usize) > MAX_DECODE_PIXELS
            {
                return super::tile_engine::decode_oversized_overview_bytes(
                    ImageFormat::Tiff,
                    bytes,
                    target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                );
            }

            let orient = dec
                .find_tag_unsigned::<u16>(Tag::Orientation)
                .ok()
                .flatten()
                .filter(|o| (1..=8).contains(o))
                .unwrap_or(1);
            let is_float = dec
                .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
                .ok()
                .flatten()
                .is_some_and(|v| v.first().copied() == Some(SampleFormat::IEEEFP.to_u16()));
            let icc = super::decode_color::read_tiff_icc(&mut dec);
            let hdr_icc = icc
                .as_deref()
                .and_then(hdr::detect_hdr_from_icc_profile)
                .map(|c| (c.primaries, c.transfer));

            if is_float || hdr_icc.is_some() {
                if let Some(hdr_img) =
                    hdr::tiff_hdr::decode_tiff_hdr_with_decoder(dec, tw, th, is_float, hdr_icc, orient)?
                {
                    let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
                    let (nw, nh) = (img.width, img.height);
                    return Ok((img, nw, nh, None));
                }
                let img = decode_with_image_crate(ImageFormat::Tiff, bytes)?;
                let img = apply_exif_orientation(img, orient);
                let (nw, nh) = (img.width, img.height);
                return Ok((img, nw, nh, icc));
            }

            let (managed_img, deferred_icc) =
                super::decode_color::try_decode_tiff_color_managed_with_decoder(dec, tw, th, icc)?;
            let img = match managed_img {
                Some(im) => im,
                None => decode_with_image_crate(ImageFormat::Tiff, bytes)?,
            };
            let img = apply_exif_orientation(img, orient);
            let (nw, nh) = (img.width, img.height);
            return Ok((img, nw, nh, deferred_icc));
        }
    }

    let img = decode_with_image_crate(ImageFormat::Tiff, bytes)?;
    finish_oriented(ImageFormat::Tiff, bytes, img, None)
}

pub(crate) fn decode_png_fast_with_icc(bytes: &[u8], extract_icc: bool) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    if let Ok(mut reader) = decoder.read_info() {
        validate_decode_dims(reader.info().width, reader.info().height, "PNG")?;
        let icc = extract_icc
            .then(|| {
                reader
                    .info()
                    .icc_profile
                    .as_ref()
                    .map(|c| c.to_vec())
                    .or_else(|| hdr::png3::cicp_wide_gamut_icc(reader.info()))
            })
            .flatten();
        if let Some(buf_len) = reader.output_buffer_size() {
            if buf_len > MAX_DECODE_ALLOC_BYTES {
                return Err(MiaoError::DecodeFailed(format!(
                    "PNG 解码缓冲超限：{buf_len} > {MAX_DECODE_ALLOC_BYTES}"
                )));
            }
            let mut raw = vec![0u8; buf_len];
            if let Ok(frame) = reader.next_frame(&mut raw) {
                let (w, h, used) = (frame.width, frame.height, frame.buffer_size());
                let px = (w as usize).saturating_mul(h as usize);
                let maybe = if frame.bit_depth == png::BitDepth::Eight {
                    match frame.color_type {
                        png::ColorType::Rgba if used == px.saturating_mul(4) => {
                            raw.truncate(used);
                            Some((raw, true))
                        }
                        png::ColorType::Rgb if used == px.saturating_mul(3) => {
                            Some((expand_channels_to_rgba(&raw[..used], 3, px), false))
                        }
                        png::ColorType::Grayscale if used == px => {
                            Some((expand_channels_to_rgba(&raw[..used], 1, px), false))
                        }
                        png::ColorType::GrayscaleAlpha if used == px.saturating_mul(2) => {
                            Some((expand_channels_to_rgba(&raw[..used], 2, px), true))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some((rgba, has_alpha)) = maybe {
                    if let Ok(img) = DecodedImage::new_with_alpha(w, h, rgba, has_alpha) {
                        return Ok((img, icc));
                    }
                }
            }
        }
    }
    let img = decode_with_image_crate(ImageFormat::Png, bytes)?;
    let icc = extract_icc
        .then(|| {
            png::Decoder::new(Cursor::new(bytes))
                .read_info()
                .ok()
                .and_then(|r| {
                    r.info()
                        .icc_profile
                        .as_ref()
                        .map(|c| c.to_vec())
                        .or_else(|| hdr::png3::cicp_wide_gamut_icc(r.info()))
                })
        })
        .flatten();
    Ok((img, icc))
}

pub(crate) fn decode_jpeg_fast_with_icc(bytes: &[u8], extract_icc: bool) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let scan = scan_jpeg_headers_once(bytes);
    if scan.is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(format!(
            "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
            scan.width, scan.height
        )));
    }
    decode_jpeg_fast_with_scan(bytes, extract_icc, &scan)
}

pub(crate) fn decode_jpeg_for_hint_with_icc(
    bytes: &[u8],
    extract_icc: bool,
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let scan = scan_jpeg_headers_once(bytes);
    if scan.is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(format!(
            "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
            scan.width, scan.height
        )));
    }
    decode_jpeg_for_hint_with_scan(bytes, extract_icc, &scan, tier, target_edge_hint)
}

/// 计算缩略图/静止 LOD 在保证 `>= 2×` Lanczos3 采样支撑前提下可启用的 JPEG IDCT 降阶比例因子（1 / 2 / 4 / 8）。
pub(crate) fn jpeg_idct_prescale_min_dims(
    src_w: u32,
    src_h: u32,
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> Option<(u16, u16, u32)> {
    let edge = target_edge_hint.filter(|&e| e > 0)?;
    if src_w == 0 || src_h == 0 || src_w > u32::from(u16::MAX) || src_h > u32::from(u16::MAX) {
        return None;
    }
    let (target_w, target_h) = if edge <= 768 {
        let plan = super::thumb_policy::plan_thumb_geometry(src_w, src_h, edge, tier);
        if plan.is_cropped {
            return None;
        }
        (plan.target_w, plan.target_h)
    } else {
        let plan = super::thumb_generate::plan_lod_geometry(src_w, src_h, edge, 768);
        if plan.is_cropped {
            return None;
        }
        (plan.target_w, plan.target_h)
    };
    let min_w = target_w.saturating_mul(2).max(1);
    let min_h = target_h.saturating_mul(2).max(1);
    if src_w < min_w.saturating_mul(2) || src_h < min_h.saturating_mul(2) {
        return None;
    }
    let div = [8u32, 4, 2]
        .into_iter()
        .find(|&d| (src_w / d) >= min_w && (src_h / d) >= min_h)
        .unwrap_or(1);
    if div <= 1 {
        return None;
    }
    Some((min_w.min(u32::from(u16::MAX)) as u16, min_h.min(u32::from(u16::MAX)) as u16, div))
}

fn decode_jpeg_for_hint_with_scan(
    bytes: &[u8],
    extract_icc: bool,
    scan: &JpegHeaderScan,
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    if scan.width > 0 && scan.height > 0 {
        if let Some((req_w, req_h, _)) =
            jpeg_idct_prescale_min_dims(scan.width, scan.height, tier, target_edge_hint)
        {
            if let Some((scaled, icc)) = try_decode_jpeg_idct_scaled(bytes, extract_icc, scan, req_w, req_h) {
                return Ok((scaled, scan.width, scan.height, icc));
            }
        }
    }
    let (img, icc) = decode_jpeg_fast_with_scan(bytes, extract_icc, scan)?;
    let (nw, nh) = (img.width, img.height);
    Ok((img, nw, nh, icc))
}

fn try_decode_jpeg_idct_scaled(
    bytes: &[u8],
    extract_icc: bool,
    scan: &JpegHeaderScan,
    req_w: u16,
    req_h: u16,
) -> Option<(DecodedImage, Option<Vec<u8>>)> {
    use jpeg_decoder::PixelFormat;

    let mut dec = jpeg_decoder::Decoder::new(std::io::Cursor::new(bytes));
    dec.read_info().ok()?;
    let info = dec.info()?;
    if !matches!(info.pixel_format, PixelFormat::RGB24 | PixelFormat::L8) {
        return None;
    }
    if validate_decode_dims(u32::from(info.width), u32::from(info.height), "JPEG").is_err() {
        return None;
    }
    let (sw, sh) = dec.scale(req_w, req_h).ok()?;
    if sw >= info.width && sh >= info.height {
        return None;
    }
    let raw = dec.decode().ok()?;
    let icc = if !extract_icc {
        None
    } else if let Some(p) = dec.icc_profile().filter(|b| !b.is_empty()) {
        Some(p)
    } else if scan.has_app2_icc {
        super::decode_color::resolve_jpeg_rgb_icc(bytes, None)
    } else if scan.exif_adobe_rgb {
        let adobe = crate::color_core::ColorCore::global().adobe_rgb_icc_bytes();
        (!adobe.is_empty()).then(|| adobe.to_vec())
    } else {
        None
    };

    let px_count = (sw as usize).checked_mul(sh as usize)?;
    let mut rgba = Vec::with_capacity(px_count.checked_mul(4)?);
    match info.pixel_format {
        PixelFormat::RGB24 => {
            if raw.len() < px_count.checked_mul(3)? {
                return None;
            }
            for chunk in raw[..px_count * 3].chunks_exact(3) {
                rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
        }
        PixelFormat::L8 => {
            if raw.len() < px_count {
                return None;
            }
            for &g in &raw[..px_count] {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        _ => return None,
    }
    let img = DecodedImage::new_opaque(u32::from(sw), u32::from(sh), rgba).ok()?;
    Some((img, icc))
}

fn decode_jpeg_fast_with_scan(
    bytes: &[u8],
    extract_icc: bool,
    scan: &JpegHeaderScan,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

    let resolve_icc = |zune_icc: Option<Vec<u8>>| -> Option<Vec<u8>> {
        if !extract_icc {
            return None;
        }
        if let Some(icc) = zune_icc.filter(|b| !b.is_empty()) {
            return Some(icc);
        }
        if scan.has_app2_icc {
            return super::decode_color::resolve_jpeg_rgb_icc(bytes, None);
        }
        if scan.exif_adobe_rgb {
            let adobe = crate::color_core::ColorCore::global().adobe_rgb_icc_bytes();
            if !adobe.is_empty() {
                return Some(adobe.to_vec());
            }
        }
        None
    };

    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(MAX_DECODE_DIM as usize)
        .set_max_height(MAX_DECODE_DIM as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    if dec.decode_headers().is_ok() {
        if let Some(info) = dec.info() {
            validate_decode_dims(u32::from(info.width), u32::from(info.height), "JPEG")?;
        }
        match dec.input_colorspace() {
            Some(ColorSpace::CMYK) => {
                let icc_known = if scan.has_app2_icc { None } else { Some(None) };
                return Ok((
                    super::decode_color::decode_jpeg_cmyk_or_ycck_with_app14(
                        bytes,
                        false,
                        Some(scan.has_adobe_app14),
                        icc_known,
                    )?,
                    None,
                ));
            }
            Some(ColorSpace::YCCK) => {
                let icc_known = if scan.has_app2_icc { None } else { Some(None) };
                return Ok((
                    super::decode_color::decode_jpeg_cmyk_or_ycck_with_app14(
                        bytes,
                        true,
                        Some(scan.has_adobe_app14),
                        icc_known,
                    )?,
                    None,
                ));
            }
            _ => {
                let icc = resolve_icc(dec.icc_profile());
                if let (Ok(pixels), Some(info)) = (dec.decode(), dec.info()) {
                    if let Ok(img) = DecodedImage::new_opaque(u32::from(info.width), u32::from(info.height), pixels) {
                        return Ok((img, icc));
                    }
                }
            }
        }
    }
    let icc = resolve_icc(None);
    Ok((decode_with_image_crate(ImageFormat::Jpeg, bytes)?, icc))
}

/// 纯 Rust `moxcms` RGB ICC 转 sRGB RGBA8（广色域自动 OkLCh 软膝压缩；标准 sRGB 恒等零计算跳过）。
pub(crate) fn apply_rgb_icc_to_srgb_rgba8(rgba: &mut [u8], icc_bytes: &[u8]) {
    let _ = crate::color_core::convert_rgba8_icc_to_srgb8_inplace(rgba, icc_bytes);
}

pub(crate) fn is_identity_srgb_icc(icc: &[u8]) -> bool {
    crate::color_core::ColorCore::is_identity_srgb_icc(icc)
}

fn decode_with_image_crate(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES as u64);

    let make_reader = || -> MiaoResult<_> {
        let mut r = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| MiaoError::DecodeFailed(format!("无法探测图像格式: {e}")))?;
        r.limits(limits.clone());
        Ok(r)
    };
    if let Ok((w, h)) = make_reader()?.into_dimensions() {
        validate_decode_dims(w, h, fmt.ext())?;
    }
    let img = make_reader()?
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("{} 解码失败: {e}", fmt.ext())))?;
    let has_alpha = img.color().has_alpha();
    let rgba = img.to_rgba8();
    DecodedImage::new_with_alpha(rgba.width(), rgba.height(), rgba.into_raw(), has_alpha)
}

fn decode_svg_scaled(bytes: &[u8], target_edge_hint: Option<u32>) -> MiaoResult<(DecodedImage, u32, u32)> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 不是合法 UTF-8: {e}")))?;
    let tree = resvg::usvg::Tree::from_str(text, &resvg::usvg::Options::default())
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 解析失败: {e}")))?;

    let size = tree.size();
    let nat_w = size.width().round().max(1.0) as u32;
    let nat_h = size.height().round().max(1.0) as u32;
    if nat_w > MAX_DECODE_DIM || nat_h > MAX_DECODE_DIM {
        return Err(MiaoError::DecodeFailed(format!(
            "SVG 尺寸过大：{nat_w}×{nat_h}（上限 {MAX_DECODE_DIM}）"
        )));
    }

    let (w, h, sx, sy) = match target_edge_hint.filter(|&e| e > 0) {
        Some(edge) => {
            let scale = (f64::from(edge) / f64::from(nat_w.max(nat_h))).clamp(0.01, 16.0);
            let rw = ((f64::from(nat_w) * scale).round() as u32).clamp(1, MAX_DECODE_DIM);
            let rh = ((f64::from(nat_h) * scale).round() as u32).clamp(1, MAX_DECODE_DIM);
            (rw, rh, rw as f32 / size.width().max(1.0), rh as f32 / size.height().max(1.0))
        }
        None => (nat_w, nat_h, 1.0, 1.0),
    };
    validate_decode_dims(w, h, "SVG")?;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| MiaoError::DecodeFailed(format!("无法为 SVG {w}×{h} 分配像素缓冲")))?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(sx, sy), &mut pixmap.as_mut());

    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        match px[3] {
            0 => px[..3].fill(0),
            255 => {}
            a => {
                let af = f32::from(a) / 255.0;
                for ch in &mut px[..3] {
                    *ch = (f32::from(*ch) / af).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    Ok((DecodedImage::new(w, h, rgba)?, nat_w, nat_h))
}

/// 从 JPEG / PNG / WebP / TIFF 原始字节中零拷贝提取显式 EXIF Orientation（标签 `0x0112`）；缺失时返回 `None`。
pub(crate) fn extract_explicit_exif_orientation(fmt: ImageFormat, bytes: &[u8]) -> Option<u16> {
    let tiff = match fmt {
        ImageFormat::Jpeg => find_jpeg_exif_tiff(bytes),
        ImageFormat::Png => find_png_exif_tiff(bytes),
        ImageFormat::WebP => find_webp_exif_tiff(bytes),
        ImageFormat::Tiff => Some(bytes),
        _ => None,
    };
    tiff.and_then(parse_tiff_orientation).filter(|&o| (1..=8).contains(&o))
}

/// 从 JPEG / PNG / WebP / TIFF 原始字节中零拷贝提取 EXIF Orientation（标签 `0x0112`，默认 `1`）。
pub fn extract_exif_orientation(fmt: ImageFormat, bytes: &[u8]) -> u16 {
    extract_explicit_exif_orientation(fmt, bytes).unwrap_or(1)
}

fn find_jpeg_exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    let mut found = None;
    for_each_jpeg_marker(bytes, |seg| {
        if seg.marker == 0xE1 {
            if let Some(rest) = seg.payload.strip_prefix(b"Exif\0\0") {
                found = Some(rest);
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    });
    found
}

fn find_png_exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut i = 8usize;
    while i + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[i..i + 4].try_into().ok()?) as usize;
        let ctype = &bytes[i + 4..i + 8];
        let data_end = (i + 8).checked_add(len)?;
        let next = data_end.checked_add(4)?;
        if next > bytes.len() {
            break;
        }
        if ctype == b"eXIf" {
            return Some(&bytes[i + 8..data_end]);
        }
        if ctype == b"IEND" {
            break;
        }
        i = next;
    }
    None
}

fn find_webp_exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut i = 12usize;
    while i + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        let data_end = (i + 8).checked_add(len)?;
        if data_end > bytes.len() {
            break;
        }
        if &bytes[i..i + 4] == b"EXIF" {
            let chunk = &bytes[i + 8..data_end];
            return Some(chunk.strip_prefix(b"Exif\0\0").unwrap_or(chunk));
        }
        i = data_end.saturating_add(len & 1);
    }
    None
}

pub(crate) fn parse_tiff_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let end = o.checked_add(2)?;
        let b: [u8; 2] = tiff.get(o..end)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let end = o.checked_add(4)?;
        let b: [u8; 4] = tiff.get(o..end)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    if rd16(2)? != 42 {
        return None;
    }
    let ifd_off = rd32(4)? as usize;
    let count = (rd16(ifd_off)? as usize).min(256);
    for idx in 0..count {
        let base = ifd_off.checked_add(2)?.checked_add(idx.checked_mul(12)?)?;
        if base.checked_add(12)? > tiff.len() {
            break;
        }
        if rd16(base)? == 0x0112 {
            let field_type = rd16(base + 2)?;
            let val_count = rd32(base + 4)?;
            if val_count == 0 {
                return None;
            }
            return match field_type {
                3 => {
                    if val_count <= 2 {
                        rd16(base + 8)
                    } else {
                        rd16(rd32(base + 8)? as usize)
                    }
                }
                4 => {
                    if val_count == 1 {
                        rd32(base + 8).map(|v| v as u16)
                    } else {
                        rd32(rd32(base + 8)? as usize).map(|v| v as u16)
                    }
                }
                _ => None,
            };
        }
    }
    None
}

/// 按 EXIF Orientation（1..=8）将任意多通道交错像素缓冲旋转/翻转到正向显示朝向。
pub(crate) fn orient_interleaved<T: Copy + Default>(
    data: Vec<T>,
    width: u32,
    height: u32,
    channels: usize,
    orientation: u16,
) -> (Vec<T>, u32, u32) {
    if !matches!(orientation, 2..=8) || channels == 0 {
        return (data, width, height);
    }
    let (w, h) = (width as usize, height as usize);
    let expected = match w.checked_mul(h).and_then(|n| n.checked_mul(channels)) {
        Some(n) if n == data.len() && w > 0 && h > 0 => n,
        _ => return (data, width, height),
    };
    let (dw, dh) = if matches!(orientation, 5..=8) { (h, w) } else { (w, h) };
    let mut out = vec![T::default(); expected];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (h - 1 - y, x),
                7 => (h - 1 - y, w - 1 - x),
                8 => (y, w - 1 - x),
                _ => (x, y),
            };
            let s = (y * w + x) * channels;
            let d = (dy * dw + dx) * channels;
            out[d..d + channels].copy_from_slice(&data[s..s + channels]);
        }
    }
    (out, dw as u32, dh as u32)
}

/// 按 EXIF Orientation（1..=8）将 `DecodedImage` 旋转/翻转到正向显示朝向。
pub fn apply_exif_orientation(img: DecodedImage, orientation: u16) -> DecodedImage {
    let has_alpha = img.has_alpha;
    let (rgba, width, height) = orient_interleaved(img.rgba, img.width, img.height, 4, orientation);
    DecodedImage { width, height, rgba, has_alpha }
}

pub fn read_probe(path: &std::path::Path) -> MiaoResult<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; MAGIC_PROBE_LEN];
    let n = f.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

pub fn decode_file(path: &std::path::Path) -> MiaoResult<(ImageFormat, DecodedImage)> {
    let probe = read_probe(path)?;
    let fmt = super::format::detect_format(path, &probe)?;
    let bytes = std::fs::read(path)?;
    Ok((fmt, decode(fmt, &bytes)?))
}

#[cfg(test)]
#[path = "decode_tests.rs"]
mod tests;
