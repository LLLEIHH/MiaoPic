//! 内置 DirectDraw Surface (`.dds`) 与 Truevision TGA (`.tga`) 解码器。
//!
//! - DDS：原生直解 DX10 `R16G16B16A16_FLOAT` 线性 HDR 与未压缩 RGBA8/BGRA8/RGB8，
//!   同时对 BC1–BC7 / DXT1/3/5 等块压缩纹理无缝回退至 `image` crate (`dds` feature)；
//! - TGA：由 `image` crate (`tga` feature) 原生解码未压缩/RLE/灰度/透明通道 TGA。

use std::io::Cursor;

use half::f16;
use image::ImageDecoder;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{
    validate_decode_dims, DecodedImage, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};

use super::math::sanitize_f32_for_f16;
use super::{HdrKind, HdrLinearImage, HdrMetadata, LinearColorSpace, ToneMapOperator};

fn dds_tga_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIM);
    limits.max_image_height = Some(MAX_DECODE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES as u64);
    limits
}

const DDS_MAGIC: &[u8; 4] = b"DDS ";
const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: u32 = 29;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;

#[inline]
fn le_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

/// 快速探测 DDS 头部尺寸（仅读取前 20 字节，零解码）。
pub fn probe_dds_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 20 || !bytes.starts_with(DDS_MAGIC) || le_u32(bytes, 4) != 124 {
        return None;
    }
    let h = le_u32(bytes, 12);
    let w = le_u32(bytes, 16);
    (w > 0 && h > 0).then_some((w, h))
}

/// 探测 DX10 `R16G16B16A16_FLOAT` HDR DDS 元信息。
pub fn probe_dds_hdr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    if bytes.len() < 148 || !bytes.starts_with(DDS_MAGIC) || le_u32(bytes, 4) != 124 {
        return None;
    }
    let pf_flags = le_u32(bytes, 80);
    if (pf_flags & 0x4) != 0 && &bytes[84..88] == b"DX10" && le_u32(bytes, 128) == DXGI_FORMAT_R16G16B16A16_FLOAT {
        return Some(HdrMetadata {
            kind: HdrKind::SceneLinear,
            bit_depth: 16,
            profile_label: "DDS DX10 (RGBA16F Linear)".to_string(),
            max_nits: 1000.0,
        });
    }
    None
}

/// 解码 DX10 `R16G16B16A16_FLOAT` HDR DDS 为线性 scRGB `RGBA16F`；普通 SDR DDS 返回 `Ok(None)`。
pub fn decode_dds_hdr(bytes: &[u8]) -> MiaoResult<Option<HdrLinearImage>> {
    if probe_dds_hdr_metadata(bytes).is_none() {
        return Ok(None);
    }
    let height = le_u32(bytes, 12);
    let width = le_u32(bytes, 16);
    let pixel_count = validate_decode_dims(width, height, "DDS")?;
    let need_bytes = pixel_count
        .checked_mul(8)
        .ok_or_else(|| MiaoError::DecodeFailed("DDS RGBA16F 缓冲溢出".into()))?;
    let src = bytes
        .get(148..148 + need_bytes)
        .ok_or_else(|| MiaoError::DecodeFailed("DDS DX10 RGBA16F 数据截断".into()))?;

    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut rgba16f = Vec::with_capacity(pixel_count * 4);
    for px in src.chunks_exact(8) {
        for c in 0..3 {
            let bits = u16::from_le_bytes([px[c * 2], px[c * 2 + 1]]);
            let v = f16::from_bits(bits);
            let safe = if v.is_finite() {
                bits
            } else {
                f16::from_f32(sanitize_f32_for_f16(v.to_f32())).to_bits()
            };
            rgba16f.push(safe);
        }
        let a_bits = u16::from_le_bytes([px[6], px[7]]);
        let a = f16::from_bits(a_bits);
        let safe_a = if a.is_finite() { a_bits } else { one_f16 };
        rgba16f.push(safe_a);
    }
    Ok(Some(HdrLinearImage {
        width,
        height,
        kind: HdrKind::SceneLinear,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: 16,
        max_nits: 1000.0,
        profile_label: "DDS DX10 (RGBA16F Linear)".to_string(),
    }))
}

/// 解码任意 DDS（含 DX10 RGBA16F HDR、未压缩 RGBA8/BGRA8/RGB8 以及 BC1–BC7/DXT 块压缩）为 sRGB `RGBA8`。
pub fn decode_dds_srgb8(bytes: &[u8], hdr_op: ToneMapOperator) -> MiaoResult<DecodedImage> {
    if let Some(hdr_img) = decode_dds_hdr(bytes)? {
        return hdr_img.to_srgb_rgba8(hdr_op, 0.0);
    }
    // 快路径：未压缩 RGBA8 / BGRA8 / RGB8（含 DX10 封装）
    if let Some(img) = try_decode_uncompressed_dds(bytes)? {
        return Ok(img);
    }
    // 块压缩（DXT1/DXT3/DXT5/BC4/BC5/BC7 等）交由 image crate dds 解码器
    let mut dec = image::codecs::dds::DdsDecoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("DDS 头部解析失败: {e}")))?;
    let (w, h) = dec.dimensions();
    validate_decode_dims(w, h, "DDS")?;
    dec.set_limits(dds_tga_decode_limits())
        .map_err(|e| MiaoError::DecodeFailed(format!("DDS 解码限额超限: {e}")))?;
    let dyn_img = image::DynamicImage::from_decoder(dec)
        .map_err(|e| MiaoError::DecodeFailed(format!("DDS 像素解码失败: {e}")))?;
    let rgba = dyn_img.into_rgba8();
    let has_alpha = rgba.as_raw().chunks_exact(4).any(|p| p[3] < 255);
    DecodedImage::new_with_alpha(w, h, rgba.into_raw(), has_alpha)
}

