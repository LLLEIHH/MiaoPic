//! 第五阶段集成测试：L3 宿主托管动态编解码插件（真机 `libloading` 加载 `miaopic_codec_reference.dll`）、
//! TGA/DDS(DX10 RGBA16F HDR) 全管线贯通、ABI v2 单次流式宿主编码、AVIF UI 4:4:4 分类器与 GPL-3.0 门禁。

use std::path::{Path, PathBuf};

use half::f16;
use miaopic_codec_abi::{is_gpl3_compatible_spdx, MIAOPIC_CODEC_ABI_V2};
use tempfile::tempdir;

use super::convert::{convert_single_image, ConvertSingleParams};
use super::hdr::HdrKind;
use super::l3_dispatch::classify_ui_graphics_chroma_444;
use super::l3_host;
use super::router::Router;
use super::router_hdr;

fn locate_reference_dll() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let v3_root = manifest_dir.parent().and_then(Path::parent).expect("v3 root");
    let candidates = [
        v3_root.join("target").join("debug").join("miaopic_codec_reference.dll"),
        v3_root.join("target").join("release").join("miaopic_codec_reference.dll"),
        v3_root.join("codecs-l3-dev").join("miaopic_codec_reference.dll"),
    ];
    for c in &candidates {
        if c.is_file() {
            return c.clone();
        }
    }
    panic!(
        "未找到已编译的 miaopic_codec_reference.dll，请先执行 `cargo build -p miaopic-codec-reference`（已检查：{candidates:?}）"
    );
}

fn build_rle_tga_bgra(width: u16, height: u16, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = vec![0u8; 18];
    out[2] = 10; // RLE true-color
    out[12..14].copy_from_slice(&width.to_le_bytes());
    out[14..16].copy_from_slice(&height.to_le_bytes());
    out[16] = 32;
    out[17] = 0x28; // top-left origin + 8-bit alpha
    let mut rem = usize::from(width) * usize::from(height);
    while rem > 0 {
        let run = rem.min(128);
        out.push(0x80 | ((run - 1) as u8));
        out.extend_from_slice(&[rgba[2], rgba[1], rgba[0], rgba[3]]);
        rem -= run;
    }
    out
}

fn build_dx10_rgba16f_hdr_dds(width: u32, height: u32, linear_rgb: [f32; 3]) -> Vec<u8> {
    let mut dds = Vec::with_capacity(148 + (width * height * 8) as usize);
    dds.extend_from_slice(b"DDS ");
    let mut hdr = [0u8; 124];
    hdr[0..4].copy_from_slice(&124u32.to_le_bytes()); // dwSize
    hdr[4..8].copy_from_slice(&0x1007u32.to_le_bytes()); // CAPS|HEIGHT|WIDTH|PIXELFORMAT
    hdr[8..12].copy_from_slice(&height.to_le_bytes());
    hdr[12..16].copy_from_slice(&width.to_le_bytes());
    hdr[72..76].copy_from_slice(&32u32.to_le_bytes()); // ddspf.dwSize
    hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes()); // DDPF_FOURCC
    hdr[80..84].copy_from_slice(b"DX10");
    dds.extend_from_slice(&hdr);

    // DX10 header (20 bytes): DXGI_FORMAT_R16G16B16A16_FLOAT = 10
    let mut dx10 = [0u8; 20];
    dx10[0..4].copy_from_slice(&10u32.to_le_bytes());
    dx10[4..8].copy_from_slice(&3u32.to_le_bytes()); // RESOURCE_DIMENSION_TEXTURE2D
    dx10[12..16].copy_from_slice(&1u32.to_le_bytes()); // arraySize
    dds.extend_from_slice(&dx10);

    let r = f16::from_f32(linear_rgb[0]).to_le_bytes();
    let g = f16::from_f32(linear_rgb[1]).to_le_bytes();
    let b = f16::from_f32(linear_rgb[2]).to_le_bytes();
    let a = f16::from_f32(1.0).to_le_bytes();
    for _ in 0..(width * height) {
        dds.extend_from_slice(&r);
        dds.extend_from_slice(&g);
        dds.extend_from_slice(&b);
        dds.extend_from_slice(&a);
    }
    dds
}

