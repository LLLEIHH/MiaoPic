//! 纯 Rust AVIF（`rav1d` + `yuv` SIMD）HDR / 广色域 / SDR 解码管线。
//!
//! - 8/10/12-bit AV1 静止图均由内置纯 Rust `avif-decode`（基于 `rav1d`）直解，无需任何外部 C 库；
//! - 结合 `isobmff::probe_isobmff` 解析的 CICP（BT.2020 / Display P3 / PQ / HLG / Linear）、
//!   `clli`/`mdcv` 峰值亮度、`irot`/`imir` 旋转镜像与内嵌 ICC，直接产出线性 scRGB `RGBA16F` 或 sRGB `RGBA8`；
//! - 若遇到 `avif-parse` 暂不支持的网格拼贴（`grid`）AVIF，在 Windows 平台自动回退至系统 WIC `64bppRGBA`/`32bppRGBA`。

use avif_decode::{Decoder as AvifDecoder, Image as AvifImage};
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{validate_decode_dims, DecodedImage};
use crate::media::resize::fit_dimensions;

use super::isobmff::{self, IsobmffProbe, IsobmffTransform};
use super::math::{
    linear_to_srgb, linearize_transfer, mul_mat3, pq_u16_to_scrgb_lut, primaries_to_rec709_matrix,
    soft_gamut_compress, srgb_u8_to_f16_bits_lut, u8_to_f16_bits_lut, write_f16_rgba, Cicp,
    ColorPrimaries, TransferFunction, MAT3_IDENTITY,
};
use super::{
    resize_linear_f32_strips_to_rgba16f, HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator,
};

enum DecodedAvifPixels {
    Rgba8 {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        has_alpha: bool,
        oriented: bool,
    },
    Rgba16 {
        width: u32,
        height: u32,
        pixels: Vec<u16>,
        has_alpha: bool,
        oriented: bool,
    },
}

/// 纯 Rust 解码 AVIF 为线性 scRGB `RGBA16F`（仅对真 PQ/HLG/Linear HDR 执行线性管线；
/// 无真 HDR 传输曲线的 SDR 基图或未解增益图返回 `Ok(None)` 走 SDR + 广色域 ICC 路径，避免 BT.2390 误压高光）。
pub fn decode_avif_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    decode_avif_hdr_scaled(bytes, 0)
}

/// 带目标边长直出缩放的 AVIF HDR 解码：当原图大于 `max_edge` 时跳过全尺寸 `RGBA16` 与全尺寸 `RGBA16F`
/// 中间拷贝，直接从 `rav1d` 输出线性化至 `F32x4` 并 SIMD Lanczos3 缩放后打包目标 `RGBA16F`，峰值内存骤降 ~130MB。
pub fn decode_avif_hdr_scaled(bytes: &[u8], max_edge: u32) -> MiaoResult<Option<HdrLinearImage>> {
    let probe = isobmff::probe_isobmff(bytes);
    if probe.width > 0 && probe.height > 0 {
        validate_decode_dims(probe.width, probe.height, "AVIF")?;
    }
    let cicp = probe.cicp.unwrap_or_else(|| Cicp::from_raw(1, 13, 1, true));
    if !cicp.is_hdr() {
        return Ok(None);
    }

    let kind = HdrKind::from_transfer(cicp.transfer);
    let max_nits = if probe.max_nits > 203.0 { probe.max_nits } else { 1000.0 };
    let profile_label = format!("AVIF ({})", cicp.profile_label());

    let rav1d_err = match AvifDecoder::from_avif(bytes).and_then(|d| d.to_image()) {
        Ok(image) => {
            let (w, h, rgba16f, detected_bit_depth) =
                convert_rav1d_hdr_directly(image, &probe, cicp, max_edge)?;
            return Ok(Some(HdrLinearImage {
                width: w,
                height: h,
                kind,
                color_space: LinearColorSpace::ScRgb,
                rgba16f,
                bit_depth: detected_bit_depth,
                max_nits,
                profile_label,
            }));
        }
        Err(e) => MiaoError::DecodeFailed(format!("AVIF AV1 解码失败: {e}")),
    };

    // rav1d 已失败（如网格多瓦片 AVIF），直接走 WIC 回退，避免重复触发第二次 rav1d 解码
    let raw = decode_avif_via_wic(bytes, /*prefer_16bit=*/ true, rav1d_err)?;
    let (width, height, rgba16f, detected_bit_depth) = match raw {
        DecodedAvifPixels::Rgba16 { width, height, pixels, oriented, .. } => {
            let (w, h, px) = maybe_transform_rgba16(pixels, width, height, &probe, oriented);
            let f16_buf = rgba16_to_linear_scrgb(&px, w, h, cicp);
            (w, h, f16_buf, if probe.bit_depth >= 10 { probe.bit_depth } else { 10 })
        }
        DecodedAvifPixels::Rgba8 { width, height, pixels, oriented, .. } => {
            let (w, h, px) = maybe_transform_rgba8(pixels, width, height, &probe, oriented);
            let f16_buf = rgba8_to_linear_scrgb(&px, w, h, cicp, probe.icc_profile.as_deref());
            (w, h, f16_buf, if probe.bit_depth > 0 { probe.bit_depth } else { 8 })
        }
    };

    let img = HdrLinearImage {
        width,
        height,
        kind,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: detected_bit_depth,
        max_nits,
        profile_label,
    };
    if max_edge > 0 {
        img.into_resized_max_edge(max_edge).map(Some)
    } else {
        Ok(Some(img))
    }
}

