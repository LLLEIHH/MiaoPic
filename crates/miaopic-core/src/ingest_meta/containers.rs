//! 图像容器底层块流式提取：PNG (`tEXt`/`zTXt`/`iTXt`/`caBX`)、WebP (`EXIF`/`XMP `)、JPEG (`APP1`/`APP11`/`COM`)。
//!
//! 所有读取均设置严格内存预算，跳过大体积图像像素载荷（如 PNG `IDAT` / WebP `VP8*`），
//! 单张大图元数据探测通常在 < 0.2ms 内完成。

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

use flate2::read::ZlibDecoder;

const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_TEXT_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_C2PA_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHUNKS: usize = 100_000;

/// 从容器头/扩展块中提取的原始元数据载体。
#[derive(Debug, Default, Clone)]
pub struct RawContainerMeta {
    pub text_chunks: BTreeMap<String, String>,
    pub xmp_xml: Vec<String>,
    pub exif_texts: Vec<String>,
    pub c2pa_raw: Vec<u8>,
}

/// 流式扫描 PNG 全部块（跳过大体积 `IDAT`，捕获 `tEXt`/`zTXt`/`iTXt` 与 C2PA `caBX`）。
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
                out.exif_texts.extend(extract_exif_user_strings(&data));
            }
        }

        if reader.seek(SeekFrom::Start(next_offset)).is_err() {
            break;
        }
    }
    out
}

/// 流式扫描 RIFF WebP 块（跳过 `VP8`/`VP8L`/`ANMF` 图像帧，仅读 `EXIF`/`XMP `/`C2PA`）。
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
                let slice = data.strip_prefix(b"Exif\0\0").unwrap_or(&data);
                out.exif_texts.extend(extract_exif_user_strings(slice));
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
        // 跳过连续 0xFF 填充字节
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
        // SOS (0xDA) / EOI (0xD9) 后即进入熵编码像素流，无需继续读
        if code == 0xDA || code == 0xD9 {
            break;
        }
        // RST0..RST7 与 TEM 无长度字段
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
                            out.exif_texts.extend(extract_exif_user_strings(exif));
                        }
                    }
                    0xEB => {
                        // APP11 JUMBF（ISO/IEC 19566-5）：跳 2 字节 CI + 2 字节 En + 4 字节 Z，拼接 C2PA 负载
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

/// 从 TIFF/EXIF 二进制块中安全提取 `ImageDescription` (0x010E)、`Make` (0x010F)、`Software` (0x0131)、
/// `XPComment` (0x9C9C) 与 Exif SubIFD `UserComment` (0x9286) 文本（兼容 A1111/ComfyUI 写进 WebP/JPEG EXIF 的参数）。
pub fn extract_exif_user_strings(tiff: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if tiff.len() < 8 {
        return out;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return out,
    };
    let rd16 = |off: usize| -> Option<u16> {
        let s = tiff.get(off..off + 2)?;
        Some(if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
    };
    let rd32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    if rd16(2) != Some(42) {
        return out;
    }
    let Some(ifd0) = rd32(4).map(|v| v as usize) else {
        return out;
    };

    let mut sub_ifds = Vec::new();
    let parse_ifd = |ifd_off: usize, sub_out: &mut Vec<usize>, texts: &mut Vec<String>| {
        let Some(cnt) = rd16(ifd_off).map(|v| v as usize) else {
            return;
        };
        for i in 0..cnt.min(256) {
            let entry = ifd_off + 2 + i * 12;
            let (Some(tag), Some(dtype), Some(count), Some(val_off)) =
                (rd16(entry), rd16(entry + 2), rd32(entry + 4), rd32(entry + 8))
            else {
                break;
            };
            if tag == 0x8769 {
                sub_out.push(val_off as usize);
                continue;
            }
            if !matches!(tag, 0x010E | 0x010F | 0x0110 | 0x0131 | 0x9286 | 0x9C9C) {
                continue;
            }
            let unit = match dtype {
                1 | 2 | 7 => 1usize,
                _ => continue,
            };
            let byte_len = (count as usize).saturating_mul(unit);
            if byte_len == 0 || byte_len > MAX_TEXT_CHUNK_BYTES {
                continue;
            }
            let slice = if byte_len <= 4 {
                tiff.get(entry + 8..entry + 8 + byte_len)
            } else {
                let off = val_off as usize;
                tiff.get(off..off.saturating_add(byte_len))
            };
            let Some(bytes) = slice else {
                continue;
            };
            let decoded = match tag {
                0x9286 => decode_exif_user_comment(bytes, le),
                0x9C9C => decode_utf16_le(bytes),
                _ => String::from_utf8_lossy(bytes).trim_matches('\0').trim().to_string(),
            };
            if !decoded.is_empty() {
                if tag == 0x010F {
                    texts.push(format!("EXIF_MAKE:{decoded}"));
                } else if tag == 0x0131 {
                    texts.push(format!("EXIF_SOFTWARE:{decoded}"));
                } else {
                    texts.push(decoded);
                }
            }
        }
    };

    parse_ifd(ifd0, &mut sub_ifds, &mut out);
    for sub in sub_ifds {
        let mut dummy = Vec::new();
        parse_ifd(sub, &mut dummy, &mut out);
    }
    out
}

fn decode_exif_user_comment(bytes: &[u8], default_le: bool) -> String {
    if bytes.len() >= 8 {
        match &bytes[0..8] {
            b"UNICODE\0" => {
                let payload = &bytes[8..];
                // 优先判断大端/小端 BOM 或零字节分布（A1111 写 WebP/JPEG 常为 UTF-16BE）
                if payload.starts_with(&[0xFE, 0xFF]) {
                    return decode_utf16_be(&payload[2..]);
                }
                if payload.starts_with(&[0xFF, 0xFE]) {
                    return decode_utf16_le(&payload[2..]);
                }
                let be_zeros = payload.iter().step_by(2).take(32).filter(|&&b| b == 0).count();
                let le_zeros = payload.iter().skip(1).step_by(2).take(32).filter(|&&b| b == 0).count();
                let use_be = if be_zeros != le_zeros { be_zeros > le_zeros } else { !default_le };
                return if use_be { decode_utf16_be(payload) } else { decode_utf16_le(payload) };
            }
            b"ASCII\0\0\0" => {
                return String::from_utf8_lossy(&bytes[8..]).trim_matches('\0').trim().to_string();
            }
            _ => {}
        }
    }
    String::from_utf8_lossy(bytes).trim_matches('\0').trim().to_string()
}

fn decode_utf16_be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_matches('\0').trim().to_string()
}

fn decode_utf16_le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units).trim_matches('\0').trim().to_string()
}

pub(crate) fn contains_ascii(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}
