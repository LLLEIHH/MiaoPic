//! 第四阶段端到端验收测试：
//! 1. UltraHDR `ultrahdr-core` + `jpeg-encoder` + MPF/ISO 21496-1 编码与零 CPU 双纹理拆分往返
//! 2. 离线 HDR→SDR 六步管线（99.8% 高光噪点免疫测光、sRGB / Display P3 / CMYK 目标色域、HDR 块清洗）
//! 3. UltraHDR EV==0 免重编码无损 SDR 基图剥离
//! 4. 零解码无损快车道（JPEG/PNG/WebP 隐私+HDR 元数据清洗、$D_4$ 群 EXIF 旋转）
//! 5. 512 MiB 在途字节预算信号量与 64 KB Progressive JPEG 解压炸弹拦截

use std::fs;
use std::io::Cursor;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use half::f16;

use crate::media::convert::{convert_single_image, ConvertSingleParams};
use crate::media::decode::{self, DecodedImage};
use crate::media::format::ImageFormat;
use crate::media::hdr::math::nits_to_pq;
use crate::media::hdr::ultrahdr::{
    decode_ultrahdr_dual_scaled, decode_ultrahdr_linear, probe_ultrahdr,
};
use crate::media::hdr::ultrahdr_encode::encode_ultrahdr_jpeg;
use crate::media::hdr::{HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};
use crate::media::hdr_export::{
    hdr_to_sdr_export_pixels, measure_peak_nits_p998, ExportColorSpace,
};
use crate::media::lossless_ops::{
    compose_exif_orientation, lossless_rotate_orientation, lossless_scrub_bytes, ScrubOptions,
};
use crate::media::mem_budget::{precheck_image_header_bytes, PixelByteBudget};
use crate::media::router_hdr::{self, HdrPreviewFrame};
use crate::media::testdata;

fn build_synthetic_hdr_image(w: u32, h: u32, body_val: f32, firefly_val: f32, firefly_count: usize) -> HdrLinearImage {
    let n = (w as usize) * (h as usize);
    let mut rgba16f = Vec::with_capacity(n * 4);
    let one = f16::from_f32(1.0).to_bits();
    for i in 0..n {
        let v = if i < firefly_count { firefly_val } else { body_val };
        let b = f16::from_f32(v).to_bits();
        let g = f16::from_f32(v * 0.85).to_bits();
        let r = f16::from_f32(v * 0.6).to_bits();
        rgba16f.extend_from_slice(&[b, g, r, one]);
    }
    HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::DisplayPQ,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 16,
        max_nits: 10_000.0,
        profile_label: "Synthetic PQ".into(),
    }
}

fn default_convert_params(src: &std::path::Path, dst: &std::path::Path, fmt: &str) -> ConvertSingleParams {
    ConvertSingleParams {
        src_path: src.to_path_buf(),
        output_path: dst.to_path_buf(),
        asset_id: None,
        format: fmt.to_string(),
        quality: 90,
        lossless: false,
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
    }
}

