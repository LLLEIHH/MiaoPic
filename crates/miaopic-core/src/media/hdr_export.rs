//! 离线 HDR→SDR 高精度 CPU 导出六步管线与目标色域编码器（sRGB / Display P3 / CMYK + UltraHDR）。
//!
//! 六步顺序：
//! 1. 原生 SDR 优先直出（UltraHDR Gain Map 且 EV == 0 时跳过合成直提 SDR Base）
//! 2. 稳健 99.8% 对数亮度分位数测光（锚定 ITU-R BT.2408 203 nits，免疫单点高光噪点）
//! 3. 与 GPU `hdr_image.frag` 像素级同源的 BT.2390 EETF / AgX 色调映射
//! 4. OkLCh 保色相色域软膝收敛 + `moxcms` 目标色域映射（sRGB / Display P3 / CMYK）
//! 5. 量化至 8-bit 前注入 1 LSB TPDF 防断层抖动
//! 6. 强制剥离 HDR 元数据（`cICP` / `mDCV` / `cLLI` / 旧 Gain Map `APP2`/XMP）并嵌入目标 SDR ICC

use std::io::{Cursor, Write};
use std::sync::OnceLock;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use half::f16;
use jpeg_encoder::{ColorType as JpegColorType, Encoder as JpegEncoder};
use moxcms::{ColorProfile, DataColorSpace, Layout};
use rayon::prelude::*;

use crate::color_core::{oklch_soft_gamut_compress_srgb, tpdf_dither_u8, transform, ColorCore};
use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;
use crate::media::hdr::math::{
    linear_to_srgb, mul_mat3, soft_gamut_compress, tone_map_aces, tone_map_agx,
    tone_map_bt2390_with_params, tone_map_reinhard_fast, Bt2390Params, MAT3_P3_TO_REC709,
    MAT3_REC709_TO_P3, SDR_REF_WHITE_NITS,
};
use crate::media::hdr::{HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};

const HIST_BINS: usize = 4096;
const LOG2_MIN: f32 = -10.0; // 2^-10 ≈ 0.00098 (≈ 0.2 nits)
const LOG2_MAX: f32 = 6.65;  // 2^6.65 ≈ 100.4 (≈ 20,380 nits)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportColorSpace {
    #[default]
    Srgb,
    DisplayP3,
    Cmyk,
}

impl ExportColorSpace {
    pub fn parse(raw: &str) -> MiaoResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "srgb" | "rec709" => Ok(Self::Srgb),
            "p3" | "display_p3" | "display-p3" | "displayp3" => Ok(Self::DisplayP3),
            "cmyk" => Ok(Self::Cmyk),
            other => Err(MiaoError::InvalidArgs(format!(
                "不支持的导出色域: {other}（可选 srgb / display_p3 / cmyk）"
            ))),
        }
    }

    pub fn as_db_label(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::DisplayP3 => "Display P3",
            Self::Cmyk => "CMYK",
        }
    }

    pub fn icc_bytes(self) -> Vec<u8> {
        match self {
            Self::Srgb => cached_srgb_icc().to_vec(),
            Self::DisplayP3 => cached_p3_icc().to_vec(),
            Self::Cmyk => ColorCore::global().active_cmyk_bytes().to_vec(),
        }
    }
}

fn cached_srgb_icc() -> &'static [u8] {
    static ICC: OnceLock<Vec<u8>> = OnceLock::new();
    ICC.get_or_init(|| ColorCore::global().srgb_profile().encode().unwrap_or_default())
}

fn cached_p3_icc() -> &'static [u8] {
    static ICC: OnceLock<Vec<u8>> = OnceLock::new();
    ICC.get_or_init(|| ColorCore::global().display_p3_profile().encode().unwrap_or_default())
}

