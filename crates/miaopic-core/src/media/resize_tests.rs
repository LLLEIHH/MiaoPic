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
fn fit_and_resize_scales_down_and_keeps_small_images() {
    let big = solid(2000, 1000, [0, 0, 0, 255]);
    let out = fit_and_resize(big, DEFAULT_THUMB_MAX_EDGE).unwrap();
    assert_eq!(out.width, DEFAULT_THUMB_MAX_EDGE);
    assert_eq!(out.height, DEFAULT_THUMB_MAX_EDGE / 2);

    let small = solid(100, 80, [1, 2, 3, 255]);
    let kept = fit_and_resize(small, DEFAULT_THUMB_MAX_EDGE).unwrap();
    assert_eq!((kept.width, kept.height), (100, 80));
}

// ---------- WebP 编码 ----------

fn has_webp_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

#[test]
fn encodes_valid_webp() {
    let img = solid(64, 64, [255, 85, 0, 255]);
    let webp = encode_webp(&img, 82);
    assert!(!webp.is_empty());
    assert!(has_webp_header(&webp), "编码结果必须是合法 WebP 容器");
}

#[test]
fn webp_quality_affects_size() {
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
    assert!(has_webp_header(&encode_webp(&img, 0)));
    assert!(has_webp_header(&encode_webp(&img, 101)));
}

#[test]
fn webp_preserves_alpha() {
    let img = solid(32, 32, [255, 0, 0, 128]);
    let webp = encode_webp(&img, 90);
    assert!(has_webp_header(&webp));

    let decoded = webp::Decoder::new(&webp)
        .decode()
        .expect("应能解码自己编码的 WebP");
    let rgba = decoded.to_image();
    assert_eq!(rgba.width(), 32);
    assert_eq!(rgba.height(), 32);
    let a = rgba.to_rgba8().as_raw()[3];
    assert!((a as i32 - 128).abs() < 20, "alpha 应接近 128，实际 {a}");
}

#[test]
fn resize_then_encode_scales_and_handles_transparency() {
    let big = solid(1600, 900, [200, 100, 50, 255]);
    let resized = fit_and_resize(big, 400).unwrap();
    assert_eq!((resized.width, resized.height), (400, 225));
    let bytes = encode_webp(&resized, 82);
    assert!(has_webp_header(&bytes));
    assert!(bytes.len() < 10_000, "纯色图应压缩得很小");

    let mut buf = Vec::with_capacity(100 * 100 * 4);
    for i in 0..(100 * 100) {
        let a = (i % 256) as u8;
        buf.extend_from_slice(&[255, 0, 0, a]);
    }
    let img = DecodedImage::new(100, 100, buf).unwrap();
    let scaled = fit_and_resize(img, 50).unwrap();
    assert_eq!((scaled.width, scaled.height), (50, 50));
    assert!(has_webp_header(&encode_webp(&scaled, 90)));
}

#[test]
fn resize_linear_lanczos3_validates_and_clamps_crop_when_pre_downscale_skipped() {
    // 64×64 -> 48×48（<= 2× target 且 <= 8MP，跳过预降采样直入 crop_rgba_subregion）
    let src = solid(64, 64, [120, 180, 220, 255]);

    for bad_crop in [
        SourceCropRect { x: 64, y: 0, w: 16, h: 16 },
        SourceCropRect { x: 0, y: 64, w: 16, h: 16 },
        SourceCropRect { x: 100, y: 100, w: 10, h: 10 },
        SourceCropRect { x: 0, y: 0, w: 0, h: 16 },
        SourceCropRect { x: 0, y: 0, w: 16, h: 0 },
    ] {
        let err = resize_linear_lanczos3(&src, Some(bad_crop), 48, 48).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS, "越界/空裁切应返回 InvalidArgs: {err}");
    }

    // 起点在图内但宽/高超出边界：应安全夹紧而非 OOB panic
    let clamped = resize_linear_lanczos3(
        &src,
        Some(SourceCropRect { x: 32, y: 32, w: 100, h: 100 }),
        48,
        48,
    )
    .expect("起点在图内的裁切应安全夹紧");
    assert_eq!((clamped.width, clamped.height), (48, 48));
}
