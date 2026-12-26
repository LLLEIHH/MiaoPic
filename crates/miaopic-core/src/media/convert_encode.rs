//! 图像转换编码子模块：免解码无损快车道、UltraHDR 导出、源图解码（含广色域 PSD 轨 B 直出）与格式编码器。

use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::ColorType;

use crate::color_core::{ColorCore, ColorModel};
use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{self, DecodedImage};
use crate::media::format::{self as media_format, ImageFormat};
use crate::media::hdr::{self, HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};
use crate::media::hdr_export::{
    convert_sdr_to_export_color_space, encode_clean_jpeg, encode_clean_png, encode_clean_tiff,
    hdr_to_sdr_export_pixels, ExportColorSpace, ExportPixelBuffer,
};
use crate::media::lossless_ops::{
    compose_exif_orientation, inject_webp_icc, lossless_rotate_orientation, lossless_scrub_bytes,
    ScrubOptions,
};
use crate::media::lossless_rotate::set_exif_orientation;
use crate::media::resize;

use super::convert::ConvertSingleParams;

pub(super) struct DecodeOutcome {
    pub pixels: ExportPixelBuffer,
    pub hdr_converted: bool,
    pub source_hdr_kind: String,
    pub tone_map_used: Option<String>,
}

pub(super) type ExportResultTuple = (u32, u32, Vec<u8>, bool, String, Option<String>);

