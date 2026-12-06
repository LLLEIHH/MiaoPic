//! JPEG XR (`.jxr` / `.wdp` / `.hdp`) 容器解析、scRGB 归一化与真实 Windows WIC 编码样本测试。

use std::path::Path;

use half::f16;

use super::{
    classify_pixel_format_guid, decode_jxr_hdr, decode_jxr_srgb, parse_jxr_header,
    probe_jxr_metadata, JxrPixelFormat, WINDOWS_SCRGB_TO_BT2408,
};
use crate::media::format::{detect_by_magic, detect_format, DetectedByMagic, ImageFormat};
use crate::media::hdr::HdrKind;

/// 构造一个最小合法 JPEG XR 容器头（用于跨平台纯 Rust IFD/WMPHOTO 单元测试）。
fn build_synthetic_jxr_header(w: u32, h: u32, guid_last_byte: u8) -> Vec<u8> {
    let mut buf = Vec::new();
    // Signature: II 0xBC 0x01 + IFD offset = 8
    buf.extend_from_slice(&[0x49, 0x49, 0xBC, 0x01]);
    buf.extend_from_slice(&8u32.to_le_bytes());

    // 4 IFD entries: PIXEL_FORMAT (0xBC01), WIDTH (0xBC80), HEIGHT (0xBC81), IMAGE_OFFSET (0xBCC0)
    buf.extend_from_slice(&4u16.to_le_bytes());
    let guid_offset: u32 = 8 + 2 + 4 * 12 + 4;
    let stream_offset: u32 = guid_offset + 16;

    // 1. PIXEL_FORMAT
    buf.extend_from_slice(&0xBC01u16.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&guid_offset.to_le_bytes());
    // 2. WIDTH
    buf.extend_from_slice(&0xBC80u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&w.to_le_bytes());
    // 3. HEIGHT
    buf.extend_from_slice(&0xBC81u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&h.to_le_bytes());
    // 4. IMAGE_OFFSET
    buf.extend_from_slice(&0xBCC0u16.to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&stream_offset.to_le_bytes());
    // Next IFD = 0
    buf.extend_from_slice(&0u32.to_le_bytes());

    // 16-byte GUID
    let mut guid = [
        0x24, 0xC3, 0xDD, 0x6F, 0x03, 0x4E, 0xFE, 0x4B, 0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9,
        guid_last_byte,
    ];
    buf.extend_from_slice(&guid);
    guid[0] = 0;
    let _ = guid;

    // WMPHOTO\0 minimal stub
    buf.extend_from_slice(b"WMPHOTO\0");
    buf.extend_from_slice(&[0x11, 0x44, 0x80, 0x00]); // short_header = 1
    buf.extend_from_slice(&((w - 1) as u16).to_be_bytes());
    buf.extend_from_slice(&((h - 1) as u16).to_be_bytes());
    buf
}

#[test]
fn magic_and_ifd_header_classify_hdr_and_sdr_jxr() {
    // 128bppRGBAFloat (0x19) -> HDR SceneLinear 32-bit
    let hdr_bytes = build_synthetic_jxr_header(1920, 1080, 0x19);
    assert_eq!(detect_by_magic(&hdr_bytes), DetectedByMagic::Jxr);
    assert_eq!(
        detect_format(Path::new("gamebar_hdr.jxr"), &hdr_bytes).unwrap(),
        ImageFormat::Jxr
    );

    let info = parse_jxr_header(&hdr_bytes).unwrap();
    assert_eq!(info.width, 1920);
    assert_eq!(info.height, 1080);
    assert!(info.has_wmphoto_codestream);
    assert_eq!(
        info.pixel_format,
        JxrPixelFormat::ScRgbFloat32 { has_alpha: true }
    );

    let meta = probe_jxr_metadata(&hdr_bytes).expect("128bppRGBAFloat 应识别为 HDR");
    assert_eq!(meta.kind, HdrKind::SceneLinear);
    assert_eq!(meta.bit_depth, 32);

    // 64bppRGBAHalf (0x3A) -> HDR SceneLinear 16-bit
    let half_guid = [
        0x24, 0xC3, 0xDD, 0x6F, 0x03, 0x4E, 0xFE, 0x4B, 0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9,
        0x3A,
    ];
    assert_eq!(
        classify_pixel_format_guid(&half_guid),
        JxrPixelFormat::ScRgbHalfFloat { has_alpha: true }
    );

    // 24bppBGR (0x0C) -> SDR
    let sdr_bytes = build_synthetic_jxr_header(640, 480, 0x0C);
    assert!(probe_jxr_metadata(&sdr_bytes).is_none());
}

