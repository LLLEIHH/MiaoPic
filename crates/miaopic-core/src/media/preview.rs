//! Lightbox 高清大图极速直出管线（快格式零缓存直出 + 慢格式已知哈希零读原图 + 后台异步落盘）。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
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
use super::router_hdr::check_cancelled_msg;
use super::thumb_policy::{ThumbTier, WebpThumbConfig};

const CANCEL_MSG: &str = "高清预览解码已取消";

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

fn async_cache_sender() -> &'static SyncSender<AsyncPreviewCacheJob> {
    static TX: OnceLock<SyncSender<AsyncPreviewCacheJob>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<AsyncPreviewCacheJob>(2);
        let _ = std::thread::Builder::new()
            .name("miaopic-preview-cache".into())
            .spawn(move || {
                const CFG: WebpThumbConfig = WebpThumbConfig {
                    quality: 84.0,
                    method: 1,
                    use_sharp_yuv: false,
                    alpha_quality: 90,
                };
                while let Ok(job) = rx.recv() {
                    if !job.cache.contains(CacheKind::Preview, &job.hash) {
                        let webp = resize::encode_webp_with_config(&job.image, CFG);
                        let _ = job.cache.write(CacheKind::Preview, &job.hash, &webp);
                    }
                }
            });
        tx
    })
}

fn is_fast_direct_format(fmt: ImageFormat) -> bool {
    matches!(
        fmt,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP | ImageFormat::Bmp | ImageFormat::Gif | ImageFormat::Ico | ImageFormat::Qoi
    )
}

