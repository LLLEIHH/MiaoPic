//! Lightbox 高清大图极速直出管线（快格式零缓存直出 + 慢格式已知哈希零读原图 + 后台异步落盘）。

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use parking_lot::{Condvar, Mutex};

use crate::error::{MiaoError, MiaoResult};

use super::cache::{content_hash, content_hash_file, CacheKind, CacheStore};
use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::hdr;
use super::mem_budget::{global_preview_budget, precheck_image_header_64k};
use super::resize::{self, DEFAULT_PREVIEW_MAX_EDGE};
use super::router::{color_meta, Router};
use super::router_hdr::check_cancelled_msg;
use super::thumb_policy::{ThumbTier, WebpThumbConfig};
use super::tile_codecs::{decode_png_scaled_streaming_file, PngStreamOutcome};

const CANCEL_MSG: &str = "高清预览解码已取消";
/// 大图 PNG 启用条带流式 Lanczos3 降采样的最小像素门槛（4 MP，兼顾小图速度与大图极低内存）。
const PNG_STREAM_MIN_PIXELS: u64 = 4_000_000;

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

/// 零拷贝共享像素版本的高清预览直出结果（通过 `Arc<[u8]>` 与后台 WebP 落盘线程零拷贝共享像素缓冲）。
#[derive(Debug, Clone)]
pub struct PreviewDirectSharedOutcome {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub has_alpha: bool,
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub from_cache: bool,
    pub premultiplied: bool,
    pub source_hash: String,
    pub cache_path: PathBuf,
}

/// FFI 零拷贝像素载荷：无后台异步落盘时保留可写 `Vec<u8>`，存在异步落盘共享时零拷贝移交只读 `Arc<[u8]>`。
#[derive(Debug)]
pub enum PreviewPixelPayload {
    Owned(Vec<u8>),
    Shared(Arc<[u8]>),
}

/// FFI 高清预览直出结果（消除慢格式后台缓存 26MB 克隆拷贝）。
#[derive(Debug)]
pub struct PreviewDirectFfiOutcome {
    pub width: u32,
    pub height: u32,
    pub pixels: PreviewPixelPayload,
    pub natural_width: u32,
    pub natural_height: u32,
    pub color_mode: String,
    pub bit_depth: u8,
    pub from_cache: bool,
    pub premultiplied: bool,
    pub source_hash: String,
    pub cache_path: PathBuf,
}

const ASYNC_PREVIEW_QUEUE_CAP: usize = 2;

struct AsyncPreviewCacheJob {
    cache: CacheStore,
    hash: String,
    width: u32,
    height: u32,
    /// 始终为直通 Alpha（straight RGBA8），杜绝 8-bit 预乘→解预乘量化带状失真。
    rgba: Arc<[u8]>,
}

struct AsyncPreviewQueue {
    queue: Mutex<VecDeque<AsyncPreviewCacheJob>>,
    cv: Condvar,
}

impl AsyncPreviewQueue {
    fn has_slot(&self) -> bool {
        self.queue.lock().len() < ASYNC_PREVIEW_QUEUE_CAP
    }

    fn try_push(&self, job: AsyncPreviewCacheJob) -> bool {
        let mut q = self.queue.lock();
        if q.len() >= ASYNC_PREVIEW_QUEUE_CAP {
            return false;
        }
        q.push_back(job);
        self.cv.notify_one();
        true
    }
}

fn async_cache_queue() -> &'static Arc<AsyncPreviewQueue> {
    static Q: OnceLock<Arc<AsyncPreviewQueue>> = OnceLock::new();
    Q.get_or_init(|| {
        let q = Arc::new(AsyncPreviewQueue {
            queue: Mutex::new(VecDeque::with_capacity(ASYNC_PREVIEW_QUEUE_CAP)),
            cv: Condvar::new(),
        });
        let worker_q = Arc::clone(&q);
        let _ = std::thread::Builder::new()
            .name("miaopic-preview-cache".into())
            .spawn(move || {
                const CFG: WebpThumbConfig = WebpThumbConfig {
                    quality: 84.0,
                    method: 1,
                    use_sharp_yuv: false,
                    alpha_quality: 90,
                };
                loop {
                    let job = {
                        let mut guard = worker_q.queue.lock();
                        while guard.is_empty() {
                            worker_q.cv.wait(&mut guard);
                        }
                        guard.pop_front()
                    };
                    let Some(job) = job else { continue };
                    if !job.cache.contains(CacheKind::Preview, &job.hash) {
                        let webp =
                            resize::encode_webp_rgba_with_config(&job.rgba, job.width, job.height, CFG);
                        let _ = job.cache.write(CacheKind::Preview, &job.hash, &webp);
                    }
                }
            });
        q
    })
}

