use std::path::{Path, PathBuf};

use super::*;
use crate::media::cache::CacheKind;
use crate::media::testdata;
use crate::media::DecodedImage;

fn setup() -> (tempfile::TempDir, Router) {
    let tmp = tempfile::TempDir::new().unwrap();
    let router = Router::new(tmp.path().join("cache"));
    (tmp, router)
}

fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

// ---------- 导入分析 & 元信息探测 ----------

#[test]
fn analyze_for_import_extracts_dimensions_palette_phash_and_color_meta() {
    let png = testdata::solid_png(800, 400, [255, 85, 0, 255]);
    let analysis = Router::analyze_for_import(Path::new("hero.png"), &png, None).unwrap();
    assert_eq!((analysis.meta.width, analysis.meta.height), (800, 400));
    assert_eq!(analysis.meta.format, ImageFormat::Png);
    assert_eq!(analysis.meta.hash.len(), 64);
    assert_eq!(analysis.meta.color_mode, "RGB");
    assert_eq!(analysis.meta.bit_depth, 8);
    assert_eq!(analysis.meta.hdr_type, "none");
    assert!(!analysis.palette.is_empty());
    assert!(analysis.phash.is_some());
}

#[test]
fn analyze_for_import_handles_svg_and_preserves_natural_size() {
    let svg = testdata::simple_svg(1000, 500, "rgb(0,128,255)");
    let analysis = Router::analyze_for_import(Path::new("logo.svg"), &svg, None).unwrap();
    assert_eq!(analysis.meta.format, ImageFormat::Svg);
    assert!((analysis.meta.width as f64 - 1000.0).abs() < 1.0);
    assert!((analysis.meta.height as f64 - 500.0).abs() < 1.0);
}

#[test]
fn probe_metadata_reports_dimensions_and_does_not_write_cache() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "meta.png", &testdata::solid_png(640, 480, [1, 1, 1, 255]));

    let m = Router::probe_metadata(&src).unwrap();
    assert_eq!((m.width, m.height), (640, 480));
    assert_eq!(m.format, ImageFormat::Png);
    assert_eq!(m.hash.len(), 64);
    assert!((m.aspect_ratio() - 4.0 / 3.0).abs() < 0.01);

    let st = router.cache().stats(CacheKind::Thumb).unwrap();
    assert_eq!(st.file_count, 0, "probe 不应产生缓存文件");
}

#[test]
fn preview_direct_handles_missing_empty_unknown_and_psd_native_paths() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();

    let err_missing = router
        .decode_preview_direct(Path::new("C:/definitely/not/here.png"), None, 512, None)
        .unwrap_err();
    assert_eq!(err_missing.code(), crate::error::ERR_ASSET_NOT_FOUND);

    let src_empty = write_fixture(tmp.path(), "empty.png", b"");
    let err_empty = router.decode_preview_direct(&src_empty, None, 512, None).unwrap_err();
    assert_eq!(err_empty.code(), crate::error::ERR_DECODE_FAILED);

    let src_dds = write_fixture(tmp.path(), "texture.dds", b"not really a dds");
    let err_dds = router.decode_preview_direct(&src_dds, None, 512, None).unwrap_err();
    assert_eq!(err_dds.code(), crate::error::ERR_DECODE_FAILED);

    let src_unk = write_fixture(tmp.path(), "mystery.xyz", b"not an image");
    let err_unk = router.decode_preview_direct(&src_unk, None, 512, None).unwrap_err();
    assert_eq!(err_unk.code(), crate::error::ERR_UNSUPPORTED_FORMAT);

    // 16-bit & CMYK PSD 走原生解码（骨架缺像素时应报 DecodeFailed 而非 UnsupportedFormat）
    let mut psd16 = testdata::psd_16bit_skeleton(200, 150);
    psd16.extend_from_slice(&vec![0u8; 5000]);
    let src16 = write_fixture(tmp.path(), "design16.psd", &psd16);
    if let Err(e) = router.decode_preview_direct(&src16, None, 512, None) {
        assert_ne!(e.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    }

    let mut psd_cmyk = testdata::psd_cmyk8_skeleton(200, 150);
    psd_cmyk.extend_from_slice(&vec![0u8; 5000]);
    let src_cmyk = write_fixture(tmp.path(), "cmyk.psd", &psd_cmyk);
    if let Err(e) = router.decode_preview_direct(&src_cmyk, None, 512, None) {
        assert_ne!(e.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    }

    // 畸形 PNG 不 panic
    let src_fake = write_fixture(tmp.path(), "fake.png", b"\x89PNG\r\n\x1a\nGARBAGE_DATA_HERE");
    let _ = router.decode_preview_direct(&src_fake, None, 512, None);
}

#[test]
fn color_meta_reports_rgb_cmyk_and_hdr_accurately() {
    let png = testdata::solid_png(8, 8, [10, 20, 30, 255]);
    let (cm, bd, hdr_ty, icc) = color_meta(ImageFormat::Png, &png, None);
    assert_eq!((cm.as_str(), bd, hdr_ty.as_str(), icc), ("RGB", 8, "none", None));

    let fake_hdr = hdr::HdrMetadata {
        kind: hdr::HdrKind::SceneLinear,
        bit_depth: 16,
        profile_label: "Linear EXR (Rec.709)".into(),
        max_nits: 1000.0,
    };
    let (h_cm, h_bd, h_ty, h_icc) = color_meta(ImageFormat::Exr, &[], Some(&fake_hdr));
    assert_eq!(h_cm, "HDR");
    assert_eq!(h_bd, 16);
    assert_eq!(h_ty, "scene_linear");
    assert_eq!(h_icc.as_deref(), Some("Linear EXR (Rec.709)"));
}

// ---------- WebP 尺寸解析 ----------

#[test]
fn webp_dimensions_parses_own_output() {
    let img = DecodedImage::new(123, 45, vec![0u8; 123 * 45 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 80);
    assert_eq!(webp_dimensions(&webp), Some((123, 45)));
}

#[test]
fn webp_dimensions_handles_alpha_vp8x() {
    let img = DecodedImage::new(77, 33, vec![128u8; 77 * 33 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 85);
    assert_eq!(webp_dimensions(&webp), Some((77, 33)));
}

#[test]
fn webp_dimensions_rejects_non_webp_and_truncated() {
    assert_eq!(webp_dimensions(b""), None);
    assert_eq!(webp_dimensions(b"RIFF"), None);
    assert_eq!(webp_dimensions(&[0u8; 100]), None);
    assert_eq!(webp_dimensions(b"\x89PNG\r\n\x1a\n"), None);

    let img = DecodedImage::new(200, 100, vec![0u8; 200 * 100 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 80);
    assert_eq!(webp_dimensions(&webp[..20]), None);
}