#[test]
fn ultrahdr_encode_probe_and_zero_cpu_dual_texture_roundtrip() {
    // 1) 构造高动态场景（上半部 4.0 scRGB ≈ 812 nits 高光，下半部 0.5 scRGB SDR 中灰）
    let (w, h) = (32u32, 32u32);
    let mut rgba16f = Vec::with_capacity((w * h * 4) as usize);
    let one = f16::from_f32(1.0).to_bits();
    for y in 0..h {
        let val = if y < h / 2 { 4.0f32 } else { 0.4f32 };
        let hv = f16::from_f32(val).to_bits();
        for _ in 0..w {
            rgba16f.extend_from_slice(&[hv, hv, hv, one]);
        }
    }
    let hdr = HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::DisplayPQ,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 16,
        max_nits: 1000.0,
        profile_label: "Test HDR".into(),
    };

    // 2) 生成对应 SDR 基图并用纯 Apache-2.0 ultrahdr-core + jpeg-encoder 编码 UltraHDR JPEG
    let sdr_buf = hdr_to_sdr_export_pixels(&hdr, ToneMapOperator::Bt2390, 0.0, ExportColorSpace::Srgb).unwrap();
    let sdr_img = DecodedImage::new(w, h, sdr_buf.pixels).unwrap();
    let srgb_icc = ExportColorSpace::Srgb.icc_bytes();
    let uhdr_bytes = encode_ultrahdr_jpeg(&hdr, &sdr_img, 92, Some(&srgb_icc), false).unwrap();

    // 验证包含 ISO 21496-1 URN 与 MPF 偏移表
    assert!(uhdr_bytes.windows(28).any(|w| w == b"urn:iso:std:iso:ts:21496:-1\0"));
    assert!(uhdr_bytes.windows(4).any(|w| w == b"MPF\0"));

    // 3) 探测 + 零 CPU 双纹理拆分 + Router 预览帧 + CPU 线性重构
    let meta = probe_ultrahdr(&uhdr_bytes).expect("编码产物应被识别为 UltraHDR GainMap");
    assert_eq!(meta.kind, HdrKind::GainMap);

    let dual = decode_ultrahdr_dual_scaled(&uhdr_bytes, 0).unwrap().expect("应成功拆分双纹理");
    assert_eq!((dual.width, dual.height), (w, h));
    assert_eq!(dual.base_rgba8.len(), (w * h * 4) as usize);
    assert!(dual.gainmap_width > 0 && dual.gainmap_height > 0);
    assert_eq!(dual.gainmap_rgba8.len(), (dual.gainmap_width * dual.gainmap_height * 4) as usize);

    let tmp = tempfile::TempDir::new().unwrap();
    let uhdr_path = tmp.path().join("sample_uhdr.jpg");
    fs::write(&uhdr_path, &uhdr_bytes).unwrap();
    match router_hdr::decode_hdr_preview_frame_cancellable(&uhdr_path, 0, false, None).unwrap() {
        HdrPreviewFrame::GainMapDual(d) => assert_eq!((d.width, d.height), (w, h)),
        HdrPreviewFrame::Linear(_) => panic!("UltraHDR 预览必须走零 CPU 双纹理快路径"),
    }

    let linear = decode_ultrahdr_linear(&uhdr_bytes, 1.0).unwrap().unwrap();
    let top_luma = f16::from_bits(linear.rgba16f[0]).to_f32();
    let bot_luma = f16::from_bits(linear.rgba16f[((h - 1) * w * 4) as usize]).to_f32();
    assert!(top_luma > 2.0 && top_luma > bot_luma * 2.5, "合成后高光应远高于暗部: top={top_luma}, bot={bot_luma}");
}

