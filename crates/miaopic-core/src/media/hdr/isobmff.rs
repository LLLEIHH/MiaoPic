//! ISOBMFF（AVIF / HEIF / HEIC / JPEG XL 容器 / CR3）纯 Rust 头部与 HDR 元数据解析器。

use super::math::Cicp;
use super::{HdrKind, HdrMetadata};

/// ISO/IEC 23008-12 图像变换属性（严格保持 `ipma` 声明顺序，因旋转与镜像不可交换）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsobmffTransform {
    /// `irot` 逆时针旋转（1=90° CCW, 2=180°, 3=270° CCW）
    RotateCcw(u8),
    /// `imir` 镜像翻转（0=上下翻转，1=左右翻转）
    Mirror(u8),
}

#[derive(Debug, Clone, Default)]
pub struct IsobmffProbe {
    pub width: u32,
    pub height: u32,
    /// 末次 `irot` 旋转角（0=0°, 1=90° CCW, 2=180°, 3=270° CCW，保留兼容字段）
    pub rotation_quarter_turns: u8,
    /// 末次 `imir` 镜像轴（`Some(0)`=上下翻转，`Some(1)`=左右翻转，保留兼容字段）
    pub mirror_axis: Option<u8>,
    /// 按 `ipma` 关联顺序记录的完整 `irot` / `imir` 变换序列
    pub transforms: Vec<IsobmffTransform>,
    pub bit_depth: u8,
    pub cicp: Option<Cicp>,
    pub icc_profile: Option<Vec<u8>>,
    pub has_gain_map: bool,
    pub is_apple_gain_map: bool,
    pub max_nits: f32,
}

impl IsobmffProbe {
    /// 返回按 `ipma` 顺序待执行的变换列表（兼容手工构造仅填 `rotation_quarter_turns`/`mirror_axis` 的测试桩）。
    pub fn ordered_transforms(&self) -> Vec<IsobmffTransform> {
        if !self.transforms.is_empty() {
            return self.transforms.clone();
        }
        let mut out = Vec::new();
        let q = self.rotation_quarter_turns & 0x03;
        if q != 0 {
            out.push(IsobmffTransform::RotateCcw(q));
        }
        if let Some(axis) = self.mirror_axis {
            out.push(IsobmffTransform::Mirror(axis & 0x01));
        }
        out
    }

    pub fn has_transforms(&self) -> bool {
        !self.transforms.is_empty()
            || (self.rotation_quarter_turns & 0x03) != 0
            || self.mirror_axis.is_some()
    }

    pub fn swaps_dimensions(&self) -> bool {
        if !self.transforms.is_empty() {
            let mut swapped = false;
            for &tr in &self.transforms {
                if let IsobmffTransform::RotateCcw(q) = tr {
                    if matches!(q & 0x03, 1 | 3) {
                        swapped = !swapped;
                    }
                }
            }
            swapped
        } else {
            matches!(self.rotation_quarter_turns & 0x03, 1 | 3)
        }
    }

