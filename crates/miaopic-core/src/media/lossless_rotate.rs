//! 无损 90°/180°/270° 旋转（$D_4$ 群 EXIF 方向无损复合与 JPEG / PNG / WebP 流式容器重写）。

use std::ops::ControlFlow;

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::{extract_exif_orientation, for_each_jpeg_marker};
use crate::media::format::ImageFormat;

use super::lossless_ops::{assemble_webp_riff, ensure_webp_vp8x, parse_webp_chunks};

/// 顺时针旋转角度（标准化为 0/90/180/270）在二面体群 $D_4$ 上与当前 EXIF Orientation（1..=8）复合。
pub fn compose_exif_orientation(current: u16, rotate_cw_deg: i32) -> u16 {
    let cur = if (1..=8).contains(&current) { current } else { 1 };
    let steps = ((rotate_cw_deg.rem_euclid(360)) / 90) as usize;
    let mut o = cur;
    for _ in 0..steps {
        o = match o {
            1 => 6,
            6 => 3,
            3 => 8,
            8 => 1,
            2 => 7,
            7 => 4,
            4 => 5,
            5 => 2,
            _ => 1,
        };
    }
    o
}

/// 无损 90° 倍数旋转（零重编码：计算 $D_4$ 目标 EXIF Orientation 并流式重写容器 EXIF 段）。
pub fn lossless_rotate_orientation(
    fmt: ImageFormat,
    bytes: &[u8],
    rotate_cw_deg: i32,
) -> MiaoResult<Vec<u8>> {
    let norm_deg = rotate_cw_deg.rem_euclid(360);
    if norm_deg % 90 != 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "无损旋转角度必须为 90° 倍数，实际 {rotate_cw_deg}°"
        )));
    }
    if norm_deg == 0 {
        return Ok(bytes.to_vec());
    }
    let next = compose_exif_orientation(extract_exif_orientation(fmt, bytes), norm_deg);
    write_orientation_exif(fmt, bytes, next)
}

/// 将指定 EXIF Orientation（1..=8）写入容器（仅在无现有 EXIF 或现有 EXIF 含 `0x0112` 时生效；绝不覆盖摧毁原有 EXIF）。
pub(crate) fn set_exif_orientation(
    fmt: ImageFormat,
    bytes: &[u8],
    orientation: u16,
) -> MiaoResult<Vec<u8>> {
    if !(1..=8).contains(&orientation) {
        return Err(MiaoError::InvalidArgs(format!("非法 EXIF Orientation: {orientation}")));
    }
    if orientation == 1 && extract_exif_orientation(fmt, bytes) == 1 {
        return Ok(bytes.to_vec());
    }
    write_orientation_exif(fmt, bytes, orientation)
}

fn write_orientation_exif(fmt: ImageFormat, bytes: &[u8], next: u16) -> MiaoResult<Vec<u8>> {
    match fmt {
        ImageFormat::Jpeg => rewrite_jpeg_orientation(bytes, next),
        ImageFormat::Png => rewrite_png_orientation(bytes, next),
        ImageFormat::WebP => rewrite_webp_orientation(bytes, next),
        other => Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{} 暂不支持免解码无损方向旋转（支持 JPEG / PNG / WebP）",
            other.ext()
        ))),
    }
}

/// 构造最小标准 26 字节小端 TIFF EXIF 载荷（仅包含 `0x0112` Orientation）。
fn build_minimal_exif_tiff(orientation: u16) -> Vec<u8> {
    let mut t = Vec::with_capacity(26);
    t.extend_from_slice(b"II");
    t.extend_from_slice(&42u16.to_le_bytes());
    t.extend_from_slice(&8u32.to_le_bytes());
    t.extend_from_slice(&1u16.to_le_bytes());
    t.extend_from_slice(&0x0112u16.to_le_bytes());
    t.extend_from_slice(&3u16.to_le_bytes());
    t.extend_from_slice(&1u32.to_le_bytes());
    t.extend_from_slice(&orientation.to_le_bytes());
    t.extend_from_slice(&0u16.to_le_bytes());
    t.extend_from_slice(&0u32.to_le_bytes());
    t
}

/// 若给定 TIFF EXIF 已有 `0x0112` Orientation，原地更新其值并返回 `true`。
fn patch_tiff_orientation_inplace(tiff: &mut [u8], new_orientation: u16) -> bool {
    if tiff.len() < 8 {
        return false;
    }
    let little = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return false,
    };
    let rd16 = |b: &[u8], o: usize| -> Option<u16> {
        let s: [u8; 2] = b.get(o..o + 2)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    };
    let rd32 = |b: &[u8], o: usize| -> Option<u32> {
        let s: [u8; 4] = b.get(o..o + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    };
    if rd16(tiff, 2) != Some(42) {
        return false;
    }
    let Some(ifd_off) = rd32(tiff, 4).map(|v| v as usize) else { return false };
    let Some(count) = rd16(tiff, ifd_off).map(|c| (c as usize).min(256)) else { return false };
    for idx in 0..count {
        let base = ifd_off + 2 + idx * 12;
        if base + 12 > tiff.len() {
            break;
        }
        if rd16(tiff, base) == Some(0x0112) {
            match rd16(tiff, base + 2) {
                Some(3) => {
                    let bytes = if little {
                        new_orientation.to_le_bytes()
                    } else {
                        new_orientation.to_be_bytes()
                    };
                    tiff[base + 8..base + 10].copy_from_slice(&bytes);
                    return true;
                }
                Some(4) => {
                    let v = u32::from(new_orientation);
                    let bytes = if little { v.to_le_bytes() } else { v.to_be_bytes() };
                    tiff[base + 8..base + 12].copy_from_slice(&bytes);
                    return true;
                }
                _ => return false,
            }
        }
    }
    false
}