#[test]
fn hdr_export_six_step_p998_firefly_immunity_and_gamut_targets() {
    // 32×32 = 1024 像素：1022 像素位于 ~400 nits (1.97 scRGB)，2 颗异常噪点 (0.195% < 0.2%) 高达 10000 nits
    let hdr = build_synthetic_hdr_image(32, 32, 400.0 / 203.0, 10_000.0 / 203.0, 2);
    let p998 = measure_peak_nits_p998(&hdr, 0.0);
    assert!(
        (300.0..500.0).contains(&p998),
        "99.8% 分位测光必须免疫 0.2% 内 10000-nit 单点噪点，实测 {p998:.1} nits"
    );

    // 构造带 cICP(PQ) + mDCV + cLLI 的 HDR PNG3，测试六步导出至 sRGB PNG / Display P3 JPEG / CMYK JPEG & TIFF
    let tmp = tempfile::TempDir::new().unwrap();
    let hdr_png = tmp.path().join("source_pq.png");
    {
        let mut buf = Vec::new();
        let mut enc = png::Encoder::new(Cursor::new(&mut buf), 16, 16);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Sixteen);
        let mut writer = enc.write_header().unwrap();
        writer.write_chunk(png::chunk::cICP, &[9, 16, 0, 1]).unwrap();
        writer.write_chunk(png::chunk::cLLI, &[0x00, 0x98, 0x96, 0x80, 0x00, 0x3D, 0x09, 0x00]).unwrap();
        let pq_600 = (nits_to_pq(600.0) * 65535.0).round() as u16;
        let mut px = Vec::with_capacity(16 * 16 * 6);
        for _ in 0..256 {
            px.extend_from_slice(&pq_600.to_be_bytes());
            px.extend_from_slice(&(pq_600 / 2).to_be_bytes());
            px.extend_from_slice(&(pq_600 / 3).to_be_bytes());
        }
        writer.write_image_data(&px).unwrap();
        drop(writer);
        fs::write(&hdr_png, &buf).unwrap();
    }

    // A) 导出洁净 sRGB PNG：嵌入 iCCP，绝不含 cICP / mDCV / cLLI
    let out_png = tmp.path().join("clean_srgb.png");
    let res_png = convert_single_image(&default_convert_params(&hdr_png, &out_png, "png"), None, false).unwrap();
    assert!(res_png.hdr_converted);
    let png_bytes = fs::read(&out_png).unwrap();
    assert!(png_bytes.windows(4).any(|w| w == b"iCCP"), "导出 PNG 应嵌入目标 SDR ICC");
    assert!(!png_bytes.windows(4).any(|w| w == b"cICP"), "导出 SDR PNG 必须剥离 cICP");
    assert!(!png_bytes.windows(4).any(|w| w == b"cLLI"), "导出 SDR PNG 必须剥离 cLLI");

    // B) 导出 Display P3 JPEG：嵌入 Display P3 ICC
    let out_p3 = tmp.path().join("out_p3.jpg");
    let mut p3_req = default_convert_params(&hdr_png, &out_p3, "jpg");
    p3_req.color_space = "display_p3".into();
    convert_single_image(&p3_req, None, false).unwrap();
    let p3_bytes = fs::read(&out_p3).unwrap();
    let (p3_icc, _) = crate::color_core::extract_jpeg_icc_and_exif_adobe_rgb(&p3_bytes);
    let p3_desc = p3_icc
        .as_deref()
        .and_then(crate::media::hdr::extract_icc_description_ascii)
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(p3_desc.contains("p3"), "Display P3 导出应内嵌 P3 ICC，实际: {p3_desc}");

    // C) 导出印刷 CMYK JPEG 与 TIFF
    let out_cmyk_jpg = tmp.path().join("out_cmyk.jpg");
    let mut cmyk_req = default_convert_params(&hdr_png, &out_cmyk_jpg, "jpg");
    cmyk_req.color_space = "cmyk".into();
    convert_single_image(&cmyk_req, None, false).unwrap();
    let cmyk_jpg_bytes = fs::read(&out_cmyk_jpg).unwrap();
    let mut zdec = zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(&cmyk_jpg_bytes));
    zdec.decode_headers().unwrap();
    assert_eq!(zdec.input_colorspace(), Some(zune_jpeg::zune_core::colorspace::ColorSpace::CMYK));

    let out_cmyk_tif = tmp.path().join("out_cmyk.tiff");
    let mut cmyk_tif_req = default_convert_params(&hdr_png, &out_cmyk_tif, "tiff");
    cmyk_tif_req.color_space = "cmyk".into();
    convert_single_image(&cmyk_tif_req, None, false).unwrap();
    let mut tdec = tiff::decoder::Decoder::new(Cursor::new(fs::read(&out_cmyk_tif).unwrap())).unwrap();
    assert_eq!(tdec.colortype().unwrap(), tiff::ColorType::CMYK(8));
}

