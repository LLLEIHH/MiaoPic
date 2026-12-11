//! 统一解码入口（Tier 1 纯 Rust 通道，支持双档位加速、延迟 ICC 转换、EXIF 方向校正与 OOM 上限防线）。

use std::io::Cursor;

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
                        fmt, Some("pdf"), bytes, target_edge_hint, hdr_op,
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
                        fmt, Some("ai"), bytes, target_edge_hint, hdr_op,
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
            let img = super::psd::decode(bytes)?.image;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Exr => {
            match hdr::exr::decode_exr(bytes).and_then(|h| h.to_srgb_rgba8(hdr_op, 0.0)) {
                Ok(img) => {
                    let (nw, nh) = (img.width, img.height);
                    Ok((img, nw, nh, None))
                }
                Err(l1_err) => {
                    if let Some(Ok(res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        fmt, Some("exr"), bytes, target_edge_hint, hdr_op,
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
            if let Some((pw, ph)) = probe_fast_dimensions(fmt, bytes) {
                if pw > MAX_DECODE_DIM || ph > MAX_DECODE_DIM || (pw as usize).saturating_mul(ph as usize) > MAX_DECODE_PIXELS {
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
            }
            if let Some(hdr_img) = hdr::png3::decode_png_hdr(bytes)? {
                return finish_oriented(fmt, bytes, hdr_img.to_srgb_rgba8(hdr_op, 0.0)?, None);
            }
            let (img, icc) = decode_png_fast_with_icc(bytes, true)?;
            finish_oriented(fmt, bytes, img, icc)
        }
        ImageFormat::Jpeg => {
            if let Some((jw, jh)) = probe_fast_dimensions(fmt, bytes) {
                if jw > MAX_DECODE_DIM || jh > MAX_DECODE_DIM || (jw as usize).saturating_mul(jh as usize) > MAX_DECODE_PIXELS {
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
            }
            let (img, icc) = if hdr::ultrahdr::probe_ultrahdr(bytes).is_some() {
                // Ultra HDR SDR Base（常为 Display P3）在性能档与质量档均须提取 Base ICC 转 sRGB8
                hdr::ultrahdr::decode_ultrahdr_sdr_base_with_icc(bytes, true)?
            } else {
                decode_jpeg_fast_with_icc(bytes, true)?
            };
            finish_oriented(fmt, bytes, img, icc)
        }
        ImageFormat::WebP => {
            if let Some((ww, wh)) = probe_fast_dimensions(fmt, bytes) {
                if ww > MAX_DECODE_DIM || wh > MAX_DECODE_DIM || (ww as usize).saturating_mul(wh as usize) > MAX_DECODE_PIXELS {
                    return super::tile_engine::decode_oversized_overview_bytes(
                        fmt,
                        bytes,
                        target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                    );
                }
            }
            let img = decode_webp_fast(bytes)?;
            let icc = crate::color_core::extract_webp_icc(bytes);
            finish_oriented(fmt, bytes, img, icc)
        }
        ImageFormat::Tiff => {
            if let Ok(mut d) = tiff::decoder::Decoder::new(Cursor::new(bytes)) {
                if let Ok((tw, th)) = d.dimensions() {
                    if tw > MAX_DECODE_DIM || th > MAX_DECODE_DIM || (tw as usize).saturating_mul(th as usize) > MAX_DECODE_PIXELS {
                        return super::tile_engine::decode_oversized_overview_bytes(
                            fmt,
                            bytes,
                            target_edge_hint.unwrap_or(super::tile_engine::DEFAULT_OVERVIEW_MAX_EDGE),
                        );
                    }
                }
            }
            if let Some(hdr_img) = hdr::tiff_hdr::decode_tiff_hdr(bytes)? {
                return finish_oriented(fmt, bytes, hdr_img.to_srgb_rgba8(hdr_op, 0.0)?, None);
            }
            let (managed_img, deferred_icc) = super::decode_color::try_decode_tiff_color_managed(bytes)?;
            let img = match managed_img {
                Some(im) => im,
                None => decode_with_image_crate(fmt, bytes)?,
            };
            finish_oriented(fmt, bytes, img, deferred_icc)
        }
        ImageFormat::CameraRaw => {
            if let Some(embedded) = hdr::raw::extract_raw_embedded_jpeg(bytes) {
                if let Ok((img, icc)) = decode_jpeg_fast_with_icc(embedded, true) {
                    return finish_oriented(ImageFormat::Jpeg, embedded, img, icc);
                }
            }
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, Some("raw"), bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            let img = hdr::raw::decode_camera_raw_linear("raw", bytes)?.to_srgb_rgba8(hdr_op, 0.0)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Avif => {
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, None, bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            hdr::avif::decode_avif_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Jxl => {
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, None, bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            hdr::jxl::decode_jxl_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Heif => {
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, None, bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            hdr::heif::decode_heif_srgb8_with_icc(bytes, hdr_op)
        }
        ImageFormat::Dds => {
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, Some("dds"), bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            let img = hdr::dds::decode_dds_srgb8(bytes, hdr_op)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Tga => {
            if let Some(res) = super::l3_dispatch::try_decode_srgb8_with_icc(
                fmt, Some("tga"), bytes, target_edge_hint, hdr_op,
            ) {
                return res;
            }
            let img = hdr::dds::decode_tga_srgb8(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        other => {
            let img = decode_with_image_crate(other, bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
    }
}

/// 快速探测常规位图头部尺寸（自动结合 EXIF Orientation 校正横竖边长）。
pub fn probe_fast_dimensions(fmt: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let raw_dims = match fmt {
        ImageFormat::WebP => super::router::webp_dimensions(bytes),
        ImageFormat::Png => {
            let r = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
            Some((r.info().width, r.info().height))
        }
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

/// 静态 WebP 走 `libwebp` SIMD 解码；动图或异常回退 `image` crate（解码前先验尺寸上限防 OOM）。
pub fn decode_webp_fast(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    if let Some((w, h)) = super::router::webp_dimensions(bytes) {
        validate_decode_dims(w, h, "WebP")?;
    }
    if let Some(wimg) = webp::Decoder::new(bytes).decode() {
        let (w, h, raw) = (wimg.width(), wimg.height(), &*wimg);
        let px = (w as usize).saturating_mul(h as usize);
        if raw.len() == px.saturating_mul(4) {
            return DecodedImage::new_with_alpha(w, h, raw.to_vec(), true);
        }
        if raw.len() == px.saturating_mul(3) {
            return DecodedImage::new_opaque(w, h, expand_channels_to_rgba(raw, 3, px));
        }
    }
    decode_with_image_crate(ImageFormat::WebP, bytes)
}

pub(crate) fn decode_png_fast_with_icc(bytes: &[u8], extract_icc: bool) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    if let Ok(mut reader) = decoder.read_info() {
        validate_decode_dims(reader.info().width, reader.info().height, "PNG")?;
        let icc = extract_icc
            .then(|| reader.info().icc_profile.as_ref().map(|c| c.to_vec()))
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
                .and_then(|r| r.info().icc_profile.as_ref().map(|c| c.to_vec()))
        })
        .flatten();
    Ok((img, icc))
}

pub(crate) fn decode_jpeg_fast_with_icc(bytes: &[u8], extract_icc: bool) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

    let head = &bytes[..bytes.len().min(super::mem_budget::HEADER_PRECHECK_BYTES)];
    let pre = super::mem_budget::precheck_image_header_bytes(ImageFormat::Jpeg, head);
    if pre.is_progressive_jpeg_bomb() {
        return Err(MiaoError::DecodeFailed(format!(
            "已拦截畸形超大 Progressive JPEG（{}×{}），禁止全量 DCT 系数分配",
            pre.width, pre.height
        )));
    }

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
                return Ok((super::decode_color::decode_jpeg_cmyk_or_ycck(bytes, false)?, None));
            }
            Some(ColorSpace::YCCK) => {
                return Ok((super::decode_color::decode_jpeg_cmyk_or_ycck(bytes, true)?, None));
            }
            _ => {
                let icc = extract_icc
                    .then(|| super::decode_color::resolve_jpeg_rgb_icc(bytes, dec.icc_profile()))
                    .flatten();
                if let (Ok(pixels), Some(info)) = (dec.decode(), dec.info()) {
                    if let Ok(img) = DecodedImage::new_opaque(u32::from(info.width), u32::from(info.height), pixels) {
                        return Ok((img, icc));
                    }
                }
            }
        }
    }
    let icc = extract_icc
        .then(|| super::decode_color::resolve_jpeg_rgb_icc(bytes, None))
        .flatten();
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

/// 从 JPEG / PNG / WebP / TIFF 原始字节中零拷贝提取 EXIF Orientation（标签 `0x0112`，默认 `1`）。
pub fn extract_exif_orientation(fmt: ImageFormat, bytes: &[u8]) -> u16 {
    let tiff = match fmt {
        ImageFormat::Jpeg => find_jpeg_exif_tiff(bytes),
        ImageFormat::Png => find_png_exif_tiff(bytes),
        ImageFormat::WebP => find_webp_exif_tiff(bytes),
        ImageFormat::Tiff => Some(bytes),
        _ => None,
    };
    tiff.and_then(parse_tiff_orientation).filter(|&o| (1..=8).contains(&o)).unwrap_or(1)
}

fn find_jpeg_exif_tiff(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            break;
        }
        if marker == 0xE1 {
            if let Some(rest) = bytes[i + 2..i + seg_len].strip_prefix(b"Exif\0\0") {
                return Some(rest);
            }
        }
        i += seg_len;
    }
    None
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

fn parse_tiff_orientation(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(o..o + 2)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(o..o + 4)?.try_into().ok()?;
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
            return if rd16(base + 2)? == 3 { rd16(base + 8) } else { rd32(base + 8).map(|v| v as u16) };
        }
    }
    None
}

/// 按 EXIF Orientation（1..=8）将 `DecodedImage` 旋转/翻转到正向显示朝向。
pub fn apply_exif_orientation(img: DecodedImage, orientation: u16) -> DecodedImage {
    if !matches!(orientation, 2..=8) {
        return img;
    }
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.rgba.len() != w.saturating_mul(h).saturating_mul(4) {
        return img;
    }
    let (dw, dh) = if matches!(orientation, 5..=8) { (h, w) } else { (w, h) };
    let mut out = vec![0u8; img.rgba.len()];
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
            let (s, d) = ((y * w + x) * 4, (dy * dw + dx) * 4);
            out[d..d + 4].copy_from_slice(&img.rgba[s..s + 4]);
        }
    }
    DecodedImage { width: dw as u32, height: dh as u32, rgba: out, has_alpha: img.has_alpha }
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
