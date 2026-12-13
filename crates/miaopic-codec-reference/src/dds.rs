//! DirectDraw Surface (`.dds`) 解码器：支持未压缩 RGBA8/BGRA8/RGB8 与 DX10 `R16G16B16A16_FLOAT` 线性 HDR。

use miaopic_codec_abi::{
    MiaoCodecColorSpace, MiaoCodecHdrKind, MiaoCodecPixelFormat, MiaoCodecProbeInfo,
    MiaoCodecStatus,
};

pub(crate) const DDS_MAGIC: &[u8; 4] = b"DDS ";
const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: u32 = 29;
const DXGI_FORMAT_B8G8R8A8_UNORM: u32 = 87;
const DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;

#[derive(Clone, Copy)]
enum DdsLayout {
    Rgba8 { has_alpha: bool },
    Bgra8 { has_alpha: bool },
    Bgr24,
    Rgb24,
    Rgba16F,
}

#[derive(Clone, Copy)]
struct DdsInfo {
    width: u32,
    height: u32,
    data_offset: usize,
    layout: DdsLayout,
}

fn le_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn parse_dds_header(bytes: &[u8]) -> Result<DdsInfo, MiaoCodecStatus> {
    if bytes.len() < 128 || !bytes.starts_with(DDS_MAGIC) || le_u32(bytes, 4) != 124 {
        return Err(MiaoCodecStatus::DecodeError);
    }
    let height = le_u32(bytes, 12);
    let width = le_u32(bytes, 16);
    if width == 0 || height == 0 {
        return Err(MiaoCodecStatus::DecodeError);
    }
    let pf_flags = le_u32(bytes, 80);
    let fourcc = &bytes[84..88];
    if (pf_flags & 0x4) != 0 && fourcc == b"DX10" {
        if bytes.len() < 148 {
            return Err(MiaoCodecStatus::DecodeError);
        }
        let layout = match le_u32(bytes, 128) {
            DXGI_FORMAT_R16G16B16A16_FLOAT => DdsLayout::Rgba16F,
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
                DdsLayout::Rgba8 { has_alpha: true }
            }
            DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
                DdsLayout::Bgra8 { has_alpha: true }
            }
            _ => return Err(MiaoCodecStatus::Unsupported),
        };
        return Ok(DdsInfo { width, height, data_offset: 148, layout });
    }
    if (pf_flags & 0x40) != 0 {
        let bit_count = le_u32(bytes, 88);
        let r_mask = le_u32(bytes, 92);
        let has_alpha = (pf_flags & 0x1) != 0; // DDPF_ALPHAPIXELS
        let layout = match bit_count {
            32 if r_mask == 0x0000_00FF => DdsLayout::Rgba8 { has_alpha },
            32 => DdsLayout::Bgra8 { has_alpha },
            24 if r_mask == 0x0000_00FF => DdsLayout::Rgb24,
            24 => DdsLayout::Bgr24,
            _ => return Err(MiaoCodecStatus::Unsupported),
        };
        return Ok(DdsInfo { width, height, data_offset: 128, layout });
    }
    Err(MiaoCodecStatus::Unsupported)
}

