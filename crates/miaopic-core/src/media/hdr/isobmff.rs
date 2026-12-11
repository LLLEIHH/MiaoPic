//! ISOBMFF（AVIF / HEIF / HEIC / JPEG XL 容器 / CR3）纯 Rust 头部与 HDR 元数据解析器。

use super::math::Cicp;
use super::{HdrKind, HdrMetadata};

#[derive(Debug, Clone, Default)]
pub struct IsobmffProbe {
    pub width: u32,
    pub height: u32,
    /// `irot` 旋转角（0=0°, 1=90° CCW, 2=180°, 3=270° CCW）
    pub rotation_quarter_turns: u8,
    /// `imir` 镜像轴（`Some(0)`=上下翻转，`Some(1)`=左右翻转）
    pub mirror_axis: Option<u8>,
    pub bit_depth: u8,
    pub cicp: Option<Cicp>,
    pub icc_profile: Option<Vec<u8>>,
    pub has_gain_map: bool,
    pub is_apple_gain_map: bool,
    pub max_nits: f32,
}

impl IsobmffProbe {
    pub fn effective_dimensions(&self) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        if matches!(self.rotation_quarter_turns, 1 | 3) {
            Some((self.height, self.width))
        } else {
            Some((self.width, self.height))
        }
    }

    pub fn to_hdr_metadata(&self, format_tag: &str) -> Option<HdrMetadata> {
        let bit_depth = if self.bit_depth > 0 { self.bit_depth } else { 10 };
        let max_nits = if self.max_nits > 203.0 { self.max_nits } else { 1000.0 };
        if self.has_gain_map {
            let suffix = if self.is_apple_gain_map { "Apple HDR Gain Map" } else { "ISO 21496-1 Gain Map" };
            return Some(HdrMetadata {
                kind: HdrKind::GainMap,
                bit_depth,
                profile_label: format!("{format_tag} ({suffix})"),
                max_nits,
            });
        }
        let c = self.cicp.filter(|c| c.is_hdr())?;
        Some(HdrMetadata {
            kind: HdrKind::from_transfer(c.transfer),
            bit_depth,
            profile_label: format!("{format_tag} ({})", c.profile_label()),
            max_nits,
        })
    }
}

/// 扫描 ISOBMFF（AVIF / HEIC / HEIF / JXL 容器）顶层及 `meta` 盒子，提取 HDR 属性。
pub fn probe_isobmff(bytes: &[u8]) -> IsobmffProbe {
    let mut probe = IsobmffProbe::default();
    if bytes.len() < 12 {
        return probe;
    }
    walk_boxes(bytes, 0, &mut probe);

    if !probe.has_gain_map {
        let head = &bytes[..bytes.len().min(512 * 1024)];
        if contains_bytes(head, b"urn:com:apple:photo:2020:aux:hdrgainmap") {
            probe.has_gain_map = true;
            probe.is_apple_gain_map = true;
        } else if contains_bytes(head, b"urn:iso:std:iso:ts:21496:-1") {
            probe.has_gain_map = true;
        }
    }
    probe
}

pub fn probe_jxl(bytes: &[u8]) -> Option<HdrMetadata> {
    if bytes.starts_with(b"\x00\x00\x00\x0CJXL \r\n\x87\n") {
        return probe_isobmff(bytes).to_hdr_metadata("JPEG XL");
    }
    None
}

fn walk_boxes(data: &[u8], depth: u8, out: &mut IsobmffProbe) {
    if depth > 6 {
        return;
    }
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type = &data[pos + 4..pos + 8];
        let (hdr_len, box_size) = match size32 {
            1 => {
                if pos.checked_add(16).is_none_or(|e| e > data.len()) {
                    break;
                }
                let Ok(sz) = usize::try_from(u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap())) else {
                    break;
                };
                (16usize, sz)
            }
            0 => (8usize, data.len() - pos),
            n => (8usize, n as usize),
        };
        let Some(box_end) = pos.checked_add(box_size) else { break };
        if box_size < hdr_len || box_end > data.len() {
            break;
        }
        let body = &data[pos + hdr_len..box_end];

        match box_type {
            b"meta" if body.len() > 4 => walk_boxes(&body[4..], depth + 1, out),
            b"iprp" | b"ipco" | b"dinf" | b"moov" | b"trak" | b"mdia" => walk_boxes(body, depth + 1, out),
            b"ispe" if body.len() >= 12 => {
                let w = u32::from_be_bytes(body[4..8].try_into().unwrap());
                let h = u32::from_be_bytes(body[8..12].try_into().unwrap());
                if w > 0 && h > 0 && u64::from(w) * u64::from(h) > u64::from(out.width) * u64::from(out.height) {
                    out.width = w;
                    out.height = h;
                }
            }
            b"irot" => {
                if let Some(&b) = body.first() {
                    out.rotation_quarter_turns = b & 0x03;
                }
            }
            b"imir" => {
                if let Some(&b) = body.first() {
                    out.mirror_axis = Some(b & 0x01);
                }
            }
            b"pixi" if body.len() >= 6 => {
                let n = body[4] as usize;
                if body.len() >= 5 + n {
                    for &b in &body[5..5 + n] {
                        if b > out.bit_depth && b <= 32 {
                            out.bit_depth = b;
                        }
                    }
                }
            }
            b"colr" if body.len() >= 4 => match &body[0..4] {
                b"nclx" if body.len() >= 11 => {
                    let cicp = Cicp::from_raw(
                        u16::from_be_bytes([body[4], body[5]]) as u8,
                        u16::from_be_bytes([body[6], body[7]]) as u8,
                        u16::from_be_bytes([body[8], body[9]]) as u8,
                        (body[10] & 0x80) != 0,
                    );
                    if cicp.is_hdr() || out.cicp.is_none() {
                        out.cicp = Some(cicp);
                    }
                }
                b"prof" | b"rICC" => {
                    let icc = &body[4..];
                    if out.icc_profile.is_none() && icc.len() >= 128 && &icc[36..40] == b"acsp" {
                        out.icc_profile = Some(icc.to_vec());
                    }
                    if out.cicp.is_none() {
                        out.cicp = super::detect_hdr_from_icc_profile(icc);
                    }
                }
                _ => {}
            },
            b"clli" if body.len() >= 4 => {
                let max_cll = u16::from_be_bytes([body[0], body[1]]) as f32;
                if max_cll > out.max_nits {
                    out.max_nits = max_cll.min(10_000.0);
                }
            }
            b"mdcv" if body.len() >= 20 => {
                let max_lum = u32::from_be_bytes(body[16..20].try_into().unwrap()) as f32 / 10_000.0;
                if max_lum > out.max_nits {
                    out.max_nits = max_lum.min(10_000.0);
                }
            }
            b"auxC" if body.len() > 4 => {
                let urn = String::from_utf8_lossy(&body[4..]);
                if urn.contains("hdrgainmap") {
                    out.has_gain_map = true;
                    out.is_apple_gain_map = true;
                } else if urn.contains("21496") {
                    out.has_gain_map = true;
                }
            }
            b"tmap" | b"jhgm" => out.has_gain_map = true,
            _ => {}
        }
        pos += box_size;
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.len() >= needle.len() && haystack.windows(needle.len()).any(|w| w == needle)
}
