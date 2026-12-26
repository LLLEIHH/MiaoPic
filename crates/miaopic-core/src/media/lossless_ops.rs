//! 免重编码无损快车道（Zero-Decode Fast-Path）：
//! - JPEG / PNG / WebP 流式隐私与 HDR 元数据清洗（0 画质损耗、保留/可选 ICC）
//! - WebP RIFF `VP8X` + `ICCP` 块无损注入（供广色域 Display P3 导出使用）
//! - 复导 `lossless_rotate` 的 $D_4$ 群 EXIF 方向无损旋转

use std::ops::ControlFlow;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::for_each_jpeg_marker;
use crate::media::format::ImageFormat;
use crate::media::hdr::ultrahdr::find_jpeg_eoi;

pub use super::lossless_rotate::{compose_exif_orientation, lossless_rotate_orientation};

#[derive(Debug, Clone, Copy)]
pub struct ScrubOptions {
    pub keep_icc: bool,
    pub strip_hdr: bool,
    pub strip_privacy: bool,
}

impl Default for ScrubOptions {
    fn default() -> Self {
        Self { keep_icc: true, strip_hdr: true, strip_privacy: true }
    }
}

/// 对内存中图像字节流执行免解码无损元数据清洗。
pub fn lossless_scrub_bytes(fmt: ImageFormat, bytes: &[u8], opts: ScrubOptions) -> MiaoResult<Vec<u8>> {
    match fmt {
        ImageFormat::Jpeg => scrub_jpeg_metadata(bytes, opts),
        ImageFormat::Png => scrub_png_metadata(bytes, opts),
        ImageFormat::WebP => scrub_webp_metadata(bytes, opts),
        other => Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{} 暂不支持免解码无损元数据清洗（支持 JPEG / PNG / WebP）",
            other.ext()
        ))),
    }
}

/// JPEG 零解码流式元数据清洗（剥离 EXIF/GPS/XMP/IPTC/COM 及 MPF/ISO 21496-1 Gain Map，保留主图熵编码与可选 ICC）。
pub fn scrub_jpeg_metadata(bytes: &[u8], opts: ScrubOptions) -> MiaoResult<Vec<u8>> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(MiaoError::DecodeFailed("非法 JPEG 文件头".into()));
    }
    let primary_end = if opts.strip_hdr || opts.strip_privacy {
        find_jpeg_eoi(bytes, false).unwrap_or(bytes.len())
    } else {
        bytes.len()
    };
    let slice = &bytes[..primary_end];
    let mut out = Vec::with_capacity(slice.len());
    out.extend_from_slice(&[0xFF, 0xD8]);

    // 预收集携带 HDR / GainMap 元数据的 Extended XMP GUID（双向覆盖：父标准 XMP 含 HDR 标签且引用了
    // HasExtendedXMP，或 Extended XMP 分片自身携带 hdrgm/GainMap 载荷）。
    let mut hdr_ext_guids: Vec<[u8; 32]> = Vec::new();
    if opts.strip_hdr && !opts.strip_privacy {
        const STD_XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
        const EXT_XMP: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
        let _ = for_each_jpeg_marker(slice, |seg| {
            if seg.marker == 0xE1 {
                if let Some(xml_bytes) = seg.payload.strip_prefix(STD_XMP) {
                    let xml = String::from_utf8_lossy(xml_bytes);
                    if xmp_contains_hdr_gainmap(&xml) {
                        if let Some(guid) = extract_has_extended_xmp_guid(&xml) {
                            if !hdr_ext_guids.contains(&guid) {
                                hdr_ext_guids.push(guid);
                            }
                        }
                    }
                } else if let Some(ext_rest) = seg.payload.strip_prefix(EXT_XMP) {
                    if ext_rest.len() >= 40 {
                        let xml = String::from_utf8_lossy(&ext_rest[40..]);
                        if xmp_contains_hdr_gainmap(&xml) {
                            let mut guid = [0u8; 32];
                            guid.copy_from_slice(&ext_rest[..32]);
                            if !hdr_ext_guids.contains(&guid) {
                                hdr_ext_guids.push(guid);
                            }
                        }
                    }
                }
            }
            ControlFlow::Continue(())
        });
    }

    let term = for_each_jpeg_marker(slice, |seg| {
        let keep = match seg.marker {
            0xE1 => {
                let is_hdr_xmp = is_hdr_xmp_app1_payload(seg.payload, &hdr_ext_guids);
                !(opts.strip_privacy || (opts.strip_hdr && is_hdr_xmp))
            }
            0xE2 => {
                if seg.payload.starts_with(b"ICC_PROFILE\0") {
                    opts.keep_icc
                } else if seg.payload.starts_with(b"MPF\0")
                    || seg.payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0")
                {
                    !(opts.strip_hdr || opts.strip_privacy)
                } else {
                    !opts.strip_privacy
                }
            }
            0xEC | 0xED | 0xFE => !opts.strip_privacy,
            _ => true,
        };
        if keep {
            out.extend_from_slice(&[0xFF, seg.marker]);
            out.extend_from_slice(&slice[seg.payload_start - 2..seg.payload_start + seg.payload.len()]);
        }
        ControlFlow::Continue(())
    });

    match term {
        Some((0xDA, sos_start)) => out.extend_from_slice(&slice[sos_start..]),
        Some((0xD9, _)) => out.extend_from_slice(&[0xFF, 0xD9]),
        _ => return Err(MiaoError::DecodeFailed("JPEG 段头截断或长度非法".into())),
    }
    Ok(out)
}

