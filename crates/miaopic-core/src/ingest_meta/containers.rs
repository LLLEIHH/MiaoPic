//! 图像容器底层块流式提取：
//! - PNG (`tEXt`/`zTXt`/`iTXt`/`eXIf`/`caBX` + `Raw profile type exif`)
//! - WebP (`EXIF`/`XMP `/`C2PA`/`jumb`)
//! - JPEG (`APP1` EXIF/XMP、`APP11` JUMBF C2PA、`COM`)
//! - TIFF (direct IFD + tag 700 XMP)
//!
//! ISOBMFF（AVIF/HEIF/HEIC）与 JXL 见 `isobmff_meta.rs`，相机 RAW 见 `raw_meta.rs`。

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

use flate2::read::ZlibDecoder;

use crate::db::exif_meta::AssetExifMetadata;

use super::exif_tiff::{merge_exif_into, parse_tiff_exif, parse_tiff_exif_seek, ParsedTiffExif};

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_TEXT_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_C2PA_BYTES: usize = 2 * 1024 * 1024;
const MAX_TIFF_READ_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CHUNKS: usize = 100_000;

/// 从容器头/扩展块中提取的原始元数据载体。
#[derive(Debug, Default, Clone)]
pub struct RawContainerMeta {
    pub text_chunks: BTreeMap<String, String>,
    pub xmp_xml: Vec<String>,
    pub exif_texts: Vec<String>,
    pub c2pa_raw: Vec<u8>,
    pub exif: Option<AssetExifMetadata>,
    pub has_camera_make: bool,
}

impl RawContainerMeta {
    /// 合并一段 TIFF/EXIF 解析结果（结构化 EXIF + 内嵌 AI 文本/XMP）。
    pub fn merge_tiff_exif(&mut self, parsed: ParsedTiffExif) {
        if parsed.has_camera_make {
            self.has_camera_make = true;
        }
        if parsed.exif.has_meaningful_data() {
            match &mut self.exif {
                Some(dst) => merge_exif_into(dst, &parsed.exif),
                None => self.exif = Some(parsed.exif),
            }
        }
        for (k, v) in parsed.text_chunks {
            self.text_chunks.entry(k).or_insert(v);
        }
        self.xmp_xml.extend(parsed.xmp_xml);
        self.exif_texts.extend(parsed.exif_texts);
    }
}

/// 流式扫描 PNG 全部块（跳过大体积 `IDAT`，捕获 `tEXt`/`zTXt`/`iTXt`/`eXIf`/`caBX` 及 `Raw profile type exif`）。
pub fn extract_png_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    let mut sig = [0u8; 8];
    if total_len < 24
        || reader.seek(SeekFrom::Start(0)).is_err()
        || reader.read_exact(&mut sig).is_err()
        || &sig != PNG_SIG
    {
        return out;
    }

    let mut header = [0u8; 8];
    let mut text_budget = 0usize;
    for _ in 0..MAX_CHUNKS {
        let Ok(pos) = reader.stream_position() else {
            break;
        };
        if pos.saturating_add(12) > total_len || reader.read_exact(&mut header).is_err() {
            break;
        }
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as u64;
        let ctype = [header[4], header[5], header[6], header[7]];
        let Some(next_offset) = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(len))
            .and_then(|v| v.checked_add(4))
            .filter(|&end| end <= total_len)
        else {
            break;
        };

        if &ctype == b"IEND" {
            break;
        }
        if matches!(&ctype, b"tEXt" | b"zTXt" | b"iTXt")
            && (len as usize) <= MAX_TEXT_CHUNK_BYTES
            && text_budget.saturating_add(len as usize) <= MAX_TOTAL_TEXT_BYTES
        {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                if let Some((k, v)) = parse_png_text_chunk(&ctype, &data) {
                    let added = k.len().saturating_add(v.len()).max(data.len());
                    if text_budget.saturating_add(added) <= MAX_TOTAL_TEXT_BYTES {
                        text_budget += added;
                        if k == "XML:com.adobe.xmp" {
                            out.xmp_xml.push(v);
                        } else if k.eq_ignore_ascii_case("Raw profile type exif") {
                            if let Some(exif_bytes) = decode_raw_profile_hex(&v) {
                                if let Some(parsed) = parse_tiff_exif(&exif_bytes) {
                                    out.merge_tiff_exif(parsed);
                                }
                            }
                        } else {
                            out.text_chunks.insert(k, v);
                        }
                    }
                }
            }
        } else if &ctype == b"caBX"
            && (len as usize) <= MAX_C2PA_BYTES
            && out.c2pa_raw.len().saturating_add(len as usize) <= MAX_C2PA_BYTES
        {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                out.c2pa_raw.extend_from_slice(&data);
            }
        } else if &ctype == b"eXIf" && (len as usize) <= MAX_TEXT_CHUNK_BYTES {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                if let Some(parsed) = parse_tiff_exif(&data) {
                    out.merge_tiff_exif(parsed);
                }
            }
        }

        if reader.seek(SeekFrom::Start(next_offset)).is_err() {
            break;
        }
    }
    out
}

