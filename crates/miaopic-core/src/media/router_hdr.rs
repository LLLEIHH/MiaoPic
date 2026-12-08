//! Lightbox 线性 scRGB `RGBA16F` 解码与 Tier 2 HDR PFM 编排。
//!
//! 从 `router.rs` 拆出（红线 8：单文件 ≤ 400 行）：
//! - `decode_hdr_preview`：为 Qt 6 Quick `HdrImageItem` 产出线性 scRGB `RGBA16F`；
//! - `produce_hdr_via_tier2_pfm`：让 Tier 2 ImageMagick 解码的 AVIF / HEIC / JXL / 复杂 EXR
//!   也能走 Rust 统一的 AgX / BT.2390 色调映射产出画廊 WebP 缩略图。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

use crate::error::{MiaoError, MiaoResult};

use super::cache::CacheKind;
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr::math::{srgb_u8_to_f16_bits_lut, u8_to_f16_bits_lut};
use super::hdr::{self, HdrKind, HdrLinearImage, ToneMapOperator};
use super::magick::{MagickSidecar, DEFAULT_TIMEOUT_SECS};
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE, DEFAULT_WEBP_QUALITY};
use super::router::{Router, ThumbOutcome};

#[inline]
fn check_hdr_cancelled(cancel: Option<&AtomicBool>) -> MiaoResult<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(MiaoError::Cancelled("HDR 预览解码已取消".into()))
    } else {
        Ok(())
    }
}

impl Router {
    /// 为 Lightbox 实时解码线性 scRGB `RGBA16F` 图像缓冲（零落盘缓存，离开即释放显存）。
    ///
    /// - `max_edge`：限制最大长边（传 0 默认 `2560`）；
    /// - `raw_linear_develop`：仅对相机 RAW 生效；`false` 走 0ms 内嵌预览，`true` 走 LibRaw 16-bit 线性高光显影。
    pub fn decode_hdr_preview(
        &self,
        source: &Path,
        max_edge: u32,
        raw_linear_develop: bool,
    ) -> MiaoResult<HdrLinearImage> {
        self.decode_hdr_preview_cancellable(source, max_edge, raw_linear_develop, None)
    }

    /// 可中断版本的 Lightbox HDR 线性预览解码（支持先缩 8-bit 再 LUT 并行转 f16 与 Ultra HDR 直出目标分辨率）。
    pub fn decode_hdr_preview_cancellable(
        &self,
        source: &Path,
        max_edge: u32,
        raw_linear_develop: bool,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<HdrLinearImage> {
        check_hdr_cancelled(cancel)?;
        let probe = decode::read_probe(source)?;
        if probe.is_empty() {
            return Err(MiaoError::DecodeFailed(format!(
                "源文件为空：{}",
                source.display()
            )));
        }
        check_hdr_cancelled(cancel)?;

        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let fmt = format::detect_format(source, &probe)?;
        let target_edge = if max_edge == 0 {
            DEFAULT_PREVIEW_MAX_EDGE
        } else {
            max_edge
        };

        // PSD 走真流式 BufReader<File> + seek() 解码，零整文件 Vec<u8> 内存峰值
        if fmt == ImageFormat::PsdRgb8 {
            let mut decoded = super::psd::decode_file(source)?.image;
            check_hdr_cancelled(cancel)?;
            if decoded.width > target_edge || decoded.height > target_edge {
                let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
                decoded = resize::resize_to(&decoded, tw, th)?;
            }
            check_hdr_cancelled(cancel)?;
            return Ok(srgb_decoded_to_linear(&decoded, HdrKind::None, 8, "sRGB"));
        }

        let bytes = std::fs::read(source)?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed(format!(
                "源文件为空：{}",
                source.display()
            )));
        }
        check_hdr_cancelled(cancel)?;

        // 相机 RAW：按模式区分「快速内嵌预览（先 SIMD 缩 8-bit 再 LUT 秒转 f16）」与「Tier 2 LibRaw 线性 HDR 显影」
        if fmt == ImageFormat::CameraRaw {
            if raw_linear_develop {
                if let Some(sidecar) = self.resolve_tier2_pub() {
                    let (pfm, meta) = sidecar.decode_pfm_blocking_cancellable(
                        source,
                        &ext,
                        target_edge,
                        DEFAULT_TIMEOUT_SECS,
                        true,
                        cancel,
                    )?;
                    check_hdr_cancelled(cancel)?;
                    return hdr::raw::decode_pfm_to_hdr(
                        &pfm,
                        HdrKind::SceneLinear,
                        None,
                        true,
                        meta.bit_depth.max(14),
                        1000.0,
                        format!("Camera RAW Linear ({})", ext.to_ascii_uppercase()),
                    );
                }
            }
            if let Ok(mut decoded) = decode::decode(fmt, &bytes) {
                check_hdr_cancelled(cancel)?;
                if decoded.width > target_edge || decoded.height > target_edge {
                    let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
                    decoded = resize::resize_to(&decoded, tw, th)?;
                }
                check_hdr_cancelled(cancel)?;
                let mut hdr_img = srgb_decoded_to_linear(&decoded, HdrKind::None, 8, "RAW Preview");
                hdr_img.profile_label = format!("RAW 机内预览 ({})", ext.to_ascii_uppercase());
                return Ok(hdr_img);
            }
        }

