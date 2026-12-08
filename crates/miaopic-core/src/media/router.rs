//! 媒体处理编排器（Tier 1 纯 Rust 极速通道 + Tier 2 ImageMagick Q16-HDRI 兜底）。
//!
//! Lightbox 线性 scRGB `RGBA16F` 编排拆分在 [`super::router_hdr`]。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash, CacheKind, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::{self, HdrKind, ToneMapOperator};
use super::magick::{self, MagickSidecar, DEFAULT_TIMEOUT_SECS};
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_THUMB_MAX_EDGE, DEFAULT_WEBP_QUALITY};

/// 生成结果：区分「命中缓存」与「新生成」，便于统计与性能观测。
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
    /// HDR 编码范式（`'none' | 'scene_linear' | 'pq' | 'hlg' | 'gain_map'`）
    pub hdr_type: String,
    /// 可读色彩/HDR 配置文件描述（写入 `assets.icc_profile`）
    pub icc_profile: Option<String>,
}

/// 媒体路由器（Tier 1 纯 Rust 快路径 + Tier 2 ImageMagick 兜底通道）。
#[derive(Debug, Clone)]
pub struct Router {
    cache: CacheStore,
    tier2: Option<Arc<MagickSidecar>>,
}

impl Router {
    pub fn new(cache_root: impl Into<PathBuf>) -> Self {
        Self {
            cache: CacheStore::new(cache_root),
            tier2: None,
        }
    }

    pub fn with_tier2(mut self, sidecar: Arc<MagickSidecar>) -> Self {
        self.tier2 = Some(sidecar);
        self
    }

    pub(crate) fn resolve_tier2_pub(&self) -> Option<Arc<MagickSidecar>> {
        self.tier2.clone().or_else(magick::current_sidecar)
    }

    pub fn cache(&self) -> &CacheStore {
        &self.cache
    }

    /// 生成缩略图（长边 400，WebP q=82）。
    pub fn thumb(&self, source: &Path) -> MiaoResult<ThumbOutcome> {
        self.produce(source, CacheKind::Thumb, DEFAULT_THUMB_MAX_EDGE)
    }

    /// 生成高清预览图（长边 2560，WebP q=82）。
    pub fn preview(&self, source: &Path) -> MiaoResult<ThumbOutcome> {
        self.produce(source, CacheKind::Preview, DEFAULT_PREVIEW_MAX_EDGE)
    }

