//! 局部区域裁剪与标准视觉输入渲染（复用 L1/L2 管线，支持 PSD/RAW/HDR/AVIF/JXL/EXR 色调映射与 ICC 转 sRGB）。

use std::path::Path;

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::format;
use super::resize;
use super::thumb_policy::ThumbTier;

/// 归一化裁剪框（均限制在 `[0.0, 1.0]`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizedCropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormalizedCropRect {
    pub fn sanitized(self) -> MiaoResult<Self> {
        if !self.x.is_finite() || !self.y.is_finite() || !self.w.is_finite() || !self.h.is_finite() {
            return Err(MiaoError::InvalidArgs("裁剪框坐标包含非法数值".into()));
        }
        let x = self.x.clamp(0.0, 0.99);
        let y = self.y.clamp(0.0, 0.99);
        let w = self.w.clamp(0.01, 1.0 - x);
        let h = self.h.clamp(0.01, 1.0 - y);
        Ok(Self { x, y, w, h })
    }
}

/// 将任意支持格式素材解码（自动应用 ICC 转 sRGB），按可选归一化框裁剪并缩放到 `max_edge`，输出紧凑 PNG 字节流。
pub fn render_file_region_png(
    source: &Path,
    crop: Option<NormalizedCropRect>,
    max_edge: u32,
) -> MiaoResult<(Vec<u8>, u32, u32)> {
    let est_bytes = match super::mem_budget::precheck_image_header_64k(source) {
        Ok(pre) => {
            if pre.is_progressive_jpeg_bomb() {
                return Err(MiaoError::DecodeFailed(format!(
                    "已拦截畸形超大 Progressive JPEG（{}×{}），拒绝裁剪解码",
                    pre.width, pre.height
                )));
            }
            pre.estimated_decode_bytes
        }
        Err(_) => 32 * 1024 * 1024,
    };
    let _budget = super::mem_budget::global_transcode_budget().acquire(est_bytes);
    let bytes = std::fs::read(source)?;
    render_bytes_region_png(source, &bytes, crop, max_edge)
}

/// 从内存文件字节渲染裁剪区域 PNG。
pub fn render_bytes_region_png(
    source: &Path,
    bytes: &[u8],
    crop: Option<NormalizedCropRect>,
    max_edge: u32,
) -> MiaoResult<(Vec<u8>, u32, u32)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let fmt = format::detect_format(source, &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)])?;
    let target_edge = max_edge.clamp(64, 2048);
    // 若存在裁剪，先以较高分辨率解码以保局部细节；否则直接按目标边长解码
    let decode_hint = if crop.is_some() {
        Some(target_edge.saturating_mul(3).clamp(1024, 2048))
    } else {
        Some(target_edge)
    };

    let (mut decoded, _nat_w, _nat_h, icc_opt) =
        decode::decode_raw_with_icc(fmt, bytes, ThumbTier::Speed, decode_hint)?;

    if let Some(icc_bytes) = icc_opt {
        decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc_bytes);
    }

    if let Some(raw_rect) = crop {
        let rect = raw_rect.sanitized()?;
        decoded = crop_rgba8(&decoded, rect)?;
    }

    if decoded.width.max(decoded.height) > target_edge {
        decoded = resize::fit_and_resize(decoded, target_edge)?;
    }

    let png_bytes = encode_rgba8_png(&decoded)?;
    Ok((png_bytes, decoded.width, decoded.height))
}

/// 在已解码的 RGBA8 图像上按归一化坐标精确裁剪。
pub fn crop_rgba8(img: &DecodedImage, rect: NormalizedCropRect) -> MiaoResult<DecodedImage> {
    if img.width == 0 || img.height == 0 {
        return Err(MiaoError::DecodeFailed("图像尺寸为空".into()));
    }
    let rect = rect.sanitized()?;
    let w_f = img.width as f32;
    let h_f = img.height as f32;
    let x0 = ((rect.x * w_f).floor() as u32).min(img.width.saturating_sub(1));
    let y0 = ((rect.y * h_f).floor() as u32).min(img.height.saturating_sub(1));
    let cw = ((rect.w * w_f).round() as u32)
        .max(1)
        .min(img.width - x0);
    let ch = ((rect.h * h_f).round() as u32)
        .max(1)
        .min(img.height - y0);

    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (img.width as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    for row in 0..(ch as usize) {
        let sy = (y0 as usize) + row;
        let src_start = sy * src_stride + (x0 as usize) * 4;
        let dst_start = row * dst_stride;
        out[dst_start..dst_start + dst_stride]
            .copy_from_slice(&img.rgba[src_start..src_start + dst_stride]);
    }
    Ok(DecodedImage {
        width: cw,
        height: ch,
        rgba: out,
        has_alpha: img.has_alpha,
    })
}

fn encode_rgba8_png(img: &DecodedImage) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder
        .write_header()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码头写入失败: {e}")))?;
    writer
        .write_image_data(&img.rgba)
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 像素写入失败: {e}")))?;
    drop(writer);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_rgba8_extracts_exact_subregion() {
        let mut rgba = vec![0u8; 4 * 4 * 4];
        // 将右下象限 (2..4, 2..4) 涂成纯红色
        for y in 2..4 {
            for x in 2..4 {
                let idx = (y * 4 + x) * 4;
                rgba[idx] = 255;
                rgba[idx + 3] = 255;
            }
        }
        let img = DecodedImage { width: 4, height: 4, rgba, has_alpha: true };
        let cropped = crop_rgba8(&img, NormalizedCropRect { x: 0.5, y: 0.5, w: 0.5, h: 0.5 }).unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(&cropped.rgba[0..4], &[255, 0, 0, 255]);

        let png = encode_rgba8_png(&cropped).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