/// 流式扫描 RIFF WebP 块（跳过 `VP8`/`VP8L`/`ANMF` 图像帧，仅读 `EXIF`/`XMP `/`C2PA`/`jumb`）。
pub fn extract_webp_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    let mut riff = [0u8; 12];
    if total_len < 20
        || reader.seek(SeekFrom::Start(0)).is_err()
        || reader.read_exact(&mut riff).is_err()
        || &riff[0..4] != b"RIFF"
        || &riff[8..12] != b"WEBP"
    {
        return out;
    }

    let mut hdr = [0u8; 8];
    for _ in 0..4096 {
        let Ok(pos) = reader.stream_position() else {
            break;
        };
        if pos.saturating_add(8) > total_len || reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let fourcc = [hdr[0], hdr[1], hdr[2], hdr[3]];
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;
        let padded = len + (len & 1);
        let Some(next_offset) = pos
            .checked_add(8)
            .and_then(|v| v.checked_add(padded))
            .filter(|&end| end <= total_len)
        else {
            break;
        };

        if &fourcc == b"XMP " && (len as usize) <= MAX_TEXT_CHUNK_BYTES {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                out.xmp_xml.push(String::from_utf8_lossy(&data).into_owned());
            }
        } else if &fourcc == b"EXIF" && (len as usize) <= MAX_TEXT_CHUNK_BYTES {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                if let Some(parsed) = parse_tiff_exif(&data) {
                    out.merge_tiff_exif(parsed);
                }
            }
        } else if (&fourcc == b"C2PA" || &fourcc == b"jumb")
            && (len as usize) <= MAX_C2PA_BYTES
            && out.c2pa_raw.len().saturating_add(len as usize) <= MAX_C2PA_BYTES
        {
            let mut data = vec![0u8; len as usize];
            if reader.read_exact(&mut data).is_ok() {
                out.c2pa_raw.extend_from_slice(&data);
            }
        }

        if reader.seek(SeekFrom::Start(next_offset)).is_err() {
            break;
        }
    }
    out
}