fn touch_file_mtime(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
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

fn is_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\") || s.starts_with("//")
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
        self.decode_preview_direct_impl(source, known_file_hash, requested_max_edge, cancel, false)
            .map(DirectResult::into_owned)
    }

    /// 零拷贝 `Arc<[u8]>` 共享版本的高清预览直出（不透明图与后台 WebP 落盘线程彻底零拷贝共享 26MB 像素缓冲）。
    pub fn decode_preview_direct_shared(
        &self,
        source: &Path,
        known_file_hash: Option<&str>,
        requested_max_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectSharedOutcome> {
        self.decode_preview_direct_impl(source, known_file_hash, requested_max_edge, cancel, true)
            .map(DirectResult::into_shared)
    }

    /// 供 FFI 层使用的零拷贝预览直出：快格式直接移交可写 `Vec<u8>`，慢格式异步落盘时零拷贝共享 `Arc<[u8]>`。
    pub fn decode_preview_direct_ffi(
        &self,
        source: &Path,
        known_file_hash: Option<&str>,
        requested_max_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<PreviewDirectFfiOutcome> {
        self.decode_preview_direct_impl(source, known_file_hash, requested_max_edge, cancel, true)
            .map(DirectResult::into_ffi)
    }

    fn decode_preview_direct_impl(
        &self,
        source: &Path,
        known_file_hash: Option<&str>,
        requested_max_edge: u32,
        cancel: Option<&AtomicBool>,
        shared_arc: bool,
    ) -> MiaoResult<DirectResult> {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let target_edge = if requested_max_edge == 0 { DEFAULT_PREVIEW_MAX_EDGE } else { requested_max_edge };
        let ext = format::lower_ext(source);
        let known_hash = known_file_hash.map(str::trim).filter(|h| h.len() >= 4);

        // 1) 慢格式已知哈希且磁盘缓存新鲜：零原图读取 + 零 BLAKE3
        let mut reusable_known_hash = known_hash;
        if let Some(hash) = known_hash.filter(|_| is_likely_slow_ext(&ext)) {
            if let Some(hit) = self.try_read_cached_preview(hash, source, true, target_edge, cancel)? {
                return Ok(DirectResult::from_owned(hit, shared_arc));
            }
            // 若旧预览存在但源文件 mtime 更新过，说明 known_hash 可能陈旧，后续须重算真实 BLAKE3
            if let Ok(cp) = self.cache().path_for(CacheKind::Preview, hash) {
                if file_mtime(&cp).zip(file_mtime(source)).is_some_and(|(cm, sm)| sm > cm) {
                    reusable_known_hash = None;
                }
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
                if super::l3_host::has_decode_codec(&ext) {
                    let bytes = std::fs::read(source)?;
                    if !bytes.is_empty() {
                        let source_hash = reusable_known_hash
                            .map(str::to_owned)
                            .unwrap_or_else(|| content_hash(&bytes));
                        if reusable_known_hash.is_none() {
                            if let Some(hit) = self.try_read_cached_preview(&source_hash, source, false, target_edge, cancel)? {
                                return Ok(DirectResult::from_owned(hit, shared_arc));
                            }
                        }
                        if let Some((decoded, nat_w, nat_h, icc)) =
                            super::l3_dispatch::try_decode_unknown_ext_via_l3(
                                &ext,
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
                                shared_arc,
                                cancel,
                            );
                        }
                    }
                }
                return Err(detect_err);
            }
        };

        // 2a) 大尺寸非交错 SDR PNG：直接从文件条带流式 Lanczos3 降采样（零全文件 fs::read、零 450MB 全图缓冲、支持即时取消）
        if fmt == ImageFormat::Png {
            if let PngStreamOutcome::Decoded {
                image,
                natural_width,
                natural_height,
                icc,
            } = decode_png_scaled_streaming_file(
                source,
                target_edge,
                PNG_STREAM_MIN_PIXELS,
                cancel,
                CANCEL_MSG,
            )? {
                return self.finalize_direct(
                    image,
                    natural_width,
                    natural_height,
                    "RGB".to_string(),
                    8,
                    icc,
                    target_edge,
                    false,
                    known_hash.unwrap_or("").to_string(),
                    shared_arc,
                    cancel,
                );
            }
        }

        // 2b) PSD 真流式解码路径（直接按 target_edge 在通道平面域预降采样，避免 8K–16K PSD 全尺寸 CMYK/ICC 变换）
        if fmt == ImageFormat::PsdRgb8 {
            let source_hash = match reusable_known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            if reusable_known_hash.is_none() {
                if let Some(hit) = self.try_read_cached_preview(&source_hash, source, false, target_edge, cancel)? {
                    return Ok(DirectResult::from_owned(hit, shared_arc));
                }
            }
            let est_bytes = precheck_image_header_64k(source)
                .map(|p| p.estimated_decode_bytes)
                .unwrap_or(64 * 1024 * 1024);
            let _budget = global_preview_budget().acquire_cancellable(est_bytes, cancel, CANCEL_MSG)?;
            let psd_out = super::psd::decode_file_for_thumb(source, target_edge)?;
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
                shared_arc,
                cancel,
            );
        }

        // 2c) 商业设计工程容器（Sketch / Figma / Affinity / Blender / C4D / KRA / ORA）真流式直提内嵌预览
        if fmt == ImageFormat::DesignContainer {
            let source_hash = match reusable_known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            if reusable_known_hash.is_none() {
                if let Some(hit) = self.try_read_cached_preview(&source_hash, source, false, target_edge, cancel)? {
                    return Ok(DirectResult::from_owned(hit, shared_arc));
                }
            }
            let (img, nat_w, nat_h) = super::container::decode_design_container_file(source)?;
            return self.finalize_direct(
                img, nat_w, nat_h, "RGB".to_string(), 8, None, target_edge, true, source_hash, shared_arc, cancel,
            );
        }

        // 2d) 视频文件：真流式代表帧抽取（供对比模式、白板封面、剪贴板复制与灯箱首帧秒开占位复用）
        if fmt == ImageFormat::Video {
            let source_hash = match reusable_known_hash {
                Some(kh) => kh.to_string(),
                None => content_hash_file(source, 0)?.0,
            };
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            if reusable_known_hash.is_none() {
                if let Some(hit) = self.try_read_cached_preview(&source_hash, source, false, target_edge, cancel)? {
                    return Ok(DirectResult::from_owned(hit, shared_arc));
                }
            }
            let (img, probe) = super::video::extract_video_frame_rgba(source, -1, target_edge)?;
            let nat_w = if probe.width > 0 { probe.width } else { img.width };
            let nat_h = if probe.height > 0 { probe.height } else { img.height };
            let cm = if probe.is_hdr() { "HDR".to_string() } else { "RGB".to_string() };
            return self.finalize_direct(
                img, nat_w, nat_h, cm, probe.inferred_bit_depth(), None, target_edge, true, source_hash, shared_arc, cancel,
            );
        }

        // 预检文件头估算解码峰值并向交互预览预算申请配额（并发大图自动限流，快速切图 10ms 内中断）
        let est_bytes = precheck_image_header_64k(source)
            .map(|p| p.estimated_decode_bytes)
            .unwrap_or(32 * 1024 * 1024);
        let _budget = global_preview_budget().acquire_cancellable(est_bytes, cancel, CANCEL_MSG)?;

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
                shared_arc,
                cancel,
            );
        }

        // 4) 其他慢格式：先按内容哈希查磁盘预览缓存，未命中再解码并异步落盘
        let source_hash = reusable_known_hash
            .map(str::to_owned)
            .unwrap_or_else(|| content_hash(&bytes));
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        if reusable_known_hash.is_none() {
            if let Some(hit) = self.try_read_cached_preview(&source_hash, source, false, target_edge, cancel)? {
                return Ok(DirectResult::from_owned(hit, shared_arc));
            }
        }

        if matches!(fmt, ImageFormat::Pdf | ImageFormat::Ai) {
            let is_ai = fmt == ImageFormat::Ai;
            let shared_pdf = Arc::new(bytes);
            let res = match super::pdf_ai::decode_pdf_or_ai_scaled_arc(Arc::clone(&shared_pdf), Some(target_edge), is_ai) {
                Ok((img, nw, nh)) => Ok((img, nw, nh, None)),
                Err(l1_err) => {
                    if let Some(Ok(l3_res)) = super::l3_dispatch::try_decode_srgb8_with_icc(
                        if is_ai { "ai" } else { "pdf" },
                        &shared_pdf,
                        Some(target_edge),
                        hdr::ToneMapOperator::Auto,
                    ) {
                        Ok(l3_res)
                    } else {
                        Err(l1_err)
                    }
                }
            };
            let (decoded, nat_w, nat_h, icc_opt) = res?;
            drop(shared_pdf);
            return self.finalize_direct(
                decoded, nat_w, nat_h, "RGB".to_string(), 8, icc_opt, target_edge, true, source_hash, shared_arc, cancel,
            );
        }

        let hdr_meta = hdr::probe_hdr_metadata(fmt, &ext, &bytes);
        let (decoded, nat_w, nat_h, icc_opt) =
            decode::decode_raw_with_icc(fmt, &bytes, ThumbTier::Quality, Some(target_edge))?;
        let (color_mode, bit_depth, _, _) = color_meta(fmt, &bytes, hdr_meta.as_ref());
        drop(bytes);

        self.finalize_direct(
            decoded, nat_w, nat_h, color_mode, bit_depth, icc_opt, target_edge, true, source_hash, shared_arc, cancel,
        )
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
        shared_arc: bool,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<DirectResult> {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let mut decoded = resize::fit_and_resize(decoded, target_edge)?;
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        if let Some(icc) = icc_opt {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut decoded.rgba, &icc);
        }

        let cache_path = if async_cache {
            self.cache().path_for(CacheKind::Preview, &source_hash).unwrap_or_default()
        } else {
            PathBuf::new()
        };
        let want_async_write = async_cache
            && target_edge == DEFAULT_PREVIEW_MAX_EDGE
            && !source_hash.is_empty()
            && async_cache_queue().has_slot()
            && !self.cache().contains(CacheKind::Preview, &source_hash);

        if shared_arc && want_async_write && !decoded.has_alpha {
            // 不透明图（全部 A=255）直通与预乘逐字节一致，继续保持零拷贝 Arc<[u8]> 共享
            let (w, h, has_alpha) = (decoded.width, decoded.height, decoded.has_alpha);
            resize::premultiply_rgba_inplace(&mut decoded.rgba, w, h)?;
            let shared_rgba: Arc<[u8]> = Arc::from(decoded.rgba.into_boxed_slice());
            let _ = async_cache_queue().try_push(AsyncPreviewCacheJob {
                cache: self.cache().clone(),
                hash: source_hash.clone(),
                width: w,
                height: h,
                rgba: Arc::clone(&shared_rgba),
            });
            return Ok(DirectResult::Shared(PreviewDirectSharedOutcome {
                width: w,
                height: h,
                rgba: shared_rgba,
                has_alpha,
                natural_width,
                natural_height,
                color_mode,
                bit_depth,
                from_cache: false,
                premultiplied: true,
                source_hash,
                cache_path,
            }));
        }

        if want_async_write {
            // 含透明通道（或非共享路径）在预乘前投递直通 RGBA8 编码 WebP，避免 8-bit 预乘→解预乘量化色带
            let rgba_copy: Arc<[u8]> = Arc::from(decoded.rgba.clone().into_boxed_slice());
            let _ = async_cache_queue().try_push(AsyncPreviewCacheJob {
                cache: self.cache().clone(),
                hash: source_hash.clone(),
                width: decoded.width,
                height: decoded.height,
                rgba: rgba_copy,
            });
        }
        resize::premultiply_rgba_inplace(&mut decoded.rgba, decoded.width, decoded.height)?;

        Ok(DirectResult::Owned(PreviewDirectOutcome {
            decoded,
            natural_width,
            natural_height,
            color_mode,
            bit_depth,
            from_cache: false,
            premultiplied: true,
            source_hash,
            cache_path,
        }))
    }

    fn try_read_cached_preview(
        &self,
        hash: &str,
        source: &Path,
        check_freshness: bool,
        target_edge: u32,
        cancel: Option<&AtomicBool>,
    ) -> MiaoResult<Option<PreviewDirectOutcome>> {
        let Ok(cache_path) = self.cache().path_for(CacheKind::Preview, hash) else {
            return Ok(None);
        };
        let remote_source = is_network_path(source);
        if check_freshness {
            let Some(cache_mtime) = file_mtime(&cache_path) else {
                return Ok(None);
            };
            // UNC/SMB 远程源在已具备数据库内容哈希时免除同步远程 stat，消除每次切图网络 RTT
            if !remote_source && file_mtime(source).is_some_and(|src_mtime| src_mtime > cache_mtime) {
                return Ok(None);
            }
        }
        let Ok(webp_bytes) = std::fs::read(&cache_path) else {
            return Ok(None);
        };
        if webp_bytes.is_empty() {
            return Ok(None);
        }
        let header_dims = super::router::webp_dimensions(&webp_bytes);
        let need_exceed_check = header_dims.is_none_or(|(cw, ch)| target_edge > cw.max(ch));
        let nat_dims = if remote_source && !need_exceed_check {
            None
        } else {
            probe_source_natural_dims(source, need_exceed_check)
        };
        if let Some((cw, ch)) = header_dims {
            let cached_edge = cw.max(ch);
            if target_edge > cached_edge {
                let source_is_larger = match nat_dims {
                    Some((nw, nh)) => nw.max(nh) > cached_edge,
                    None => cached_edge >= DEFAULT_PREVIEW_MAX_EDGE,
                };
                if source_is_larger {
                    return Ok(None);
                }
            }
        }
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let scale_dims = header_dims.and_then(|(cw, ch)| {
            let max_c = cw.max(ch);
            if target_edge > 0 && max_c > target_edge && cw > 0 && ch > 0 {
                let sw = ((u64::from(cw) * u64::from(target_edge) + u64::from(max_c) / 2)
                    / u64::from(max_c))
                .max(1) as u32;
                let sh = ((u64::from(ch) * u64::from(target_edge) + u64::from(max_c) / 2)
                    / u64::from(max_c))
                .max(1) as u32;
                Some((sw, sh))
            } else {
                None
            }
        });

        let (cw, ch, decoded) = match decode::decode_webp_premul_scaled(&webp_bytes, scale_dims) {
            Ok(Some((orig_w, orig_h, img))) => (orig_w, orig_h, img),
            _ => {
                let Ok(raw_dec) = decode::decode_webp_fast(&webp_bytes) else {
                    return Ok(None);
                };
                check_cancelled_msg(cancel, CANCEL_MSG)?;
                let (rw, rh) = (raw_dec.width, raw_dec.height);
                let mut scaled = resize::fit_and_resize(raw_dec, target_edge)?;
                resize::premultiply_rgba_inplace(&mut scaled.rgba, scaled.width, scaled.height)?;
                (rw, rh, scaled)
            }
        };
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let cached_edge = cw.max(ch);
        if target_edge > cached_edge {
            let source_is_larger = match nat_dims {
                Some((nw, nh)) => nw.max(nh) > cached_edge,
                None => cached_edge >= DEFAULT_PREVIEW_MAX_EDGE,
            };
            if source_is_larger {
                return Ok(None);
            }
        }
        let (natural_width, natural_height) = nat_dims.unwrap_or((cw, ch));
        touch_file_mtime(&cache_path);

        Ok(Some(PreviewDirectOutcome {
            decoded,
            natural_width,
            natural_height,
            color_mode: "RGB".to_string(),
            bit_depth: 8,
            from_cache: true,
            premultiplied: true,
            source_hash: hash.to_string(),
            cache_path,
        }))
    }
}

