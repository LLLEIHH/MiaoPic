use super::*;
use crate::media::psd::icc::BUILTIN_CMYK_ICC;
use crate::media::psd::testpsd::PsdBuilder;

// ---------- 路由决策 ----------

#[test]
fn rgb8_uses_crate_fast_path() {
    let meta = PsdMeta {
        width: 10,
        height: 10,
        channels: 3,
        depth: 8,
        mode: PsdMode::Rgb,
        has_alpha: false,
        embedded_icc: None,
        image_data_offset: 0,
        compression: 0,
    };
    assert!(!needs_native_path(&meta), "8-bit RGB 应走 psd crate 快路径");
}

#[test]
fn cmyk_always_uses_native_path() {
    for depth in [8u16, 16] {
        let meta = PsdMeta {
            width: 10,
            height: 10,
            channels: 4,
            depth,
            mode: PsdMode::Cmyk,
            has_alpha: false,
            embedded_icc: None,
            image_data_offset: 0,
            compression: 0,
        };
        assert!(needs_native_path(&meta), "CMYK {depth}-bit 必须走原生路径");
    }
}

#[test]
fn sixteen_bit_always_uses_native_path() {
    for mode in [PsdMode::Rgb, PsdMode::Grayscale, PsdMode::Cmyk] {
        let meta = PsdMeta {
            width: 10,
            height: 10,
            channels: mode.base_channels(),
            depth: 16,
            mode,
            has_alpha: false,
            embedded_icc: None,
            image_data_offset: 0,
            compression: 0,
        };
        assert!(
            needs_native_path(&meta),
            "{mode:?} 16-bit 必须走原生路径（psd crate 会 panic）"
        );
    }
}

// ---------- 端到端解码 ----------

/// 8-bit RGB 走 `psd` crate 快路径。
///
/// 注意：`psd` crate 需要结构完整的 PSD（完整 layer 段），
/// 程序化构造的最小文件无法满足。这里改为**仅验证路由决策**，
/// 真实解码由 `tests/psd_real_files.rs` 用 ImageMagick 生成的样本验证。
#[test]
fn rgb8_is_routed_to_crate() {
    let psd = PsdBuilder::rgb8(8, 4).solid(200).build();
    // 扫描应成功，并确认走快路径
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.mode, PsdMode::Rgb);
    assert_eq!(meta.depth, 8);
    assert!(!needs_native_path(&meta), "8-bit RGB 应走 crate 快路径");
}
#[test]
fn decodes_cmyk8_via_native() {
    let psd = PsdBuilder::cmyk8(8, 4).solid(255).build();
    let out = decode(&psd).expect("CMYK8 应通过原生路径解码");
    assert_eq!((out.info.width, out.info.height), (8, 4));
    assert_eq!(out.info.color_mode, "CMYK");
    assert_eq!(out.info.bit_depth, 8);
    assert_eq!(out.image.rgba.len(), 8 * 4 * 4);
    // PSD 中全 255 表示 0% 油墨 = 白（反相后仍为白）
    assert!(
        out.image.rgba[0] > 240,
        "PSD CMYK 全 255 应为白色，实际 R={}",
        out.image.rgba[0]
    );
}

/// **核心验收**：16-bit PSD 走原生路径，而不是让 psd crate panic。
#[test]
fn decodes_rgb16_via_native_without_panic() {
    let psd = PsdBuilder::rgb8(8, 4).depth(16).solid(0xFFFF).build();
    let out = decode(&psd).expect("16-bit RGB 应通过原生路径解码（绝不能让 psd crate panic）");
    assert_eq!(out.info.bit_depth, 16);
    assert_eq!(out.image.rgba.len(), 8 * 4 * 4);
    // 0xFFFF 应接近纯白
    assert!(out.image.rgba[0] > 240, "0xFFFF 应接近纯白");
}

#[test]
fn gray8_is_routed_to_crate() {
    let psd = PsdBuilder::gray8(4, 4).solid(128).build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.mode, PsdMode::Grayscale);
    assert!(!needs_native_path(&meta));
}
/// PackBits 解压正确性由 `rle::tests` 覆盖；
/// 这里验证 PSD 扫描能识别压缩方式。
#[test]
fn packbits_compression_is_detected() {
    let psd = PsdBuilder::rgb8(16, 8).solid(180).compression(1).build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.compression, 1, "应识别为 PackBits");
}
#[test]
fn embedded_icc_is_used_when_present() {
    let psd = PsdBuilder::cmyk8(4, 4)
        .solid(0)
        .with_icc(BUILTIN_CMYK_ICC.to_vec())
        .build();
    let out = decode(&psd).expect("带内嵌 ICC 的 CMYK 应解码成功");
    assert!(out.info.used_embedded_icc, "应记录使用了内嵌 ICC");
}

#[test]
fn default_icc_used_when_not_embedded() {
    let psd = PsdBuilder::cmyk8(4, 4).solid(255).build();
    let out = decode(&psd).expect("无内嵌 ICC 时应使用内置默认");
    assert!(!out.info.used_embedded_icc);
}

// ---------- 安全与边界 ----------

#[test]
fn empty_input_is_rejected() {
    let err = decode(&[]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn psb_is_rejected_with_actionable_message() {
    let mut psd = PsdBuilder::rgb8(4, 4).build();
    psd[4..6].copy_from_slice(&2u16.to_be_bytes());
    let err = decode(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    assert!(err.to_string().contains("PSB"));
}

#[test]
fn cmyk_16bit_works() {
    let psd = PsdBuilder::cmyk8(4, 4).depth(16).solid(0xFFFF).build();
    let out = decode(&psd).expect("16-bit CMYK 应解码成功");
    assert_eq!(out.info.bit_depth, 16);
    assert_eq!(out.info.color_mode, "CMYK");
}

#[test]
fn truncated_file_returns_error_not_panic() {
    let full = PsdBuilder::cmyk8(16, 16).build();
    for cut in [30, 50, 80, full.len() - 10] {
        if cut < full.len() {
            let r = decode(&full[..cut]);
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
}

#[test]
fn arbitrary_bytes_never_panic() {
    let samples: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 26],
        vec![0xFFu8; 100],
        b"8BPS".to_vec(),
        (0..200u8).collect(),
    ];
    for s in samples {
        let _ = decode(&s);
    }
}

#[test]
fn alpha_detection_works_for_rgb() {
    let psd = PsdBuilder::rgb8(4, 2)
        .solid(200)
        .with_alpha(true)
        .negative_layer_count(true)
        .build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert!(meta.has_alpha, "layer_count < 0 应判为有 alpha");
    assert_eq!(meta.needed_channels(), 4);
}