/// 扫描 JPEG 头部 APP1（EXIF / XMP）、APP11（JUMBF C2PA）与 COM 注释段（遇到 SOS 即停）。
pub fn extract_jpeg_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(total_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    let mut soi = [0u8; 2];
    if total_len < 4
        || reader.seek(SeekFrom::Start(0)).is_err()
        || reader.read_exact(&mut soi).is_err()
        || soi != [0xFF, 0xD8]
    {
        return out;
    }

    let mut mark = [0u8; 2];
    let mut len_buf = [0u8; 2];
    for _ in 0..4096 {
        if reader.read_exact(&mut mark).is_err() {
            break;
        }
        while mark[0] == 0xFF && mark[1] == 0xFF {
            let mut b = [0u8; 1];
            if reader.read_exact(&mut b).is_err() {
                return out;
            }
            mark[1] = b[0];
        }
        if mark[0] != 0xFF {
            break;
        }
        let code = mark[1];
        if code == 0xDA || code == 0xD9 {
            break;
        }
        if (0xD0..=0xD8).contains(&code) || code == 0x01 {
            continue;
        }
        if reader.read_exact(&mut len_buf).is_err() {
            break;
        }
        let seg_len = u16::from_be_bytes(len_buf) as usize;
        if seg_len < 2 {
            break;
        }
        let payload_len = seg_len - 2;
        let Ok(payload_pos) = reader.stream_position() else {
            break;
        };
        let Some(next_pos) = payload_pos.checked_add(payload_len as u64).filter(|&p| p <= total_len)
        else {
            break;
        };

        if matches!(code, 0xE1 | 0xEB | 0xFE) && payload_len <= MAX_TEXT_CHUNK_BYTES {
            let mut data = vec![0u8; payload_len];
            if reader.read_exact(&mut data).is_ok() {
                match code {
                    0xE1 => {
                        if let Some(xmp) = data.strip_prefix(b"http://ns.adobe.com/xap/1.0/\0") {
                            out.xmp_xml.push(String::from_utf8_lossy(xmp).into_owned());
                        } else if let Some(exif) = data.strip_prefix(b"Exif\0\0") {
                            if let Some(parsed) = parse_tiff_exif(exif) {
                                out.merge_tiff_exif(parsed);
                            }
                        }
                    }
                    0xEB => {
                        if data.len() > 8 && (&data[0..2] == b"JP" || contains_ascii(&data, b"c2pa")) {
                            let avail = MAX_C2PA_BYTES.saturating_sub(out.c2pa_raw.len());
                            let take = payload_len.min(avail);
                            out.c2pa_raw.extend_from_slice(&data[..take]);
                        }
                    }
                    0xFE => {
                        let s = String::from_utf8_lossy(&data).trim().to_string();
                        if !s.is_empty() {
                            out.exif_texts.push(s);
                        }
                    }
                    _ => {}
                }
            }
        }
        if reader.seek(SeekFrom::Start(next_pos)).is_err() {
            break;
        }
    }
    out
}

/// 读取 TIFF 文件并解析 IFD0 / Exif SubIFD / GPS SubIFD 与 tag 700 XMP（小文件单次读入，>2 MB 大文件按偏移流式 seek 兼容尾部 IFD）。
pub fn extract_tiff_meta<R: Read + Seek>(reader: &mut R) -> RawContainerMeta {
    let mut out = RawContainerMeta::default();
    let Ok(file_len) = reader.seek(SeekFrom::End(0)) else {
        return out;
    };
    if file_len < 8 {
        return out;
    }
    if file_len <= MAX_TIFF_READ_BYTES {
        if reader.seek(SeekFrom::Start(0)).is_err() {
            return out;
        }
        let mut buf = Vec::with_capacity((file_len as usize).min(64 * 1024));
        if reader.take(MAX_TIFF_READ_BYTES).read_to_end(&mut buf).is_err() {
            return out;
        }
        if let Some(parsed) = parse_tiff_exif(&buf) {
            out.merge_tiff_exif(parsed);
        }
    } else if let Some(parsed) = parse_tiff_exif_seek(reader) {
        out.merge_tiff_exif(parsed);
    }
    out
}

fn parse_png_text_chunk(ctype: &[u8; 4], data: &[u8]) -> Option<(String, String)> {
    let sep = data.iter().position(|&b| b == 0).filter(|&i| i > 0)?;
    let key = String::from_utf8_lossy(&data[..sep]).into_owned();
    let val = match ctype {
        b"tEXt" => String::from_utf8_lossy(&data[sep + 1..]).into_owned(),
        b"zTXt" => {
            if sep + 2 > data.len() || data[sep + 1] != 0 {
                return None;
            }
            inflate_utf8(&data[sep + 2..])?
        }
        b"iTXt" => {
            if sep + 3 > data.len() {
                return None;
            }
            let comp_flag = data[sep + 1];
            let rest = &data[sep + 3..];
            let lang_end = rest.iter().position(|&b| b == 0)?;
            let after_lang = &rest[lang_end + 1..];
            let trans_end = after_lang.iter().position(|&b| b == 0)?;
            let raw_val = &after_lang[trans_end + 1..];
            if comp_flag == 1 {
                inflate_utf8(raw_val)?
            } else {
                String::from_utf8_lossy(raw_val).into_owned()
            }
        }
        _ => return None,
    };
    Some((key, val))
}

