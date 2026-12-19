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
    linear_to_srgb, mul_mat3, soft_gamut_compress_luma, tone_map_aces, tone_map_agx,
    tone_map_bt2390_with_luma, tone_map_bt2390_with_params, tone_map_reinhard_fast, Bt2390Params,
    LUMA_DISPLAY_P3, MAT3_P3_TO_REC709, MAT3_REC709_TO_P3, SDR_REF_WHITE_NITS,
};
use crate::media::hdr::{HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};

const HIST_BINS: usize = 4096;
const LOG2_MIN: f32 = -10.0; // 2^-10 ≈ 0.00098 (≈ 0.2 nits)
const LOG2_MAX: f32 = 6.65;  // 2^6.65 ≈ 100.4 (≈ 20,380 nits)
const PAR_PIXEL_THRESHOLD: usize = 65_536;
const CMYK_CHUNK_PX: usize = 16_384;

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

    // 针对 CMYK 目标：将色调映射后的线性 Display P3 经 sRGB TRC 直接送入 Display P3 → CMYK 四面体 + BPC，
    // 避免先压死到 sRGB 色域而丢失可印刷青/绿色域，同时分块并行复用 16K 暂存缓冲。
    if target_cs == ExportColorSpace::Cmyk {
        let cmyk = transform_rgb_to_cmyk8_chunked(
            ColorCore::global().display_p3_profile(),
            pixel_count,
            |start_px, count, p3_buf| {
                p3_buf.clear();
                p3_buf.reserve(count * 3);
                for local_i in 0..count {
                    let p3_lin = map_pixel_to_linear_p3(
                        src,
                        start_px + local_i,
                        gain,
                        is_p3,
                        effective_op,
                        &bt2390,
                    );
                    p3_buf.push(linear_to_srgb(p3_lin[0]));
                    p3_buf.push(linear_to_srgb(p3_lin[1]));
                    p3_buf.push(linear_to_srgb(p3_lin[2]));
                }
            },
        )?;
        return Ok(ExportPixelBuffer {
            width: hdr.width,
            height: hdr.height,
            color_space: ExportColorSpace::Cmyk,
            pixels: cmyk,
        });
    }

    let mut rgba = vec![0u8; pixel_count * 4];
    const CHUNK_PX: usize = 4096;
    rgba.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each(|(ci, dst_chunk)| {
        let base_i = ci * CHUNK_PX;
        for (local_i, dst_px) in dst_chunk.chunks_exact_mut(4).enumerate() {
            let i = base_i + local_i;
            let s = i * 4;
            let a = f16::from_bits(src[s + 3]).to_f32().clamp(0.0, 1.0);
            let lin_target = match target_cs {
                ExportColorSpace::Srgb => {
                    let mapped709 = map_pixel_to_linear_rec709(src, i, gain, is_p3, effective_op, &bt2390);
                    oklch_soft_gamut_compress_srgb(mapped709)
                }
                ExportColorSpace::DisplayP3 => {
                    map_pixel_to_linear_p3(src, i, gain, is_p3, effective_op, &bt2390)
                }
                ExportColorSpace::Cmyk => unreachable!(),
            };
            dst_px[0] = tpdf_dither_u8(linear_to_srgb(lin_target[0]), i * 3);
            dst_px[1] = tpdf_dither_u8(linear_to_srgb(lin_target[1]), i * 3 + 1);
            dst_px[2] = tpdf_dither_u8(linear_to_srgb(lin_target[2]), i * 3 + 2);
            dst_px[3] = (a * 255.0).round() as u8;
        }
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
    apply_tone_map(rgb, op, bt2390)
}

#[inline]
fn map_pixel_to_linear_p3(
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
    let p3_raw = if is_p3 { raw } else { mul_mat3(&MAT3_REC709_TO_P3, raw) };
    let mapped = match op {
        // Display P3 下 BT.2390 使用准确 P3 亮度权重；AgX 矩阵定义在 Rec.709 域，转入映射后再回投影 P3
        ToneMapOperator::Bt2390 => tone_map_bt2390_with_luma(p3_raw, bt2390, LUMA_DISPLAY_P3),
        ToneMapOperator::AgX => {
            let rec709 = if is_p3 { mul_mat3(&MAT3_P3_TO_REC709, raw) } else { raw };
            mul_mat3(&MAT3_REC709_TO_P3, tone_map_agx(rec709))
        }
        ToneMapOperator::Aces => {
            let c = soft_gamut_compress_luma(p3_raw, LUMA_DISPLAY_P3);
            let ch = |x: f32| {
                let v = x * 0.6;
                ((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14)).clamp(0.0, 1.0)
            };
            [ch(c[0]), ch(c[1]), ch(c[2])]
        }
        ToneMapOperator::FastReinhard => tone_map_reinhard_fast(p3_raw),
        ToneMapOperator::LinearClamp | ToneMapOperator::Auto => p3_raw,
    };
    let comp = soft_gamut_compress_luma(mapped, LUMA_DISPLAY_P3);
    [comp[0].clamp(0.0, 1.0), comp[1].clamp(0.0, 1.0), comp[2].clamp(0.0, 1.0)]
}

#[inline]
fn apply_tone_map(rgb: [f32; 3], op: ToneMapOperator, bt2390: &Bt2390Params) -> [f32; 3] {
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
    let custom_rgb_prof = src_icc
        .filter(|b| !b.is_empty() && !ColorCore::is_identity_srgb_icc(b))
        .and_then(|b| ColorProfile::new_from_slice(b).ok())
        .filter(|p| p.color_space == DataColorSpace::Rgb);
    let effective_src_prof = custom_rgb_prof.as_ref().unwrap_or_else(|| core.srgb_profile());

    match target_cs {
        ExportColorSpace::Srgb => {
            if let Some(icc) = src_icc {
                let _ = crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut img.rgba, icc);
            }
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: img.rgba })
        }
        ExportColorSpace::DisplayP3 => {
            let t = effective_src_prof
                .create_transform_8bit(Layout::Rgba, core.display_p3_profile(), Layout::Rgba, transform::rgb_transform_options(false))
                .map_err(|e| MiaoError::DecodeFailed(format!("创建目标 Display P3 色彩变换失败: {e:?}")))?;
            let mut dst = vec![0u8; img.rgba.len()];
            let run_chunk = |src_chunk: &[u8], dst_chunk: &mut [u8]| -> MiaoResult<()> {
                t.transform(src_chunk, dst_chunk)
                    .map_err(|e| MiaoError::DecodeFailed(format!("Display P3 色彩转换失败: {e:?}")))?;
                for (d, s) in dst_chunk.chunks_exact_mut(4).zip(src_chunk.chunks_exact(4)) {
                    d[3] = s[3];
                }
                Ok(())
            };
            if pixel_count >= PAR_PIXEL_THRESHOLD {
                dst.par_chunks_mut(CMYK_CHUNK_PX * 4)
                    .zip(img.rgba.par_chunks(CMYK_CHUNK_PX * 4))
                    .try_for_each(|(d, s)| run_chunk(s, d))?;
            } else {
                run_chunk(&img.rgba, &mut dst)?;
            }
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: dst })
        }
        ExportColorSpace::Cmyk => {
            // 广色域 RGB ICC（Display P3 / Adobe RGB / ProPhoto 等）直连 active_cmyk_profile，
            // 跳过 8-bit sRGB 往返裁切，完整保留印刷青/绿色域。
            let direct_res = transform_rgba8_to_cmyk8(effective_src_prof, &img.rgba, pixel_count);
            let cmyk = match direct_res {
                Ok(out) => out,
                Err(_) if custom_rgb_prof.is_some() => {
                    if let Some(icc) = src_icc {
                        let _ = crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut img.rgba, icc);
                    }
                    transform_rgba8_to_cmyk8(core.srgb_profile(), &img.rgba, pixel_count)?
                }
                Err(err) => return Err(err),
            };
            Ok(ExportPixelBuffer { width: img.width, height: img.height, color_space: target_cs, pixels: cmyk })
        }
    }
}

