//! 格式识别：扩展名 + 魔数双重判定（常规位图、ICO/QOI、PSD/PSB、SVG/PDF/AI/EPS、设计工程包与 HDR/RAW）。

use std::path::Path;

use crate::error::{MiaoError, MiaoResult};

pub const MAGIC_PROBE_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    WebP,
    Gif,
    Bmp,
    Ico,
    Qoi,
    Tiff,
    Svg,
    Pdf,
    Ai,
    Eps,
    DesignContainer,
    PsdRgb8,
    Exr,
    RadianceHdr,
    Avif,
    Heif,
    Jxl,
    Jxr,
    CameraRaw,
    Tga,
    Dds,
    Video,
}

impl ImageFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
            Self::Gif => "gif",
            Self::Bmp => "bmp",
            Self::Ico => "ico",
            Self::Qoi => "qoi",
            Self::Tiff => "tif",
            Self::Svg => "svg",
            Self::Pdf => "pdf",
            Self::Ai => "ai",
            Self::Eps => "eps",
            Self::DesignContainer => "design",
            Self::PsdRgb8 => "psd",
            Self::Exr => "exr",
            Self::RadianceHdr => "hdr",
            Self::Avif => "avif",
            Self::Heif => "heic",
            Self::Jxl => "jxl",
            Self::Jxr => "jxr",
            Self::CameraRaw => "raw",
            Self::Tga => "tga",
            Self::Dds => "dds",
            Self::Video => "mp4",
        }
    }

    pub fn is_vector(self) -> bool {
        matches!(self, Self::Svg | Self::Pdf | Self::Ai | Self::Eps)
    }

    pub fn supports_alpha(self) -> bool {
        matches!(
            self,
            Self::Png
                | Self::WebP
                | Self::Gif
                | Self::Ico
                | Self::Qoi
                | Self::Tiff
                | Self::Svg
                | Self::DesignContainer
                | Self::PsdRgb8
                | Self::Exr
                | Self::Avif
                | Self::Heif
                | Self::Jxl
                | Self::Jxr
                | Self::Tga
                | Self::Dds
        )
    }

    pub fn is_camera_raw(self) -> bool {
        matches!(self, Self::CameraRaw)
    }

    pub fn is_video(self) -> bool {
        matches!(self, Self::Video)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedByMagic {
    Png,
    Jpeg,
    WebP,
    Gif,
    Bmp,
    Ico,
    Qoi,
    TiffLe,
    TiffBe,
    BigTiff,
    Psd,
    Pdf,
    DosEps,
    PostScript,
    Blender,
    Affinity,
    ZipContainer,
    Exr,
    RadianceHdr,
    Avif,
    Heif,
    Jxl,
    Jxr,
    CameraRaw,
    Dds,
    IsobmffVideo,
    EbmlVideo,
    AviVideo,
    FlvVideo,
    AsfVideo,
    MaybeXml,
    Unknown,
}

pub(crate) fn lower_ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn norm_ext(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}

pub fn camera_raw_extensions() -> &'static [&'static str] {
    &[
        "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2",
        "pef", "srw", "3fr", "fff", "iiq", "rwl", "erf", "dcr", "kdc", "mrw", "x3f", "raw",
    ]
}

pub fn is_camera_raw_ext(ext: &str) -> bool {
    camera_raw_extensions().contains(&norm_ext(ext).as_str())
}

pub fn video_extensions() -> &'static [&'static str] {
    &[
        "mp4", "m4v", "mov", "mkv", "webm", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg",
        "mpeg", "ogv", "3gp",
    ]
}

pub fn is_video_ext(ext: &str) -> bool {
    video_extensions().contains(&norm_ext(ext).as_str())
}

