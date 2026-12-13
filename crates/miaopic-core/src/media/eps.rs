//! EPS / PostScript 印刷矢量双通道解码器（GPL-3.0 合规）。
//!
//! 1. **快车道（`< 2 ms`，纯 Rust 零外部进程）**：
//!    探测 DOS EPS Binary Header（魔数 `0xC5D0D3C6`），直接按偏移切片提取内嵌 TIFF 预览图，
//!    交由内置色彩管理 TIFF 管线解码（支持 RGB / CMYK / Grayscale 预览）。
//! 2. **慢车道（L4 常驻 `gs` CLI 管道）**：
//!    对无内嵌预览头的纯 PostScript 文本 `.eps`，通过 [`super::gs_pipe`] 以独立外部子进程
//!    `stdin/stdout` 管道调用用户本机已安装的 Ghostscript（严守 GPL-3.0 / AGPL-3.0 隔离边界）；
//!    若未安装 `gs` 且含 `%%BeginPreview:` EPSI 十六进制预览，则走纯 Rust EPSI 兜底。

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::format::ImageFormat;
use super::gs_pipe;
use super::thumb_policy::ThumbTier;

pub const DOS_EPS_MAGIC: [u8; 4] = [0xC5, 0xD0, 0xD3, 0xC6];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DosEpsHeader {
    pub ps_offset: usize,
    pub ps_len: usize,
    pub wmf_offset: usize,
    pub wmf_len: usize,
    pub tiff_offset: usize,
    pub tiff_len: usize,
}

/// 判定字节前缀是否为 DOS EPS 二进制头或纯文本 PostScript EPS（`%!PS-Adobe`）。
pub fn looks_like_eps_or_ps(bytes: &[u8]) -> bool {
    if bytes.starts_with(&DOS_EPS_MAGIC) {
        return true;
    }
    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes).trim_ascii_start();
    trimmed.starts_with(b"%!PS")
}

/// 解析 30 字节 DOS EPS Binary Header（全部长度与偏移均做防溢出校验）。
pub fn parse_dos_eps_header(bytes: &[u8]) -> Option<DosEpsHeader> {
    if bytes.len() < 30 || !bytes.starts_with(&DOS_EPS_MAGIC) {
        return None;
    }
    let rd = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]) as usize;
    let hdr = DosEpsHeader {
        ps_offset: rd(4),
        ps_len: rd(8),
        wmf_offset: rd(12),
        wmf_len: rd(16),
        tiff_offset: rd(20),
        tiff_len: rd(24),
    };
    Some(hdr)
}

/// 提取 DOS EPS 内嵌 TIFF 预览切片（若存在且边界合法）。
pub fn extract_dos_eps_tiff(bytes: &[u8]) -> Option<&[u8]> {
    let hdr = parse_dos_eps_header(bytes)?;
    if hdr.tiff_len < 8 {
        return None;
    }
    let end = hdr.tiff_offset.checked_add(hdr.tiff_len)?;
    if end <= bytes.len() {
        Some(&bytes[hdr.tiff_offset..end])
    } else {
        None
    }
}

/// 解码 EPS（DOS-EPS 内嵌 TIFF 快车道 → L4 常驻 `gs` CLI 管道 → EPSI 十六进制兜底）。
pub fn decode_eps_scaled(
    bytes: &[u8],
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("EPS 文件为空".into()));
    }

    // 1. 快车道：DOS EPS 内嵌 TIFF 预览图（< 2 ms，零外部进程）
    if let Some(tiff_slice) = extract_dos_eps_tiff(bytes) {
        if let Ok((img, nw, nh)) =
            decode::decode_for_tier(ImageFormat::Tiff, tiff_slice, ThumbTier::Quality, target_edge_hint)
        {
            return Ok((img, nw, nh));
        }
    }

    // 提取纯 PostScript 体（若原文件是 DOS EPS 包装但无 TIFF 预览）
    let ps_slice = parse_dos_eps_header(bytes)
        .and_then(|h| {
            let end = h.ps_offset.checked_add(h.ps_len)?;
            (h.ps_len > 0 && end <= bytes.len()).then_some(&bytes[h.ps_offset..end])
        })
        .unwrap_or(bytes);

    // 2. 慢车道：L4 独立进程常驻 Ghostscript CLI 管道（单次查询缓存路径，失败或超时后继续尝试 EPSI 预览兜底）
    let mut gs_err: Option<MiaoError> = None;
    if let Some(gs_bin) = gs_pipe::find_gs_executable() {
        match gs_pipe::render_eps_via_gs_bin(&gs_bin, ps_slice, target_edge_hint).and_then(|png_bytes| {
            let (mut img, icc) = decode::decode_png_fast_with_icc(&png_bytes, true)?;
            if let Some(icc_bytes) = icc {
                decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
            }
            let (nw, nh) = (img.width, img.height);
            Ok((img, nw, nh))
        }) {
            Ok(out) => return Ok(out),
            Err(err) => gs_err = Some(err),
        }
    }

    // 3. 纯 Rust 兜底：ASCII EPSI `%%BeginPreview:` 嵌入式单色/灰度预览
    if let Some(img) = decode_epsi_preview(ps_slice) {
        let (nw, nh) = (img.width, img.height);
        return Ok((img, nw, nh));
    }

    if let Some(err) = gs_err {
        return Err(err);
    }

    Err(MiaoError::UnsupportedFormat(
        "该纯文本 EPS 未含内嵌 TIFF 预览，请在本机安装 Ghostscript (gs) 或启用「全格式增强插件」预览".into(),
    ))
}

