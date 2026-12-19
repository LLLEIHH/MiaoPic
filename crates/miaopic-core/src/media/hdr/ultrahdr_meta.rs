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

pub(super) fn locate_gain_map(bytes: &[u8]) -> Option<(GainMapParams, &[u8])> {
    if bytes.len() < 32 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let (mut params, mut has_params, mut mpf_offset) = (GainMapParams::default(), false, None);
    let primary_has = inspect_gain_map_markers(bytes, &mut params, &mut has_params, Some(&mut mpf_offset));
    if !(primary_has || has_params || mpf_offset.is_some()) {
        return None;
    }

    let gm_start = mpf_offset
        .filter(|&o| o + 4 < bytes.len() && bytes[o] == 0xFF && bytes[o + 1] == 0xD8)
        .or_else(|| {
            let start = find_jpeg_eoi(bytes, false)?;
            (start..bytes.len().saturating_sub(3))
                .find(|&i| bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF)
        })?;
    let gm_slice = &bytes[gm_start..];
    let gm_has = inspect_gain_map_markers(gm_slice, &mut params, &mut has_params, None);
    (primary_has || gm_has || has_params).then_some((params, gm_slice))
}

/// 定位 JPEG 流首个 EOI（`FF D9`）之后的结束偏移；`strict_markers` 用于 RAW 内嵌 JPEG 严格扫描。
pub(crate) fn find_jpeg_eoi(bytes: &[u8], strict_markers: bool) -> Option<usize> {
    let mut pos = 2usize;
    while pos + 4 <= bytes.len() {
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
    mut mpf_slot: Option<&mut Option<usize>>,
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
                if let Some(off) = parse_mpf_second_image_offset(mpf, seg.payload_start + 4) {
                    *slot = Some(off);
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

fn parse_mpf_second_image_offset(tiff: &[u8], mpf_base_offset: usize) -> Option<usize> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[0..4] {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let rd16 = |o: usize| -> Option<u16> {
        let b: [u8; 2] = tiff.get(o..o + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let rd32 = |o: usize| -> Option<u32> {
        let b: [u8; 4] = tiff.get(o..o + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd_off = rd32(4)? as usize;
    for i in 0..rd16(ifd_off)? as usize {
        let e = ifd_off + 2 + i * 12;
        if rd16(e)? == 0xB002 && rd32(e + 4)? >= 32 {
            let rel_off = rd32((rd32(e + 8)? as usize).checked_add(24)?)? as usize;
            if rel_off > 0 {
                return mpf_base_offset.checked_add(rel_off);
            }
        }
    }
    None
}