pub fn detect_by_magic(bytes: &[u8]) -> DetectedByMagic {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return DetectedByMagic::Png;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return DetectedByMagic::Jpeg;
    }
    if bytes.starts_with(b"qoif") {
        return DetectedByMagic::Qoi;
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) && bytes.len() >= 6 && (bytes[4] > 0 || bytes[5] > 0) {
        return DetectedByMagic::Ico;
    }
    if bytes.starts_with(b"%PDF-") {
        return DetectedByMagic::Pdf;
    }
    if bytes.starts_with(&[0xC5, 0xD0, 0xD3, 0xC6]) {
        return DetectedByMagic::DosEps;
    }
    if bytes.starts_with(b"%!PS") {
        return DetectedByMagic::PostScript;
    }
    if bytes.starts_with(b"BLENDER") {
        return DetectedByMagic::Blender;
    }
    if bytes.starts_with(&[0x00, 0xFF, 0x4B, 0x41]) {
        return DetectedByMagic::Affinity;
    }
    if bytes.starts_with(&[0x76, 0x2F, 0x31, 0x01]) {
        return DetectedByMagic::Exr;
    }
    if bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE") {
        return DetectedByMagic::RadianceHdr;
    }
    if bytes.starts_with(b"\x00\x00\x00\x0CJXL \r\n\x87\n") || bytes.starts_with(&[0xFF, 0x0A]) {
        return DetectedByMagic::Jxl;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return DetectedByMagic::WebP;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"AVI " {
        return DetectedByMagic::AviVideo;
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return DetectedByMagic::EbmlVideo;
    }
    if bytes.len() >= 4 && &bytes[0..3] == b"FLV" && bytes[3] == 0x01 {
        return DetectedByMagic::FlvVideo;
    }
    if bytes.starts_with(&[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11]) {
        return DetectedByMagic::AsfVideo;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return DetectedByMagic::Gif;
    }
    if bytes.starts_with(b"DDS ") {
        return DetectedByMagic::Dds;
    }
    if bytes.starts_with(b"BM") {
        return DetectedByMagic::Bmp;
    }
    if bytes.starts_with(b"8BPS") {
        return DetectedByMagic::Psd;
    }
    if bytes.starts_with(b"FUJIFILMCCD-RAW ")
        || bytes.starts_with(b"IIRO")
        || bytes.starts_with(b"IIRS")
        || bytes.starts_with(&[0x49, 0x49, 0x55, 0x00])
        || bytes.starts_with(b"\x00MRM")
        || bytes.starts_with(b"FOVb")
    {
        return DetectedByMagic::CameraRaw;
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        if let Some(iso) = detect_isobmff_brand(bytes) {
            return iso;
        }
    }
    if bytes.starts_with(&[0x49, 0x49, 0xBC, 0x01]) {
        return DetectedByMagic::Jxr;
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2A, 0x00]) {
        return DetectedByMagic::TiffLe;
    }
    if bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2A]) {
        return DetectedByMagic::TiffBe;
    }
    if bytes.starts_with(&[0x49, 0x49, 0x2B, 0x00]) || bytes.starts_with(&[0x4D, 0x4D, 0x00, 0x2B]) {
        return DetectedByMagic::BigTiff;
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return DetectedByMagic::ZipContainer;
    }
    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes).trim_ascii_start();
    if trimmed.first() == Some(&b'<') {
        return DetectedByMagic::MaybeXml;
    }
    DetectedByMagic::Unknown
}

fn detect_isobmff_brand(bytes: &[u8]) -> Option<DetectedByMagic> {
    let scan_end = (u32::from_be_bytes(bytes[0..4].try_into().ok()?) as usize).min(bytes.len());
    let major = &bytes[8..12];
    let (mut has_avif, mut has_heif, mut has_jxl, mut has_cr3, mut has_video) = (
        matches!(major, b"avif" | b"avis"),
        matches!(major, b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"heim" | b"heis"),
        major == b"jxl ",
        major == b"crx ",
        matches!(
            major,
            b"isom" | b"iso2" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"M4V " | b"qt  "
                | b"avc1" | b"hvc1" | b"hev1" | b"3gp4" | b"3gp5" | b"3gp6" | b"3g2a"
                | b"dash" | b"msnv" | b"mp71"
        ),
    );
    for chunk in bytes[16.min(scan_end)..scan_end].chunks_exact(4) {
        match chunk {
            b"avif" | b"avis" => has_avif = true,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" => has_heif = true,
            b"jxl " => has_jxl = true,
            b"crx " => has_cr3 = true,
            b"isom" | b"iso2" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"M4V " | b"qt  "
            | b"avc1" | b"hvc1" | b"hev1" | b"3gp4" | b"3gp5" | b"3gp6" | b"3g2a" | b"dash"
            | b"msnv" => has_video = true,
            _ => {}
        }
    }
    if has_cr3 {
        Some(DetectedByMagic::CameraRaw)
    } else if has_jxl {
        Some(DetectedByMagic::Jxl)
    } else if has_avif {
        Some(DetectedByMagic::Avif)
    } else if has_heif {
        Some(DetectedByMagic::Heif)
    } else if has_video {
        Some(DetectedByMagic::IsobmffVideo)
    } else {
        None
    }
}

pub fn looks_like_svg(text: &str) -> bool {
    let head: String = text.trim_start().chars().take(2048).collect();
    head.contains("<svg") || head.contains(":svg")
}

