//! OpenEXR（`.exr`）纯 Rust 完整解码器（快路径直解 NO_COMPRESSION/RLE/ZIPS/ZIP 扫描线，
//! 分块 Tiled / 多部件 Multi-part / PIZ / PXR24 / B44 / B44A 等自动交由纯 Rust `exr` crate 解码）。

use std::io::{Cursor, Read};

use flate2::read::ZlibDecoder;
use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, sanitize_f32_for_f16, Mat3, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

const EXR_MAGIC: [u8; 4] = [0x76, 0x2F, 0x31, 0x01];
const MAX_EXR_CHANNELS: usize = crate::media::decode::MAX_DECODE_CHANNELS;
const MAX_EXR_BLOCK_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct ExrChannel {
    name: String,
    pixel_type: i32, // 0 = UINT, 1 = HALF, 2 = FLOAT
    x_sampling: i32,
    y_sampling: i32,
}

#[derive(Debug)]
struct ExrHeader {
    width: u32,
    height: u32,
    y_min: i32,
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
        if self.channels.iter().any(|c| c.pixel_type == 2) { 32 } else { 16 }
    }

    fn profile_label(&self) -> String {
        if self.chromaticities.is_some() {
            "Linear EXR (Custom Chromaticities)".to_string()
        } else {
            "Linear EXR (Rec.709)".to_string()
        }
    }
}

#[inline]
fn rd_le_i32(b: &[u8]) -> i32 {
    i32::from_le_bytes(b[..4].try_into().unwrap())
}

#[inline]
fn rd_le_u32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

/// 快速探测 OpenEXR 元信息（仅解析头部，零像素解压）。
pub fn probe_exr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    let hdr = parse_header(bytes).ok()?;
    Some(HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: hdr.max_bit_depth(),
        profile_label: hdr.profile_label(),
        max_nits: 1000.0,
    })
}

