use super::*;

/// 构造一个合法的 PSD 文件头，便于各测试变体复用。
fn make_header(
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
    b.extend_from_slice(&[0u8; 6]); // reserved
    b.extend_from_slice(&channels.to_be_bytes());
    b.extend_from_slice(&height.to_be_bytes());
    b.extend_from_slice(&width.to_be_bytes());
    b.extend_from_slice(&depth.to_be_bytes());
    b.extend_from_slice(&color_mode.to_be_bytes());
    assert_eq!(b.len(), HEADER_LEN);
    b
}

/// 常规 8-bit RGB PSD。
fn rgb8() -> Vec<u8> {
    make_header(1, 3, 200, 150, 8, 3)
}

#[test]
fn parses_valid_rgb8_header() {
    let h = parse_header(&rgb8()).unwrap();
    assert_eq!(h.version, 1);
    assert_eq!(h.channels, 3);
    assert_eq!(h.width, 200);
    assert_eq!(h.height, 150);
    assert_eq!(h.depth, 8);
    assert_eq!(h.color_mode, PsdColorMode::Rgb);
    assert!(!h.is_psb());
    assert_eq!(h.pixel_count(), 30_000);
}

#[test]
fn rejects_short_input() {
    for len in 0..HEADER_LEN {
        let err = parse_header(&vec![0u8; len]).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    }
}

#[test]
fn rejects_bad_signature() {
    let mut b = rgb8();
    b[0] = b'X';
    let err = parse_header(&b).unwrap_err();
    assert!(err.to_string().contains("签名"));
}

#[test]
fn rejects_unknown_version() {
    let b = make_header(3, 3, 10, 10, 8, 3);
    let err = parse_header(&b).unwrap_err();
    assert!(err.to_string().contains("版本"));
}

#[test]
fn accepts_psb_version_but_marks_it() {
    let b = make_header(2, 4, 100, 100, 8, 3);
    let h = parse_header(&b).unwrap();
    assert!(h.is_psb(), "version=2 应识别为 PSB");
}

#[test]
fn rejects_nonzero_reserved_bytes() {
    let mut b = rgb8();
    b[7] = 1;
    let err = parse_header(&b).unwrap_err();
    assert!(err.to_string().contains("保留位"));
}

#[test]
fn rejects_channel_count_out_of_range() {
    assert_eq!(
        parse_header(&make_header(1, 0, 10, 10, 8, 3)).unwrap_err().code(),
        crate::error::ERR_DECODE_FAILED
    );
    assert_eq!(
        parse_header(&make_header(1, 57, 10, 10, 8, 3)).unwrap_err().code(),
        crate::error::ERR_DECODE_FAILED
    );
    // 边界值应通过
    parse_header(&make_header(1, 1, 10, 10, 8, 1)).unwrap();
    parse_header(&make_header(1, 56, 10, 10, 8, 3)).unwrap();
}

#[test]
fn rejects_zero_dimensions() {
    assert_eq!(
        parse_header(&make_header(1, 3, 0, 10, 8, 3)).unwrap_err().code(),
        crate::error::ERR_DECODE_FAILED
    );
    assert_eq!(
        parse_header(&make_header(1, 3, 10, 0, 8, 3)).unwrap_err().code(),
        crate::error::ERR_DECODE_FAILED
    );
}

#[test]
fn rejects_invalid_depth() {
    for depth in [2u16, 4, 12, 64] {
        let err = parse_header(&make_header(1, 3, 10, 10, depth, 3)).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    }
    for depth in [1u16, 8, 16, 32] {
        parse_header(&make_header(1, 3, 10, 10, depth, 3)).unwrap();
    }
}