#[test]
fn ultrahdr_ev0_lossless_sdr_base_extraction_strips_gainmap() {
    let hdr = build_synthetic_hdr_image(16, 16, 3.0, 3.0, 0);
    let sdr_buf = hdr_to_sdr_export_pixels(&hdr, ToneMapOperator::Bt2390, 0.0, ExportColorSpace::Srgb).unwrap();
    let sdr_img = DecodedImage::new(16, 16, sdr_buf.pixels).unwrap();
    let uhdr_bytes = encode_ultrahdr_jpeg(&hdr, &sdr_img, 90, Some(&ExportColorSpace::Srgb.icc_bytes()), false).unwrap();

    let tmp = tempfile::TempDir::new().unwrap();
    let src = tmp.path().join("photo_uhdr.jpg");
    fs::write(&src, &uhdr_bytes).unwrap();

    // 1) 同格式 JPG 且 EV == 0 → 免重编码无损直剥 Gain Map
    let dst_jpg = tmp.path().join("photo_sdr.jpg");
    let r_jpg = convert_single_image(&default_convert_params(&src, &dst_jpg, "jpg"), None, false).unwrap();
    assert!(r_jpg.hdr_converted);
    assert_eq!(r_jpg.tone_map_used.as_deref(), Some("sdr_base_lossless"));
    let out_jpg = fs::read(&dst_jpg).unwrap();
    assert!(probe_ultrahdr(&out_jpg).is_none(), "导出 SDR JPEG 不得残留 UltraHDR 标记");
    assert!(!out_jpg.windows(4).any(|w| w == b"MPF\0"));
    assert!(!out_jpg.windows(6).any(|w| w == b"hdrgm:"));
    assert!(out_jpg.len() < uhdr_bytes.len());

    // 2) 跨格式 PNG 且 EV == 0 → Step 1 原生 SDR Base 直提
    let dst_png = tmp.path().join("photo_sdr.png");
    let r_png = convert_single_image(&default_convert_params(&src, &dst_png, "png"), None, false).unwrap();
    assert!(r_png.hdr_converted);
    assert_eq!(r_png.tone_map_used.as_deref(), Some("sdr_base_extract"));
}

#[test]
fn lossless_zero_decode_metadata_scrub_and_d4_rotation() {
    // 验证 D4 群封闭性：4 次 90° 回到自身，2 次 180° 回到自身，翻转态 2 顺转 90° -> 7 -> 4 -> 5 -> 2
    for o in 1..=8u16 {
        let mut cur = o;
        for _ in 0..4 {
            cur = compose_exif_orientation(cur, 90);
        }
        assert_eq!(cur, o, "orientation {o} 旋转 4×90° 应恒等");
        assert_eq!(compose_exif_orientation(compose_exif_orientation(o, 180), 180), o);
    }
    assert_eq!(compose_exif_orientation(2, 90), 7);

    // JPEG 隐私清洗 + 无损旋转
    let jpg = testdata::solid_jpeg(16, 12, [100, 150, 200]);
    let mut dirty_jpg = Vec::new();
    dirty_jpg.extend_from_slice(&jpg[..2]);
    let secret = b"GPS:39.9042,116.4074";
    dirty_jpg.extend_from_slice(&[0xFF, 0xFE]);
    dirty_jpg.extend_from_slice(&((secret.len() + 2) as u16).to_be_bytes());
    dirty_jpg.extend_from_slice(secret);
    dirty_jpg.extend_from_slice(&jpg[2..]);

    let clean_jpg = lossless_scrub_bytes(ImageFormat::Jpeg, &dirty_jpg, ScrubOptions::default()).unwrap();
    assert!(!clean_jpg.windows(secret.len()).any(|w| w == secret), "JPEG COM 隐私注释必须被清洗");
    let rot90 = lossless_rotate_orientation(ImageFormat::Jpeg, &clean_jpg, 90).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::Jpeg, &rot90), 6);
    let rot180 = lossless_rotate_orientation(ImageFormat::Jpeg, &rot90, 90).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::Jpeg, &rot180), 3);

    // PNG 隐私+HDR 清洗 + 无损旋转
    let mut dirty_png = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut dirty_png), 8, 6);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_chunk(png::chunk::cICP, &[9, 16, 0, 1]).unwrap();
        w.write_chunk(png::chunk::tEXt, b"Author\0SecretDesigner").unwrap();
        w.write_image_data(&[128u8; 8 * 6 * 4]).unwrap();
    }
    let clean_png = lossless_scrub_bytes(ImageFormat::Png, &dirty_png, ScrubOptions::default()).unwrap();
    assert!(!clean_png.windows(4).any(|w| w == b"cICP"));
    assert!(!clean_png.windows(14).any(|w| w == b"SecretDesigner"));
    let png_rot = lossless_rotate_orientation(ImageFormat::Png, &clean_png, 270).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::Png, &png_rot), 8);

    // WebP 无损旋转 + 隐私清洗
    let raw_webp = webp::Encoder::from_rgba(&[90u8; 8 * 6 * 4], 8, 6).encode_lossless().to_vec();
    let webp_rot = lossless_rotate_orientation(ImageFormat::WebP, &raw_webp, 90).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::WebP, &webp_rot), 6);
    let webp_clean = lossless_scrub_bytes(ImageFormat::WebP, &webp_rot, ScrubOptions::default()).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::WebP, &webp_clean), 1);
}

