//! 商业设计工程容器预览直提引擎（零 `zip` crate 膨胀，流式中心目录寻址）。
//!
//! - **ZIP 工程包**（`.sketch` / `.fig` / `.kra` / `.ora`）：直接从文件尾读取 ZIP EOCD +
//!   Central Directory（支持 ZIP64），仅流式解压内嵌的 `preview.png` / `thumbnail.png` / `mergedimage.png`；
//! - **Blender (`.blend`)**：支持未压缩与 Gzip 压缩 `.blend`，解析原生 `TEST` 缩略图数据块并垂直翻转；
//! - **Affinity (`.afdesign` / `.afphoto` / `.afpub`) 与 Cinema 4D (`.c4d`)**：有界扫描内嵌 PNG / JPEG 预览段。

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use flate2::read::{DeflateDecoder, GzDecoder};

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::format::lower_ext;

const MAX_ZIP_PREVIEW_BYTES: usize = 64 * 1024 * 1024;
const MAX_SCAN_PREFIX_BYTES: usize = 8 * 1024 * 1024;
const MAX_BLEND_TOTAL_SKIP_BYTES: u64 = 64 * 1024 * 1024;
const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
const ZIP64_LOCATOR_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x07];
const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4B, 0x06, 0x06];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];

pub fn design_container_extensions() -> &'static [&'static str] {
    &["sketch", "fig", "afdesign", "afphoto", "afpub", "blend", "c4d", "kra", "ora"]
}

pub fn is_design_container_ext(ext: &str) -> bool {
    let norm = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    design_container_extensions().contains(&norm.as_str())
}

/// 从磁盘路径流式提取设计工程包内嵌预览图（避免全量读入百 MB 工程文件）。
pub fn decode_design_container_file(path: &Path) -> MiaoResult<(DecodedImage, u32, u32)> {
    let ext = lower_ext(path);
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    if len == 0 {
        return Err(MiaoError::DecodeFailed(format!("工程文件为空：{}", path.display())));
    }
    decode_design_container_reader(&mut BufReader::with_capacity(64 * 1024, file), &ext, len)
}

/// 从内存字节流提取设计工程包内嵌预览图。
pub fn decode_design_container_bytes(bytes: &[u8], ext: &str) -> MiaoResult<(DecodedImage, u32, u32)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("工程文件为空".into()));
    }
    decode_design_container_reader(&mut Cursor::new(bytes), ext, bytes.len() as u64)
}

fn decode_design_container_reader<R: Read + Seek>(
    r: &mut R,
    ext: &str,
    file_len: u64,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    let norm = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let img = match norm.as_str() {
        "sketch" => decode_zip_candidates(r, file_len, &["previews/preview.png", "preview.png"])?,
        "fig" => decode_zip_candidates(r, file_len, &["thumbnail.png", "preview.png"])
            .or_else(|_| decode_embedded_image_prefix(r, file_len, "Figma"))?,
        "kra" => decode_zip_candidates(r, file_len, &["mergedimage.png", "preview.png"])?,
        "ora" => decode_zip_candidates(r, file_len, &["mergedimage.png", "thumbnails/thumbnail.png"])?,
        "blend" => decode_blend_thumbnail(r)?,
        "afdesign" | "afphoto" | "afpub" => decode_embedded_image_prefix(r, file_len, "Affinity")?,
        "c4d" => decode_embedded_image_prefix(r, file_len, "Cinema 4D")?,
        _ => {
            let mut head = [0u8; 8];
            r.seek(SeekFrom::Start(0))?;
            let n = r.read(&mut head)?;
            r.seek(SeekFrom::Start(0))?;
            if n >= 7 && &head[..7] == b"BLENDER" || (n >= 2 && head[..2] == [0x1F, 0x8B]) {
                decode_blend_thumbnail(r)?
            } else if n >= 4 && &head[..4] == b"PK\x03\x04" {
                decode_zip_candidates(
                    r, file_len,
                    &["mergedimage.png", "previews/preview.png", "thumbnail.png", "preview.png", "thumbnails/thumbnail.png"],
                )?
            } else {
                decode_embedded_image_prefix(r, file_len, "工程容器")?
            }
        }
    };
    let (nw, nh) = (img.width, img.height);
    Ok((img, nw, nh))
}

fn decode_zip_candidates<R: Read + Seek>(r: &mut R, file_len: u64, candidates: &[&str]) -> MiaoResult<DecodedImage> {
    decode_embedded_raster(&extract_zip_entry(r, file_len, candidates)?)
}

