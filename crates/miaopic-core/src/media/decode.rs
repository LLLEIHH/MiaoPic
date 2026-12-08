//! 统一解码入口（Tier 1 纯 Rust 通道，支持双档位分级加速、ICC 色彩管理与 HDR 映射）。
//!
//! 对齐 `docs/qt_6_quick_rust-缩略图方案.md` §3.1 / §5.2：
//! - **JPEG**：优先走 `zune-jpeg` SIMD 直出 RGBA8；质量档应用内嵌 ICC，性能档跳过复杂 ICC 转换；
//! - **WebP**：静态 WebP 优先走 `libwebp` SIMD 解码（显著加速磁盘缓存缩略图读取）；
//! - **PNG**：HDR PNG 3rd 按档位选 `FastReinhard` / `Auto(BT.2390)`；质量档对广色域 `iCCP` 做 lcms2 转换；
//! - **SVG**：支持按目标边长直接光栅化，避免超大画布冗余光栅化后再降采样；
//! - **PSD / RAW**：PSD 跳过图层直读复合数据；RAW 优先提取内嵌 EXIF JPEG 预览图。

use std::io::Cursor;

use crate::error::{MiaoError, MiaoResult};

use super::format::{ImageFormat, MAGIC_PROBE_LEN};
use super::hdr::{self, ToneMapOperator};
use super::thumb_policy::ThumbTier;