/// 导出像素载荷（RGB 目标为直通 `RGBA8`，印刷 CMYK 目标为 `CMYK8` 交错油墨通道）。
pub struct ExportPixelBuffer {
    pub width: u32,
    pub height: u32,
    pub color_space: ExportColorSpace,
    pub pixels: Vec<u8>,
}

/// Step 2：以 BT.2408（203 nits = 1.0）为基准，O(N) 4096 桶对数亮度直方图测算 99.8% 峰值亮度（nits）。
pub fn measure_peak_nits_p998(hdr: &HdrLinearImage, exposure_ev: f32) -> f32 {
    let pixel_count = (hdr.width as usize).saturating_mul(hdr.height as usize);
    if pixel_count == 0 || hdr.rgba16f.len() < pixel_count * 4 {
        return hdr.max_nits.clamp(204.0, 10_000.0);
    }
    let gain = 2.0_f32.powf(exposure_ev);
    let is_p3 = hdr.color_space == LinearColorSpace::LinearDisplayP3;
    let inv_span = (HIST_BINS - 1) as f32 / (LOG2_MAX - LOG2_MIN);

    let (mut bins, mut valid_count) = ([0u64; HIST_BINS], 0u64);
    for px in hdr.rgba16f[..pixel_count * 4].chunks_exact(4) {
        let raw = [
            f16::from_bits(px[0]).to_f32() * gain,
            f16::from_bits(px[1]).to_f32() * gain,
            f16::from_bits(px[2]).to_f32() * gain,
        ];
        if !raw.iter().all(|v| v.is_finite()) {
            continue;
        }
        let rgb = if is_p3 { mul_mat3(&MAT3_P3_TO_REC709, raw) } else { raw };
        let lum = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).max(0.0);
        valid_count += 1;
        let idx = if lum <= 0.0 {
            0
        } else {
            (((lum.log2() - LOG2_MIN) * inv_span).round() as isize).clamp(0, (HIST_BINS - 1) as isize) as usize
        };
        bins[idx] += 1;
    }
    if valid_count == 0 {
        return hdr.max_nits.clamp(204.0, 10_000.0);
    }
    let target_rank = (valid_count.saturating_mul(998)).div_ceil(1000).max(1);
    let (mut acc, mut p998_bin) = (0u64, 0usize);
    for (idx, &cnt) in bins.iter().enumerate() {
        acc += cnt;
        if acc >= target_rank {
            p998_bin = idx;
            break;
        }
    }
    (2.0_f32.powf(LOG2_MIN + (p998_bin as f32) / inv_span) * SDR_REF_WHITE_NITS).clamp(204.0, 10_000.0)
}