fn decode_embedded_raster(raw: &[u8]) -> MiaoResult<DecodedImage> {
    if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (mut img, icc) = decode::decode_png_fast_with_icc(raw, true)?;
        if let Some(icc_bytes) = icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
        }
        return Ok(img);
    }
    if raw.starts_with(&[0xFF, 0xD8, 0xFF]) {
        let (mut img, icc) = decode::decode_jpeg_fast_with_icc(raw, true)?;
        if let Some(icc_bytes) = icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
        }
        return Ok(img);
    }
    if raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return decode::decode_webp_fast(raw);
    }
    Err(MiaoError::DecodeFailed("工程包内嵌预览不是受支持的 PNG/JPEG/WebP 图像".into()))
}

/// 流式解析 ZIP EOCD + Central Directory（支持 ZIP64），仅解压首个命中的候选预览项。
pub(crate) fn extract_zip_entry<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
    candidates: &[&str],
) -> MiaoResult<Vec<u8>> {
    if file_len < 22 {
        return Err(MiaoError::DecodeFailed("ZIP 工程包过短，缺少中心目录".into()));
    }
    let tail_len = file_len.min(65_557) as usize;
    r.seek(SeekFrom::Start(file_len - tail_len as u64))?;
    let mut tail = vec![0u8; tail_len];
    r.read_exact(&mut tail)?;

    let eocd_rel = tail
        .windows(4)
        .rposition(|w| w == ZIP_EOCD_SIG)
        .ok_or_else(|| MiaoError::DecodeFailed("ZIP 工程包未找到 EOCD 标记".into()))?;
    if eocd_rel + 22 > tail.len() {
        return Err(MiaoError::DecodeFailed("ZIP EOCD 结构截断".into()));
    }
    let eocd = &tail[eocd_rel..];
    let mut entry_count = u64::from(rd_u16_le(eocd, 10));
    let mut cd_size = u64::from(rd_u32_le(eocd, 12));
    let mut cd_offset = u64::from(rd_u32_le(eocd, 16));

    if (cd_offset == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF || entry_count == 0xFFFF) && eocd_rel >= 20 {
        let loc = &tail[eocd_rel - 20..eocd_rel];
        if loc[0..4] == ZIP64_LOCATOR_SIG {
            let z64_off = rd_u64_le(loc, 8);
            if z64_off.checked_add(56).is_some_and(|end| end <= file_len) {
                r.seek(SeekFrom::Start(z64_off))?;
                let mut z64 = [0u8; 56];
                r.read_exact(&mut z64)?;
                if z64[0..4] == ZIP64_EOCD_SIG {
                    entry_count = rd_u64_le(&z64, 32);
                    cd_size = rd_u64_le(&z64, 40);
                    cd_offset = rd_u64_le(&z64, 48);
                }
            }
        }
    }

    if cd_size > 32 * 1024 * 1024 || cd_offset.saturating_add(cd_size) > file_len {
        return Err(MiaoError::DecodeFailed("ZIP 中心目录偏移越界".into()));
    }
    r.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_size as usize];
    r.read_exact(&mut cd)?;

    let mut best: Option<(usize, u16, u64, u64, u64)> = None;
    let mut pos = 0usize;
    for _ in 0..(entry_count.min(65_536) as usize) {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != ZIP_CD_SIG {
            break;
        }
        let method = rd_u16_le(&cd, pos + 10);
        let (mut comp_size, mut uncomp_size) = (u64::from(rd_u32_le(&cd, pos + 20)), u64::from(rd_u32_le(&cd, pos + 24)));
        let (name_len, extra_len, comment_len) = (
            usize::from(rd_u16_le(&cd, pos + 28)),
            usize::from(rd_u16_le(&cd, pos + 30)),
            usize::from(rd_u16_le(&cd, pos + 32)),
        );
        let mut local_off = u64::from(rd_u32_le(&cd, pos + 42));
        let next = pos + 46 + name_len + extra_len + comment_len;
        if next > cd.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cd[pos + 46..pos + 46 + name_len]).replace('\\', "/").to_ascii_lowercase();
        if comp_size == 0xFFFF_FFFF || uncomp_size == 0xFFFF_FFFF || local_off == 0xFFFF_FFFF {
            parse_zip64_extra(&cd[pos + 46 + name_len..pos + 46 + name_len + extra_len], &mut uncomp_size, &mut comp_size, &mut local_off);
        }
        if let Some(prio) = candidates.iter().position(|c| name == *c) {
            if best.is_none_or(|b| prio < b.0) {
                best = Some((prio, method, comp_size, uncomp_size, local_off));
                if prio == 0 {
                    break;
                }
            }
        }
        pos = next;
    }

    let (_, method, comp_size, uncomp_size, local_off) = best.ok_or_else(|| {
        MiaoError::UnsupportedFormat("该工程包未包含标准内嵌预览图（preview.png / thumbnail.png）".into())
    })?;
    let uncomp_len = usize::try_from(uncomp_size)
        .map_err(|_| MiaoError::DecodeFailed("ZIP 内嵌预览图解压大小溢出".into()))?;
    let comp_len = usize::try_from(comp_size)
        .map_err(|_| MiaoError::DecodeFailed("ZIP 内嵌预览图压缩大小溢出".into()))?;
    if uncomp_len == 0 || uncomp_len > MAX_ZIP_PREVIEW_BYTES || comp_len > MAX_ZIP_PREVIEW_BYTES {
        return Err(MiaoError::DecodeFailed("ZIP 内嵌预览图大小超限或为空".into()));
    }

    r.seek(SeekFrom::Start(local_off))?;
    let mut lfh = [0u8; 30];
    r.read_exact(&mut lfh)?;
    if lfh[0..4] != ZIP_LFH_SIG {
        return Err(MiaoError::DecodeFailed("ZIP Local File Header 签名无效".into()));
    }
    r.seek(SeekFrom::Current((u64::from(rd_u16_le(&lfh, 26)) + u64::from(rd_u16_le(&lfh, 28))) as i64))?;

    let comp_buf = read_exact_bounded(r, comp_len)
        .map_err(|e| MiaoError::DecodeFailed(format!("ZIP 内嵌预览数据截断: {e}")))?;
    match method {
        0 => Ok(comp_buf),
        8 => {
            let mut out = Vec::with_capacity(uncomp_len.min(1024 * 1024));
            DeflateDecoder::new(Cursor::new(&comp_buf))
                .take(MAX_ZIP_PREVIEW_BYTES as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| MiaoError::DecodeFailed(format!("ZIP Deflate 解压预览失败: {e}")))?;
            if out.len() > MAX_ZIP_PREVIEW_BYTES {
                return Err(MiaoError::DecodeFailed("ZIP 内嵌预览图解压后超出安全上限".into()));
            }
            Ok(out)
        }
        other => Err(MiaoError::UnsupportedFormat(format!("ZIP 内嵌预览使用不支持的压缩方式 {other}"))),
    }
}

