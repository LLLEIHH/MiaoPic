//! 媒体处理编排器（纯 Rust 原生通道 + L3 动态编解码插件）。

use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash, CacheKind, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::{self, HdrKind, ToneMapOperator};
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_THUMB_MAX_EDGE, DEFAULT_WEBP_QUALITY};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbOutcome {
    pub path: PathBuf,
    pub source_hash: String,
    pub from_cache: bool,
    pub width: u32,
    pub height: u32,
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub hdr_type: String,
    pub icc_profile: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Router {
    cache: CacheStore,
}

impl Router {
    pub fn new(cache_root: impl Into<PathBuf>) -> Self {
        Self { cache: CacheStore::new(cache_root) }
    }

    pub fn cache(&self) -> &CacheStore {
        &self.cache
    }

    pub fn thumb(&self, source: &Path) -> MiaoResult<ThumbOutcome> {
        self.produce(source, CacheKind::Thumb, DEFAULT_THUMB_MAX_EDGE)
    }

    pub fn preview(&self, source: &Path) -> MiaoResult<ThumbOutcome> {
        self.produce(source, CacheKind::Preview, DEFAULT_PREVIEW_MAX_EDGE)
    }

    fn produce(&self, source: &Path, kind: CacheKind, max_edge: u32) -> MiaoResult<ThumbOutcome> {
        let bytes = std::fs::read(source)?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
        }
        let source_hash = content_hash(&bytes);

        if let Some((w, h)) = self.cached_dimensions(kind, &source_hash) {
            return Ok(ThumbOutcome {
                path: self.cache.path_for(kind, &source_hash)?,
                source_hash,
                from_cache: true,
                width: w,
                height: h,
                natural_width: w,
                natural_height: h,
                color_mode: "RGB".to_string(),
                bit_depth: 8,
                hdr_type: HdrKind::None.as_db_str().to_string(),
                icc_profile: None,
            });
        }

        let ext = format::lower_ext(source);
        let probe = &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)];
        let fmt = match format::detect_format(source, probe) {
            Ok(f) => f,
            Err(detect_err) => {
                if let Some(Ok((mut decoded, nat_w, nat_h, icc))) =
                    super::l3_dispatch::try_decode_srgb8_with_icc(
                        ImageFormat::Png,
                        Some(&ext),
                        &bytes,
                        Some(max_edge),
                        ToneMapOperator::Auto,
                    )
                {
                    if let Some(icc_bytes) = icc {
                        decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc_bytes);
                    }
                    let resized = resize::fit_and_resize(decoded, max_edge)?;
                    let webp = resize::encode_webp(&resized, DEFAULT_WEBP_QUALITY);
                    let path = self.cache.write(kind, &source_hash, &webp)?;
                    return Ok(ThumbOutcome {
                        path,
                        source_hash,
                        from_cache: false,
                        width: resized.width,
                        height: resized.height,
                        natural_width: nat_w,
                        natural_height: nat_h,
                        color_mode: "RGB".to_string(),
                        bit_depth: 8,
                        hdr_type: HdrKind::None.as_db_str().to_string(),
                        icc_profile: None,
                    });
                }
                return Err(detect_err);
            }
        };

        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
        let decoded = decode::decode(fmt, &bytes)?;

        let (nat_w, nat_h) = (decoded.width, decoded.height);
        let resized = resize::fit_and_resize(decoded, max_edge)?;
        let webp = resize::encode_webp(&resized, DEFAULT_WEBP_QUALITY);
        let path = self.cache.write(kind, &source_hash, &webp)?;
        let (color_mode, bit_depth, hdr_type, icc_profile) = color_meta(fmt, &bytes, hdr_meta.as_ref());

        Ok(ThumbOutcome {
            path,
            source_hash,
            from_cache: false,
            width: resized.width,
            height: resized.height,
            natural_width: nat_w,
            natural_height: nat_h,
            color_mode,
            bit_depth,
            hdr_type,
            icc_profile,
        })
    }

    fn cached_dimensions(&self, kind: CacheKind, hash: &str) -> Option<(u32, u32)> {
        webp_dimensions(&self.cache.read(kind, hash)?)
    }

    pub fn probe_metadata(source: &Path) -> MiaoResult<MediaMetadata> {
        Self::probe_metadata_from_bytes(source, &std::fs::read(source)?)
    }

    pub fn probe_metadata_from_bytes(source: &Path, bytes: &[u8]) -> MiaoResult<MediaMetadata> {
        Self::probe_and_palette_from_bytes(source, bytes).map(|(meta, _)| meta)
    }

    pub fn probe_and_palette_from_bytes(
        source: &Path,
        bytes: &[u8],
    ) -> MiaoResult<(MediaMetadata, Vec<super::PaletteColor>)> {
        let a = Self::analyze_for_import(source, bytes, None)?;
        Ok((a.meta, a.palette))
    }

    /// 导入管线专用单遍分析：元信息 + HDR 类型 + 8 色主色调 + 64-bit dHash。
    pub fn analyze_for_import(
        source: &Path,
        bytes: &[u8],
        precomputed_hash: Option<String>,
    ) -> MiaoResult<ImportMediaAnalysis> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let ext = format::lower_ext(source);
        let fmt = format::detect_format(source, &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)])?;
        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, bytes);
        let hash = precomputed_hash.unwrap_or_else(|| content_hash(bytes));

        let decoded = decode::decode(fmt, bytes)?;
        let (color_mode, bit_depth, hdr_type, icc_profile) = color_meta(fmt, bytes, hdr_meta.as_ref());
        let palette = super::palette::extract(&decoded);
        let phash = Some(crate::db::asset_similar::compute_dhash64(&decoded));
        Ok(ImportMediaAnalysis {
            meta: MediaMetadata {
                hash,
                format: fmt,
                width: decoded.width,
                height: decoded.height,
                color_mode,
                bit_depth,
                hdr_type,
                icc_profile,
            },
            palette,
            phash,
        })
    }

    pub fn decode_bytes(source: &Path, bytes: &[u8]) -> MiaoResult<(ImageFormat, DecodedImage)> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let fmt = format::detect_format(source, &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)])?;
        Ok((fmt, decode::decode(fmt, bytes)?))
    }
}

