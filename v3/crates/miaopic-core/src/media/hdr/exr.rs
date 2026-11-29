//! OpenEXR（`.exr`）纯 Rust Tier 1 解码器与头部探测器。
//!
//! 支持标准单部件扫描线 OpenEXR（`NO_COMPRESSION` / `RLE` / `ZIPS` / `ZIP`，`HALF` 16-bit
//! 浮点与 `FLOAT` 32-bit 浮点，支持 `chromaticities` 色度头自动矩阵转换至线性 Rec.709）。
//! 遇到分块（Tiled）、深像素（Deep）、多部件（Multi-part）或 PIZ/PXR24/B44/DWAA 压缩时，
//! 返回结构化错误，由 `Router` 自动无缝回退至 Tier 2 ImageMagick (`OpenEXR 3.5.4`)。

use std::io::Read;

use flate2::read::ZlibDecoder;
use half::f16;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, pack_rgba16f, Mat3, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

const EXR_MAGIC: [u8; 4] = [0x76, 0x2F, 0x31, 0x01];
const MAX_EXR_DIM: u32 = 32_768;

#[derive(Debug, Clone)]
struct ExrChannel {
    name: String,
    pixel_type: i32, // 0 = UINT, 1 = HALF, 2 = FLOAT
}

#[derive(Debug)]
struct ExrHeader {
    width: u32,
    height: u32,
    compression: u8,
    channels: Vec<ExrChannel>,
    chromaticities: Option<[f32; 8]>,
    is_tiled: bool,
    is_deep: bool,
    is_multipart: bool,
    data_offset: usize,
}

impl ExrHeader {
    fn max_bit_depth(&self) -> u8 {
        if self.channels.iter().any(|c| c.pixel_type == 2) {
            32
        } else {
            16
        }
    }
}

/// 快速探测 OpenEXR 元信息（仅解析头部，零像素解压）。
pub fn probe_exr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    let hdr = parse_header(bytes).ok()?;
    Some(HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: hdr.max_bit_depth(),
        profile_label: if hdr.chromaticities.is_some() {
            "Linear EXR (Custom Chromaticities)".to_string()
        } else {
            "Linear EXR (Rec.709)".to_string()
        },
        max_nits: 1000.0,
    })
}

