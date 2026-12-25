//! OpenEXR（`.exr`）纯 Rust 完整解码器（基于 `exr` crate 直解至线性 `RGBA16F`，零多余 f32 中间拷贝）。
//!
//! 原生覆盖全部 OpenEXR 压缩模式（Uncompressed / RLE / ZIPS / ZIP / PIZ / PXR24 / B44 / B44A / DWAA / DWAB）、
//! Scanline / Tiled / Multi-part、任意 `LineOrder` 与自定义 `chromaticities` 色度原色矩阵变换。

use std::io::Cursor;
use std::sync::atomic::AtomicBool;

use exr::block::lines::LineIndex;
use exr::block::reader::ChunksReader;
use exr::math::Vec2;
use exr::meta::attribute::{ChannelDescription, SampleType};
use exr::meta::header::Header;
use exr::meta::MetaData;
use half::f16;
use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::math::{
    chromaticities_to_rec709_matrix, mul_mat3, sanitize_f32_for_f16, MAT3_IDENTITY,
};
use super::{HdrKind, HdrLinearImage, HdrMetadata, LinearColorSpace};

const MAX_EXR_CHANNELS: usize = crate::media::decode::MAX_DECODE_CHANNELS;

#[derive(Debug, Clone, Copy, Default)]
struct SelectedChannels {
    r: Option<usize>,
    g: Option<usize>,
    b: Option<usize>,
    a: Option<usize>,
    y: Option<usize>,
}

impl SelectedChannels {
    fn has_full_rgb(self) -> bool {
        self.r.is_some() && self.g.is_some() && self.b.is_some()
    }

    fn has_any_rgb(self) -> bool {
        self.r.is_some() || self.g.is_some() || self.b.is_some()
    }

    fn has_color_or_luma(self) -> bool {
        self.has_any_rgb() || self.y.is_some()
    }
}

fn header_bit_depth(hdr: &Header) -> u8 {
    if hdr.channels.list.iter().any(|c| c.sample_type == SampleType::F32) {
        32
    } else {
        16
    }
}

fn header_profile_label(hdr: &Header) -> String {
    if hdr.shared_attributes.chromaticities.is_some() {
        "Linear EXR (Custom Chromaticities)".to_string()
    } else {
        "Linear EXR (Rec.709)".to_string()
    }
}

/// 快速探测 OpenEXR 元信息（仅解析头部，零像素解压）。
pub fn probe_exr_metadata(bytes: &[u8]) -> Option<HdrMetadata> {
    let meta = MetaData::read_from_buffered(Cursor::new(bytes), false).ok()?;
    let hdr = meta.headers.iter().find(|h| !h.deep).or_else(|| meta.headers.first())?;
    Some(HdrMetadata {
        kind: HdrKind::SceneLinear,
        bit_depth: header_bit_depth(hdr),
        profile_label: header_profile_label(hdr),
        max_nits: 1000.0,
    })
}

/// 按命名图层前缀分组匹配 RGBA/Y 通道，严禁跨不同命名图层混拼通道。
fn select_coherent_channels(channels: &[ChannelDescription]) -> Option<SelectedChannels> {
    let mut groups: Vec<(&[u8], SelectedChannels)> = Vec::new();
    for (idx, ch) in channels.iter().enumerate() {
        let raw = ch.name.bytes();
        let (prefix, tail) = match raw.iter().rposition(|&b| b == b'.') {
            Some(dot) => (&raw[..dot], &raw[dot + 1..]),
            None => (&b""[..], raw),
        };
        let slot = match tail {
            b"R" | b"r" => 0,
            b"G" | b"g" => 1,
            b"B" | b"b" => 2,
            b"A" | b"a" => 3,
            b"Y" | b"y" => 4,
            _ => continue,
        };
        let entry = match groups.iter_mut().find(|(p, _)| *p == prefix) {
            Some((_, sel)) => sel,
            None => {
                groups.push((prefix, SelectedChannels::default()));
                &mut groups.last_mut().unwrap().1
            }
        };
        match slot {
            0 => {
                entry.r.get_or_insert(idx);
            }
            1 => {
                entry.g.get_or_insert(idx);
            }
            2 => {
                entry.b.get_or_insert(idx);
            }
            3 => {
                entry.a.get_or_insert(idx);
            }
            4 => {
                entry.y.get_or_insert(idx);
            }
            _ => {}
        }
    }

    let root = groups.iter().find(|(p, _)| p.is_empty()).map(|(_, s)| *s);
    if let Some(r) = root.filter(|s| s.has_full_rgb()) {
        return Some(r);
    }
    if let Some((_, sel)) = groups.iter().find(|(_, s)| s.has_full_rgb()) {
        return Some(*sel);
    }
    if let Some(r) = root.filter(|s| s.has_color_or_luma()) {
        return Some(r);
    }
    if let Some((_, sel)) = groups.iter().find(|(_, s)| s.y.is_some()) {
        return Some(*sel);
    }
    groups.into_iter().map(|(_, s)| s).find(|s| s.has_any_rgb())
}

