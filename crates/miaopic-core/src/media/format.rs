//! 格式识别：扩展名 + 魔数双重判定（覆盖常规图、PSD 与 9 种 HDR / RAW 格式）。
//!
//! 判定原则：
//! - **相机 RAW 优先于 TIFF 魔数**：DNG/CR2/NEF/ARW/PEF 等 RAW 以 TIFF 头开头，
//!   必须结合扩展名识别为 `CameraRaw`，避免误入常规 TIFF 解码器；
//! - **ISOBMFF `ftyp` 精确区分品牌**：AVIF / HEIF / HEIC / JPEG XL 容器 / Canon CR3；
//! - **魔数优先防篡改**：把 PNG 改成 `.jpg` 时仍按魔数归类为 PNG。

use std::path::Path;

use crate::error::{MiaoError, MiaoResult};

/// MiaoPic 支持的图像格式（Tier 1 原生或 Tier 1+2 联合管线）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
    Gif,
    Bmp,
    Tiff,
    Svg,
    /// PSD（8-bit / 16-bit / CMYK 均走原生或快路径）
    PsdRgb8,
    /// OpenEXR（`.exr`）
    Exr,
    /// Radiance HDR（`.hdr` / `.pic` / `.rgbe`）
    RadianceHdr,
    /// AVIF（`.avif`，支持 10/12-bit PQ/HLG 与 Gain Map）
    Avif,
    /// HEIF / HEIC（`.heic` / `.heif` / `.hif`，支持 10-bit HLG 与 Apple Gain Map）
    Heif,
    /// JPEG XL（`.jxl`）
    Jxl,
    /// JPEG XR（`.jxr` / `.wdp` / `.hdp`，含 Windows HDR scRGB 截图）
    Jxr,
    /// 相机原始格式 RAW（DNG / CR2 / CR3 / NEF / ARW / RAF / ORF / RW2 / PEF 等）
    CameraRaw,
}

impl ImageFormat {
    /// 规范化的小写无点扩展名，与 `schema.sql` 的 `assets.ext` 一致。
    pub fn ext(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::WebP => "webp",
            ImageFormat::Gif => "gif",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Tiff => "tif",
            ImageFormat::Svg => "svg",
            ImageFormat::PsdRgb8 => "psd",
            ImageFormat::Exr => "exr",
            ImageFormat::RadianceHdr => "hdr",
            ImageFormat::Avif => "avif",
            ImageFormat::Heif => "heic",
            ImageFormat::Jxl => "jxl",
            ImageFormat::Jxr => "jxr",
            ImageFormat::CameraRaw => "raw",
        }
    }

    /// 是否为矢量格式（缩放策略不同：矢量先栅格化到目标尺寸更清晰）。
    pub fn is_vector(self) -> bool {
        matches!(self, ImageFormat::Svg)
    }

    /// 是否支持透明通道。
    pub fn supports_alpha(self) -> bool {
        matches!(
            self,
            ImageFormat::Png
                | ImageFormat::WebP
                | ImageFormat::Gif
                | ImageFormat::Tiff
                | ImageFormat::Svg
                | ImageFormat::Exr
                | ImageFormat::Avif
                | ImageFormat::Heif
                | ImageFormat::Jxl
                | ImageFormat::Jxr
        )
    }

    /// 是否为相机原始格式 RAW。
    pub fn is_camera_raw(self) -> bool {
        matches!(self, ImageFormat::CameraRaw)
    }
}

/// 文件头魔数判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedByMagic {
    Png,
    Jpeg,
    WebP,
    Gif,
    Bmp,
    TiffLe,
    TiffBe,
    BigTiff,
    /// `8BPS` —— PSD/PSB 共用同一签名
    Psd,
    /// OpenEXR (`76 2F 31 01`)
    Exr,
    /// Radiance HDR (`#?RADIANCE` / `#?RGBE`)
    RadianceHdr,
    /// AVIF (`ftypavif` / `ftypavis` / `mif1`+`avif`)
    Avif,
    /// HEIF / HEIC (`ftypheic` / `heix` / `hevc` / `mif1` / `msf1`)
    Heif,
    /// JPEG XL（裸码流 `FF 0A` 或容器 `00 00 00 0C 4A 58 4C 20`）
    Jxl,
    /// JPEG XR（`49 49 BC 01`）
    Jxr,
    /// 具备独立魔数的相机 RAW（CR3 / RAF / ORF / RW2 / MRW / X3F）
    CameraRaw,
    /// 看起来是 XML（可能含 `<?xml` 或 `<svg`），需文本判定
    MaybeXml,
    Unknown,
}

