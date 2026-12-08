//! Lightbox 高清大图极速直出管线（跳过冗余 WebP 编码/落盘/二次解码）。
//!
//! ## 分格式治理策略
//! 1. **快格式（JPEG / PNG / WebP / BMP / GIF）**：
//!    - 0 BLAKE3 全图哈希、0 WebP 编码、0 磁盘缓存读写、0 二次解码；
//!    - 解码 → 若超过 `max_edge` 则 SIMD 缩放 → **在缩小后的 2560px 像素上执行 ICC 转换** →
//!      SIMD 就地预乘 Alpha → 直接返回 `RGBA8888_Premultiplied` 零拷贝上屏。
//! 2. **慢格式（PSD / TIFF / SVG / EXR / RAW / AVIF / HEIC / JXL 等）**：
//!    - 若调用方传入 `known_file_hash` 且本地 `previews/` 磁盘缓存新鲜（`cache_mtime >= src_mtime`），
//!      **零原图读取 + 零 BLAKE3**，直接单次读盘并用 `libwebp` SIMD 极速解出；
//!    - 未命中时，解码并缩放后**立即返回内存像素上屏**，同时把未预乘副本投递至有界后台单线程
//!      使用 `WebP method=1` 异步落盘，彻底把 WebP 编码移出用户等待关键路径。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::OnceLock;
use std::time::SystemTime;

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash, content_hash_file, CacheKind, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr;
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE};
use super::router::{color_meta, Router};
use super::thumb_policy::{ThumbTier, WebpThumbConfig};

/// 极速预览直出结果（内存 RGBA8，已支持预乘 Alpha 直传 Qt 零拷贝）。
#[derive(Debug, Clone)]
pub struct PreviewDirectOutcome {
    pub decoded: DecodedImage,
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub from_cache: bool,
    pub premultiplied: bool,
    pub source_hash: String,
    pub cache_path: PathBuf,
}

struct AsyncPreviewCacheJob {
    cache: CacheStore,
    hash: String,
    image: DecodedImage,
}

/// 全局有界后台慢格式预览缓存写入通道（队列满时直接丢弃，绝不反压 UI 解码线程）。
fn async_cache_sender() -> &'static SyncSender<AsyncPreviewCacheJob> {
    static TX: OnceLock<SyncSender<AsyncPreviewCacheJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<AsyncPreviewCacheJob>(2);
        let _ = std::thread::Builder::new()
            .name("miaopic-preview-cache".into())
            .spawn(move || {
                const PREVIEW_WEBP_CFG: WebpThumbConfig = WebpThumbConfig {
                    quality: 84.0,
                    method: 1,
                    use_sharp_yuv: false,
                    alpha_quality: 90,
                };
                while let Ok(job) = rx.recv() {
                    if job.cache.contains(CacheKind::Preview, &job.hash) {
                        continue;
                    }
                    let webp = resize::encode_webp_with_config(&job.image, PREVIEW_WEBP_CFG);
                    let _ = job.cache.write(CacheKind::Preview, &job.hash, &webp);
                }
            });
        tx
    })
}

#[inline]
fn check_cancelled(cancel: Option<&AtomicBool>) -> MiaoResult<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        Err(MiaoError::Cancelled("高清预览解码已取消".into()))
    } else {
        Ok(())
    }
}

/// 是否为纯 Rust 秒解快格式（无需落盘 WebP 预览缓存）。
#[inline]
fn is_fast_direct_format(fmt: ImageFormat) -> bool {
    matches!(
        fmt,
        ImageFormat::Jpeg
            | ImageFormat::Png
            | ImageFormat::WebP
            | ImageFormat::Bmp
            | ImageFormat::Gif
    )
}

