//! JPEG XR (`.jxr` / `.wdp` / `.hdp`) 容器解析、scRGB 归一化与真实 Windows WIC 编码样本测试。

use std::path::Path;

use half::f16;

use super::{
    classify_pixel_format_guid, decode_jxr_hdr, decode_jxr_srgb, decode_pq_hlg_u16_to_scrgb,
    parse_jxr_header, probe_jxr_metadata, JxrPixelFormat, WINDOWS_SCRGB_TO_BT2408,
};
use crate::media::format::{detect_by_magic, detect_format, DetectedByMagic, ImageFormat};
use crate::media::hdr::math::{Cicp, ColorPrimaries, TransferFunction};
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
fn jxr_16bit_integer_pq_icc_uses_pq_eotf_instead_of_srgb_eotf() {
    // 1) 构造 16-bit 整数 (64bppRGBA = 0x16) 并嵌入 BT.2020 PQ ICC (CICP 9/16) 的合成 JXR 头
    let pq_icc = moxcms::ColorProfile::new_bt2020_pq().encode().expect("encode BT.2020 PQ ICC");
    let mut buf = Vec::new();
    buf.extend_from_slice(&[0x49, 0x49, 0xBC, 0x01]);
    buf.extend_from_slice(&8u32.to_le_bytes());
    buf.extend_from_slice(&5u16.to_le_bytes()); // 5 IFD entries
    let guid_offset: u32 = 8 + 2 + 5 * 12 + 4;
    let stream_offset: u32 = guid_offset + 16;
    let icc_offset: u32 = stream_offset + 16;
    for (tag, ty, cnt, val) in [
        (0xBC01u16, 1u16, 16u32, guid_offset),
        (0xBC80, 4, 1, 16),
        (0xBC81, 4, 1, 16),
        (0xBCC0, 4, 1, stream_offset),
        (0x8773, 7, pq_icc.len() as u32, icc_offset),
    ] {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&cnt.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    }
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&[
        0x24, 0xC3, 0xDD, 0x6F, 0x03, 0x4E, 0xFE, 0x4B, 0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9,
        0x16, // 64bppRGBA (16-bit integer)
    ]);
    buf.extend_from_slice(b"WMPHOTO\0");
    buf.extend_from_slice(&[0x11, 0x44, 0x80, 0x00, 0, 15, 0, 15]);
    buf.extend_from_slice(&pq_icc);

    let info = parse_jxr_header(&buf).expect("应解析 16-bit PQ ICC JXR 头");
    assert_eq!(info.pixel_format, JxrPixelFormat::SdrRgb16 { has_alpha: true });
    assert_eq!(info.icc_hdr_kind, HdrKind::DisplayPQ);
    let cicp = info.icc_cicp.expect("应提取 PQ ICC 中的 CICP");
    assert_eq!(cicp.transfer, TransferFunction::Pq);
    assert_eq!(cicp.primaries, ColorPrimaries::Bt2020);

    // 2) 验证 PQ 16-bit 整数码值 0.7518 (~1000 nits) 线性化为 BT.2408 scRGB (~4.93)，绝非 sRGB EOTF 的 ~0.52
    let code_1000nits = (0.7518 * 65535.0_f32).round() as u16;
    let samples = [code_1000nits, code_1000nits, code_1000nits, u16::MAX];
    let (rgba16f, peak) = decode_pq_hlg_u16_to_scrgb(&samples, 1, 1, cicp).unwrap();
    let lin = f16::from_bits(rgba16f[0]).to_f32();
    assert!(
        (lin - 4.93).abs() < 0.25 && peak > 4.5,
        "PQ 1000-nit 码值应走 PQ EOTF 映射至 ~4.93 scRGB，实际 lin={lin}, peak={peak}"
    );

    // 3) 验证 HLG 16-bit 整数高光码值 1.0 线性化 > 1.0 scRGB
    let hlg_cicp = Cicp::from_raw(9, 18, 0, true);
    let hlg_samples = [u16::MAX, u16::MAX, u16::MAX, u16::MAX];
    let (hlg_rgba, _) = decode_pq_hlg_u16_to_scrgb(&hlg_samples, 1, 1, hlg_cicp).unwrap();
    let hlg_lin = f16::from_bits(hlg_rgba[0]).to_f32();
    assert!(hlg_lin > 4.0, "HLG 1.0 码值应走 HLG EOTF 映射至 > 4.0 scRGB，实际 {hlg_lin}");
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