fn rewrite_jpeg_orientation(bytes: &[u8], next_orient: u16) -> MiaoResult<Vec<u8>> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(MiaoError::DecodeFailed("非法 JPEG 文件头".into()));
    }
    let mut exif_tiff_range = None;
    for_each_jpeg_marker(bytes, |seg| {
        if seg.marker == 0xE1 && seg.payload.starts_with(b"Exif\0\0") {
            exif_tiff_range = Some((seg.payload_start + 6)..(seg.payload_start + seg.payload.len()));
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    if let Some(range) = exif_tiff_range {
        let mut out = bytes.to_vec();
        if patch_tiff_orientation_inplace(&mut out[range], next_orient) {
            return Ok(out);
        }
        return Err(MiaoError::UnsupportedFormat(
            "JPEG 现有 EXIF 缺少 Orientation (0x0112) 标签，拒绝整块覆盖以保护原有相机/版权元数据".into(),
        ));
    }

    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&build_minimal_exif_tiff(next_orient));
    let mut inserted = Vec::with_capacity(bytes.len() + app1.len() + 4);
    inserted.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
    inserted.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    inserted.extend_from_slice(&app1);
    inserted.extend_from_slice(&bytes[2..]);
    Ok(inserted)
}

fn png_crc32(ctype: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in ctype.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, ctype: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(ctype);
    out.extend_from_slice(data);
    out.extend_from_slice(&png_crc32(ctype, data).to_be_bytes());
}

fn rewrite_png_orientation(bytes: &[u8], next_orient: u16) -> MiaoResult<Vec<u8>> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIG) {
        return Err(MiaoError::DecodeFailed("非法 PNG 文件头".into()));
    }
    let mut out = Vec::with_capacity(bytes.len() + 40);
    out.extend_from_slice(SIG);
    // 预扫描是否已存在 eXIf（可能位于 IDAT 之后），避免在 IDAT 前插入导致重复 eXIf 块违背 PNG 规范
    let has_existing_exif = {
        let mut p = 8usize;
        let mut found = false;
        while p + 12 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[p..p + 4].try_into().unwrap()) as usize;
            let ctype = &bytes[p + 4..p + 8];
            let Some(end) = p.checked_add(12).and_then(|n| n.checked_add(len)).filter(|&e| e <= bytes.len()) else {
                break;
            };
            if ctype == b"eXIf" {
                found = true;
                break;
            }
            p = end;
            if ctype == b"IEND" {
                break;
            }
        }
        found
    };
    let mut pos = 8usize;
    let mut wrote_exif = false;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let ctype = &bytes[pos + 4..pos + 8];
        let Some(end) = pos.checked_add(12).and_then(|n| n.checked_add(len)).filter(|&e| e <= bytes.len()) else {
            return Err(MiaoError::DecodeFailed("PNG Chunk 截断".into()));
        };
        if ctype == b"eXIf" {
            let mut exif = bytes[pos + 8..pos + 8 + len].to_vec();
            if !patch_tiff_orientation_inplace(&mut exif, next_orient) {
                return Err(MiaoError::UnsupportedFormat(
                    "PNG 现有 eXIf 缺少 Orientation (0x0112) 标签，拒绝整块覆盖以保护原有元数据".into(),
                ));
            }
            push_png_chunk(&mut out, b"eXIf", &exif);
            wrote_exif = true;
        } else {
            if ctype == b"IDAT" && !has_existing_exif && !wrote_exif {
                push_png_chunk(&mut out, b"eXIf", &build_minimal_exif_tiff(next_orient));
                wrote_exif = true;
            }
            out.extend_from_slice(&bytes[pos..end]);
        }
        pos = end;
        if ctype == b"IEND" {
            break;
        }
    }
    Ok(out)
}

fn rewrite_webp_orientation(bytes: &[u8], next_orient: u16) -> MiaoResult<Vec<u8>> {
    let (w, h) = crate::media::router::webp_dimensions(bytes).unwrap_or((1, 1));
    let mut chunks = parse_webp_chunks(bytes)?;
    let mut patched_exif = false;
    for (fourcc, data) in &mut chunks {
        if fourcc == b"EXIF" {
            let prefix_len = if data.starts_with(b"Exif\0\0") { 6 } else { 0 };
            if !patch_tiff_orientation_inplace(&mut data[prefix_len..], next_orient) {
                return Err(MiaoError::UnsupportedFormat(
                    "WebP 现有 EXIF 缺少 Orientation (0x0112) 标签，拒绝整块覆盖以保护原有元数据".into(),
                ));
            }
            patched_exif = true;
        }
    }
    ensure_webp_vp8x(&mut chunks, w, h, 0x08);
    if !patched_exif {
        chunks.push((*b"EXIF", build_minimal_exif_tiff(next_orient)));
    }
    Ok(assemble_webp_riff(&chunks))
}