    fn produce(
        &self,
        source: &Path,
        kind: CacheKind,
        max_edge: u32,
    ) -> MiaoResult<ThumbOutcome> {
        let bytes = std::fs::read(source)?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed(format!(
                "源文件为空：{}",
                source.display()
            )));
        }

        let source_hash = content_hash(&bytes);

        if let Some((w, h)) = self.cached_dimensions(kind, &source_hash) {
            let path = self.cache.path_for(kind, &source_hash)?;
            return Ok(ThumbOutcome {
                path,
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

        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let probe = &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)];

        let fmt = match format::detect_format(source, probe) {
            Ok(f) => f,
            Err(detect_err) => {
                if format::is_tier2_ext(&ext) {
                    if let Some(sidecar) = self.resolve_tier2_pub() {
                        return self.produce_via_tier2(
                            &sidecar,
                            source,
                            &ext,
                            kind,
                            &source_hash,
                            max_edge,
                            None,
                        );
                    }
                }
                return Err(detect_err);
            }
        };

        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);

        let decoded = match decode::decode(fmt, &bytes) {
            Ok(img) => img,
            Err(tier1_err) => {
                if let Some(sidecar) = self.resolve_tier2_pub() {
                    // 若为 HDR 容器/浮点图，优先通过 PFM 回流至 Rust 统一色调映射；失败则回退普通 WebP
                    if hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr()) {
                        if let Ok(out) = self.produce_hdr_via_tier2_pfm(
                            &sidecar,
                            source,
                            fmt,
                            &ext,
                            &bytes,
                            kind,
                            &source_hash,
                            max_edge,
                        ) {
                            return Ok(out);
                        }
                    }
                    return self.produce_via_tier2(
                        &sidecar,
                        source,
                        &ext,
                        kind,
                        &source_hash,
                        max_edge,
                        hdr_meta.as_ref(),
                    );
                }
                return Err(tier1_err);
            }
        };

        let target = resize::fit_dimensions(decoded.width, decoded.height, max_edge);
        let resized = resize::resize_to(&decoded, target.0, target.1)?;
        let webp = resize::encode_webp(&resized, DEFAULT_WEBP_QUALITY);
        let path = self.cache.write(kind, &source_hash, &webp)?;

        let (color_mode, bit_depth, hdr_type, icc_profile) =
            color_meta(fmt, &bytes, hdr_meta.as_ref());

        Ok(ThumbOutcome {
            path,
            source_hash,
            from_cache: false,
            width: resized.width,
            height: resized.height,
            natural_width: decoded.width,
            natural_height: decoded.height,
            color_mode,
            bit_depth,
            hdr_type,
            icc_profile,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn produce_via_tier2(
        &self,
        sidecar: &MagickSidecar,
        source: &Path,
        ext: &str,
        kind: CacheKind,
        source_hash: &str,
        max_edge: u32,
        hdr_meta: Option<&hdr::HdrMetadata>,
    ) -> MiaoResult<ThumbOutcome> {
        let target_path = self.cache.path_for(kind, source_hash)?;
        let meta = sidecar.generate_webp_blocking(
            source,
            ext,
            &target_path,
            max_edge,
            DEFAULT_TIMEOUT_SECS,
        )?;
        let (w, h) = self
            .cached_dimensions(kind, source_hash)
            .unwrap_or_else(|| {
                resize::fit_dimensions(meta.natural_width, meta.natural_height, max_edge)
            });

        let (hdr_type, icc_profile, color_mode, bit_depth) = match hdr_meta {
            Some(hm) if hm.kind.is_hdr() => (
                hm.kind.as_db_str().to_string(),
                Some(hm.profile_label.clone()),
                "HDR".to_string(),
                hm.bit_depth.max(meta.bit_depth),
            ),
            _ => (
                HdrKind::None.as_db_str().to_string(),
                None,
                meta.color_mode,
                meta.bit_depth,
            ),
        };

        Ok(ThumbOutcome {
            path: target_path,
            source_hash: source_hash.to_string(),
            from_cache: false,
            width: w,
            height: h,
            natural_width: meta.natural_width,
            natural_height: meta.natural_height,
            color_mode,
            bit_depth,
            hdr_type,
            icc_profile,
        })
    }

    fn cached_dimensions(&self, kind: CacheKind, hash: &str) -> Option<(u32, u32)> {
        let bytes = self.cache.read(kind, hash)?;
        webp_dimensions(&bytes)
    }

    /// 仅解码并返回元信息，不写缓存（供导入流程快速取尺寸）。
    pub fn probe_metadata(source: &Path) -> MiaoResult<MediaMetadata> {
        let bytes = std::fs::read(source)?;
        Self::probe_metadata_from_bytes(source, &bytes)
    }

    /// 从已读入的字节取元信息（支持 Tier 1 全部格式及 Tier 2 HDR 格式无缝探测）。
    pub fn probe_metadata_from_bytes(source: &Path, bytes: &[u8]) -> MiaoResult<MediaMetadata> {
        let (meta, _) = Self::probe_and_palette_from_bytes(source, bytes)?;
        Ok(meta)
    }

    /// 单次解码同时产出元信息、HDR 类型与 8 色主色调（导入流程专用）。
    pub fn probe_and_palette_from_bytes(
        source: &Path,
        bytes: &[u8],
    ) -> MiaoResult<(MediaMetadata, Vec<super::PaletteColor>)> {
        let analyzed = Self::analyze_for_import(source, bytes, None)?;
        Ok((analyzed.meta, analyzed.palette))
    }

    /// 导入管线专用单遍分析：单次解码同时产出元信息、HDR 类型、8 色主色调与 64-bit dHash，
    /// 并接受调用方已算好的 BLAKE3 哈希避免二次全文件扫描。
    pub fn analyze_for_import(
        source: &Path,
        bytes: &[u8],
        precomputed_hash: Option<String>,
    ) -> MiaoResult<ImportMediaAnalysis> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let probe = &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)];
        let fmt = format::detect_format(source, probe)?;
        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, bytes);
        let hash = precomputed_hash.unwrap_or_else(|| content_hash(bytes));

        match decode::decode(fmt, bytes) {
            Ok(decoded) => {
                let (color_mode, bit_depth, hdr_type, icc_profile) =
                    color_meta(fmt, bytes, hdr_meta.as_ref());
                let palette = super::palette::extract(&decoded);
                let phash = Some(crate::db::asset_similar::compute_dhash64(&decoded));
                let meta = MediaMetadata {
                    hash,
                    format: fmt,
                    width: decoded.width,
                    height: decoded.height,
                    color_mode,
                    bit_depth,
                    hdr_type,
                    icc_profile,
                };
                Ok(ImportMediaAnalysis {
                    meta,
                    palette,
                    phash,
                })
            }
            Err(tier1_err) => {
                // Tier 1 无法解码的现代/专业格式（AVIF / HEIC / JXL / 复杂 EXR / 无内嵌预览 RAW）自动走 Tier 2
                if let Some(sidecar) = magick::current_sidecar() {
                    if let Ok((pfm, m_out)) = sidecar.decode_pfm_blocking(
                        source,
                        &ext,
                        512,
                        DEFAULT_TIMEOUT_SECS,
                        fmt == ImageFormat::CameraRaw,
                    ) {
                        let iso = matches!(
                            fmt,
                            ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl
                        )
                        .then(|| hdr::isobmff::probe_isobmff(bytes));
                        let cicp = iso.as_ref().and_then(|p| p.cicp);
                        let kind = hdr_meta.as_ref().map(|m| m.kind).unwrap_or(HdrKind::None);
                        let already_linear = matches!(
                            fmt,
                            ImageFormat::Exr
                                | ImageFormat::RadianceHdr
                                | ImageFormat::Tiff
                                | ImageFormat::CameraRaw
                        ) || cicp.is_none_or(|c| !c.is_hdr());
                        let label = hdr_meta
                            .as_ref()
                            .map(|m| m.profile_label.clone())
                            .unwrap_or_else(|| fmt.ext().to_ascii_uppercase());
                        if let Ok(hdr_img) = hdr::raw::decode_pfm_to_hdr(
                            &pfm,
                            kind,
                            cicp,
                            already_linear,
                            m_out.bit_depth,
                            hdr_meta.as_ref().map(|m| m.max_nits).unwrap_or(1000.0),
                            label,
                        ) {
                            let sdr = hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)?;
                            let palette = super::palette::extract(&sdr);
                            let phash = Some(crate::db::asset_similar::compute_dhash64(&sdr));
                            let (nat_w, nat_h) = match iso.as_ref().and_then(|p| p.effective_dimensions()) {
                                Some((iw, ih)) if u64::from(iw) * u64::from(ih) > u64::from(m_out.natural_width) * u64::from(m_out.natural_height) => (iw, ih),
                                _ => (m_out.natural_width, m_out.natural_height),
                            };
                            let color_mode = if kind.is_hdr() {
                                "HDR".to_string()
                            } else if m_out.color_mode.eq_ignore_ascii_case("HDR")
                                || m_out.color_mode.is_empty()
                            {
                                "RGB".to_string()
                            } else {
                                m_out.color_mode
                            };
                            let bit_depth = if kind.is_hdr() {
                                hdr_meta
                                    .as_ref()
                                    .map(|m| m.bit_depth)
                                    .unwrap_or(m_out.bit_depth)
                                    .max(8)
                            } else {
                                iso.as_ref()
                                    .map(|p| p.bit_depth)
                                    .filter(|&d| d > 0)
                                    .unwrap_or(m_out.bit_depth)
                                    .max(8)
                            };
                            let meta = MediaMetadata {
                                hash,
                                format: fmt,
                                width: nat_w,
                                height: nat_h,
                                color_mode,
                                bit_depth,
                                hdr_type: kind.as_db_str().to_string(),
                                icc_profile: hdr_meta.map(|m| m.profile_label),
                            };
                            return Ok(ImportMediaAnalysis {
                                meta,
                                palette,
                                phash,
                            });
                        }
                    }
                }
                Err(tier1_err)
            }
        }
    }

    /// 解码一份已读入的字节（需像素时使用）。
    pub fn decode_bytes(source: &Path, bytes: &[u8]) -> MiaoResult<(ImageFormat, DecodedImage)> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("源文件为空".into()));
        }
        let probe = &bytes[..bytes.len().min(format::MAGIC_PROBE_LEN)];
        let fmt = format::detect_format(source, probe)?;
        let decoded = decode::decode(fmt, bytes)?;
        Ok((fmt, decoded))
    }
}