/// 解码 OpenEXR 为线性 scRGB `RGBA16F`（直读块行写入 `f16`，无整帧 f32 冗余缓冲）。
pub fn decode_exr(bytes: &[u8]) -> MiaoResult<HdrLinearImage> {
    decode_exr_cancellable(bytes, None)
}

/// 可取消版 OpenEXR 解码：优先复用当前线程所在前台预算池（Preview / ThumbFg），绝不被后台转码阻塞。
pub fn decode_exr_cancellable(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrLinearImage> {
    let reader = exr::block::read(Cursor::new(bytes), false)
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 头解析失败: {e}")))?;

    let headers = reader.headers();
    if headers.is_empty() {
        return Err(MiaoError::DecodeFailed("OpenEXR 不包含任何图层".into()));
    }
    if headers.iter().all(|h| h.deep) {
        return Err(MiaoError::DecodeFailed("OpenEXR 深像素（Deep Data）暂不支持".into()));
    }

    let (layer_idx, selected) = headers
        .iter()
        .enumerate()
        .filter(|(_, h)| !h.deep)
        .find_map(|(idx, h)| select_coherent_channels(&h.channels.list).map(|sel| (idx, sel)))
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 缺少同图层 RGB 或 Y 亮度通道".into()))?;

    let hdr = &headers[layer_idx];
    if hdr.channels.list.len() > MAX_EXR_CHANNELS {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 通道数超限：{}（上限 {MAX_EXR_CHANNELS}）",
            hdr.channels.list.len()
        )));
    }
    if hdr.channels.list.iter().any(|c| c.sampling != Vec2(1, 1)) {
        return Err(MiaoError::DecodeFailed("OpenEXR 色度子采样通道暂不支持".into()));
    }

    let w = u32::try_from(hdr.layer_size.width())
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR 宽度溢出".into()))?;
    let h = u32::try_from(hdr.layer_size.height())
        .map_err(|_| MiaoError::DecodeFailed("OpenEXR 高度溢出".into()))?;
    let pixel_count = crate::media::decode::validate_decode_dims(w, h, "OpenEXR")?;
    let rgba16f_bytes = pixel_count
        .checked_mul(8)
        .ok_or_else(|| MiaoError::DecodeFailed("OpenEXR 像素缓冲尺寸溢出".into()))?;
    if rgba16f_bytes > crate::media::decode::MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "OpenEXR 像素缓冲尺寸超限：{rgba16f_bytes} bytes"
        )));
    }

    let bit_depth = header_bit_depth(hdr);
    let profile_label = header_profile_label(hdr);
    let chrom_mat = hdr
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

    let use_luma = !selected.has_any_rgb();
    let channel_slots: Vec<Option<u8>> = (0..hdr.channels.list.len())
        .map(|idx| {
            if Some(idx) == selected.r {
                Some(0)
            } else if Some(idx) == selected.g {
                Some(1)
            } else if Some(idx) == selected.b {
                Some(2)
            } else if Some(idx) == selected.a {
                Some(3)
            } else if use_luma && Some(idx) == selected.y {
                Some(4)
            } else {
                None
            }
        })
        .collect();
    let channel_types: Vec<SampleType> = hdr.channels.list.iter().map(|c| c.sample_type).collect();

    let _budget = crate::media::mem_budget::active_decode_budget(
        crate::media::mem_budget::BudgetPool::Preview,
    )
    .acquire_cancellable(rgba16f_bytes, cancel, "OpenEXR 解码任务已取消")?;
    let one_f16 = f16::from_f32(1.0).to_bits();
    let mut rgba16f = vec![0u16; pixel_count * 4];
    for px in rgba16f.chunks_exact_mut(4) {
        px[3] = one_f16;
    }

    let (w_usize, h_usize) = (w as usize, h as usize);
    let chunks_reader = reader
        .filter_chunks(false, |_, tile, block| {
            block.layer == layer_idx && tile.is_largest_resolution_level()
        })
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 块索引表读取失败: {e}")))?;

    chunks_reader
        .decompress_parallel(false, |meta, block| {
            let layer_hdr = &meta.headers[block.index.layer];
            for (byte_range, line_idx) in LineIndex::lines_in_block(block.index, &layer_hdr.channels)
            {
                let Some(slot) = channel_slots.get(line_idx.channel).copied().flatten() else {
                    continue;
                };
                let sample_type = channel_types[line_idx.channel];
                let Some(raw_line) = block.data.get(byte_range) else {
                    return Err(exr::error::Error::Invalid("exr block line range".into()));
                };
                let y = line_idx.position.y();
                let x0 = line_idx.position.x();
                let count = line_idx.sample_count;
                if y >= h_usize || x0.checked_add(count).is_none_or(|end| end > w_usize) {
                    continue;
                }
                let row_dst = &mut rgba16f[(y * w_usize + x0) * 4..(y * w_usize + x0 + count) * 4];
                write_exr_line_to_f16(raw_line, sample_type, slot, one_f16, row_dst);
            }
            Ok(())
        })
        .map_err(|e| MiaoError::DecodeFailed(format!("OpenEXR 像素解压失败: {e}")))?;

    if chrom_mat != MAT3_IDENTITY {
        rgba16f.par_chunks_exact_mut(4).for_each(|px| {
            let mapped = mul_mat3(
                &chrom_mat,
                [
                    f16::from_bits(px[0]).to_f32(),
                    f16::from_bits(px[1]).to_f32(),
                    f16::from_bits(px[2]).to_f32(),
                ],
            );
            px[0] = f16::from_f32(sanitize_f32_for_f16(mapped[0])).to_bits();
            px[1] = f16::from_f32(sanitize_f32_for_f16(mapped[1])).to_bits();
            px[2] = f16::from_f32(sanitize_f32_for_f16(mapped[2])).to_bits();
        });
    }

    Ok(HdrLinearImage {
        width: w,
        height: h,
        kind: HdrKind::SceneLinear,
        color_space: LinearColorSpace::ScRgb,
        rgba16f,
        bit_depth,
        max_nits: 1000.0,
        profile_label,
    })
}