#[test]
fn l3_resident_dll_host_allocated_tga_decode_encode_and_convert() {
    let dll = locate_reference_dll();
    let c1 = l3_host::load_plugin_file(&dll).expect("load reference L3 DLL");
    let c2 = l3_host::load_plugin_file(&dll).expect("idempotent resident load");
    assert!(std::sync::Arc::ptr_eq(&c1, &c2), "同路径常驻句柄必须幂等复用");
    assert!(c1.info.resident);
    assert_eq!(c1.info.spdx_license, "GPL-3.0-or-later");

    let st = l3_host::host_status();
    assert_eq!(st.abi_version, MIAOPIC_CODEC_ABI_V2);
    assert!(st.codecs.iter().any(|c| c.name == "miaopic-codec-tga-dds"));

    // 1) RLE TGA 两步宿主托管解码 + Router 预览 + convert 转 PNG
    let tmp = tempdir().expect("tempdir");
    let tga_path = tmp.path().join("sample_rle.tga");
    let tga_bytes = build_rle_tga_bgra(12, 10, [42, 180, 230, 200]);
    std::fs::write(&tga_path, &tga_bytes).expect("write tga");

    let router = Router::new(tmp.path().join("cache"));
    let preview = router
        .decode_preview_direct(&tga_path, None, 256, None)
        .expect("L3 TGA preview direct");
    assert_eq!((preview.decoded.width, preview.decoded.height), (12, 10));
    // finalize_direct 会预乘 alpha（200/255 ≈ 0.784）
    assert!(preview.decoded.rgba[2] > preview.decoded.rgba[0]);

    let png_out = tmp.path().join("out_from_tga.png");
    let conv = convert_single_image(
        &ConvertSingleParams {
            src_path: tga_path.clone(),
            output_path: png_out.clone(),
            asset_id: None,
            format: "png".into(),
            quality: 90,
            lossless: true,
            max_edge: 0,
            hdr_to_sdr: true,
            tone_map: "auto".into(),
            exposure_ev: 0.0,
            background_hex: None,
            overwrite_original: false,
            overwrite_confirmed: false,
            color_space: "srgb".into(),
            strip_metadata: true,
            rotate_degrees: 0,
        },
        None,
        false,
    )
    .expect("convert L3 TGA -> PNG");
    assert_eq!((conv.width, conv.height), (12, 10));
    assert!(png_out.is_file());

    // 2) ABI v2 单次流式宿主托管编码（RGBA8 -> TGA -> 再解码逐像素一致）
    let mut src_rgba = Vec::with_capacity(6 * 4 * 4);
    for y in 0..4u8 {
        for x in 0..6u8 {
            src_rgba.extend_from_slice(&[x * 40, y * 60, 128, 255]);
        }
    }
    let encoded_tga = c1
        .encode_rgba8(&l3_host::L3EncodeRequest {
            rgba: &src_rgba,
            width: 6,
            height: 4,
            format_ext: "tga",
            quality: 95,
            lossless: true,
            chroma_444: false,
            bg_rgb: Some([255, 255, 255]),
            icc: None,
        })
        .expect("L3 v2 single-pass host-sink encode");
    let decoded_back = c1.decode_bytes(&encoded_tga, "tga", 0).expect("decode back");
    assert_eq!((decoded_back.width, decoded_back.height), (6, 4));
    assert_eq!(decoded_back.pixels, src_rgba);
}

