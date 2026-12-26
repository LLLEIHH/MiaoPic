//! PSD / PSB 通道平面安全解压（支持 Raw / PackBits(16-bit PSD & 32-bit PSB) / ZIP / ZIP+水平预测，零越界 panic）。

use std::io::Read;

use flate2::read::ZlibDecoder;

use crate::error::{MiaoError, MiaoResult};

/// 将单个扫描行的 PackBits 数据解压到 `dst`，返回实际写入字节数。
pub fn decode_row(src: &[u8], dst: &mut [u8]) -> MiaoResult<usize> {
    let (mut si, mut di) = (0usize, 0usize);
    while si < src.len() && di < dst.len() {
        let control = src[si] as i8;
        si += 1;
        if control >= 0 {
            let count = control as usize + 1;
            if si + count > src.len() {
                return Err(MiaoError::DecodeFailed(format!(
                    "PackBits 字面量越界：需要 {count} 字节，剩余 {}",
                    src.len() - si
                )));
            }
            if di + count > dst.len() {
                return Err(MiaoError::DecodeFailed(format!(
                    "PackBits 字面量超出目标行：需要 {count} 字节，剩余 {}",
                    dst.len() - di
                )));
            }
            dst[di..di + count].copy_from_slice(&src[si..si + count]);
            si += count;
            di += count;
        } else if control != -128 {
            let count = (1i16 - i16::from(control)) as usize;
            if si >= src.len() {
                return Err(MiaoError::DecodeFailed("PackBits 重复指令缺少数据字节".into()));
            }
            if di + count > dst.len() {
                return Err(MiaoError::DecodeFailed(format!(
                    "PackBits 重复超出目标行：需要 {count} 字节，剩余 {}",
                    dst.len() - di
                )));
            }
            dst[di..di + count].fill(src[si]);
            si += 1;
            di += count;
        }
    }
    Ok(di)
}

/// 解压 PSD v1 通道平面（兼容既有调用点，委托给 [`decode_planes_with_psb`]）。
pub fn decode_planes(
    r: &mut impl Read,
    width: usize,
    height: usize,
    total_channels: usize,
    needed_channels: usize,
    bytes_per_sample: usize,
    compression: u16,
) -> MiaoResult<Vec<Vec<u8>>> {
    decode_planes_with_psb(r, width, height, total_channels, needed_channels, bytes_per_sample, compression, false)
}

