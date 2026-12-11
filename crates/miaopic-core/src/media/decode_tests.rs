use super::*;
use crate::media::testdata;

#[test]
fn decoded_image_validates_length() {
    let ok = DecodedImage::new(2, 2, vec![0u8; 16]).unwrap();
    assert_eq!(ok.pixel_count(), 4);
    assert!((ok.aspect_ratio() - 1.0).abs() < 1e-9);

    // 长度不匹配必须报错
    let err = DecodedImage::new(2, 2, vec![0u8; 15]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);

    // 零尺寸必须报错
    assert!(DecodedImage::new(0, 2, vec![]).is_err());
    assert!(DecodedImage::new(2, 0, vec![]).is_err());
}

#[test]
fn decoded_image_rejects_overflowing_dimensions() {
    // u32::MAX × u32::MAX 会导致 usize 溢出，必须被拦截而非 panic
    let err = DecodedImage::new(u32::MAX, u32::MAX, vec![0u8; 4]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("溢出"));
}

#[test]
fn decodes_png() {
    let png = testdata::solid_png(20, 10, [255, 85, 0, 255]);
    let img = decode(ImageFormat::Png, &png).unwrap();
    assert_eq!((img.width, img.height), (20, 10));
    assert_eq!(img.rgba.len(), 20 * 10 * 4);
    // 中心像素应接近 #FF5500
    let (x, y) = (10u32, 5u32);
    let off = ((y * img.width + x) * 4) as usize;
    assert_eq!(&img.rgba[off..off + 4], &[255, 85, 0, 255]);
}

#[test]
fn decodes_jpeg() {
    let jpg = testdata::solid_jpeg(24, 16, [10, 20, 30]);
    let img = decode(ImageFormat::Jpeg, &jpg).unwrap();
    assert_eq!((img.width, img.height), (24, 16));
    assert_eq!(img.rgba.len(), 24 * 16 * 4);
    // JPEG 有损，允许偏差
    let off = ((8 * img.width + 12) * 4) as usize;
    assert!((img.rgba[off] as i32 - 10).abs() < 20);
}

#[test]
fn decodes_gif_bmp_tiff() {
    for (fmt, bytes) in [
        (ImageFormat::Gif, testdata::solid_gif(8, 8, [200, 100, 50])),
        (ImageFormat::Bmp, testdata::solid_bmp(8, 8, [200, 100, 50])),
        (ImageFormat::Tiff, testdata::solid_tiff(8, 8, [200, 100, 50])),
    ] {
        let img = decode(fmt, &bytes).unwrap_or_else(|e| panic!("{fmt:?} 解码失败: {e}"));
        assert_eq!((img.width, img.height), (8, 8), "{fmt:?} 尺寸不对");
        assert_eq!(img.rgba.len(), 8 * 8 * 4, "{fmt:?} 缓冲长度不对");
    }
}

#[test]
fn decodes_svg() {
    let svg = testdata::simple_svg(64, 48, "rgb(255,85,0)");
    let img = decode(ImageFormat::Svg, &svg).unwrap();
    assert_eq!((img.width, img.height), (64, 48));
    assert_eq!(img.rgba.len(), 64 * 48 * 4);
    // SVG 渲染的颜色应精确
    let off = ((24 * img.width + 32) * 4) as usize;
    assert_eq!(img.rgba[off], 255, "红通道");
    assert_eq!(img.rgba[off + 1], 85, "绿通道");
    assert_eq!(img.rgba[off + 2], 0, "蓝通道");
}

#[test]
fn svg_with_alpha_is_demultiplied() {
    // 半透明矩形：tiny-skia 输出预乘值，解码后应转为非预乘
    // 注意：raw string 用 r##"..."## 以便内部可以出现 "#
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">
        <rect width="8" height="8" fill="#FF5500" fill-opacity="0.5"/>
      </svg>"##
        .as_bytes();
    let img = decode(ImageFormat::Svg, svg).unwrap();
    let off = ((4 * img.width + 4) * 4) as usize;
    let a = img.rgba[off + 3];
    assert!(a > 100 && a < 160, "alpha 应约 127，实际 {a}");
    // 非预乘后 RGB 应恢复到接近原色
    assert!(
        img.rgba[off] > 240,
        "红通道应恢复到约 255，实际 {}",
        img.rgba[off]
    );
}