    pub fn effective_dimensions(&self) -> Option<(u32, u32)> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        if self.swaps_dimensions() {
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

/// 扫描 ISOBMFF（AVIF / HEIC / HEIF / JXL 容器）顶层及 `meta` 盒子，按 `pitm` + `ipma` 精确提取主图属性。
pub fn probe_isobmff(bytes: &[u8]) -> IsobmffProbe {
    let mut probe = IsobmffProbe::default();
    if bytes.len() < 12 {
        return probe;
    }
    let mut ctx = MetaParseCtx::default();
    walk_boxes(bytes, 0, &mut probe, &mut ctx);
    finalize_meta_properties(&ctx, &mut probe);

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

#[derive(Default)]
struct MetaParseCtx<'a> {
    primary_item_id: Option<u32>,
    /// `ipco` 直接子盒子（1-based 索引对应 `ipma` 的 property_index）
    ipco_props: Vec<([u8; 4], &'a [u8])>,
    /// `ipma` 解析出的 `(item_id, vec![1-based prop_idx])`
    ipma_assocs: Vec<(u32, Vec<usize>)>,
}

fn walk_boxes<'a>(data: &'a [u8], depth: u8, out: &mut IsobmffProbe, ctx: &mut MetaParseCtx<'a>) {
    if depth > 6 {
        return;
    }
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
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

        match &box_type {
            b"meta" if body.len() > 4 => walk_boxes(&body[4..], depth + 1, out, ctx),
            b"iprp" | b"dinf" | b"moov" | b"trak" | b"mdia" => walk_boxes(body, depth + 1, out, ctx),
            b"pitm" => parse_pitm(body, ctx),
            b"ipco" => collect_ipco_properties(body, out, ctx),
            b"ipma" => parse_ipma(body, ctx),
            b"auxC" if body.len() > 4 => inspect_auxc(body, out),
            b"tmap" | b"jhgm" => out.has_gain_map = true,
            // 兼容非 ipco 容器直接出现的属性盒子（例如无 ipco 封装的简写轨道）
            b"ispe" | b"irot" | b"imir" | b"pixi" | b"colr" | b"clli" | b"mdcv"
                if ctx.ipco_props.is_empty() =>
            {
                apply_property_box(&box_type, body, out, false);
            }
            _ => {}
        }
        pos += box_size;
    }
}

fn parse_pitm(body: &[u8], ctx: &mut MetaParseCtx<'_>) {
    if body.len() < 6 {
        return;
    }
    let version = body[0];
    let id = if version == 0 {
        u32::from(u16::from_be_bytes([body[4], body[5]]))
    } else if body.len() >= 8 {
        u32::from_be_bytes(body[4..8].try_into().unwrap())
    } else {
        return;
    };
    if ctx.primary_item_id.is_none() {
        ctx.primary_item_id = Some(id);
    }
}

fn collect_ipco_properties<'a>(body: &'a [u8], out: &mut IsobmffProbe, ctx: &mut MetaParseCtx<'a>) {
    let mut pos = 0usize;
    while pos + 8 <= body.len() {
        let size32 = u32::from_be_bytes(body[pos..pos + 4].try_into().unwrap()) as u64;
        let box_type: [u8; 4] = body[pos + 4..pos + 8].try_into().unwrap();
        let (hdr_len, box_size) = match size32 {
            1 => {
                if pos.checked_add(16).is_none_or(|e| e > body.len()) {
                    break;
                }
                let Ok(sz) = usize::try_from(u64::from_be_bytes(body[pos + 8..pos + 16].try_into().unwrap())) else {
                    break;
                };
                (16usize, sz)
            }
            0 => (8usize, body.len() - pos),
            n => (8usize, n as usize),
        };
        let Some(box_end) = pos.checked_add(box_size) else { break };
        if box_size < hdr_len || box_end > body.len() {
            break;
        }
        let prop_body = &body[pos + hdr_len..box_end];
        if &box_type == b"auxC" && prop_body.len() > 4 {
            inspect_auxc(prop_body, out);
        }
        ctx.ipco_props.push((box_type, prop_body));
        pos += box_size;
    }
}