#[test]
fn real_windows_jxr_samples_decode_accurately_when_present() {
    let Ok(dir) = std::env::var("MIAOPIC_JXR_REF_DIR") else {
        return;
    };
    let root = Path::new(&dir);

    // 1. 真实 128bppRGBAFloat HDR 无损样本（像素 (0,0) = (4.0, 1.0, 0.25, 1.0) in 80-nit scRGB）
    let hdr_path = root.join("hdr_rgba128f_lossless.jxr");
    if hdr_path.is_file() {
        let bytes = std::fs::read(&hdr_path).unwrap();
        let meta = probe_jxr_metadata(&bytes).expect("真实 HDR JXR 必须识别为 HDR");
        assert_eq!(meta.kind, HdrKind::SceneLinear);
        assert_eq!(meta.bit_depth, 32);

        let hdr_img = decode_jxr_hdr(&bytes).expect("真实 HDR JXR 线性解码不应失败");
        assert_eq!(hdr_img.width, 32);
        assert_eq!(hdr_img.height, 32);
        assert_eq!(hdr_img.kind, HdrKind::SceneLinear);
        assert!(hdr_img.max_nits > 500.0, "峰值亮度异常: {}", hdr_img.max_nits);

        let r0 = f16::from_bits(hdr_img.rgba16f[0]).to_f32();
        let g0 = f16::from_bits(hdr_img.rgba16f[1]).to_f32();
        let b0 = f16::from_bits(hdr_img.rgba16f[2]).to_f32();
        let a0 = f16::from_bits(hdr_img.rgba16f[3]).to_f32();
        assert!(
            (r0 - 4.0 * WINDOWS_SCRGB_TO_BT2408).abs() < 0.05,
            "R 归一化偏差: got {r0}"
        );
        assert!(
            (g0 - 1.0 * WINDOWS_SCRGB_TO_BT2408).abs() < 0.03,
            "G 归一化偏差: got {g0}"
        );
        assert!(
            (b0 - 0.25 * WINDOWS_SCRGB_TO_BT2408).abs() < 0.02,
            "B 归一化偏差: got {b0}"
        );
        assert!((a0 - 1.0).abs() < 0.02);

        let sdr = decode_jxr_srgb(&bytes).expect("HDR JXR 色调映射缩略图不应失败");
        assert_eq!(sdr.width, 32);
        assert_eq!(sdr.height, 32);
        assert!(sdr.rgba[0] > sdr.rgba[2], "R 应亮于 B");
    }

    // 2. 真实 8-bit BGR24 无损样本（R=200, G=0, B=0 at (0,0)）
    let sdr_path = root.join("grad_bgr24_lossless.jxr");
    if sdr_path.is_file() {
        let bytes = std::fs::read(&sdr_path).unwrap();
        assert!(probe_jxr_metadata(&bytes).is_none());
        let img = decode_jxr_srgb(&bytes).expect("SDR BGR24 JXR 解码不应失败");
        assert_eq!(img.width, 32);
        assert_eq!(img.height, 32);
        assert!((img.rgba[0] as i32 - 200).abs() <= 2, "R={}", img.rgba[0]);
        assert!(img.rgba[1] <= 2, "G={}", img.rgba[1]);
        assert!(img.rgba[2] <= 2, "B={}", img.rgba[2]);
        assert_eq!(img.rgba[3], 255);
    }

    // 3. 真实 128bppRGBAFloat 有损样本 & 16-bit RGBA64 样本
    for fname in ["hdr_rgba128f_lossy.jxr", "grad_bgr24_lossy.jxr", "rgb_rgba64_lossless.jxr"] {
        let p = root.join(fname);
        if p.is_file() {
            let bytes = std::fs::read(&p).unwrap();
            let sdr = decode_jxr_srgb(&bytes).unwrap_or_else(|e| panic!("{fname} 解码失败: {e}"));
            assert_eq!(sdr.width, 32);
            assert_eq!(sdr.height, 32);
        }
    }
}