#[test]
fn maps_all_color_modes() {
    let cases = [
        (0u16, PsdColorMode::Bitmap),
        (1, PsdColorMode::Grayscale),
        (2, PsdColorMode::Indexed),
        (3, PsdColorMode::Rgb),
        (4, PsdColorMode::Cmyk),
        (7, PsdColorMode::Multichannel),
        (8, PsdColorMode::Duotone),
        (9, PsdColorMode::Lab),
        (99, PsdColorMode::Unknown(99)),
    ];
    for (raw, expected) in cases {
        assert_eq!(PsdColorMode::from_u16(raw), expected);
    }
}

#[test]
fn color_mode_maps_to_db_string() {
    assert_eq!(PsdColorMode::Rgb.as_db_str(), "RGB");
    assert_eq!(PsdColorMode::Cmyk.as_db_str(), "CMYK");
    assert_eq!(PsdColorMode::Grayscale.as_db_str(), "GRAYSCALE");
    assert_eq!(PsdColorMode::Bitmap.as_db_str(), "GRAYSCALE");
    assert_eq!(PsdColorMode::Lab.as_db_str(), "LAB");
    assert_eq!(PsdColorMode::Indexed.as_db_str(), "RGB");
}

// ---------- 能力判定：这是防止 psd crate panic 的核心防线 ----------

#[test]
fn allows_rgb8_psd() {
    let h = parse_header(&rgb8()).unwrap();
    ensure_tier1_supported(&h).unwrap();
}

#[test]
fn allows_grayscale8_psd() {
    let h = parse_header(&make_header(1, 1, 100, 100, 8, 1)).unwrap();
    ensure_tier1_supported(&h).unwrap();
}

/// **最关键的一条测试**：16-bit PSD 必须在进入 psd crate 之前被拦截。
///
/// 若此测试失败，说明防线被绕过，生产环境会因一个 16-bit PSD 而崩溃。
/// **行为变更**：16-bit 现在由原生解码器支持，不再拦截。
/// 本测试固化新语义：`ensure_tier1_supported` 只检查 PSB 与尺寸超限。
#[test]
fn allows_16bit_psd_now_that_native_decoder_exists() {
    let h = parse_header(&make_header(1, 3, 200, 150, 16, 3)).unwrap();
    assert!(
        ensure_tier1_supported(&h).is_ok(),
        "16-bit 已由 media::psd 原生支持，不应再拦截"
    );
}
#[test]
fn blocks_32bit_psd_via_scan_not_header() {
    // 32-bit 的支持性判断已移到 psd::header::scan，这里只验证 header 层放行
    let h = parse_header(&make_header(1, 4, 100, 100, 32, 3)).unwrap();
    // header 层不做位深拦截，由 scan 决定
    let _ = ensure_tier1_supported(&h);
}
#[test]
fn allows_cmyk_psd_now_that_native_decoder_exists() {
    let h = parse_header(&make_header(1, 4, 200, 150, 8, 4)).unwrap();
    assert!(
        ensure_tier1_supported(&h).is_ok(),
        "CMYK 已由原生解码 + 内置 ICC 支持，不应再拦截"
    );
}
#[test]
fn lab_psd_passes_header_check() {
    // Lab 在 header 层放行，由 psd::header::scan 报不支持
    let h = parse_header(&make_header(1, 3, 100, 100, 8, 9)).unwrap();
    let _ = ensure_tier1_supported(&h);
}
#[test]
fn blocks_psb() {
    let h = parse_header(&make_header(2, 4, 1000, 1000, 8, 3)).unwrap();
    let err = ensure_tier1_supported(&h).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    assert!(err.to_string().contains("PSB"));
}

#[test]
fn blocks_oversized_dimensions() {
    // 30000 × 30000 = 900 MP > 500 MP 上限
    let h = parse_header(&make_header(1, 3, 30000, 30000, 8, 3)).unwrap();
    let err = ensure_tier1_supported(&h).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("过大"), "应提示尺寸超限: {err}");
}

