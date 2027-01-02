//! 纯 Rust HDR 视频帧离线编码器（支持 UltraHDR JPEG、16-bit Half OpenEXR 与洁净 sRGB PNG）。
//!
//! 将线性 scRGB `RGBA16F` 视频帧缓冲区编码为内存字节流，供 FFI `miaopic_media_encode_hdr_frame`
//! 与视频帧截取入库管线直接消费。

use std::io::Cursor;

use exr::prelude::{
    Blocks, Compression, Encoding, Image, Layer, LayerAttributes, LineOrder, SpecificChannels,
    Vec2, WritableImage,
};
use half::f16;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::validate_decode_dims;
use crate::media::hdr_export::{encode_clean_png, ExportColorSpace};

use super::math::sanitize_f32_for_f16;
use super::{HdrKind, HdrLinearImage, LinearColorSpace, ToneMapOperator};

/// HDR 视频帧导出编码目标格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrFrameEncodeFormat {
    UltraHdrJpeg,
    OpenExr,
    SdrPng,
}

impl HdrFrameEncodeFormat {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "exr" | "openexr" => Self::OpenExr,
            "png" | "sdr" | "sdr_png" => Self::SdrPng,
            _ => Self::UltraHdrJpeg,
        }
    }
}

fn map_tone_map_mode(tone_map_mode: i32) -> ToneMapOperator {
    match tone_map_mode {
        0 => ToneMapOperator::Bt2390,
        1 => ToneMapOperator::AgX,
        2 => ToneMapOperator::Bt2390,
        3 => ToneMapOperator::Aces,
        4 => ToneMapOperator::LinearClamp,
        _ => ToneMapOperator::Bt2390,
    }
}

/// 将线性 scRGB `RGBA16F` 视频帧编码为指定格式的完整图像字节流。
#[allow(clippy::too_many_arguments)]
pub fn encode_hdr_frame_bytes(
    rgba16f: &[u16],
    width: u32,
    height: u32,
    max_nits: f32,
    format: HdrFrameEncodeFormat,
    quality: u8,
    exposure_ev: f32,
    tone_map_mode: i32,
) -> MiaoResult<Vec<u8>> {
    if width == 0 || height == 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "HDR 视频帧尺寸必须大于 0：{width}×{height}"
        )));
    }
    let pixel_count = validate_decode_dims(width, height, "HDR Video Frame")?;
    let expected_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::InvalidArgs("HDR 视频帧像素长度溢出".into()))?;
    if rgba16f.len() < expected_len {
        return Err(MiaoError::InvalidArgs(format!(
            "HDR 视频帧 RGBA16F 缓冲区长度不足：期望至少 {expected_len}，实际 {}",
            rgba16f.len()
        )));
    }

    let op = map_tone_map_mode(tone_map_mode);
    let clamped_nits = if max_nits.is_finite() && max_nits > 0.0 {
        max_nits.clamp(250.0, 10_000.0)
    } else {
        1000.0
    };

    let mut hdr = HdrLinearImage {
        width,
        height,
        kind: HdrKind::DisplayPQ,
        color_space: LinearColorSpace::ScRgb,
        rgba16f: rgba16f[..expected_len].to_vec(),
        bit_depth: 10,
        max_nits: clamped_nits,
        profile_label: "HDR Video Frame".into(),
    };

    if exposure_ev.is_finite() && exposure_ev.abs() > 1e-4 {
        crate::media::convert_encode::scale_hdr_exposure_in_place(&mut hdr, exposure_ev);
        hdr.max_nits = hdr.max_nits.clamp(250.0, 10_000.0);
    }

    match format {
        HdrFrameEncodeFormat::UltraHdrJpeg => {
            let sdr_base = hdr.to_srgb_rgba8(op, 0.0)?;
            let eff_quality = if quality == 0 { 95 } else { quality.clamp(1, 100) };
            super::ultrahdr_encode::encode_ultrahdr_jpeg(&hdr, &sdr_base, eff_quality, None, false)
        }
        HdrFrameEncodeFormat::OpenExr => encode_openexr_rgba16f(&hdr),
        HdrFrameEncodeFormat::SdrPng => {
            let sdr_base = hdr.to_srgb_rgba8(op, 0.0)?;
            encode_clean_png(
                &sdr_base.rgba,
                sdr_base.width,
                sdr_base.height,
                ExportColorSpace::Srgb,
            )
        }
    }
}

