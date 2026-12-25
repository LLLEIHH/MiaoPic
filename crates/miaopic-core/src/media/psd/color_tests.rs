use super::*;
use crate::media::psd::testpsd::{cmyk_black_planes, cmyk_white_planes};

/// 构造纯色平面。
fn solid_planes(mode: PsdMode, depth: u16, value: u16, n: usize) -> Vec<Vec<u8>> {
    let ch = mode.base_channels();
    let bps = (depth as usize) / 8;
    (0..ch)
        .map(|_| {
            let mut p = Vec::with_capacity(n * bps);
            for _ in 0..n {
                if bps == 2 {
                    p.extend_from_slice(&value.to_be_bytes());
                } else {
                    p.push(value as u8);
                }
            }
            p
        })
        .collect()
}

// ---------- RGB ----------

#[test]
fn rgb8_solid_white() {
    let n = 4usize;
    let planes = solid_planes(PsdMode::Rgb, 8, 255, n);
    let rgba = planes_to_srgb_rgba8(&planes, 2, 2, PsdMode::Rgb, 8, false, None).unwrap();
    assert_eq!(rgba.len(), n * 4);
    assert_eq!(&rgba[0..4], &[255, 255, 255, 255]);
}

#[test]
fn rgb8_solid_color_is_preserved() {
    let planes = vec![vec![255u8], vec![85u8], vec![0u8]];
    let rgba = planes_to_srgb_rgba8(&planes, 1, 1, PsdMode::Rgb, 8, false, None).unwrap();
    assert_eq!(&rgba[0..4], &[255, 85, 0, 255], "应精确保留 #FF5500");
}

#[test]
fn rgb8_planar_to_interleaved_is_correct() {
    // 3 个像素，各通道值不同，验证平面转交错
    let planes = vec![
        vec![10u8, 20, 30], // R
        vec![40u8, 50, 60], // G
        vec![70u8, 80, 90], // B
    ];
    let rgba = planes_to_srgb_rgba8(&planes, 3, 1, PsdMode::Rgb, 8, false, None).unwrap();
    assert_eq!(&rgba[0..4], &[10, 40, 70, 255]);
    assert_eq!(&rgba[4..8], &[20, 50, 80, 255]);
    assert_eq!(&rgba[8..12], &[30, 60, 90, 255]);
}

#[test]
fn rgb8_with_alpha_channel() {
    let planes = vec![
        vec![100u8, 200],
        vec![100u8, 200],
        vec![100u8, 200],
        vec![0u8, 255], // alpha
    ];
    let rgba = planes_to_srgb_rgba8(&planes, 2, 1, PsdMode::Rgb, 8, true, None).unwrap();
    assert_eq!(rgba[3], 0, "第一个像素 alpha 应为 0");
    assert_eq!(rgba[7], 255, "第二个像素 alpha 应为 255");
}

// ---------- 灰度 ----------

#[test]
fn gray8_replicates_to_rgb() {
    let planes = vec![vec![128u8, 200]];
    let rgba = planes_to_srgb_rgba8(&planes, 2, 1, PsdMode::Grayscale, 8, false, None).unwrap();
    assert_eq!(&rgba[0..3], &[128, 128, 128]);
    assert_eq!(&rgba[4..7], &[200, 200, 200]);
}

#[test]
fn gray16_uses_high_byte() {
    // 16-bit 大端：0x80 0x00 = 32768 -> 高字节 0x80 = 128
    let planes = vec![vec![0x80u8, 0x00]];
    let rgba = planes_to_srgb_rgba8(&planes, 1, 1, PsdMode::Grayscale, 16, false, None).unwrap();
    assert_eq!(rgba[0], 0x80);
}

// ---------- CMYK（使用内置 CC0 profile） ----------