pub(crate) fn probe_dds(bytes: &[u8]) -> Result<MiaoCodecProbeInfo, MiaoCodecStatus> {
    let info = parse_dds_header(bytes)?;
    let (pixel_format, color_space, hdr_kind, bit_depth, bpp, max_nits, has_alpha) = match info.layout {
        DdsLayout::Rgba16F => (
            MiaoCodecPixelFormat::Rgba16F as u32,
            MiaoCodecColorSpace::LinearScRgb as u32,
            MiaoCodecHdrKind::SceneLinear as u32,
            16u8,
            8usize,
            1000.0f32,
            true,
        ),
        DdsLayout::Rgba8 { has_alpha } | DdsLayout::Bgra8 { has_alpha } => (
            MiaoCodecPixelFormat::Rgba8 as u32,
            MiaoCodecColorSpace::Srgb8 as u32,
            MiaoCodecHdrKind::None as u32,
            8u8,
            4usize,
            203.0f32,
            has_alpha,
        ),
        DdsLayout::Bgr24 | DdsLayout::Rgb24 => (
            MiaoCodecPixelFormat::Rgba8 as u32,
            MiaoCodecColorSpace::Srgb8 as u32,
            MiaoCodecHdrKind::None as u32,
            8u8,
            4usize,
            203.0f32,
            false,
        ),
    };
    let required_pixel_bytes = (info.width as usize)
        .checked_mul(info.height as usize)
        .and_then(|n| n.checked_mul(bpp))
        .ok_or(MiaoCodecStatus::DecodeError)?;
    Ok(MiaoCodecProbeInfo {
        width: info.width,
        height: info.height,
        natural_width: info.width,
        natural_height: info.height,
        pixel_format,
        color_space,
        hdr_kind,
        bit_depth,
        has_alpha: u8::from(has_alpha),
        _reserved: [0; 2],
        max_nits,
        required_pixel_bytes,
        required_icc_bytes: 0,
    })
}

pub(crate) fn decode_dds_into(bytes: &[u8], dst: &mut [u8]) -> Result<(), MiaoCodecStatus> {
    let info = parse_dds_header(bytes)?;
    let pixels = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or(MiaoCodecStatus::DecodeError)?;
    let src = bytes.get(info.data_offset..).ok_or(MiaoCodecStatus::DecodeError)?;
    match info.layout {
        DdsLayout::Rgba16F => {
            let need = pixels.checked_mul(8).ok_or(MiaoCodecStatus::DecodeError)?;
            if src.len() < need {
                return Err(MiaoCodecStatus::DecodeError);
            }
            if dst.len() < need {
                return Err(MiaoCodecStatus::BufferTooSmall);
            }
            dst[..need].copy_from_slice(&src[..need]);
        }
        DdsLayout::Rgba8 { has_alpha } => {
            let need = pixels.checked_mul(4).ok_or(MiaoCodecStatus::DecodeError)?;
            if src.len() < need {
                return Err(MiaoCodecStatus::DecodeError);
            }
            if dst.len() < need {
                return Err(MiaoCodecStatus::BufferTooSmall);
            }
            if has_alpha {
                dst[..need].copy_from_slice(&src[..need]);
            } else {
                for (s, d) in src[..need].chunks_exact(4).zip(dst[..need].chunks_exact_mut(4)) {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                    d[3] = 255;
                }
            }
        }
        DdsLayout::Bgra8 { has_alpha } => {
            let need = pixels.checked_mul(4).ok_or(MiaoCodecStatus::DecodeError)?;
            if src.len() < need {
                return Err(MiaoCodecStatus::DecodeError);
            }
            if dst.len() < need {
                return Err(MiaoCodecStatus::BufferTooSmall);
            }
            for (s, d) in src[..need].chunks_exact(4).zip(dst[..need].chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = if has_alpha { s[3] } else { 255 };
            }
        }
        DdsLayout::Rgb24 => {
            let src_need = pixels.checked_mul(3).ok_or(MiaoCodecStatus::DecodeError)?;
            let dst_need = pixels.checked_mul(4).ok_or(MiaoCodecStatus::DecodeError)?;
            if src.len() < src_need {
                return Err(MiaoCodecStatus::DecodeError);
            }
            if dst.len() < dst_need {
                return Err(MiaoCodecStatus::BufferTooSmall);
            }
            for (s, d) in src[..src_need].chunks_exact(3).zip(dst[..dst_need].chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        DdsLayout::Bgr24 => {
            let src_need = pixels.checked_mul(3).ok_or(MiaoCodecStatus::DecodeError)?;
            let dst_need = pixels.checked_mul(4).ok_or(MiaoCodecStatus::DecodeError)?;
            if src.len() < src_need {
                return Err(MiaoCodecStatus::DecodeError);
            }
            if dst.len() < dst_need {
                return Err(MiaoCodecStatus::BufferTooSmall);
            }
            for (s, d) in src[..src_need].chunks_exact(3).zip(dst[..dst_need].chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
    }
    Ok(())
}