fn try_decode_uncompressed_dds(bytes: &[u8]) -> MiaoResult<Option<DecodedImage>> {
    if bytes.len() < 128 || !bytes.starts_with(DDS_MAGIC) || le_u32(bytes, 4) != 124 {
        return Ok(None);
    }
    let height = le_u32(bytes, 12);
    let width = le_u32(bytes, 16);
    let pf_flags = le_u32(bytes, 80);

    let (data_off, kind, alpha_channel_valid) = if (pf_flags & 0x4) != 0 && &bytes[84..88] == b"DX10" {
        if bytes.len() < 148 {
            return Ok(None);
        }
        match le_u32(bytes, 128) {
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => (148usize, 0u8, true),
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => (148usize, 1u8, true),
            _ => return Ok(None),
        }
    } else if (pf_flags & 0x40) != 0 {
        let bit_count = le_u32(bytes, 88);
        let r_mask = le_u32(bytes, 92);
        // DDPF_ALPHAPIXELS (0x1)：未置位时 32-bit 属 X8R8G8B8 / X8B8G8R8，第 4 字节为未定义填充位而非 Alpha
        let has_alpha_flag = (pf_flags & 0x1) != 0;
        match bit_count {
            32 if r_mask == 0x0000_00FF => (128usize, 0u8, has_alpha_flag),
            32 => (128usize, 1u8, has_alpha_flag),
            24 if r_mask == 0x0000_00FF => (128usize, 3u8, false),
            24 => (128usize, 2u8, false),
            _ => return Ok(None),
        }
    } else {
        return Ok(None);
    };

    let pixels = validate_decode_dims(width, height, "DDS")?;
    let src = bytes.get(data_off..).ok_or_else(|| MiaoError::DecodeFailed("DDS 数据区截断".into()))?;
    let (rgba, has_alpha) = match kind {
        0 => {
            let need = pixels * 4;
            if src.len() < need {
                return Err(MiaoError::DecodeFailed("DDS RGBA8 数据截断".into()));
            }
            let mut raw = src[..need].to_vec();
            let alpha = if alpha_channel_valid {
                raw.chunks_exact(4).any(|p| p[3] < 255)
            } else {
                for px in raw.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                false
            };
            (raw, alpha)
        }
        1 => {
            let need = pixels * 4;
            if src.len() < need {
                return Err(MiaoError::DecodeFailed("DDS BGRA8 数据截断".into()));
            }
            let mut out = Vec::with_capacity(need);
            let mut alpha = false;
            for px in src[..need].chunks_exact(4) {
                let a = if alpha_channel_valid {
                    if px[3] < 255 {
                        alpha = true;
                    }
                    px[3]
                } else {
                    255
                };
                out.extend_from_slice(&[px[2], px[1], px[0], a]);
            }
            (out, alpha)
        }
        3 => {
            let need = pixels * 3;
            if src.len() < need {
                return Err(MiaoError::DecodeFailed("DDS RGB8 数据截断".into()));
            }
            let mut out = Vec::with_capacity(pixels * 4);
            for px in src[..need].chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            (out, false)
        }
        _ => {
            let need = pixels * 3;
            if src.len() < need {
                return Err(MiaoError::DecodeFailed("DDS BGR8 数据截断".into()));
            }
            let mut out = Vec::with_capacity(pixels * 4);
            for px in src[..need].chunks_exact(3) {
                out.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            (out, false)
        }
    };
    Ok(Some(DecodedImage::new_with_alpha(width, height, rgba, has_alpha)?))
}

/// 快速探测 TGA 头部尺寸。
pub fn probe_tga_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 18 {
        return None;
    }
    let w = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    let h = u32::from(u16::from_le_bytes([bytes[14], bytes[15]]));
    (w > 0 && h > 0).then_some((w, h))
}