/// 按扩展名快速判断是否为值得优先查磁盘缓存的慢解码格式。
fn is_likely_slow_ext(ext_lower: &str) -> bool {
    !matches!(
        ext_lower,
        "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "webp" | "bmp" | "gif"
    )
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

impl Router {
    /// Lightbox 专用高清预览直出解码（跳过快格式 WebP 编解码，支持已知哈希零原图读盘与中途取消）。
    ///
    /// - `known_file_hash`：调用方（如 `MediaRegistry`）已知的资产内容哈希，用于慢格式 0 原图读取命中磁盘缓存；
    /// - `requested_max_edge`：最大长边（传 `0` 默认 `2560`）；
    /// - `cancel`：可选原子取消标志，在 IO / 解码 / 缩放 / ICC 关键节点即时中断。
    pub fn decode_preview_direct(
        &self,
        source: &Path,
        known_file_hash: Option<&str>,
        requested_max_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectOutcome> {
        check_cancelled(cancel)?;

        let target_edge = if requested_max_edge == 0 {
            DEFAULT_PREVIEW_MAX_EDGE
        } else {
            requested_max_edge
        };

        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        let known_hash_clean = known_file_hash
            .map(str::trim)
            .filter(|h| h.len() >= 4);

        // 1) 慢格式（PSD / TIFF / SVG / RAW / EXR / AVIF / HEIC / JXL 等）快路径：
        // 若已知哈希且磁盘缓存新鲜（cache_mtime >= src_mtime），零原图读取 + 零 BLAKE3，直接单次读盘解 WebP。
        if let Some(hash) = known_hash_clean {
            if is_likely_slow_ext(&ext) {
                if let Some(hit) =
                    self.try_read_fresh_cached_preview(source, hash, target_edge, cancel)?
                {
                    return Ok(hit);
                }
            }
        }

        // 2) 仅先探测文件头魔数（≤4KB）：PSD 与纯 Tier 2 格式（.psb/.ai/.pdf）走 64KB 流式哈希 + 真流式解码，
        // 避免把百 MB 多图层原文件整体读进 Vec<u8>；快格式仍保持 0 BLAKE3 极速直读。
        let probe = decode::read_probe(source)?;
        if probe.is_empty() {
            return Err(MiaoError::DecodeFailed(format!(
                "源文件为空：{}",
                source.display()
            )));
        }
        check_cancelled(cancel)?;

        let fmt = match format::detect_format(source, &probe) {
            Ok(f) => f,
            Err(detect_err) => {
                if format::is_tier2_ext(&ext) {
                    if let Some(sidecar) = self.resolve_tier2_pub() {
                        let (source_hash, file_size, _) = content_hash_file(source, 0)?;
                        if file_size == 0 {
                            return Err(MiaoError::DecodeFailed(format!(
                                "源文件为空：{}",
                                source.display()
                            )));
                        }
                        check_cancelled(cancel)?;
                        if let Some(hit) =
                            self.try_decode_existing_cache(&source_hash, target_edge, cancel)?
                        {
                            return Ok(hit);
                        }
                        let out = self.produce_via_tier2(
                            &sidecar,
                            source,
                            &ext,
                            CacheKind::Preview,
                            &source_hash,
                            target_edge,
                            None,
                        )?;
                        return self.finish_from_tier2_outcome(out, target_edge, cancel);
                    }
                }
                return Err(detect_err);
            }
        };

        // 2b) PSD 专用真流式路径：64KB 缓冲流式算哈希 + 查磁盘预览缓存 + BufReader<File> seek() 跳过图层区解码
        if fmt == ImageFormat::PsdRgb8 {
            let (source_hash, _, _) = content_hash_file(source, 0)?;
            check_cancelled(cancel)?;
            if let Some(hit) = self.try_decode_existing_cache(&source_hash, target_edge, cancel)? {
                return Ok(hit);
            }
            let psd_out = match super::psd::decode_file(source) {
                Ok(out) => out,
                Err(tier1_err) => {
                    if let Some(sidecar) = self.resolve_tier2_pub() {
                        let out = self.produce_via_tier2(
                            &sidecar,
                            source,
                            &ext,
                            CacheKind::Preview,
                            &source_hash,
                            target_edge,
                            None,
                        )?;
                        return self.finish_from_tier2_outcome(out, target_edge, cancel);
                    }
                    return Err(tier1_err);
                }
            };
            check_cancelled(cancel)?;
            let mut decoded = psd_out.image;
            let (nat_w, nat_h) = (psd_out.info.width, psd_out.info.height);
            let color_mode = psd_out.info.color_mode.to_string();
            let bit_depth = psd_out.info.bit_depth as u8;

            if decoded.width > target_edge || decoded.height > target_edge {
                let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
                decoded = resize::resize_to(&decoded, tw, th)?;
            }
            check_cancelled(cancel)?;

            let cache_path = self
                .cache()
                .path_for(CacheKind::Preview, &source_hash)
                .unwrap_or_default();
            if target_edge == DEFAULT_PREVIEW_MAX_EDGE {
                let _ = async_cache_sender().try_send(AsyncPreviewCacheJob {
                    cache: self.cache().clone(),
                    hash: source_hash.clone(),
                    image: decoded.clone(),
                });
            }
            resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

            return Ok(PreviewDirectOutcome {
                decoded,
                natural_width: nat_w,
                natural_height: nat_h,
                color_mode,
                bit_depth,
                from_cache: false,
                premultiplied: true,
                source_hash,
                cache_path,
            });
        }

        let bytes = std::fs::read(source)?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed(format!(
                "源文件为空：{}",
                source.display()
            )));
        }
        check_cancelled(cancel)?;

        // 3) 快格式（JPEG / PNG / WebP / BMP / GIF）：
        // 直接解码 → 先缩放到目标尺寸 → 再执行 ICC 色彩转换 → SIMD 预乘 Alpha → 直接返回，
        // 彻底跳过 BLAKE3 哈希、同步 WebP 编码、磁盘写入与二次解码！
        if is_fast_direct_format(fmt) {
            let (mut decoded, nat_w, nat_h, icc_opt) =
                decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(target_edge))?;
            // 原始压缩字节流解码完立即释放，避免与缩放/ICC 缓冲同时驻留堆内存
            drop(bytes);
            check_cancelled(cancel)?;

            if decoded.width > target_edge || decoded.height > target_edge {
                let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
                decoded = resize::resize_to(&decoded, tw, th)?;
            }
            check_cancelled(cancel)?;

            if let Some(icc) = icc_opt {
                decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc);
            }
            resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

            return Ok(PreviewDirectOutcome {
                decoded,
                natural_width: nat_w,
                natural_height: nat_h,
                color_mode: "RGB".to_string(),
                bit_depth: 8,
                from_cache: false,
                premultiplied: true,
                source_hash: known_hash_clean.unwrap_or("").to_string(),
                cache_path: PathBuf::new(),
            });
        }

        // 4) 慢格式（PSD / TIFF / SVG / EXR / RAW / AVIF / HEIC / JXL 等）：
        // 先用内容哈希二次查缓存（兜底未传 known_file_hash 或原图已修改的场景）
        let source_hash = content_hash(&bytes);
        check_cancelled(cancel)?;

        if let Some(hit) = self.try_decode_existing_cache(&source_hash, target_edge, cancel)? {
            return Ok(hit);
        }

        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
        let decoded_res =
            decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(target_edge));

        let (mut decoded, nat_w, nat_h, icc_opt) = match decoded_res {
            Ok(v) => v,
            Err(tier1_err) => {
                if let Some(sidecar) = self.resolve_tier2_pub() {
                    if hdr_meta.as_ref().is_some_and(|m| m.kind.is_hdr()) {
                        if let Ok(out) = self.produce_hdr_via_tier2_pfm(
                            &sidecar,
                            source,
                            fmt,
                            &ext,
                            &bytes,
                            CacheKind::Preview,
                            &source_hash,
                            target_edge,
                        ) {
                            return self.finish_from_tier2_outcome(out, target_edge, cancel);
                        }
                    }
                    let out = self.produce_via_tier2(
                        &sidecar,
                        source,
                        &ext,
                        CacheKind::Preview,
                        &source_hash,
                        target_edge,
                        hdr_meta.as_ref(),
                    )?;
                    return self.finish_from_tier2_outcome(out, target_edge, cancel);
                }
                return Err(tier1_err);
            }
        };

        check_cancelled(cancel)?;
        let (color_mode, bit_depth, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
        // 慢格式大文件（如 100MB+ PSD/RAW）在 Tier 1 解码完成后立刻释放原始字节流，避免与缩放/克隆缓冲叠加峰值
        drop(bytes);

        if decoded.width > target_edge || decoded.height > target_edge {
            let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
            decoded = resize::resize_to(&decoded, tw, th)?;
        }
        check_cancelled(cancel)?;

        if let Some(icc) = icc_opt {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc);
        }

        // 标准 2560px 预览才投递后台异步写 WebP 缓存（不阻塞当前线程上屏）
        let cache_path = self
            .cache()
            .path_for(CacheKind::Preview, &source_hash)
            .unwrap_or_default();
        if target_edge == DEFAULT_PREVIEW_MAX_EDGE {
            let _ = async_cache_sender().try_send(AsyncPreviewCacheJob {
                cache: self.cache().clone(),
                hash: source_hash.clone(),
                image: decoded.clone(),
            });
        }

        resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

        Ok(PreviewDirectOutcome {
            decoded,
            natural_width: nat_w,
            natural_height: nat_h,
            color_mode,
            bit_depth,
            from_cache: false,
            premultiplied: true,
            source_hash,
            cache_path,
        })
    }

    fn try_read_fresh_cached_preview(
        &self,
        source: &Path,
        hash: &str,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Option<PreviewDirectOutcome>> {
        let Ok(cache_path) = self.cache().path_for(CacheKind::Preview, hash) else {
            return Ok(None);
        };
        let Some(cache_mtime) = file_mtime(&cache_path) else {
            return Ok(None);
        };
        if let Some(src_mtime) = file_mtime(source) {
            if src_mtime > cache_mtime {
                // 源文件已更新，跳过旧缓存重新解码
                return Ok(None);
            }
        }
        self.decode_cache_file(&cache_path, hash, target_edge, cancel)
    }

    fn try_decode_existing_cache(
        &self,
        hash: &str,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Option<PreviewDirectOutcome>> {
        let Ok(cache_path) = self.cache().path_for(CacheKind::Preview, hash) else {
            return Ok(None);
        };
        self.decode_cache_file(&cache_path, hash, target_edge, cancel)
    }

    fn decode_cache_file(
        &self,
        cache_path: &Path,
        hash: &str,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Option<PreviewDirectOutcome>> {
        let Ok(webp_bytes) = std::fs::read(cache_path) else {
            return Ok(None);
        };
        if webp_bytes.is_empty() {
            return Ok(None);
        }
        check_cancelled(cancel)?;

        let Ok(mut decoded) = decode::decode_webp_fast(&webp_bytes) else {
            return Ok(None);
        };
        check_cancelled(cancel)?;

        let (cw, ch) = (decoded.width, decoded.height);
        if decoded.width > target_edge || decoded.height > target_edge {
            let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
            decoded = resize::resize_to(&decoded, tw, th)?;
        }
        resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

        Ok(Some(PreviewDirectOutcome {
            decoded,
            natural_width: cw,
            natural_height: ch,
            color_mode: "RGB".to_string(),
            bit_depth: 8,
            from_cache: true,
            premultiplied: true,
            source_hash: hash.to_string(),
            cache_path: cache_path.to_path_buf(),
        }))
    }

    fn finish_from_tier2_outcome(
        &self,
        out: super::router::ThumbOutcome,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectOutcome> {
        check_cancelled(cancel)?;
        let webp_bytes = std::fs::read(&out.path)?;
        let mut decoded = decode::decode_webp_fast(&webp_bytes)?;
        if decoded.width > target_edge || decoded.height > target_edge {
            let (tw, th) = resize::fit_dimensions(decoded.width, decoded.height, target_edge);
            decoded = resize::resize_to(&decoded, tw, th)?;
        }
        resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

        Ok(PreviewDirectOutcome {
            decoded,
            natural_width: out.natural_width,
            natural_height: out.natural_height,
            color_mode: out.color_mode,
            bit_depth: out.bit_depth,
            from_cache: out.from_cache,
            premultiplied: true,
            source_hash: out.source_hash,
            cache_path: out.path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::psd::testpsd::PsdBuilder;
    use crate::media::testdata;

    #[test]
    fn fast_format_skips_disk_webp_cache_and_scales_directly() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("photo.jpg");
        std::fs::write(&src, testdata::solid_jpeg(3000, 1500, [120, 180, 210])).unwrap();
        let cache = dir.path().join("cache");
        let router = Router::new(&cache);

        let out = router
            .decode_preview_direct(&src, None, 1280, None)
            .expect("JPEG 极速直出应成功");
        assert_eq!((out.decoded.width, out.decoded.height), (1280, 640));
        assert_eq!((out.natural_width, out.natural_height), (3000, 1500));
        assert!(!out.from_cache);
        assert!(out.premultiplied);
        assert!(
            !cache.join("previews").exists(),
            "快格式不应写入磁盘 previews WebP 缓存"
        );
    }

    #[test]
    fn slow_format_async_caches_and_hits_with_known_hash() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("design.psd");
        let psd_bytes = PsdBuilder::cmyk8(64, 48).solid(255).build();
        std::fs::write(&src, &psd_bytes).unwrap();
        let cache = dir.path().join("cache");
        let router = Router::new(&cache);

        let cold = router
            .decode_preview_direct(&src, None, 2560, None)
            .expect("CMYK PSD 首次直出应成功");
        assert!(!cold.from_cache);
        assert_eq!((cold.decoded.width, cold.decoded.height), (64, 48));
        assert!(!cold.source_hash.is_empty());

        for _ in 0..100 {
            if router
                .cache()
                .contains(CacheKind::Preview, &cold.source_hash)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            router
                .cache()
                .contains(CacheKind::Preview, &cold.source_hash),
            "慢格式应在后台异步落盘预览缓存"
        );

        let warm = router
            .decode_preview_direct(&src, Some(&cold.source_hash), 2560, None)
            .expect("已知哈希二次打开应命中磁盘缓存");
        assert!(warm.from_cache);
        assert_eq!((warm.decoded.width, warm.decoded.height), (64, 48));
    }

    #[test]
    fn cancelled_flag_aborts_preview_decode_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("sample.png");
        std::fs::write(&src, testdata::solid_png(64, 64, [20, 40, 60, 255])).unwrap();
        let router = Router::new(dir.path().join("cache"));

        let cancel = AtomicBool::new(true);
        let err = router
            .decode_preview_direct(&src, None, 2560, Some(&cancel))
            .expect_err("已取消的任务必须返回 Cancelled 错误");
        assert!(matches!(err, MiaoError::Cancelled(_)));
    }
}