/// 直接消费 `rav1d` 连续缓冲完成线性 scRGB 转换与可选降采样（零中间 `Vec<u16>` RGBA / 全尺寸 `RGBA16F` 拷贝）。
fn convert_rav1d_hdr_directly(
    image: AvifImage,
    probe: &IsobmffProbe,
    cicp: Cicp,
    max_edge: u32,
) -> MiaoResult<(u32, u32, Vec<u16>, u8)> {
    let mat = primaries_to_rec709_matrix(cicp.primaries);
    let need_mat = mat != MAT3_IDENTITY;
    let pq_lut = (cicp.transfer == TransferFunction::Pq).then(pq_u16_to_scrgb_lut);
    let map_u16_rgb = |r: u16, g: u16, b: u16| -> [f32; 3] {
        let lin = if let Some(lut) = pq_lut {
            [lut[r as usize], lut[g as usize], lut[b as usize]]
        } else {
            let norm = [f32::from(r) / 65535.0, f32::from(g) / 65535.0, f32::from(b) / 65535.0];
            linearize_transfer(norm, cicp.transfer, cicp.primaries)
        };
        if need_mat { mul_mat3(&mat, lin) } else { lin }
    };
    let map_u8_rgb = |r: u8, g: u8, b: u8| -> [f32; 3] {
        let lin = if let Some(lut) = pq_lut {
            [
                lut[(u16::from(r) * 257) as usize],
                lut[(u16::from(g) * 257) as usize],
                lut[(u16::from(b) * 257) as usize],
            ]
        } else {
            let norm = [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0];
            linearize_transfer(norm, cicp.transfer, cicp.primaries)
        };
        if need_mat { mul_mat3(&mat, lin) } else { lin }
    };

    const CHUNK_PX: usize = 4096;

    macro_rules! finish_direct {
        ($w:expr, $h:expr, $has_alpha:expr, $bit_depth:expr, $len:expr, $fill_f32:expr, $fill_f16:expr) => {{
            let (tw, th) = fit_dimensions($w, $h, max_edge);
            let needs_resize = max_edge > 0 && (tw != $w || th != $h);
            if needs_resize {
                let w_u = $w as usize;
                let resized = resize_linear_f32_strips_to_rgba16f(
                    $w,
                    $h,
                    tw,
                    th,
                    $has_alpha,
                    |sy: usize, dst_row: &mut [f32]| {
                        let row_base = sy * w_u;
                        for (x, dpx) in dst_row.chunks_exact_mut(4).enumerate() {
                            $fill_f32(row_base + x, dpx);
                        }
                    },
                )?;
                (tw, th, resized, $bit_depth)
            } else {
                let mut f16_buf = vec![0u16; $len * 4];
                f16_buf.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each(|(ci, dst)| {
                    let base = ci * CHUNK_PX;
                    for (li, dpx) in dst.chunks_exact_mut(4).enumerate() {
                        $fill_f16(base + li, dpx);
                    }
                });
                ($w, $h, f16_buf, $bit_depth)
            }
        }};
    }

    let bd16 = if probe.bit_depth >= 10 { probe.bit_depth } else { 10 };
    let bd8 = if probe.bit_depth > 0 { probe.bit_depth } else { 8 };

    // 各分支结束立刻释放 `rav1d` 原图缓冲 `buf`，避免旋转镜像阶段与原图共存
    let (out_w, out_h, out_f16, detected_bd) = match image {
        AvifImage::Rgb16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            finish_direct!(
                w, h, false, bd16, n,
                |i: usize, d: &mut [f32]| {
                    let p = slice[i];
                    let m = map_u16_rgb(p.r, p.g, p.b);
                    d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                },
                |i: usize, d: &mut [u16]| {
                    let p = slice[i];
                    write_f16_rgba(d, map_u16_rgb(p.r, p.g, p.b), 1.0);
                }
            )
        }
        AvifImage::Rgba16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            let has_alpha = slice.iter().any(|p| p.a < u16::MAX);
            finish_direct!(
                w, h, has_alpha, bd16, n,
                |i: usize, d: &mut [f32]| {
                    let p = slice[i];
                    let m = map_u16_rgb(p.r, p.g, p.b);
                    let a = f32::from(p.a) / 65535.0;
                    if has_alpha {
                        d[0] = m[0] * a; d[1] = m[1] * a; d[2] = m[2] * a; d[3] = a;
                    } else {
                        d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                    }
                },
                |i: usize, d: &mut [u16]| {
                    let p = slice[i];
                    write_f16_rgba(d, map_u16_rgb(p.r, p.g, p.b), f32::from(p.a) / 65535.0);
                }
            )
        }
        AvifImage::Gray16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            finish_direct!(
                w, h, false, bd16, n,
                |i: usize, d: &mut [f32]| {
                    let g = *slice[i];
                    let m = map_u16_rgb(g, g, g);
                    d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                },
                |i: usize, d: &mut [u16]| {
                    let g = *slice[i];
                    write_f16_rgba(d, map_u16_rgb(g, g, g), 1.0);
                }
            )
        }
        AvifImage::Rgb8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            finish_direct!(
                w, h, false, bd8, n,
                |i: usize, d: &mut [f32]| {
                    let p = slice[i];
                    let m = map_u8_rgb(p.r, p.g, p.b);
                    d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                },
                |i: usize, d: &mut [u16]| {
                    let p = slice[i];
                    write_f16_rgba(d, map_u8_rgb(p.r, p.g, p.b), 1.0);
                }
            )
        }
        AvifImage::Rgba8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            let has_alpha = slice.iter().any(|p| p.a < 255);
            finish_direct!(
                w, h, has_alpha, bd8, n,
                |i: usize, d: &mut [f32]| {
                    let p = slice[i];
                    let m = map_u8_rgb(p.r, p.g, p.b);
                    let a = f32::from(p.a) / 255.0;
                    if has_alpha {
                        d[0] = m[0] * a; d[1] = m[1] * a; d[2] = m[2] * a; d[3] = a;
                    } else {
                        d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                    }
                },
                |i: usize, d: &mut [u16]| {
                    let p = slice[i];
                    write_f16_rgba(d, map_u8_rgb(p.r, p.g, p.b), f32::from(p.a) / 255.0);
                }
            )
        }
        AvifImage::Gray8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let n = (w as usize) * (h as usize);
            let slice = &buf[..n];
            finish_direct!(
                w, h, false, bd8, n,
                |i: usize, d: &mut [f32]| {
                    let g = *slice[i];
                    let m = map_u8_rgb(g, g, g);
                    d[0] = m[0]; d[1] = m[1]; d[2] = m[2]; d[3] = 1.0;
                },
                |i: usize, d: &mut [u16]| {
                    let g = *slice[i];
                    write_f16_rgba(d, map_u8_rgb(g, g, g), 1.0);
                }
            )
        }
    };
    let (fw, fh, final_f16) = maybe_transform_rgba16(out_f16, out_w, out_h, probe, false);
    Ok((fw, fh, final_f16, detected_bd))
}