/// 解码 OpenEXR 为线性 scRGB `RGBA16F`（支持所有扫描线/分块/多部件与 PIZ/PXR24/B44 压缩）。
pub fn decode_exr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    let hdr = match parse_header(bytes) {
        Ok(h) => h,
        Err(_) => return decode_exr_via_exrs(bytes),
    };
    if hdr.channels.iter().any(|c| c.x_sampling != 1 || c.y_sampling != 1) {
        return Err(MiaoError::DecodeFailed("OpenEXR 色度子采样通道暂不支持".into()));
    }
    if hdr.is_deep {
        return Err(MiaoError::DecodeFailed("OpenEXR 深像素（Deep Data）暂不支持".into()));
    }
    if hdr.is_tiled || hdr.is_multipart || hdr.compression > 3 {
        return decode_exr_via_exrs(bytes);
    }
    let lines_per_block: usize = match hdr.compression {
        0..=2 => 1,
        3 => 16,
        _ => return decode_exr_via_exrs(bytes),
    };

    let pixel_count = crate::media::decode::validate_decode_dims(hdr.width, hdr.height, "OpenEXR")?;
    let (w, h) = (hdr.width as usize, hdr.height as usize);
    if hdr.channels.len() > MAX_EXR_CHANNELS {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 通道数超限：{}（上限 {MAX_EXR_CHANNELS}）",
            hdr.channels.len()
        )));
    }
    let indices = find_rgba_channels(&hdr.channels);
    if indices.0.is_none() && indices.4.is_none() {
        return Err(MiaoError::DecodeFailed("OpenEXR 缺少 RGB 或 Y 亮度通道".into()));
    }

    let num_blocks = h.div_ceil(lines_per_block);
    let table_end = num_blocks
        .checked_mul(8)
        .and_then(|n| hdr.data_offset.checked_add(n))
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 偏移表溢出".into()))?;
    if table_end > bytes.len() {
        return Err(MiaoError::DecodeFailed("OpenEXR 偏移表截断".into()));
    }

    let bytes_per_pixel_line = hdr
        .channels
        .iter()
        .try_fold(0usize, |acc, c| acc.checked_add(channel_bytes(c.pixel_type).checked_mul(w)?))
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线字节数溢出".into()))?;

    // 按 chunk 头中的真实 y 坐标映射到目标槽位（同时支持 INCREASING_Y / DECREASING_Y / RANDOM_Y）
    let mut blocks_by_slot: Vec<Option<(usize, usize, usize, usize)>> = vec![None; num_blocks];
    for i in 0..num_blocks {
        let p = hdr.data_offset + i * 8;
        let off = usize::try_from(u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap()))
            .map_err(|_| MiaoError::DecodeFailed("OpenEXR 块偏移溢出".into()))?;
        let payload_start = off
            .checked_add(8)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块偏移溢出".into()))?;
        if payload_start > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块越界".into()));
        }
        let chunk_y = rd_le_i32(&bytes[off..]);
        let packed_size = rd_le_u32(&bytes[off + 4..]) as usize;
        let payload_end = payload_start
            .checked_add(packed_size)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块长度溢出".into()))?;
        if payload_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块数据截断".into()));
        }
        let rel_y = i64::from(chunk_y) - i64::from(hdr.y_min);
        if rel_y < 0 || rel_y >= h as i64 {
            return Err(MiaoError::DecodeFailed(format!("OpenEXR 扫描线块 y 坐标越界: {chunk_y}")));
        }
        let row_start = rel_y as usize;
        if row_start % lines_per_block != 0 {
            return Err(MiaoError::DecodeFailed(format!("OpenEXR 扫描线块 y 未按块高对齐: {row_start}")));
        }
        let slot = row_start / lines_per_block;
        if slot >= num_blocks || blocks_by_slot[slot].is_some() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块槽位越界或重复".into()));
        }
        let block_rows = (h - row_start).min(lines_per_block);
        let raw_len = block_rows
            .checked_mul(bytes_per_pixel_line)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 块解压尺寸溢出".into()))?;
        if raw_len > MAX_EXR_BLOCK_BYTES {
            return Err(MiaoError::DecodeFailed(format!("OpenEXR 单块解压尺寸超限：{raw_len}")));
        }
        blocks_by_slot[slot] = Some((payload_start, payload_end, block_rows, raw_len));
    }

    let blocks: Vec<(usize, usize, usize, usize)> = blocks_by_slot
        .into_iter()
        .map(|s| s.ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块表缺失条目".into())))
        .collect::<MiaoResult<Vec<_>>>()?;

    let mat = hdr.chromaticities.map(chromaticities_to_rec709_matrix).unwrap_or(MAT3_IDENTITY);
    let mat_opt = (mat != MAT3_IDENTITY).then_some(&mat);
    let one_f16 = f16::from_f32(1.0).to_bits();
    let total_u16 = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 缓冲尺寸溢出".into()))?;
    let mut rgba16f = vec![0u16; total_u16];

    rgba16f
        .par_chunks_mut(lines_per_block * w * 4)
        .zip(blocks.par_iter())
        .try_for_each(|(dst_block, &(payload_start, payload_end, block_rows, raw_len))| {
            let raw = decompress_block(hdr.compression, &bytes[payload_start..payload_end], raw_len)?;
            unpack_scanline_block_to_f16(
                &raw,
                &hdr.channels,
                w,
                block_rows,
                indices,
                mat_opt,
                one_f16,
                dst_block,
            );
            Ok::<(), MiaoError>(())
        })?;

    Ok(HdrLinearImage {
        width: hdr.width,
        height: hdr.height,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth: hdr.max_bit_depth(),
        max_nits: 1000.0,
        profile_label: hdr.profile_label(),
    })
}

fn channel_bytes(pixel_type: i32) -> usize {
    if pixel_type == 1 { 2 } else { 4 }
}

type ChannelIndices = (Option<usize>, Option<usize>, Option<usize>, Option<usize>, Option<usize>);

fn find_rgba_channels(channels: &[ExrChannel]) -> ChannelIndices {
    let mut out: [Option<usize>; 5] = [None; 5]; // R, G, B, A, Y
    let scan = |out: &mut [Option<usize>; 5], use_tail: bool| {
        for (i, ch) in channels.iter().enumerate() {
            let key = if use_tail { ch.name.rsplit('.').next().unwrap_or(&ch.name) } else { ch.name.as_str() };
            let slot = match key {
                "R" | "r" => Some(0),
                "G" | "g" => Some(1),
                "B" | "b" => Some(2),
                "A" | "a" => Some(3),
                "Y" | "y" => Some(4),
                _ => None,
            };
            if let Some(s) = slot {
                out[s].get_or_insert(i);
            }
        }
    };
    scan(&mut out, false);
    if out[0].is_none() && out[1].is_none() && out[2].is_none() && out[4].is_none() {
        scan(&mut out, true);
    }
    (out[0], out[1], out[2], out[3], out[4])
}

