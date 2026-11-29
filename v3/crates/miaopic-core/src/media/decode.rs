//! 统一解码入口（Tier 1 纯 Rust 通道，含 9 种 HDR 格式的快速 SDR 输出路径）。
//!
//! 所有格式最终收敛到 [`DecodedImage`]（sRGB RGBA8 + 原始尺寸），
//! 供 [`crate::media::resize`] 统一缩放与 WebP 缓存编码。
//! Lightbox 真 HDR 浮点路径由 [`super::hdr`] 与 [`super::router_hdr`] 直接产出 `RGBA16F`。

use std::io::Cursor;

use crate::error::{MiaoError, MiaoResult};

use super::format::{ImageFormat, MAGIC_PROBE_LEN};
use super::hdr::{self, ToneMapOperator};

/// 解码后的图像：RGBA8 交错像素。
#[derive(Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// 长度必须 === width * height * 4
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for DecodedImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.rgba.len())
            .finish()
    }
}

impl DecodedImage {
    /// 构造并校验长度一致性。
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> MiaoResult<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| {
                MiaoError::DecodeFailed(format!("图像尺寸溢出：{width}×{height}"))
            })?;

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

/// 解码一张图为 8-bit sRGB RGBA8（HDR 格式自动按范式执行色调映射或取 SDR 底图）。
pub fn decode(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("文件内容为空".into()));
    }

    match fmt {
        ImageFormat::Svg => decode_svg(bytes),
        ImageFormat::PsdRgb8 => decode_psd(bytes),
        ImageFormat::Exr => {
            let hdr_img = hdr::exr::decode_exr(bytes)?;
            hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)
        }
        ImageFormat::RadianceHdr => {
            let hdr_img = hdr::raw::decode_radiance_hdr(bytes)?;
            hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)
        }
        ImageFormat::Jxr => hdr::jxr::decode_jxr_srgb(bytes),
        ImageFormat::Png => {
            if let Some(hdr_img) = hdr::png3::decode_png_hdr(bytes)? {
                return hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0);
            }
            decode_with_image_crate(ImageFormat::Png, bytes)
        }
        ImageFormat::Jpeg => {
            // Ultra HDR JPEG：缩略图与常规 SDR 预览直接使用原汁原味的 SDR 主图（零色调映射偏差）
            if hdr::ultrahdr::probe_ultrahdr(bytes).is_some() {
                return hdr::ultrahdr::decode_ultrahdr_sdr_base(bytes);
            }
            decode_with_image_crate(ImageFormat::Jpeg, bytes)
        }
        ImageFormat::Tiff => {
            if let Some(hdr_img) = hdr::tiff_hdr::decode_tiff_hdr(bytes)? {
                return hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0);
            }
            decode_with_image_crate(ImageFormat::Tiff, bytes)
        }
        ImageFormat::CameraRaw => {
            // 相机 RAW 瀑布流极速通道：提取内嵌高清 JPEG 预览图；缺失时自动回落 Tier 2 LibRaw
            if let Some(embedded_jpeg) = hdr::raw::extract_raw_embedded_jpeg(bytes) {
                if let Ok(img) = decode_with_image_crate(ImageFormat::Jpeg, embedded_jpeg) {
                    return Ok(img);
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
        other => decode_with_image_crate(other, bytes),
    }
}

/// 用 `image` crate 解码常规位图格式。
fn decode_with_image_crate(fmt: ImageFormat, bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| MiaoError::DecodeFailed(format!("无法探测图像格式: {e}")))?;

    let img = reader
        .decode()
        .map_err(|e| MiaoError::DecodeFailed(format!("{} 解码失败: {e}", fmt.ext())))?;

    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    DecodedImage::new(w, h, rgba.into_raw())
}

fn decode_psd(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    super::psd::decode(bytes).map(|d| d.image)
}

fn decode_svg(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 不是合法 UTF-8: {e}")))?;

    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(text, &opt)
        .map_err(|e| MiaoError::DecodeFailed(format!("SVG 解析失败: {e}")))?;

    let size = tree.size();
    let w = size.width().round().max(1.0) as u32;
    let h = size.height().round().max(1.0) as u32;

    let max_side: u32 = 16_384;
    if w > max_side || h > max_side {
        return Err(MiaoError::DecodeFailed(format!(
            "SVG 尺寸过大：{w}×{h}（上限 {max_side}）"
        )));
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(|| {
        MiaoError::DecodeFailed(format!("无法为 SVG {w}×{h} 分配像素缓冲"))
    })?;

    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    let mut rgba = pixmap.take();
    demultiply_alpha(&mut rgba);

    DecodedImage::new(w, h, rgba)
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
