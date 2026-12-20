//! ISOBMFF（AVIF / HEIF / HEIC / HIF）与 JPEG XL（`.jxl`）元数据盒提取。
//!
//! - ISOBMFF：扫描顶层 `meta` fullbox，解析 `iinf` / `iloc` / `idat` 定位 `Exif` 与 XMP `mime` item，
//!   跳过 ISO/IEC 23008-12 规定的 4 字节大端 TIFF 头偏移后交给 `exif_tiff::parse_tiff_exif`。
//! - JXL：识别 12 字节 ISOBMFF 容器签名，读取 `Exif` / `xml ` / `jumb` 盒及 `brob` brotli 压缩盒
//!   （上限 4 MB 防解压炸弹）。

use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom};

use super::containers::{contains_ascii, RawContainerMeta};
use super::exif_tiff::parse_tiff_exif;

const MAX_BOX_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOP_SCAN_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOXES: usize = 256;
const JXL_CONTAINER_SIG: &[u8; 12] = b"\x00\x00\x00\x0cJXL \r\n\x87\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Exif,
    Xmp,
}

#[derive(Debug, Default)]
struct IlocEntry {
    construction_method: u8,
    base_offset: u64,
    extents: Vec<(u64, u64)>,
}

/// 从 ISOBMFF 容器（AVIF / HEIF / HEIC / HIF）流式提取 EXIF 与 XMP 元数据。
pub fn extract_isobmff_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    if total_len < 16 || reader.seek(SeekFrom::Start(0)).is_err() {
        return out;
    }

    let mut pos = 0u64;
    for _ in 0..MAX_BOXES {
        if pos >= total_len || pos > MAX_TOP_SCAN_BYTES {
            break;
        }
        let Some((btype, header_len, box_size)) = read_box_header(reader, pos, total_len) else {
            break;
        };
        let payload_start = pos + header_len;
        let payload_len = box_size.saturating_sub(header_len);
        if &btype == b"meta" && payload_len >= 4 && payload_len <= (MAX_BOX_BYTES as u64 * 2) {
            let mut meta_buf = vec![0u8; payload_len as usize];
            if reader.seek(SeekFrom::Start(payload_start)).is_ok()
                && reader.read_exact(&mut meta_buf).is_ok()
            {
                parse_isobmff_meta_box(&meta_buf, reader, total_len, &mut out);
            }
            break;
        }
        pos = pos.saturating_add(box_size);
    }
    out
}

/// 从 JPEG XL（`.jxl`）容器提取 `Exif` / `xml ` / `jumb` / `brob` 元数据盒。
pub fn extract_jxl_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    if total_len < 20 || reader.seek(SeekFrom::Start(0)).is_err() {
        return out;
    }
    let mut sig = [0u8; 12];
    if reader.read_exact(&mut sig).is_err() || &sig != JXL_CONTAINER_SIG {
        return out;
    }

    let mut pos = 12u64;
    for _ in 0..MAX_BOXES {
        if pos >= total_len {
            break;
        }
        let Some((btype, header_len, box_size)) = read_box_header(reader, pos, total_len) else {
            break;
        };
        let payload_start = pos + header_len;
        let payload_len = box_size.saturating_sub(header_len);
        if matches!(&btype, b"Exif" | b"xml " | b"jumb" | b"brob")
            && payload_len > 0
            && (payload_len as usize) <= MAX_BOX_BYTES
        {
            let mut data = vec![0u8; payload_len as usize];
            if reader.seek(SeekFrom::Start(payload_start)).is_ok()
                && reader.read_exact(&mut data).is_ok()
            {
                dispatch_jxl_box(&btype, &data, &mut out);
            }
        }
        pos = pos.saturating_add(box_size);
    }
    out
}

fn dispatch_jxl_box(btype: &[u8; 4], data: &[u8], out: &mut RawContainerMeta) {
    match btype {
        b"Exif" => {
            if let Some(parsed) = parse_isobmff_exif_item(data) {
                out.merge_tiff_exif(parsed);
            }
        }
        b"xml " => {
            let xml = String::from_utf8_lossy(data).trim_matches('\0').trim().to_string();
            if !xml.is_empty() {
                out.xmp_xml.push(xml);
            }
        }
        b"jumb" => {
            if contains_ascii(data, b"c2pa") || contains_ascii(data, b"jumb") {
                let avail = (2 * 1024 * 1024usize).saturating_sub(out.c2pa_raw.len());
                let take = data.len().min(avail);
                out.c2pa_raw.extend_from_slice(&data[..take]);
            }
        }
        b"brob" if data.len() > 4 => {
            let inner_type = [data[0], data[1], data[2], data[3]];
            if matches!(&inner_type, b"Exif" | b"xml " | b"jumb") {
                let mut decompressed = Vec::new();
                let mut dec = brotli_decompressor::Decompressor::new(Cursor::new(&data[4..]), 4096);
                if dec
                    .by_ref()
                    .take(MAX_BOX_BYTES as u64)
                    .read_to_end(&mut decompressed)
                    .is_ok()
                    && !decompressed.is_empty()
                {
                    dispatch_jxl_box(&inner_type, &decompressed, out);
                }
            }
        }
        _ => {}
    }
}

