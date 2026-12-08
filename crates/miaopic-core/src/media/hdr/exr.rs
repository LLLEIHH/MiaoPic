//! OpenEXR（`.exr`）纯 Rust Tier 1 解码器与头部探测器。
//!
//! 支持标准单部件扫描线 OpenEXR（`NO_COMPRESSION` / `RLE` / `ZIPS` / `ZIP`，`HALF` 16-bit
//! 浮点与 `FLOAT` 32-bit 浮点，支持 `chromaticities` 色度头自动矩阵转换至线性 Rec.709）。
//! 遇到分块（Tiled）、深像素（Deep）、多部件（Multi-part）或 PIZ/PXR24/B44/DWAA 压缩时，
//! 返回结构化错误，由 `Router` 自动无缝回退至 Tier 2 ImageMagick (`OpenEXR 3.5.4`)。

use std::io::Read;

use flate2::read::ZlibDecoder;
use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, sanitize_f32_for_f16, Mat3, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata};

const EXR_MAGIC: [u8; 4] = [0x76, 0x2F, 0x31, 0x01];
const MAX_EXR_DIM: u32 = 16_384;
const MAX_EXR_PIXELS: usize = 100_000_000;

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
    line_order: u8, // 0 = INCREASING_Y, 1 = DECREASING_Y, 2 = RANDOM_Y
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
    if hdr
        .channels
        .iter()
        .any(|c| c.x_sampling != 1 || c.y_sampling != 1)
    {
        return Err(MiaoError::DecodeFailed(
            "OpenEXR 色度子采样通道（xSampling/ySampling != 1）需交由 Tier 2 ImageMagick 解码"
                .into(),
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
    if pixel_count == 0
        || pixel_count > MAX_EXR_PIXELS
        || hdr.width > MAX_EXR_DIM
        || hdr.height > MAX_EXR_DIM
    {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 尺寸非法或超限：{}×{}",
            hdr.width, hdr.height
        )));
    }

    let num_blocks = h.div_ceil(lines_per_block);
    let table_bytes = num_blocks
        .checked_mul(8)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 偏移表溢出".into()))?;
    let table_end = hdr
        .data_offset
        .checked_add(table_bytes)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 偏移表越界".into()))?;
    if table_end > bytes.len() {
        return Err(MiaoError::DecodeFailed("OpenEXR 偏移表截断".into()));
    }

    let mut offsets = Vec::with_capacity(num_blocks);
    for i in 0..num_blocks {
        let p = hdr.data_offset + i * 8;
        let off_u64 = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
        let off = usize::try_from(off_u64)
            .map_err(|_| MiaoError::DecodeFailed("OpenEXR 块偏移溢出".into()))?;
        offsets.push(off);
    }

    let (idx_r, idx_g, idx_b, idx_a, idx_y) = find_rgba_channels(&hdr.channels);
    if idx_r.is_none() && idx_y.is_none() {
        return Err(MiaoError::DecodeFailed("OpenEXR 缺少 RGB 或 Y 亮度通道".into()));
    }

    let bytes_per_pixel_line: usize = hdr.channels.iter().try_fold(0usize, |acc, c| {
        let ch_row = channel_bytes(c.pixel_type).checked_mul(w)?;
        acc.checked_add(ch_row)
    }).ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线字节数溢出".into()))?;

    let mat: Mat3 = match hdr.chromaticities {
        Some(c) => chromaticities_to_rec709_matrix(c),
        None => MAT3_IDENTITY,
    };
    let need_mat = mat != MAT3_IDENTITY;

    // 预校验全部块边界并按 chunk 头中的真实 y 坐标映射到目标槽位（同时支持 INCREASING_Y / DECREASING_Y / RANDOM_Y），
    // 随后使用 Rayon 多核并行解压并直接写入 RGBA16F（免除 4K=132MB 中间 f32 分配）。
    let _ = hdr.line_order;
    let mut blocks_by_slot: Vec<Option<(usize, usize, usize, usize)>> = vec![None; num_blocks];
    for &off in &offsets {
        let payload_start = off
            .checked_add(8)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块偏移溢出".into()))?;
        if payload_start > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块越界".into()));
        }
        let chunk_y = i32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
        let packed_size =
            u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        let payload_end = payload_start
            .checked_add(packed_size)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块长度溢出".into()))?;
        if payload_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 扫描线块数据截断".into()));
        }
        let rel_y = i64::from(chunk_y) - i64::from(hdr.y_min);
        if rel_y < 0 || rel_y >= h as i64 {
            return Err(MiaoError::DecodeFailed(format!(
                "OpenEXR 扫描线块 y 坐标越界: chunk_y={chunk_y}, y_min={}, height={h}",
                hdr.y_min
            )));
        }
        let row_start = rel_y as usize;
        if row_start % lines_per_block != 0 {
            return Err(MiaoError::DecodeFailed(format!(
                "OpenEXR 扫描线块 y 坐标未按块高 {lines_per_block} 对齐: row_start={row_start}"
            )));
        }
        let slot = row_start / lines_per_block;
        if slot >= num_blocks || blocks_by_slot[slot].is_some() {
            return Err(MiaoError::DecodeFailed(
                "OpenEXR 扫描线块槽位越界或重复".into(),
            ));
        }
        let block_rows = (h - row_start).min(lines_per_block);
        let raw_len = block_rows
            .checked_mul(bytes_per_pixel_line)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 块解压尺寸溢出".into()))?;
        blocks_by_slot[slot] = Some((payload_start, payload_end, block_rows, raw_len));
    }

    let blocks: Vec<(usize, usize, usize, usize)> = blocks_by_slot
        .into_iter()
        .map(|slot| slot.ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 扫描线块表缺失条目".into())))
        .collect::<MiaoResult<Vec<_>>>()?;

    let one_f16 = f16::from_f32(1.0).to_bits();
    let total_u16 = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 缓冲尺寸溢出".into()))?;
    let mut rgba16f = vec![0u16; total_u16];
    let block_u16_stride = lines_per_block * w * 4;
    let indices = (idx_r, idx_g, idx_b, idx_a, idx_y);

    rgba16f
        .par_chunks_mut(block_u16_stride)
        .zip(blocks.par_iter())
        .try_for_each(|(dst_block, &(payload_start, payload_end, block_rows, raw_len))| {
            let raw = decompress_block(hdr.compression, &bytes[payload_start..payload_end], raw_len)?;
            unpack_scanline_block_to_f16(
                &raw,
                &hdr.channels,
                w,
                block_rows,
                indices,
                need_mat.then_some(&mat),
                one_f16,
                dst_block,
            );
            Ok::<(), MiaoError>(())
        })?;

    let profile_label = if hdr.chromaticities.is_some() {
        "Linear EXR (Custom Chromaticities)".to_string()
    } else {
        "Linear EXR (Rec.709)".to_string()
    };

    Ok(HdrLinearImage {
        width: hdr.width,
        height: hdr.height,
        kind: HdrKind::SceneLinear,
        rgba16f,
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

#[allow(clippy::too_many_arguments)]
fn unpack_scanline_block_to_f16(
    raw: &[u8],
    channels: &[ExrChannel],
    w: usize,
    block_rows: usize,
    indices: ChannelIndices,
    mat: Option<&Mat3>,
    one_f16: u16,
    dst_block: &mut [u16],
) {
    let (idx_r, idx_g, idx_b, idx_a, idx_y) = indices;
    let total_px = block_rows * w;
    for px in dst_block[..total_px * 4].chunks_exact_mut(4) {
        px[3] = one_f16;
    }

    let mut cursor = 0usize;
    for r_local in 0..block_rows {
        let row_base = r_local * w * 4;
        for (ch_idx, ch) in channels.iter().enumerate() {
            let bpp = channel_bytes(ch.pixel_type);
            let Some(ch_len) = bpp.checked_mul(w) else {
                return;
            };
            let Some(next_cursor) = cursor.checked_add(ch_len) else {
                return;
            };
            if next_cursor > raw.len() {
                return;
            }
            let slice = &raw[cursor..next_cursor];
            cursor = next_cursor;

            let target = if Some(ch_idx) == idx_r {
                Some(0)
            } else if Some(ch_idx) == idx_g {
                Some(1)
            } else if Some(ch_idx) == idx_b {
                Some(2)
            } else if Some(ch_idx) == idx_a {
                Some(3)
            } else if idx_r.is_none() && Some(ch_idx) == idx_y {
                Some(4)
            } else {
                None
            };

            let Some(slot) = target else { continue };
            if ch.pixel_type == 1 {
                // HALF 直通快路径：仅过滤 NaN/Inf 位，零 f16<->f32 往返转换
                for x in 0..w {
                    let off = x * 2;
                    let raw_bits = u16::from_le_bytes([slice[off], slice[off + 1]]);
                    let safe_bits = if (raw_bits & 0x7C00) == 0x7C00 {
                        0u16
                    } else if slot == 3 {
                        f16::from_f32(f16::from_bits(raw_bits).to_f32().clamp(0.0, 1.0)).to_bits()
                    } else {
                        raw_bits
                    };
                    let dst = row_base + x * 4;
                    if slot == 4 {
                        dst_block[dst] = safe_bits;
                        dst_block[dst + 1] = safe_bits;
                        dst_block[dst + 2] = safe_bits;
                    } else {
                        dst_block[dst + slot] = safe_bits;
                    }
                }
            } else {
                for x in 0..w {
                    let val = read_sample(slice, x, ch.pixel_type);
                    let bits = if slot == 3 {
                        f16::from_f32(val.clamp(0.0, 1.0)).to_bits()
                    } else {
                        f16::from_f32(sanitize_f32_for_f16(val)).to_bits()
                    };
                    let dst = row_base + x * 4;
                    if slot == 4 {
                        dst_block[dst] = bits;
                        dst_block[dst + 1] = bits;
                        dst_block[dst + 2] = bits;
                    } else {
                        dst_block[dst + slot] = bits;
                    }
                }
            }
        }
    }

    if let Some(m) = mat {
        for px in dst_block[..total_px * 4].chunks_exact_mut(4) {
            let rgb = [
                f16::from_bits(px[0]).to_f32(),
                f16::from_bits(px[1]).to_f32(),
                f16::from_bits(px[2]).to_f32(),
            ];
            let mapped = mul_mat3(m, rgb);
            px[0] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
            px[1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
            px[2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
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
            // 严格限制解压上限（expected_len + 1），防止畸形 ZIP 炸弹耗尽内存
            let cap = (expected_len as u64).saturating_add(1);
            let mut dec = ZlibDecoder::new(input).take(cap);
            let mut tmp = Vec::with_capacity(expected_len.min(64 * 1024 * 1024));
            dec.read_to_end(&mut tmp)
                .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR ZIP 解压失败: {e}")))?;
            if tmp.len() > expected_len {
                return Err(MiaoError::DecodeFailed(
                    "OpenEXR ZIP 解压尺寸超出块预期上限".into(),
                ));
            }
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
            let Some(end) = i.checked_add(n) else {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 字面段溢出".into()));
            };
            if end > input.len() {
                return Err(MiaoError::DecodeFailed("OpenEXR RLE 字面段越界".into()));
            }
            let remain = expected_len.saturating_sub(out.len());
            let take = n.min(remain);
            out.extend_from_slice(&input[i..i + take]);
            i = end;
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
    let mut line_order = 0u8;
    let mut data_window: Option<(i32, i32, i32, i32)> = None;
    let mut chromaticities: Option<[f32; 8]> = None;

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
        let size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let val_end = pos
            .checked_add(size)
            .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 属性载荷溢出".into()))?;
        if val_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("OpenEXR 属性载荷截断".into()));
        }
        let val = &bytes[pos..val_end];
        pos = val_end;

        match name.as_str() {
            "channels" => channels = parse_chlist(val)?,
            "compression" if !val.is_empty() => compression = val[0],
            "lineOrder" if !val.is_empty() => line_order = val[0],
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
    let width_i64 = i64::from(x_max) - i64::from(x_min) + 1;
    let height_i64 = i64::from(y_max) - i64::from(y_min) + 1;
    let width = u32::try_from(width_i64)
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR dataWindow 宽度溢出".into()))?;
    let height = u32::try_from(height_i64)
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR dataWindow 高度溢出".into()))?;

    Ok(ExrHeader {
        width,
        height,
        y_min,
        line_order,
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
        let x_sampling = i32::from_le_bytes(val[pos + 8..pos + 12].try_into().unwrap());
        let y_sampling = i32::from_le_bytes(val[pos + 12..pos + 16].try_into().unwrap());
        pos += 16; // pixel_type(4) + pLinear(1) + reserved(3) + xSampling(4) + ySampling(4)
        out.push(ExrChannel {
            name,
            pixel_type,
            x_sampling,
            y_sampling,
        });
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