pub(crate) fn color_meta(
    fmt: ImageFormat,
    bytes: &[u8],
    hdr_meta: Option<&hdr::HdrMetadata>,
) -> (String, u8, String, Option<String>) {
    if let Some(hm) = hdr_meta {
        if hm.kind.is_hdr() {
            return (
                "HDR".to_string(),
                hm.bit_depth,
                hm.kind.as_db_str().to_string(),
                Some(hm.profile_label.clone()),
            );
        }
    }
    match fmt {
        ImageFormat::PsdRgb8 => match super::psd_header::parse_header(bytes) {
            Ok(h) => (
                h.color_mode.as_db_str().to_string(),
                h.depth as u8,
                "none".to_string(),
                None,
            ),
            Err(_) => ("RGB".to_string(), 8, "none".to_string(), None),
        },
        _ => ("RGB".to_string(), 8, "none".to_string(), None),
    }
}

/// 导入阶段单遍解码结果：元信息 + 主色调 + 64-bit 感知哈希（dHash）。
#[derive(Debug, Clone)]
pub struct ImportMediaAnalysis {
    pub meta: MediaMetadata,
    pub palette: Vec<super::PaletteColor>,
    pub phash: Option<i64>,
}

/// 导入阶段需要的最小元信息。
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
        if self.height == 0 {
            1.0
        } else {
            f64::from(self.width) / f64::from(self.height)
        }
    }
}

/// 从 WebP 字节流解析宽高（严格校验 VP8X / VP8L / VP8 块长与魔数）。
pub fn webp_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 25 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }

    let chunk = &data[12..16];
    match chunk {
        b"VP8X" => {
            if data.len() < 30 {
                return None;
            }
            let chunk_size = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);
            if chunk_size < 10 {
                return None;
            }
            let w = u32::from_le_bytes([data[24], data[25], data[26], 0]) + 1;
            let h = u32::from_le_bytes([data[27], data[28], data[29], 0]) + 1;
            Some((w, h))
        }
        b"VP8L" => {
            if data[20] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            Some((w, h))
        }
        b"VP8 " => {
            if data.len() < 30 {
                return None;
            }
            // bit 0 == 0 表示关键帧；偏移 23..26 为 VP8 帧起始魔数 0x9D 0x01 0x2A
            if (data[20] & 1) != 0 || data[23..26] != [0x9D, 0x01, 0x2A] {
                return None;
            }
            let w = u32::from_le_bytes([data[26], data[27], 0, 0]) & 0x3FFF;
            let h = u32::from_le_bytes([data[28], data[29], 0, 0]) & 0x3FFF;
            if w == 0 || h == 0 {
                return None;
            }
            Some((w, h))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