#[test]
fn pixel_byte_budget_semaphore_and_64k_progressive_jpeg_bomb_guard() {
    // 1) 全局字节预算信号量并发上限验证（4 线程各申请 32 MiB，上限 64 MiB）
    const MIB: usize = 1024 * 1024;
    let budget = Arc::new(PixelByteBudget::new(64 * MIB));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let b = Arc::clone(&budget);
            thread::spawn(move || {
                let _permit = b.acquire(32 * MIB);
                thread::sleep(Duration::from_millis(15));
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert!(budget.peak_in_flight_bytes() <= 64 * MIB, "在途字节峰值不得超出 64 MiB 上限");
    assert_eq!(budget.in_flight_bytes(), 0, "全部 Permit 释放后在途字节必须归零");
    // 单张超过总上限时不得死锁（独占放行）
    {
        let _oversized = budget.acquire(128 * MIB);
        assert_eq!(budget.in_flight_bytes(), 64 * MIB);
    }
    assert_eq!(budget.in_flight_bytes(), 0);

    // 2) 64 KB 文件头预检拦截畸形超大 Progressive JPEG (SOF2 20000×20000)
    let mut bomb = vec![0xFF, 0xD8, 0xFF, 0xC2, 0x00, 0x11, 0x08];
    bomb.extend_from_slice(&20_000u16.to_be_bytes()); // height
    bomb.extend_from_slice(&20_000u16.to_be_bytes()); // width
    bomb.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9]);
    let pre = precheck_image_header_bytes(ImageFormat::Jpeg, &bomb);
    assert!(pre.is_progressive_jpeg);
    assert_eq!((pre.width, pre.height), (20_000, 20_000));
    assert!(pre.is_progressive_jpeg_bomb());

    let err = decode::decode_jpeg_fast_with_icc(&bomb, false).unwrap_err();
    assert!(err.to_string().contains("Progressive JPEG"), "应明确拦截 Progressive JPEG 炸弹: {err}");
}

#[test]
fn pixel_byte_budget_reentrant_same_thread_does_not_deadlock() {
    const MIB: usize = 1024 * 1024;
    let budget = Arc::new(PixelByteBudget::new(64 * MIB));

    // 外层已占满 64 MiB 配额，同线程重入嵌套申请不得自锁
    {
        let outer = budget.acquire(64 * MIB);
        assert_eq!(budget.in_flight_bytes(), 64 * MIB);
        {
            let inner_small = budget.acquire(32 * MIB);
            assert_eq!(budget.in_flight_bytes(), 64 * MIB);
            {
                let inner_large = budget.acquire(64 * MIB);
                assert_eq!(budget.in_flight_bytes(), 64 * MIB);
                drop(inner_large);
            }
            drop(inner_small);
        }
        assert_eq!(budget.in_flight_bytes(), 64 * MIB);
        drop(outer);
    }
    assert_eq!(budget.in_flight_bytes(), 0, "嵌套重入全部释放后在途字节必须精确归零");

    // 验证外层申请较小额度、内层申请更大额度时能正确按差值计账并在 Drop 后归零
    {
        let outer = budget.acquire(16 * MIB);
        assert_eq!(budget.in_flight_bytes(), 16 * MIB);
        {
            let inner = budget.acquire(48 * MIB);
            assert_eq!(budget.in_flight_bytes(), 48 * MIB);
            drop(inner);
        }
        assert_eq!(budget.in_flight_bytes(), 16 * MIB);
        drop(outer);
    }
    assert_eq!(budget.in_flight_bytes(), 0);
}