enum DirectResult {
    Owned(PreviewDirectOutcome),
    Shared(PreviewDirectSharedOutcome),
}

impl DirectResult {
    fn from_owned(out: PreviewDirectOutcome, _shared_arc: bool) -> Self {
        Self::Owned(out)
    }

    fn into_owned(self) -> PreviewDirectOutcome {
        match self {
            Self::Owned(o) => o,
            Self::Shared(s) => PreviewDirectOutcome {
                decoded: DecodedImage {
                    width: s.width,
                    height: s.height,
                    rgba: s.rgba.to_vec(),
                    has_alpha: s.has_alpha,
                },
                natural_width: s.natural_width,
                natural_height: s.natural_height,
                color_mode: s.color_mode,
                bit_depth: s.bit_depth,
                from_cache: s.from_cache,
                premultiplied: s.premultiplied,
                source_hash: s.source_hash,
                cache_path: s.cache_path,
            },
        }
    }

    fn into_shared(self) -> PreviewDirectSharedOutcome {
        match self {
            Self::Shared(s) => s,
            Self::Owned(o) => PreviewDirectSharedOutcome {
                width: o.decoded.width,
                height: o.decoded.height,
                rgba: Arc::from(o.decoded.rgba.into_boxed_slice()),
                has_alpha: o.decoded.has_alpha,
                natural_width: o.natural_width,
                natural_height: o.natural_height,
                color_mode: o.color_mode,
                bit_depth: o.bit_depth,
                from_cache: o.from_cache,
                premultiplied: o.premultiplied,
                source_hash: o.source_hash,
                cache_path: o.cache_path,
            },
        }
    }

