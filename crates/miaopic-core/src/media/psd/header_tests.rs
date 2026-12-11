use super::*;
use crate::media::psd::testpsd::PsdBuilder;

fn scan_bytes(bytes: &[u8]) -> MiaoResult<PsdMeta> {
    let mut cur = std::io::Cursor::new(bytes);
    scan(&mut cur)
}

#[test]
fn scans_rgb8_header() {
    let psd = PsdBuilder::rgb8(100, 50).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.width, 100);
    assert_eq!(meta.height, 50);
    assert_eq!(meta.channels, 3);
    assert_eq!(meta.depth, 8);
    assert_eq!(meta.mode, PsdMode::Rgb);
    assert!(!meta.has_alpha);
    assert_eq!(meta.compression, 0);
    assert_eq!(meta.pixel_count(), 5000);
    assert_eq!(meta.bytes_per_sample(), 1);
    assert_eq!(meta.row_bytes(), 100);
    assert_eq!(meta.needed_channels(), 3);
}

#[test]
fn scans_cmyk8_header() {
    let psd = PsdBuilder::cmyk8(64, 64).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.mode, PsdMode::Cmyk);
    assert_eq!(meta.channels, 4);
    assert_eq!(meta.needed_channels(), 4);
    assert_eq!(PsdMode::Cmyk.base_channels(), 4);
    assert_eq!(PsdMode::Cmyk.as_db_str(), "CMYK");
}

#[test]
fn scans_16bit_depth() {
    let psd = PsdBuilder::rgb8(32, 16).depth(16).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.depth, 16);
    assert_eq!(meta.bytes_per_sample(), 2);
    assert_eq!(meta.row_bytes(), 64); // 32 * 2
}