fn read_box_header<R: Read + Seek>(reader: &mut R, pos: u64, total_len: u64) -> Option<([u8; 4], u64, u64)> {
    if pos.saturating_add(8) > total_len || reader.seek(SeekFrom::Start(pos)).is_err() {
        return None;
    }
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr).ok()?;
    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
    let btype = [hdr[4], hdr[5], hdr[6], hdr[7]];
    let (header_len, box_size) = match size32 {
        0 => (8, total_len.saturating_sub(pos)),
        1 => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).ok()?;
            let s64 = u64::from_be_bytes(ext);
            (16, s64)
        }
        n => (8, n),
    };
    if box_size < header_len || pos.checked_add(box_size)? > total_len {
        return None;
    }
    Some((btype, header_len, box_size))
}

fn parse_isobmff_meta_box<R: Read + Seek>(
    meta_payload: &[u8],
    reader: &mut R,
    total_len: u64,
    out: &mut RawContainerMeta,
) {
    // meta 是 fullbox，首 4 字节为 version + flags
    let mut pos = 4usize;
    let mut items: HashMap<u32, ItemKind> = HashMap::new();
    let mut ilocs: HashMap<u32, IlocEntry> = HashMap::new();
    let mut idat: &[u8] = &[];

    while pos + 8 <= meta_payload.len() {
        let size32 = u32::from_be_bytes([
            meta_payload[pos],
            meta_payload[pos + 1],
            meta_payload[pos + 2],
            meta_payload[pos + 3],
        ]) as usize;
        let btype = [
            meta_payload[pos + 4],
            meta_payload[pos + 5],
            meta_payload[pos + 6],
            meta_payload[pos + 7],
        ];
        let (hdr_len, box_size) = if size32 == 0 {
            (8, meta_payload.len() - pos)
        } else if size32 == 1 && pos + 16 <= meta_payload.len() {
            let s64 = u64::from_be_bytes(meta_payload[pos + 8..pos + 16].try_into().unwrap());
            (16, s64.min((meta_payload.len() - pos) as u64) as usize)
        } else {
            (8, size32)
        };
        if box_size < hdr_len || pos + box_size > meta_payload.len() {
            break;
        }
        let sub = &meta_payload[pos + hdr_len..pos + box_size];
        match &btype {
            b"iinf" => parse_iinf(sub, &mut items),
            b"iloc" => parse_iloc(sub, &mut ilocs),
            b"idat" => idat = sub,
            _ => {}
        }
        pos += box_size;
    }

    for (item_id, kind) in items {
        let Some(loc) = ilocs.get(&item_id) else {
            continue;
        };
        let mut buf = Vec::new();
        for &(offset, length) in &loc.extents {
            let abs_off = loc.base_offset.saturating_add(offset);
            let len = (length as usize).min(MAX_BOX_BYTES.saturating_sub(buf.len()));
            if len == 0 {
                continue;
            }
            if loc.construction_method == 1 {
                let start = abs_off as usize;
                let Some(end) = start.checked_add(len).filter(|&e| e <= idat.len()) else {
                    break;
                };
                buf.extend_from_slice(&idat[start..end]);
            } else if loc.construction_method == 0 {
                if abs_off.saturating_add(len as u64) > total_len {
                    break;
                }
                let mut part = vec![0u8; len];
                if reader.seek(SeekFrom::Start(abs_off)).is_ok() && reader.read_exact(&mut part).is_ok() {
                    buf.extend_from_slice(&part);
                }
            }
        }
        if buf.is_empty() {
            continue;
        }
        match kind {
            ItemKind::Exif => {
                if let Some(parsed) = parse_isobmff_exif_item(&buf) {
                    out.merge_tiff_exif(parsed);
                }
            }
            ItemKind::Xmp => {
                let xml = String::from_utf8_lossy(&buf).trim_matches('\0').trim().to_string();
                if !xml.is_empty() {
                    out.xmp_xml.push(xml);
                }
            }
        }
    }
}

