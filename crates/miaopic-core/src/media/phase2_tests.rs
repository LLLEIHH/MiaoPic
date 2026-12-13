//! Phase 2 专项回归单元测试：
//! 1. 轨 B `Linear Display P3 FP16`（Display P3 PNG、CMYK 8/16-bit PSD、16-bit RGB PNG、线性光缩放）；
//! 2. `33³ RGBA16F` 画布 3D LUT（屏幕校准 + 双向 CMYK 软打样 + 线性 scRGB 输出）；
//! 3. 原始 CMYK 油墨吸管（CMYK8/CMYK16 PSD 按归一化坐标回查精确 `C/M/Y/K %`）；
//! 4. 超大长图（`1920×10000` 与 `256×18000` 超过 `MAX_DECODE_DIM`）流式鸟瞰底图 + `2048×2048` 虚拟瓦片裁切。

use std::io::Cursor;

use half::f16;
use moxcms::{ColorProfile, RenderingIntent};

use crate::color_core::{self, LUT_3D_F16_LEN};
use crate::media::decode;
use crate::media::format::ImageFormat;
use crate::media::hdr::math::{mul_mat3, MAT3_P3_TO_REC709, MAT3_REC709_TO_P3};
use crate::media::hdr::LinearColorSpace;
use crate::media::psd::testpsd::PsdBuilder;
use crate::media::router_hdr;
use crate::media::sample_pixel::{clear_sample_source_cache, sample_source_pixel};
use crate::media::tile_engine::{
    clear_tile_session_cache, decode_overview_file, decode_tile_file, probe_tile_info,
};

fn build_png_with_icc(w: u32, h: u32, rgb: [u8; 3], icc: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut info = png::Info::with_size(w, h);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Eight;
        if let Some(bytes) = icc {
            info.icc_profile = Some(std::borrow::Cow::Owned(bytes.to_vec()));
        }
        let mut writer = png::Encoder::with_info(Cursor::new(&mut out), info)
            .unwrap()
            .write_header()
            .unwrap();
        let mut data = Vec::with_capacity((w as usize) * (h as usize) * 3);
        for _ in 0..(w * h) {
            data.extend_from_slice(&rgb);
        }
        writer.write_image_data(&data).unwrap();
    }
    out
}

fn build_png_16bit_rgb(w: u32, h: u32, rgb16: [u16; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Sixteen);
        let mut writer = enc.write_header().unwrap();
        let mut data = Vec::with_capacity((w as usize) * (h as usize) * 6);
        let px = [
            (rgb16[0] >> 8) as u8,
            rgb16[0] as u8,
            (rgb16[1] >> 8) as u8,
            rgb16[1] as u8,
            (rgb16[2] >> 8) as u8,
            rgb16[2] as u8,
        ];
        for _ in 0..(w * h) {
            data.extend_from_slice(&px);
        }
        writer.write_image_data(&data).unwrap();
    }
    out
}

/// 构造超大尺寸竖向分色长条 PNG（用于测试 `> 8192 px` 与 `> 16384 px` 虚拟瓦片管线，压缩率极高仅数十 KB）。
fn build_striped_tall_png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().unwrap();
        let mut stream = writer.stream_writer().unwrap();
        use std::io::Write;
        let top_row: Vec<u8> = [220u8, 30, 40].repeat(w as usize);
        let mid_row: Vec<u8> = [30u8, 200, 50].repeat(w as usize);
        let bot_row: Vec<u8> = [25u8, 80, 235].repeat(w as usize);
        for y in 0..h {
            let row = if y < 2048 {
                &top_row
            } else if y < 4096 {
                &mid_row
            } else {
                &bot_row
            };
            stream.write_all(row).unwrap();
        }
        stream.finish().unwrap();
    }
    out
}

#[test]
fn mat3_p3_and_rec709_are_exact_inverses() {
    let probes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.42, 0.71, 0.19]];
    for rgb in probes {
        let rt = mul_mat3(&MAT3_P3_TO_REC709, mul_mat3(&MAT3_REC709_TO_P3, rgb));
        for c in 0..3 {
            assert!(
                (rt[c] - rgb[c]).abs() < 1e-4,
                "Rec.709 ↔ P3 矩阵应互逆：{rgb:?} -> {rt:?}"
            );
        }
    }
}