#[allow(clippy::too_many_arguments)]
fn unpack_scanline_block_to_f16(
    raw: &[u8],
    channels: &[ExrChannel],
    w: usize,
    block_rows: usize,
    (idx_r, idx_g, idx_b, idx_a, idx_y): ChannelIndices,
    mat: Option<&Mat3>,
    one_f16: u16,
    dst_block: &mut [u16],
) {
    let total_px = block_rows * w;
    for px in dst_block[..total_px * 4].chunks_exact_mut(4) {
        px[3] = one_f16;
    }

    let mut cursor = 0usize;
    for r_local in 0..block_rows {
        let row_base = r_local * w * 4;
        for (ch_idx, ch) in channels.iter().enumerate() {
            let Some(next_cursor) = channel_bytes(ch.pixel_type)
                .checked_mul(w)
                .and_then(|n| cursor.checked_add(n))
            else {
                return;
            };
            if next_cursor > raw.len() {
                return;
            }
            let slice = &raw[cursor..next_cursor];
            cursor = next_cursor;

            let slot = if Some(ch_idx) == idx_r {
                0
            } else if Some(ch_idx) == idx_g {
                1
            } else if Some(ch_idx) == idx_b {
                2
            } else if Some(ch_idx) == idx_a {
                3
            } else if idx_r.is_none() && Some(ch_idx) == idx_y {
                4
            } else {
                continue;
            };

            for x in 0..w {
                let bits = if ch.pixel_type == 1 {
                    let raw_bits = u16::from_le_bytes([slice[x * 2], slice[x * 2 + 1]]);
                    if (raw_bits & 0x7C00) == 0x7C00 {
                        if slot == 3 { one_f16 } else { 0u16 }
                    } else if slot == 3 {
                        let a = f16::from_bits(raw_bits).to_f32();
                        f16::from_f32(if a.is_finite() { a.clamp(0.0, 1.0) } else { 1.0 }).to_bits()
                    } else {
                        raw_bits
                    }
                } else {
                    let val = read_sample(slice, x, ch.pixel_type);
                    let f = if slot == 3 {
                        if val.is_finite() { val.clamp(0.0, 1.0) } else { 1.0 }
                    } else {
                        sanitize_f32_for_f16(val)
                    };
                    f16::from_f32(f).to_bits()
                };
                let dst = row_base + x * 4;
                if slot == 4 {
                    dst_block[dst..dst + 3].fill(bits);
                } else {
                    dst_block[dst + slot] = bits;
                }
            }
        }
    }

    if let Some(m) = mat {
        for px in dst_block[..total_px * 4].chunks_exact_mut(4) {
            let mapped = mul_mat3(
                m,
                [f16::from_bits(px[0]).to_f32(), f16::from_bits(px[1]).to_f32(), f16::from_bits(px[2]).to_f32()],
            );
            px[0] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
            px[1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
            px[2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
        }
    }
}

#[inline]
fn read_sample(slice: &[u8], x: usize, pixel_type: i32) -> f32 {
    let off = x * 4;
    if pixel_type == 2 {
        f32::from_le_bytes(slice[off..off + 4].try_into().unwrap())
    } else {
        rd_le_u32(&slice[off..]) as f32 / u32::MAX as f32
    }
}

fn decompress_block(compression: u8, input: &[u8], expected_len: usize) -> MiaoResult<Vec<u8>> {
    if compression == 0 || input.len() == expected_len {
        if input.len() != expected_len {
            return Err(MiaoError::DecodeFailed(format!(
                "OpenEXR 未压缩块长度不匹配：期望 {expected_len}，实际 {}",
                input.len()
            )));
        }
        return Ok(input.to_vec());
    }
    let mut tmp = match compression {
        1 => decompress_rle(input, expected_len)?,
        2 | 3 => {
            let mut dec = ZlibDecoder::new(input).take((expected_len as u64).saturating_add(1));
            let mut out = Vec::with_capacity(expected_len.min(MAX_EXR_BLOCK_BYTES));
            dec.read_to_end(&mut out)
                .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR ZIP 解压失败: {e}")))?;
            out
        }
        other => return Err(MiaoError::DecodeFailed(format!("不支持的 OpenEXR 压缩方式 {other}"))),
    };
    if tmp.len() != expected_len {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 块解压长度不匹配：期望 {expected_len}，实际 {}",
            tmp.len()
        )));
    }
    exr_predictor_and_reconstruct(&mut tmp);
    Ok(tmp)
}