#[test]
fn l3_resident_dll_dx10_rgba16f_hdr_dds_pipeline_and_concurrency() {
    let dll = locate_reference_dll();
    let codec = l3_host::load_plugin_file(&dll).expect("load reference L3 DLL");

    let tmp = tempdir().expect("tempdir");
    let dds_path = tmp.path().join("hdr_lightprobe.dds");
    let dds_bytes = build_dx10_rgba16f_hdr_dds(16, 12, [2.5, 1.25, 0.5]);
    std::fs::write(&dds_path, &dds_bytes).expect("write hdr dds");

    // 1) 轨 B HDR 线性预览：直出 RGBA16F + SceneLinear，高光保留 > 2.0
    let hdr_img = router_hdr::decode_hdr_preview(&dds_path, 0, false)
        .expect("L3 HDR DDS preview");
    assert_eq!((hdr_img.width, hdr_img.height), (16, 12));
    assert_eq!(hdr_img.kind, HdrKind::SceneLinear);
    assert_eq!(hdr_img.bit_depth, 16);
    assert!(hdr_img.profile_label.starts_with("L3:"));
    let r0 = f16::from_bits(hdr_img.rgba16f[0]).to_f32();
    let g0 = f16::from_bits(hdr_img.rgba16f[1]).to_f32();
    assert!((r0 - 2.5).abs() < 0.02, "expected linear R≈2.5, got {r0}");
    assert!((g0 - 1.25).abs() < 0.02, "expected linear G≈1.25, got {g0}");

    // 2) 多线程并发复用同一进程常驻句柄（验证无锁卸载竞争与宿主分配线程安全）
    std::thread::scope(|s| {
        for _ in 0..6 {
            let c = std::sync::Arc::clone(&codec);
            let payload = dds_bytes.as_slice();
            s.spawn(move || {
                for _ in 0..4 {
                    let raw = c.decode_bytes(payload, "dds", 0).expect("concurrent L3 decode");
                    assert_eq!((raw.width, raw.height), (16, 12));
                    assert_eq!(raw.pixels.len(), 16 * 12 * 8);
                }
            });
        }
    });
}