fn xmp_contains_hdr_gainmap(xml: &str) -> bool {
    xml.contains("hdrgm:")
        || xml.contains("http://ns.adobe.com/hdr-gain-map/")
        || xml.contains("HDRGainMap")
        || xml.contains("GContainer")
        || (xml.contains("Container:Directory") && xml.contains("GainMap"))
        || (xml.contains("Item:Semantic") && xml.contains("GainMap"))
}

fn extract_has_extended_xmp_guid(xml: &str) -> Option<[u8; 32]> {
    let idx = xml.find("HasExtendedXMP")?;
    let tail = &xml[idx + "HasExtendedXMP".len()..];
    let eq_tail = tail.trim_start().strip_prefix('=')?.trim_start();
    let quote = eq_tail.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let inner = &eq_tail[1..];
    let end = inner.find(quote as char)?;
    let val = inner[..end].trim();
    if val.len() == 32 && val.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut guid = [0u8; 32];
        guid.copy_from_slice(val.as_bytes());
        Some(guid)
    } else {
        None
    }
}

fn is_hdr_xmp_app1_payload(payload: &[u8], hdr_ext_guids: &[[u8; 32]]) -> bool {
    const STD_XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    const EXT_XMP: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";
    if let Some(xml_bytes) = payload.strip_prefix(STD_XMP) {
        let xml = String::from_utf8_lossy(xml_bytes);
        return xmp_contains_hdr_gainmap(&xml);
    }
    if let Some(ext_rest) = payload.strip_prefix(EXT_XMP) {
        if ext_rest.len() >= 40 {
            let mut guid = [0u8; 32];
            guid.copy_from_slice(&ext_rest[..32]);
            if hdr_ext_guids.contains(&guid) {
                return true;
            }
            let xml = String::from_utf8_lossy(&ext_rest[40..]);
            return xmp_contains_hdr_gainmap(&xml);
        }
    }
    false
}

/// PNG 零解码 Chunk 流式清洗（剥离 `eXIf`/`tEXt`/`zTXt`/`iTXt`/`tIME` 及 HDR `cICP`/`mDCV`/`cLLI`，0 重压缩 `IDAT`）。
pub fn scrub_png_metadata(bytes: &[u8], opts: ScrubOptions) -> MiaoResult<Vec<u8>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIG) {
        return Err(MiaoError::DecodeFailed("非法 PNG 文件头".into()));
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(SIG);
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let ctype = &bytes[pos + 4..pos + 8];
        let Some(end) = pos.checked_add(12).and_then(|n| n.checked_add(len)).filter(|&e| e <= bytes.len()) else {
            return Err(MiaoError::DecodeFailed("PNG Chunk 截断".into()));
        };
        let keep = match ctype {
            b"cICP" | b"mDCV" | b"mDCv" | b"cLLI" | b"cLLi" => !opts.strip_hdr,
            b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME" => !opts.strip_privacy,
            b"iCCP" => opts.keep_icc,
            _ => true,
        };
        if keep {
            out.extend_from_slice(&bytes[pos..end]);
        }
        pos = end;
        if ctype == b"IEND" {
            break;
        }
    }
    Ok(out)
}