/// 魔数探测字节数（覆盖 ISOBMFF `ftyp` 兼容品牌列表与 PSD 26 字节头部）。
pub const MAGIC_PROBE_LEN: usize = 64;

/// 相机 RAW 扩展名清单。
pub fn camera_raw_extensions() -> &'static [&'static str] {
    &[
        "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2",
        "pef", "srw", "3fr", "fff", "iiq", "rwl", "erf", "dcr", "kdc", "mrw", "x3f", "raw",
    ]
}

/// 判断扩展名是否为相机原始格式 RAW。
pub fn is_camera_raw_ext(ext: &str) -> bool {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    camera_raw_extensions().contains(&e.as_str())
}

/// 从字节前缀判定格式。
pub fn detect_by_magic(bytes: &[u8]) -> DetectedByMagic {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return DetectedByMagic::Png;
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return DetectedByMagic::Jpeg;
    }
    if bytes.len() >= 4 && bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return DetectedByMagic::Exr;
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE")) {
        return DetectedByMagic::RadianceHdr;
    }
    if bytes.len() >= 12 && bytes.starts_with(b"\x00\x00\x00\x0CJXL \r\n\x87\n") {
        return DetectedByMagic::Jxl;
    }
    if bytes.len() >= 2 && bytes.starts_with(&[0xFF, 0x0A]) {
        return DetectedByMagic::Jxl;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return DetectedByMagic::WebP;
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return DetectedByMagic::Gif;
    }
    if bytes.len() >= 2 && bytes.starts_with(b"BM") {
        return DetectedByMagic::Bmp;
    }
    if bytes.len() >= 4 && bytes.starts_with(b"8BPS") {
        return DetectedByMagic::Psd;
    }
    // 独立魔数 RAW（Fujifilm RAF / Olympus ORF / Panasonic RW2 / Minolta MRW / Sigma X3F）
    if (bytes.len() >= 16 && bytes.starts_with(b"FUJIFILMCCD-RAW "))
        || (bytes.len() >= 4
            && (bytes.starts_with(b"IIRO")
                || bytes.starts_with(b"IIRS")
                || bytes.starts_with(&[0x49, 0x49, 0x55, 0x00])
                || bytes.starts_with(b"\x00MRM")
                || bytes.starts_with(b"FOVb")))
    {
        return DetectedByMagic::CameraRaw;
    }
    // ISOBMFF `ftyp` 盒子：区分 AVIF / HEIF / HEIC / JXL / Canon CR3
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if let Some(iso) = detect_isobmff_brand(bytes) {
            return iso;
        }
    }
    if bytes.len() >= 4 {
        if bytes.starts_with(&[0x49, 0x49, 0xBC, 0x01]) {
            return DetectedByMagic::Jxr;
        }
        if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00]) {
            return DetectedByMagic::TiffLe;
        }
        if bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A]) {
            return DetectedByMagic::TiffBe;
        }
        if bytes.starts_with(&[0x49, 0x49, 0x2B, 0x00])
            || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2B])
        {
            return DetectedByMagic::BigTiff;
        }
    }
    // SVG / XML：跳过 UTF-8 BOM 与空白后看是否以 '<' 开头
    let trimmed = strip_utf8_bom(bytes).trim_ascii_start();
    if trimmed.first() == Some(&b'<') {
        return DetectedByMagic::MaybeXml;
    }

    DetectedByMagic::Unknown
}

fn detect_isobmff_brand(bytes: &[u8]) -> Option<DetectedByMagic> {
    let box_len = u32::from_be_bytes(bytes[0..4].try_into().ok()?) as usize;
    let scan_end = box_len.min(bytes.len());
    let major = &bytes[8..12];

    // 品牌扫描：major + compatible brands (从 offset 16 起每 4 字节)
    let mut has_avif = matches!(major, b"avif" | b"avis");
    let mut has_heif = matches!(
        major,
        b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"heim" | b"heis"
    );
    let mut has_jxl = major == b"jxl ";
    let mut has_cr3 = major == b"crx ";

    let mut pos = 16usize;
    while pos + 4 <= scan_end {
        match &bytes[pos..pos + 4] {
            b"avif" | b"avis" => has_avif = true,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" => has_heif = true,
            b"jxl " => has_jxl = true,
            b"crx " => has_cr3 = true,
            _ => {}
        }
        pos += 4;
    }

    if has_cr3 {
        Some(DetectedByMagic::CameraRaw)
    } else if has_jxl {
        Some(DetectedByMagic::Jxl)
    } else if has_avif {
        Some(DetectedByMagic::Avif)
    } else if has_heif {
        Some(DetectedByMagic::Heif)
    } else {
        None
    }
}

fn strip_utf8_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)
}

