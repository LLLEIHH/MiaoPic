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

    // 极端长宽比（20000 × 4 = 80K 像素 <= 256 MP，但单边超过 MAX_DECODE_DIM）也必须拦截
    let wide = PsdBuilder::rgb8(20000, 4).build();
    let err2 = scan_bytes(&wide).unwrap_err();
    assert_eq!(err2.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn truncated_huge_icc_resource_fails_without_pre_eof_allocation() {
    // 仅 ~60 字节的伪造 PSD 声称 16 MiB ICC 资源，必须在分块读取时立刻 EOF 失败而不预分配 16 MiB
    let mut raw = make_raw_header(1, 3, 4, 4, 8, 3);
    raw.extend_from_slice(&0u32.to_be_bytes()); // Color Mode Data len = 0
    let fake_icc_len: u32 = 16 * 1024 * 1024;
    let res_section_len: u32 = 12 + fake_icc_len;
    raw.extend_from_slice(&res_section_len.to_be_bytes());
    raw.extend_from_slice(b"8BIM");
    raw.extend_from_slice(&RES_ICC_PROFILE.to_be_bytes());
    raw.extend_from_slice(&[0u8, 0u8]); // empty Pascal name (padded to 2 bytes)
    raw.extend_from_slice(&fake_icc_len.to_be_bytes());
    raw.extend_from_slice(&[0xAA; 16]); // 立即截断
    let err = scan_bytes(&raw).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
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

fn make_raw_header(
    version: u16,
    channels: u16,
    width: u32,
    height: u32,
    depth: u16,
    color_mode: u16,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER_LEN);
    b.extend_from_slice(SIGNATURE);
    b.extend_from_slice(&version.to_be_bytes());
    b.extend_from_slice(&[0u8; 6]);
    b.extend_from_slice(&channels.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&depth.to_be_bytes());
    b.extend_from_slice(&color_mode.to_be_bytes());
    b
}

#[test]
fn parse_header_bytes_validates_fields_and_color_modes() {
    let h = parse_header_bytes(&make_raw_header(1, 3, 200, 150, 8, 3)).unwrap();
    assert_eq!((h.version, h.channels, h.width, h.height, h.depth), (1, 3, 200, 150, 8));
    assert_eq!(h.color_mode, PsdColorMode::Rgb);
    assert!(!h.is_psb());
    assert_eq!(h.pixel_count(), 30_000);

    let psb = parse_header_bytes(&make_raw_header(2, 4, 100, 100, 16, 4)).unwrap();
    assert!(psb.is_psb());
    assert_eq!(psb.color_mode, PsdColorMode::Cmyk);

    // 非零保留位、越界通道数、非法位深必须拒绝
    let mut bad_reserved = make_raw_header(1, 3, 10, 10, 8, 3);
    bad_reserved[7] = 1;
    assert!(parse_header_bytes(&bad_reserved).unwrap_err().to_string().contains("保留位"));
    assert!(parse_header_bytes(&make_raw_header(1, 0, 10, 10, 8, 3)).is_err());
    assert!(parse_header_bytes(&make_raw_header(1, 57, 10, 10, 8, 3)).is_err());
    for bad_depth in [2u16, 4, 12, 64] {
        assert!(parse_header_bytes(&make_raw_header(1, 3, 10, 10, bad_depth, 3)).is_err());
    }
    for ok_depth in [1u16, 8, 16, 32] {
        assert!(parse_header_bytes(&make_raw_header(1, 3, 10, 10, ok_depth, 3)).is_ok());
    }

    assert_eq!(PsdColorMode::from_u16(0).as_db_str(), "GRAYSCALE");
    assert_eq!(PsdColorMode::from_u16(1).as_db_str(), "GRAYSCALE");
    assert_eq!(PsdColorMode::from_u16(4).as_db_str(), "CMYK");
    assert_eq!(PsdColorMode::from_u16(9).as_db_str(), "LAB");
    assert_eq!(PsdColorMode::from_u16(2).as_db_str(), "RGB");
    assert_eq!(PsdColorMode::from_u16(99), PsdColorMode::Unknown(99));
}
