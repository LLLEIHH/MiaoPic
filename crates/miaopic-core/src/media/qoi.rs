//! 纯 Rust QOI (Quite OK Image Format v1.0) 零依赖解码器。
//!
//! 完整实现 QOI v1.0 规范（`OP_RGB` / `OP_RGBA` / `OP_INDEX` / `OP_DIFF` / `OP_LUMA` / `OP_RUN`），
//! 内置尺寸与内存上限防线，零外部 crate 依赖。

use crate::error::{MiaoError, MiaoResult};

use super::decode::{validate_decode_dims, DecodedImage};

pub const QOI_MAGIC: &[u8; 4] = b"qoif";
const QOI_HEADER_LEN: usize = 14;
const QOI_END_MARKER: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];

/// 零解码快速探测 QOI 宽高。
pub fn probe_qoi_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < QOI_HEADER_LEN || &bytes[0..4] != QOI_MAGIC {
        return None;
    }
    let w = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let h = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let ch = bytes[12];
    let cs = bytes[13];
    if w > 0 && h > 0 && matches!(ch, 3 | 4) && cs <= 1 {
        Some((w, h))
    } else {
        None
    }
}

/// 解码 QOI 图像为非预乘 sRGB8 `DecodedImage`。
pub fn decode_qoi(bytes: &[u8]) -> MiaoResult<DecodedImage> {
    if bytes.len() < QOI_HEADER_LEN + QOI_END_MARKER.len() {
        return Err(MiaoError::DecodeFailed("QOI 文件过短（头部或尾部不完整）".into()));
    }
    if &bytes[0..4] != QOI_MAGIC {
        return Err(MiaoError::DecodeFailed("QOI 魔数校验失败（期望 qoif）".into()));
    }
    let w = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let h = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let channels = bytes[12];
    let colorspace = bytes[13];
    if !matches!(channels, 3 | 4) || colorspace > 1 {
        return Err(MiaoError::DecodeFailed(format!(
            "QOI 通道或色彩空间字段非法：channels={channels}, colorspace={colorspace}"
        )));
    }
    let total_pixels = validate_decode_dims(w, h, "QOI")?;
    let data_end = bytes.len() - QOI_END_MARKER.len();
    if bytes[data_end..] != QOI_END_MARKER {
        return Err(MiaoError::DecodeFailed("QOI 缺少合法 8 字节结束标记".into()));
    }

    let mut rgba = vec![0u8; total_pixels * 4];
    let mut index = [[0u8; 4]; 64];
    let mut px = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0usize;
    let mut pos = QOI_HEADER_LEN;

    for out in rgba.chunks_exact_mut(4) {
        if run > 0 {
            run -= 1;
        } else {
            if pos >= data_end {
                return Err(MiaoError::DecodeFailed("QOI 像素数据被截断".into()));
            }
            let b1 = bytes[pos];
            pos += 1;
            if b1 == 0xFE {
                if pos + 3 > data_end {
                    return Err(MiaoError::DecodeFailed("QOI OP_RGB 数据被截断".into()));
                }
                px[0] = bytes[pos];
                px[1] = bytes[pos + 1];
                px[2] = bytes[pos + 2];
                pos += 3;
            } else if b1 == 0xFF {
                if pos + 4 > data_end {
                    return Err(MiaoError::DecodeFailed("QOI OP_RGBA 数据被截断".into()));
                }
                px = [bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]];
                pos += 4;
            } else {
                match b1 & 0xC0 {
                    0x00 => {
                        px = index[(b1 & 0x3F) as usize];
                    }
                    0x40 => {
                        let dr = ((b1 >> 4) & 0x03).wrapping_sub(2);
                        let dg = ((b1 >> 2) & 0x03).wrapping_sub(2);
                        let db = (b1 & 0x03).wrapping_sub(2);
                        px[0] = px[0].wrapping_add(dr);
                        px[1] = px[1].wrapping_add(dg);
                        px[2] = px[2].wrapping_add(db);
                    }
                    0x80 => {
                        if pos >= data_end {
                            return Err(MiaoError::DecodeFailed("QOI OP_LUMA 数据被截断".into()));
                        }
                        let b2 = bytes[pos];
                        pos += 1;
                        let vg = (b1 & 0x3F).wrapping_sub(32);
                        let dr = vg.wrapping_add(((b2 >> 4) & 0x0F).wrapping_sub(8));
                        let db = vg.wrapping_add((b2 & 0x0F).wrapping_sub(8));
                        px[0] = px[0].wrapping_add(dr);
                        px[1] = px[1].wrapping_add(vg);
                        px[2] = px[2].wrapping_add(db);
                    }
                    _ => {
                        run = (b1 & 0x3F) as usize;
                        // 按 QOI 规范，QOI_OP_RUN 仅重复上一像素，不得写回 64 槽哈希索引表
                        out.copy_from_slice(&px);
                        continue;
                    }
                }
            }
            let hash = (usize::from(px[0]) * 3
                + usize::from(px[1]) * 5
                + usize::from(px[2]) * 7
                + usize::from(px[3]) * 11)
                & 63;
            index[hash] = px;
        }
        out.copy_from_slice(&px);
    }
    if run > 0 {
        return Err(MiaoError::DecodeFailed("QOI RLE 行程越界（像素数与文件头不一致）".into()));
    }

    DecodedImage::new_with_alpha(w, h, rgba, channels == 4)
}

#[cfg(test)]
pub(crate) fn encode_qoi_for_test(w: u32, h: u32, rgba: &[u8], channels: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(QOI_HEADER_LEN + rgba.len() + 8);
    out.extend_from_slice(QOI_MAGIC);
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&h.to_be_bytes());
    out.push(channels);
    out.push(0); // sRGB
    let mut prev = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0u8;
    for px in rgba.chunks_exact(4) {
        let cur = [px[0], px[1], px[2], if channels == 4 { px[3] } else { 255 }];
        if cur == prev {
            run += 1;
            if run == 62 {
                out.push(0xC0 | (run - 1));
                run = 0;
            }
        } else {
            if run > 0 {
                out.push(0xC0 | (run - 1));
                run = 0;
            }
            if cur[3] == prev[3] {
                out.push(0xFE);
                out.extend_from_slice(&cur[0..3]);
            } else {
                out.push(0xFF);
                out.extend_from_slice(&cur);
            }
            prev = cur;
        }
    }
    if run > 0 {
        out.push(0xC0 | (run - 1));
    }
    out.extend_from_slice(&QOI_END_MARKER);
    out
}