    fn into_ffi(self) -> PreviewDirectFfiOutcome {
        match self {
            Self::Owned(o) => PreviewDirectFfiOutcome {
                width: o.decoded.width,
                height: o.decoded.height,
                pixels: PreviewPixelPayload::Owned(o.decoded.rgba),
                natural_width: o.natural_width,
                natural_height: o.natural_height,
                color_mode: o.color_mode,
                bit_depth: o.bit_depth,
                from_cache: o.from_cache,
                premultiplied: o.premultiplied,
                source_hash: o.source_hash,
                cache_path: o.cache_path,
            },
            Self::Shared(s) => PreviewDirectFfiOutcome {
                width: s.width,
                height: s.height,
                pixels: PreviewPixelPayload::Shared(s.rgba),
                natural_width: s.natural_width,
                natural_height: s.natural_height,
                color_mode: s.color_mode,
                bit_depth: s.bit_depth,
                from_cache: s.from_cache,
                premultiplied: s.premultiplied,
                source_hash: s.source_hash,
                cache_path: s.cache_path,
            },
        }
    }
}

/// 零解码探测源文件真实自然宽高（避免预览缓存命中时将降采样缩略图尺寸误报为 `natural_width/height`；
/// 温缓存常规 2560px 命中 PDF/AI 时跳过最高 16 MB 全文件读取与 `hayro` 解析）。
fn probe_source_natural_dims(source: &Path, allow_heavy_pdf_probe: bool) -> Option<(u32, u32)> {
    let probe = decode::read_probe(source).ok()?;
    if probe.is_empty() {
        return None;
    }
    let fmt = format::detect_format(source, &probe).ok()?;
    match fmt {
        ImageFormat::PsdRgb8 => {
            if probe.len() >= 22 && &probe[0..4] == b"8BPS" {
                let h = u32::from_be_bytes([probe[14], probe[15], probe[16], probe[17]]);
                let w = u32::from_be_bytes([probe[18], probe[19], probe[20], probe[21]]);
                if w > 0 && h > 0 {
                    return Some((w, h));
                }
            }
            let f = File::open(source).ok()?;
            let m = super::psd::header::scan(&mut BufReader::with_capacity(16 * 1024, f)).ok()?;
            Some((m.width, m.height))
        }
        ImageFormat::Tiff => {
            let f = File::open(source).ok()?;
            let mut dec = tiff::decoder::Decoder::new(BufReader::new(f)).ok()?;
            let (rw, rh) = dec.dimensions().ok()?;
            let orient = dec
                .find_tag_unsigned::<u16>(tiff::tags::Tag::Orientation)
                .ok()
                .flatten()
                .filter(|o| (1..=8).contains(o))
                .unwrap_or(1);
            Some(if matches!(orient, 5..=8) { (rh, rw) } else { (rw, rh) })
        }
        ImageFormat::Avif | ImageFormat::Heif | ImageFormat::Jxl | ImageFormat::Dds | ImageFormat::Tga => {
            let mut f = File::open(source).ok()?;
            let mut head = Vec::with_capacity(64 * 1024);
            (&mut f).take(256 * 1024).read_to_end(&mut head).ok()?;
            decode::probe_fast_dimensions(fmt, &head)
        }
        ImageFormat::Pdf | ImageFormat::Ai => {
            if !allow_heavy_pdf_probe {
                return None;
            }
            let len = std::fs::metadata(source).ok()?.len();
            if len > 16 * 1024 * 1024 {
                return None;
            }
            let bytes = std::fs::read(source).ok()?;
            super::pdf_ai::probe_pdf_dimensions_owned(bytes)
        }
        _ => None,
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

    #[test]
    fn shared_arc_preview_populates_disk_cache_without_extra_copy() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("shared.psd");
        let psd_bytes = PsdBuilder::cmyk8(80, 60).solid(180).build();
        std::fs::write(&src, &psd_bytes).unwrap();
        let cache = dir.path().join("cache");
        let router = Router::new(&cache);

        let out = router
            .decode_preview_direct_shared(&src, None, 2560, None)
            .expect("Arc 共享直出应成功");
        assert_eq!((out.width, out.height), (80, 60));
        assert_eq!(out.rgba.len(), 80 * 60 * 4);
        assert!(out.premultiplied);
        for _ in 0..100 {
            if router.cache().contains(CacheKind::Preview, &out.source_hash) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(router.cache().contains(CacheKind::Preview, &out.source_hash));
    }

    #[test]
    fn streaming_png_downscale_matches_color_alpha_and_blake3_hash() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("gradient_alpha.png");
        let (w, h) = (320u32, 240u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                // 左半纯透明红脏数据 + 右半不透明蓝，验证预乘缩放无暗/红边渗色
                if x < w / 2 {
                    rgba[o] = 255;
                    rgba[o + 1] = 0;
                    rgba[o + 2] = 0;
                    rgba[o + 3] = 0;
                } else {
                    rgba[o] = 40;
                    rgba[o + 1] = 160;
                    rgba[o + 2] = 220;
                    rgba[o + 3] = 255;
                }
            }
        }
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
        }
        std::fs::write(&src, &png_bytes).unwrap();
        let expected_hash = content_hash(&png_bytes);

        let (img, nw, nh, icc, got_hash) =
            super::super::tile_codecs::decode_png_scaled_streaming_file_with_hash(
                &src,
                160,
                1_000,
                None,
                CANCEL_MSG,
            )
            .expect("流式 PNG 降采样应成功")
            .expect("应走流式降采样快路径");

        assert_eq!((nw, nh), (w, h));
        assert_eq!((img.width, img.height), (160, 120));
        assert!(icc.is_none());
        assert_eq!(got_hash, expected_hash, "流式 BLAKE3 哈希必须与整文件哈希严格一致");

        // 左侧透明区域应严格保持全透明
        let left_o = (60 * 160 + 20) * 4;
        assert_eq!(img.rgba[left_o + 3], 0);
        // 右侧纯色区域色彩精准
        let right_o = (60 * 160 + 130) * 4;
        assert!((i16::from(img.rgba[right_o]) - 40).abs() <= 2);
        assert!((i16::from(img.rgba[right_o + 1]) - 160).abs() <= 2);
        assert!((i16::from(img.rgba[right_o + 2]) - 220).abs() <= 2);
        assert_eq!(img.rgba[right_o + 3], 255);
        // 交界处半透明像素绝不能渗入左侧透明区的脏红 (R > 80)
        for dx in 76..84 {
            let edge_o = (60 * 160 + dx) * 4;
            if img.rgba[edge_o + 3] > 0 {
                assert!(
                    img.rgba[edge_o] <= 60,
                    "交界像素 dx={dx} 不应渗入透明区脏红：rgba={:?}",
                    &img.rgba[edge_o..edge_o + 4]
                );
            }
        }
    }
}