fn encode_openexr_rgba16f(hdr: &HdrLinearImage) -> MiaoResult<Vec<u8>> {
    let w = hdr.width as usize;
    let h = hdr.height as usize;
    let pixels = &hdr.rgba16f;

    let layer = Layer::new(
        (w, h),
        LayerAttributes::named("rgba"),
        Encoding {
            compression: Compression::ZIP16,
            blocks: Blocks::ScanLines,
            line_order: LineOrder::Increasing,
        },
        SpecificChannels::rgba(|pos: Vec2<usize>| {
            let idx = (pos.y() * w + pos.x()) * 4;
            let r = sanitize_f32_for_f16(f16::from_bits(pixels[idx]).to_f32());
            let g = sanitize_f32_for_f16(f16::from_bits(pixels[idx + 1]).to_f32());
            let b = sanitize_f32_for_f16(f16::from_bits(pixels[idx + 2]).to_f32());
            let a_raw = f16::from_bits(pixels[idx + 3]).to_f32();
            let a = if a_raw.is_finite() { a_raw.clamp(0.0, 1.0) } else { 1.0 };
            (
                f16::from_f32(r),
                f16::from_f32(g),
                f16::from_f32(b),
                f16::from_f32(a),
            )
        }),
    );

    let mut buf = Cursor::new(Vec::new());
    Image::from_layer(layer)
        .write()
        .to_buffered(&mut buf)
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 编码失败: {e}")))?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::decode;
    use crate::media::format::ImageFormat;
    use crate::media::hdr::exr::{decode_exr, probe_exr_metadata};
    use crate::media::hdr::png3::probe_png_hdr;
    use crate::media::hdr::ultrahdr::{decode_ultrahdr_linear, probe_ultrahdr};

    fn make_synthetic_800nit_pattern(w: u32, h: u32) -> Vec<u16> {
        let mut out = Vec::with_capacity((w as usize) * (h as usize) * 4);
        let mid = f16::from_f32(0.5).to_bits();
        let peak = f16::from_f32(4.0).to_bits(); // 4.0 * 203 ≈ 812 nits
        let one = f16::from_f32(1.0).to_bits();
        for _y in 0..h {
            for x in 0..w {
                let v = if x < w / 2 { mid } else { peak };
                out.extend_from_slice(&[v, v, v, one]);
            }
        }
        out
    }

    #[test]
    fn format_parse_maps_aliases_and_defaults_to_ultrahdr() {
        assert_eq!(HdrFrameEncodeFormat::parse("exr"), HdrFrameEncodeFormat::OpenExr);
        assert_eq!(HdrFrameEncodeFormat::parse(" OpenEXR "), HdrFrameEncodeFormat::OpenExr);
        assert_eq!(HdrFrameEncodeFormat::parse("png"), HdrFrameEncodeFormat::SdrPng);
        assert_eq!(HdrFrameEncodeFormat::parse("sdr"), HdrFrameEncodeFormat::SdrPng);
        assert_eq!(HdrFrameEncodeFormat::parse("SDR_PNG"), HdrFrameEncodeFormat::SdrPng);
        assert_eq!(HdrFrameEncodeFormat::parse("ultrahdr"), HdrFrameEncodeFormat::UltraHdrJpeg);
        assert_eq!(HdrFrameEncodeFormat::parse("jpg"), HdrFrameEncodeFormat::UltraHdrJpeg);
        assert_eq!(HdrFrameEncodeFormat::parse(""), HdrFrameEncodeFormat::UltraHdrJpeg);
    }

    #[test]
    fn ultrahdr_roundtrip_preserves_gainmap_and_reconstructs_peak_above_500_nits() {
        let (w, h) = (32u32, 32u32);
        let rgba16f = make_synthetic_800nit_pattern(w, h);
        let bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::UltraHdrJpeg,
            0, // default 95
            0.0,
            0, // Auto -> Bt2390
        )
        .expect("UltraHDR JPEG 编码应成功");

        let meta = probe_ultrahdr(&bytes).expect("probe_ultrahdr 应识别为 UltraHDR");
        assert_eq!(meta.kind, HdrKind::GainMap);

        let decoded = decode_ultrahdr_linear(&bytes, 1.0)
            .expect("decode_ultrahdr_linear 不应报错")
            .expect("应成功解码为线性 UltraHDR 图像");
        assert_eq!((decoded.width, decoded.height), (w, h));

        let peak_r = decoded
            .rgba16f
            .chunks_exact(4)
            .map(|px| f16::from_bits(px[0]).to_f32())
            .fold(0.0_f32, f32::max);
        assert!(
            peak_r > 2.5,
            "UltraHDR 800-nit (4.0x) 测试图往返后线性峰值应 > 2.5 (>500 nits)，实际 {peak_r}"
        );
    }

    #[test]
    fn openexr_roundtrip_preserves_linear_4x_and_sanitizes_non_finite() {
        let (w, h) = (16u32, 16u32);
        let mut rgba16f = make_synthetic_800nit_pattern(w, h);
        // 在 (0, 0) 注入 NaN/Inf 测试清洗逻辑
        rgba16f[0] = f16::NAN.to_bits();
        rgba16f[1] = f16::INFINITY.to_bits();
        rgba16f[2] = f16::NEG_INFINITY.to_bits();
        rgba16f[3] = f16::NAN.to_bits();

        let bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::OpenExr,
            95,
            0.0,
            0,
        )
        .expect("OpenEXR 编码应成功");

        let meta = probe_exr_metadata(&bytes).expect("probe_exr_metadata 应识别为 EXR");
        assert_eq!(meta.kind, HdrKind::SceneLinear);
        assert_eq!(meta.bit_depth, 16);

        let decoded = decode_exr(&bytes).expect("decode_exr 应成功解码");
        assert_eq!((decoded.width, decoded.height), (w, h));

        // 校验 (0, 0) 非有限值已清洗为 RGB=0.0, A=1.0
        for ch in 0..3 {
            let v = f16::from_bits(decoded.rgba16f[ch]).to_f32();
            assert_eq!(v, 0.0, "NaN/Inf RGB 通道 {ch} 应被清洗为 0.0，实际 {v}");
        }
        let a0 = f16::from_bits(decoded.rgba16f[3]).to_f32();
        assert!((a0 - 1.0).abs() < 1e-3, "NaN Alpha 应默认为 1.0，实际 {a0}");

        // 校验右半区 4.0x 线性值无损保留（容差 0.05）
        let right_idx = ((8 * w + 12) * 4) as usize;
        for ch in 0..3 {
            let v = f16::from_bits(decoded.rgba16f[right_idx + ch]).to_f32();
            assert!(
                (v - 4.0).abs() < 0.05,
                "OpenEXR 线性值 4.0x 通道 {ch} 应保留在 ±0.05 内，实际 {v}"
            );
        }
    }

    #[test]
    fn sdr_png_roundtrip_produces_valid_srgb_png_matching_dims() {
        let (w, h) = (24u32, 18u32);
        let rgba16f = make_synthetic_800nit_pattern(w, h);
        let bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::SdrPng,
            95,
            0.0,
            1, // AgX
        )
        .expect("SDR PNG 编码应成功");

        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "应具备合法 PNG 文件头签名");
        assert!(probe_png_hdr(&bytes).is_none(), "SDR PNG 不应携带 HDR 标记块");

        let decoded = decode::decode(ImageFormat::Png, &bytes).expect("PNG 解码应成功");
        assert_eq!((decoded.width, decoded.height), (w, h));
    }

    #[test]
    fn exposure_ev_scales_openexr_and_invalid_inputs_return_error() {
        let (w, h) = (8u32, 8u32);
        let one = f16::from_f32(1.0).to_bits();
        let rgba16f = [one, one, one, one].repeat((w * h) as usize);

        let bytes = encode_hdr_frame_bytes(
            &rgba16f,
            w,
            h,
            1000.0,
            HdrFrameEncodeFormat::OpenExr,
            95,
            1.0, // +1 EV => 2.0x
            0,
        )
        .expect("+1 EV OpenEXR 编码应成功");
        let decoded = decode_exr(&bytes).unwrap();
        let r0 = f16::from_bits(decoded.rgba16f[0]).to_f32();
        assert!((r0 - 2.0).abs() < 0.05, "+1 EV 应将 1.0 缩放为 2.0，实际 {r0}");

        // 零尺寸与缓冲区长度不足应返回错误
        assert!(encode_hdr_frame_bytes(&rgba16f, 0, 8, 1000.0, HdrFrameEncodeFormat::SdrPng, 95, 0.0, 0).is_err());
        assert!(encode_hdr_frame_bytes(&rgba16f[..16], 8, 8, 1000.0, HdrFrameEncodeFormat::SdrPng, 95, 0.0, 0).is_err());
    }
}
