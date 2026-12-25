//! Ultra HDR JPEG 头部扫描：XMP `hdrgm`、ISO 21496-1 二进制 APP2 与 MPF 偏移表解析。

use std::ops::ControlFlow;

use ultrahdr_core::{parse_iso21496_fmt, Iso21496Format};

use crate::media::decode::for_each_jpeg_marker;

#[derive(Debug, Clone)]
pub struct GainMapParams {
    pub gain_map_min: [f32; 3],
    pub gain_map_max: [f32; 3],
    pub gamma: [f32; 3],
    pub offset_sdr: [f32; 3],
    pub offset_hdr: [f32; 3],
    pub hdr_capacity_min: f32,
    pub hdr_capacity_max: f32,
}

impl Default for GainMapParams {
    fn default() -> Self {
        Self {
            gain_map_min: [0.0; 3],
            gain_map_max: [2.0; 3],
            gamma: [1.0; 3],
            offset_sdr: [1.0 / 64.0; 3],
            offset_hdr: [1.0 / 64.0; 3],
            hdr_capacity_min: 0.0,
            hdr_capacity_max: 2.0,
        }
    }
}

impl GainMapParams {
    pub fn max_boost(&self) -> f32 {
        2.0_f32.powf(self.hdr_capacity_max.max(self.gain_map_max[0]).clamp(0.0, 6.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MpfImageEntry {
    mp_type: u32,
    abs_offset: usize,
    size: usize,
}

const MPF_TYPE_LARGE_THUMB_VGA: u32 = 0x010001;
const MPF_TYPE_LARGE_THUMB_FHD: u32 = 0x010002;

pub(super) fn locate_gain_map(bytes: &[u8]) -> Option<(GainMapParams, &[u8])> {
    if bytes.len() < 32 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let (mut params, mut has_params, mut mpf_entries) =
        (GainMapParams::default(), false, Vec::new());
    let primary_has =
        inspect_gain_map_markers(bytes, &mut params, &mut has_params, Some(&mut mpf_entries));
    if !(primary_has || has_params || !mpf_entries.is_empty()) {
        return None;
    }

    let entry_slice = |entry: MpfImageEntry| -> Option<&[u8]> {
        if entry.abs_offset.checked_add(4).is_none_or(|e| e > bytes.len())
            || bytes[entry.abs_offset] != 0xFF
            || bytes[entry.abs_offset + 1] != 0xD8
        {
            return None;
        }
        if entry.size >= 4 {
            if let Some(end) = entry
                .abs_offset
                .checked_add(entry.size)
                .filter(|&end| end <= bytes.len())
            {
                return Some(&bytes[entry.abs_offset..end]);
            }
        }
        Some(&bytes[entry.abs_offset..])
    };

    // 1) 优先在全部 MPF 次级条目中匹配携带明确 Gain Map XMP / ISO 21496-1 标记的条目，
    //    避免把 Entry #1 的大缩略图（Large Thumbnail）误当成 Gain Map。
    let mut non_thumb_fallback: Option<&[u8]> = None;
    let mut any_mpf_fallback: Option<&[u8]> = None;
    for entry in mpf_entries {
        let Some(slice) = entry_slice(entry) else {
            continue;
        };
        let mut cand_params = params.clone();
        let mut cand_has = has_params;
        let gm_has = inspect_gain_map_markers(slice, &mut cand_params, &mut cand_has, None);
        if gm_has {
            return Some((cand_params, slice));
        }
        if any_mpf_fallback.is_none() {
            any_mpf_fallback = Some(slice);
        }
        if non_thumb_fallback.is_none()
            && !matches!(entry.mp_type, MPF_TYPE_LARGE_THUMB_VGA | MPF_TYPE_LARGE_THUMB_FHD)
        {
            non_thumb_fallback = Some(slice);
        }
    }

    // 2) 若主图已声明 Gain Map 元数据而次级 JPEG 本身无附加标记，优先取非缩略图 MPF 条目，再退回首个 MPF / EOI 后次级流。
    let gm_slice = non_thumb_fallback.or(any_mpf_fallback).or_else(|| {
        let start = find_jpeg_eoi(bytes, false)?;
        let gm_start = (start..bytes.len().saturating_sub(3))
            .find(|&i| bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF)?;
        Some(&bytes[gm_start..])
    })?;
    let gm_has = inspect_gain_map_markers(gm_slice, &mut params, &mut has_params, None);
    (primary_has || gm_has || has_params).then_some((params, gm_slice))
}

/// 定位 JPEG 流首个 EOI（`FF D9`）之后的结束偏移；`strict_markers` 用于 RAW 内嵌 JPEG 严格扫描。
pub(crate) fn find_jpeg_eoi(bytes: &[u8], strict_markers: bool) -> Option<usize> {
    let mut pos = 2usize;
    while pos + 2 <= bytes.len() {
        if bytes[pos] != 0xFF {
            if strict_markers {
                return None;
            }
            pos += 1;
            continue;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            return None;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xDA {
            // 先跳过 SOS 段头，再严格按 JPEG 字节填充规则扫描熵编码数据，
            // 正确跨越渐进式 JPEG 中的多个 SOS 扫描段及 RSTn 标记，直达真实 EOI (FF D9)
            if pos + 2 > bytes.len() {
                return None;
            }
            let sos_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
            if sos_len < 2 || pos + sos_len > bytes.len() {
                return None;
            }
            pos += sos_len;
            while pos + 1 < bytes.len() {
                if bytes[pos] != 0xFF {
                    pos += 1;
                    continue;
                }
                let mut m = pos + 1;
                while m < bytes.len() && bytes[m] == 0xFF {
                    m += 1;
                }
                if m >= bytes.len() {
                    return None;
                }
                let next = bytes[m];
                if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                    // 0xFF 0x00 字节填充或重启标记，仍在当前扫描段内
                    pos = m + 1;
                    continue;
                }
                // 到达后续真实标记（如 EOI 0xD9 或渐进式下一扫描的 DHT/SOS），交回外层循环解析
                pos = m - 1;
                break;
            }
            continue;
        }
        if marker == 0xD9 {
            return Some(pos);
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        if pos + 2 > bytes.len() {
            return None;
        }
        let len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if len < 2 || pos + len > bytes.len() {
            return None;
        }
        pos += len;
    }
    None
}

fn inspect_gain_map_markers(
    slice: &[u8],
    params: &mut GainMapParams,
    has_params: &mut bool,
    mut mpf_slot: Option<&mut Vec<MpfImageEntry>>,
) -> bool {
    let mut found_hdrgm = false;
    for_each_jpeg_marker(slice, |seg| {
        if seg.marker == 0xE1 {
            if let Some(xmp) = seg
                .payload
                .strip_prefix(b"http://ns.adobe.com/xap/1.0/\0")
                .and_then(|r| std::str::from_utf8(r).ok())
            {
                if xmp.contains("hdrgm:") || xmp.contains("HDRGainMap") || xmp.contains("GainMap") {
                    found_hdrgm = true;
                    if let Some(p) = parse_xmp_hdrgm(xmp) {
                        *params = p;
                        *has_params = true;
                    }
                }
            }
        } else if seg.marker == 0xE2 {
            if let (Some(slot), Some(mpf)) = (mpf_slot.as_deref_mut(), seg.payload.strip_prefix(b"MPF\0")) {
                if let Some(base) = seg.payload_start.checked_add(4) {
                    let entries = parse_mpf_secondary_entries(mpf, base);
                    if !entries.is_empty() {
                        *slot = entries;
                    }
                }
            } else if seg.payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0") {
                found_hdrgm = true;
                if let Ok(iso) = parse_iso21496_fmt(seg.payload, Iso21496Format::JpegApp2BodyWithUrn) {
                    *params = GainMapParams {
                        gain_map_min: std::array::from_fn(|i| iso.channels[i].min as f32),
                        gain_map_max: std::array::from_fn(|i| iso.channels[i].max as f32),
                        gamma: std::array::from_fn(|i| (iso.channels[i].gamma as f32).max(1e-4)),
                        offset_sdr: std::array::from_fn(|i| iso.channels[i].base_offset as f32),
                        offset_hdr: std::array::from_fn(|i| iso.channels[i].alternate_offset as f32),
                        hdr_capacity_min: (iso.base_hdr_headroom as f32).min(iso.alternate_hdr_headroom as f32),
                        hdr_capacity_max: (iso.base_hdr_headroom as f32).max(iso.alternate_hdr_headroom as f32),
                    };
                    *has_params = true;
                }
            }
        }
        ControlFlow::Continue(())
    });
    found_hdrgm
}

fn parse_xmp_hdrgm(xmp: &str) -> Option<GainMapParams> {
    let mut p = GainMapParams::default();
    let mut found = false;
    for (key, dst) in [
        ("hdrgm:GainMapMin", &mut p.gain_map_min),
        ("hdrgm:GainMapMax", &mut p.gain_map_max),
        ("hdrgm:Gamma", &mut p.gamma),
        ("hdrgm:OffsetSDR", &mut p.offset_sdr),
        ("hdrgm:OffsetHDR", &mut p.offset_hdr),
    ] {
        if let Some(v) = extract_xmp_f32_triplet(xmp, key) {
            *dst = v;
            found = true;
        }
    }
    for (key, dst) in [
        ("hdrgm:HDRCapacityMin", &mut p.hdr_capacity_min),
        ("hdrgm:HDRCapacityMax", &mut p.hdr_capacity_max),
    ] {
        if let Some(v) = extract_xmp_f32_scalar(xmp, key) {
            *dst = v;
            found = true;
        }
    }
    (found || xmp.contains("hdrgm:Version")).then_some(p)
}

fn extract_xmp_f32_scalar(xmp: &str, key: &str) -> Option<f32> {
    for (open, close) in [(format!("{key}=\""), '"'), (format!("<{key}>"), '<')] {
        if let Some(idx) = xmp.find(&open) {
            let rest = &xmp[idx + open.len()..];
            if let Some(end) = rest.find(close) {
                if let Ok(v) = rest[..end].trim().parse::<f32>() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn extract_xmp_f32_triplet(xmp: &str, key: &str) -> Option<[f32; 3]> {
    if let Some(v) = extract_xmp_f32_scalar(xmp, key) {
        return Some([v; 3]);
    }
    let (open, close) = (format!("<{key}>"), format!("</{key}>"));
    let start = xmp.find(&open)? + open.len();
    let end = xmp[start..].find(&close)? + start;
    let mut vals = Vec::new();
    let mut cur = &xmp[start..end];
    while let Some(li) = cur.find("<rdf:li>") {
        let rest = &cur[li + 8..];
        let Some(li_end) = rest.find("</rdf:li>") else { break };
        if let Ok(v) = rest[..li_end].trim().parse::<f32>() {
            vals.push(v);
        }
        cur = &rest[li_end + 9..];
    }
    match vals.len() {
        1 => Some([vals[0]; 3]),
        n if n >= 3 => Some([vals[0], vals[1], vals[2]]),
        _ => None,
    }
}

fn parse_mpf_secondary_entries(tiff: &[u8], mpf_base_offset: usize) -> Vec<MpfImageEntry> {
    let mut out = Vec::new();
    if tiff.len() < 8 {
        return out;
    }
    let le = match &tiff[0..4] {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return out,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let end = o.checked_add(2)?;
        let b: [u8; 2] = tiff.get(o..end)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let end = o.checked_add(4)?;
        let b: [u8; 4] = tiff.get(o..end)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let Some(ifd_off) = rd32(4).map(|v| v as usize) else {
        return out;
    };
    let Some(entry_count) = rd16(ifd_off).map(|v| (v as usize).min(256)) else {
        return out;
    };
    for i in 0..entry_count {
        let Some(e) = ifd_off
            .checked_add(2)
            .and_then(|base| i.checked_mul(12).and_then(|off| base.checked_add(off)))
        else {
            break;
        };
        let (Some(tag), Some(byte_count), Some(val_off)) = (
            rd16(e),
            e.checked_add(4).and_then(rd32),
            e.checked_add(8).and_then(rd32),
        ) else {
            break;
        };
        if tag == 0xB002 && byte_count >= 32 {
            let table_off = val_off as usize;
            let num_mp = ((byte_count as usize) / 16).min(16);
            for idx in 1..num_mp {
                let Some(entry_off) = idx
                    .checked_mul(16)
                    .and_then(|off| table_off.checked_add(off))
                else {
                    break;
                };
                let (Some(attr), Some(size), Some(rel_off)) = (
                    rd32(entry_off),
                    entry_off.checked_add(4).and_then(rd32),
                    entry_off.checked_add(8).and_then(rd32),
                ) else {
                    break;
                };
                if rel_off > 0 {
                    if let Some(abs_offset) = mpf_base_offset.checked_add(rel_off as usize) {
                        out.push(MpfImageEntry {
                            mp_type: attr & 0x00FF_FFFF,
                            abs_offset,
                            size: size as usize,
                        });
                    }
                }
            }
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpf_selects_gain_map_entry_over_large_thumbnail_and_guards_ifd_overflow() {
        // 1) 畸形溢出 IFD 偏移不得 panic
        let malformed = [0x49, 0x49, 0x2A, 0x00, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(parse_mpf_secondary_entries(&malformed, usize::MAX - 4).is_empty());

        // 2) 构造 3-entry MPF JPEG：Entry #0 主图，Entry #1 Large Thumbnail (0x010001)，Entry #2 真实 Gain Map (含 hdrgm XMP)
        let thumb_jpeg: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0xAA, 0xBB, 0xFF, 0xD9];
        let xmp_body = b"http://ns.adobe.com/xap/1.0/\0<rdf:RDF hdrgm:Version=\"1.0\" hdrgm:GainMapMax=\"2.5\"/>";
        let mut gm_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        gm_jpeg.extend_from_slice(&((xmp_body.len() + 2) as u16).to_be_bytes());
        gm_jpeg.extend_from_slice(xmp_body);
        gm_jpeg.extend_from_slice(&[0xFF, 0xD9]);

        // 主图含 APP2 MPF 段（固定大小，先占位再回填精确相对偏移）
        let mut mpf_tiff = Vec::new();
        mpf_tiff.extend_from_slice(&[0x49, 0x49, 0x2A, 0x00]); // TIFF LE
        mpf_tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD at 8
        mpf_tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry (0xB002)
        let mp_table_off: u32 = 8 + 2 + 12 + 4;
        mpf_tiff.extend_from_slice(&0xB002u16.to_le_bytes());
        mpf_tiff.extend_from_slice(&7u16.to_le_bytes()); // UNDEFINED
        mpf_tiff.extend_from_slice(&48u32.to_le_bytes()); // 3 entries × 16 bytes
        mpf_tiff.extend_from_slice(&mp_table_off.to_le_bytes());
        mpf_tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

        let mut primary = vec![0xFF, 0xD8, 0xFF, 0xE2];
        let app2_len = (2 + 4 + mpf_tiff.len() + 48) as u16;
        primary.extend_from_slice(&app2_len.to_be_bytes());
        primary.extend_from_slice(b"MPF\0");
        let mpf_base = primary.len();
        let primary_total_len = mpf_base + mpf_tiff.len() + 48 + 2; // + EOI

        let thumb_rel = (primary_total_len - mpf_base) as u32;
        let gm_rel = (primary_total_len + thumb_jpeg.len() - mpf_base) as u32;
        // Entry #0 Primary
        mpf_tiff.extend_from_slice(&0x030000u32.to_le_bytes());
        mpf_tiff.extend_from_slice(&(primary_total_len as u32).to_le_bytes());
        mpf_tiff.extend_from_slice(&0u32.to_le_bytes());
        mpf_tiff.extend_from_slice(&0u32.to_le_bytes());
        // Entry #1 Large Thumbnail (VGA)
        mpf_tiff.extend_from_slice(&MPF_TYPE_LARGE_THUMB_VGA.to_le_bytes());
        mpf_tiff.extend_from_slice(&(thumb_jpeg.len() as u32).to_le_bytes());
        mpf_tiff.extend_from_slice(&thumb_rel.to_le_bytes());
        mpf_tiff.extend_from_slice(&0u32.to_le_bytes());
        // Entry #2 Gain Map
        mpf_tiff.extend_from_slice(&0x000000u32.to_le_bytes());
        mpf_tiff.extend_from_slice(&(gm_jpeg.len() as u32).to_le_bytes());
        mpf_tiff.extend_from_slice(&gm_rel.to_le_bytes());
        mpf_tiff.extend_from_slice(&0u32.to_le_bytes());

        primary.extend_from_slice(&mpf_tiff);
        primary.extend_from_slice(&[0xFF, 0xD9]);
        let mut combined = primary;
        combined.extend_from_slice(&thumb_jpeg);
        combined.extend_from_slice(&gm_jpeg);

        let (params, slice) = locate_gain_map(&combined).expect("应精确定位 Entry #2 Gain Map");
        assert_eq!(slice, gm_jpeg.as_slice(), "不得误选 Entry #1 Large Thumbnail");
        assert!((params.gain_map_max[0] - 2.5).abs() < 1e-4);
    }
}