fn parse_ipma(body: &[u8], ctx: &mut MetaParseCtx<'_>) {
    if body.len() < 8 {
        return;
    }
    let version = body[0];
    let flags = u32::from_be_bytes([0, body[1], body[2], body[3]]);
    let entry_count = (u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize).min(65_536);
    let wide_prop = (flags & 1) != 0;
    let mut pos = 8usize;

    for _ in 0..entry_count {
        let item_id = if version < 1 {
            if pos + 2 > body.len() {
                break;
            }
            let id = u32::from(u16::from_be_bytes([body[pos], body[pos + 1]]));
            pos += 2;
            id
        } else {
            if pos + 4 > body.len() {
                break;
            }
            let id = u32::from_be_bytes(body[pos..pos + 4].try_into().unwrap());
            pos += 4;
            id
        };
        if pos >= body.len() {
            break;
        }
        let assoc_count = usize::from(body[pos]);
        pos += 1;
        let mut indices = Vec::with_capacity(assoc_count);
        for _ in 0..assoc_count {
            let prop_idx = if wide_prop {
                if pos + 2 > body.len() {
                    break;
                }
                let raw = u16::from_be_bytes([body[pos], body[pos + 1]]);
                pos += 2;
                usize::from(raw & 0x7FFF)
            } else {
                if pos >= body.len() {
                    break;
                }
                let raw = body[pos];
                pos += 1;
                usize::from(raw & 0x7F)
            };
            if prop_idx > 0 {
                indices.push(prop_idx);
            }
        }
        if let Some((_, existing)) = ctx.ipma_assocs.iter_mut().find(|(id, _)| *id == item_id) {
            existing.extend(indices);
        } else {
            ctx.ipma_assocs.push((item_id, indices));
        }
    }
}

fn finalize_meta_properties(ctx: &MetaParseCtx<'_>, out: &mut IsobmffProbe) {
    if ctx.ipco_props.is_empty() {
        return;
    }
    if let Some(primary_id) = ctx.primary_item_id {
        if let Some((_, indices)) = ctx.ipma_assocs.iter().find(|(id, _)| *id == primary_id) {
            // 仅应用与主图项（pitm）关联的属性，彻底隔离缩略图/辅助图/GainMap 的 irot/imir/colr/ispe
            for &idx_1based in indices {
                if let Some((box_type, body)) = ctx.ipco_props.get(idx_1based.saturating_sub(1)) {
                    apply_property_box(box_type, body, out, true);
                }
            }
            return;
        }
    }
    // 兼容无 pitm/ipma 的简化测试容器：按历史最大面积启发式扫描全部 ipco 属性
    for (box_type, body) in &ctx.ipco_props {
        apply_property_box(box_type, body, out, false);
    }
}

fn inspect_auxc(body: &[u8], out: &mut IsobmffProbe) {
    let urn = String::from_utf8_lossy(&body[4..]);
    if urn.contains("hdrgainmap") {
        out.has_gain_map = true;
        out.is_apple_gain_map = true;
    } else if urn.contains("21496") {
        out.has_gain_map = true;
    }
}

fn apply_property_box(box_type: &[u8; 4], body: &[u8], out: &mut IsobmffProbe, primary_scoped: bool) {
    match box_type {
        b"ispe" if body.len() >= 12 => {
            let w = u32::from_be_bytes(body[4..8].try_into().unwrap());
            let h = u32::from_be_bytes(body[8..12].try_into().unwrap());
            if w > 0
                && h > 0
                && (primary_scoped
                    || u64::from(w) * u64::from(h) > u64::from(out.width) * u64::from(out.height))
            {
                out.width = w;
                out.height = h;
            }
        }
        b"irot" => {
            if let Some(&b) = body.first() {
                let q = b & 0x03;
                out.rotation_quarter_turns = q;
                if q != 0 {
                    out.transforms.push(IsobmffTransform::RotateCcw(q));
                }
            }
        }
        b"imir" => {
            if let Some(&b) = body.first() {
                let axis = b & 0x01;
                out.mirror_axis = Some(axis);
                out.transforms.push(IsobmffTransform::Mirror(axis));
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
                if primary_scoped || cicp.is_hdr() || out.cicp.is_none() {
                    out.cicp = Some(cicp);
                }
            }
            b"prof" | b"rICC" => {
                let icc = &body[4..];
                if (primary_scoped || out.icc_profile.is_none())
                    && icc.len() >= 128
                    && &icc[36..40] == b"acsp"
                {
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
        _ => {}
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.len() >= needle.len() && haystack.windows(needle.len()).any(|w| w == needle)
}
