use super::*;
use crate::media::decode::DecodedImage;

fn solid(w: u32, h: u32, rgba: [u8; 4]) -> DecodedImage {
    let mut buf = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        buf.extend_from_slice(&rgba);
    }
    DecodedImage::new(w, h, buf).unwrap()
}

// ---------- 尺寸计算 ----------

#[test]
fn fit_scale_down_landscape() {
    assert_eq!(fit_dimensions(1000, 500, 400), (400, 200));
}

#[test]
fn fit_scale_down_portrait() {
    assert_eq!(fit_dimensions(500, 1000, 400), (200, 400));
}

#[test]
fn fit_does_not_upscale_small_images() {
    // 设计文档的 `400x400>` 语义：小图不放大
    assert_eq!(fit_dimensions(100, 50, 400), (100, 50));
    assert_eq!(fit_dimensions(400, 400, 400), (400, 400));
    assert_eq!(fit_dimensions(1, 1, 400), (1, 1));
}

#[test]
fn fit_preserves_aspect_ratio_approximately() {
    let (w, h) = fit_dimensions(1920, 1080, 400);
    let src_ratio = 1920.0 / 1080.0;
    let dst_ratio = f64::from(w) / f64::from(h);
    assert!(
        (src_ratio - dst_ratio).abs() < 0.02,
        "宽高比偏差过大: {src_ratio} vs {dst_ratio}"
    );
}

#[test]
fn fit_handles_degenerate_inputs() {
    assert_eq!(fit_dimensions(0, 100, 400), (1, 1));
    assert_eq!(fit_dimensions(100, 0, 400), (1, 1));
    assert_eq!(fit_dimensions(0, 0, 400), (1, 1));
    assert_eq!(fit_dimensions(100, 100, 0), (100, 100));
}

#[test]
fn fit_never_produces_zero_dimension() {
    for (w, h, m) in [(1000, 1, 400), (1, 1000, 400), (10000, 3, 400)] {
        let (tw, th) = fit_dimensions(w, h, m);
        assert!(tw >= 1 && th >= 1, "{w}x{h} -> {tw}x{th} 出现零尺寸");
        assert!(tw <= m.max(1) || tw <= w, "超过上限");
    }
}

// ---------- 实际缩放 ----------

#[test]
fn resize_to_exact_dimensions() {
    let src = solid(100, 50, [255, 0, 0, 255]);
    let out = resize_to(&src, 20, 10).unwrap();
    assert_eq!((out.width, out.height), (20, 10));
    assert_eq!(out.rgba.len(), 20 * 10 * 4);
    // 纯色缩放后仍应为纯色
    assert_eq!(&out.rgba[0..4], &[255, 0, 0, 255]);
}

#[test]
fn resize_same_size_is_identity() {
    let src = solid(10, 10, [1, 2, 3, 4]);
    let out = resize_to(&src, 10, 10).unwrap();
    assert_eq!(out, src);
}

#[test]
fn resize_rejects_zero_target() {
    let src = solid(10, 10, [1, 2, 3, 4]);
    assert_eq!(
        resize_to(&src, 0, 10).unwrap_err().code(),
        crate::error::ERR_INVALID_ARGS
    );
    assert_eq!(
        resize_to(&src, 10, 0).unwrap_err().code(),
        crate::error::ERR_INVALID_ARGS
    );
}

#[test]
fn resize_preserves_color_in_interior() {
    let src = solid(200, 200, [12, 34, 56, 255]);
    let out = resize_to(&src, 50, 50).unwrap();
    // 取中心像素，Lanczos3 在纯色区域不应产生振铃
    let off = ((25 * out.width + 25) * 4) as usize;
    assert_eq!(&out.rgba[off..off + 4], &[12, 34, 56, 255]);
}

#[test]
fn resize_mode_fit_uses_default_edge() {
    let src = solid(2000, 1000, [0, 0, 0, 255]);
    let out = resize(&src, ResizeMode::Fit).unwrap();
    assert_eq!(out.width, DEFAULT_THUMB_MAX_EDGE);
    assert_eq!(out.height, DEFAULT_THUMB_MAX_EDGE / 2);
}