#[test]
fn track_b_preserves_display_p3_red_in_linear_p3_fp16() {
    let dir = tempfile::tempdir().unwrap();
    let p3_icc = ColorProfile::new_display_p3().encode().unwrap();
    let png_bytes = build_png_with_icc(32, 32, [255, 0, 0], Some(&p3_icc));
    let path = dir.path().join("p3_red.png");
    std::fs::write(&path, &png_bytes).unwrap();

    let hdr_img = router_hdr::decode_hdr_preview(&path, 2560, false)
        .expect("Display P3 PNG 应成功走轨 B Linear P3 FP16");
    assert_eq!(hdr_img.color_space, LinearColorSpace::LinearDisplayP3);
    assert_eq!((hdr_img.width, hdr_img.height), (32, 32));

    let r = f16::from_bits(hdr_img.rgba16f[0]).to_f32();
    let g = f16::from_bits(hdr_img.rgba16f[1]).to_f32();
    let b = f16::from_bits(hdr_img.rgba16f[2]).to_f32();
    assert!(
        (r - 1.0).abs() < 0.02 && g.abs() < 0.02 && b.abs() < 0.02,
        "Display P3 纯红在 Linear Display P3 工作空间应接近 (1, 0, 0)，实际 ({r}, {g}, {b})"
    );
}

#[test]
fn track_b_decodes_cmyk_psd_and_16bit_png_to_linear_p3() {
    let dir = tempfile::tempdir().unwrap();

    // 1) CMYK 16-bit PSD -> Linear Display P3 FP16
    let psd_path = dir.path().join("cmyk16.psd");
    let psd_bytes = PsdBuilder::cmyk8(48, 32).depth(16).solid(0xFFFF).build(); // 反相全满 = 0% 油墨纸白
    std::fs::write(&psd_path, &psd_bytes).unwrap();
    let cmyk_img = router_hdr::decode_hdr_preview(&psd_path, 2560, false).unwrap();
    assert_eq!(cmyk_img.color_space, LinearColorSpace::LinearDisplayP3);
    assert_eq!(cmyk_img.bit_depth, 16);
    let r = f16::from_bits(cmyk_img.rgba16f[0]).to_f32();
    let g = f16::from_bits(cmyk_img.rgba16f[1]).to_f32();
    let b = f16::from_bits(cmyk_img.rgba16f[2]).to_f32();
    assert!(r > 0.9 && g > 0.9 && b > 0.9, "CMYK 纸白在线性 P3 应接近 1.0，实际 ({r},{g},{b})");

    // 2) 16-bit PNG -> Linear Display P3 FP16 + 线性光缩放
    let png16_path = dir.path().join("grad16.png");
    std::fs::write(&png16_path, build_png_16bit_rgb(64, 48, [32768, 32768, 32768])).unwrap();
    let png16_img = router_hdr::decode_hdr_preview(&png16_path, 32, false).unwrap();
    assert_eq!(png16_img.color_space, LinearColorSpace::LinearDisplayP3);
    assert_eq!(png16_img.bit_depth, 16);
    assert_eq!((png16_img.width, png16_img.height), (32, 24));
    let mid = f16::from_bits(png16_img.rgba16f[0]).to_f32();
    assert!((mid - 0.214).abs() < 0.03, "sRGB 0.5 线性化后应约 0.214，实际 {mid}");
}