/// 解压 PSD / PSB 前 `needed_channels` 个通道平面（`0=Raw`, `1=PackBits`, `2=ZIP`, `3=ZIP+水平预测`）。
#[allow(clippy::too_many_arguments)]
pub fn decode_planes_with_psb(
    r: &mut impl Read,
    width: usize,
    height: usize,
    total_channels: usize,
    needed_channels: usize,
    bytes_per_sample: usize,
    compression: u16,
    is_psb: bool,
) -> MiaoResult<Vec<Vec<u8>>> {
    if needed_channels > total_channels {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 需要通道数 {needed_channels} 大于文件头通道数 {total_channels}"
        )));
    }
    let row_bytes = width
        .checked_mul(bytes_per_sample)
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 行字节数溢出".into()))?;
    let channel_bytes = row_bytes
        .checked_mul(height)
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 通道字节数溢出".into()))?;

    let mut planes: Vec<Vec<u8>> = (0..needed_channels).map(|_| vec![0u8; channel_bytes]).collect();

    match compression {
        0 => {
            for plane in &mut planes {
                r.read_exact(plane)
                    .map_err(|e| MiaoError::DecodeFailed(format!("PSD Raw 通道数据不完整: {e}")))?;
            }
        }
        1 => {
            const MAX_ROW_COUNTS_BYTES: usize = 64 * 1024 * 1024;
            let count_width = if is_psb { 4usize } else { 2usize };
            let table_bytes = total_channels
                .checked_mul(height)
                .and_then(|n| n.checked_mul(count_width))
                .ok_or_else(|| MiaoError::DecodeFailed("PSD 行长度表字节数溢出".into()))?;
            if table_bytes > MAX_ROW_COUNTS_BYTES {
                return Err(MiaoError::DecodeFailed(format!(
                    "PSD RLE 行长度表过大：{table_bytes} > {MAX_ROW_COUNTS_BYTES}"
                )));
            }
            let mut row_counts = vec![0u8; table_bytes];
            r.read_exact(&mut row_counts)
                .map_err(|e| MiaoError::DecodeFailed(format!("PSD RLE 行长度表不完整: {e}")))?;

            let max_reasonable = row_bytes * 2 + 64;
            let mut compressed = Vec::with_capacity(row_bytes + 128);
            for (c, plane) in planes.iter_mut().enumerate() {
                for y in 0..height {
                    let idx = (c * height + y) * count_width;
                    let rle_len = if is_psb {
                        u32::from_be_bytes([
                            row_counts[idx],
                            row_counts[idx + 1],
                            row_counts[idx + 2],
                            row_counts[idx + 3],
                        ]) as usize
                    } else {
                        u16::from_be_bytes([row_counts[idx], row_counts[idx + 1]]) as usize
                    };
                    if rle_len > max_reasonable {
                        return Err(MiaoError::DecodeFailed(format!(
                            "PSD RLE 行长异常：{rle_len} > {max_reasonable}"
                        )));
                    }
                    compressed.resize(rle_len, 0);
                    r.read_exact(&mut compressed).map_err(|e| {
                        MiaoError::DecodeFailed(format!("PSD RLE 行数据不完整（通道 {c} 行 {y}）: {e}"))
                    })?;
                    let written = decode_row(
                        &compressed,
                        &mut plane[y * row_bytes..(y + 1) * row_bytes],
                    )?;
                    if written != row_bytes {
                        return Err(MiaoError::DecodeFailed(format!(
                            "PSD RLE 行解压字节数不足（通道 {c} 行 {y}）：期望 {row_bytes}，实际 {written}"
                        )));
                    }
                }
            }
        }
        2 | 3 => {
            // Section 5 ZIP（compression 2/3）将所有通道顺序压入单一 zlib 流；按需读完前 needed_channels 即停
            let mut zlib = ZlibDecoder::new(r);
            for (c, plane) in planes.iter_mut().enumerate() {
                zlib.read_exact(plane).map_err(|e| {
                    MiaoError::DecodeFailed(format!("PSD ZIP 通道 {c} 解压失败: {e}"))
                })?;
                if compression == 3 {
                    undo_horizontal_prediction(plane, width, height, bytes_per_sample);
                }
            }
        }
        other => return Err(MiaoError::UnsupportedFormat(format!("不支持的 PSD 压缩方式 {other}"))),
    }

    Ok(planes)
}

/// 还原 PSD/PSB Compression 3（ZIP with horizontal differencing prediction）单通道差分编码。
fn undo_horizontal_prediction(plane: &mut [u8], width: usize, height: usize, bytes_per_sample: usize) {
    if width <= 1 {
        return;
    }
    let row_bytes = width * bytes_per_sample;
    match bytes_per_sample {
        1 => {
            for y in 0..height {
                let row = &mut plane[y * row_bytes..(y + 1) * row_bytes];
                for x in 1..width {
                    row[x] = row[x].wrapping_add(row[x - 1]);
                }
            }
        }
        2 => {
            for y in 0..height {
                let row = &mut plane[y * row_bytes..(y + 1) * row_bytes];
                let mut prev = u16::from_be_bytes([row[0], row[1]]);
                for px in row[2..].chunks_exact_mut(2) {
                    let cur = u16::from_be_bytes([px[0], px[1]]).wrapping_add(prev);
                    px.copy_from_slice(&cur.to_be_bytes());
                    prev = cur;
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "rle_tests.rs"]
mod tests;