/// 将 WebP RIFF 拆分为 `(FourCC, payload)` 列表（供清洗、ICC 注入与无损方向重写共用）。
pub(super) fn parse_webp_chunks(bytes: &[u8]) -> MiaoResult<Vec<([u8; 4], Vec<u8>)>> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Err(MiaoError::DecodeFailed("非法 WebP RIFF 文件头".into()));
    }
    let mut chunks = Vec::new();
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let fourcc: [u8; 4] = bytes[pos..pos + 4].try_into().unwrap();
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let data_end = pos.saturating_add(8).saturating_add(len);
        if data_end > bytes.len() {
            return Err(MiaoError::DecodeFailed("WebP Chunk 截断".into()));
        }
        chunks.push((fourcc, bytes[pos + 8..data_end].to_vec()));
        pos = data_end.saturating_add(len & 1);
    }
    Ok(chunks)
}

pub(super) fn webp_chunks_dimensions(chunks: &[([u8; 4], Vec<u8>)]) -> Option<(u32, u32)> {
    for (fourcc, data) in chunks {
        match fourcc {
            b"VP8X" if data.len() >= 10 => {
                let w = u32::from_le_bytes([data[4], data[5], data[6], 0]) + 1;
                let h = u32::from_le_bytes([data[7], data[8], data[9], 0]) + 1;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            b"VP8L" if data.len() >= 5 && data[0] == 0x2F => {
                let bits = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
                return Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1));
            }
            b"VP8 "
                if data.len() >= 10
                    && (data[0] & 1) == 0
                    && data[3..6] == [0x9D, 0x01, 0x2A] =>
            {
                let w = u32::from_le_bytes([data[6], data[7], 0, 0]) & 0x3FFF;
                let h = u32::from_le_bytes([data[8], data[9], 0, 0]) & 0x3FFF;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            _ => {}
        }
    }
    None
}

pub(super) fn ensure_webp_vp8x(chunks: &mut Vec<([u8; 4], Vec<u8>)>, w: u32, h: u32, add_flag: u8) {
    let has_alpha = chunks.iter().any(|(t, data)| {
        t == b"ALPH"
            || (t == b"VP8L" && data.len() >= 5 && data[0] == 0x2F && (data[4] & 0x10) != 0)
    });
    let has_iccp = chunks.iter().any(|(t, _)| t == b"ICCP");
    let has_exif = chunks.iter().any(|(t, _)| t == b"EXIF");
    let has_xmp = chunks.iter().any(|(t, _)| t == b"XMP ");
    let has_anim = chunks.iter().any(|(t, _)| t == b"ANIM");

    // 剥离所有既有 VP8X（可能位于非首块或长度 < 10 损坏），保留首个合法 10 字节画布参数并统一前置到 chunks[0]
    let mut existing_valid: Option<Vec<u8>> = None;
    chunks.retain(|(t, data)| {
        if t == b"VP8X" {
            if existing_valid.is_none() && data.len() >= 10 {
                let cw = u32::from_le_bytes([data[4], data[5], data[6], 0]) + 1;
                let ch = u32::from_le_bytes([data[7], data[8], data[9], 0]) + 1;
                if cw > 0 && ch > 0 {
                    existing_valid = Some(data[..10].to_vec());
                }
            }
            false
        } else {
            true
        }
    });

    let mut vp8x = existing_valid.unwrap_or_else(|| {
        let mut buf = vec![0u8; 10];
        buf[4..7].copy_from_slice(&w.max(1).saturating_sub(1).to_le_bytes()[..3]);
        buf[7..10].copy_from_slice(&h.max(1).saturating_sub(1).to_le_bytes()[..3]);
        buf
    });
    vp8x[0] |= add_flag
        | if has_alpha { 0x10 } else { 0 }
        | if has_iccp { 0x20 } else { 0 }
        | if has_exif { 0x08 } else { 0 }
        | if has_xmp { 0x04 } else { 0 }
        | if has_anim { 0x02 } else { 0 };
    chunks.insert(0, (*b"VP8X", vp8x));
}

/// WebP 零解码 RIFF Chunk 流式清洗（剥离 `EXIF`/`XMP `，同步更新 `VP8X` 标志位与 RIFF 长度）。
pub fn scrub_webp_metadata(bytes: &[u8], opts: ScrubOptions) -> MiaoResult<Vec<u8>> {
    let mut has_iccp = false;
    let mut chunks: Vec<_> = parse_webp_chunks(bytes)?
        .into_iter()
        .filter(|(fourcc, _)| match fourcc {
            b"EXIF" | b"XMP " => !opts.strip_privacy,
            b"ICCP" => {
                if opts.keep_icc {
                    has_iccp = true;
                    true
                } else {
                    false
                }
            }
            _ => true,
        })
        .collect();
    if let Some((_, vp8x)) = chunks.iter_mut().find(|(t, _)| t == b"VP8X") {
        if !vp8x.is_empty() {
            if opts.strip_privacy {
                vp8x[0] &= !(0x08 | 0x04);
            }
            if has_iccp { vp8x[0] |= 0x20; } else { vp8x[0] &= !0x20; }
        }
    }
    Ok(assemble_webp_riff(&chunks))
}