#[test]
fn canvas_3d_lut_rgba16f_supports_display_calibration_and_scrgb() {
    let p3_icc = ColorProfile::new_display_p3().encode().unwrap();
    let sdr_lut = color_core::build_canvas_3d_lut_33_rgba16f(
        Some(&p3_icc),
        None,
        RenderingIntent::RelativeColorimetric,
        false,
    )
    .expect("Display P3 -> Display P3 3D LUT 应成功构建");
    assert_eq!(sdr_lut.len(), LUT_3D_F16_LEN);

    // P3 -> P3 对纯红节点 (r=32, g=0, b=0) 应为恒等 (1, 0, 0)
    let red_idx = 32 * 4;
    let r = f16::from_bits(sdr_lut[red_idx]).to_f32();
    let g = f16::from_bits(sdr_lut[red_idx + 1]).to_f32();
    assert!((r - 1.0).abs() < 0.02 && g < 0.02, "P3->P3 恒等纯红应为 (1,0,0)，实际 ({r},{g})");

    // 线性 scRGB 输出应保留 Display P3 纯红在 Rec.709 中的超 1.0 R 与负 G 值
    let hdr_lut = color_core::build_canvas_3d_lut_33_rgba16f(
        None,
        None,
        RenderingIntent::RelativeColorimetric,
        true,
    )
    .expect("Display P3 -> Linear scRGB 3D LUT 应成功构建");
    let hr = f16::from_bits(hdr_lut[red_idx]).to_f32();
    let hg = f16::from_bits(hdr_lut[red_idx + 1]).to_f32();
    assert!(hr > 1.15 && hg < -0.02, "P3 纯红在 scRGB LUT 应保留广色域 (R>1.15, G<0)，实际 ({hr},{hg})");
}

#[test]
fn sample_source_pixel_reads_exact_cmyk_ink_from_psd() {
    clear_sample_source_cache();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ink_test.psd");
    // PSD CMYK 内部为反相存储：C=200(78.4%), M=50(19.6%), Y=0(0%), K=100(39.2%)
    let (c, m, y, k) = (200u8, 50u8, 0u8, 100u8);
    let psd_bytes = PsdBuilder::cmyk8(16, 16)
        .planes(vec![
            vec![!c; 256],
            vec![!m; 256],
            vec![!y; 256],
            vec![!k; 256],
        ])
        .build();
    std::fs::write(&path, &psd_bytes).unwrap();

    let s = sample_source_pixel(&path, 0.5, 0.5).expect("CMYK PSD 吸管应成功");
    assert!(s.has_cmyk);
    assert_eq!(s.color_mode, "CMYK");
    assert!((s.c - 78.4).abs() < 0.3, "C 应为 ~78.4%，实际 {}", s.c);
    assert!((s.m - 19.6).abs() < 0.3, "M 应为 ~19.6%，实际 {}", s.m);
    assert!(s.y.abs() < 0.1, "Y 应为 0%，实际 {}", s.y);
    assert!((s.k - 39.2).abs() < 0.3, "K 应为 ~39.2%，实际 {}", s.k);
    assert!(s.hex.starts_with('#') && s.hex.len() == 7);

    // 二次同文件采样应命中单槽内存缓存
    let s2 = sample_source_pixel(&path, 0.25, 0.75).unwrap();
    assert!(s2.has_cmyk && (s2.c - s.c).abs() < 0.01);
    clear_sample_source_cache();
}

#[test]
fn oversized_tall_strip_png_decodes_overview_and_virtual_tiles_without_error() {
    clear_tile_session_cache();
    let dir = tempfile::tempdir().unwrap();
    // 256×18000 超过传统 MAX_DECODE_DIM (16384)，验证缩略图/鸟瞰与虚拟瓦片全链路无报错
    let path = dir.path().join("ecommerce_strip.png");
    let png_bytes = build_striped_tall_png(256, 18_000);
    std::fs::write(&path, &png_bytes).unwrap();

    // 1) 常规 decode_for_tier 对超限 PNG 自动回退流式鸟瞰，绝不报「边长超限」
    let (thumb_src, nw, nh) =
        decode::decode_for_tier(ImageFormat::Png, &png_bytes, crate::media::ThumbTier::Quality, Some(1024))
            .expect("超限长条 PNG 不应再报边长超限");
    assert_eq!((nw, nh), (256, 18_000));
    assert!(thumb_src.height <= 1024);

    // 2) probe_tile_info 正确识别需要虚拟瓦片
    let info = probe_tile_info(&path).unwrap();
    assert!(info.needs_tiling);
    assert_eq!((info.width, info.height), (256, 18_000));
    assert_eq!(info.cols, 1);
    assert_eq!(info.rows, 9);

    // 3) 鸟瞰底图 <= 2048 px
    let ov = decode_overview_file(&path, 2048, None).unwrap();
    assert_eq!((ov.natural_width, ov.natural_height), (256, 18_000));
    assert_eq!(ov.image.height, 2048);

    // 4) 第 0 块瓦片 (0,0) 应为顶部红色，第 1 块瓦片 (0,1) 应为中部绿色，第 8 块瓦片 (0,8) 应为底部蓝色且高度为 18000 - 8*2048 = 1616
    let t0 = decode_tile_file(&path, 0, 0, 2048, None).unwrap();
    assert_eq!((t0.image.width, t0.image.height), (256, 2048));
    assert_eq!(&t0.image.rgba[0..4], &[220, 30, 40, 255]);

    let t1 = decode_tile_file(&path, 0, 1, 2048, None).unwrap();
    assert_eq!((t1.image.width, t1.image.height), (256, 2048));
    assert_eq!(&t1.image.rgba[0..4], &[30, 200, 50, 255]);

    let t8 = decode_tile_file(&path, 0, 8, 2048, None).unwrap();
    assert_eq!((t8.image.width, t8.image.height), (256, 1616));
    assert_eq!(&t8.image.rgba[0..4], &[25, 80, 235, 255]);

    clear_tile_session_cache();
}