fn decompress_rle(input: &[u8], expected_len: usize) -> MiaoResult<Vec<u8>> {
    if expected_len > MAX_EXR_BLOCK_BYTES {
        return Err(MiaoError::DecodeFailed(format!("OpenEXR RLE 预期解压尺寸超限：{expected_len}")));
    }
    let mut out = Vec::with_capacity(expected_len);
    let mut i = 0usize;
    while i < input.len() && out.len() < expected_len {
        let count = input[i] as i8;
        i += 1;
        if count < 0 {
            let n = (-i32::from(count)) as usize;
            let end = i.checked_add(n).ok_or_else(|| MiaoError::DecodeFailed("OpenEXR RLE 字面段溢出".into()))?;
            if end > input.len() {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 字面段越界".into()));
            }
            let take = n.min(expected_len.saturating_sub(out.len()));
            out.extend_from_slice(&input[i..i + take]);
            i = end;
        } else {
            if i >= input.len() {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 重复段越界".into()));
            }
            let b = input[i];
            i += 1;
            out.resize((out.len() + count as usize + 1).min(expected_len), b);
        }
    }
    Ok(out)
}

fn exr_predictor_and_reconstruct(buf: &mut [u8]) {
    for i in 1..buf.len() {
        buf[i] = ((i32::from(buf[i - 1]) + i32::from(buf[i]) - 128) & 0xFF) as u8;
    }
    let half_len = buf.len().div_ceil(2);
    let mut out = vec![0u8; buf.len()];
    let (mut t1, mut t2, mut s) = (0usize, half_len, 0usize);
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
    let flags = rd_le_u32(&bytes[4..]);
    let (mut pos, mut channels, mut compression) = (8usize, Vec::new(), 0u8);
    let (mut data_window, mut chromaticities) = (None, None);

    while pos < bytes.len() {
        if bytes[pos] == 0 {
            pos += 1;
            break;
        }
        let name = read_cstr(bytes, &mut pos)?;
        let _attr_type = read_cstr(bytes, &mut pos)?;
        if pos.checked_add(4).is_none_or(|e| e > bytes.len()) {
            return Err(MiaoError::DecodeFailed("OpenEXR 属性长度截断".into()));
        }
        let size = rd_le_u32(&bytes[pos..]) as usize;
        pos += 4;
        let val_end = pos.checked_add(size).ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 属性载荷溢出".into()))?;
        if val_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 属性载荷截断".into()));
        }
        let val = &bytes[pos..val_end];
        pos = val_end;

        match name.as_str() {
            "channels" => channels = parse_chlist(val)?,
            "compression" if !val.is_empty() => compression = val[0],
            "dataWindow" if val.len() >= 16 => {
                data_window = Some((rd_le_i32(val), rd_le_i32(&val[4..]), rd_le_i32(&val[8..]), rd_le_i32(&val[12..])));
            }
            "chromaticities" if val.len() >= 32 => {
                chromaticities = Some(std::array::from_fn(|i| {
                    f32::from_le_bytes(val[i * 4..i * 4 + 4].try_into().unwrap())
                }));
            }
            _ => {}
        }
    }

    let (x_min, y_min, x_max, y_max) =
        data_window.ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 缺少 dataWindow".into()))?;
    if x_max < x_min || y_max < y_min {
        return Err(MiaoError::DecodeFailed("OpenEXR dataWindow 非法".into()));
    }
    let width = u32::try_from(i64::from(x_max) - i64::from(x_min) + 1)
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR dataWindow 宽度溢出".into()))?;
    let height = u32::try_from(i64::from(y_max) - i64::from(y_min) + 1)
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR dataWindow 高度溢出".into()))?;

    Ok(ExrHeader {
        width,
        height,
        y_min,
        compression,
        channels,
        chromaticities,
        is_tiled: (flags & 0x0200) != 0,
        is_deep: (flags & 0x0800) != 0,
        is_multipart: (flags & 0x1000) != 0,
        data_offset: pos,
    })
}