/// **核心正确性测试**：PSD 的 CMYK 是反相存储。
///
/// 实测真实 PSD 确认：纯白的 Image Data 是**全 255**（255 = 0% 油墨），
/// 纯黑是 C/M/Y=255 + K=0。因此送入 lcms2 前必须 `255 - v`。
#[test]
fn cmyk_white_maps_to_white() {
    let n = 2;
    // PSD 里全 255 = 0% 油墨 = 白
    let planes = cmyk_white_planes(n);
    let rgba = planes_to_srgb_rgba8(&planes, 2, 1, PsdMode::Cmyk, 8, false, None)
        .expect("内置 ICC 保证 CMYK 转换可用");

    assert_eq!(rgba.len(), n * 4);
    assert!(
        rgba[0] > 240 && rgba[1] > 240 && rgba[2] > 240,
        "PSD CMYK(255,255,255,255) 应转为白色，实际 {:?}",
        &rgba[0..3]
    );
}

#[test]
fn cmyk_black_maps_to_dark() {
    let n = 1usize;
    // PSD 里 C/M/Y=255, K=0 = 100% 黑油墨 = 黑
    let planes = cmyk_black_planes(n);
    let rgba = planes_to_srgb_rgba8(&planes, 1, 1, PsdMode::Cmyk, 8, false, None)
        .expect("内置 ICC 保证 CMYK 转换可用");

    assert!(
        rgba[0] < 80 && rgba[1] < 80 && rgba[2] < 80,
        "PSD CMYK(C=M=Y=255,K=0) 应转为深色，实际 {:?}",
        &rgba[0..3]
    );
}

/// 若漏做反相，纯白会变成纯黑 —— 这个测试专门防止该回退。
#[test]
fn cmyk_inversion_prevents_negative_image() {
    let n = 1;
    let white = cmyk_white_planes(n);
    let rgba_white = planes_to_srgb_rgba8(&white, 1, 1, PsdMode::Cmyk, 8, false, None).unwrap();

    let black = cmyk_black_planes(n);
    let rgba_black = planes_to_srgb_rgba8(&black, 1, 1, PsdMode::Cmyk, 8, false, None).unwrap();

    assert!(
        rgba_white[0] > rgba_black[0] + 100,
        "白必须显著亮于黑（若反相错误则相反）：白={} 黑={}",
        rgba_white[0],
        rgba_black[0]
    );
}

#[test]
fn cmyk_16bit_white_maps_to_white() {
    let n = 1;
    // 16-bit 全 0xFFFF = 0% 油墨 = 白
    let planes = solid_planes(PsdMode::Cmyk, 16, 0xFFFF, n);
    let rgba = planes_to_srgb_rgba8(&planes, 1, 1, PsdMode::Cmyk, 16, false, None)
        .expect("16-bit CMYK 应可转换");
    assert!(
        rgba[0] > 240,
        "16-bit PSD CMYK 全 0xFFFF 应为白，实际 {}",
        rgba[0]
    );
}

#[test]
fn cmyk_16bit_big_endian_byte_order_is_swapped_for_moxcms() {
    // 非回文大端值：0xFF00（≈0.4% 油墨，接近白）vs 0x00FF（≈99.6% 油墨，深黑）
    // 若未交换高低字节，两者亮度会彻底颠倒。
    let near_white = solid_planes(PsdMode::Cmyk, 16, 0xFF00, 1);
    let near_black = solid_planes(PsdMode::Cmyk, 16, 0x00FF, 1);
    let rw = planes_to_srgb_rgba8(&near_white, 1, 1, PsdMode::Cmyk, 16, false, None).unwrap();
    let rb = planes_to_srgb_rgba8(&near_black, 1, 1, PsdMode::Cmyk, 16, false, None).unwrap();
    assert!(
        rw[0] > 235 && rb[0] < 60,
        "16-bit CMYK 大小端转换错误：near_white={:?}, near_black={:?}",
        &rw[0..3],
        &rb[0..3]
    );
}

// ---------- 输入校验 ----------

#[test]
fn rejects_insufficient_channels() {
    let planes = vec![vec![0u8; 4]]; // RGB 需要 3 个
    let err = planes_to_srgb_rgba8(&planes, 2, 2, PsdMode::Rgb, 8, false, None).unwrap_err();
    assert!(matches!(err, ColorError::Transform(_)));
}

