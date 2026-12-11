use super::*;
use std::path::PathBuf;

fn head(bytes: &[u8]) -> &[u8] {
    bytes
}

#[test]
fn detects_png_by_magic() {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend_from_slice(&[0u8; 24]);
    assert_eq!(detect_by_magic(&b), DetectedByMagic::Png);
    assert_eq!(
        detect_format(&PathBuf::from("x.whatever"), &b).unwrap(),
        ImageFormat::Png
    );
}

#[test]
fn detects_jpeg_by_magic() {
    let b = [0xFFu8, 0xD8, 0xFF, 0xE0, 0, 0];
    assert_eq!(detect_by_magic(&b), DetectedByMagic::Jpeg);
}

#[test]
fn detects_webp_by_riff_container() {
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(b"WEBP");
    assert_eq!(detect_by_magic(&b), DetectedByMagic::WebP);
}

#[test]
fn riff_without_webp_is_not_webp() {
    // RIFF 也用于 WAV/AVI，必须同时校验 WEBP 标识
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(b"WAVE");
    assert_eq!(detect_by_magic(&b), DetectedByMagic::Unknown);
}

#[test]
fn detects_gif_both_versions() {
    assert_eq!(
        detect_by_magic(b"GIF87a__________"),
        DetectedByMagic::Gif
    );
    assert_eq!(
        detect_by_magic(b"GIF89a__________"),
        DetectedByMagic::Gif
    );
}

#[test]
fn detects_tiff_both_endian() {
    assert_eq!(
        detect_by_magic(&[0x49, 0x49, 0x2A, 0x00]),
        DetectedByMagic::TiffLe
    );
    assert_eq!(
        detect_by_magic(&[0x4D, 0x4D, 0x00, 0x2A]),
        DetectedByMagic::TiffBe
    );
}

#[test]
fn detects_psd_signature() {
    assert_eq!(detect_by_magic(b"8BPS\x00\x01"), DetectedByMagic::Psd);
}

#[test]
fn detects_xml_prefix() {
    assert_eq!(
        detect_by_magic(b"<?xml version=\"1.0\"?>"),
        DetectedByMagic::MaybeXml
    );
    assert_eq!(detect_by_magic(b"   <svg"), DetectedByMagic::MaybeXml);
}

#[test]
fn detects_xml_with_utf8_bom() {
    let mut b = vec![0xEF, 0xBB, 0xBF];
    b.extend_from_slice(b"<svg xmlns=");
    assert_eq!(detect_by_magic(&b), DetectedByMagic::MaybeXml);
}

#[test]
fn svg_requires_svg_content_not_just_xml() {
    // 普通 XML 不应被当成 SVG
    let plain_xml = b"<?xml version=\"1.0\"?><root></root>";
    let err = detect_format(&PathBuf::from("data.xml"), plain_xml).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn svg_detected_by_extension_when_magic_ambiguous() {
    let svg = b"<svg width=\"10\"/>";
    assert_eq!(
        detect_format(&PathBuf::from("icon.svg"), svg).unwrap(),
        ImageFormat::Svg
    );
}

#[test]
fn magic_wins_over_misleading_extension() {
    // 用户把 PNG 改名成 .jpg —— 必须以魔数为准，否则解码器会失败
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&[0u8; 24]);
    assert_eq!(
        detect_format(&PathBuf::from("photo.jpg"), &png).unwrap(),
        ImageFormat::Png
    );
}

#[test]
fn extension_used_when_magic_unknown() {
    // 截断的 TIFF 头部无法判魔数，退回扩展名
    let junk = b"";
    assert_eq!(
        detect_format(&PathBuf::from("a.tiff"), junk).unwrap(),
        ImageFormat::Tiff
    );
    assert_eq!(
        detect_format(&PathBuf::from("a.jpeg"), junk).unwrap(),
        ImageFormat::Jpeg
    );
}