fn parse_chlist(val: &[u8]) -> MiaoResult<Vec<ExrChannel>> {
    let (mut pos, mut out) = (0usize, Vec::new());
    while pos < val.len() && val[pos] != 0 {
        let name = read_cstr(val, &mut pos)?;
        if pos + 16 > val.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR chlist 截断".into()));
        }
        out.push(ExrChannel {
            name,
            pixel_type: rd_le_i32(&val[pos..]),
            x_sampling: rd_le_i32(&val[pos + 8..]),
            y_sampling: rd_le_i32(&val[pos + 12..]),
        });
        pos += 16;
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

/// 纯 Rust `exr` crate（BSD-3-Clause，零 unsafe）完整解码后端：支持 PIZ / PXR24 / B44 / B44A、
/// Tiled 分块与 Multi-part 多部件 OpenEXR。
fn decode_exr_via_exrs(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    use exr::prelude::{read, ReadChannels, ReadLayers, SampleType, Vec2};

    let meta = exr::meta::MetaData::read_from_buffered(Cursor::new(bytes), false)
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 元数据解析失败: {e}")))?;
    let first_header = meta
        .headers
        .first()
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 不包含任何图层".into()))?;
    let layer_size = first_header.layer_size;
    let w = u32::try_from(layer_size.width())
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR 宽度溢出".into()))?;
    let h = u32::try_from(layer_size.height())
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR 高度溢出".into()))?;
    let pixel_count = crate::media::decode::validate_decode_dims(w, h, "OpenEXR")?;

    let bit_depth: u8 = if first_header
        .channels
        .list
        .iter()
        .any(|c| c.sample_type == SampleType::F32)
    {
        32
    } else {
        16
    };
    let chrom_mat = first_header
        .shared_attributes
        .chromaticities
        .map(|c| {
            chromaticities_to_rec709_matrix([
                c.red.x(),
                c.red.y(),
                c.green.x(),
                c.green.y(),
                c.blue.x(),
                c.blue.y(),
                c.white.x(),
                c.white.y(),
            ])
        })
        .unwrap_or(MAT3_IDENTITY);
    let has_custom_chrom = first_header.shared_attributes.chromaticities.is_some();

    let image = read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels(
            |resolution: Vec2<usize>, _| {
                let n = resolution.width().saturating_mul(resolution.height());
                (resolution.width(), vec![[0.0f32; 4]; n])
            },
            |(stride, pixels), pos: Vec2<usize>, (r, g, b, a): (f32, f32, f32, f32)| {
                let idx = pos.y() * *stride + pos.x();
                if let Some(slot) = pixels.get_mut(idx) {
                    *slot = [r, g, b, a];
                }
            },
        )
        .first_valid_layer()
        .all_attributes()
        .from_buffered(Cursor::new(bytes))
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 完整解码失败: {e}")))?;

    let (_, pixels) = image.layer_data.channel_data.pixels;
    let actual_size = image.layer_data.size;
    let out_w = u32::try_from(actual_size.width()).unwrap_or(w);
    let out_h = u32::try_from(actual_size.height()).unwrap_or(h);
    let out_px = (out_w as usize).saturating_mul(out_h as usize).min(pixels.len()).min(pixel_count);

    let need_mat = chrom_mat != MAT3_IDENTITY;
    let mut rgba16f = vec![0u16; out_px * 4];
    rgba16f
        .par_chunks_exact_mut(4)
        .zip(pixels[..out_px].par_iter())
        .for_each(|(dst, &p)| {
            let rgb = [p[0], p[1], p[2]];
            let mapped = if need_mat { mul_mat3(&chrom_mat, rgb) } else { rgb };
            let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 1.0 };
            dst[0] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
            dst[1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
            dst[2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
            dst[3] = f16::from_f32(a).to_bits();
        });

    Ok(HdrLinearImage {
        width: out_w,
        height: out_h,
        kind: HdrKind::SceneLinear,
        color_space: super::LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits: 1000.0,
        profile_label: if has_custom_chrom {
            "Linear EXR (Custom Chromaticities)".to_string()
        } else {
            "Linear EXR (Rec.709)".to_string()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_piz_compressed_tiled_exr_natively() {
        use exr::prelude::*;
        let layer = Layer::new(
            (8, 8),
            LayerAttributes::named("rgba"),
            Encoding {
                compression: Compression::PIZ,
                blocks: Blocks::Tiles(Vec2(4, 4)),
                line_order: LineOrder::Increasing,
            },
            SpecificChannels::rgba(|_pos: Vec2<usize>| {
                (f16::from_f32(3.25), f16::from_f32(1.5), f16::from_f32(0.5), f16::from_f32(1.0))
            }),
        );
        let mut buf = Cursor::new(Vec::new());
        Image::from_layer(layer).write().to_buffered(&mut buf).expect("write PIZ tiled EXR");
        let bytes = buf.into_inner();

        let decoded = decode_exr(&bytes).expect("应能纯 Rust 解码 PIZ 分块 OpenEXR");
        assert_eq!((decoded.width, decoded.height), (8, 8));
        assert_eq!(decoded.kind, HdrKind::SceneLinear);
        let r = f16::from_bits(decoded.rgba16f[0]).to_f32();
        assert!((r - 3.25).abs() < 0.05, "PIZ 分块 EXR 高光 3.25 应保留，实际 {r}");
    }
}