#[test]
fn cmyk_export_resize_preserves_cmy_when_k_is_zero_and_embeds_tiff_icc() {
    let tmp = tempfile::TempDir::new().unwrap();
    let src = tmp.path().join("pure_yellow.png");
    // 纯黄 RGB(255, 255, 0) 转 CMYK 后 K≈0、Y 极高；若错误按 RGBA 预乘会把 C/M/Y 全部乘以 K=0 变成纯白
    fs::write(&src, testdata::solid_png(32, 32, [255, 255, 0, 255])).unwrap();

    let out_tif = tmp.path().join("yellow_cmyk_16.tiff");
    let mut params = default_convert_params(&src, &out_tif, "tiff");
    params.color_space = "cmyk".into();
    params.max_edge = 16; // 触发 resize_and_rotate_export_buf 缩放分支
    let res = convert_single_image(&params, None, false).unwrap();
    assert_eq!((res.width, res.height), (16, 16));

    let tif_bytes = fs::read(&out_tif).unwrap();
    let mut dec = tiff::decoder::Decoder::new(Cursor::new(&tif_bytes)).unwrap();
    assert_eq!(dec.colortype().unwrap(), tiff::ColorType::CMYK(8));
    assert_eq!(dec.dimensions().unwrap(), (16, 16));
    let tiff::decoder::DecodingResult::U8(pixels) = dec.read_image().unwrap() else {
        panic!("预期 CMYK8 U8 解码结果");
    };
    let (c, m, y, k) = (pixels[0], pixels[1], pixels[2], pixels[3]);
    assert!(
        y > 150 && k < 30,
        "CMYK 缩放严禁将 K 当作 Alpha 预乘销毁 Y 通道，实际 CMYK=({c},{m},{y},{k})"
    );

    // 同时验证 Tag 34675 内嵌 ICC 已写入 TIFF
    let (model, _bits, icc) = crate::color_core::extract_tiff_color_info(&tif_bytes)
        .expect("应能读取导出 TIFF 色彩信息");
    assert_eq!(model, crate::color_core::ColorModel::Cmyk);
    assert!(
        icc.as_deref().is_some_and(|b| b.len() >= 128),
        "CMYK 导出 TIFF 必须写入 Tag 34675 内嵌 ICC"
    );
}