/// Step 2–5：执行稳健分位数测光 → GPU 同源 BT.2390/AgX 色调映射 → OkLCh 色域收敛 → `moxcms` → TPDF 8-bit 量化。
pub fn hdr_to_sdr_export_pixels(
    hdr: &HdrLinearImage,
    op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<ExportPixelBuffer> {
    let pixel_count = (hdr.width as usize)
        .checked_mul(hdr.height as usize)
        .ok_or_else(|| MiaoError::DecodeFailed("HDR 导出尺寸溢出".into()))?;
    if hdr.rgba16f.len() != pixel_count * 4 {
        return Err(MiaoError::DecodeFailed("HDR RGBA16F 缓冲区长度不匹配".into()));
    }

    let effective_op = match op {
        ToneMapOperator::Auto => match hdr.kind {
            HdrKind::SceneLinear => ToneMapOperator::AgX,
            HdrKind::DisplayPQ | HdrKind::DisplayHLG | HdrKind::GainMap => ToneMapOperator::Bt2390,
            HdrKind::None => ToneMapOperator::LinearClamp,
        },
        other => other,
    };

    let metered_nits = if matches!(effective_op, ToneMapOperator::Bt2390) && hdr.kind.is_hdr() {
        measure_peak_nits_p998(hdr, exposure_ev)
    } else {
        hdr.max_nits
    };
    let bt2390 = Bt2390Params::new(metered_nits, 1.0);
    let gain = 2.0_f32.powf(exposure_ev);
    let is_p3 = hdr.color_space == LinearColorSpace::LinearDisplayP3;
    let src = &hdr.rgba16f;

    // 针对 CMYK 目标：先生成线性/OkLCh 收敛的浮点 sRGB，再交由 moxcms 四面体 + BPC 转印刷 CMYK 并做 TPDF 抖动
    if target_cs == ExportColorSpace::Cmyk {
        let mut srgb_f32 = vec![0.0f32; pixel_count * 3];
        srgb_f32.par_chunks_mut(3).enumerate().for_each(|(i, dst)| {
            let mapped = map_pixel_to_linear_rec709(src, i, gain, is_p3, effective_op, &bt2390);
            let comp = oklch_soft_gamut_compress_srgb(mapped);
            dst[0] = linear_to_srgb(comp[0]);
            dst[1] = linear_to_srgb(comp[1]);
            dst[2] = linear_to_srgb(comp[2]);
        });
        let cmyk = srgb_f32_to_cmyk8_dithered(&srgb_f32, pixel_count)?;
        return Ok(ExportPixelBuffer {
            width: hdr.width,
            height: hdr.height,
            color_space: ExportColorSpace::Cmyk,
            pixels: cmyk,
        });
    }

    let mut rgba = vec![0u8; pixel_count * 4];
    rgba.par_chunks_mut(4).enumerate().for_each(|(i, dst_px)| {
        let s = i * 4;
        let a = f16::from_bits(src[s + 3]).to_f32().clamp(0.0, 1.0);
        let mapped709 = map_pixel_to_linear_rec709(src, i, gain, is_p3, effective_op, &bt2390);
        let lin_target = match target_cs {
            ExportColorSpace::Srgb => oklch_soft_gamut_compress_srgb(mapped709),
            ExportColorSpace::DisplayP3 => {
                let p3 = mul_mat3(&MAT3_REC709_TO_P3, mapped709);
                let c = soft_gamut_compress(p3);
                [c[0].clamp(0.0, 1.0), c[1].clamp(0.0, 1.0), c[2].clamp(0.0, 1.0)]
            }
            ExportColorSpace::Cmyk => unreachable!(),
        };
        dst_px[0] = tpdf_dither_u8(linear_to_srgb(lin_target[0]), i * 3);
        dst_px[1] = tpdf_dither_u8(linear_to_srgb(lin_target[1]), i * 3 + 1);
        dst_px[2] = tpdf_dither_u8(linear_to_srgb(lin_target[2]), i * 3 + 2);
        dst_px[3] = (a * 255.0).round() as u8;
    });

    Ok(ExportPixelBuffer {
        width: hdr.width,
        height: hdr.height,
        color_space: target_cs,
        pixels: rgba,
    })
}

#[inline]
fn map_pixel_to_linear_rec709(
    src: &[u16],
    idx: usize,
    gain: f32,
    is_p3: bool,
    op: ToneMapOperator,
    bt2390: &Bt2390Params,
) -> [f32; 3] {
    let s = idx * 4;
    let raw = [
        f16::from_bits(src[s]).to_f32() * gain,
        f16::from_bits(src[s + 1]).to_f32() * gain,
        f16::from_bits(src[s + 2]).to_f32() * gain,
    ];
    let rgb = if is_p3 { mul_mat3(&MAT3_P3_TO_REC709, raw) } else { raw };
    match op {
        ToneMapOperator::AgX => tone_map_agx(rgb),
        ToneMapOperator::Bt2390 => tone_map_bt2390_with_params(rgb, bt2390),
        ToneMapOperator::Aces => tone_map_aces(rgb),
        ToneMapOperator::FastReinhard => tone_map_reinhard_fast(rgb),
        ToneMapOperator::LinearClamp | ToneMapOperator::Auto => rgb,
    }
}

/// 将标准 SDR `DecodedImage`（含可选源 RGB ICC）通过 `moxcms` 映射到指定导出色域（sRGB / Display P3 / CMYK）。
pub fn convert_sdr_to_export_color_space(
    mut img: DecodedImage,
    src_icc: Option<&[u8]>,
    target_cs: ExportColorSpace,
) -> MiaoResult<ExportPixelBuffer> {
    let pixel_count = (img.width as usize) * (img.height as usize);
    let core = ColorCore::global();
    let src_prof = src_icc
        .filter(|b| !b.is_empty())
        .and_then(|b| ColorProfile::new_from_slice(b).ok())
        .filter(|p| p.color_space == DataColorSpace::Rgb)
        .unwrap_or_else(|| core.srgb_profile().clone());

    match target_cs {
        ExportColorSpace::Srgb => {
            if let Some(icc) = src_icc {
                let _ = crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut img.rgba, icc);
            }
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: img.rgba })
        }
        ExportColorSpace::DisplayP3 => {
            let t = src_prof
                .create_transform_8bit(Layout::Rgba, core.display_p3_profile(), Layout::Rgba, transform::rgb_transform_options(false))
                .map_err(|e| MiaoError::DecodeFailed(format!("创建目标 Display P3 色彩变换失败: {e:?}")))?;
            let mut dst = vec![0u8; img.rgba.len()];
            t.transform(&img.rgba, &mut dst)
                .map_err(|e| MiaoError::DecodeFailed(format!("Display P3 色彩转换失败: {e:?}")))?;
            for (d, s) in dst.chunks_exact_mut(4).zip(img.rgba.chunks_exact(4)) {
                d[3] = s[3];
            }
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: dst })
        }
        ExportColorSpace::Cmyk => {
            if let Some(icc) = src_icc {
                let _ = crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut img.rgba, icc);
            }
            let mut srgb_f32 = Vec::with_capacity(pixel_count * 3);
            for px in img.rgba.chunks_exact(4) {
                srgb_f32.extend_from_slice(&[f32::from(px[0]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[2]) / 255.0]);
            }
            let cmyk = srgb_f32_to_cmyk8_dithered(&srgb_f32, pixel_count)?;
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: cmyk })
        }
    }
}

