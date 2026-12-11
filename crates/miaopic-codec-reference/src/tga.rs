//! Truevision TGA 编解码器（支持未压缩与 RLE 压缩的 8/24/32-bit TGA）。

use miaopic_codec_abi::{
    MiaoCodecColorSpace, MiaoCodecHdrKind, MiaoCodecPixelFormat, MiaoCodecProbeInfo,
    MiaoCodecStatus,
};

#[derive(Clone, Copy)]
struct TgaHeader {
    id_len: usize,
    image_type: u8,
    width: u32,
    height: u32,
    bpp: u8,
    top_origin: bool,
    has_alpha: bool,
}

fn parse_tga_header(bytes: &[u8]) -> Result<TgaHeader, MiaoCodecStatus> {
    if bytes.len() < 18 {
        return Err(MiaoCodecStatus::DecodeError);
    }
    let id_len = usize::from(bytes[0]);
    let color_map_type = bytes[1];
    let image_type = bytes[2];
    if color_map_type != 0 || !matches!(image_type, 2 | 3 | 10 | 11) {
        return Err(MiaoCodecStatus::Unsupported);
    }
    let width = u32::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    let height = u32::from(u16::from_le_bytes([bytes[14], bytes[15]]));
    let bpp = bytes[16];
    let desc = bytes[17];
    if width == 0 || height == 0 || !matches!(bpp, 8 | 24 | 32) || bytes.len() < 18 + id_len {
        return Err(MiaoCodecStatus::DecodeError);
    }
    Ok(TgaHeader {
        id_len,
        image_type,
        width,
        height,
        bpp,
        top_origin: (desc & 0x20) != 0,
        has_alpha: bpp == 32,
    })
}

pub(crate) fn probe_tga(bytes: &[u8]) -> Result<MiaoCodecProbeInfo, MiaoCodecStatus> {
    let hdr = parse_tga_header(bytes)?;
    let required_pixel_bytes = (hdr.width as usize)
        .checked_mul(hdr.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(MiaoCodecStatus::DecodeError)?;
    Ok(MiaoCodecProbeInfo {
        width: hdr.width,
        height: hdr.height,
        natural_width: hdr.width,
        natural_height: hdr.height,
        pixel_format: MiaoCodecPixelFormat::Rgba8 as u32,
        color_space: MiaoCodecColorSpace::Srgb8 as u32,
        hdr_kind: MiaoCodecHdrKind::None as u32,
        bit_depth: 8,
        has_alpha: u8::from(hdr.has_alpha),
        _reserved: [0; 2],
        max_nits: 203.0,
        required_pixel_bytes,
        required_icc_bytes: 0,
    })
}

pub(crate) fn decode_tga_into(bytes: &[u8], dst: &mut [u8]) -> Result<(), MiaoCodecStatus> {
    let hdr = parse_tga_header(bytes)?;
    let (w, h) = (hdr.width as usize, hdr.height as usize);
    let total_px = w.checked_mul(h).ok_or(MiaoCodecStatus::DecodeError)?;
    let needed = total_px.checked_mul(4).ok_or(MiaoCodecStatus::DecodeError)?;
    if dst.len() < needed {
        return Err(MiaoCodecStatus::BufferTooSmall);
    }
    let bytes_per_src = usize::from(hdr.bpp / 8);
    let mut cursor = 18 + hdr.id_len;
    let is_rle = matches!(hdr.image_type, 10 | 11);

    let mut write_pixel = |px_idx: usize, sample: &[u8]| {
        let row = px_idx / w;
        let col = px_idx % w;
        let dst_row = if hdr.top_origin { row } else { h - 1 - row };
        let off = (dst_row * w + col) * 4;
        match sample.len() {
            1 => {
                let g = sample[0];
                dst[off..off + 4].copy_from_slice(&[g, g, g, 255]);
            }
            3 => dst[off..off + 4].copy_from_slice(&[sample[2], sample[1], sample[0], 255]),
            4 => dst[off..off + 4].copy_from_slice(&[sample[2], sample[1], sample[0], sample[3]]),
            _ => {}
        }
    };

    if !is_rle {
        let src_bytes = total_px.checked_mul(bytes_per_src).ok_or(MiaoCodecStatus::DecodeError)?;
        if bytes.len() < cursor + src_bytes {
            return Err(MiaoCodecStatus::DecodeError);
        }
        for i in 0..total_px {
            let s = &bytes[cursor + i * bytes_per_src..cursor + (i + 1) * bytes_per_src];
            write_pixel(i, s);
        }
        return Ok(());
    }

    let mut px_idx = 0usize;
    while px_idx < total_px {
        let header = *bytes.get(cursor).ok_or(MiaoCodecStatus::DecodeError)?;
        cursor += 1;
        let count = usize::from(header & 0x7F) + 1;
        if px_idx + count > total_px {
            return Err(MiaoCodecStatus::DecodeError);
        }
        if (header & 0x80) != 0 {
            if bytes.len() < cursor + bytes_per_src {
                return Err(MiaoCodecStatus::DecodeError);
            }
            let sample = &bytes[cursor..cursor + bytes_per_src];
            cursor += bytes_per_src;
            for _ in 0..count {
                write_pixel(px_idx, sample);
                px_idx += 1;
            }
        } else {
            let chunk_len = count * bytes_per_src;
            if bytes.len() < cursor + chunk_len {
                return Err(MiaoCodecStatus::DecodeError);
            }
            for _ in 0..count {
                write_pixel(px_idx, &bytes[cursor..cursor + bytes_per_src]);
                cursor += bytes_per_src;
                px_idx += 1;
            }
        }
    }
    Ok(())
}

pub(crate) fn encode_tga_into(
    rgba: &[u8],
    width: u32,
    height: u32,
    dst: &mut [u8],
) -> Result<usize, MiaoCodecStatus> {
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(MiaoCodecStatus::InvalidArg)?;
    let needed = 18usize + pixel_bytes;
    if rgba.len() < pixel_bytes || dst.len() < needed {
        return Err(MiaoCodecStatus::BufferTooSmall);
    }
    dst[..18].fill(0);
    dst[2] = 2;
    dst[12..14].copy_from_slice(&(width as u16).to_le_bytes());
    dst[14..16].copy_from_slice(&(height as u16).to_le_bytes());
    dst[16] = 32;
    dst[17] = 0x28;
    for (src_px, dst_px) in rgba[..pixel_bytes].chunks_exact(4).zip(dst[18..needed].chunks_exact_mut(4)) {
        dst_px[0] = src_px[2];
        dst_px[1] = src_px[1];
        dst_px[2] = src_px[0];
        dst_px[3] = src_px[3];
    }
    Ok(needed)
}