/// 解码 OpenEXR 为线性 scRGB `RGBA16F`。
pub fn decode_exr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let hdr = parse_header(bytes)?;
    if hdr.is_tiled || hdr.is_deep || hdr.is_multipart {
        return Err(MiaoError::DecodeFailed(
            "OpenEXR 分块/多部件/深像素模式需交由 Tier 2 ImageMagick 解码".into(),
        ));
    }

    let lines_per_block: usize = match hdr.compression {
        0..=2 => 1,
        3 => 16,
        other => {
            return Err(MiaoError::DecodeFailed(format!(
                "OpenEXR 压缩模式 {other} 交由 Tier 2 ImageMagick 解码"
            )));
        }
    };

    let w = hdr.width as usize;
    let h = hdr.height as usize;
    let pixel_count = w
        .checked_mul(h)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 尺寸溢出".into()))?;
    if pixel_count == 0 || hdr.width > MAX_EXR_DIM || hdr.height > MAX_EXR_DIM {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 尺寸非法：{}×{}",
            hdr.width, hdr.height
        )));
    }

    let num_blocks = h.div_ceil(lines_per_block);
    let table_bytes = num_blocks
        .checked_mul(8)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 偏移表溢出".into()))?;
    if hdr.data_offset + table_bytes > bytes.len() {
        return Err(MiaoError::DecodeFailed("OpenEXR 偏移表截断".into()));
    }

    let mut offsets = Vec::with_capacity(num_blocks);
    for i in 0..num_blocks {
        let p = hdr.data_offset + i * 8;
        let off = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap()) as usize;
        offsets.push(off);
    }

    let (idx_r, idx_g, idx_b, idx_a, idx_y) = find_rgba_channels(&hdr.channels);
    if idx_r.is_none() && idx_y.is_none() {
        return Err(MiaoError::DecodeFailed("OpenEXR 缺少 RGB 或 Y 亮度通道".into()));
    }

    let bytes_per_pixel_line: usize = hdr
        .channels
        .iter()
        .map(|c| channel_bytes(c.pixel_type) * w)
        .sum();

    let mut rgba_f32 = vec![0.0f32; pixel_count * 4];
    for p in rgba_f32.chunks_exact_mut(4) {
        p[3] = 1.0;
    }

    for (block_idx, &off) in offsets.iter().enumerate() {
        if off + 8 > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块越界".into()));
        }
        let packed_size = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        let payload_start = off + 8;
        let payload_end = payload_start + packed_size;
        if payload_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块数据截断".into()));
        }

        let row_start = block_idx * lines_per_block;
        let block_rows = (h - row_start).min(lines_per_block);
        let raw_len = block_rows * bytes_per_pixel_line;
        let raw = decompress_block(hdr.compression, &bytes[payload_start..payload_end], raw_len)?;

        unpack_scanline_block(
            &raw,
            &hdr.channels,
            w,
            block_rows,
            row_start,
            (idx_r, idx_g, idx_b, idx_a, idx_y),
            &mut rgba_f32,
        );
    }

    let mat: Mat3 = match hdr.chromaticities {
        Some(c) => chromaticities_to_rec709_matrix(c),
        None => MAT3_IDENTITY,
    };
    if mat != MAT3_IDENTITY {
        for px in rgba_f32.chunks_exact_mut(4) {
            let mapped = mul_mat3(&mat, [px[0], px[1], px[2]]);
            px[0] = mapped[0];
            px[1] = mapped[1];
            px[2] = mapped[2];
        }
    }

    let profile_label = if hdr.chromaticities.is_some() {
        "Linear EXR (Custom Chromaticities)".to_string()
    } else {
        "Linear EXR (Rec.709)".to_string()
    };

    Ok(HdrLinearImage {
        width: hdr.width,
        height: hdr.height,
        kind: HdrKind::SceneLinear,
        rgba16f: pack_rgba16f(&rgba_f32),
        bit_depth: hdr.max_bit_depth(),
        max_nits: 1000.0,
        profile_label,
    })
}

fn channel_bytes(pixel_type: i32) -> usize {
    match pixel_type {
        1 => 2, // HALF
        _ => 4, // UINT / FLOAT
    }
}

type ChannelIndices = (
    Option<usize>,
    Option<usize>,
    Option<usize>,
    Option<usize>,
    Option<usize>,
);

fn find_rgba_channels(channels: &[ExrChannel]) -> ChannelIndices {
    let mut r = None;
    let mut g = None;
    let mut b = None;
    let mut a = None;
    let mut y = None;
    for (i, ch) in channels.iter().enumerate() {
        let tail = ch.name.rsplit('.').next().unwrap_or(&ch.name);
        match tail {
            "R" | "r" if r.is_none() => r = Some(i),
            "G" | "g" if g.is_none() => g = Some(i),
            "B" | "b" if b.is_none() => b = Some(i),
            "A" | "a" if a.is_none() => a = Some(i),
            "Y" | "y" if y.is_none() => y = Some(i),
            _ => {}
        }
    }
    (r, g, b, a, y)
}