/// 构造超大尺寸 Adam7 隔行扫描（interlaced）PNG：前 2048 行为红色，其余为绿色。
fn build_adam7_interlaced_tall_png(w: u32, h: u32) -> Vec<u8> {
    use std::io::Write;
    const PASSES: [(u32, u32, u32, u32); 7] = [
        (0, 8, 0, 8),
        (4, 8, 0, 8),
        (0, 4, 4, 8),
        (2, 4, 0, 4),
        (0, 2, 2, 4),
        (1, 2, 0, 2),
        (0, 1, 1, 2),
    ];

    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for (x0, xs, y0, ys) in PASSES {
        if w <= x0 || h <= y0 {
            continue;
        }
        let pass_w = (w - x0).div_ceil(xs) as usize;
        let mut red_line = Vec::with_capacity(1 + pass_w * 3);
        red_line.push(0); // Filter: None
        for _ in 0..pass_w {
            red_line.extend_from_slice(&[220, 30, 40]);
        }
        let mut green_line = Vec::with_capacity(1 + pass_w * 3);
        green_line.push(0); // Filter: None
        for _ in 0..pass_w {
            green_line.extend_from_slice(&[30, 200, 50]);
        }
        let mut y = y0;
        while y < h {
            zlib.write_all(if y < 2048 { &red_line } else { &green_line }).unwrap();
            y += ys;
        }
    }
    let idat = zlib.finish().unwrap();

    let mut out = Vec::new();
    {
        let mut info = png::Info::with_size(w, h);
        info.color_type = png::ColorType::Rgb;
        info.bit_depth = png::BitDepth::Eight;
        info.interlaced = true;
        let mut writer = png::Encoder::with_info(Cursor::new(&mut out), info)
            .unwrap()
            .write_header()
            .unwrap();
        writer.write_chunk(png::chunk::IDAT, &idat).unwrap();
        drop(writer); // Drop 自动写入 IEND
    }
    out
}

#[test]
fn oversized_adam7_interlaced_png_decodes_overview_and_tiles_cleanly() {
    clear_tile_session_cache();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("adam7_tall.png");
    let png_bytes = build_adam7_interlaced_tall_png(128, 9000);
    std::fs::write(&path, &png_bytes).unwrap();

    let info = probe_tile_info(&path).unwrap();
    assert!(info.needs_tiling);
    assert_eq!((info.width, info.height), (128, 9000));

    let ov = decode_overview_file(&path, 1024, None).unwrap();
    assert_eq!((ov.natural_width, ov.natural_height), (128, 9000));
    assert_eq!(ov.image.height, 1024);

    let t0 = decode_tile_file(&path, 0, 0, 2048, None).unwrap();
    assert_eq!((t0.image.width, t0.image.height), (128, 2048));
    assert_eq!(&t0.image.rgba[0..4], &[220, 30, 40, 255], "Adam7 第 0 瓦片应为红色");

    let t1 = decode_tile_file(&path, 0, 1, 2048, None).unwrap();
    assert_eq!((t1.image.width, t1.image.height), (128, 2048));
    assert_eq!(&t1.image.rgba[0..4], &[30, 200, 50, 255], "Adam7 第 1 瓦片应为绿色");

    clear_tile_session_cache();
}
