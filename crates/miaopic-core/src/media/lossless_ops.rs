//! 免重编码无损快车道（Zero-Decode Fast-Path）：
//! - JPEG / PNG / WebP 流式隐私与 HDR 元数据清洗（0 画质损耗、保留/可选 ICC）
//! - WebP RIFF `VP8X` + `ICCP` 块无损注入（供广色域 Display P3 导出使用）
//! - 复导 `lossless_rotate` 的 $D_4$ 群 EXIF 方向无损旋转

use std::fs;
use std::path::Path;

use crate::db::util::write_part_atomic;
use crate::error::{MiaoError, MiaoResult};
use crate::media::format::{self, ImageFormat};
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

/// 面向文件的一站式零重编码元数据清洗（自动识别 JPEG / PNG / WebP）。
pub fn lossless_scrub_file(src: &Path, dst: &Path, opts: ScrubOptions) -> MiaoResult<usize> {
    let bytes = fs::read(src)?;
    let fmt = format::detect_format(src, &bytes)?;
    let out = lossless_scrub_bytes(fmt, &bytes, opts)?;
    if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    write_part_atomic(dst, &out)?;
    Ok(out.len())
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

/// 面向文件的无损 90° / 180° / 270° 顺时针旋转（重写 EXIF Orientation，0 像素重编码）。
pub fn lossless_rotate_file(src: &Path, dst: &Path, rotate_cw_deg: i32) -> MiaoResult<usize> {
    let bytes = fs::read(src)?;
    let fmt = format::detect_format(src, &bytes)?;
    let out = lossless_rotate_orientation(fmt, &bytes, rotate_cw_deg)?;
    if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    write_part_atomic(dst, &out)?;
    Ok(out.len())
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

    let mut pos = 2usize;
    while pos < slice.len() {
        if slice[pos] != 0xFF {
            out.extend_from_slice(&slice[pos..]);
            break;
        }
        let marker_start = pos;
        while pos < slice.len() && slice[pos] == 0xFF {
            pos += 1;
        }
        if pos >= slice.len() {
            break;
        }
        let marker = slice[pos];
        pos += 1;
        if marker == 0xDA {
            out.extend_from_slice(&slice[marker_start..]);
            return Ok(out);
        }
        if marker == 0xD9 {
            out.extend_from_slice(&[0xFF, 0xD9]);
            return Ok(out);
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            out.extend_from_slice(&[0xFF, marker]);
            continue;
        }
        if pos + 2 > slice.len() {
            return Err(MiaoError::DecodeFailed("JPEG 段头截断".into()));
        }
        let seg_len = u16::from_be_bytes([slice[pos], slice[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > slice.len() {
            return Err(MiaoError::DecodeFailed("JPEG 段长度非法".into()));
        }
        let payload = &slice[pos + 2..pos + seg_len];
        let keep = match marker {
            0xE1 => {
                let is_hdr_xmp = payload.starts_with(b"http://ns.adobe.com/xap/1.0/\0")
                    && std::str::from_utf8(payload).is_ok_and(|s| {
                        s.contains("hdrgm:") || s.contains("HDRGainMap") || s.contains("GContainer")
                    });
                !(opts.strip_privacy || (opts.strip_hdr && is_hdr_xmp))
            }
            0xE2 => {
                if payload.starts_with(b"ICC_PROFILE\0") {
                    opts.keep_icc
                } else if payload.starts_with(b"MPF\0")
                    || payload.starts_with(b"urn:iso:std:iso:ts:21496:-1\0")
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
            out.extend_from_slice(&[0xFF, marker]);
            out.extend_from_slice(&slice[pos..pos + seg_len]);
        }
        pos += seg_len;
    }
    Ok(out)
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

pub(super) fn ensure_webp_vp8x(chunks: &mut Vec<([u8; 4], Vec<u8>)>, w: u32, h: u32, add_flag: u8) {
    let has_alpha = chunks.iter().any(|(t, _)| t == b"ALPH");
    if let Some((_, vp8x)) = chunks.iter_mut().find(|(t, _)| t == b"VP8X") {
        if !vp8x.is_empty() {
            vp8x[0] |= add_flag;
        }
    } else {
        let mut vp8x = vec![0u8; 10];
        vp8x[0] = add_flag | if has_alpha { 0x10 } else { 0 };
        vp8x[4..7].copy_from_slice(&w.saturating_sub(1).to_le_bytes()[..3]);
        vp8x[7..10].copy_from_slice(&h.saturating_sub(1).to_le_bytes()[..3]);
        chunks.insert(0, (*b"VP8X", vp8x));
    }
}

/// WebP 零解码 RIFF Chunk 流式清洗（剥离 `EXIF`/`XMP `，同步更新 `VP8X` 标志位与 RIFF 长度）。
pub fn scrub_webp_metadata(bytes: &[u8], opts: ScrubOptions) -> MiaoResult<Vec<u8>> {
    let mut has_iccp = false;
    let mut chunks: Vec<_> = parse_webp_chunks(bytes)?
        .into_iter()
        .filter(|(fourcc, _)| match fourcc {
            b"EXIF" | b"XMP " => !(opts.strip_privacy || opts.strip_hdr),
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
            if opts.strip_privacy || opts.strip_hdr {
                vp8x[0] &= !(0x08 | 0x04);
            }
            if has_iccp { vp8x[0] |= 0x20; } else { vp8x[0] &= !0x20; }
        }
    }
    Ok(assemble_webp_riff(&chunks))
}

/// 将 ICC Profile 无损注入 WebP RIFF 流（自动构造或更新 `VP8X` + `ICCP` 块）。
pub fn inject_webp_icc(webp_bytes: &[u8], icc: &[u8], width: u32, height: u32) -> Vec<u8> {
    if icc.is_empty() {
        return webp_bytes.to_vec();
    }
    let Ok(raw_chunks) = parse_webp_chunks(webp_bytes) else {
        return webp_bytes.to_vec();
    };
    let mut chunks: Vec<_> = raw_chunks.into_iter().filter(|(t, _)| t != b"ICCP").collect();
    ensure_webp_vp8x(&mut chunks, width, height, 0x20);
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