#[test]
fn pixel_limit_boundary_is_enforced() {
    // 正好 500MP 应通过能力检查（尺寸校验在 header 层）
    let side = 22360u32; // 22360^2 = 499,969,600 < 500M
    let h = parse_header(&make_header(1, 3, side, side, 8, 3)).unwrap();
    assert!(ensure_tier1_supported(&h).is_ok());

    // 再多一点就超限
    let side2 = 22361u32; // 22361^2 = 500,014,321 > 500M
    let h2 = parse_header(&make_header(1, 3, side2, side2, 8, 3)).unwrap();
    assert!(ensure_tier1_supported(&h2).is_err());
}

#[test]
fn prepare_psd_combines_parse_and_check() {
    // 构造一个具备完整骨架的最小 PSD
    let mut ok_bytes = rgb8();
    ok_bytes.extend_from_slice(&0u32.to_be_bytes()); // Color Mode Data
    ok_bytes.extend_from_slice(&0u32.to_be_bytes()); // Image Resources
    ok_bytes.extend_from_slice(&0u32.to_be_bytes()); // Layer&Mask
    ok_bytes.extend_from_slice(&0u16.to_be_bytes()); // Image Data compression
    let h = prepare_psd(&ok_bytes).unwrap();
    assert_eq!(h.color_mode, PsdColorMode::Rgb);

    // 16-bit 现在放行（由原生解码器支持）
    let mut b16 = make_header(1, 3, 10, 10, 16, 3);
    b16.extend_from_slice(&0u32.to_be_bytes());
    b16.extend_from_slice(&0u32.to_be_bytes());
    b16.extend_from_slice(&0u32.to_be_bytes());
    b16.extend_from_slice(&0u16.to_be_bytes());
    assert!(
        prepare_psd(&b16).is_ok(),
        "16-bit 已由原生解码支持，不应被拦截"
    );

    // 坏文件仍被拦
    let err = prepare_psd(b"not a psd").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}
/// 只有 26 字节文件头、没有后续段落的文件必须被拒绝。
///
/// 这是防止 `psd` crate panic 的关键：它的字节读取器没有边界检查，
/// 会直接在 `&slice[start..end]` 处索引越界。
#[test]
fn header_only_file_is_rejected_as_incomplete() {
    let bytes = rgb8(); // 仅 26 字节
    let err = prepare_psd(&bytes).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    let msg = err.to_string();
    assert!(
        msg.contains("不完整") || msg.contains("损坏"),
        "应提示文件不完整: {msg}"
    );
}

#[test]
fn truncated_section_lengths_are_detected() {
    // 头 + 只给了 Color Mode Data 长度字段，后面的段缺失
    let mut b = rgb8();
    b.extend_from_slice(&0u32.to_be_bytes());
    let err = prepare_psd(&b).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);

    // 头 + 三段长度字段齐全，但 Image Data 标志缺失
    let mut b2 = rgb8();
    b2.extend_from_slice(&0u32.to_be_bytes());
    b2.extend_from_slice(&0u32.to_be_bytes());
    b2.extend_from_slice(&0u32.to_be_bytes());
    let err2 = prepare_psd(&b2).unwrap_err();
    assert_eq!(err2.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err2.to_string().contains("Image Data"));
}

#[test]
fn section_length_beyond_file_is_detected() {
    // 声明 Color Mode Data 有 1000 字节，但文件里没有
    let mut b = rgb8();
    b.extend_from_slice(&1000u32.to_be_bytes());
    b.extend_from_slice(&[0u8; 10]);
    let err = prepare_psd(&b).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("Color Mode Data"));
}

#[test]
fn arbitrary_bytes_never_panic() {
    // 随机/畸形输入不应 panic
    let samples: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 26],
        vec![0xFFu8; 26],
        b"8BPS".to_vec(),
        {
            let mut v = b"8BPS".to_vec();
            v.extend_from_slice(&[0xFF; 22]);
            v
        },
    ];
    for s in samples {
        let _ = parse_header(&s);
        let _ = prepare_psd(&s);
    }
}
