//! 缩放与 WebP 编码。
//!
//! 使用 `fast_image_resize` 的 Lanczos3 卷积核——它是纯 Rust 且带 SIMD 加速，
//! 在缩略图这种大幅度缩小场景下质量明显优于双线性。
//!
//! 编码参数对齐 `docs/contracts.md` 与设计文档：WebP quality=82。

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
};

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;

/// 默认 WebP 质量（与 `plugin-sdk` 的 `generateThumbnail` 默认值一致）。
pub const DEFAULT_WEBP_QUALITY: u8 = 82;

/// 缩略图默认长边上限（对应 `asset-thumb://<libId>/<fileHash>?w=400`）。
pub const DEFAULT_THUMB_MAX_EDGE: u32 = 400;

/// 预览图默认长边上限（Lightbox 用）。
pub const DEFAULT_PREVIEW_MAX_EDGE: u32 = 2560;

/// 缩放策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeMode {
    /// 长边不超过 `max_edge`，按比例缩小；小图**不放大**（避免模糊）
    Fit,
    /// 强制缩放到精确宽高（可能变形）
    Exact { width: u32, height: u32 },
}

/// 计算等比缩放后的目标尺寸。
///
/// 规则（对齐设计文档「`400x400>` 仅当原图更大才缩小」）：
/// - 长边 > `max_edge`：等比缩小
/// - 长边 <= `max_edge`：保持原尺寸
/// - 结果至少 1×1，避免 0 尺寸
pub fn fit_dimensions(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    if max_edge == 0 {
        return (width, height);
    }

    let long_edge = width.max(height);
    if long_edge <= max_edge {
        return (width, height);
    }

    let scale = f64::from(max_edge) / f64::from(long_edge);
    let w = (f64::from(width) * scale).round().max(1.0) as u32;
    let h = (f64::from(height) * scale).round().max(1.0) as u32;
    (w.min(max_edge), h.min(max_edge))
}

/// 按 [`ResizeMode`] 缩放图像。
pub fn resize(src: &DecodedImage, mode: ResizeMode) -> MiaoResult<DecodedImage> {
    let (tw, th) = match mode {
        ResizeMode::Fit => fit_dimensions(src.width, src.height, DEFAULT_THUMB_MAX_EDGE),
        ResizeMode::Exact { width, height } => {
            if width == 0 || height == 0 {
                return Err(MiaoError::InvalidArgs(
                    "缩放目标尺寸不得为 0".into(),
                ));
            }
            (width, height)
        }
    };
    resize_to(src, tw, th)
}

/// 缩放到指定尺寸。
pub fn resize_to(src: &DecodedImage, target_w: u32, target_h: u32) -> MiaoResult<DecodedImage> {
    if target_w == 0 || target_h == 0 {
        return Err(MiaoError::InvalidArgs("缩放目标尺寸不得为 0".into()));
    }

    // 尺寸相同则直接返回，省去一次无意义的重采样
    if target_w == src.width && target_h == src.height {
        return Ok(src.clone());
    }

    let src_image = FirImage::from_vec_u8(
        src.width,
        src.height,
        src.rgba.clone(),
        PixelType::U8x4,
    )
    .map_err(|e| MiaoError::DecodeFailed(format!("构建源图像失败: {e}")))?;

    let mut dst = FirImage::new(target_w, target_h, PixelType::U8x4);

    let mut resizer = Resizer::new();
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));

    resizer
        .resize(&src_image, &mut dst, &options)
        .map_err(|e| MiaoError::DecodeFailed(format!("缩放失败: {e}")))?;

    DecodedImage::new(target_w, target_h, dst.into_vec())
}

/// 编码为 WebP。
///
/// `quality` 取值范围 1..=100，超出会被钳制。
pub fn encode_webp(img: &DecodedImage, quality: u8) -> Vec<u8> {
    let q = quality.clamp(1, 100);
    let encoder = webp::Encoder::from_rgba(&img.rgba, img.width, img.height);
    let encoded = encoder.encode(f32::from(q));
    encoded.to_vec()
}

/// 一步到位：缩放 + 编码为 WebP。
pub fn make_webp(
    src: &DecodedImage,
    max_edge: u32,
    quality: u8,
) -> MiaoResult<(Vec<u8>, u32, u32)> {
    let (tw, th) = fit_dimensions(src.width, src.height, max_edge);
    let resized = resize_to(src, tw, th)?;
    let webp = encode_webp(&resized, quality);
    Ok((webp, resized.width, resized.height))
}

/// 校验 WebP 容器头，供测试与缓存完整性检查使用。
pub fn is_valid_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

#[cfg(test)]
#[path = "resize_tests.rs"]
mod tests;
