//! 纯 Rust PDF / Adobe Illustrator (`.ai`) 快速预览光栅化器。
//!
//! - PDF 与勾选“创建 PDF 兼容文件”的现代 `.ai`：直接由纯 Rust [`hayro`]（`Apache-2.0 OR MIT`）光栅化首屏；
//! - 未开启 PDF 兼容的旧版 `.ai`：优先极速抽取 XMP 内嵌 `<xmpGImg:image>` Base64 JPEG 缩略图，
//!   无缩略图且为 PostScript 流时交由 [`super::eps`]（DOS-EPS 预览头或 L4 常驻 `gs` CLI 管道）兜底。

use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{Pdf, PdfData};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{render, PixmapSettings, RenderCache, RenderSettings};

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::eps;
use super::resize::DEFAULT_PREVIEW_MAX_EDGE;

pub(crate) const MAX_PDF_RENDER_EDGE: u32 = 4096;
const PDF_DEFAULT_DPI_SCALE: f32 = 2.0; // 72pt × 2 = 144 DPI 自然参考分辨率

/// 安全计算 PDF 光栅化缩放因子与输出宽高：彻底消除超大页面（如 1,000,000 pt）触发 OOM 炸弹。
pub(crate) fn compute_pdf_render_scale(pw: f32, ph: f32, target_edge: u32) -> MiaoResult<(f32, u32, u32)> {
    if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
        return Err(MiaoError::DecodeFailed(format!("PDF 页面尺寸非法：{pw}×{ph}")));
    }
    let max_edge = target_edge.clamp(64, MAX_PDF_RENDER_EDGE);
    let max_pt = pw.max(ph);
    let scale = (max_edge as f32 / max_pt).min(8.0);
    if !scale.is_finite() || scale <= 0.0 {
        return Err(MiaoError::DecodeFailed(format!("PDF 页面尺寸过大，无法安全缩放：{pw}×{ph}")));
    }
    let out_w = ((pw * scale).round() as u32).clamp(1, MAX_PDF_RENDER_EDGE);
    let out_h = ((ph * scale).round() as u32).clamp(1, MAX_PDF_RENDER_EDGE);
    let eff_scale = scale.min(out_w as f32 / pw).min(out_h as f32 / ph);
    if !eff_scale.is_finite() || eff_scale <= 0.0 {
        return Err(MiaoError::DecodeFailed(format!("PDF 页面尺寸过大，无法安全缩放：{pw}×{ph}")));
    }
    let est_w = ((pw * eff_scale).ceil() as u32).max(1);
    let est_h = ((ph * eff_scale).ceil() as u32).max(1);
    if est_w > MAX_PDF_RENDER_EDGE || est_h > MAX_PDF_RENDER_EDGE {
        return Err(MiaoError::DecodeFailed(format!(
            "PDF 光栅化尺寸超限：{est_w}×{est_h}（上限 {MAX_PDF_RENDER_EDGE}）"
        )));
    }
    decode::validate_decode_dims(est_w, est_h, "PDF")?;
    Ok((eff_scale, out_w, out_h))
}

/// 探测字节前 1024 字节中是否包含 `%PDF-` 魔数头。
pub fn has_pdf_header(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

/// 解码 PDF 或 AI 首屏为 sRGB8 `DecodedImage`，返回 `(image, natural_width, natural_height)`。
pub fn decode_pdf_or_ai_scaled(
    bytes: &[u8],
    target_edge_hint: Option<u32>,
    is_ai: bool,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    decode_pdf_or_ai_scaled_arc(Arc::new(bytes.to_vec()), target_edge_hint, is_ai)
}

/// 零额外整文件拷贝版本的 PDF/AI 解码（直接接管调用方已读 `Vec<u8>` 并包装为 `Arc<Vec<u8>>` 传给 `hayro`）。
pub fn decode_pdf_or_ai_scaled_owned(
    bytes: Vec<u8>,
    target_edge_hint: Option<u32>,
    is_ai: bool,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    decode_pdf_or_ai_scaled_arc(Arc::new(bytes), target_edge_hint, is_ai)
}

/// 零拷贝共享 `Arc<Vec<u8>>` 版本的 PDF/AI 解码（`hayro::PdfData` 直接共享 `Arc` 而不复制原始 PDF 字节）。
pub fn decode_pdf_or_ai_scaled_arc(
    bytes: Arc<Vec<u8>>,
    target_edge_hint: Option<u32>,
    is_ai: bool,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("PDF/AI 文件为空".into()));
    }
    if has_pdf_header(&bytes) {
        match render_pdf_first_page_data(PdfData::from(Arc::clone(&bytes)), target_edge_hint) {
            Ok(out) => return Ok(out),
            Err(pdf_err) if !is_ai => return Err(pdf_err),
            Err(_) => {
                // AI 含加密/异常 PDF 流时继续尝试 XMP 缩略图兜底
            }
        }
    }

    if is_ai {
        if let Some(jpeg) = extract_xmp_embedded_jpeg(&bytes) {
            if let Ok((mut img, icc)) = decode::decode_jpeg_fast_with_icc(&jpeg, true) {
                if let Some(icc_bytes) = icc {
                    decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
                }
                let (nw, nh) = (img.width, img.height);
                return Ok((img, nw, nh));
            }
        }
        // 非 PDF 兼容的旧版 PostScript `.ai` 尝试走 DOS-EPS / L4 `gs` 通道
        if eps::looks_like_eps_or_ps(&bytes) {
            return eps::decode_eps_scaled(&bytes, target_edge_hint);
        }
        return Err(MiaoError::UnsupportedFormat(
            "该 .ai 文件未勾选「创建 PDF 兼容文件」且不含 XMP 缩略图，需要安装 Ghostscript 或「全格式增强插件」预览".into(),
        ));
    }

    Err(MiaoError::DecodeFailed("无效的 PDF 文件头（未找到 %PDF-）".into()))
}