fn unpack_scanline_block(
    raw: &[u8],
    channels: &[ExrChannel],
    w: usize,
    block_rows: usize,
    row_start: usize,
    indices: ChannelIndices,
    rgba_f32: &mut [f32],
) {
    let (idx_r, idx_g, idx_b, idx_a, idx_y) = indices;
    let mut cursor = 0usize;
    for r_local in 0..block_rows {
        let y = row_start + r_local;
        for (ch_idx, ch) in channels.iter().enumerate() {
            let bpp = channel_bytes(ch.pixel_type);
            let ch_len = bpp * w;
            if cursor + ch_len > raw.len() {
                return;
            }
            let slice = &raw[cursor..cursor + ch_len];
            cursor += ch_len;

            let target = if Some(ch_idx) == idx_r {
                Some(0)
            } else if Some(ch_idx) == idx_g {
                Some(1)
            } else if Some(ch_idx) == idx_b {
                Some(2)
            } else if Some(ch_idx) == idx_a {
                Some(3)
            } else if idx_r.is_none() && Some(ch_idx) == idx_y {
                Some(4) // luminance broadcast to RGB
            } else {
                None
            };

            let Some(slot) = target else { continue };
            let row_base = y * w * 4;
            for x in 0..w {
                let val = read_sample(slice, x, ch.pixel_type);
                let dst = row_base + x * 4;
                if slot == 4 {
                    rgba_f32[dst] = val;
                    rgba_f32[dst + 1] = val;
                    rgba_f32[dst + 2] = val;
                } else {
                    rgba_f32[dst + slot] = val;
                }
            }
        }
    }
}

#[inline]
fn read_sample(slice: &[u8], x: usize, pixel_type: i32) -> f32 {
    match pixel_type {
        1 => {
            let off = x * 2;
            let bits = u16::from_le_bytes([slice[off], slice[off + 1]]);
            f16::from_bits(bits).to_f32()
        }
        2 => {
            let off = x * 4;
            f32::from_le_bytes([slice[off], slice[off + 1], slice[off + 2], slice[off + 3]])
        }
        _ => {
            let off = x * 4;
            let u = u32::from_le_bytes([slice[off], slice[off + 1], slice[off + 2], slice[off + 3]]);
            u as f32 / u32::MAX as f32
        }
    }
}

fn decompress_block(compression: u8, input: &[u8], expected_len: usize) -> MiaoResult<Vec<u8>> {
    if compression == 0 || input.len() == expected_len {
        return Ok(input.to_vec());
    }
    match compression {
        1 => {
            let mut tmp = decompress_rle(input, expected_len)?;
            exr_predictor_and_reconstruct(&mut tmp);
            Ok(tmp)
        }
        2 | 3 => {
            let mut dec = ZlibDecoder::new(input);
            let mut tmp = Vec::with_capacity(expected_len);
            dec.read_to_end(&mut tmp)
                .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR ZIP 解压失败: {e}")))?;
            exr_predictor_and_reconstruct(&mut tmp);
            Ok(tmp)
        }
        other => Err(MiaoError::DecodeFailed(format!(
            "不支持的 OpenEXR 压缩方式 {other}"
        ))),
    }
}

fn decompress_rle(input: &[u8], expected_len: usize) -> MiaoResult<Vec<u8>> {
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < input.len() && out.len() < expected_len {
        let count = input[i] as i8;
        i += 1;
        if count < 0 {
            let n = (-i32::from(count)) as usize;
            if i + n > input.len() {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 字面段越界".into()));
            }
            out.extend_from_slice(&input[i..i + n]);
            i += n;
        } else {
            let n = (count as usize) + 1;
            if i >= input.len() {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 重复段越界".into()));
            }
            let b = input[i];
            i += 1;
            out.resize((out.len() + n).min(expected_len), b);
        }
    }
    Ok(out)
}

/// OpenEXR ZIP/RLE 标准差分逆预测 + 字节反交错。
fn exr_predictor_and_reconstruct(buf: &mut [u8]) {
    if buf.len() >= 2 {
        for i in 1..buf.len() {
            let d = (i32::from(buf[i - 1]) + i32::from(buf[i]) - 128) & 0xFF;
            buf[i] = d as u8;
        }
    }
    let half_len = buf.len().div_ceil(2);
    let mut out = vec![0u8; buf.len()];
    let mut t1 = 0usize;
    let mut t2 = half_len;
    let mut s = 0usize;
    while s < buf.len() {
        if t1 < half_len {
            out[s] = buf[t1];
            t1 += 1;
            s += 1;
        }
        if s < buf.len() && t2 < buf.len() {
            out[s] = buf[t2];
            t2 += 1;
            s += 1;
        }
    }
    buf.copy_from_slice(&out);
}

