//! 测试用图像生成工具。
//!
//! 刻意不依赖外部 fixture 文件：所有测试素材都在内存中程序化生成，
//! 这样 CI 上不需要 ImageMagick，也不会因二进制文件缺失而失败。
//!
//! 唯一的例外是 PSD —— 纯 Rust 生成合法 PSD 文件头是可行的（26 字节），
//! 但生成"完整可被 psd crate 解析"的 PSD 涉及压缩的图层数据，成本过高。
//! 涉及 PSD 的端到端测试见 `media/psd_fixtures.rs`（用 magick 生成，标记为
//! 可选测试）。

use std::io::Cursor;

/// 生成一张纯色 RGBA PNG。
pub fn solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("PNG 编码不应失败");
    out
}

/// 生成带水平渐变与透明度的 PNG（用于验证缩放与 alpha 处理）。
pub fn gradient_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let r = if width > 1 {
            (x * 255 / (width - 1)) as u8
        } else {
            128
        };
        let g = if height > 1 {
            (y * 255 / (height - 1)) as u8
        } else {
            128
        };
        // 左半不透明、右半半透明，用于验证 alpha 通道
        let a = if x < width / 2 { 255 } else { 128 };
        *px = image::Rgba([r, g, 128, a]);
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("PNG 编码不应失败");
    out
}

/// 生成纯色 JPEG（无 alpha）。
pub fn solid_jpeg(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
    // 稍微加点噪点，避免纯色被 JPEG 压成极小文件影响测试
    for (x, _y, px) in img.enumerate_pixels_mut() {
        if x % 7 == 0 {
            *px = image::Rgb([rgb[0].wrapping_add(1), rgb[1], rgb[2]]);
        }
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .expect("JPEG 编码不应失败");
    out
}

/// 生成纯色 BMP。
pub fn solid_bmp(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Bmp)
        .expect("BMP 编码不应失败");
    out
}

/// 生成纯色 GIF。
pub fn solid_gif(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Gif)
        .expect("GIF 编码不应失败");
    out
}

/// 生成带 ICC 的 TIFF（image crate 支持写 TIFF，但不写 ICC；
/// 这里只验证基本解码路径）。
pub fn solid_tiff(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb(rgb));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Tiff)
        .expect("TIFF 编码不应失败");
    out
}

/// 生成一张简单 SVG。
pub fn simple_svg(width: u32, height: u32, fill: &str) -> Vec<u8> {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
             <rect width="{width}" height="{height}" fill="{fill}"/>
           </svg>"#
    )
    .into_bytes()
}

/// 构造一个只有合法文件头的 8-bit RGB PSD（不足以被 psd crate 完整解析，
/// 但足以验证 [`super::psd_header`] 的拦截逻辑）。
pub fn psd_rgb8_header_only(width: u32, height: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(26);
    b.extend_from_slice(b"8BPS");
    b.extend_from_slice(&1u16.to_be_bytes()); // version 1 = PSD
    b.extend_from_slice(&[0u8; 6]); // reserved
    b.extend_from_slice(&3u16.to_be_bytes()); // 3 channels (RGB)
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&8u16.to_be_bytes()); // depth 8
    b.extend_from_slice(&3u16.to_be_bytes()); // RGB
    b
}

/// 构造 16-bit PSD 文件头（用于验证 panic 防线）。
pub fn psd_16bit_header_only(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_rgb8_header_only(width, height);
    b[22..24].copy_from_slice(&16u16.to_be_bytes());
    b
}

/// 构造 CMYK 8-bit PSD 文件头。
pub fn psd_cmyk8_header_only(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_rgb8_header_only(width, height);
    b[12..14].copy_from_slice(&4u16.to_be_bytes()); // 4 channels
    b[24..26].copy_from_slice(&4u16.to_be_bytes()); // CMYK
    b
}

/// 构造 PSB 文件头（version = 2）。
pub fn psb_header_only(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_rgb8_header_only(width, height);
    b[4..6].copy_from_slice(&2u16.to_be_bytes());
    b
}


/// 构造一个「骨架完整」的 8-bit RGB PSD：文件头 + 三段空段落 + Image Data 标志。
///
/// 这是能通过 [`super::psd_header::prepare_psd`] 结构校验的最小形态，
/// 但不含真实像素数据，因此 `psd` crate 解码时仍会失败（返回错误而非 panic）。
pub fn psd_rgb8_skeleton(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_rgb8_header_only(width, height);
    b.extend_from_slice(&0u32.to_be_bytes()); // Color Mode Data
    b.extend_from_slice(&0u32.to_be_bytes()); // Image Resources
    b.extend_from_slice(&0u32.to_be_bytes()); // Layer and Mask Information
    b.extend_from_slice(&0u16.to_be_bytes()); // Image Data 压缩方式 = raw
    b
}

/// 骨架完整的 16-bit PSD（用于验证位深拦截优先于结构校验）。
pub fn psd_16bit_skeleton(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_16bit_header_only(width, height);
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b
}

/// 骨架完整的 CMYK 8-bit PSD。
pub fn psd_cmyk8_skeleton(width: u32, height: u32) -> Vec<u8> {
    let mut b = psd_cmyk8_header_only(width, height);
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b
}
/// 骨架完整的 PSB（version=2）。
pub fn psb_skeleton(width: u32, height: u32) -> Vec<u8> {
    let mut b = psb_header_only(width, height);
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u32.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b
}

#[cfg(test)]
mod self_tests {
    use super::*;

    #[test]
    fn generated_png_is_decodable() {
        let png = solid_png(16, 8, [255, 85, 0, 255]);
        let fmt = image::guess_format(&png).unwrap();
        assert_eq!(fmt, image::ImageFormat::Png);
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (16, 8));
    }

    #[test]
    fn generated_jpeg_is_decodable() {
        let jpg = solid_jpeg(16, 8, [10, 20, 30]);
        let img = image::load_from_memory(&jpg).unwrap();
        assert_eq!((img.width(), img.height()), (16, 8));
    }

    #[test]
    fn generated_svg_parses() {
        let svg = simple_svg(32, 24, "rgb(255,85,0)");
        let text = std::str::from_utf8(&svg).unwrap();
        let tree = resvg::usvg::Tree::from_str(text, &resvg::usvg::Options::default()).unwrap();
        assert!((tree.size().width() - 32.0).abs() < 0.01);
    }

    #[test]
    fn psd_fixture_headers_have_expected_fields() {
        assert_eq!(&psd_rgb8_header_only(100, 50)[0..4], b"8BPS");
        assert_eq!(psd_16bit_header_only(100, 50)[22], 0);
        assert_eq!(psd_16bit_header_only(100, 50)[23], 16);
        assert_eq!(psd_cmyk8_header_only(100, 50)[24], 0);
        assert_eq!(psd_cmyk8_header_only(100, 50)[25], 4);
        assert_eq!(&psb_header_only(100, 50)[4..6], &[0, 2]);
    }
}