/// 解码 TGA（未压缩/RLE/调色板/灰度/Alpha）为 sRGB `RGBA8`。
pub fn decode_tga_srgb8(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    let mut dec = image::codecs::tga::TgaDecoder::new(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("TGA 头部解析失败: {e}")))?;
    let (w, h) = dec.dimensions();
    validate_decode_dims(w, h, "TGA")?;
    dec.set_limits(dds_tga_decode_limits())
        .map_err(|e| MiaoError::DecodeFailed(format!("TGA 解码限额超限: {e}")))?;
    let dyn_img = image::DynamicImage::from_decoder(dec)
        .map_err(|e| MiaoError::DecodeFailed(format!("TGA 像素解码失败: {e}")))?;
    let rgba = dyn_img.into_rgba8();
    let has_alpha = rgba.as_raw().chunks_exact(4).any(|p| p[3] < 255);
    DecodedImage::new_with_alpha(w, h, rgba.into_raw(), has_alpha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use half::f16;

    #[test]
    fn decodes_dx10_rgba16f_hdr_dds_and_rle_tga_natively() {
        // 1) DX10 RGBA16F HDR DDS (2x2, R=3.0)
        let mut dds = Vec::with_capacity(148 + 32);
        dds.extend_from_slice(b"DDS ");
        let mut hdr = [0u8; 124];
        hdr[0..4].copy_from_slice(&124u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&0x1007u32.to_le_bytes());
        hdr[8..12].copy_from_slice(&2u32.to_le_bytes());
        hdr[12..16].copy_from_slice(&2u32.to_le_bytes());
        hdr[72..76].copy_from_slice(&32u32.to_le_bytes());
        hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes());
        hdr[80..84].copy_from_slice(b"DX10");
        dds.extend_from_slice(&hdr);
        let mut dx10 = [0u8; 20];
        dx10[0..4].copy_from_slice(&DXGI_FORMAT_R16G16B16A16_FLOAT.to_le_bytes());
        dx10[4..8].copy_from_slice(&3u32.to_le_bytes());
        dx10[12..16].copy_from_slice(&1u32.to_le_bytes());
        dds.extend_from_slice(&dx10);
        for _ in 0..4 {
            dds.extend_from_slice(&f16::from_f32(3.0).to_le_bytes());
            dds.extend_from_slice(&f16::from_f32(1.0).to_le_bytes());
            dds.extend_from_slice(&f16::from_f32(0.5).to_le_bytes());
            dds.extend_from_slice(&f16::from_f32(1.0).to_le_bytes());
        }

        assert_eq!(probe_dds_dimensions(&dds), Some((2, 2)));
        assert!(probe_dds_hdr_metadata(&dds).is_some());
        let hdr_img = decode_dds_hdr(&dds).unwrap().unwrap();
        assert_eq!((hdr_img.width, hdr_img.height), (2, 2));
        assert!((f16::from_bits(hdr_img.rgba16f[0]).to_f32() - 3.0).abs() < 0.01);

        // 2) RLE 32-bit BGRA TGA (2x2)
        let mut tga = vec![0u8; 18];
        tga[2] = 10; // RLE true-color
        tga[12..14].copy_from_slice(&2u16.to_le_bytes());
        tga[14..16].copy_from_slice(&2u16.to_le_bytes());
        tga[16] = 32;
        tga[17] = 0x28;
        tga.push(0x80 | 3); // 4 pixels run
        tga.extend_from_slice(&[200, 100, 50, 255]); // B, G, R, A
        assert_eq!(probe_tga_dimensions(&tga), Some((2, 2)));
        let img = decode_tga_srgb8(&tga).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.rgba[0..4], &[50, 100, 200, 255]);
    }

    #[test]
    fn decode_dds_hdr_sanitizes_nan_and_inf_half_floats() {
        let mut dds = Vec::with_capacity(148 + 8);
        dds.extend_from_slice(b"DDS ");
        let mut hdr = [0u8; 124];
        hdr[0..4].copy_from_slice(&124u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&0x1007u32.to_le_bytes());
        hdr[8..12].copy_from_slice(&1u32.to_le_bytes());
        hdr[12..16].copy_from_slice(&1u32.to_le_bytes());
        hdr[72..76].copy_from_slice(&32u32.to_le_bytes());
        hdr[76..80].copy_from_slice(&0x4u32.to_le_bytes());
        hdr[80..84].copy_from_slice(b"DX10");
        dds.extend_from_slice(&hdr);
        let mut dx10 = [0u8; 20];
        dx10[0..4].copy_from_slice(&DXGI_FORMAT_R16G16B16A16_FLOAT.to_le_bytes());
        dx10[4..8].copy_from_slice(&3u32.to_le_bytes());
        dx10[12..16].copy_from_slice(&1u32.to_le_bytes());
        dds.extend_from_slice(&dx10);
        // R=NaN, G=+Inf, B=-Inf, A=NaN
        dds.extend_from_slice(&f16::NAN.to_le_bytes());
        dds.extend_from_slice(&f16::INFINITY.to_le_bytes());
        dds.extend_from_slice(&f16::NEG_INFINITY.to_le_bytes());
        dds.extend_from_slice(&f16::NAN.to_le_bytes());

        let hdr_img = decode_dds_hdr(&dds).unwrap().unwrap();
        for &bits in &hdr_img.rgba16f {
            assert!(f16::from_bits(bits).is_finite(), "输出不得残留 NaN/Inf: bits=0x{bits:04X}");
        }
        assert_eq!(f16::from_bits(hdr_img.rgba16f[0]).to_f32(), 0.0);
        assert_eq!(f16::from_bits(hdr_img.rgba16f[3]).to_f32(), 1.0);
    }
}