/// 零完整渲染探测 PDF 首屏逻辑像素尺寸（按 144 DPI 参考分辨率）。
pub fn probe_pdf_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !has_pdf_header(bytes) {
        return None;
    }
    probe_pdf_dimensions_data(PdfData::from(bytes.to_vec()))
}

/// 零额外整文件拷贝版本的 PDF 尺寸探测（直接移交 `Vec<u8>` 给 `hayro::PdfData`）。
pub fn probe_pdf_dimensions_owned(bytes: Vec<u8>) -> Option<(u32, u32)> {
    if !has_pdf_header(&bytes) {
        return None;
    }
    probe_pdf_dimensions_data(PdfData::from(bytes))
}

fn probe_pdf_dimensions_data(data: PdfData) -> Option<(u32, u32)> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let pdf = Pdf::new(data).ok()?;
        let page = pdf.pages().first()?;
        let (pw, ph) = page.render_dimensions();
        if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
            return None;
        }
        let nw = (pw * PDF_DEFAULT_DPI_SCALE).round().clamp(1.0, 16384.0) as u32;
        let nh = (ph * PDF_DEFAULT_DPI_SCALE).round().clamp(1.0, 16384.0) as u32;
        Some((nw, nh))
    }))
    .ok()
    .flatten()
}

fn render_pdf_first_page_data(
    data: PdfData,
    target_edge_hint: Option<u32>,
) -> MiaoResult<(DecodedImage, u32, u32)> {
    let target_edge = target_edge_hint
        .filter(|&e| e > 0)
        .unwrap_or(DEFAULT_PREVIEW_MAX_EDGE)
        .clamp(64, MAX_PDF_RENDER_EDGE);

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let pdf = Pdf::new(data)
            .map_err(|e| MiaoError::DecodeFailed(format!("hayro 解析 PDF 失败: {e:?}")))?;
        let page = pdf
            .pages()
            .first()
            .ok_or_else(|| MiaoError::DecodeFailed("PDF 不含任何页面".into()))?;
        let (pw, ph) = page.render_dimensions();
        let (eff_scale, _, _) = compute_pdf_render_scale(pw, ph, target_edge)?;

        let cache = RenderCache::new();
        let interpreter_settings = InterpreterSettings::default();
        let render_settings = RenderSettings::default();
        let pixmap_settings = PixmapSettings {
            x_scale: eff_scale,
            y_scale: eff_scale,
            bg_color: WHITE,
        };
        let pixmap = render(page, &cache, &interpreter_settings, &render_settings, &pixmap_settings);
        let w = u32::from(pixmap.width());
        let h = u32::from(pixmap.height());
        if w == 0 || h == 0 {
            return Err(MiaoError::DecodeFailed("PDF 光栅化输出尺寸为空".into()));
        }
        // bg_color = WHITE（不透明白纸底），因此每像素 alpha = 255，预乘即直通
        let rgba = pixmap.data_as_u8_slice().to_vec();
        let nat_w = (pw * PDF_DEFAULT_DPI_SCALE).round().clamp(w as f32, 16384.0) as u32;
        let nat_h = (ph * PDF_DEFAULT_DPI_SCALE).round().clamp(h as f32, 16384.0) as u32;
        Ok((DecodedImage::new_opaque(w, h, rgba)?, nat_w, nat_h))
    }))
    .map_err(|_| MiaoError::DecodeFailed("PDF 渲染器内部异常，已安全拦截".into()))?
}

/// 从旧版 Adobe Illustrator 文件的 XMP 元数据中提取 `<xmpGImg:image>` / `<xapGImg:image>` 内嵌 JPEG 缩略图。
pub fn extract_xmp_embedded_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    // 仅扫描文件前 4 MB，避免在超大 AI 私有流上全量线性扫描
    let window = &bytes[..bytes.len().min(4 * 1024 * 1024)];
    for (open_tag, close_tag) in [
        (&b"<xmpGImg:image>"[..], &b"</xmpGImg:image>"[..]),
        (&b"<xapGImg:image>"[..], &b"</xapGImg:image>"[..]),
    ] {
        if let Some(start_pos) = find_subslice(window, open_tag) {
            let content_start = start_pos + open_tag.len();
            if let Some(rel_end) = find_subslice(&window[content_start..], close_tag) {
                let raw = &window[content_start..content_start + rel_end];
                if let Some(decoded) = decode_xmp_base64(raw) {
                    if decoded.starts_with(&[0xFF, 0xD8, 0xFF]) {
                        return Some(decoded);
                    }
                }
            }
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 零外部依赖解码 XMP Base64（自动跳过 `&#xA;` XML 换行实体与空白符）。
fn decode_xmp_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut cleaned = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'&' {
            if let Some(semi) = input[i..].iter().take(10).position(|&b| b == b';') {
                i += semi + 1;
                continue;
            }
        }
        let b = input[i];
        if !b.is_ascii_whitespace() {
            cleaned.push(b);
        }
        i += 1;
    }
    if cleaned.len() < 4 {
        return None;
    }

    let mut out = Vec::with_capacity(cleaned.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for &b in &cleaned {
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}