fn inflate_utf8(compressed: &[u8]) -> Option<String> {
    let mut out = String::new();
    ZlibDecoder::new(compressed)
        .take(2 * 1024 * 1024)
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}

/// 解码 ImageMagick / GIMP 写入 PNG `Raw profile type exif` 的十六进制载荷。
fn decode_raw_profile_hex(text: &str) -> Option<Vec<u8>> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    // 跳过首部类型名（如 "exif"）与十进制长度行（如 "1234"）
    let first = lines.next()?;
    let hex_body: String = if first.eq_ignore_ascii_case("exif") {
        let _len_line = lines.next();
        lines.collect()
    } else if first.bytes().all(|b| b.is_ascii_digit()) {
        lines.collect()
    } else {
        std::iter::once(first).chain(lines).collect()
    };
    let clean: Vec<u8> = hex_body.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    if clean.len() < 16 || clean.len() % 2 != 0 || clean.len() > MAX_TEXT_CHUNK_BYTES * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn contains_ascii(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn extract_tiff_meta_handles_trailing_ifd_beyond_2mb() {
        // 构造一个 2.5 MB 以上的 TIFF：头部位于 0..8，像素填充跨越前 2 MB，IFD0 与 Exif SubIFD/XMP 位于文件尾部
        let pad_len: usize = (MAX_TIFF_READ_BYTES as usize) + 128 * 1024;
        let ifd0_off: u32 = 8 + pad_len as u32;
        let mut bytes = vec![0u8; 8 + pad_len];
        bytes[0..2].copy_from_slice(b"II");
        bytes[2..4].copy_from_slice(&42u16.to_le_bytes());
        bytes[4..8].copy_from_slice(&ifd0_off.to_le_bytes());

        let make_bytes = b"Hasselblad\0";
        let xmp_bytes = b"<x:xmpmeta>trailing-ifd-xmp</x:xmpmeta>";
        // IFD0: 3 entries (Make 0x010F, XMP 0x02BC, ExifSubIFD 0x8769)
        let ifd0_size: u32 = 2 + 3 * 12 + 4;
        let make_off: u32 = ifd0_off + ifd0_size;
        let xmp_off: u32 = make_off + make_bytes.len() as u32;
        let exif_ifd_off: u32 = xmp_off + xmp_bytes.len() as u32;

        bytes.extend_from_slice(&3u16.to_le_bytes());
        // Entry 1: Make
        bytes.extend_from_slice(&0x010Fu16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&(make_bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&make_off.to_le_bytes());
        // Entry 2: XMP tag 700
        bytes.extend_from_slice(&0x02BCu16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&(xmp_bytes.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&xmp_off.to_le_bytes());
        // Entry 3: Exif SubIFD pointer
        bytes.extend_from_slice(&0x8769u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&exif_ifd_off.to_le_bytes());
        // Next IFD = 0
        bytes.extend_from_slice(&0u32.to_le_bytes());
        // Payloads
        bytes.extend_from_slice(make_bytes);
        bytes.extend_from_slice(xmp_bytes);
        // Exif SubIFD: 1 entry (ISO 0x8827 = 400)
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&0x8827u16.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&400u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());

        let mut cursor = Cursor::new(bytes);
        let meta = extract_tiff_meta(&mut cursor);
        let exif = meta.exif.as_ref().expect("尾部 IFD TIFF 应提取到 EXIF 元数据");
        assert_eq!(exif.make, "Hasselblad");
        assert_eq!(exif.iso, Some(400));
        assert!(meta.xmp_xml.iter().any(|x| x.contains("trailing-ifd-xmp")));
    }
}
