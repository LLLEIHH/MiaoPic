//! PackBits 解压（PSD 的 RLE 压缩）。
//!
//! PSD 对每一扫描行独立压缩，所以上层会按行传入压缩数据与目标切片。
//!
//! ## PackBits 规则
//!
//! 每个控制字节 `n`（按 **i8** 解读）：
//! - `0..=127`：**字面量**，后续 `n+1` 字节原样复制
//! - `-1..=-127`：**重复**，把下一个字节重复 `1-n` 次（即 `-n+1`）
//! - `-128`：**空操作**，跳过
//!
//! ## 安全要点
//!
//! 解码器必须**绝不越界读写**。开源实现常见的安全事故就是这里：
//! 恶意构造的 RLE 可以让 `di + count` 超过目标长度，导致缓冲区溢出。
//! 本实现对每一步都做显式检查，异常时返回错误而非 panic。

use crate::error::{MiaoError, MiaoResult};

/// 把一个扫描行的 PackBits 数据解压到 `dst`。
///
/// `dst` 长度必须恰好等于该行解压后的字节数（`width * bytes_per_sample`）。
///
/// 返回实际写入的字节数。若压缩数据提前结束，剩余部分保持为零
/// （PSD 允许行尾省略，Photoshop 自身也这样处理）。
pub fn decode_row(src: &[u8], dst: &mut [u8]) -> MiaoResult<usize> {
    let mut si = 0usize;
    let mut di = 0usize;

    while si < src.len() && di < dst.len() {
        let control = src[si] as i8;
        si += 1;

        if control >= 0 {
            // 字面量：复制 control + 1 个字节
            let count = control as usize + 1;

            // 源数据不足：正常文件不应发生，但恶意文件会构造这种情形
            if si + count > src.len() {
                return Err(MiaoError::DecodeFailed(format!(
                    "PackBits 字面量越界：需要 {count} 字节，剩余 {}",
                    src.len() - si
                )));
            }
            // 目标空间不足：同样拒绝，避免溢出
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
            // 重复：把下一字节重复 (1 - control) 次
            let count = (1i16 - i16::from(control)) as usize;

            if si >= src.len() {
                return Err(MiaoError::DecodeFailed(
                    "PackBits 重复指令缺少数据字节".into(),
                ));
            }
            if di + count > dst.len() {
                return Err(MiaoError::DecodeFailed(format!(
                    "PackBits 重复超出目标行：需要 {count} 字节，剩余 {}",
                    dst.len() - di
                )));
            }

            let value = src[si];
            si += 1;
            dst[di..di + count].fill(value);
            di += count;
        }
        // control == -128：空操作，继续
    }

    Ok(di)
}

/// 解压一整张图的通道平面（Raw 或 PackBits）。
///
/// 返回 `needed_channels` 个平面，每个平面长度 `row_bytes * height`。
pub fn decode_planes(
    r: &mut impl std::io::Read,
    width: usize,
    height: usize,
    total_channels: usize,
    needed_channels: usize,
    bytes_per_sample: usize,
    compression: u16,
) -> MiaoResult<Vec<Vec<u8>>> {
    let row_bytes = width * bytes_per_sample;
    let channel_bytes = row_bytes * height;

    let mut planes: Vec<Vec<u8>> = (0..needed_channels)
        .map(|_| vec![0u8; channel_bytes])
        .collect();

    match compression {
        0 => {
            // Raw：按通道顺序连续读取，只需前 needed_channels 个
            for plane in planes.iter_mut() {
                r.read_exact(plane).map_err(|e| {
                    MiaoError::DecodeFailed(format!("PSD Raw 通道数据不完整: {e}"))
                })?;
            }
        }
        1 => {
            // PackBits：先读完整行长度表（总通道数 × 高度 × 2 字节）
            let total_rows = total_channels
                .checked_mul(height)
                .ok_or_else(|| MiaoError::DecodeFailed("PSD 行数溢出".into()))?;
            let mut row_counts = vec![0u8; total_rows * 2];
            r.read_exact(&mut row_counts).map_err(|e| {
                MiaoError::DecodeFailed(format!("PSD RLE 行长度表不完整: {e}"))
            })?;

            let mut compressed = Vec::with_capacity(row_bytes + 128);

            for (c, plane) in planes.iter_mut().enumerate() {
                for y in 0..height {
                    // 行长度表的索引按「全部通道」编排，但我们只解压前 needed_channels 个；
                    // 后续通道的压缩数据仍需跳过（已由 row_counts 提供长度）
                    let idx = (c * height + y) * 2;
                    let rle_len =
                        u16::from_be_bytes([row_counts[idx], row_counts[idx + 1]]) as usize;

                    // 防御：RLE 行长不应超过行字节数的 2 倍（PSD 规范保证 ≤ row_bytes + row_bytes/128 + 1）
                    let max_reasonable = row_bytes * 2 + 64;
                    if rle_len > max_reasonable {
                        return Err(MiaoError::DecodeFailed(format!(
                            "PSD RLE 行长异常：{rle_len} > {max_reasonable}"
                        )));
                    }

                    compressed.resize(rle_len, 0);
                    r.read_exact(&mut compressed).map_err(|e| {
                        MiaoError::DecodeFailed(format!(
                            "PSD RLE 行数据不完整（通道 {c} 行 {y}）: {e}"
                        ))
                    })?;

                    let dst_start = y * row_bytes;
                    decode_row(&compressed, &mut plane[dst_start..dst_start + row_bytes])?;
                }
            }
        }
        other => {
            return Err(MiaoError::UnsupportedFormat(format!(
                "不支持的 PSD 压缩方式 {other}"
            )))
        }
    }

    Ok(planes)
}

#[cfg(test)]
#[path = "rle_tests.rs"]
mod tests;