fn srgb_f32_to_cmyk8_dithered(srgb_f32: &[f32], pixel_count: usize) -> MiaoResult<Vec<u8>> {
    let core = ColorCore::global();
    let cmyk_prof = core.active_cmyk_profile();
    let t = core
        .srgb_profile()
        .create_transform_f32(
            Layout::Rgb,
            &cmyk_prof,
            Layout::Rgba,
            transform::cmyk_transform_options(),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("创建 sRGB→CMYK 导出变换失败: {e:?}")))?;
    let mut cmyk_f32 = vec![0.0f32; pixel_count * 4];
    t.transform(srgb_f32, &mut cmyk_f32)
        .map_err(|e| MiaoError::DecodeFailed(format!("CMYK 导出色彩转换失败: {e:?}")))?;
    let mut out = vec![0u8; pixel_count * 4];
    for (i, (dst, src)) in out.chunks_exact_mut(4).zip(cmyk_f32.chunks_exact(4)).enumerate() {
        dst[0] = tpdf_dither_u8(src[0], i * 4);
        dst[1] = tpdf_dither_u8(src[1], i * 4 + 1);
        dst[2] = tpdf_dither_u8(src[2], i * 4 + 2);
        dst[3] = tpdf_dither_u8(src[3], i * 4 + 3);
    }
    Ok(out)
}