fn parse_header(bytes: &[u8]) -> MiaoResult<ExrHeader> {
    if bytes.len() < 8 || bytes[0..4] != EXR_MAGIC {
        return Err(MiaoError::DecodeFailed("不是合法的 OpenEXR 文件".into()));
    }
    let flags = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let is_tiled = (flags & 0x0200) != 0;
    let is_deep = (flags & 0x0800) != 0;
    let is_multipart = (flags & 0x1000) != 0;

    let mut pos = 8usize;
    let mut channels = Vec::new();
    let mut compression = 0u8;
    let mut data_window: Option<(i32, i32, i32, i32)> = None;
    let mut chromaticities: Option<[f32; 8]> = None;

    while pos < bytes.len() {
        if bytes[pos] == 0 {
            pos += 1;
            break;
        }
        let name = read_cstr(bytes, &mut pos)?;
        let _attr_type = read_cstr(bytes, &mut pos)?;
        if pos + 4 > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 属性长度截断".into()));
        }
        let size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + size > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 属性载荷截断".into()));
        }
        let val = &bytes[pos..pos + size];
        pos += size;

        match name.as_str() {
            "channels" => channels = parse_chlist(val)?,
            "compression" if !val.is_empty() => compression = val[0],
            "dataWindow" if val.len() >= 16 => {
                let x_min = i32::from_le_bytes(val[0..4].try_into().unwrap());
                let y_min = i32::from_le_bytes(val[4..8].try_into().unwrap());
                let x_max = i32::from_le_bytes(val[8..12].try_into().unwrap());
                let y_max = i32::from_le_bytes(val[12..16].try_into().unwrap());
                data_window = Some((x_min, y_min, x_max, y_max));
            }
            "chromaticities" if val.len() >= 32 => {
                let mut c = [0.0f32; 8];
                for (i, slot) in c.iter_mut().enumerate() {
                    let o = i * 4;
                    *slot = f32::from_le_bytes(val[o..o + 4].try_into().unwrap());
                }
                chromaticities = Some(c);
            }
            _ => {}
        }
    }

    let (x_min, y_min, x_max, y_max) =
        data_window.ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 缺少 dataWindow".into()))?;
    if x_max < x_min || y_max < y_min {
        return Err(MiaoError::DecodeFailed("OpenEXR dataWindow 非法".into()));
    }
    let width = (i64::from(x_max) - i64::from(x_min) + 1) as u32;
    let height = (i64::from(y_max) - i64::from(y_min) + 1) as u32;

    Ok(ExrHeader {
        width,
        height,
        compression,
        channels,
        chromaticities,
        is_tiled,
        is_deep,
        is_multipart,
        data_offset: pos,
    })
}

fn parse_chlist(val: &[u8]) -> MiaoResult<Vec<ExrChannel>> {
    let mut pos = 0usize;
    let mut out = Vec::new();
    while pos < val.len() && val[pos] != 0 {
        let name = read_cstr(val, &mut pos)?;
        if pos + 16 > val.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR chlist 截断".into()));
        }
        let pixel_type = i32::from_le_bytes(val[pos..pos + 4].try_into().unwrap());
        pos += 16; // pixel_type(4) + pLinear(1) + reserved(3) + xSampling(4) + ySampling(4)
        out.push(ExrChannel { name, pixel_type });
    }
    Ok(out)
}

fn read_cstr(bytes: &[u8], pos: &mut usize) -> MiaoResult<String> {
    let start = *pos;
    while *pos < bytes.len() && bytes[*pos] != 0 {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return Err(MiaoError::DecodeFailed("OpenEXR 字符串缺少 NUL 终止符".into()));
    }
    let s = String::from_utf8_lossy(&bytes[start..*pos]).into_owned();
    *pos += 1;
    Ok(s)
}