fn transform_rgba8_to_cmyk8(
    src_prof: &ColorProfile,
    src_rgba: &[u8],
    pixel_count: usize,
) -> MiaoResult<Vec<u8>> {
    transform_rgb_to_cmyk8_chunked(src_prof, pixel_count, |start_px, count, rgb_buf| {
        rgb_buf.clear();
        rgb_buf.reserve(count * 3);
        let byte_start = start_px * 4;
        for px in src_rgba[byte_start..byte_start + count * 4].chunks_exact(4) {
            rgb_buf.push(f32::from(px[0]) / 255.0);
            rgb_buf.push(f32::from(px[1]) / 255.0);
            rgb_buf.push(f32::from(px[2]) / 255.0);
        }
    })
}

/// 分块 Rayon 并行执行 `src_prof(RGB f32) -> active_cmyk_profile(CMYK f32) -> TPDF CMYK8`，
/// 每线程仅复用 `16K` 像素暂存缓冲（彻底规避 64MP 图像 2.5GB 峰值内存）。
fn transform_rgb_to_cmyk8_chunked(
    src_prof: &ColorProfile,
    pixel_count: usize,
    fill_rgb_chunk: impl Fn(usize, usize, &mut Vec<f32>) + Sync,
) -> MiaoResult<Vec<u8>> {
    let core = ColorCore::global();
    let cmyk_prof = core.active_cmyk_profile();
    let t = src_prof
        .create_transform_f32(
            Layout::Rgb,
            &cmyk_prof,
            Layout::Rgba,
            transform::cmyk_transform_options(),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("创建 RGB→CMYK 导出变换失败: {e:?}")))?;

    let mut out = vec![0u8; pixel_count * 4];
    let run_chunk = |start_px: usize, dst_chunk: &mut [u8], rgb_buf: &mut Vec<f32>, cmyk_buf: &mut Vec<f32>| -> MiaoResult<()> {
        let count = dst_chunk.len() / 4;
        fill_rgb_chunk(start_px, count, rgb_buf);
        cmyk_buf.resize(count * 4, 0.0);
        t.transform(rgb_buf, cmyk_buf)
            .map_err(|e| MiaoError::DecodeFailed(format!("CMYK 导出色彩转换失败: {e:?}")))?;
        for (local_i, (dst, src)) in dst_chunk.chunks_exact_mut(4).zip(cmyk_buf.chunks_exact(4)).enumerate() {
            let idx = start_px + local_i;
            dst[0] = tpdf_dither_u8(src[0], idx * 4);
            dst[1] = tpdf_dither_u8(src[1], idx * 4 + 1);
            dst[2] = tpdf_dither_u8(src[2], idx * 4 + 2);
            dst[3] = tpdf_dither_u8(src[3], idx * 4 + 3);
        }
        Ok(())
    };

    if pixel_count >= PAR_PIXEL_THRESHOLD {
        out.par_chunks_mut(CMYK_CHUNK_PX * 4)
            .enumerate()
            .try_for_each_init(
                || (Vec::with_capacity(CMYK_CHUNK_PX * 3), Vec::with_capacity(CMYK_CHUNK_PX * 4)),
                |(rgb_buf, cmyk_buf), (ci, dst_chunk)| {
                    run_chunk(ci * CMYK_CHUNK_PX, dst_chunk, rgb_buf, cmyk_buf)
                },
            )?;
    } else {
        let cap = pixel_count.min(CMYK_CHUNK_PX);
        let (mut rgb_buf, mut cmyk_buf) = (Vec::with_capacity(cap * 3), Vec::with_capacity(cap * 4));
        for (ci, dst_chunk) in out.chunks_mut(CMYK_CHUNK_PX * 4).enumerate() {
            run_chunk(ci * CMYK_CHUNK_PX, dst_chunk, &mut rgb_buf, &mut cmyk_buf)?;
        }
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

/// Step 6 洁净编码：TIFF（支持 RGBA8 与印刷 CMYK8，写入 Tag `34675` 目标 ICC，零 HDR 残留块）。
pub fn encode_clean_tiff(
    pixels: &[u8],
    w: u32,
    h: u32,
    target_cs: ExportColorSpace,
) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = tiff::encoder::TiffEncoder::new(Cursor::new(&mut out))
        .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 编码器初始化失败: {e}")))?;
    let icc = target_cs.icc_bytes();
    if target_cs == ExportColorSpace::Cmyk {
        let mut img = enc
            .new_image::<tiff::encoder::colortype::CMYK8>(w, h)
            .map_err(|e| MiaoError::DecodeFailed(format!("CMYK TIFF 头部初始化失败: {e}")))?;
        if !icc.is_empty() {
            img.encoder()
                .write_tag(tiff::tags::Tag::Unknown(34675), icc.as_slice())
                .map_err(|e| MiaoError::DecodeFailed(format!("写入 CMYK TIFF ICC 失败: {e}")))?;
        }
        img.write_data(pixels)
            .map_err(|e| MiaoError::DecodeFailed(format!("CMYK TIFF 编码失败: {e}")))?;
    } else {
        let mut img = enc
            .new_image::<tiff::encoder::colortype::RGBA8>(w, h)
            .map_err(|e| MiaoError::DecodeFailed(format!("RGBA TIFF 头部初始化失败: {e}")))?;
        if !icc.is_empty() {
            img.encoder()
                .write_tag(tiff::tags::Tag::Unknown(34675), icc.as_slice())
                .map_err(|e| MiaoError::DecodeFailed(format!("写入 RGBA TIFF ICC 失败: {e}")))?;
        }
        img.write_data(pixels)
            .map_err(|e| MiaoError::DecodeFailed(format!("RGBA TIFF 编码失败: {e}")))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_gamut_adobe_rgb_direct_cmyk_preserves_printable_cyan_over_srgb_roundtrip() {
        // Adobe RGB 饱和青绿 [0, 220, 190] 远超 sRGB 色域但在印刷 CMYK 可表达范围内；
        // 直连 Adobe RGB → CMYK 必须保留比先裁切到 8-bit sRGB 再转 CMYK 更高的青色墨量。
        let adobe_icc = ColorCore::global().adobe_rgb_icc_bytes();
        let src_rgba = [0u8, 220, 190, 255].repeat(16);

        let direct = convert_sdr_to_export_color_space(
            DecodedImage::new_opaque(4, 4, src_rgba.clone()).unwrap(),
            Some(adobe_icc),
            ExportColorSpace::Cmyk,
        )
        .unwrap();

        let mut clipped = src_rgba;
        assert!(crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut clipped, adobe_icc));
        let via_srgb = convert_sdr_to_export_color_space(
            DecodedImage::new_opaque(4, 4, clipped).unwrap(),
            None,
            ExportColorSpace::Cmyk,
        )
        .unwrap();

        let avg_c = |buf: &[u8]| -> f32 {
            buf.chunks_exact(4).map(|px| f32::from(px[0])).sum::<f32>() / (buf.len() / 4) as f32
        };
        assert!(
            avg_c(&direct.pixels) > avg_c(&via_srgb.pixels) + 2.0,
            "直连 Adobe RGB → CMYK 应比经 sRGB 往返保留更高青色墨量：direct={:.1}, via_srgb={:.1}",
            avg_c(&direct.pixels),
            avg_c(&via_srgb.pixels)
        );
    }

    #[test]
    fn linear_p3_hdr_to_cmyk_preserves_wide_gamut_without_srgb_clipping() {
        // Linear Display P3 纯青绿 (0.0, 0.65, 0.55) 处于 Display P3 内部但在 Rec.709/sRGB 中 R 为负
        let px = [
            f16::from_f32(0.0).to_bits(),
            f16::from_f32(0.65).to_bits(),
            f16::from_f32(0.55).to_bits(),
            f16::from_f32(1.0).to_bits(),
        ];
        let hdr = HdrLinearImage {
            width: 4,
            height: 4,
            kind: HdrKind::None,
            color_space: LinearColorSpace::LinearDisplayP3,
            rgba16f: px.repeat(16),
            bit_depth: 16,
            max_nits: 203.0,
            profile_label: "Linear Display P3".into(),
        };

        let direct_cmyk = hdr_to_sdr_export_pixels(
            &hdr,
            ToneMapOperator::LinearClamp,
            0.0,
            ExportColorSpace::Cmyk,
        )
        .unwrap();
        let srgb_clipped = hdr_to_sdr_export_pixels(
            &hdr,
            ToneMapOperator::LinearClamp,
            0.0,
            ExportColorSpace::Srgb,
        )
        .unwrap();
        let via_srgb_cmyk = convert_sdr_to_export_color_space(
            DecodedImage::new_opaque(4, 4, srgb_clipped.pixels).unwrap(),
            None,
            ExportColorSpace::Cmyk,
        )
        .unwrap();

        let avg_c = |buf: &[u8]| -> f32 {
            buf.chunks_exact(4).map(|p| f32::from(p[0])).sum::<f32>() / (buf.len() / 4) as f32
        };
        assert!(
            avg_c(&direct_cmyk.pixels) > avg_c(&via_srgb_cmyk.pixels) + 1.0,
            "Linear P3 直连 CMYK 应保留更高青色墨量：direct={:.1}, via_srgb={:.1}",
            avg_c(&direct_cmyk.pixels),
            avg_c(&via_srgb_cmyk.pixels)
        );
    }
}