/// 解码后的图像：RGBA8 交错像素（直通 Alpha）。
#[derive(Clone, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// 长度必须 === width * height * 4
    pub rgba: Vec<u8>,
    /// 透明通道提示：`false` 表示解码器保证所有像素 `a == 255`（跳过缩放/预乘全图扫描与缓冲克隆）；
    /// `true` 表示可能存在透明或半透明像素。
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
    /// 构造并校验长度一致性（默认保守标记 `has_alpha = true`）。
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> MiaoResult<Self> {
        Self::new_with_alpha(width, height, rgba, true)
    }

    /// 构造已知全不透明（`a == 255`）的图像（如 JPEG / RGB PNG / 无透明 PSD），免去后续全像素 alpha 扫描。
    pub fn new_opaque(width: u32, height: u32, rgba: Vec<u8>) -> MiaoResult<Self> {
        Self::new_with_alpha(width, height, rgba, false)
    }

    /// 构造并显式声明透明通道标志。
    pub fn new_with_alpha(
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        has_alpha: bool,
    ) -> MiaoResult<Self> {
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
            return Err(MiaoError::DecodeFailed(format!(
                "图像尺寸非法：{width}×{height}"
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
            has_alpha,
        })
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// 宽高比（宽/高）。宽高均非零已由构造函数保证。
    pub fn aspect_ratio(&self) -> f64 {
        f64::from(self.width) / f64::from(self.height)
    }
}

/// 解码一张图为 8-bit sRGB RGBA8（默认质量档：完整 HDR 色调映射与 ICC 转换）。
pub fn decode(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    decode_for_tier(fmt, bytes, ThumbTier::Quality, None).map(|(img, _, _)| img)
}

/// 按渲染档位与可选目标边长解码，返回 `(解码像素, 原图自然宽, 原图自然高)`。
pub fn decode_for_tier(
    fmt: ImageFormat,
    bytes: &[u8],
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    let (mut img, nw, nh, icc) = decode_raw_with_icc(fmt, bytes, tier, target_edge_hint)?;
    if tier.is_quality() {
        if let Some(icc_bytes) = icc {
            apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
        }
    }
    Ok((img, nw, nh))
}

/// 解码图像并延迟返回内嵌 RGB ICC Profile（供 Lightbox / 预览路径「先缩放到目标尺寸、再做 ICC 色彩转换」，
/// 避免在 24MP+ 全分辨率上逐像素执行单线程 lcms2 转换）。
pub(crate) fn decode_raw_with_icc(
    fmt: ImageFormat,
    bytes: &[u8],
    tier: ThumbTier,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("文件内容为空".into()));
    }

    let hdr_op = if tier.is_quality() {
        ToneMapOperator::Auto
    } else {
        ToneMapOperator::FastReinhard
    };

    match fmt {
        ImageFormat::Svg => {
            let (img, nw, nh) = decode_svg_scaled(bytes, target_edge_hint)?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::PsdRgb8 => {
            let img = super::psd::decode(bytes).map(|d| d.image)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Exr => {
            let hdr_img = hdr::exr::decode_exr(bytes)?;
            let (nw, nh) = (hdr_img.width, hdr_img.height);
            let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::RadianceHdr => {
            let hdr_img = hdr::raw::decode_radiance_hdr(bytes)?;
            let (nw, nh) = (hdr_img.width, hdr_img.height);
            let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
            Ok((img, nw, nh, None))
        }
        ImageFormat::Jxr => {
            let img = hdr::jxr::decode_jxr_srgb(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Png => {
            if let Some(hdr_img) = hdr::png3::decode_png_hdr(bytes)? {
                let (nw, nh) = (hdr_img.width, hdr_img.height);
                let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
                return Ok((img, nw, nh, None));
            }
            let (img, icc) = decode_png_fast_with_icc(bytes, tier.is_quality())?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, icc))
        }
        ImageFormat::Jpeg => {
            if hdr::ultrahdr::probe_ultrahdr(bytes).is_some() {
                let (img, icc) =
                    hdr::ultrahdr::decode_ultrahdr_sdr_base_with_icc(bytes, tier.is_quality())?;
                let (nw, nh) = (img.width, img.height);
                return Ok((img, nw, nh, icc));
            }
            let (img, icc) = decode_jpeg_fast_with_icc(bytes, tier.is_quality())?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, icc))
        }
        ImageFormat::WebP => {
            let img = decode_webp_fast(bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::Tiff => {
            if let Some(hdr_img) = hdr::tiff_hdr::decode_tiff_hdr(bytes)? {
                let (nw, nh) = (hdr_img.width, hdr_img.height);
                let img = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
                return Ok((img, nw, nh, None));
            }
            let img = decode_with_image_crate(ImageFormat::Tiff, bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
        ImageFormat::CameraRaw => {
            if let Some(embedded_jpeg) = hdr::raw::extract_raw_embedded_jpeg(bytes) {
                if let Ok((img, icc)) = decode_jpeg_fast_with_icc(embedded_jpeg, tier.is_quality()) {
                    let (nw, nh) = (img.width, img.height);
                    return Ok((img, nw, nh, icc));
                }
            }
            Err(MiaoError::UnsupportedFormat(
                "格式 .raw 未含可直读内嵌预览，需要「全格式增强插件」(ImageMagick / LibRaw) 解码"
                    .into(),
            ))
        }
        ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl => {
            Err(MiaoError::UnsupportedFormat(format!(
                "格式 .{} 需要「全格式增强插件」(ImageMagick) 才能预览",
                fmt.ext()
            )))
        }
        other => {
            let img = decode_with_image_crate(other, bytes)?;
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh, None))
        }
    }
}

/// 快速探测常规位图的头部尺寸（不解像素，用于直通跳过规则快速判定）。
pub fn probe_fast_dimensions(fmt: ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    match fmt {
        ImageFormat::WebP => super::router::webp_dimensions(bytes),
        ImageFormat::Png => {
            let reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
            let info = reader.info();
            Some((info.width, info.height))
        }
        ImageFormat::Jpeg => {
            use zune_jpeg::zune_core::bytestream::ZCursor;
            let mut dec = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
            dec.decode_headers().ok()?;
            let info = dec.info()?;
            Some((u32::from(info.width), u32::from(info.height)))
        }
        ImageFormat::Bmp => {
            let r = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            r.into_dimensions().ok()
        }
        _ => None,
    }
}

/// 静态 WebP 走 `libwebp` C SIMD 极速解码；动图或异常回退 `image` crate。
pub fn decode_webp_fast(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    if let Some(wimg) = webp::Decoder::new(bytes).decode() {
        let w = wimg.width();
        let h = wimg.height();
        let raw = &*wimg;
        let expected_rgba = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let expected_rgb = (w as usize).saturating_mul(h as usize).saturating_mul(3);
        if raw.len() == expected_rgba {
            return DecodedImage::new_with_alpha(w, h, raw.to_vec(), true);
        }
        if raw.len() == expected_rgb {
            let mut rgba = Vec::with_capacity(expected_rgba);
            for rgb in raw.chunks_exact(3) {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            return DecodedImage::new_opaque(w, h, rgba);
        }
    }
    decode_with_image_crate(ImageFormat::WebP, bytes)
}

/// PNG 单次零冗余解码直出 RGBA8，同时提取内嵌 `iCCP` 延迟转换（避免二次读头与中间格式深拷贝）。
fn decode_png_fast_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    if let Ok(mut reader) = decoder.read_info() {
        let icc = if extract_icc {
            reader.info().icc_profile.as_ref().map(|cow| cow.to_vec())
        } else {
            None
        };
        if let Some(buf_len) = reader.output_buffer_size() {
            let mut raw = vec![0u8; buf_len];
            if let Ok(frame) = reader.next_frame(&mut raw) {
                let w = frame.width;
                let h = frame.height;
                let used = frame.buffer_size();
                let data = &raw[..used];
                let pixel_count = (w as usize).saturating_mul(h as usize);
                let maybe_rgba: Option<(Vec<u8>, bool)> = match (frame.color_type, frame.bit_depth) {
                    (png::ColorType::Rgba, png::BitDepth::Eight)
                        if used == pixel_count.saturating_mul(4) =>
                    {
                        raw.truncate(used);
                        Some((raw, true))
                    }
                    (png::ColorType::Rgb, png::BitDepth::Eight)
                        if used == pixel_count.saturating_mul(3) =>
                    {
                        let mut rgba = Vec::with_capacity(pixel_count * 4);
                        for rgb in data.chunks_exact(3) {
                            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                        }
                        Some((rgba, false))
                    }
                    (png::ColorType::Grayscale, png::BitDepth::Eight) if used == pixel_count => {
                        let mut rgba = Vec::with_capacity(pixel_count * 4);
                        for &g in data {
                            rgba.extend_from_slice(&[g, g, g, 255]);
                        }
                        Some((rgba, false))
                    }
                    (png::ColorType::GrayscaleAlpha, png::BitDepth::Eight)
                        if used == pixel_count.saturating_mul(2) =>
                    {
                        let mut rgba = Vec::with_capacity(pixel_count * 4);
                        for ga in data.chunks_exact(2) {
                            rgba.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
                        }
                        Some((rgba, true))
                    }
                    _ => None,
                };
                if let Some((rgba, has_alpha)) = maybe_rgba {
                    if let Ok(img) = DecodedImage::new_with_alpha(w, h, rgba, has_alpha) {
                        return Ok((img, icc));
                    }
                }
            }
        }
    }
    let img = decode_with_image_crate(ImageFormat::Png, bytes)?;
    let icc = if extract_icc {
        extract_png_icc(bytes)
    } else {
        None
    };
    Ok((img, icc))
}

/// JPEG SIMD 极速直出 RGBA8（`zune-jpeg`）；CMYK/YCCK 自动回落 `image` crate，可选延迟返回内嵌 RGB ICC。
fn decode_jpeg_fast_with_icc(
    bytes: &[u8],
    extract_icc: bool,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    if dec.decode_headers().is_ok() {
        let in_cs = dec.input_colorspace();
        let is_cmyk = matches!(in_cs, Some(ColorSpace::CMYK | ColorSpace::YCCK));
        if !is_cmyk {
            let icc = if extract_icc { dec.icc_profile() } else { None };
            if let Ok(pixels) = dec.decode() {
                if let Some(info) = dec.info() {
                    let (w, h) = (u32::from(info.width), u32::from(info.height));
                    if let Ok(img) = DecodedImage::new_opaque(w, h, pixels) {
                        return Ok((img, icc));
                    }
                }
            }
        }
    }
    let img = decode_with_image_crate(ImageFormat::Jpeg, bytes)?;
    Ok((img, None))
}

fn extract_png_icc(bytes: &[u8]) -> Option<Vec<u8>> {
    let reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    reader.info().icc_profile.as_ref().map(|cow| cow.to_vec())
}

/// 质量档 RGB ICC（如 Display P3 / AdobeRGB）转 sRGB RGBA8（基于 lcms2 `NO_CACHE` + Rayon 多核并行；标准 sRGB 恒等跳过）。
pub(crate) fn apply_rgb_icc_to_srgb_rgba8(rgba: &mut [u8], icc_bytes: &[u8]) {
    if icc_bytes.is_empty() || rgba.is_empty() || rgba.len() % 4 != 0 {
        return;
    }
    if is_identity_srgb_icc(icc_bytes) {
        return;
    }
    let ctx = lcms2::ThreadContext::new();
    let Ok(src_profile) = lcms2::Profile::new_icc_context(&ctx, icc_bytes) else {
        return;
    };
    if src_profile.color_space() != lcms2::ColorSpaceSignature::RgbData {
        return;
    }
    let dst_profile = lcms2::Profile::new_srgb_context(&ctx);
    let Ok(transform) = lcms2::Transform::<
        [u8; 4],
        [u8; 4],
        lcms2::ThreadContext,
        lcms2::DisallowCache,
    >::new_flags_context(
        &ctx,
        &src_profile,
        lcms2::PixelFormat::RGBA_8,
        &dst_profile,
        lcms2::PixelFormat::RGBA_8,
        lcms2::Intent::Perceptual,
        lcms2::Flags::COPY_ALPHA | lcms2::Flags::NO_CACHE,
    ) else {
        return;
    };
    let pixels: &mut [[u8; 4]] = bytemuck_cast_rgba_mut(rgba);
    if pixels.len() >= 65_536 {
        use rayon::prelude::*;
        pixels.par_chunks_mut(16_384).for_each(|chunk| {
            transform.transform_in_place(chunk);
        });
    } else {
        transform.transform_in_place(pixels);
    }
}

/// 快速判定内嵌 ICC 描述是否为标准 sRGB（跳过无意义的 sRGB → sRGB 逐像素变换）。
pub(crate) fn is_identity_srgb_icc(icc: &[u8]) -> bool {
    let Some(desc) = hdr::extract_icc_description_ascii(icc) else {
        return false;
    };
    let lower = desc.to_ascii_lowercase();
    let mentions_srgb = lower.contains("srgb") || lower.contains("iec61966-2.1");
    let mentions_wide_or_hdr = lower.contains("p3")
        || lower.contains("adobe")
        || lower.contains("prophoto")
        || lower.contains("2020")
        || lower.contains("2100")
        || lower.contains("linear")
        || lower.contains("pq")
        || lower.contains("hlg")
        || lower.contains("scrgb");
    mentions_srgb && !mentions_wide_or_hdr
}

fn bytemuck_cast_rgba_mut(rgba: &mut [u8]) -> &mut [[u8; 4]] {
    let len = rgba.len() / 4;
    // SAFETY: 长度已校验为 4 的倍数且 [u8; 4] 对齐要求为 1。
    unsafe { std::slice::from_raw_parts_mut(rgba.as_mut_ptr().cast::<[u8; 4]>(), len) }
}

/// 用 `image` crate 解码常规位图格式。
fn decode_with_image_crate(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| MiaoError::DecodeFailed(format!("无法探测图像格式: {e}")))?;

    let img = reader
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("{} 解码失败: {e}", fmt.ext())))?;

    let has_alpha = img.color().has_alpha();
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    DecodedImage::new_with_alpha(w, h, rgba.into_raw(), has_alpha)
}