pub fn format_from_ext(ext: &str) -> Option<ImageFormat> {
    match norm_ext(ext).as_str() {
        "png" | "apng" => Some(ImageFormat::Png),
        "jpg" | "jpeg" | "jpe" | "uhdr" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::WebP),
        "gif" => Some(ImageFormat::Gif),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "qoi" => Some(ImageFormat::Qoi),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "svg" => Some(ImageFormat::Svg),
        "pdf" => Some(ImageFormat::Pdf),
        "ai" => Some(ImageFormat::Ai),
        "eps" => Some(ImageFormat::Eps),
        "psd" | "psb" => Some(ImageFormat::PsdRgb8),
        "sketch" | "fig" | "afdesign" | "afphoto" | "afpub" | "blend" | "c4d" | "kra" | "ora"
        | "design" => {
            Some(ImageFormat::DesignContainer)
        }
        "exr" => Some(ImageFormat::Exr),
        "hdr" | "pic" | "rgbe" => Some(ImageFormat::RadianceHdr),
        "avif" => Some(ImageFormat::Avif),
        "heic" | "heif" | "hif" => Some(ImageFormat::Heif),
        "jxl" => Some(ImageFormat::Jxl),
        "jxr" | "wdp" | "hdp" => Some(ImageFormat::Jxr),
        "tga" => Some(ImageFormat::Tga),
        "dds" => Some(ImageFormat::Dds),
        other if video_extensions().contains(&other) => Some(ImageFormat::Video),
        other if camera_raw_extensions().contains(&other) => Some(ImageFormat::CameraRaw),
        _ => None,
    }
}

/// 依据扩展名 + 文件内容前缀判定格式（RAW 优先于 TIFF 魔数，明确魔数优先于扩展名）。
pub fn detect_format(path: &Path, head: &[u8]) -> MiaoResult<ImageFormat> {
    let ext = lower_ext(path);
    let by_magic = detect_by_magic(head);

    if is_camera_raw_ext(&ext)
        && matches!(
            by_magic,
            DetectedByMagic::TiffLe | DetectedByMagic::TiffBe | DetectedByMagic::BigTiff | DetectedByMagic::CameraRaw | DetectedByMagic::Unknown
        )
    {
        return Ok(ImageFormat::CameraRaw);
    }

    let magic_format = match by_magic {
        DetectedByMagic::Png => Some(ImageFormat::Png),
        DetectedByMagic::Jpeg => Some(ImageFormat::Jpeg),
        DetectedByMagic::WebP => Some(ImageFormat::WebP),
        DetectedByMagic::Gif => Some(ImageFormat::Gif),
        DetectedByMagic::Bmp => Some(ImageFormat::Bmp),
        DetectedByMagic::Ico => Some(ImageFormat::Ico),
        DetectedByMagic::Qoi => Some(ImageFormat::Qoi),
        DetectedByMagic::TiffLe | DetectedByMagic::TiffBe | DetectedByMagic::BigTiff => Some(ImageFormat::Tiff),
        DetectedByMagic::Psd => Some(ImageFormat::PsdRgb8),
        DetectedByMagic::Pdf => Some(if ext == "ai" { ImageFormat::Ai } else { ImageFormat::Pdf }),
        DetectedByMagic::DosEps | DetectedByMagic::PostScript => {
            Some(if ext == "ai" { ImageFormat::Ai } else { ImageFormat::Eps })
        }
        DetectedByMagic::Blender | DetectedByMagic::Affinity => Some(ImageFormat::DesignContainer),
        // 普通 .zip 文件不视为图像，仅当扩展名为受支持设计工程包（或历史托管 .design 后缀）时识别为 DesignContainer
        DetectedByMagic::ZipContainer => {
            (super::container::is_design_container_ext(&ext) || ext == "design")
                .then_some(ImageFormat::DesignContainer)
        }
        DetectedByMagic::Exr => Some(ImageFormat::Exr),
        DetectedByMagic::RadianceHdr => Some(ImageFormat::RadianceHdr),
        DetectedByMagic::Avif => Some(ImageFormat::Avif),
        DetectedByMagic::Heif => Some(ImageFormat::Heif),
        DetectedByMagic::Jxl => Some(ImageFormat::Jxl),
        DetectedByMagic::Jxr => Some(ImageFormat::Jxr),
        DetectedByMagic::CameraRaw => Some(ImageFormat::CameraRaw),
        DetectedByMagic::Dds => Some(ImageFormat::Dds),
        DetectedByMagic::IsobmffVideo
        | DetectedByMagic::EbmlVideo
        | DetectedByMagic::AviVideo
        | DetectedByMagic::FlvVideo
        | DetectedByMagic::AsfVideo => Some(ImageFormat::Video),
        DetectedByMagic::MaybeXml => {
            (ext == "svg" || looks_like_svg(&String::from_utf8_lossy(head))).then_some(ImageFormat::Svg)
        }
        DetectedByMagic::Unknown => None,
    };

    if let Some(fmt) = magic_format.or_else(|| format_from_ext(&ext)) {
        return Ok(fmt);
    }
    Err(MiaoError::UnsupportedFormat(format!(
        "无法识别的图像格式：扩展名 .{ext}，文件头 {by_magic:?}"
    )))
}

#[cfg(test)]
#[path = "format_tests.rs"]
mod tests;