/// 纯 Rust 字节扫描解析 EPSI `%%BeginPreview: <width> <height> <depth> <lines>`（不受后文二进制非 UTF-8 载荷影响）。
fn decode_epsi_preview(ps: &[u8]) -> Option<DecodedImage> {
    const BEGIN_TAG: &[u8] = b"%%BeginPreview:";
    const END_TAG: &[u8] = b"%%EndPreview";
    let window = &ps[..ps.len().min(2 * 1024 * 1024)];
    let begin_idx = window.windows(BEGIN_TAG.len()).position(|w| w == BEGIN_TAG)?;
    let rest = &window[begin_idx + BEGIN_TAG.len()..];
    let end_idx = rest
        .windows(END_TAG.len())
        .position(|w| w == END_TAG)
        .unwrap_or(rest.len());
    let section = &rest[..end_idx];

    let mut lines = section.split(|&b| b == b'\n' || b == b'\r');
    let header_line = std::str::from_utf8(lines.next()?).ok()?.trim();
    let mut nums = header_line.split_whitespace();
    let width: u32 = nums.next()?.parse().ok()?;
    let height: u32 = nums.next()?.parse().ok()?;
    let depth: u32 = nums.next()?.parse().ok()?;
    if width == 0 || height == 0 || width > 4096 || height > 4096 || !matches!(depth, 1 | 8) {
        return None;
    }

    let mut hex_bytes = Vec::new();
    for raw_line in lines {
        let trimmed = raw_line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with(END_TAG) {
            break;
        }
        let mut payload = trimmed;
        while let Some(r) = payload.strip_prefix(b"%") {
            payload = r;
        }
        let mut nibbles = payload.iter().copied().filter(u8::is_ascii_hexdigit);
        while let (Some(hi), Some(lo)) = (nibbles.next(), nibbles.next()) {
            let v = (hex_val(hi)? << 4) | hex_val(lo)?;
            hex_bytes.push(v);
        }
    }

    let (w, h) = (width as usize, height as usize);
    let mut rgba = vec![255u8; w * h * 4];
    match depth {
        1 => {
            let row_bytes = w.div_ceil(8);
            if hex_bytes.len() < row_bytes * h {
                return None;
            }
            for y in 0..h {
                for x in 0..w {
                    let byte = hex_bytes[y * row_bytes + x / 8];
                    let bit = (byte >> (7 - (x % 8))) & 1;
                    // EPSI 1-bit: 1 = 黑墨, 0 = 白纸
                    let g = if bit == 1 { 0u8 } else { 255u8 };
                    let o = (y * w + x) * 4;
                    rgba[o] = g;
                    rgba[o + 1] = g;
                    rgba[o + 2] = g;
                }
            }
        }
        8 => {
            if hex_bytes.len() < w * h {
                return None;
            }
            for (i, &g) in hex_bytes[..w * h].iter().enumerate() {
                let o = i * 4;
                rgba[o] = g;
                rgba[o + 1] = g;
                rgba[o + 2] = g;
            }
        }
        _ => return None,
    }
    DecodedImage::new_opaque(width, height, rgba).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