        // Ultra HDR JPEG：先 SIMD 缩主图再多核 LUT 一步到位合成目标分辨率 RGBA16F
        if fmt == ImageFormat::Jpeg {
            if let Some(hdr_img) = hdr::ultrahdr::decode_ultrahdr_linear_scaled(&bytes, 1.0, target_edge)? {
                return Ok(hdr_img);
            }
        }

        // Tier 1 纯 Rust HDR 线性路径（OpenEXR / Radiance HDR / PNG 3rd / Float TIFF / JXR）
        match hdr::decode_hdr_linear_tier1(fmt, &bytes) {
            Ok(Some(hdr_img)) => {
                check_hdr_cancelled(cancel)?;
                return hdr_img.resize_max_edge(target_edge);
            }
            Ok(None) => {}
            Err(tier1_err) => {
                // EXR PIZ/DWAA 或复杂 TIFF 失败时自动回退 Tier 2 PFM
                if let Some(sidecar) = self.resolve_tier2_pub() {
                    check_hdr_cancelled(cancel)?;
                    return decode_tier2_pfm_image_cancellable(
                        &sidecar,
                        source,
                        fmt,
                        &ext,
                        &bytes,
                        target_edge,
                        false,
                        cancel,
                    );
                }
                return Err(tier1_err);
            }
        }

        // AVIF / HEIC / JXL 或 Tier 1 不支持的格式走 Tier 2 ImageMagick PFM 浮点桥接
        if matches!(
            fmt,
            ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::CameraRaw
        ) {
            if let Some(sidecar) = self.resolve_tier2_pub() {
                check_hdr_cancelled(cancel)?;
                return decode_tier2_pfm_image_cancellable(
                    &sidecar,
                    source,
                    fmt,
                    &ext,
                    &bytes,
                    target_edge,
                    fmt == ImageFormat::CameraRaw,
                    cancel,
                );
            }
            return Err(MiaoError::UnsupportedFormat(format!(
                "格式 .{} 需要「全格式增强插件」(ImageMagick) 才能 HDR 预览",
                fmt.ext()
            )));
        }

        // 普通 SDR 图像转线性 scRGB：先 SIMD 缩 8-bit 再 256 项 LUT 并行直出 RGBA16F（快 20 倍+，内存降 80%）
        let mut decoded = decode::decode(fmt, &bytes)?;
        check_hdr_cancelled(cancel)?;
        if decoded.width > target_edge || decoded.height > target_edge {
            let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
            decoded = resize::resize_to(&decoded, tw, th)?;
        }
        check_hdr_cancelled(cancel)?;
        Ok(srgb_decoded_to_linear(&decoded, HdrKind::None, 8, "sRGB"))
    }

    /// Tier 2 HDR 格式经 PFM 回流至 Rust 统一色调映射并写入 WebP 缓存。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn produce_hdr_via_tier2_pfm(
        &self,
        sidecar: &MagickSidecar,
        source: &Path,
        fmt: ImageFormat,
        ext: &str,
        bytes: &[u8],
        kind: CacheKind,
        source_hash: &str,
        max_edge: u32,
    ) -> MiaoResult<ThumbOutcome> {
        let (pfm, meta) = sidecar.decode_pfm_blocking(
            source,
            ext,
            max_edge,
            DEFAULT_TIMEOUT_SECS,
            fmt == ImageFormat::CameraRaw,
        )?;
        let hdr_img = build_hdr_from_pfm(&pfm, fmt, ext, bytes, &meta)?;
        let sdr = hdr_img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0)?;
        let target = resize::fit_dimensions(sdr.width, sdr.height, max_edge);
        let resized = resize::resize_to(&sdr, target.0, target.1)?;
        let webp = resize::encode_webp(&resized, DEFAULT_WEBP_QUALITY);
        let path = self.cache().write(kind, source_hash, &webp)?;

        let iso_dims = matches!(fmt, ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl)
            .then(|| hdr::isobmff::probe_isobmff(bytes))
            .and_then(|p| p.effective_dimensions());
        let (nat_w, nat_h) = match iso_dims {
            Some((iw, ih))
                if u64::from(iw) * u64::from(ih)
                    > u64::from(meta.natural_width) * u64::from(meta.natural_height) =>
            {
                (iw, ih)
            }
            _ => (meta.natural_width, meta.natural_height),
        };

        Ok(ThumbOutcome {
            path,
            source_hash: source_hash.to_string(),
            from_cache: false,
            width: resized.width,
            height: resized.height,
            natural_width: nat_w,
            natural_height: nat_h,
            color_mode: if hdr_img.kind.is_hdr() {
                "HDR".to_string()
            } else {
                meta.color_mode
            },
            bit_depth: hdr_img.bit_depth.max(meta.bit_depth),
            hdr_type: hdr_img.kind.as_db_str().to_string(),
            icc_profile: Some(hdr_img.profile_label),
        })
    }
}