fn parse_zip64_extra(extra: &[u8], uncomp: &mut u64, comp: &mut u64, off: &mut u64) {
    let mut p = 0;
    while p + 4 <= extra.len() {
        let (id, sz) = (rd_u16_le(extra, p), usize::from(rd_u16_le(extra, p + 2)));
        if p + 4 + sz > extra.len() {
            break;
        }
        if id == 0x0001 {
            let d = &extra[p + 4..p + 4 + sz];
            let mut dp = 0;
            if *uncomp == 0xFFFF_FFFF && dp + 8 <= d.len() { *uncomp = rd_u64_le(d, dp); dp += 8; }
            if *comp == 0xFFFF_FFFF && dp + 8 <= d.len() { *comp = rd_u64_le(d, dp); dp += 8; }
            if *off == 0xFFFF_FFFF && dp + 8 <= d.len() { *off = rd_u64_le(d, dp); }
            return;
        }
        p += 4 + sz;
    }
}

fn decode_blend_thumbnail<R: Read + Seek>(r: &mut R) -> MiaoResult<DecodedImage> {
    r.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 2];
    r.read_exact(&mut magic)?;
    r.seek(SeekFrom::Start(0))?;
    if magic == [0x1F, 0x8B] {
        parse_blend_stream(&mut GzDecoder::new(r))
    } else {
        parse_blend_stream(r)
    }
}

fn read_exact_bounded<R: Read>(r: &mut R, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(len.min(64 * 1024));
    r.take(len as u64).read_to_end(&mut buf)?;
    if buf.len() != len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "容器数据块提前 EOF 截断",
        ));
    }
    Ok(buf)
}