#[test]
fn lossless_scrub_preserves_exif_orientation_and_refuses_clobbering_non_orient_exif() {
    let tmp = tempfile::TempDir::new().unwrap();
    let base_jpg = testdata::solid_jpeg(24, 16, [120, 180, 90]);
    let rot90_jpg = lossless_rotate_orientation(ImageFormat::Jpeg, &base_jpg, 90).unwrap();
    assert_eq!(decode::extract_exif_orientation(ImageFormat::Jpeg, &rot90_jpg), 6);

    // 注入 COM 隐私注释
    let mut dirty_jpg = Vec::new();
    dirty_jpg.extend_from_slice(&rot90_jpg[..2]);
    let secret = b"GPS:31.2304,121.4737";
    dirty_jpg.extend_from_slice(&[0xFF, 0xFE]);
    dirty_jpg.extend_from_slice(&((secret.len() + 2) as u16).to_be_bytes());
    dirty_jpg.extend_from_slice(secret);
    dirty_jpg.extend_from_slice(&rot90_jpg[2..]);

    let src = tmp.path().join("oriented_dirty.jpg");
    fs::write(&src, &dirty_jpg).unwrap();

    // 1) strip_metadata=true + rotate=0 + quality>=95：走无损清洗快车道，洗掉隐私注释但保留 EXIF 方向 6
    let dst_keep = tmp.path().join("scrubbed_keep_orient.jpg");
    let mut p_keep = default_convert_params(&src, &dst_keep, "jpg");
    p_keep.quality = 95;
    p_keep.strip_metadata = true;
    p_keep.rotate_degrees = 0;
    convert_single_image(&p_keep, None, false).unwrap();
    let keep_bytes = fs::read(&dst_keep).unwrap();
    assert!(!keep_bytes.windows(secret.len()).any(|w| w == secret));
    assert_eq!(
        decode::extract_exif_orientation(ImageFormat::Jpeg, &keep_bytes),
        6,
        "无损清洗隐私元数据时必须保留原始 EXIF 旋转方向"
    );

    // 2) strip_metadata=true + rotate=90：方向 6 再顺转 90° -> 方向 3
    let dst_rot = tmp.path().join("scrubbed_rot90.jpg");
    let mut p_rot = default_convert_params(&src, &dst_rot, "jpg");
    p_rot.strip_metadata = true;
    p_rot.rotate_degrees = 90;
    convert_single_image(&p_rot, None, false).unwrap();
    let rot_bytes = fs::read(&dst_rot).unwrap();
    assert!(!rot_bytes.windows(secret.len()).any(|w| w == secret));
    assert_eq!(decode::extract_exif_orientation(ImageFormat::Jpeg, &rot_bytes), 3);

    // 3) 已有 EXIF 块不含 0x0112 标签时，无损旋转必须拒绝静默覆盖整块 EXIF（返回 UnsupportedFormat）
    let mut custom_tiff = Vec::new();
    custom_tiff.extend_from_slice(b"MM");
    custom_tiff.extend_from_slice(&42u16.to_be_bytes());
    custom_tiff.extend_from_slice(&8u32.to_be_bytes());
    custom_tiff.extend_from_slice(&1u16.to_be_bytes());
    // Tag 0x010F (Make) 而非 0x0112 (Orientation)
    custom_tiff.extend_from_slice(&0x010Fu16.to_be_bytes());
    custom_tiff.extend_from_slice(&2u16.to_be_bytes());
    custom_tiff.extend_from_slice(&4u32.to_be_bytes());
    custom_tiff.extend_from_slice(b"CAM\0");
    custom_tiff.extend_from_slice(&0u32.to_be_bytes());

    let mut exif_app1 = b"Exif\0\0".to_vec();
    exif_app1.extend_from_slice(&custom_tiff);
    let mut jpg_no_orient_tag = Vec::new();
    jpg_no_orient_tag.extend_from_slice(&base_jpg[..2]);
    jpg_no_orient_tag.extend_from_slice(&[0xFF, 0xE1]);
    jpg_no_orient_tag.extend_from_slice(&((exif_app1.len() + 2) as u16).to_be_bytes());
    jpg_no_orient_tag.extend_from_slice(&exif_app1);
    jpg_no_orient_tag.extend_from_slice(&base_jpg[2..]);

    let rot_err = lossless_rotate_orientation(ImageFormat::Jpeg, &jpg_no_orient_tag, 90)
        .expect_err("已有 EXIF 缺失 0x0112 标签时不得静默抹除原有 EXIF");
    assert_eq!(rot_err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);

    // 4) WebP 仅清 HDR (strip_hdr=true, strip_privacy=false) 时必须保留 EXIF 块
    let raw_webp = webp::Encoder::from_rgba(&[80u8; 8 * 6 * 4], 8, 6).encode_lossless().to_vec();
    let webp_with_exif = lossless_rotate_orientation(ImageFormat::WebP, &raw_webp, 90).unwrap();
    let webp_hdr_only = lossless_scrub_bytes(
        ImageFormat::WebP,
        &webp_with_exif,
        ScrubOptions { keep_icc: true, strip_privacy: false, strip_hdr: true },
    )
    .unwrap();
    assert_eq!(
        decode::extract_exif_orientation(ImageFormat::WebP, &webp_hdr_only),
        6,
        "WebP strip_hdr=true, strip_privacy=false 时不得误删 EXIF"
    );
}