pub(crate) fn decode_tier2_pfm_image(
    sidecar: &MagickSidecar,
    source: &Path,
    fmt: ImageFormat,
    ext: &str,
    bytes: &[u8],
    max_edge: u32,
    raw_linear: bool,
) -> MiaoResult<HdrLinearImage> {
    decode_tier2_pfm_image_cancellable(sidecar, source, fmt, ext, bytes, max_edge, raw_linear, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_tier2_pfm_image_cancellable(
    sidecar: &MagickSidecar,
    source: &Path,
    fmt: ImageFormat,
    ext: &str,
    bytes: &[u8],
    max_edge: u32,
    raw_linear: bool,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<HdrLinearImage> {
    let (pfm, meta) = sidecar.decode_pfm_blocking_cancellable(
        source,
        ext,
        max_edge,
        DEFAULT_TIMEOUT_SECS,
        raw_linear,
        cancel,
    )?;
    build_hdr_from_pfm(&pfm, fmt, ext, bytes, &meta)
}

fn build_hdr_from_pfm(
    pfm: &[u8],
    fmt: ImageFormat,
    ext: &str,
    bytes: &[u8],
    meta: &super::magick::MagickOutput,
) -> MiaoResult<HdrLinearImage> {
    let probed = hdr::probe_hdr_metadata(fmt, ext, bytes);
    let iso = matches!(fmt, ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl)
        .then(|| hdr::isobmff::probe_isobmff(bytes));

    let kind = probed
        .as_ref()
        .map(|m| m.kind)
        .unwrap_or_else(|| match fmt {
            ImageFormat::Exr | ImageFormat::RadianceHdr | ImageFormat::CameraRaw => {
                HdrKind::SceneLinear
            }
            _ => HdrKind::None,
        });
    let cicp = iso.as_ref().and_then(|p| p.cicp);
    // OpenEXR / Radiance HDR / Float TIFF / LibRaw 已是线性光；AVIF/HEIC/JXL 按 ImageMagick 输出为信号值或线性
    let already_linear = matches!(
        fmt,
        ImageFormat::Exr | ImageFormat::RadianceHdr | ImageFormat::Tiff | ImageFormat::CameraRaw
    ) || cicp.is_none_or(|c| !c.is_hdr());

    let bit_depth = probed
        .as_ref()
        .map(|m| m.bit_depth)
        .unwrap_or(meta.bit_depth)
        .max(8);
    let max_nits = probed.as_ref().map(|m| m.max_nits).unwrap_or(1000.0);
    let profile_label = probed
        .map(|m| m.profile_label)
        .unwrap_or_else(|| format!("{} ({}bit)", fmt.ext().to_ascii_uppercase(), bit_depth));

    hdr::raw::decode_pfm_to_hdr(
        pfm,
        kind,
        cicp,
        already_linear,
        bit_depth,
        max_nits,
        profile_label,
    )
}

/// 将 8-bit sRGB `DecodedImage` 转为线性 scRGB `HdrLinearImage`（256 项 LUT + Rayon 并行直出 `RGBA16F`，零中间 `f32` 缓冲）。
pub(crate) fn srgb_decoded_to_linear(
    img: &DecodedImage,
    kind: HdrKind,
    bit_depth: u8,
    label: &str,
) -> HdrLinearImage {
    let n = (img.width as usize) * (img.height as usize);
    let rgb_lut = srgb_u8_to_f16_bits_lut();
    let alpha_lut = u8_to_f16_bits_lut();
    let src = &img.rgba;
    let mut rgba16f = vec![0u16; n * 4];

    if n >= 65_536 {
        rgba16f
            .par_chunks_exact_mut(4)
            .zip(src.par_chunks_exact(4))
            .for_each(|(dst, px)| {
                dst[0] = rgb_lut[px[0] as usize];
                dst[1] = rgb_lut[px[1] as usize];
                dst[2] = rgb_lut[px[2] as usize];
                dst[3] = alpha_lut[px[3] as usize];
            });
    } else {
        for (dst, px) in rgba16f.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
            dst[0] = rgb_lut[px[0] as usize];
            dst[1] = rgb_lut[px[1] as usize];
            dst[2] = rgb_lut[px[2] as usize];
            dst[3] = alpha_lut[px[3] as usize];
        }
    }

    HdrLinearImage {
        width: img.width,
        height: img.height,
        kind,
        rgba16f,
        bit_depth,
        max_nits: 203.0,
        profile_label: label.to_string(),
    }
}