#[test]
fn rejects_short_channel_buffer() {
    let planes = vec![vec![0u8; 1], vec![0u8; 1], vec![0u8; 1]]; // 需要 4 字节
    let err = planes_to_srgb_rgba8(&planes, 2, 2, PsdMode::Rgb, 8, false, None).unwrap_err();
    assert!(matches!(err, ColorError::Transform(_)));
    assert!(err.to_string().contains("长度不足"));
}

#[test]
fn rejects_zero_dimensions() {
    let planes = vec![vec![]; 3];
    let err = planes_to_srgb_rgba8(&planes, 0, 0, PsdMode::Rgb, 8, false, None).unwrap_err();
    assert!(matches!(err, ColorError::Transform(_)));
}

#[test]
fn rejects_unsupported_depth_combo() {
    let planes = vec![vec![0u8; 8]; 3];
    let err = planes_to_srgb_rgba8(&planes, 2, 2, PsdMode::Rgb, 32, false, None).unwrap_err();
    assert!(matches!(err, ColorError::Transform(_)));
}

#[test]
fn color_error_maps_to_miao_error() {
    let e = MiaoError::from(ColorError::MissingProfile("缺 ICC".into()));
    assert_eq!(e.code(), crate::error::ERR_UNSUPPORTED_FORMAT);

    let e2 = MiaoError::from(ColorError::Transform("坏了".into()));
    assert_eq!(e2.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn large_image_parallel_cmyk16_and_rgb16_moxcms_match_expected() {
    // 256×260 = 66,560 像素，超过 PAR_PIXEL_THRESHOLD(65,536)，覆盖 Rayon + moxcms 并行路径
    let (w, h) = (256usize, 260usize);
    let n = w * h;

    let cmyk_planes = solid_planes(PsdMode::Cmyk, 16, 0xFFFF, n);
    let cmyk_rgba = planes_to_srgb_rgba8(&cmyk_planes, w, h, PsdMode::Cmyk, 16, false, None)
        .expect("大图 CMYK16 并行转换应成功");
    assert_eq!(cmyk_rgba.len(), n * 4);
    assert!(cmyk_rgba[0] > 235 && cmyk_rgba[(n - 1) * 4] > 235);
    assert_eq!(cmyk_rgba[3], 255);
    assert_eq!(cmyk_rgba[n * 4 - 1], 255);

    // sRGB identity profile 短路路径（RGB8 & RGB16）
    let srgb_icc = moxcms::ColorProfile::new_srgb()
        .encode()
        .expect("应能导出内置 sRGB ICC");
    let rgb8_planes = vec![vec![123u8; n], vec![45u8; n], vec![67u8; n]];
    let rgb8_rgba = planes_to_srgb_rgba8(
        &rgb8_planes,
        w,
        h,
        PsdMode::Rgb,
        8,
        false,
        Some(&srgb_icc),
    )
    .expect("sRGB ICC 短路 RGB8 应成功");
    assert_eq!(&rgb8_rgba[0..4], &[123, 45, 67, 255]);
    assert_eq!(&rgb8_rgba[(n - 1) * 4..n * 4], &[123, 45, 67, 255]);

    let rgb16_planes = solid_planes(PsdMode::Rgb, 16, 0x8000, n);
    let rgb16_rgba = planes_to_srgb_rgba8(
        &rgb16_planes,
        w,
        h,
        PsdMode::Rgb,
        16,
        false,
        Some(&srgb_icc),
    )
    .expect("sRGB ICC 短路 RGB16 应成功");
    assert_eq!(&rgb16_rgba[0..4], &[0x80, 0x80, 0x80, 255]);
    assert_eq!(&rgb16_rgba[(n - 1) * 4..n * 4], &[0x80, 0x80, 0x80, 255]);
}

#[test]
fn transparent_psd_box_downscale_avoids_alpha_halo_rgb_and_cmyk() {
    // 512×512 降采样至 target_edge=128（pre_edge=256），每个 2×2 盒包含 2 个不透明像素 + 2 个全透明脏像素
    let (w, h) = (512usize, 512usize);
    let n = w * h;

    // 1) RGB8 + Alpha：奇偶列交替 [不透明纯红 (255,0,0,255)] 与 [全透明黑 (0,0,0,0)]
    let (mut r, g, b, mut a) = (vec![0u8; n], vec![0u8; n], vec![0u8; n], vec![0u8; n]);
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if x & 1 == 0 {
                r[idx] = 255;
                a[idx] = 255;
            }
        }
    }
    let (rgba, dw, dh, _) = planes_to_srgb_rgba8_scaled_with_icc_flag(
        &[r, g, b, a],
        w,
        h,
        PsdMode::Rgb,
        8,
        true,
        None,
        128,
    )
    .expect("透明 RGB8 PSD 缩略图降采样应成功");
    assert_eq!((dw, dh), (256, 256));
    assert_eq!(rgba[0], 255, "Alpha 加权降采样后红通道不得出现暗边（无加权会塌缩为 128）");
    assert_eq!(rgba[1], 0);
    assert_eq!(rgba[2], 0);
    assert!((i16::from(rgba[3]) - 128).abs() <= 1, "Alpha 平均值应约 128，实际 {}", rgba[3]);

    // 2) CMYK8 + Alpha（PSD 反相存储：255=0%油墨白，0=100%油墨黑）：
    //    偶列不透明白底 (255,255,255,255, a=255)，奇列全透明重黑脏底 (0,0,0,0, a=0)
    let (mut c, mut m, mut y_ch, mut k, mut ca) =
        (vec![0u8; n], vec![0u8; n], vec![0u8; n], vec![0u8; n], vec![0u8; n]);
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if x & 1 == 0 {
                c[idx] = 255;
                m[idx] = 255;
                y_ch[idx] = 255;
                k[idx] = 255;
                ca[idx] = 255;
            }
        }
    }
    let (cmyk_rgba, cdw, cdh, _) = planes_to_srgb_rgba8_scaled_with_icc_flag(
        &[c, m, y_ch, k, ca],
        w,
        h,
        PsdMode::Cmyk,
        8,
        true,
        None,
        128,
    )
    .expect("透明 CMYK8 PSD 缩略图降采样应成功");
    assert_eq!((cdw, cdh), (256, 256));
    assert!(
        cmyk_rgba[0] > 235 && cmyk_rgba[1] > 235 && cmyk_rgba[2] > 235,
        "透明 CMYK 降采样不得渗入全透明区的 100% 油墨黑边：实际 {:?}",
        &cmyk_rgba[0..4]
    );
    assert!((i16::from(cmyk_rgba[3]) - 128).abs() <= 1);

    // 3) RGB16 + Alpha（大端 u16）：同样验证无暗边
    let mut r16 = vec![0u8; n * 2];
    let g16 = vec![0u8; n * 2];
    let b16 = vec![0u8; n * 2];
    let mut a16 = vec![0u8; n * 2];
    for y in 0..h {
        for x in 0..w {
            if x & 1 == 0 {
                let o = (y * w + x) * 2;
                r16[o] = 0xFF;
                r16[o + 1] = 0xFF;
                a16[o] = 0xFF;
                a16[o + 1] = 0xFF;
            }
        }
    }
    let (rgba16, dw16, dh16, _) = planes_to_srgb_rgba8_scaled_with_icc_flag(
        &[r16, g16, b16, a16],
        w,
        h,
        PsdMode::Rgb,
        16,
        true,
        None,
        128,
    )
    .expect("透明 RGB16 PSD 缩略图降采样应成功");
    assert_eq!((dw16, dh16), (256, 256));
    assert!(rgba16[0] >= 250, "16-bit 透明 RGB 降采样红通道不得变暗：{}", rgba16[0]);
    assert!((i16::from(rgba16[3]) - 128).abs() <= 1);
}
