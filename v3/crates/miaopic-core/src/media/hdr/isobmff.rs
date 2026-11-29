//! ISOBMFF（AVIF / HEIF / HEIC / JPEG XL 容器 / CR3）纯 Rust 头部与 HDR 元数据解析器。
//!
//! 零外部依赖解析关键 Box：
//! - `ftyp`：区分 AVIF / HEIC / HEIF / JXL / CR3 品牌
//! - `meta` → `iprp` → `ipco`：
//!   - `ispe`：主图宽高
//!   - `pixi`：通道位深（8 / 10 / 12-bit）
//!   - `colr`（`nclx`）：CICP 原色 + 传输函数（16=PQ / 18=HLG / 8=Linear）
//!   - `mdcv` / `clli`：母版显示峰白与最大内容亮度
//!   - `auxC`：苹果私有 HDR 增益图 `urn:com:apple:photo:2020:aux:hdrgainmap`
//! - `tmap` / `jhgm`：ISO 21496-1 / JPEG XL 增益图标志

use super::math::{Cicp, ColorPrimaries, TransferFunction};
use super::{HdrKind, HdrMetadata};

/// ISOBMFF 头部探测结果。
#[derive(Debug, Clone, Default)]
pub struct IsobmffProbe {
    pub width: u32,
    pub height: u32,
    /// `irot` 旋转角（0=0°, 1=90° CCW, 2=180°, 3=270° CCW）
    pub rotation_quarter_turns: u8,
    pub bit_depth: u8,
    pub cicp: Option<Cicp>,
    pub has_gain_map: bool,
    pub is_apple_gain_map: bool,
    pub max_nits: f32,
}

impl IsobmffProbe {
    /// 返回应用 `irot` 旋转后的真实显示宽高（宽/高均 > 0 时有效）。
    pub fn effective_dimensions(&self) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        if self.rotation_quarter_turns == 1 || self.rotation_quarter_turns == 3 {
            Some((self.height, self.width))
        } else {
            Some((self.width, self.height))
        }
    }
    pub fn to_hdr_metadata(&self, format_tag: &str) -> Option<HdrMetadata> {
        let bit_depth = if self.bit_depth > 0 { self.bit_depth } else { 10 };
        if self.has_gain_map {
            let label = if self.is_apple_gain_map {
                format!("{format_tag} (Apple HDR Gain Map)")
            } else {
                format!("{format_tag} (ISO 21496-1 Gain Map)")
            };
            return Some(HdrMetadata {
                kind: HdrKind::GainMap,
                bit_depth,
                profile_label: label,
                max_nits: if self.max_nits > 203.0 {
                    self.max_nits
                } else {
                    1000.0
                },
            });
        }
        if let Some(c) = self.cicp {
            if c.is_hdr() {
                let kind = match c.transfer {
                    TransferFunction::Pq => HdrKind::DisplayPQ,
                    TransferFunction::Hlg => HdrKind::DisplayHLG,
                    TransferFunction::Linear => HdrKind::SceneLinear,
                    _ => HdrKind::None,
                };
                return Some(HdrMetadata {
                    kind,
                    bit_depth,
                    profile_label: format!("{format_tag} ({})", c.profile_label()),
                    max_nits: if self.max_nits > 203.0 {
                        self.max_nits
                    } else {
                        1000.0
                    },
                });
            }
        }
        None
    }
}

/// 扫描 ISOBMFF（AVIF / HEIC / HEIF / JXL 容器）顶层及 `meta` 盒子，提取 HDR 属性。
pub fn probe_isobmff(bytes: &[u8]) -> IsobmffProbe {
    let mut probe = IsobmffProbe::default();
    if bytes.len() < 12 {
        return probe;
    }
    walk_boxes(bytes, 0, &mut probe);

    // 额外快速子串扫描（部分 HEIC / AVIF 将 auxC / tmap 嵌套在 iref/pitm/ilst 内部）
    if !probe.has_gain_map {
        let scan_len = bytes.len().min(512 * 1024);
        let head = &bytes[..scan_len];
        if contains_bytes(head, b"urn:com:apple:photo:2020:aux:hdrgainmap") {
            probe.has_gain_map = true;
            probe.is_apple_gain_map = true;
        } else if contains_bytes(head, b"urn:iso:std:iso:ts:21496:-1")
            || contains_bytes(head, b"tmap")
            || contains_bytes(head, b"jhgm")
        {
            probe.has_gain_map = true;
        }
    }
    probe
}

/// 探测 JPEG XL（裸码流 `FF 0A` 或 ISOBMFF 容器）中的 HDR 属性。
pub fn probe_jxl(bytes: &[u8]) -> Option<HdrMetadata> {
    if bytes.len() >= 12 && &bytes[0..12] == b"\x00\x00\x00\x0CJXL \r\n\x87\n" {
        let p = probe_isobmff(bytes);
        if let Some(m) = p.to_hdr_metadata("JPEG XL") {
            return Some(m);
        }
    }
    // 裸码流若无法在头部拿到明确 CICP，返回 None（交由解码阶段按像素/元数据确定）
    None
}