/// 将 ICC Profile 无损注入 WebP RIFF 流（自动构造或规范化首块 10 字节 `VP8X` + `ICCP` 块）。
pub fn inject_webp_icc(webp_bytes: &[u8], icc: &[u8], width: u32, height: u32) -> Vec<u8> {
    if icc.is_empty() {
        return webp_bytes.to_vec();
    }
    let Ok(raw_chunks) = parse_webp_chunks(webp_bytes) else {
        return webp_bytes.to_vec();
    };
    let mut chunks: Vec<_> = raw_chunks.into_iter().filter(|(t, _)| t != b"ICCP").collect();
    let (eff_w, eff_h) = if width > 0 && height > 0 {
        (width, height)
    } else if let Some(dims) = webp_chunks_dimensions(&chunks) {
        dims
    } else {
        return webp_bytes.to_vec();
    };
    ensure_webp_vp8x(&mut chunks, eff_w, eff_h, 0x20);
    chunks.insert(1, (*b"ICCP", icc.to_vec()));
    assemble_webp_riff(&chunks)
}

pub(super) fn assemble_webp_riff(chunks: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let body_len: usize = chunks.iter().map(|(_, d)| 8 + d.len() + (d.len() & 1)).sum();
    let mut out = Vec::with_capacity(12 + body_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((4 + body_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    for (fourcc, data) in chunks {
        out.extend_from_slice(fourcc);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() & 1 == 1 {
            out.push(0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::convert::{convert_single_image, ConvertSingleParams};
    use crate::media::hdr::ultrahdr_encode::encode_ultrahdr_jpeg;
    use crate::media::hdr::{HdrKind, HdrLinearImage, LinearColorSpace};
    use crate::media::DecodedImage;
    use half::f16;
    use jpeg_encoder::{ColorType, Encoder};

    fn build_exif_adobe_rgb_app1() -> Vec<u8> {
        // 标准相机 EXIF Adobe RGB: IFD0 -> ExifIFD(0x8769) -> ColorSpace=0xFFFF + InteropIFD(0xA005) -> InteropIndex="R03\0"
        let mut t = Vec::new();
        t.extend_from_slice(b"II");
        t.extend_from_slice(&42u16.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes()); // IFD0 at 8
        // IFD0: 2 entries (Orientation=1, ExifIFDPointer=38) -> size = 2 + 24 + 4 = 30 (ends at 38)
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&0x0112u16.to_le_bytes());
        t.extend_from_slice(&3u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&0u16.to_le_bytes());
        t.extend_from_slice(&0x8769u16.to_le_bytes());
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&38u32.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        // ExifIFD at 38: 2 entries (ColorSpace=0xFFFF, InteropIFDPointer=68) -> ends at 68
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&0xA001u16.to_le_bytes());
        t.extend_from_slice(&3u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&0xFFFFu16.to_le_bytes());
        t.extend_from_slice(&0u16.to_le_bytes());
        t.extend_from_slice(&0xA005u16.to_le_bytes());
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&68u32.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        // InteropIFD at 68: 1 entry (InteropIndex 0x0001 = "R03\0")
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&0x0001u16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&4u32.to_le_bytes());
        t.extend_from_slice(b"R03\0");
        t.extend_from_slice(&0u32.to_le_bytes());

        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&t);
        app1
    }

    #[test]
    fn scrub_jpeg_strips_container_gainmap_xmp_and_extended_xmp_when_keeping_privacy_exif() {
        let mut jpg = Vec::new();
        let mut enc = Encoder::new(&mut jpg, 90);
        let exif = build_exif_adobe_rgb_app1();
        enc.add_app_segment(1, exif).unwrap();

        // 主图仅含 Container:Directory GainMap（无 hdrgm: 前缀）并带 HasExtendedXMP 引用
        let guid = "0123456789ABCDEF0123456789ABCDEF";
        let container_xml = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:xmpNote="http://ns.adobe.com/xmp/note/" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="http://ns.google.com/photos/1.0/container/item/" xmpNote:HasExtendedXMP="{guid}"><Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="GainMap" Item:Mime="image/jpeg" Item:Length="512"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#
        );
        let mut std_xmp = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        std_xmp.extend_from_slice(container_xml.as_bytes());
        enc.add_app_segment(1, std_xmp).unwrap();

        let ext_xml = b"<rdf:Description hdrgm:GainMapMax=\"3.0\"/>";
        let mut ext_xmp = b"http://ns.adobe.com/xmp/extension/\0".to_vec();
        ext_xmp.extend_from_slice(guid.as_bytes());
        ext_xmp.extend_from_slice(&(ext_xml.len() as u32).to_be_bytes());
        ext_xmp.extend_from_slice(&0u32.to_be_bytes());
        ext_xmp.extend_from_slice(ext_xml);
        enc.add_app_segment(1, ext_xmp).unwrap();

        enc.encode(&[120u8, 180, 90].repeat(16), 4, 4, ColorType::Rgb).unwrap();

        let scrubbed = scrub_jpeg_metadata(
            &jpg,
            ScrubOptions { keep_icc: true, strip_hdr: true, strip_privacy: false },
        )
        .unwrap();

        let mut saw_exif = false;
        let mut saw_xmp = false;
        let _ = for_each_jpeg_marker(&scrubbed, |seg| {
            if seg.marker == 0xE1 {
                if seg.payload.starts_with(b"Exif\0\0") {
                    saw_exif = true;
                }
                if seg.payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0")
                    || seg.payload.starts_with(b"http://ns.adobe.com/xmp/extension/\0")
                {
                    saw_xmp = true;
                }
            }
            ControlFlow::Continue(())
        });
        assert!(saw_exif, "strip_privacy=false 时必须保留相机 EXIF 段");
        assert!(!saw_xmp, "strip_hdr=true 时必须剥离 Container GainMap XMP 与关联 Extended XMP");
    }

    #[test]
    fn ultrahdr_with_exif_adobe_rgb_primary_does_not_bypass_srgb_conversion() {
        let (w, h) = (8u32, 8u32);
        let one = f16::from_f32(1.0).to_bits();
        let two = f16::from_f32(2.0).to_bits();
        let hdr = HdrLinearImage {
            width: w,
            height: h,
            kind: HdrKind::GainMap,
            color_space: LinearColorSpace::ScRgb,
            rgba16f: [two, one, one, one].repeat((w * h) as usize),
            bit_depth: 10,
            max_nits: 600.0,
            profile_label: "UltraHDR".into(),
        };
        // 高饱和绿色在 Adobe RGB 与 sRGB 间存在显著色度差异
        let sdr = DecodedImage::new_opaque(w, h, [40u8, 220, 60, 255].repeat((w * h) as usize)).unwrap();
        let raw_uhdr = encode_ultrahdr_jpeg(&hdr, &sdr, 95, None, false).unwrap();

        // 在 SOI 后注入相机 EXIF Adobe RGB (Uncalibrated + R03，无 APP2 ICC) 并重新修正 MPF 偏移
        let exif_app1 = build_exif_adobe_rgb_app1();
        let app1_seg_len = (exif_app1.len() + 2) as u16;
        let mut injected = Vec::with_capacity(raw_uhdr.len() + exif_app1.len() + 4);
        injected.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        injected.extend_from_slice(&app1_seg_len.to_be_bytes());
        injected.extend_from_slice(&exif_app1);
        injected.extend_from_slice(&raw_uhdr[2..]);

        assert!(
            crate::color_core::extract_jpeg_icc_and_exif_adobe_rgb(&injected).1,
            "注入的测试 UltraHDR 主图应被识别为 EXIF Adobe RGB"
        );

        let tmp = tempfile::TempDir::new().unwrap();
        let src_path = tmp.path().join("adobe_uhdr.jpg");
        let dst_path = tmp.path().join("out_srgb.jpg");
        std::fs::write(&src_path, &injected).unwrap();

        let res = convert_single_image(
            &ConvertSingleParams {
                src_path,
                output_path: dst_path.clone(),
                asset_id: None,
                format: "jpg".into(),
                quality: 95,
                lossless: false,
                max_edge: 0,
                hdr_to_sdr: true,
                tone_map: "auto".into(),
                exposure_ev: 0.0,
                background_hex: None,
                overwrite_original: false,
                overwrite_confirmed: false,
                color_space: "srgb".into(),
                strip_metadata: true,
                rotate_degrees: 0,
            },
            None,
            false,
        )
        .unwrap();

        assert_ne!(
            res.tone_map_used.as_deref(),
            Some("sdr_base_lossless"),
            "EXIF Adobe RGB 主图严禁走零解码 sdr_base_lossless 直出，必须执行 Adobe RGB -> sRGB 色彩转换"
        );
    }
}