#[test]
fn avif_ui_graphics_classifier_splits_444_ui_from_420_photo() {
    // 1) 白底锐利红字 UI 截图 -> 必须判定为 4:4:4（防红字边缘发虚）
    let (w, h) = (64u32, 64u32);
    let mut ui_rgba = vec![255u8; (w * h * 4) as usize];
    for y in 12..52 {
        for x in (10..54).step_by(2) {
            let idx = ((y * w + x) * 4) as usize;
            ui_rgba[idx] = 235;
            ui_rgba[idx + 1] = 24;
            ui_rgba[idx + 2] = 24;
            ui_rgba[idx + 3] = 255;
        }
    }
    assert!(
        classify_ui_graphics_chroma_444(&ui_rgba, w, h),
        "锐利红字 UI 图必须切至 AVIF YUV 4:4:4"
    );

    // 2) 含透明边界的扁平 UI 图标 -> 必须判定为 4:4:4
    let mut icon_rgba = vec![0u8; (w * h * 4) as usize];
    for y in 16..48 {
        for x in 16..48 {
            let idx = ((y * w + x) * 4) as usize;
            icon_rgba[idx..idx + 4].copy_from_slice(&[40, 120, 240, 255]);
        }
    }
    assert!(classify_ui_graphics_chroma_444(&icon_rgba, w, h));

    // 3) 丰富平滑色彩渐变摄影/渲染图（无透明、色板丰富、无高频尖锐彩边）-> 走 SVT-AV1 4:2:0
    let (pw, ph) = (128u32, 128u32);
    let mut photo_rgba = Vec::with_capacity((pw * ph * 4) as usize);
    for y in 0..ph {
        for x in 0..pw {
            let r = ((x * 2) % 256) as u8;
            let g = ((y * 2) % 256) as u8;
            let b = (((x + y) * 3 / 2) % 256) as u8;
            photo_rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    assert!(
        !classify_ui_graphics_chroma_444(&photo_rgba, pw, ph),
        "连续平滑摄影渐变应走 SVT-AV1 YUV 4:2:0 极速通道"
    );
}

#[test]
fn l3_gpl3_spdx_gate_and_invalid_library_rejection() {
    assert!(is_gpl3_compatible_spdx("BSD-2-Clause"));
    assert!(is_gpl3_compatible_spdx("BSD-3-Clause-Clear"));
    assert!(is_gpl3_compatible_spdx("LGPL-2.1-only"));
    assert!(is_gpl3_compatible_spdx("LGPL-3.0-or-later"));
    assert!(!is_gpl3_compatible_spdx("AGPL-3.0-only"));
    assert!(!is_gpl3_compatible_spdx("GPL-2.0-only"));
    assert!(!is_gpl3_compatible_spdx("Proprietary"));

    // 伪造无效动态库文件必须被安全拦截并记入 rejected 清单
    let tmp = tempdir().expect("tempdir");
    let bad_dll = tmp.path().join("miaopic_codec_broken.dll");
    std::fs::write(&bad_dll, b"not-a-valid-pe-dll").expect("write fake dll");
    let err = l3_host::load_plugin_file(&bad_dll);
    assert!(err.is_err());
    let status = l3_host::host_status();
    assert!(
        status
            .rejected
            .iter()
            .any(|r| r.library_path.ends_with("miaopic_codec_broken.dll")),
        "异常动态库应记录在 host_status().rejected 中便于审计"
    );
}

#[test]
fn l3_unsupported_dds_falls_back_to_tier1_decoder() {
    let dll = locate_reference_dll();
    let _codec = l3_host::load_plugin_file(&dll).expect("load reference L3 DLL");

    // 构造 4×4 DXT1 块压缩 DDS：L3 参考插件不支持 DXT1（返回 Unsupported），但内置 Tier-1 支持
    let mut dds = Vec::with_capacity(136);
    dds.extend_from_slice(b"DDS ");
    let mut hdr = [0u8; 124];
    hdr[0..4].copy_from_slice(&124u32.to_le_bytes()); // dwSize
    hdr[4..8].copy_from_slice(&0x1007u32.to_le_bytes()); // CAPS|HEIGHT|WIDTH|PIXELFORMAT
    hdr[8..12].copy_from_slice(&4u32.to_le_bytes()); // height
    hdr[12..16].copy_from_slice(&4u32.to_le_bytes()); // width
    hdr[72..76].copy_from_slice(&32u32.to_le_bytes()); // ddspf.dwSize
    hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes()); // DDPF_FOURCC
    hdr[80..84].copy_from_slice(b"DXT1");
    hdr[104..108].copy_from_slice(&0x1000u32.to_le_bytes()); // DDSCAPS_TEXTURE
    dds.extend_from_slice(&hdr);
    // 8 字节 DXT1 块：color0 = 纯红 RGB565 (0xF800), color1 = 纯蓝 (0x001F), 全选 color0
    dds.extend_from_slice(&0xF800u16.to_le_bytes());
    dds.extend_from_slice(&0x001Fu16.to_le_bytes());
    dds.extend_from_slice(&0u32.to_le_bytes());

    // 确认 L3 插件确实返回了 Err，而 decode::decode 能平滑回退至内置 Tier-1 解码成功
    let l3_res = super::l3_dispatch::try_decode_srgb8_with_icc(
        "dds",
        &dds,
        None,
        super::hdr::ToneMapOperator::Auto,
    );
    assert!(matches!(l3_res, Some(Err(_))), "L3 参考插件应对 DXT1 返回 Err");

    let decoded = super::decode::decode(super::format::ImageFormat::Dds, &dds)
        .expect("L3 返回 Unsupported/失败时必须自动回退至内置 Tier-1 解码器");
    assert_eq!((decoded.width, decoded.height), (4, 4));
    assert!(
        decoded.rgba[0] > 240 && decoded.rgba[1] < 15 && decoded.rgba[2] < 15,
        "Tier-1 DXT1 回退解码像素应为纯红，实际 {:?}",
        &decoded.rgba[0..4]
    );
}