fn parse_blend_stream<R: Read>(r: &mut R) -> MiaoResult<DecodedImage> {
    let mut hdr = [0u8; 12];
    r.read_exact(&mut hdr).map_err(|e| MiaoError::DecodeFailed(format!("读取 Blender 文件头失败: {e}")))?;
    if &hdr[0..7] != b"BLENDER" {
        return Err(MiaoError::UnsupportedFormat("不支持该 Blender 压缩格式（仅支持标准/Gzip .blend 内嵌 TEST 缩略图）".into()));
    }
    let ptr_size: usize = match hdr[7] {
        b'_' => 4,
        b'-' => 8,
        _ => return Err(MiaoError::DecodeFailed("Blender 指针宽度标记非法".into())),
    };
    let be = hdr[8] == b'V';
    let mut bhead = vec![0u8; 16 + ptr_size];
    let mut total_skipped: u64 = 0;
    for _ in 0..128 {
        if r.read_exact(&mut bhead).is_err() {
            break;
        }
        let code = &bhead[0..4];
        let size = if be { u32::from_be_bytes([bhead[4], bhead[5], bhead[6], bhead[7]]) } else { rd_u32_le(&bhead, 4) } as usize;
        if code == b"TEST" && (8..=16 * 1024 * 1024).contains(&size) {
            let payload = read_exact_bounded(r, size)
                .map_err(|e| MiaoError::DecodeFailed(format!("Blender TEST 数据块截断: {e}")))?;
            let rd_i32 = |o: usize| {
                let b = [payload[o], payload[o + 1], payload[o + 2], payload[o + 3]];
                if be { i32::from_be_bytes(b) } else { i32::from_le_bytes(b) }
            };
            let (w, h) = (rd_i32(0), rd_i32(4));
            if w <= 0 || h <= 0 || w > 2048 || h > 2048 {
                return Err(MiaoError::DecodeFailed(format!("Blender TEST 缩略图尺寸非法：{w}×{h}")));
            }
            let (wu, hu) = (w as usize, h as usize);
            let need = wu * hu * 4;
            if payload.len() < 8 + need {
                return Err(MiaoError::DecodeFailed("Blender TEST 像素数据不完整".into()));
            }
            let src = &payload[8..8 + need];
            let mut flipped = vec![0u8; need];
            let row_bytes = wu * 4;
            for y in 0..hu {
                flipped[y * row_bytes..(y + 1) * row_bytes]
                    .copy_from_slice(&src[(hu - 1 - y) * row_bytes..(hu - y) * row_bytes]);
            }
            return DecodedImage::new(w as u32, h as u32, flipped);
        }
        let skip_len = size as u64;
        if code == b"ENDB"
            || code == b"DNA1"
            || total_skipped.saturating_add(skip_len) > MAX_BLEND_TOTAL_SKIP_BYTES
        {
            break;
        }
        let copied = std::io::copy(&mut r.take(skip_len), &mut std::io::sink())?;
        total_skipped = total_skipped.saturating_add(copied);
        if copied < skip_len {
            break;
        }
    }
    Err(MiaoError::UnsupportedFormat("该 Blender 文件未包含内嵌 TEST 缩略图".into()))
}

fn decode_embedded_image_prefix<R: Read + Seek>(r: &mut R, file_len: u64, label: &str) -> MiaoResult<DecodedImage> {
    r.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; (file_len as usize).min(MAX_SCAN_PREFIX_BYTES)];
    r.read_exact(&mut buf)?;
    if let Some(png) = find_embedded_png(&buf) {
        if let Ok(img) = decode_embedded_raster(png) {
            return Ok(img);
        }
    }
    if let Some(jpg) = find_embedded_jpeg(&buf) {
        if let Ok(img) = decode_embedded_raster(jpg) {
            return Ok(img);
        }
    }
    Err(MiaoError::UnsupportedFormat(format!("该 {label} 文件前 8 MB 未检出内嵌 PNG/JPEG 预览图")))
}

fn find_embedded_png(buf: &[u8]) -> Option<&[u8]> {
    let mut search = 0;
    while let Some(rel) = buf[search..].windows(8).position(|w| w == b"\x89PNG\r\n\x1a\n") {
        let start = search + rel;
        let mut p = start + 8;
        while p + 12 <= buf.len() {
            let chunk_len = u32::from_be_bytes([buf[p], buf[p + 1], buf[p + 2], buf[p + 3]]) as usize;
            let next = p.checked_add(12)?.checked_add(chunk_len)?;
            if next > buf.len() {
                break;
            }
            if &buf[p + 4..p + 8] == b"IEND" {
                return Some(&buf[start..next]);
            }
            p = next;
        }
        search = start + 8;
    }
    None
}

fn find_embedded_jpeg(buf: &[u8]) -> Option<&[u8]> {
    let mut search = 0;
    while let Some(rel) = buf[search..].windows(3).position(|w| w == [0xFF, 0xD8, 0xFF]) {
        let start = search + rel;
        if let Some(len) = super::hdr::find_jpeg_eoi(&buf[start..], false) {
            if len >= 128 {
                return Some(&buf[start..start + len]);
            }
        }
        search = start + 3;
    }
    None
}

#[inline]
fn rd_u16_le(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
#[inline]
fn rd_u32_le(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
#[inline]
fn rd_u64_le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
}