#[test]
fn format_from_ext_normalizes_case_and_dot() {
    assert_eq!(format_from_ext(".PNG"), Some(ImageFormat::Png));
    assert_eq!(format_from_ext("JPG"), Some(ImageFormat::Jpeg));
    assert_eq!(format_from_ext(" jpeg "), Some(ImageFormat::Jpeg));
    assert_eq!(format_from_ext("tiff"), Some(ImageFormat::Tiff));
    assert_eq!(format_from_ext("psb"), Some(ImageFormat::PsdRgb8), "PSB 已升格为 L1 原生解码");
    assert_eq!(format_from_ext("pdf"), Some(ImageFormat::Pdf));
    assert_eq!(format_from_ext("ai"), Some(ImageFormat::Ai));
    assert_eq!(format_from_ext("eps"), Some(ImageFormat::Eps));
    assert_eq!(format_from_ext("ico"), Some(ImageFormat::Ico));
    assert_eq!(format_from_ext("qoi"), Some(ImageFormat::Qoi));
    assert_eq!(format_from_ext("sketch"), Some(ImageFormat::DesignContainer));
    assert_eq!(format_from_ext("blend"), Some(ImageFormat::DesignContainer));
}

#[test]
fn tier1_and_hdr_raw_tga_dds_extensions_are_recognized() {
    for e in [
        "psb", "pdf", "ai", "eps", "ico", "qoi", "tga", "dds", "sketch", "fig", "afdesign",
        "afphoto", "afpub", "blend", "c4d", "kra", "ora", "exr", "hdr", "avif", "heic", "heif",
        "jxl", "cr2", "cr3", "nef", "arw", "dng", "raf",
    ] {
        assert!(format_from_ext(e).is_some(), "{e} 应被识别为内置一级格式");
        assert!(!is_tier2_ext(e), "{e} 已内置，不再属于未支持 Tier 2");
    }
    assert!(!is_tier2_ext("png"));
    assert!(!is_tier2_ext("psd"), "psd 由 Tier 1 处理");
    assert!(!is_tier2_ext("psb"), "psb 由 Tier 1 处理");
}

#[test]
fn dds_magic_and_extension_resolve_to_dds_format() {
    assert_eq!(detect_format(&PathBuf::from("texture.dds"), b"DDS \x7C\x00\x00\x00").unwrap(), ImageFormat::Dds);
    assert_eq!(detect_format(&PathBuf::from("sprite.tga"), &[]).unwrap(), ImageFormat::Tga);
}

#[test]
fn unknown_format_error_mentions_extension() {
    let err = detect_format(&PathBuf::from("weird.xyz"), &[0x00, 0x01, 0x02]).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("xyz"), "错误信息应包含扩展名: {msg}");
}

#[test]
fn format_metadata_is_correct() {
    assert_eq!(ImageFormat::Png.ext(), "png");
    assert_eq!(ImageFormat::Jpeg.ext(), "jpg");
    assert_eq!(ImageFormat::Tiff.ext(), "tif");
    assert!(ImageFormat::Svg.is_vector());
    assert!(!ImageFormat::Png.is_vector());
    assert!(ImageFormat::Png.supports_alpha());
    assert!(ImageFormat::Svg.supports_alpha());
    assert!(!ImageFormat::Jpeg.supports_alpha());
    assert!(!ImageFormat::Bmp.supports_alpha());
}

#[test]
fn looks_like_svg_handles_declarations_and_comments() {
    assert!(looks_like_svg(r#"<?xml version="1.0"?><svg/>"#));
    assert!(looks_like_svg("<!-- c --><svg></svg>"));
    assert!(looks_like_svg(r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#));
    assert!(!looks_like_svg("<html></html>"));
}

#[test]
fn empty_input_does_not_panic() {
    assert_eq!(detect_by_magic(&[]), DetectedByMagic::Unknown);
    assert!(head(b"").is_empty());
}

#[test]
fn short_magic_input_does_not_panic() {
    for len in 0..8 {
        let b = vec![0u8; len];
        let _ = detect_by_magic(&b);
    }
    // 各种前缀长度都不应 panic
    let png = b"\x89PNG\r\n\x1a\n";
    for len in 0..png.len() {
        let _ = detect_by_magic(&png[..len]);
    }
}