#[test]
fn resize_mode_exact_honors_target() {
    let src = solid(100, 100, [0, 0, 0, 255]);
    let out = resize(&src, ResizeMode::Exact { width: 33, height: 77 }).unwrap();
    assert_eq!((out.width, out.height), (33, 77));
}

#[test]
fn resize_mode_exact_rejects_zero() {
    let src = solid(10, 10, [0, 0, 0, 255]);
    let err = resize(&src, ResizeMode::Exact { width: 0, height: 5 }).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

// ---------- WebP 编码 ----------

#[test]
fn encodes_valid_webp() {
    let img = solid(64, 64, [255, 85, 0, 255]);
    let webp = encode_webp(&img, 82);
    assert!(!webp.is_empty());
    assert!(is_valid_webp(&webp), "编码结果必须是合法 WebP 容器");
}

#[test]
fn webp_quality_affects_size() {
    // 用渐变图，纯色图质量差异不明显
    let mut buf = Vec::with_capacity(256 * 256 * 4);
    for y in 0..256u32 {
        for x in 0..256u32 {
            buf.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, 128, 255]);
        }
    }
    let img = DecodedImage::new(256, 256, buf).unwrap();

    let low = encode_webp(&img, 10);
    let high = encode_webp(&img, 95);
    assert!(
        high.len() > low.len(),
        "高质量应产生更大文件：q10={} q95={}",
        low.len(),
        high.len()
    );
}

#[test]
fn webp_quality_is_clamped_not_rejected() {
    let img = solid(16, 16, [1, 2, 3, 255]);
    // 0 与 101 都应被钳制而非 panic
    assert!(is_valid_webp(&encode_webp(&img, 0)));
    assert!(is_valid_webp(&encode_webp(&img, 101)));
}

#[test]
fn webp_preserves_alpha() {
    let img = solid(32, 32, [255, 0, 0, 128]);
    let webp = encode_webp(&img, 90);
    assert!(is_valid_webp(&webp));

    // 用 webp crate 解回来验证 alpha 保留
    let decoded = webp::Decoder::new(&webp)
        .decode()
        .expect("应能解码自己编码的 WebP");
    let rgba = decoded.to_image();
    assert_eq!(rgba.width(), 32);
    assert_eq!(rgba.height(), 32);
    // alpha 允许有损偏差
    let a = rgba.to_rgba8().as_raw()[3];
    assert!((a as i32 - 128).abs() < 20, "alpha 应接近 128，实际 {a}");
}

// ---------- 组合：make_webp ----------

#[test]
fn make_webp_scales_and_encodes() {
    let src = solid(1600, 900, [200, 100, 50, 255]);
    let (bytes, w, h) = make_webp(&src, 400, 82).unwrap();

    assert!(is_valid_webp(&bytes));
    assert_eq!(w, 400);
    assert_eq!(h, 225, "900 * 400 / 1600 = 225");
    assert!(bytes.len() < 10_000, "纯色图应压缩得很小");
}

#[test]
fn make_webp_keeps_small_image_size() {
    let src = solid(100, 80, [1, 2, 3, 255]);
    let (bytes, w, h) = make_webp(&src, 400, 82).unwrap();
    assert_eq!((w, h), (100, 80), "小图不应被放大");
    assert!(is_valid_webp(&bytes));
}

#[test]
fn is_valid_webp_rejects_other_formats() {
    assert!(!is_valid_webp(b""));
    assert!(!is_valid_webp(b"RIFF"));
    assert!(!is_valid_webp(b"\x89PNG\r\n\x1a\n............"));
    // RIFF 但不是 WEBP（如 WAV）
    let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
    wav.extend_from_slice(&[0u8; 8]);
    assert!(!is_valid_webp(&wav));
}

#[test]
fn resize_then_encode_handles_transparency() {
    let mut buf = Vec::with_capacity(100 * 100 * 4);
    for i in 0..(100 * 100) {
        // 渐变的 alpha
        let a = (i % 256) as u8;
        buf.extend_from_slice(&[255, 0, 0, a]);
    }
    let img = DecodedImage::new(100, 100, buf).unwrap();
    let (bytes, w, h) = make_webp(&img, 50, 90).unwrap();
    assert_eq!((w, h), (50, 50));
    assert!(is_valid_webp(&bytes));
}