/// Step 6 洁净编码：JPEG（使用 `jpeg-encoder`，支持 RGB/CMYK + 嵌入目标 SDR ICC，绝不携带旧 HDR/GainMap 段）。
pub fn encode_clean_jpeg(
    pixels: &[u8],
    w: u32,
    h: u32,
    quality: u8,
    bg_rgb: [u8; 3],
    target_cs: ExportColorSpace,
) -> MiaoResult<Vec<u8>> {
    let (jw, jh) = (
        u16::try_from(w).map_err(|_| MiaoError::InvalidArgs(format!("JPEG 宽度越界: {w}")))?,
        u16::try_from(h).map_err(|_| MiaoError::InvalidArgs(format!("JPEG 高度越界: {h}")))?,
    );
    let mut out = Vec::new();
    let mut enc = JpegEncoder::new(&mut out, quality.clamp(1, 100));
    enc.set_optimized_huffman_tables(true);
    let icc = target_cs.icc_bytes();
    if !icc.is_empty() {
        let _ = enc.add_icc_profile(&icc);
    }
    if target_cs == ExportColorSpace::Cmyk {
        enc.encode(pixels, jw, jh, JpegColorType::Cmyk)
            .map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 编码失败: {e}")))?;
    } else {
        let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
        let (br, bg, bb) = (u16::from(bg_rgb[0]), u16::from(bg_rgb[1]), u16::from(bg_rgb[2]));
        for px in pixels.chunks_exact(4) {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            rgb.push(((u16::from(px[0]) * a + br * inv) / 255) as u8);
            rgb.push(((u16::from(px[1]) * a + bg * inv) / 255) as u8);
            rgb.push(((u16::from(px[2]) * a + bb * inv) / 255) as u8);
        }
        enc.encode(&rgb, jw, jh, JpegColorType::Rgb)
            .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 编码失败: {e}")))?;
    }
    Ok(out)
}

/// Step 6 洁净编码：PNG（`png` + `fdeflate` 极速压缩，写入洁净目标 SDR `iCCP`，强制零 `cICP`/`mDCV`/`cLLI`）。
pub fn encode_clean_png(
    rgba: &[u8],
    w: u32,
    h: u32,
    target_cs: ExportColorSpace,
) -> MiaoResult<Vec<u8>> {
    if target_cs == ExportColorSpace::Cmyk {
        return Err(MiaoError::InvalidArgs("PNG 格式不支持 CMYK 色彩空间（请选用 JPEG 或 TIFF 导出 CMYK）".into()));
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut out), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc
            .write_header()
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头部编码失败: {e}")))?;
        let icc = target_cs.icc_bytes();
        if !icc.is_empty() {
            let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
            if z.write_all(&icc).is_ok() {
                if let Ok(compressed) = z.finish() {
                    let name = target_cs.as_db_label().as_bytes();
                    let mut iccp = Vec::with_capacity(name.len() + 2 + compressed.len());
                    iccp.extend_from_slice(name);
                    iccp.extend_from_slice(&[0, 0]);
                    iccp.extend_from_slice(&compressed);
                    let _ = writer.write_chunk(png::chunk::iCCP, &iccp);
                }
            }
        }
        writer
            .write_image_data(rgba)
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 像素编码失败: {e}")))?;
    }
    Ok(out)
}

/// Step 6 洁净编码：TIFF（支持 RGBA8 与印刷 CMYK8，零 HDR 残留块）。
pub fn encode_clean_tiff(
    pixels: &[u8],
    w: u32,
    h: u32,
    target_cs: ExportColorSpace,
) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = tiff::encoder::TiffEncoder::new(Cursor::new(&mut out))
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 编码器初始化失败: {e}")))?;
    if target_cs == ExportColorSpace::Cmyk {
        enc.write_image::<tiff::encoder::colortype::CMYK8>(w, h, pixels)
            .map_err(|e| MiaoError::DecodeFailed(format!("CMYK TIFF 编码失败: {e}")))?;
    } else {
        enc.write_image::<tiff::encoder::colortype::RGBA8>(w, h, pixels)
            .map_err(|e| MiaoError::DecodeFailed(format!("RGBA TIFF 编码失败: {e}")))?;
    }
    Ok(out)
}