/// 纯 Rust 解码 AVIF 为 8-bit sRGB `DecodedImage`（含自然尺寸与延迟 ICC；HDR 自动色调映射）。
pub fn decode_avif_srgb8_with_icc(
    bytes: &[u8],
    hdr_op: ToneMapOperator,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let probe = isobmff::probe_isobmff(bytes);
    if probe.width > 0 && probe.height > 0 {
        validate_decode_dims(probe.width, probe.height, "AVIF")?;
    }
    let cicp = probe.cicp.unwrap_or_else(|| Cicp::from_raw(1, 13, 1, true));
    if cicp.is_hdr() {
        let hdr_img = decode_avif_hdr(bytes)?
            .ok_or_else(|| MiaoError::DecodeFailed("AVIF HDR 解码返回空图像".into()))?;
        let sdr = hdr_img.to_srgb_rgba8(hdr_op, 0.0)?;
        let (nw, nh) = (sdr.width, sdr.height);
        return Ok((sdr, nw, nh, None));
    }

    let raw = decode_avif_pixels(bytes, /*prefer_16bit=*/ false)?;
    let needs_primaries_map =
        probe.icc_profile.is_none() && matches!(cicp.primaries, ColorPrimaries::DisplayP3 | ColorPrimaries::Bt2020);

    let (w, h, mut rgba, has_alpha) = match raw {
        DecodedAvifPixels::Rgba8 { width, height, pixels, has_alpha, oriented } => {
            let (w, h, px) = maybe_transform_rgba8(pixels, width, height, &probe, oriented);
            (w, h, px, has_alpha)
        }
        DecodedAvifPixels::Rgba16 { width, height, pixels, has_alpha, oriented } => {
            let (w, h, px16) = maybe_transform_rgba16(pixels, width, height, &probe, oriented);
            let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
            if needs_primaries_map {
                let mat = primaries_to_rec709_matrix(cicp.primaries);
                out.par_chunks_mut(4096 * 4).enumerate().for_each(|(ci, dst)| {
                    let start = ci * 4096;
                    for (li, dpx) in dst.chunks_exact_mut(4).enumerate() {
                        let s = (start + li) * 4;
                        let norm = [
                            f32::from(px16[s]) / 65535.0,
                            f32::from(px16[s + 1]) / 65535.0,
                            f32::from(px16[s + 2]) / 65535.0,
                        ];
                        let lin = linearize_transfer(norm, cicp.transfer, cicp.primaries);
                        let mapped = soft_gamut_compress(mul_mat3(&mat, lin));
                        dpx[0] = (linear_to_srgb(mapped[0]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        dpx[1] = (linear_to_srgb(mapped[1]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        dpx[2] = (linear_to_srgb(mapped[2]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        dpx[3] = (px16[s + 3] >> 8) as u8;
                    }
                });
                let img = DecodedImage::new_with_alpha(w, h, out, has_alpha)?;
                return Ok((img, w, h, None));
            }
            for (d, s) in out.iter_mut().zip(px16.iter()) {
                *d = (*s >> 8) as u8;
            }
            (w, h, out, has_alpha)
        }
    };

    if needs_primaries_map {
        let mat = primaries_to_rec709_matrix(cicp.primaries);
        rgba.par_chunks_mut(4096 * 4).for_each(|chunk| {
            for px in chunk.chunks_exact_mut(4) {
                let norm = [
                    f32::from(px[0]) / 255.0,
                    f32::from(px[1]) / 255.0,
                    f32::from(px[2]) / 255.0,
                ];
                let lin = linearize_transfer(norm, cicp.transfer, cicp.primaries);
                let mapped = soft_gamut_compress(mul_mat3(&mat, lin));
                px[0] = (linear_to_srgb(mapped[0]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[1] = (linear_to_srgb(mapped[1]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                px[2] = (linear_to_srgb(mapped[2]) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
        let img = DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?;
        return Ok((img, w, h, None));
    }

    let img = DecodedImage::new_with_alpha(w, h, rgba, has_alpha)?;
    Ok((img, w, h, probe.icc_profile))
}

fn decode_avif_pixels(bytes: &[u8], prefer_16bit: bool) -> MiaoResult<DecodedAvifPixels> {
    match decode_via_rav1d(bytes) {
        Ok(px) => Ok(px),
        Err(rav1d_err) => decode_avif_via_wic(bytes, prefer_16bit, rav1d_err),
    }
}

fn decode_avif_via_wic(
    bytes: &[u8],
    prefer_16bit: bool,
    rav1d_err: MiaoError,
) -> MiaoResult<DecodedAvifPixels> {
    #[cfg(windows)]
    {
        if prefer_16bit {
            if let Ok((w, h, samples)) = super::jxr::wic::decode_wic_rgba16(bytes) {
                let has_alpha = samples.chunks_exact(4).any(|p| p[3] < u16::MAX);
                return Ok(DecodedAvifPixels::Rgba16 {
                    width: w,
                    height: h,
                    pixels: samples,
                    has_alpha,
                    oriented: true,
                });
            }
        }
        if let Ok((w, h, rgba)) = super::jxr::wic::decode_wic_rgba8(bytes) {
            let has_alpha = rgba.chunks_exact(4).any(|p| p[3] < 255);
            return Ok(DecodedAvifPixels::Rgba8 {
                width: w,
                height: h,
                pixels: rgba,
                has_alpha,
                oriented: true,
            });
        }
    }
    #[cfg(not(windows))]
    let _ = (bytes, prefer_16bit);
    Err(rav1d_err)
}

fn decode_via_rav1d(bytes: &[u8]) -> MiaoResult<DecodedAvifPixels> {
    let decoder = AvifDecoder::from_avif(bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("AVIF 容器解析失败: {e}")))?;
    let image = decoder
        .to_image()
        .map_err(|e| MiaoError::DecodeFailed(format!("AVIF AV1 解码失败: {e}")))?;

    match image {
        AvifImage::Rgb8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            for px in buf {
                rgba.extend_from_slice(&[px.r, px.g, px.b, 255]);
            }
            Ok(DecodedAvifPixels::Rgba8 { width: w, height: h, pixels: rgba, has_alpha: false, oriented: false })
        }
        AvifImage::Rgba8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            let mut has_alpha = false;
            for px in buf {
                if px.a < 255 {
                    has_alpha = true;
                }
                rgba.extend_from_slice(&[px.r, px.g, px.b, px.a]);
            }
            Ok(DecodedAvifPixels::Rgba8 { width: w, height: h, pixels: rgba, has_alpha, oriented: false })
        }
        AvifImage::Gray8(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            for px in buf {
                let g = *px;
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
            Ok(DecodedAvifPixels::Rgba8 { width: w, height: h, pixels: rgba, has_alpha: false, oriented: false })
        }
        AvifImage::Rgb16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            for px in buf {
                rgba.extend_from_slice(&[px.r, px.g, px.b, u16::MAX]);
            }
            Ok(DecodedAvifPixels::Rgba16 { width: w, height: h, pixels: rgba, has_alpha: false, oriented: false })
        }
        AvifImage::Rgba16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            let mut has_alpha = false;
            for px in buf {
                if px.a < u16::MAX {
                    has_alpha = true;
                }
                rgba.extend_from_slice(&[px.r, px.g, px.b, px.a]);
            }
            Ok(DecodedAvifPixels::Rgba16 { width: w, height: h, pixels: rgba, has_alpha, oriented: false })
        }
        AvifImage::Gray16(img) => {
            let (buf, w_sz, h_sz) = img.into_contiguous_buf();
            let (w, h) = validate_usize_dims(w_sz, h_sz)?;
            let mut rgba = Vec::with_capacity(buf.len() * 4);
            for px in buf {
                let g = *px;
                rgba.extend_from_slice(&[g, g, g, u16::MAX]);
            }
            Ok(DecodedAvifPixels::Rgba16 { width: w, height: h, pixels: rgba, has_alpha: false, oriented: false })
        }
    }
}

fn validate_usize_dims(w_sz: usize, h_sz: usize) -> MiaoResult<(u32, u32)> {
    let w = u32::try_from(w_sz).map_err(|_| MiaoError::DecodeFailed("AVIF 宽度溢出".into()))?;
    let h = u32::try_from(h_sz).map_err(|_| MiaoError::DecodeFailed("AVIF 高度溢出".into()))?;
    validate_decode_dims(w, h, "AVIF")?;
    Ok((w, h))
}

pub(super) fn rgba16_to_linear_scrgb(px16: &[u16], width: u32, height: u32, cicp: Cicp) -> Vec<u16> {
    let pixel_count = (width as usize) * (height as usize);
    let mat = primaries_to_rec709_matrix(cicp.primaries);
    let need_mat = mat != MAT3_IDENTITY;
    let pq_lut = (cicp.transfer == TransferFunction::Pq).then(pq_u16_to_scrgb_lut);

    let mut rgba16f = vec![0u16; pixel_count * 4];
    const CHUNK_PX: usize = 4096;
    rgba16f.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each(|(ci, out_slice)| {
        let start_px = ci * CHUNK_PX;
        for (li, dst_px) in out_slice.chunks_exact_mut(4).enumerate() {
            let s = (start_px + li) * 4;
            let (r, g, b, a) = (px16[s], px16[s + 1], px16[s + 2], px16[s + 3]);
            let linear_src = if let Some(lut) = pq_lut {
                [lut[r as usize], lut[g as usize], lut[b as usize]]
            } else {
                let norm = [f32::from(r) / 65535.0, f32::from(g) / 65535.0, f32::from(b) / 65535.0];
                linearize_transfer(norm, cicp.transfer, cicp.primaries)
            };
            let mapped = if need_mat { mul_mat3(&mat, linear_src) } else { linear_src };
            write_f16_rgba(dst_px, mapped, f32::from(a) / 65535.0);
        }
    });
    rgba16f
}

pub(super) fn rgba8_to_linear_scrgb(
    px8: &[u8],
    width: u32,
    height: u32,
    cicp: Cicp,
    icc_profile: Option<&[u8]>,
) -> Vec<u16> {
    let pixel_count = (width as usize) * (height as usize);
    if !cicp.is_hdr() && matches!(cicp.primaries, ColorPrimaries::Bt709 | ColorPrimaries::Unknown(_)) {
        let mut owned;
        let src = if let Some(icc) = icc_profile {
            owned = px8.to_vec();
            crate::media::decode::apply_rgb_icc_to_srgb_rgba8(&mut owned, icc);
            owned.as_slice()
        } else {
            px8
        };
        let (rgb_lut, alpha_lut) = (srgb_u8_to_f16_bits_lut(), u8_to_f16_bits_lut());
        let mut rgba16f = vec![0u16; pixel_count * 4];
        rgba16f.par_chunks_exact_mut(4).zip(src.par_chunks_exact(4)).for_each(|(dst, px)| {
            dst[0] = rgb_lut[px[0] as usize];
            dst[1] = rgb_lut[px[1] as usize];
            dst[2] = rgb_lut[px[2] as usize];
            dst[3] = alpha_lut[px[3] as usize];
        });
        return rgba16f;
    }

    let mat = primaries_to_rec709_matrix(cicp.primaries);
    let need_mat = mat != MAT3_IDENTITY;
    let pq_lut = (cicp.transfer == TransferFunction::Pq).then(pq_u16_to_scrgb_lut);
    let mut rgba16f = vec![0u16; pixel_count * 4];
    const CHUNK_PX: usize = 4096;
    rgba16f.par_chunks_mut(CHUNK_PX * 4).enumerate().for_each(|(ci, out_slice)| {
        let start_px = ci * CHUNK_PX;
        for (li, dst_px) in out_slice.chunks_exact_mut(4).enumerate() {
            let s = (start_px + li) * 4;
            let (r, g, b, a) = (px8[s], px8[s + 1], px8[s + 2], px8[s + 3]);
            let linear_src = if let Some(lut) = pq_lut {
                [
                    lut[(u16::from(r) * 257) as usize],
                    lut[(u16::from(g) * 257) as usize],
                    lut[(u16::from(b) * 257) as usize],
                ]
            } else {
                let norm = [f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0];
                linearize_transfer(norm, cicp.transfer, cicp.primaries)
            };
            let mapped = if need_mat { mul_mat3(&mat, linear_src) } else { linear_src };
            write_f16_rgba(dst_px, mapped, f32::from(a) / 255.0);
        }
    });
    rgba16f
}

fn maybe_transform_rgba8(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
    probe: &IsobmffProbe,
    already_oriented: bool,
) -> (u32, u32, Vec<u8>) {
    if already_oriented || !probe.has_transforms() {
        return (width, height, pixels);
    }
    let transforms = probe.ordered_transforms();
    apply_isobmff_transforms(&pixels, width, height, &transforms)
}

fn maybe_transform_rgba16(
    pixels: Vec<u16>,
    width: u32,
    height: u32,
    probe: &IsobmffProbe,
    already_oriented: bool,
) -> (u32, u32, Vec<u16>) {
    if already_oriented || !probe.has_transforms() {
        return (width, height, pixels);
    }
    let transforms = probe.ordered_transforms();
    apply_isobmff_transforms(&pixels, width, height, &transforms)
}

/// 按 ISO/IEC 23008-12 规范严格依 `ipma` 顺序依次应用 `irot`（逆时针 90°×k）与 `imir`（0=上下翻转，1=左右翻转）。
pub(super) fn apply_isobmff_transforms<T: Copy + Default>(
    src: &[T],
    width: u32,
    height: u32,
    transforms: &[IsobmffTransform],
) -> (u32, u32, Vec<T>) {
    let mut cur_w = width as usize;
    let mut cur_h = height as usize;
    let mut cur = src.to_vec();

    for &tr in transforms {
        match tr {
            IsobmffTransform::RotateCcw(q) => match q & 0x03 {
                1 => {
                    let mut out = vec![T::default(); cur_w * cur_h * 4];
                    for y in 0..cur_h {
                        for x in 0..cur_w {
                            let (dx, dy) = (y, cur_w - 1 - x);
                            let s = (y * cur_w + x) * 4;
                            let d = (dy * cur_h + dx) * 4;
                            out[d..d + 4].copy_from_slice(&cur[s..s + 4]);
                        }
                    }
                    std::mem::swap(&mut cur_w, &mut cur_h);
                    cur = out;
                }
                2 => {
                    let mut out = vec![T::default(); cur_w * cur_h * 4];
                    for y in 0..cur_h {
                        for x in 0..cur_w {
                            let (dx, dy) = (cur_w - 1 - x, cur_h - 1 - y);
                            let s = (y * cur_w + x) * 4;
                            let d = (dy * cur_w + dx) * 4;
                            out[d..d + 4].copy_from_slice(&cur[s..s + 4]);
                        }
                    }
                    cur = out;
                }
                3 => {
                    let mut out = vec![T::default(); cur_w * cur_h * 4];
                    for y in 0..cur_h {
                        for x in 0..cur_w {
                            let (dx, dy) = (cur_h - 1 - y, x);
                            let s = (y * cur_w + x) * 4;
                            let d = (dy * cur_h + dx) * 4;
                            out[d..d + 4].copy_from_slice(&cur[s..s + 4]);
                        }
                    }
                    std::mem::swap(&mut cur_w, &mut cur_h);
                    cur = out;
                }
                _ => {}
            },
            IsobmffTransform::Mirror(axis) => {
                let mut flipped = vec![T::default(); cur_w * cur_h * 4];
                for y in 0..cur_h {
                    for x in 0..cur_w {
                        let (dx, dy) = if (axis & 0x01) == 0 {
                            (x, cur_h - 1 - y)
                        } else {
                            (cur_w - 1 - x, y)
                        };
                        let s = (y * cur_w + x) * 4;
                        let d = (dy * cur_w + dx) * 4;
                        flipped[d..d + 4].copy_from_slice(&cur[s..s + 4]);
                    }
                }
                cur = flipped;
            }
        }
    }

    (cur_w as u32, cur_h as u32, cur)
}

#[cfg(test)]
fn transform_rgba_chunks<T: Copy + Default>(
    src: &[T],
    width: u32,
    height: u32,
    rot_ccw: u8,
    mirror_axis: Option<u8>,
) -> (u32, u32, Vec<T>) {
    let mut seq = Vec::new();
    if (rot_ccw & 0x03) != 0 {
        seq.push(IsobmffTransform::RotateCcw(rot_ccw & 0x03));
    }
    if let Some(axis) = mirror_axis {
        seq.push(IsobmffTransform::Mirror(axis & 0x01));
    }
    apply_isobmff_transforms(src, width, height, &seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn irot_and_imir_transform_preserves_pixel_coordinates() {
        // 2×1 水平条: (0,0)=红, (1,0)=绿
        let src: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 255];

        // irot=1 (90° CCW): 绿在顶部 (0,0)，红在底部 (0,1)
        let (w1, h1, r1) = transform_rgba_chunks(&src, 2, 1, 1, None);
        assert_eq!((w1, h1), (1, 2));
        assert_eq!(&r1[0..4], &[0, 255, 0, 255]);
        assert_eq!(&r1[4..8], &[255, 0, 0, 255]);

        // irot=3 (270° CCW = 90° CW): 红在顶部 (0,0)，绿在底部 (0,1)
        let (w3, h3, r3) = transform_rgba_chunks(&src, 2, 1, 3, None);
        assert_eq!((w3, h3), (1, 2));
        assert_eq!(&r3[0..4], &[255, 0, 0, 255]);
        assert_eq!(&r3[4..8], &[0, 255, 0, 255]);

        // imir=1 (左右翻转): 绿在左 (0,0)，红在右 (1,0)
        let (wm, hm, rm) = transform_rgba_chunks(&src, 2, 1, 0, Some(1));
        assert_eq!((wm, hm), (2, 1));
        assert_eq!(&rm[0..4], &[0, 255, 0, 255]);
        assert_eq!(&rm[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn ipma_preserves_non_commutative_imir_before_irot_order() {
        fn make_box(ty: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut v = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
            v.extend_from_slice(ty);
            v.extend_from_slice(payload);
            v
        }
        // ipco: #1 ispe(2×1), #2 imir(1=左右翻转), #3 irot(1=90° CCW)
        let mut ispe_body = vec![0u8; 4];
        ispe_body.extend_from_slice(&2u32.to_be_bytes());
        ispe_body.extend_from_slice(&1u32.to_be_bytes());
        let mut ipco_body = Vec::new();
        ipco_body.extend_from_slice(&make_box(b"ispe", &ispe_body));
        ipco_body.extend_from_slice(&make_box(b"imir", &[1]));
        ipco_body.extend_from_slice(&make_box(b"irot", &[1]));

        // pitm: item 1; ipma: item 1 -> [1 (ispe), 2 (imir), 3 (irot)]
        let pitm = make_box(b"pitm", &[0, 0, 0, 0, 0, 1]);
        let mut ipma_body = vec![0u8; 4];
        ipma_body.extend_from_slice(&1u32.to_be_bytes()); // entry_count = 1
        ipma_body.extend_from_slice(&1u16.to_be_bytes()); // item_id = 1
        ipma_body.push(3);
        ipma_body.extend_from_slice(&[1, 2, 3]);
        let mut iprp_body = make_box(b"ipco", &ipco_body);
        iprp_body.extend_from_slice(&make_box(b"ipma", &ipma_body));

        let mut meta_body = vec![0u8; 4];
        meta_body.extend_from_slice(&pitm);
        meta_body.extend_from_slice(&make_box(b"iprp", &iprp_body));
        let mut avif = make_box(b"ftyp", b"avif\0\0\0\0mif1avif");
        avif.extend_from_slice(&make_box(b"meta", &meta_body));

        let probe = isobmff::probe_isobmff(&avif);
        assert_eq!(
            probe.transforms,
            vec![IsobmffTransform::Mirror(1), IsobmffTransform::RotateCcw(1)],
            "ipma 中 imir 在 irot 之前的顺序必须严格保留"
        );

        // 2×1: (0,0)=红, (1,0)=绿
        let src: Vec<u8> = vec![255, 0, 0, 255, 0, 255, 0, 255];
        // 先 imir(1) 得 [绿, 红]，再 irot(1=90° CCW) 得顶部红 (0,0)、底部绿 (0,1)
        let (w_mi, h_mi, px_mi) = apply_isobmff_transforms(&src, 2, 1, &probe.transforms);
        // 反向顺序先 irot(1) 得 [绿(top), 红(bot)]，再 imir(1)（1×2 左右翻转不变）仍为 [绿(top), 红(bot)]
        let (_, _, px_im) = apply_isobmff_transforms(
            &src,
            2,
            1,
            &[IsobmffTransform::RotateCcw(1), IsobmffTransform::Mirror(1)],
        );
        assert_eq!((w_mi, h_mi), (1, 2));
        assert_eq!(&px_mi[0..4], &[255, 0, 0, 255], "先 imir(1) 后 irot(1) 顶部应为红");
        assert_eq!(&px_mi[4..8], &[0, 255, 0, 255], "先 imir(1) 后 irot(1) 底部应为绿");
        assert_ne!(px_mi, px_im, "imir 与 irot 不可交换，顺序不同结果必须不同");
    }
}