fn parse_isobmff_exif_item(buf: &[u8]) -> Option<super::exif_tiff::ParsedTiffExif> {
    if buf.len() >= 4 {
        let off = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if let Some(slice) = buf.get(4usize.checked_add(off)?..) {
            if let Some(parsed) = parse_tiff_exif(slice) {
                return Some(parsed);
            }
        }
    }
    parse_tiff_exif(buf)
}

fn parse_iinf(data: &[u8], out: &mut HashMap<u32, ItemKind>) {
    if data.len() < 6 {
        return;
    }
    let version = data[0];
    let (entry_count, mut pos) = if version == 0 {
        (u16::from_be_bytes([data[4], data[5]]) as usize, 6)
    } else if data.len() >= 8 {
        (u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize, 8)
    } else {
        return;
    };

    for _ in 0..entry_count.min(MAX_BOXES) {
        if pos + 8 > data.len() {
            break;
        }
        let bsize = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let btype = &data[pos + 4..pos + 8];
        if bsize < 8 || pos + bsize > data.len() {
            break;
        }
        if btype == b"infe" {
            parse_infe(&data[pos + 8..pos + bsize], out);
        }
        pos += bsize;
    }
}

fn parse_infe(data: &[u8], out: &mut HashMap<u32, ItemKind>) {
    if data.len() < 12 {
        return;
    }
    let version = data[0];
    let (item_id, item_type, rest) = if version == 2 && data.len() >= 12 {
        (u16::from_be_bytes([data[4], data[5]]) as u32, &data[8..12], &data[12..])
    } else if version == 3 && data.len() >= 14 {
        (
            u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
            &data[10..14],
            &data[14..],
        )
    } else {
        return;
    };

    if item_type == b"Exif" {
        out.insert(item_id, ItemKind::Exif);
    } else if item_type == b"mime" {
        // item_name (cstr) + content_type (cstr)
        let after_name = rest.iter().position(|&b| b == 0).map_or(&[][..], |i| &rest[i + 1..]);
        let ctype_end = after_name.iter().position(|&b| b == 0).unwrap_or(after_name.len());
        let ctype = String::from_utf8_lossy(&after_name[..ctype_end]).to_ascii_lowercase();
        if ctype.contains("rdf+xml") || ctype.contains("xmp") {
            out.insert(item_id, ItemKind::Xmp);
        }
    }
}

fn parse_iloc(data: &[u8], out: &mut HashMap<u32, IlocEntry>) {
    if data.len() < 8 {
        return;
    }
    let version = data[0];
    let offset_size = (data[4] >> 4) as usize;
    let length_size = (data[4] & 0x0F) as usize;
    let base_offset_size = (data[5] >> 4) as usize;
    let index_size = if version == 1 || version == 2 {
        (data[5] & 0x0F) as usize
    } else {
        0
    };
    let mut pos = 6usize;
    let item_count = if version < 2 {
        let v = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2;
        v
    } else if pos + 4 <= data.len() {
        let v = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        pos += 4;
        v
    } else {
        return;
    };

    for _ in 0..item_count.min(MAX_BOXES) {
        let item_id = if version < 2 {
            let Some(v) = rd_uint_be(data, &mut pos, 2) else { break };
            v as u32
        } else {
            let Some(v) = rd_uint_be(data, &mut pos, 4) else { break };
            v as u32
        };
        let construction_method = if version == 1 || version == 2 {
            let Some(cm) = rd_uint_be(data, &mut pos, 2) else { break };
            (cm & 0x0F) as u8
        } else {
            0
        };
        // data_reference_index (2B)
        if rd_uint_be(data, &mut pos, 2).is_none() {
            break;
        }
        let Some(base_offset) = rd_uint_be(data, &mut pos, base_offset_size) else { break };
        let Some(ext_cnt) = rd_uint_be(data, &mut pos, 2) else { break };
        let mut extents = Vec::with_capacity((ext_cnt as usize).min(16));
        let mut ok = true;
        for _ in 0..(ext_cnt as usize).min(16) {
            if index_size > 0 && rd_uint_be(data, &mut pos, index_size).is_none() {
                ok = false;
                break;
            }
            let (Some(off), Some(len)) = (
                rd_uint_be(data, &mut pos, offset_size),
                rd_uint_be(data, &mut pos, length_size),
            ) else {
                ok = false;
                break;
            };
            extents.push((off, len));
        }
        if !ok {
            break;
        }
        out.insert(
            item_id,
            IlocEntry { construction_method, base_offset, extents },
        );
    }
}

fn rd_uint_be(data: &[u8], pos: &mut usize, size: usize) -> Option<u64> {
    if size == 0 {
        return Some(0);
    }
    let end = pos.checked_add(size)?;
    let slice = data.get(*pos..end)?;
    *pos = end;
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | u64::from(b);
    }
    Some(val)
}
