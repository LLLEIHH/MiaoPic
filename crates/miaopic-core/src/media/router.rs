//! 媒体处理编排器（纯 Rust 原生通道 + L3 动态编解码插件）。

use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr;
use super::resize;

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

    /// 导入管线专用单遍分析：元信息 + HDR 类型 + 8 色主色调 + 64-bit dHash（按 512px 目标降采样避免 50MP 全量处理，同时保留真实自然宽高）。
    pub fn analyze_for_import(
        source: &Path,
        bytes: &[u8],
        precomputed_hash: Option<String>,
    ) -> MiaoResult<ImportMediaAnalysis> {
        const IMPORT_ANALYSIS_MAX_EDGE: u32 = 512;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let ext = format::lower_ext(source);
        let fmt = format::detect_format(source, &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)])?;
        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, bytes);
        let hash = precomputed_hash.unwrap_or_else(|| content_hash(bytes));

        let is_hdr = hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr());
        let streamed_png = if fmt == ImageFormat::Png
            && !is_hdr
            && decode::probe_fast_dimensions(fmt, bytes)
                .is_some_and(|(w, h)| (w as usize).saturating_mul(h as usize) > 4_000_000)
        {
            super::tile_engine::decode_oversized_overview_bytes(fmt, bytes, IMPORT_ANALYSIS_MAX_EDGE).ok()
        } else {
            None
        };

        let (mut decoded, nat_w, nat_h, icc_opt) = match streamed_png {
            Some(res) => res,
            None => decode::decode_raw_with_icc(
                fmt,
                bytes,
                super::thumb_policy::ThumbTier::Speed,
                Some(IMPORT_ANALYSIS_MAX_EDGE),
            )?,
        };
        if decoded.width.max(decoded.height) > IMPORT_ANALYSIS_MAX_EDGE {
            decoded = resize::fit_and_resize(decoded, IMPORT_ANALYSIS_MAX_EDGE)?;
        }
        if let Some(icc_bytes) = icc_opt {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc_bytes);
        }

        let (color_mode, bit_depth, hdr_type, icc_profile) = color_meta(fmt, bytes, hdr_meta.as_ref());
        let palette = super::palette::extract(&decoded);
        let phash = Some(crate::db::asset_similar::compute_dhash64(&decoded));
        Ok(ImportMediaAnalysis {
            meta: MediaMetadata {
                hash,
                format: fmt,
                width: nat_w,
                height: nat_h,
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

    /// 按目标最大长边降采样解码并应用嵌入 ICC -> sRGB（供本地推理 Worker 避免 50MP 原图全尺寸解码）。
    pub fn decode_bytes_for_target(
        source: &Path,
        bytes: &[u8],
        max_edge: u32,
    ) -> MiaoResult<(ImageFormat, DecodedImage)> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let fmt = format::detect_format(source, &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)])?;
        let hint = (max_edge > 0).then_some(max_edge);
        let (mut decoded, _, _, icc_opt) =
            decode::decode_raw_with_icc(fmt, bytes, super::thumb_policy::ThumbTier::Quality, hint)?;
        if max_edge > 0 && decoded.width.max(decoded.height) > max_edge {
            decoded = resize::fit_and_resize(decoded, max_edge)?;
        }
        if let Some(icc_bytes) = icc_opt {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc_bytes);
        }
        Ok((fmt, decoded))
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

/// 从 WebP 字节流解析宽高（跳过前置 `JUNK`/`PAD ` 等辅助块，校验首个 `VP8X` / `VP8L` / `VP8 ` 块长与魔数）。
pub fn webp_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 25 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    let mut pos = 12usize;
    for _ in 0..64 {
        if pos.checked_add(8)? > data.len() {
            break;
        }
        let fourcc = &data[pos..pos + 4];
        let len = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?) as usize;
        let payload_start = pos + 8;
        let avail = data.get(payload_start..)?;
        let chunk = &avail[..avail.len().min(len)];
        match fourcc {
            b"VP8X" if len >= 10 && chunk.len() >= 10 => {
                let w = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], 0]) + 1;
                let h = u32::from_le_bytes([chunk[7], chunk[8], chunk[9], 0]) + 1;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            b"VP8L" if len >= 5 && chunk.len() >= 5 && chunk[0] == 0x2F => {
                let bits = u32::from_le_bytes(chunk[1..5].try_into().ok()?);
                return Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1));
            }
            b"VP8 "
                if len >= 10
                    && chunk.len() >= 10
                    && (chunk[0] & 1) == 0
                    && chunk[3..6] == [0x9D, 0x01, 0x2A] =>
            {
                let w = u32::from_le_bytes([chunk[6], chunk[7], 0, 0]) & 0x3FFF;
                let h = u32::from_le_bytes([chunk[8], chunk[9], 0, 0]) & 0x3FFF;
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            _ => {}
        }
        if chunk.len() < len {
            break;
        }
        pos = payload_start.checked_add(len)?.checked_add(len & 1)?;
    }
    None
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