fn effective_tone_map_label(op: ToneMapOperator, kind: HdrKind) -> &'static str {
    match op {
        ToneMapOperator::Auto => match kind {
            HdrKind::SceneLinear => "agx",
            HdrKind::DisplayPQ | HdrKind::DisplayHLG | HdrKind::GainMap => "bt2390",
            HdrKind::None => "clamp",
        },
        ToneMapOperator::AgX => "agx",
        ToneMapOperator::Bt2390 => "bt2390",
        ToneMapOperator::Aces => "aces",
        ToneMapOperator::FastReinhard => "reinhard",
        ToneMapOperator::LinearClamp => "clamp",
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_zero_decode_fast_path(
    src_path: &Path,
    src_fmt: ImageFormat,
    target_fmt: &str,
    target_cs: ExportColorSpace,
    params: &ConvertSingleParams,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    rot_deg: i32,
) -> MiaoResult<Option<ExportResultTuple>> {
    // 0) L3 `libjxl` JPEG ⇄ JXL 无损逐字节可逆重打包快车道（15%–22% 体积缩减）
    if matches!(
        (src_fmt, target_fmt),
        (ImageFormat::Jpeg, "jxl") | (ImageFormat::Jxl, "jpg")
    ) && target_cs == ExportColorSpace::Srgb
        && params.max_edge == 0
        && rot_deg == 0
        && !params.strip_metadata
        && exposure_ev.abs() < 1e-4
        && (params.lossless || target_fmt == "jpg")
    {
        let bytes = fs::read(src_path)?;
        if !source_requires_srgb_conversion(src_fmt, &bytes) {
            if let Some(Ok((repacked, _plugin_name))) = crate::media::l3_dispatch::try_transcode_lossless_via_l3(
                &bytes,
                src_fmt.ext(),
                target_fmt,
            ) {
                let (w, h) = if src_fmt == ImageFormat::Jpeg {
                    decode::probe_fast_dimensions(ImageFormat::Jpeg, &bytes).unwrap_or((0, 0))
                } else {
                    decode::probe_fast_dimensions(ImageFormat::Jpeg, &repacked).unwrap_or((0, 0))
                };
                return Ok(Some((w, h, repacked, false, "none".to_string(), Some("l3_jpeg_jxl_lossless".to_string()))));
            }
        }
    }

    let same_fmt = matches!(
        (src_fmt, target_fmt),
        (ImageFormat::Jpeg, "jpg") | (ImageFormat::Png, "png") | (ImageFormat::WebP, "webp")
    );
    if !same_fmt || target_cs != ExportColorSpace::Srgb || params.max_edge != 0 || exposure_ev.abs() >= 1e-4 {
        return Ok(None);
    }
    let bytes = fs::read(src_path)?;
    // UltraHDR JPEG → SDR JPEG 且 EV == 0 + Auto：若主图已是 sRGB，零重编码直剥 Gain Map
    if src_fmt == ImageFormat::Jpeg && hdr::ultrahdr::probe_ultrahdr(&bytes).is_some() {
        if !(params.hdr_to_sdr && tone_map_op == ToneMapOperator::Auto && rot_deg == 0) {
            return Ok(None);
        }
        let primary = hdr::ultrahdr::extract_ultrahdr_primary_jpeg(&bytes).unwrap_or(&bytes);
        let (icc, exif_adobe) = crate::color_core::extract_jpeg_icc_and_exif_adobe_rgb(primary);
        let is_srgb_base =
            !exif_adobe && icc.as_deref().is_none_or(ColorCore::is_identity_srgb_icc);
        if is_srgb_base && decode::extract_exif_orientation(ImageFormat::Jpeg, primary) == 1 {
            let scrubbed = lossless_scrub_bytes(
                ImageFormat::Jpeg,
                primary,
                ScrubOptions { keep_icc: true, strip_hdr: true, strip_privacy: params.strip_metadata },
            )?;
            let (w, h) = decode::probe_fast_dimensions(ImageFormat::Jpeg, &scrubbed).unwrap_or((0, 0));
            return Ok(Some((
                w,
                h,
                scrubbed,
                true,
                "gain_map".to_string(),
                Some("sdr_base_lossless".to_string()),
            )));
        }
        return Ok(None);
    }

    // 常规同格式无损清洗/无损旋转（非 HDR、非 CMYK、且源非广色域 ICC）
    let ext = media_format::lower_ext(src_path);
    if hdr::probe_hdr_metadata(src_fmt, &ext, &bytes).is_some_and(|m| m.kind.is_hdr()) {
        return Ok(None);
    }
    if source_requires_srgb_conversion(src_fmt, &bytes) {
        return Ok(None);
    }
    if !(params.strip_metadata || rot_deg != 0) {
        return Ok(None);
    }
    if target_fmt == "jpg" && rot_deg == 0 && params.quality < 95 {
        return Ok(None);
    }
    if target_fmt == "webp" && !params.lossless && rot_deg == 0 {
        return Ok(None);
    }
    let orig_orient = decode::extract_exif_orientation(src_fmt, &bytes);
    let target_orient = compose_exif_orientation(orig_orient, rot_deg);
    let mut cur = bytes;
    if params.strip_metadata {
        cur = lossless_scrub_bytes(
            src_fmt,
            &cur,
            ScrubOptions { keep_icc: true, strip_hdr: true, strip_privacy: true },
        )?;
        if target_orient != 1 {
            cur = set_exif_orientation(src_fmt, &cur, target_orient)?;
        }
    } else if rot_deg != 0 {
        match lossless_rotate_orientation(src_fmt, &cur, rot_deg) {
            Ok(rotated) => cur = rotated,
            Err(MiaoError::UnsupportedFormat(_)) => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    let (w, h) = decode::probe_fast_dimensions(src_fmt, &cur).unwrap_or((0, 0));
    Ok(Some((w, h, cur, false, "none".to_string(), None)))
}

fn source_requires_srgb_conversion(src_fmt: ImageFormat, bytes: &[u8]) -> bool {
    let meta = crate::color_core::probe_source_color_meta(src_fmt, bytes, None);
    if meta.model == ColorModel::Cmyk {
        return true;
    }
    match src_fmt {
        ImageFormat::Jpeg => {
            let (icc, exif_adobe) = crate::color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes);
            exif_adobe || icc.as_deref().is_some_and(|b| !ColorCore::is_identity_srgb_icc(b))
        }
        ImageFormat::Png => png::Decoder::new(Cursor::new(bytes))
            .read_info()
            .ok()
            .is_some_and(|r| {
                r.info()
                    .icc_profile
                    .as_deref()
                    .is_some_and(|b| !ColorCore::is_identity_srgb_icc(b))
                    || hdr::png3::cicp_wide_gamut_icc(r.info()).is_some()
            }),
        ImageFormat::WebP => crate::color_core::extract_webp_icc(bytes)
            .as_deref()
            .is_some_and(|b| !ColorCore::is_identity_srgb_icc(b)),
        ImageFormat::Jxl => meta.needs_wide_pipeline,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn encode_ultrahdr_export(
    src_path: &Path,
    params: &ConvertSingleParams,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
    rot_deg: i32,
    bg_rgb: [u8; 3],
) -> MiaoResult<ExportResultTuple> {
    if target_cs == ExportColorSpace::Cmyk {
        return Err(MiaoError::InvalidArgs("UltraHDR JPEG 仅支持 sRGB 或 Display P3 基图色域".into()));
    }
    let decode_edge = if params.max_edge == 0 { u32::MAX } else { params.max_edge };
    let mut hdr_img = crate::media::router_hdr::decode_hdr_preview(src_path, decode_edge, true)?;
    if params.max_edge > 0 {
        hdr_img = hdr_img.into_resized_max_edge(params.max_edge)?;
    }
    if rot_deg != 0 {
        let orient = rot_deg_to_exif_orientation(rot_deg);
        let (rot_f16, rw, rh) = decode::orient_interleaved(
            hdr_img.rgba16f,
            hdr_img.width,
            hdr_img.height,
            4,
            orient,
        );
        hdr_img.rgba16f = rot_f16;
        hdr_img.width = rw;
        hdr_img.height = rh;
    }
    composite_hdr_alpha_over_bg(&mut hdr_img, bg_rgb);
    let mut sdr_buf = hdr_to_sdr_export_pixels(&hdr_img, tone_map_op, exposure_ev, target_cs)?;
    flatten_rgba_in_place(&mut sdr_buf.pixels, bg_rgb);
    let sdr_img = DecodedImage::new_opaque(sdr_buf.width, sdr_buf.height, sdr_buf.pixels)?;
    if exposure_ev.is_finite() && exposure_ev.abs() > 1e-4 {
        scale_hdr_exposure_in_place(&mut hdr_img, exposure_ev);
    }
    let icc = target_cs.icc_bytes();
    let encoded = hdr::ultrahdr_encode::encode_ultrahdr_jpeg(
        &hdr_img,
        &sdr_img,
        params.quality.clamp(1, 100),
        (!icc.is_empty()).then_some(icc.as_slice()),
        target_cs == ExportColorSpace::DisplayP3,
    )?;
    Ok((
        hdr_img.width,
        hdr_img.height,
        encoded,
        false,
        hdr_img.kind.as_db_str().to_string(),
        Some("ultrahdr_gainmap".to_string()),
    ))
}

fn rot_deg_to_exif_orientation(rot_deg: i32) -> u16 {
    match rot_deg {
        90 => 6,
        180 => 3,
        270 => 8,
        _ => 1,
    }
}

pub(crate) fn scale_hdr_exposure_in_place(hdr: &mut HdrLinearImage, exposure_ev: f32) {
    use half::f16;
    if !exposure_ev.is_finite() || exposure_ev.abs() <= 1e-4 {
        return;
    }
    let gain = 2.0_f32.powf(exposure_ev.clamp(-16.0, 16.0));
    for px in hdr.rgba16f.chunks_exact_mut(4) {
        for ch in &mut px[..3] {
            let v = f16::from_bits(*ch).to_f32();
            let scaled = if v.is_finite() {
                (v * gain).clamp(-16.0, 65_000.0)
            } else {
                0.0
            };
            *ch = f16::from_f32(scaled).to_bits();
        }
    }
    if hdr.max_nits.is_finite() && hdr.max_nits > 0.0 {
        hdr.max_nits = (hdr.max_nits * gain).clamp(203.0, 10_000.0);
    }
}

fn composite_hdr_alpha_over_bg(hdr: &mut HdrLinearImage, bg_rgb: [u8; 3]) {
    use half::f16;
    use crate::media::hdr::math::{mul_mat3, srgb_u8_to_linear_lut, MAT3_REC709_TO_P3};
    let lut = srgb_u8_to_linear_lut();
    let bg709 = [lut[bg_rgb[0] as usize], lut[bg_rgb[1] as usize], lut[bg_rgb[2] as usize]];
    let bg = if hdr.color_space == LinearColorSpace::LinearDisplayP3 {
        mul_mat3(&MAT3_REC709_TO_P3, bg709)
    } else {
        bg709
    };
    let one_bits = f16::from_f32(1.0).to_bits();
    for px in hdr.rgba16f.chunks_exact_mut(4) {
        let a = f16::from_bits(px[3]).to_f32().clamp(0.0, 1.0);
        if a < 0.999 {
            let inv = 1.0 - a;
            for (dst, &bg_c) in px[..3].iter_mut().zip(&bg) {
                let fg = f16::from_bits(*dst).to_f32();
                let fg_clean = if fg.is_finite() { fg } else { 0.0 };
                *dst = f16::from_f32(fg_clean * a + bg_c * inv).to_bits();
            }
            px[3] = one_bits;
        }
    }
}

fn flatten_rgba_in_place(rgba: &mut [u8], bg: [u8; 3]) {
    let (bg_r, bg_g, bg_b) = (u16::from(bg[0]), u16::from(bg[1]), u16::from(bg[2]));
    for px in rgba.chunks_exact_mut(4) {
        if px[3] != 255 {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            px[0] = ((u16::from(px[0]) * a + bg_r * inv) / 255) as u8;
            px[1] = ((u16::from(px[1]) * a + bg_g * inv) / 255) as u8;
            px[2] = ((u16::from(px[2]) * a + bg_b * inv) / 255) as u8;
            px[3] = 255;
        }
    }
}

fn flatten_rgba_to_rgb(rgba: &[u8], w: u32, h: u32, bg: [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    let (bg_r, bg_g, bg_b) = (u16::from(bg[0]), u16::from(bg[1]), u16::from(bg[2]));
    for px in rgba.chunks_exact(4) {
        let a = u16::from(px[3]);
        let inv = 255 - a;
        rgb.push(((u16::from(px[0]) * a + bg_r * inv) / 255) as u8);
        rgb.push(((u16::from(px[1]) * a + bg_g * inv) / 255) as u8);
        rgb.push(((u16::from(px[2]) * a + bg_b * inv) / 255) as u8);
    }
    rgb
}

fn flatten_rgba_over_bg(rgba: &[u8], bg: [u8; 3]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    flatten_rgba_in_place(&mut out, bg);
    out
}

fn outcome_from_hdr(
    hdr_img: HdrLinearImage,
    hdr_to_sdr: bool,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<DecodeOutcome> {
    let kind = hdr_img.kind;
    let apply_tm = hdr_to_sdr && kind.is_hdr();
    let pixels = hdr_to_sdr_export_pixels(
        &hdr_img,
        if apply_tm { tone_map_op } else { ToneMapOperator::LinearClamp },
        if apply_tm { exposure_ev } else { 0.0 },
        target_cs,
    )?;
    Ok(DecodeOutcome {
        pixels,
        hdr_converted: apply_tm,
        source_hdr_kind: kind.as_db_str().to_string(),
        tone_map_used: apply_tm.then(|| effective_tone_map_label(tone_map_op, kind).to_string()),
    })
}

pub(super) fn decode_source_for_export(
    src_path: &Path,
    hdr_to_sdr: bool,
    tone_map_op: ToneMapOperator,
    exposure_ev: f32,
    target_cs: ExportColorSpace,
) -> MiaoResult<DecodeOutcome> {
    let probe = decode::read_probe(src_path)?;
    if probe.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let ext = media_format::lower_ext(src_path);
    let fmt = match media_format::detect_format(src_path, &probe) {
        Ok(f) => f,
        Err(detect_err) => {
            if crate::media::l3_host::has_decode_codec(&ext) {
                let bytes = fs::read(src_path)?;
                if let Some((decoded, _, _, icc)) = crate::media::l3_dispatch::try_decode_unknown_ext_via_l3(
                    &ext,
                    &bytes,
                    None,
                    tone_map_op,
                ) {
                    return Ok(DecodeOutcome {
                        pixels: convert_sdr_to_export_color_space(decoded, icc.as_deref(), target_cs)?,
                        hdr_converted: false,
                        source_hdr_kind: "none".to_string(),
                        tone_map_used: None,
                    });
                }
            }
            return Err(detect_err);
        }
    };

    if fmt == ImageFormat::PsdRgb8 {
        // 广色域/16-bit/CMYK PSD 导出 Display P3 或 CMYK 时优先走轨 B Linear P3 直通，避免先压死到 8-bit sRGB
        if target_cs != ExportColorSpace::Srgb {
            if let Ok(Some(wide_p3)) =
                crate::media::track_b::try_decode_wide_sdr_linear_p3(fmt, src_path, None, 0, None)
            {
                return outcome_from_hdr(wide_p3, false, ToneMapOperator::LinearClamp, 0.0, target_cs);
            }
        }
        let psd_out = crate::media::psd::decode_file(src_path)
            .map_err(|e| MiaoError::DecodeFailed(format!("PSD 解码失败: {e}")))?;
        return Ok(DecodeOutcome {
            pixels: convert_sdr_to_export_color_space(psd_out.image, None, target_cs)?,
            hdr_converted: false,
            source_hdr_kind: "none".to_string(),
            tone_map_used: None,
        });
    }

    let bytes = fs::read(src_path)?;
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("源文件为空".into()));
    }
    let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);

    if hdr_to_sdr {
        if fmt == ImageFormat::Jpeg && hdr::ultrahdr::probe_ultrahdr(&bytes).is_some() {
            if exposure_ev.abs() < 1e-4 && tone_map_op == ToneMapOperator::Auto {
                let (base_raw, base_icc) = hdr::ultrahdr::decode_ultrahdr_sdr_base_with_icc(&bytes, true)?;
                let oriented = decode::apply_exif_orientation(
                    base_raw,
                    decode::extract_exif_orientation(ImageFormat::Jpeg, &bytes),
                );
                let pixels = convert_sdr_to_export_color_space(oriented, base_icc.as_deref(), target_cs)?;
                return Ok(DecodeOutcome {
                    pixels,
                    hdr_converted: true,
                    source_hdr_kind: "gain_map".to_string(),
                    tone_map_used: Some("sdr_base_extract".to_string()),
                });
            }
            if let Ok(Some(hdr_img)) = hdr::ultrahdr::decode_ultrahdr_linear_scaled(&bytes, 1.0, u32::MAX) {
                if hdr_img.kind.is_hdr() {
                    return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
                }
            }
        }
        if let Ok(Some(hdr_img)) = hdr::decode_hdr_linear_tier1(fmt, &bytes) {
            if hdr_img.kind.is_hdr() {
                return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
            }
        }
        if matches!(fmt, ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::CameraRaw)
            && (hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr()) || fmt == ImageFormat::CameraRaw)
        {
            let req_caps = if fmt == ImageFormat::CameraRaw {
                miaopic_codec_abi::caps::RAW_LINEAR_16BIT
            } else {
                0
            };
            if let Some(Ok(hdr_img)) = crate::media::l3_dispatch::try_decode_hdr_linear(&ext, &bytes, 0, req_caps) {
                return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
            }
            if fmt == ImageFormat::CameraRaw {
                let hdr_img = hdr::raw::decode_camera_raw_linear(&ext, &bytes)?;
                return outcome_from_hdr(hdr_img, true, tone_map_op, exposure_ev, target_cs);
            }
        }
    }

    match decode::decode_raw_with_icc(fmt, &bytes, crate::media::thumb_policy::ThumbTier::Quality, None) {
        Ok((decoded, _, _, icc)) => Ok(DecodeOutcome {
            pixels: convert_sdr_to_export_color_space(decoded, icc.as_deref(), target_cs)?,
            hdr_converted: false,
            source_hdr_kind: hdr_meta.map(|m| m.kind.as_db_str().to_string()).unwrap_or_else(|| "none".into()),
            tone_map_used: None,
        }),
        Err(tier1_err) => Err(MiaoError::DecodeFailed(format!(
            "解码失败（若为 AVIF/HEIC/JXL/RAW 请先安装对应 L3 原生编解码插件）: {tier1_err}"
        ))),
    }
}

pub(super) fn resize_and_rotate_export_buf(
    buf: ExportPixelBuffer,
    max_edge: u32,
    rot_deg: i32,
) -> MiaoResult<ExportPixelBuffer> {
    // CMYK 4 通道中第 4 通道为油墨 K 而非 Alpha，必须标记 has_alpha = false 避免 resize 误执行预乘
    let mut img = if buf.color_space == ExportColorSpace::Cmyk {
        DecodedImage::new_opaque(buf.width, buf.height, buf.pixels)?
    } else {
        DecodedImage::new(buf.width, buf.height, buf.pixels)?
    };
    if max_edge > 0 {
        img = resize::fit_and_resize(img, max_edge)?;
    }
    if rot_deg != 0 {
        img = decode::apply_exif_orientation(img, rot_deg_to_exif_orientation(rot_deg));
    }
    Ok(ExportPixelBuffer {
        width: img.width,
        height: img.height,
        color_space: buf.color_space,
        pixels: img.rgba,
    })
}

pub(super) fn encode_export_buffer(
    buf: &ExportPixelBuffer,
    fmt: &str,
    quality: u8,
    lossless: bool,
    bg_rgb: [u8; 3],
) -> MiaoResult<Vec<u8>> {
    let (w, h, pixels, cs) = (buf.width, buf.height, buf.pixels.as_slice(), buf.color_space);
    if cs == ExportColorSpace::Cmyk && !matches!(fmt, "jpg" | "tiff") {
        return Err(MiaoError::InvalidArgs(format!(
            "导出 CMYK 色域仅支持 JPEG (.jpg) 与 TIFF (.tiff)，当前目标格式为 .{fmt}"
        )));
    }
    let mut out = Vec::new();
    match fmt {
        "png" => return encode_clean_png(pixels, w, h, cs),
        "jpg" => {
            if cs != ExportColorSpace::Cmyk {
                let icc = cs.icc_bytes();
                let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
                let flattened;
                let l3_pixels = if pixels.chunks_exact(4).any(|px| px[3] != 255) {
                    flattened = flatten_rgba_over_bg(pixels, bg_rgb);
                    flattened.as_slice()
                } else {
                    pixels
                };
                if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                    l3_pixels, w, h, "jpg", quality, lossless, Some(bg_rgb), icc_opt,
                ) {
                    return Ok(l3_bytes);
                }
            }
            return encode_clean_jpeg(pixels, w, h, quality, bg_rgb, cs);
        }
        "webp" => {
            let icc = cs.icc_bytes();
            let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
            if !lossless {
                if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                    pixels, w, h, "webp", quality, false, None, icc_opt,
                ) {
                    return Ok(if cs == ExportColorSpace::DisplayP3 {
                        inject_webp_icc(&l3_bytes, &icc, w, h)
                    } else {
                        l3_bytes
                    });
                }
            }
            let enc = webp::Encoder::from_rgba(pixels, w, h);
            let raw = if lossless {
                enc.encode_lossless().to_vec()
            } else {
                enc.encode(f32::from(quality)).to_vec()
            };
            return Ok(if cs == ExportColorSpace::DisplayP3 {
                inject_webp_icc(&raw, &icc, w, h)
            } else {
                raw
            });
        }
        "bmp" => {
            let rgb = flatten_rgba_to_rgb(pixels, w, h, bg_rgb);
            image::codecs::bmp::BmpEncoder::new(&mut out)
                .encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("BMP 编码失败: {e}")))?;
        }
        "tiff" => return encode_clean_tiff(pixels, w, h, cs),
        "gif" => image::codecs::gif::GifEncoder::new(&mut out)
            .encode(pixels, w, h, ColorType::Rgba8.into())
            .map_err(|e| MiaoError::DecodeFailed(format!("GIF 编码失败: {e}")))?,
        "avif" | "heic" | "jxl" | "ico" => {
            let icc = cs.icc_bytes();
            let icc_opt = (!icc.is_empty()).then_some(icc.as_slice());
            if let Some(Ok((l3_bytes, _, _))) = crate::media::l3_dispatch::try_encode_rgba8_via_l3(
                pixels, w, h, fmt, quality, lossless, None, icc_opt,
            ) {
                return Ok(l3_bytes);
            }
            return Err(MiaoError::UnsupportedFormat(format!(
                "输出 .{fmt} 格式需要安装对应 L3 原生编解码插件（codecs-l3）"
            )));
        }
        other => return Err(MiaoError::UnsupportedFormat(format!("不支持的导出格式: {other}"))),
    }
    Ok(out)
}
