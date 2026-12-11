use super::*;
use crate::media::testdata;
use crate::media::DecodedImage;
use std::path::Path;

fn setup() -> (tempfile::TempDir, Router) {
    let tmp = tempfile::TempDir::new().unwrap();
    let router = Router::new(tmp.path().join("cache"));
    (tmp, router)
}

fn write_fixture(dir: &Path, name: &str, bytes: &[u8]) -> PathBufLike {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

type PathBufLike = std::path::PathBuf;

// ---------- 基本管线 ----------

#[test]
fn thumb_from_png() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "a.png", &testdata::solid_png(800, 400, [255, 85, 0, 255]));

    let out = router.thumb(&src).unwrap();
    assert!(!out.from_cache, "首次应新生成");
    assert_eq!((out.width, out.height), (400, 200), "应等比缩到长边 400");
    assert_eq!((out.natural_width, out.natural_height), (800, 400));
    assert!(out.path.exists(), "缓存文件应已落盘");
    assert_eq!(out.source_hash.len(), 64);
    assert_eq!(out.color_mode, "RGB");
    assert_eq!(out.bit_depth, 8);
}

#[test]
fn second_call_hits_cache() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "b.jpg", &testdata::solid_jpeg(600, 600, [10, 200, 30]));

    let first = router.thumb(&src).unwrap();
    assert!(!first.from_cache);

    let second = router.thumb(&src).unwrap();
    assert!(second.from_cache, "第二次应命中缓存");
    assert_eq!(first.path, second.path, "同一源文件应映射同一缓存路径");
    assert_eq!(first.source_hash, second.source_hash);
}

#[test]
fn changing_source_content_invalidates_cache() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = tmp.path().join("mutable.png");

    std::fs::write(&src, testdata::solid_png(100, 100, [255, 0, 0, 255])).unwrap();
    let h1 = router.thumb(&src).unwrap().source_hash;

    // 替换为不同内容（同尺寸）
    std::fs::write(&src, testdata::solid_png(100, 100, [0, 0, 255, 255])).unwrap();
    let out2 = router.thumb(&src).unwrap();

    assert_ne!(h1, out2.source_hash, "内容变化必须产生不同哈希");
    assert!(!out2.from_cache, "内容变化应重新生成");
}

#[test]
fn thumb_from_svg() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(
        tmp.path(),
        "logo.svg",
        &testdata::simple_svg(1000, 500, "rgb(0,128,255)"),
    );

    let out = router.thumb(&src).unwrap();
    assert_eq!((out.width, out.height), (400, 200));
    assert!((out.natural_width as f64 - 1000.0).abs() < 1.0);
}

#[test]
fn small_image_is_not_upscaled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "icon.png", &testdata::solid_png(32, 32, [1, 2, 3, 255]));

    let out = router.thumb(&src).unwrap();
    assert_eq!((out.width, out.height), (32, 32), "小图不应放大");
}

#[test]
fn preview_uses_larger_edge() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "big.png", &testdata::solid_png(4000, 2000, [9, 9, 9, 255]));

    let thumb = router.thumb(&src).unwrap();
    let preview = router.preview(&src).unwrap();

    assert_eq!(thumb.width, 400);
    assert_eq!(preview.width, DEFAULT_PREVIEW_MAX_EDGE);
    assert_ne!(thumb.path, preview.path, "缩略图与预览图应分开存放");
}

#[test]
fn thumb_and_preview_cache_are_independent() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "p.png", &testdata::solid_png(500, 500, [0, 0, 0, 255]));

    let t1 = router.thumb(&src).unwrap();
    assert!(!t1.from_cache);
    // 做完缩略图不意味着预览图也有了
    let p1 = router.preview(&src).unwrap();
    assert!(!p1.from_cache, "预览图应独立生成");
}

// ---------- 错误路径 ----------

#[test]
fn missing_file_returns_not_found() {
    let (_c, router) = setup();
    let err = router.thumb(Path::new("C:/definitely/not/here.png")).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn empty_file_is_rejected() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "empty.png", b"");

    let err = router.thumb(&src).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("为空"));
}