fn decode_svg_scaled(
    bytes: &[u8],
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 不是合法 UTF-8: {e}")))?;

    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(text, &opt)
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 解析失败: {e}")))?;

    let size = tree.size();
    let nat_w = size.width().round().max(1.0) as u32;
    let nat_h = size.height().round().max(1.0) as u32;

    let max_side: u32 = 16_384;
    if nat_w > max_side || nat_h > max_side {
        return Err(MiaoError::DecodeFailed(format!(
            "SVG 尺寸过大：{nat_w}×{nat_h}（上限 {max_side}）"
        )));
    }

    let (w, h, sx, sy) = match target_edge_hint.filter(|&e| e > 0) {
        Some(edge) => {
            let long_f = f64::from(nat_w.max(nat_h));
            let scale = (f64::from(edge) / long_f).clamp(0.01, 16.0);
            let rw = ((f64::from(nat_w) * scale).round() as u32).clamp(1, max_side);
            let rh = ((f64::from(nat_h) * scale).round() as u32).clamp(1, max_side);
            (
                rw,
                rh,
                (rw as f32) / size.width().max(1.0),
                (rh as f32) / size.height().max(1.0),
            )
        }
        None => (nat_w, nat_h, 1.0, 1.0),
    };

    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| MiaoError::DecodeFailed(format!("无法为 SVG {w}×{h} 分配像素缓冲")))?;

    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );

    let mut rgba = pixmap.take();
    demultiply_alpha(&mut rgba);

    Ok((DecodedImage::new(w, h, rgba)?, nat_w, nat_h))
}

fn demultiply_alpha(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a != 255 {
            let af = f32::from(a) / 255.0;
            px[0] = ((f32::from(px[0]) / af).round()).clamp(0.0, 255.0) as u8;
            px[1] = ((f32::from(px[1]) / af).round()).clamp(0.0, 255.0) as u8;
            px[2] = ((f32::from(px[2]) / af).round()).clamp(0.0, 255.0) as u8;
        }
    }
}

/// 读取文件前若干字节用于格式判定。
pub fn read_probe(path: &std::path::Path) -> MiaoResult<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = vec![0u8; MAGIC_PROBE_LEN];
    let n = f.read(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

/// 从磁盘读取并解码（便捷函数，供测试与单文件场景使用）。
pub fn decode_file(path: &std::path::Path) -> MiaoResult<(ImageFormat, DecodedImage)> {
    let probe = read_probe(path)?;
    let fmt = super::format::detect_format(path, &probe)?;
    let bytes = std::fs::read(path)?;
    let img = decode(fmt, &bytes)?;
    Ok((fmt, img))
}

#[cfg(test)]
#[path = "decode_tests.rs"]
mod tests;