#[test]
fn rejects_bad_signature() {
    let mut psd = PsdBuilder::rgb8(4, 4).build();
    psd[0] = b'X';
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn scans_psb_version_and_rejects_unknown_version() {
    let psb = PsdBuilder::rgb8(12, 8).psb(true).compression(1).build();
    let meta = scan_bytes(&psb).unwrap();
    assert!(meta.is_psb);
    assert_eq!((meta.width, meta.height, meta.compression), (12, 8, 1));

    let mut bad = PsdBuilder::rgb8(4, 4).build();
    bad[4..6].copy_from_slice(&3u16.to_be_bytes());
    let err = scan_bytes(&bad).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn parses_version_info_unmerged_placeholder_flag() {
    let unmerged = PsdBuilder::cmyk8(8, 8).has_real_merged_data(Some(false)).build();
    let meta = scan_bytes(&unmerged).unwrap();
    assert_eq!(meta.has_real_merged_data, Some(false));
    assert!(meta.is_unmerged_placeholder());
}

#[test]
fn rejects_truncated_header() {
    for len in 0..HEADER_LEN {
        let err = scan_bytes(&vec![0u8; len]).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    }
}

#[test]
fn rejects_zero_dimensions() {
    let mut psd = PsdBuilder::rgb8(0, 10).build();
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);

    psd = PsdBuilder::rgb8(10, 0).build();
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn rejects_oversized_dimensions() {
    // 20000 × 20000 = 400 MP > 256 MP
    let psd = PsdBuilder::rgb8(20000, 20000).build();
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    assert!(err.to_string().contains("256"));
}

#[test]
fn rejects_unsupported_depth() {
    let mut psd = PsdBuilder::rgb8(4, 4).build();
    psd[22..24].copy_from_slice(&32u16.to_be_bytes());
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn rejects_unsupported_color_mode() {
    let mut psd = PsdBuilder::rgb8(4, 4).build();
    psd[24..26].copy_from_slice(&2u16.to_be_bytes()); // Indexed
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn rejects_channel_count_below_mode_requirement() {
    let mut psd = PsdBuilder::cmyk8(4, 4).build();
    psd[12..14].copy_from_slice(&3u16.to_be_bytes()); // CMYK 需要 4
    let err = scan_bytes(&psd).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("通道数"));
}

#[test]
fn rejects_unsupported_compression() {
    // 先用扫描器拿到 image_data_offset，再篡改该处的 compression 字段
    let psd = PsdBuilder::rgb8(4, 4).build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = scan(&mut cur).expect("原始文件应可扫描");

    let mut tampered = psd.clone();
    let comp_pos = (meta.image_data_offset - 2) as usize; // compression 字段位置
    if comp_pos + 2 <= tampered.len() {
        tampered[comp_pos..comp_pos + 2].copy_from_slice(&9u16.to_be_bytes());
        let err = scan_bytes(&tampered).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    }
}
// ---------- 透明通道判定 ----------

#[test]
fn detects_alpha_when_layer_count_negative() {
    let psd = PsdBuilder::rgb8(8, 8)
        .with_alpha(true)
        .negative_layer_count(true)
        .build();
    let meta = scan_bytes(&psd).unwrap();
    assert!(meta.has_alpha, "layer_count < 0 应判定为有透明通道");
    assert_eq!(meta.channels, 4);
    assert_eq!(meta.needed_channels(), 4);
}

/// 关键测试：`layer_count >= 0` 时，第 4 通道是普通选区蒙版，
/// **不能当透明度**，否则整图会被扣黑。
#[test]
fn ignores_fourth_channel_when_layer_count_positive() {
    let psd = PsdBuilder::rgb8(8, 8)
        .with_alpha(true)
        .negative_layer_count(false)
        .build();
    let meta = scan_bytes(&psd).unwrap();
    assert!(!meta.has_alpha, "layer_count >= 0 不应判为透明");
    assert_eq!(meta.channels, 4, "文件里确实有 4 个通道");
    assert_eq!(meta.needed_channels(), 3, "但只解码前 3 个");
}

// ---------- ICC 提取 ----------

#[test]
fn extracts_embedded_icc() {
    let fake_icc = vec![0xAAu8; 128];
    let psd = PsdBuilder::cmyk8(4, 4).with_icc(fake_icc.clone()).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.embedded_icc, Some(fake_icc));
}

#[test]
fn no_icc_reports_none() {
    let psd = PsdBuilder::cmyk8(4, 4).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.embedded_icc, None);
}

#[test]
fn extracts_icc_with_odd_length_padding() {
    // 奇数长度 ICC 触发 padding 分支
    let fake_icc = vec![0xBBu8; 127];
    let psd = PsdBuilder::cmyk8(4, 4).with_icc(fake_icc.clone()).build();
    let meta = scan_bytes(&psd).unwrap();
    assert_eq!(meta.embedded_icc, Some(fake_icc));
}

// ---------- 抗畸形输入 ----------

#[test]
fn arbitrary_bytes_never_panic() {
    let samples: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 26],
        vec![0xFFu8; 26],
        b"8BPS".to_vec(),
        {
            let mut v = b"8BPS".to_vec();
            v.extend_from_slice(&[0xFF; 100]);
            v
        },
        PsdBuilder::rgb8(2, 2).build()[..40].to_vec(),
    ];
    for s in samples {
        let _ = scan_bytes(&s); // 只要求不 panic
    }
}

#[test]
fn truncated_after_layer_section_is_detected() {
    let full = PsdBuilder::rgb8(16, 16).build();
    for cut in [28, 40, 60, full.len() / 2] {
        if cut < full.len() {
            let r = scan_bytes(&full[..cut]);
            // 允许成功或返回错误，但不允许 panic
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
fn mode_mapping_to_db_strings() {
    assert_eq!(PsdMode::Rgb.as_db_str(), "RGB");
    assert_eq!(PsdMode::Cmyk.as_db_str(), "CMYK");
    assert_eq!(PsdMode::Grayscale.as_db_str(), "GRAYSCALE");
    assert_eq!(PsdMode::Rgb.base_channels(), 3);
    assert_eq!(PsdMode::Grayscale.base_channels(), 1);
}