fn write_exr_line_to_f16(
    raw_line: &[u8],
    sample_type: SampleType,
    slot: u8,
    one_f16: u16,
    row_dst: &mut [u16],
) {
    #[inline]
    fn write_slot(px: &mut [u16], slot: u8, bits: u16) {
        if slot == 4 {
            px[0..3].fill(bits);
        } else {
            px[usize::from(slot)] = bits;
        }
    }

    match sample_type {
        SampleType::F16 => {
            for (src, px) in raw_line.chunks_exact(2).zip(row_dst.chunks_exact_mut(4)) {
                let raw_bits = u16::from_ne_bytes([src[0], src[1]]);
                let bits = if (raw_bits & 0x7C00) == 0x7C00 {
                    if slot == 3 { one_f16 } else { 0u16 }
                } else if slot == 3 {
                    let a = f16::from_bits(raw_bits).to_f32();
                    f16::from_f32(if a.is_finite() { a.clamp(0.0, 1.0) } else { 1.0 }).to_bits()
                } else {
                    raw_bits
                };
                write_slot(px, slot, bits);
            }
        }
        SampleType::F32 => {
            for (src, px) in raw_line.chunks_exact(4).zip(row_dst.chunks_exact_mut(4)) {
                let val = f32::from_ne_bytes([src[0], src[1], src[2], src[3]]);
                let f = if slot == 3 {
                    if val.is_finite() { val.clamp(0.0, 1.0) } else { 1.0 }
                } else {
                    sanitize_f32_for_f16(val)
                };
                write_slot(px, slot, f16::from_f32(f).to_bits());
            }
        }
        SampleType::U32 => {
            for (src, px) in raw_line.chunks_exact(4).zip(row_dst.chunks_exact_mut(4)) {
                let val = u32::from_ne_bytes([src[0], src[1], src[2], src[3]]) as f32 / u32::MAX as f32;
                let f = if slot == 3 { val.clamp(0.0, 1.0) } else { sanitize_f32_for_f16(val) };
                write_slot(px, slot, f16::from_f32(f).to_bits());
            }
        }
    }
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

    #[test]
    fn coherent_layer_selection_never_mixes_named_layers() {
        let make = |name: &str| ChannelDescription::new(name, SampleType::F16, false);
        let channels = vec![
            make("alpha_mask.A"),
            make("beauty.B"),
            make("beauty.G"),
            make("beauty.R"),
            make("diffuse.R"),
        ];
        let sel = select_coherent_channels(&channels).expect("should pick beauty layer");
        assert_eq!(sel.b, Some(1));
        assert_eq!(sel.g, Some(2));
        assert_eq!(sel.r, Some(3));
        assert_eq!(sel.a, None, "绝不能把 alpha_mask.A 混入 beauty 图层");
    }
}