/// 粗判是否为 SVG。
pub fn looks_like_svg(text: &str) -> bool {
    let t = text.trim_start();
    let head: String = t.chars().take(2048).collect();
    head.contains("<svg") || head.contains(":svg")
}

/// 扩展名到格式的映射（包含常规格式与全部 9 种 HDR / RAW 格式）。
///
/// 注意 `.psb` / `.tga` / `.dds` / `.pdf` 等仍留在 Tier 2 扩展表中。
pub fn format_from_ext(ext: &str) -> Option<ImageFormat> {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    match e.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" | "jpe" | "uhdr" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::WebP),
        "gif" => Some(ImageFormat::Gif),
        "bmp" => Some(ImageFormat::Bmp),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "svg" => Some(ImageFormat::Svg),
        "psd" => Some(ImageFormat::PsdRgb8),
        "exr" => Some(ImageFormat::Exr),
        "hdr" | "pic" | "rgbe" => Some(ImageFormat::RadianceHdr),
        "avif" => Some(ImageFormat::Avif),
        "heic" | "heif" | "hif" => Some(ImageFormat::Heif),
        "jxl" => Some(ImageFormat::Jxl),
        "jxr" | "wdp" | "hdp" => Some(ImageFormat::Jxr),
        other if camera_raw_extensions().contains(&other) => Some(ImageFormat::CameraRaw),
        _ => None,
    }
}

/// 纯 Tier 2（仅 ImageMagick 插件可处理、无 Tier 1 解码入口）的非 HDR 专业扩展名。
pub fn tier2_extensions() -> &'static [&'static str] {
    &["psb", "tga", "dds", "ora", "kra", "ai", "eps", "pdf"]
}

/// 判断扩展名是否属于纯 Tier 2（非 HDR 专业格式）。
pub fn is_tier2_ext(ext: &str) -> bool {
    let e = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    tier2_extensions().contains(&e.as_str())
}

/// 依据扩展名 + 文件内容前缀判定格式。
pub fn detect_format(path: &Path, head: &[u8]) -> MiaoResult<ImageFormat> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let by_magic = detect_by_magic(head);

    // 相机 RAW（DNG / CR2 / NEF / ARW / PEF 等）共用 TIFF 魔数，优先按 RAW 归类
    if is_camera_raw_ext(&ext)
        && matches!(
            by_magic,
            DetectedByMagic::TiffLe
                | DetectedByMagic::TiffBe
                | DetectedByMagic::BigTiff
                | DetectedByMagic::CameraRaw
                | DetectedByMagic::Unknown
        )
    {
        return Ok(ImageFormat::CameraRaw);
    }

    // 明确的魔数优先
    let magic_format = match by_magic {
        DetectedByMagic::Png => Some(ImageFormat::Png),
        DetectedByMagic::Jpeg => Some(ImageFormat::Jpeg),
        DetectedByMagic::WebP => Some(ImageFormat::WebP),
        DetectedByMagic::Gif => Some(ImageFormat::Gif),
        DetectedByMagic::Bmp => Some(ImageFormat::Bmp),
        DetectedByMagic::TiffLe | DetectedByMagic::TiffBe | DetectedByMagic::BigTiff => {
            Some(ImageFormat::Tiff)
        }
        DetectedByMagic::Psd => Some(ImageFormat::PsdRgb8),
        DetectedByMagic::Exr => Some(ImageFormat::Exr),
        DetectedByMagic::RadianceHdr => Some(ImageFormat::RadianceHdr),
        DetectedByMagic::Avif => Some(ImageFormat::Avif),
        DetectedByMagic::Heif => Some(ImageFormat::Heif),
        DetectedByMagic::Jxl => Some(ImageFormat::Jxl),
        DetectedByMagic::Jxr => Some(ImageFormat::Jxr),
        DetectedByMagic::CameraRaw => Some(ImageFormat::CameraRaw),
        DetectedByMagic::MaybeXml => {
            let text = String::from_utf8_lossy(head);
            if ext == "svg" || looks_like_svg(&text) {
                Some(ImageFormat::Svg)
            } else {
                None
            }
        }
        DetectedByMagic::Unknown => None,
    };

    if let Some(fmt) = magic_format {
        return Ok(fmt);
    }

    // 魔数不可判定，退回扩展名
    if let Some(fmt) = format_from_ext(&ext) {
        return Ok(fmt);
    }

    if is_tier2_ext(&ext) {
        return Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{ext} 需要「全格式增强插件」(ImageMagick) 才能预览"
        )));
    }

    Err(MiaoError::UnsupportedFormat(format!(
        "无法识别的图像格式：扩展名 .{ext}，文件头 {by_magic:?}"
    )))
}

#[cfg(test)]
#[path = "format_tests.rs"]
mod tests;