fn is_likely_slow_ext(ext: &str) -> bool {
    !matches!(ext, "jpg" | "jpeg" | "jpe" | "jfif" | "png" | "apng" | "webp" | "bmp" | "gif" | "ico" | "qoi")
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

impl Router {
    /// Lightbox 专用高清预览直出解码（跳过快格式 WebP 编解码，支持已知哈希零原图读盘与中途取消）。
    pub fn decode_preview_direct(
        &self,
        source: &Path,
        known_file_hash: Option<&str>,
        requested_max_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectOutcome> {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let target_edge = if requested_max_edge == 0 { DEFAULT_PREVIEW_MAX_EDGE } else { requested_max_edge };
        let ext = format::lower_ext(source);
        let known_hash = known_file_hash.map(str::trim).filter(|h| h.len() >= 4);

        // 1) 慢格式已知哈希且磁盘缓存新鲜：零原图读取 + 零 BLAKE3
        if let Some(hash) = known_hash.filter(|_| is_likely_slow_ext(&ext)) {
            if let Some(hit) = self.try_read_cached_preview(hash, Some(source), target_edge, cancel)? {
                return Ok(hit);
            }
        }

        // 2) 先读 64B 魔数探针：PSD 与设计工程容器走 64KB 流式哈希 + 真流式解码
        let probe = decode::read_probe(source)?;
        if probe.is_empty() {
            return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
        }
        check_cancelled_msg(cancel, CANCEL_MSG)?;

        let fmt = match format::detect_format(source, &probe) {
            Ok(f) => f,
            Err(detect_err) => {
                if !ext.is_empty() && !super::l3_host::codecs_for_decode(&ext, 0).is_empty() {
                    let bytes = std::fs::read(source)?;
                    if !bytes.is_empty() {
                        let source_hash = content_hash(&bytes);
                        if let Some(hit) = self.try_read_cached_preview(&source_hash, None, target_edge, cancel)? {
                            return Ok(hit);
                        }
                        if let Some(Ok((decoded, nat_w, nat_h, icc))) =
                            super::l3_dispatch::try_decode_srgb8_with_icc(
                                ImageFormat::Png,
                                Some(&ext),
                                &bytes,
                                Some(target_edge),
                                hdr::ToneMapOperator::Auto,
                            )
                        {
                            return self.finalize_direct(
                                decoded,
                                nat_w,
                                nat_h,
                                "RGB".to_string(),
                                8,
                                icc,
                                target_edge,
                                true,
                                source_hash,
                                cancel,
                            );
                        }
                    }
                }
                return Err(detect_err);
            }
        };

        // 2b) PSD 真流式解码路径
        if fmt == ImageFormat::PsdRgb8 {
            let (source_hash, _, _) = content_hash_file(source, 0)?;
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            if let Some(hit) = self.try_read_cached_preview(&source_hash, None, target_edge, cancel)? {
                return Ok(hit);
            }
            let psd_out = super::psd::decode_file(source)?;
            return self.finalize_direct(
                psd_out.image,
                psd_out.info.width,
                psd_out.info.height,
                psd_out.info.color_mode.to_string(),
                psd_out.info.bit_depth as u8,
                None,
                target_edge,
                true,
                source_hash,
                cancel,
            );
        }

        // 2c) 商业设计工程容器（Sketch / Figma / Affinity / Blender / C4D / KRA / ORA）真流式直提内嵌预览
        if fmt == ImageFormat::DesignContainer {
            let (source_hash, _, _) = content_hash_file(source, 0)?;
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            if let Some(hit) = self.try_read_cached_preview(&source_hash, None, target_edge, cancel)? {
                return Ok(hit);
            }
            let (img, nat_w, nat_h) = super::container::decode_design_container_file(source)?;
            return self.finalize_direct(
                img, nat_w, nat_h, "RGB".to_string(), 8, None, target_edge, true, source_hash, cancel,
            );
        }

        let bytes = std::fs::read(source)?;
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", source.display())));
        }
        check_cancelled_msg(cancel, CANCEL_MSG)?;

        // 3) 快格式（JPEG / PNG / WebP / BMP / GIF）：0 BLAKE3、0 落盘、先缩放再 ICC 再预乘
        if is_fast_direct_format(fmt) {
            let (decoded, nat_w, nat_h, icc_opt) =
                decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(target_edge))?;
            drop(bytes);
            return self.finalize_direct(
                decoded,
                nat_w,
                nat_h,
                "RGB".to_string(),
                8,
                icc_opt,
                target_edge,
                false,
                known_hash.unwrap_or("").to_string(),
                cancel,
            );
        }

        // 4) 其他慢格式：先按内容哈希查磁盘预览缓存，未命中再解码并异步落盘
        let source_hash = content_hash(&bytes);
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        if let Some(hit) = self.try_read_cached_preview(&source_hash, None, target_edge, cancel)? {
            return Ok(hit);
        }

        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
        let (decoded, nat_w, nat_h, icc_opt) =
            decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(target_edge))?;
        let (color_mode, bit_depth, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
        drop(bytes);

        self.finalize_direct(decoded, nat_w, nat_h, color_mode, bit_depth, icc_opt, target_edge, true, source_hash, cancel)
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_direct(
        &self,
        decoded: DecodedImage,
        natural_width: u32,
        natural_height: u32,
        color_mode: String,
        bit_depth: u8,
        icc_opt: Option<Vec<u8>>,
        target_edge: u32,
        async_cache: bool,
        source_hash: String,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectOutcome> {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let mut decoded = resize::fit_and_resize(decoded, target_edge)?;
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        if let Some(icc) = icc_opt {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc);
        }

        let cache_path = if async_cache {
            if target_edge == DEFAULT_PREVIEW_MAX_EDGE {
                let _ = async_cache_sender().try_send(AsyncPreviewCacheJob {
                    cache: self.cache().clone(),
                    hash: source_hash.clone(),
                    image: decoded.clone(),
                });
            }
            self.cache().path_for(CacheKind::Preview, &source_hash).unwrap_or_default()
        } else {
            PathBuf::new()
        };
        resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

        Ok(PreviewDirectOutcome {
            decoded,
            natural_width,
            natural_height,
            color_mode,
            bit_depth,
            from_cache: false,
            premultiplied: true,
            source_hash,
            cache_path,
        })
    }

    fn try_read_cached_preview(
        &self,
        hash: &str,
        freshness_source: Option<&Path>,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Option<PreviewDirectOutcome>> {
        let Ok(cache_path) = self.cache().path_for(CacheKind::Preview, hash) else {
            return Ok(None);
        };
        if let Some(source) = freshness_source {
            let Some(cache_mtime) = file_mtime(&cache_path) else {
                return Ok(None);
            };
            if file_mtime(source).is_some_and(|src_mtime| src_mtime > cache_mtime) {
                return Ok(None);
            }
        }
        let Ok(webp_bytes) = std::fs::read(&cache_path) else {
            return Ok(None);
        };
        if webp_bytes.is_empty() {
            return Ok(None);
        }
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let Ok(decoded) = decode::decode_webp_fast(&webp_bytes) else {
            return Ok(None);
        };
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let (cw, ch) = (decoded.width, decoded.height);
        let mut decoded = resize::fit_and_resize(decoded, target_edge)?;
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
            cache_path,
        }))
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