#[test]
fn unknown_format_returns_unsupported_and_corrupt_dds_uses_native_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src_dds = write_fixture(tmp.path(), "texture.dds", b"not really a dds");
    let err_dds = router.thumb(&src_dds).unwrap_err();
    assert_eq!(err_dds.code(), crate::error::ERR_DECODE_FAILED);

    let src_unk = write_fixture(tmp.path(), "mystery.xyz", b"not an image");
    let err_unk = router.thumb(&src_unk).unwrap_err();
    assert_eq!(err_unk.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

/// 核心安全测试：16-bit PSD 经过完整 router 链路也必须被拦截，
/// 不允许让 psd crate 看到它。
/// **行为变更**：16-bit 现在走原生解码，不再拦截。
/// 骨架文件缺像素数据时表现为解码失败，而非格式不支持。
#[test]
fn sixteen_bit_psd_uses_native_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();

    let mut bytes = testdata::psd_16bit_skeleton(200, 150);
    bytes.extend_from_slice(&vec![0u8; 5000]);
    let src = write_fixture(tmp.path(), "design16.psd", &bytes);

    match router.thumb(&src) {
        Ok(out) => assert_eq!((out.natural_width, out.natural_height), (200, 150)),
        Err(e) => assert_ne!(
            e.code(),
            crate::error::ERR_UNSUPPORTED_FORMAT,
            "16-bit 应走原生路径，不应报格式不支持: {e}"
        ),
    }
}
#[test]
fn cmyk_psd_uses_native_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();

    let mut bytes = testdata::psd_cmyk8_skeleton(200, 150);
    bytes.extend_from_slice(&vec![0u8; 5000]);
    let src = write_fixture(tmp.path(), "cmyk.psd", &bytes);

    match router.thumb(&src) {
        Ok(out) => assert_eq!((out.natural_width, out.natural_height), (200, 150)),
        Err(e) => assert_ne!(
            e.code(),
            crate::error::ERR_UNSUPPORTED_FORMAT,
            "CMYK 应走原生路径 + 内置 ICC，不应报格式不支持: {e}"
        ),
    }
}
#[test]
fn corrupt_image_does_not_panic() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    // 声称是 PNG 但内容是垃圾
    let src = write_fixture(tmp.path(), "fake.png", b"\x89PNG\r\n\x1a\nGARBAGE_DATA_HERE");

    let r = router.thumb(&src);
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

// ---------- 元信息探测 ----------

#[test]
fn probe_metadata_reports_dimensions() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = write_fixture(tmp.path(), "meta.png", &testdata::solid_png(640, 480, [1, 1, 1, 255]));

    let m = Router::probe_metadata(&src).unwrap();
    assert_eq!((m.width, m.height), (640, 480));
    assert_eq!(m.format, ImageFormat::Png);
    assert_eq!(m.hash.len(), 64);
    assert!((m.aspect_ratio() - 4.0 / 3.0).abs() < 0.01);
}

#[test]
fn probe_metadata_matches_router_hash() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "same.png", &testdata::solid_png(50, 50, [2, 3, 4, 255]));

    let m = Router::probe_metadata(&src).unwrap();
    let out = router.thumb(&src).unwrap();
    assert_eq!(m.hash, out.source_hash, "两处哈希必须一致");
}

#[test]
fn probe_metadata_does_not_write_cache() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_c, router) = setup();
    let src = write_fixture(tmp.path(), "nocache.png", &testdata::solid_png(50, 50, [5, 5, 5, 255]));

    Router::probe_metadata(&src).unwrap();
    let st = router.cache().stats(CacheKind::Thumb).unwrap();
    assert_eq!(st.file_count, 0, "probe 不应产生缓存文件");
}

// ---------- WebP 尺寸解析 ----------

#[test]
fn webp_dimensions_parses_own_output() {
    // 用真实编码产物验证解析器
    let img = DecodedImage::new(123, 45, vec![0u8; 123 * 45 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 80);
    let dims = webp_dimensions(&webp);
    assert_eq!(dims, Some((123, 45)), "应能从 WebP 头解析出正确尺寸");
}

#[test]
fn webp_dimensions_handles_alpha_vp8x() {
    // 带 alpha 的图会走 VP8X 格式
    let img = DecodedImage::new(77, 33, vec![128u8; 77 * 33 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 85);
    let dims = webp_dimensions(&webp);
    assert_eq!(dims, Some((77, 33)));
}

#[test]
fn webp_dimensions_rejects_non_webp() {
    assert_eq!(webp_dimensions(b""), None);
    assert_eq!(webp_dimensions(b"RIFF"), None);
    assert_eq!(webp_dimensions(&[0u8; 100]), None);
    assert_eq!(webp_dimensions(b"\x89PNG\r\n\x1a\n"), None);
}

#[test]
fn webp_dimensions_rejects_truncated() {
    let img = DecodedImage::new(200, 100, vec![0u8; 200 * 100 * 4]).unwrap();
    let webp = crate::media::resize::encode_webp(&img, 80);
    // 截断到 20 字节，不足以解析头部
    assert_eq!(webp_dimensions(&webp[..20]), None);
}