/// 递归遍历 ISOBMFF 盒子（限制递归深度防畸形文件栈溢出）。
fn walk_boxes(data: &[u8], depth: u8, out: &mut IsobmffProbe) {
    if depth > 6 {
        return;
    }
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type = &data[pos + 4..pos + 8];
        let (hdr_len, box_size) = if size32 == 1 {
            if pos + 16 > data.len() {
                break;
            }
            let sz64 = u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap());
            (16usize, sz64 as usize)
        } else if size32 == 0 {
            (8usize, data.len() - pos)
        } else {
            (8usize, size32 as usize)
        };

        if box_size < hdr_len || pos + box_size > data.len() {
            break;
        }
        let body = &data[pos + hdr_len..pos + box_size];

        match box_type {
            b"meta" => {
                // FullBox: 4 字节 version + flags
                if body.len() > 4 {
                    walk_boxes(&body[4..], depth + 1, out);
                }
            }
            b"iprp" | b"ipco" | b"dinf" | b"moov" | b"trak" | b"mdia" => {
                walk_boxes(body, depth + 1, out);
            }
            b"ispe" => parse_ispe(body, out),
            b"irot" => parse_irot(body, out),
            b"pixi" => parse_pixi(body, out),
            b"colr" => parse_colr(body, out),
            b"clli" => parse_clli(body, out),
            b"mdcv" => parse_mdcv(body, out),
            b"auxC" => parse_auxc(body, out),
            b"tmap" | b"jhgm" => {
                out.has_gain_map = true;
            }
            _ => {}
        }

        pos += box_size;
    }
}

fn parse_ispe(body: &[u8], out: &mut IsobmffProbe) {
    // FullBox: version(1) + flags(3) + width(4) + height(4)
    if body.len() >= 12 {
        let w = u32::from_be_bytes(body[4..8].try_into().unwrap());
        let h = u32::from_be_bytes(body[8..12].try_into().unwrap());
        if w > 0 && h > 0 {
            let area = u64::from(w) * u64::from(h);
            let cur_area = u64::from(out.width) * u64::from(out.height);
            // 按像素面积取最大主画布（避免平铺 tile / 缩略图 ispe 干扰，也避免单边相等时误拒）
            if area > cur_area {
                out.width = w;
                out.height = h;
            }
        }
    }
}

fn parse_irot(body: &[u8], out: &mut IsobmffProbe) {
    // 非 FullBox：仅 1 字节，低 2 bit 为逆时针 90° 旋转步数（0..=3）
    if let Some(&b) = body.first() {
        out.rotation_quarter_turns = b & 0x03;
    }
}

fn parse_pixi(body: &[u8], out: &mut IsobmffProbe) {
    // FullBox: version(1) + flags(3) + num_channels(1) + bits_per_channel[n]
    if body.len() >= 6 {
        let n = body[4] as usize;
        if body.len() >= 5 + n {
            for &b in &body[5..5 + n] {
                if b > out.bit_depth && b <= 32 {
                    out.bit_depth = b;
                }
            }
        }
    }
}

fn parse_colr(body: &[u8], out: &mut IsobmffProbe) {
    if body.len() < 4 {
        return;
    }
    match &body[0..4] {
        b"nclx" if body.len() >= 11 => {
            let primaries = u16::from_be_bytes([body[4], body[5]]) as u8;
            let transfer = u16::from_be_bytes([body[6], body[7]]) as u8;
            let matrix = u16::from_be_bytes([body[8], body[9]]) as u8;
            let full_range = (body[10] & 0x80) != 0;
            let cicp = Cicp::from_raw(primaries, transfer, matrix, full_range);
            // 若已有 HDR CICP，不被辅助图（如 sRGB 缩略图）覆盖
            if cicp.is_hdr() || out.cicp.is_none() {
                out.cicp = Some(cicp);
            }
        }
        b"prof" | b"rICC" if out.cicp.is_none() => {
            let lower = String::from_utf8_lossy(&body[4..]).to_ascii_lowercase();
            let transfer = if lower.contains("2084") || lower.contains("pq") {
                Some(TransferFunction::Pq)
            } else if lower.contains("hlg") || lower.contains("b67") {
                Some(TransferFunction::Hlg)
            } else {
                None
            };
            if let Some(tf) = transfer {
                let primaries = if lower.contains("2020") || lower.contains("2100") {
                    ColorPrimaries::Bt2020
                } else if lower.contains("p3") {
                    ColorPrimaries::DisplayP3
                } else {
                    ColorPrimaries::Bt709
                };
                out.cicp = Some(Cicp {
                    primaries,
                    transfer: tf,
                    matrix_coeffs: 0,
                    full_range: true,
                });
            }
        }
        _ => {}
    }
}

fn parse_clli(body: &[u8], out: &mut IsobmffProbe) {
    if body.len() >= 4 {
        let max_cll = u16::from_be_bytes([body[0], body[1]]) as f32;
        if max_cll > out.max_nits {
            out.max_nits = max_cll.min(10_000.0);
        }
    }
}

fn parse_mdcv(body: &[u8], out: &mut IsobmffProbe) {
    // 6*2 (RGB primaries) + 2*2 (WP) + 4 (max_lum, 1/10000 nits) + 4 (min_lum) = 24 bytes
    if body.len() >= 20 {
        let max_lum = u32::from_be_bytes(body[16..20].try_into().unwrap()) as f32 / 10_000.0;
        if max_lum > out.max_nits {
            out.max_nits = max_lum.min(10_000.0);
        }
    }
}

fn parse_auxc(body: &[u8], out: &mut IsobmffProbe) {
    if body.len() <= 4 {
        return;
    }
    let urn = String::from_utf8_lossy(&body[4..]);
    if urn.contains("hdrgainmap") {
        out.has_gain_map = true;
        out.is_apple_gain_map = true;
    } else if urn.contains("21496") {
        out.has_gain_map = true;
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}