#[test]
fn svg_oversized_is_rejected() {
    let svg = testdata::simple_svg(100_000, 100, "red");
    let err = decode(ImageFormat::Svg, &svg).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("过大"));
}

#[test]
fn svg_invalid_utf8_is_rejected() {
    let bad = vec![0xFFu8, 0xFE, 0x00];
    let err = decode(ImageFormat::Svg, &bad).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn svg_malformed_is_rejected() {
    let err = decode(ImageFormat::Svg, b"<svg><unclosed>").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn empty_bytes_is_rejected() {
    for fmt in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Svg, ImageFormat::PsdRgb8] {
        let err = decode(fmt, &[]).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    }
}

#[test]
fn corrupt_png_is_rejected() {
    let mut png = testdata::solid_png(16, 16, [1, 2, 3, 4]);
    // 破坏 IDAT 让解码失败
    let mid = png.len() / 2;
    png[mid] ^= 0xFF;
    png[mid + 1] ^= 0xFF;
    // 可能仍能解出（部分损坏可容忍），但不允许 panic
    let _ = decode(ImageFormat::Png, &png);
}

// ---------- PSD：防线必须生效 ----------

/// **核心安全测试**：16-bit PSD 必须在 decode_psd 内部被拦截，
/// 绝不允许传递给 psd crate（否则进程 panic）。
/// **行为变更**：16-bit PSD 现在由原生解码器处理，不再被拦截。
///
/// 骨架文件只有头部没有完整像素数据，因此仍会失败，
/// 但失败原因应是"数据不完整"而非"格式不支持"。
/// 真实的 16-bit 解码由 `tests/` 下的 fixture 与 examples/psd_verify 验证。
#[test]
fn psd_16bit_no_longer_blocked_by_format() {
    let mut bytes = testdata::psd_16bit_skeleton(100, 100);
    bytes.extend_from_slice(&vec![0u8; 1000]);

    match decode(ImageFormat::PsdRgb8, &bytes) {
        Ok(img) => {
            // 若骨架足够，能解出 100×100
            assert_eq!((img.width, img.height), (100, 100));
        }
        Err(e) => {
            // 骨架不完整时表现为解码失败，而不是格式不支持
            assert_ne!(
                e.code(),
                crate::error::ERR_UNSUPPORTED_FORMAT,
                "16-bit 不应再被判定为格式不支持: {e}"
            );
        }
    }
}
#[test]
fn psd_cmyk_no_longer_blocked_by_format() {
    let mut bytes = testdata::psd_cmyk8_skeleton(100, 100);
    bytes.extend_from_slice(&vec![0u8; 1000]);

    match decode(ImageFormat::PsdRgb8, &bytes) {
        Ok(img) => assert_eq!((img.width, img.height), (100, 100)),
        Err(e) => {
            assert_ne!(
                e.code(),
                crate::error::ERR_UNSUPPORTED_FORMAT,
                "CMYK 不应再被判定为格式不支持: {e}"
            );
        }
    }
}
#[test]
fn psb_uses_native_path_and_rejects_truncated_skeleton() {
    let mut bytes = testdata::psb_skeleton(100, 100);
    bytes.extend_from_slice(&vec![0u8; 1000]);

    let err = decode(ImageFormat::PsdRgb8, &bytes).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn truncated_psd_header_is_rejected() {
    let full = testdata::psd_rgb8_header_only(10, 10);
    let err = decode(ImageFormat::PsdRgb8, &full[..10]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn garbage_psd_input_never_panics() {
    // 各种畸形输入只允许返回错误，绝不允许 panic
    let samples: Vec<Vec<u8>> = vec![
        vec![0u8; 26],
        vec![0xFFu8; 26],
        b"8BPS".to_vec(),
        testdata::psd_rgb8_header_only(10, 10), // 仅头部，缺像素数据
        {
            let mut v = b"8BPS".to_vec();
            v.extend_from_slice(&[0xFF; 100]);
            v
        },
    ];
    for s in samples {
        let r = decode(ImageFormat::PsdRgb8, &s);
        // 只要求不 panic，错误码在合理范围内
        if let Err(e) = r {
            assert!(
                matches!(
                    e.code(),
                    crate::error::ERR_DECODE_FAILED | crate::error::ERR_UNSUPPORTED_FORMAT
                ),
                "非预期错误码: {}",
                e.code()
            );
        }
    }
}

// ---------- 磁盘读取路径 ----------

#[test]
fn decode_file_works_end_to_end() {
    let tmp = tempfile::TempDir::new().unwrap();
    let p = tmp.path().join("pic.png");
    std::fs::write(&p, testdata::solid_png(12, 6, [1, 2, 3, 255])).unwrap();

    let (fmt, img) = decode_file(&p).unwrap();
    assert_eq!(fmt, ImageFormat::Png);
    assert_eq!((img.width, img.height), (12, 6));
}

#[test]
fn decode_file_reports_unknown_format_as_unsupported_and_corrupt_dds_as_decode_failed() {
    let tmp = tempfile::TempDir::new().unwrap();
    let p_dds = tmp.path().join("texture.dds");
    std::fs::write(&p_dds, b"some dds content").unwrap();
    let err_dds = decode_file(&p_dds).unwrap_err();
    assert_eq!(err_dds.code(), crate::error::ERR_DECODE_FAILED);

    let p_unk = tmp.path().join("mystery.xyz");
    std::fs::write(&p_unk, b"unknown bytes").unwrap();
    let err_unk = decode_file(&p_unk).unwrap_err();
    assert_eq!(err_unk.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn read_probe_returns_at_most_magic_len() {
    let tmp = tempfile::TempDir::new().unwrap();
    let p = tmp.path().join("short.bin");
    std::fs::write(&p, b"abc").unwrap();
    let probe = read_probe(&p).unwrap();
    assert_eq!(probe, b"abc");

    let p2 = tmp.path().join("long.bin");
    std::fs::write(&p2, vec![0u8; 1000]).unwrap();
    let probe2 = read_probe(&p2).unwrap();
    assert_eq!(probe2.len(), crate::media::format::MAGIC_PROBE_LEN);
}

#[test]
fn read_probe_on_missing_file_returns_io_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    let err = read_probe(&tmp.path().join("nope.png")).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn oom_dimensions_rejected_by_validate_decode_dims() {
    // 超过单边 16384 或 64MP 像素上限必须立即拒绝，防畸形图像 OOM
    assert!(validate_decode_dims(20_000, 100, "test").is_err());
    assert!(validate_decode_dims(10_000, 10_000, "test").is_err());
    assert!(validate_decode_dims(0, 100, "test").is_err());
    assert!(validate_decode_dims(4096, 4096, "test").is_ok());
}

#[test]
fn exif_orientation_6_swaps_dims_and_rotates_pixels() {
    // 2x1 图像：左像素红色，右像素绿色；Orientation=6（顺时针 90°）应变为 1x2：上红下绿
    let img = DecodedImage {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 255, 0, 255],
        has_alpha: false,
    };
    let rotated = apply_exif_orientation(img, 6);
    assert_eq!((rotated.width, rotated.height), (1, 2));
    assert_eq!(&rotated.rgba[0..4], &[255, 0, 0, 255]);
    assert_eq!(&rotated.rgba[4..8], &[0, 255, 0, 255]);
}

#[test]
fn bt2390_inverted_nits_and_nan_alpha_never_panic() {
    use super::hdr::math::{pack_rgba16f, Bt2390Params, tone_map_bt2390_with_params};

    // 极端/倒置/非有限参数不得在 clamp(min, max) 中 panic
    for (peak, headroom) in [
        (100.0, 100.0),
        (50.0, 16.0),
        (f32::NAN, f32::INFINITY),
        (-10.0, 0.0),
        (100_000.0, 1.0),
    ] {
        let p = Bt2390Params::new(peak, headroom);
        let mapped = tone_map_bt2390_with_params([0.5, 2.0, 10.0], &p);
        assert!(mapped.iter().all(|v| v.is_finite() && *v >= 0.0));
    }

    // pack_rgba16f 必须清洗 NaN / Inf Alpha 为有限 [0, 1]
    let packed = pack_rgba16f(&[0.5, f32::NAN, f32::INFINITY, f32::NAN]);
    assert_eq!(packed.len(), 4);
    for h in packed {
        let v = half::f16::from_bits(h).to_f32();
        assert!(v.is_finite(), "打包后的半浮点像素不得含 NaN/Inf: {v}");
    }
}