pub(crate) fn color_meta(
    fmt: ImageFormat,
    bytes: &[u8],
    hdr_meta: Option<&hdr::HdrMetadata>,
) -> (String, u8, String, Option<String>) {
    if let Some(hm) = hdr_meta.filter(|m| m.kind.is_hdr()) {
        return (
            "HDR".to_string(),
            hm.bit_depth,
            hm.kind.as_db_str().to_string(),
            Some(hm.profile_label.clone()),
        );
    }
    let meta = crate::color_core::probe_source_color_meta(fmt, bytes, hdr_meta);
    (
        meta.model.as_db_str().to_string(),
        meta.bit_depth,
        "none".to_string(),
        meta.db_icc_label(),
    )
}

#[derive(Debug, Clone)]
pub struct ImportMediaAnalysis {
    pub meta: MediaMetadata,
    pub palette: Vec<super::PaletteColor>,
    pub phash: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaMetadata {
    pub hash: String,
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub hdr_type: String,
    pub icc_profile: Option<String>,
}

impl MediaMetadata {
    pub fn aspect_ratio(&self) -> f64 {
        if self.height == 0 { 1.0 } else { f64::from(self.width) / f64::from(self.height) }
    }
}

/// 从 WebP 字节流解析宽高（校验 VP8X / VP8L / VP8 块长与魔数）。
pub fn webp_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 25 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    match &data[12..16] {
        b"VP8X" if data.len() >= 30 && u32::from_le_bytes(data[16..20].try_into().ok()?) >= 10 => Some((
            u32::from_le_bytes([data[24], data[25], data[26], 0]) + 1,
            u32::from_le_bytes([data[27], data[28], data[29], 0]) + 1,
        )),
        b"VP8L" if data[20] == 0x2F => {
            let bits = u32::from_le_bytes(data[21..25].try_into().ok()?);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8 " if data.len() >= 30 && (data[20] & 1) == 0 && data[23..26] == [0x9D, 0x01, 0x2A] => {
            let w = u32::from_le_bytes([data[26], data[27], 0, 0]) & 0x3FFF;
            let h = u32::from_le_bytes([data[28], data[29], 0, 0]) & 0x3FFF;
            (w > 0 && h > 0).then_some((w, h))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
