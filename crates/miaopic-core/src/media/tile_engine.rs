//! 超大图（单边 `> 8192 px` 或 `> 64MP`）鸟瞰底图 + `2048×2048` 视口虚拟瓦片调度引擎。
//!
//! - 探测尺寸超限时先生成 1 张 `<= 2048 px` 鸟瞰底图，再按 `2048×2048` 网格按需裁剪解码可视区瓦片；
//! - 超出 256 MB 会话预算的巨型 PNG 走零全图内存逐行流式切片；
//! - 预算内的大图（如 `1920×32000` 电商长图）装入单槽会话缓存，后续所有瓦片 `< 1 ms` 命中。

use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use serde::Serialize;
use tiff::decoder::Decoder as TiffDecoder;

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, DecodedImage};
use super::format::{self, ImageFormat};
use super::mem_budget::global_preview_budget;
use super::psd;
use super::resize;
use super::router_hdr::check_cancelled_msg;
use super::tile_codecs::{
    box_downsample_interleaved, decode_jpeg_large_raw, decode_png_full_for_session,
    decode_png_overview_streaming, decode_png_tile_streaming, decode_tiff_large_raw,
    decode_webp_large_raw,
};

pub const TILE_TRIGGER_EDGE: u32 = 8_192;
pub const TILE_TRIGGER_PIXELS: u64 = 64_000_000;
pub const DEFAULT_TILE_SIZE: u32 = 2_048;
pub const DEFAULT_OVERVIEW_MAX_EDGE: u32 = 2_048;
pub const MAX_TILE_SOURCE_DIM: u32 = 65_536;
pub const MAX_TILE_SOURCE_PIXELS: u64 = 400_000_000;
pub(crate) const SESSION_CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;
const CANCEL_MSG: &str = "虚拟瓦片解码已取消";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TileSourceInfo {
    pub width: u32,
    pub height: u32,
    pub needs_tiling: bool,
    pub tile_size: u32,
    pub cols: u32,
    pub rows: u32,
}

#[derive(Debug, Clone)]
pub struct DecodedTile {
    pub image: DecodedImage,
    pub natural_width: u32,
    pub natural_height: u32,
    pub premultiplied: bool,
}

struct CachedTileSession {
    path: PathBuf,
    mtime_ns: i128,
    file_len: u64,
    width: u32,
    height: u32,
    channels: usize,
    pixels: Vec<u8>,
    icc: Option<Vec<u8>>,
}

fn tile_session_cache() -> &'static Mutex<Option<Arc<CachedTileSession>>> {
    static CACHE: OnceLock<Mutex<Option<Arc<CachedTileSession>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn tile_session_load_lock() -> &'static Mutex<()> {
    static LOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOAD_LOCK.get_or_init(|| Mutex::new(()))
}

/// 释放虚拟瓦片单槽源图会话缓存（关闭 Lightbox 或切换图片时调用）。
pub fn clear_tile_session_cache() {
    *tile_session_cache().lock() = None;
}

/// 判断给定自然宽高是否应进入虚拟瓦片管线（单边 `> 8192 px` 或总像素 `> 64MP`）。
#[inline]
pub fn needs_virtual_tiling(width: u32, height: u32) -> bool {
    width > TILE_TRIGGER_EDGE
        || height > TILE_TRIGGER_EDGE
        || u64::from(width) * u64::from(height) > TILE_TRIGGER_PIXELS
}

/// 校验超大图尺寸是否落在虚拟瓦片安全上限内（`<= 65536 px` 且 `<= 400MP`）。
pub fn validate_tile_source_dims(w: u32, h: u32, label: &str) -> MiaoResult<u64> {
    if w == 0 || h == 0 {
        return Err(MiaoError::DecodeFailed(format!("{label} 尺寸非法：{w}×{h}")));
    }
    if w > MAX_TILE_SOURCE_DIM || h > MAX_TILE_SOURCE_DIM {
        return Err(MiaoError::DecodeFailed(format!(
            "{label} 边长超过虚拟瓦片上限：{w}×{h}（上限 {MAX_TILE_SOURCE_DIM}）"
        )));
    }
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_TILE_SOURCE_PIXELS {
        return Err(MiaoError::DecodeFailed(format!(
            "{label} 总像素超过虚拟瓦片上限：{w}×{h} = {pixels}（上限 {MAX_TILE_SOURCE_PIXELS}）"
        )));
    }
    Ok(pixels)
}

/// 零解码头部探测虚拟瓦片网格元信息。
pub fn probe_tile_info(path: &Path) -> MiaoResult<TileSourceInfo> {
    let (w, h, _) = probe_file_dimensions(path)?;
    validate_tile_source_dims(w, h, "超大图探测")?;
    let ts = DEFAULT_TILE_SIZE;
    Ok(TileSourceInfo {
        width: w,
        height: h,
        needs_tiling: needs_virtual_tiling(w, h),
        tile_size: ts,
        cols: w.div_ceil(ts),
        rows: h.div_ceil(ts),
    })
}

/// 供 `decode.rs` 复用的超大图内存字节流鸟瞰降采样（流式 PNG 零全图分配）。
pub fn decode_oversized_overview_bytes(
    fmt: ImageFormat,
    bytes: &[u8],
    max_edge: u32,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let target = if max_edge == 0 { DEFAULT_OVERVIEW_MAX_EDGE } else { max_edge };
    match fmt {
        ImageFormat::Png => decode_png_overview_streaming(Cursor::new(bytes), target, None),
        ImageFormat::Jpeg => {
            let (raw, nw, nh, ch, icc) = decode_jpeg_large_raw(bytes, None)?;
            Ok((box_downsample_interleaved(&raw, nw, nh, ch, target)?, nw, nh, icc))
        }
        ImageFormat::Tiff => {
            let (raw, nw, nh, ch, icc) = decode_tiff_large_raw(bytes, None)?;
            Ok((box_downsample_interleaved(&raw, nw, nh, ch, target)?, nw, nh, icc))
        }
        ImageFormat::WebP => {
            let (raw, nw, nh, ch, icc) = decode_webp_large_raw(bytes, None)?;
            Ok((box_downsample_interleaved(&raw, nw, nh, ch, target)?, nw, nh, icc))
        }
        _ => Err(MiaoError::DecodeFailed(format!("格式 .{} 暂不支持超限虚拟瓦片降采样", fmt.ext()))),
    }
}

/// 为 Lightbox 虚拟瓦片视图解码鸟瞰底图（默认 `<= 2048 px`，已做 ICC 与 Alpha 预乘）。
pub fn decode_overview_file(
    path: &Path,
    max_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<DecodedTile> {
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let target = if max_edge == 0 { DEFAULT_OVERVIEW_MAX_EDGE } else { max_edge.min(4096) };
    let (nw, nh, fmt) = probe_file_dimensions(path)?;
    validate_tile_source_dims(nw, nh, "鸟瞰底图")?;

    let (mtime_ns, file_len) = file_stamp(path)?;
    {
        let guard = tile_session_cache().lock();
        if let Some(hit) =
            guard.as_ref().filter(|s| s.path == path && s.mtime_ns == mtime_ns && s.file_len == file_len)
        {
            let mut img = box_downsample_interleaved(&hit.pixels, hit.width, hit.height, hit.channels, target)?;
            if let Some(ref icc) = hit.icc {
                decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, icc);
            }
            resize::premultiply_rgba_inplace(&mut img.rgba, img.width, img.height)?;
            return Ok(DecodedTile {
                image: img,
                natural_width: hit.width,
                natural_height: hit.height,
                premultiplied: true,
            });
        }
    }

    let (mut img, out_nw, out_nh, icc) = if fmt == ImageFormat::Png {
        let f = File::open(path)?;
        decode_png_overview_streaming(BufReader::with_capacity(64 * 1024, f), target, cancel)?
    } else if fmt == ImageFormat::PsdRgb8 {
        let p = psd::decode_file_for_thumb(path, target)?;
        (p.image, p.info.width, p.info.height, None)
    } else {
        let est_bytes = (nw as usize)
            .saturating_mul(nh as usize)
            .saturating_mul(4)
            .max(16 * 1024 * 1024);
        let _budget = global_preview_budget().acquire_cancellable(est_bytes, cancel, CANCEL_MSG)?;
        let bytes = fs::read(path)?;
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let (raw, rnw, rnh, ch, ricc) = match fmt {
            ImageFormat::Jpeg => decode_jpeg_large_raw(&bytes, cancel)?,
            ImageFormat::Tiff => decode_tiff_large_raw(&bytes, cancel)?,
            ImageFormat::WebP => decode_webp_large_raw(&bytes, cancel)?,
            _ => {
                return Err(MiaoError::DecodeFailed(format!(
                    "格式 .{} 暂不支持超限虚拟瓦片降采样",
                    fmt.ext()
                )));
            }
        };
        drop(bytes);
        let down = box_downsample_interleaved(&raw, rnw, rnh, ch, target)?;
        // 预算内的非流式大图顺手装入单槽会话缓存，后续视口瓦片裁剪 < 1 ms 命中，彻底避免二次全图解码
        if raw.len() <= SESSION_CACHE_MAX_BYTES {
            *tile_session_cache().lock() = Some(Arc::new(CachedTileSession {
                path: path.to_path_buf(),
                mtime_ns,
                file_len,
                width: rnw,
                height: rnh,
                channels: ch,
                pixels: raw,
                icc: ricc.clone(),
            }));
        }
        (down, rnw, rnh, ricc)
    };

    check_cancelled_msg(cancel, CANCEL_MSG)?;
    if let Some(icc_bytes) = icc {
        decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
    }
    resize::premultiply_rgba_inplace(&mut img.rgba, img.width, img.height)?;
    Ok(DecodedTile { image: img, natural_width: out_nw, natural_height: out_nh, premultiplied: true })
}

/// 解码指定网格坐标 `(tile_x, tile_y)` 对应的 `tile_size × tile_size` 视口瓦片（已做 ICC 与 Alpha 预乘）。
pub fn decode_tile_file(
    path: &Path,
    tile_x: u32,
    tile_y: u32,
    tile_size: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<DecodedTile> {
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let ts = if tile_size == 0 { DEFAULT_TILE_SIZE } else { tile_size.clamp(256, 4096) };
    let (mtime_ns, file_len) = file_stamp(path)?;

    // 先无锁克隆 Arc<CachedTileSession> 命中，避免持锁裁剪阻塞并行瓦片请求
    if let Some(hit) = {
        let guard = tile_session_cache().lock();
        guard
            .as_ref()
            .filter(|s| s.path == path && s.mtime_ns == mtime_ns && s.file_len == file_len)
            .cloned()
    } {
        return crop_session_tile(&hit, tile_x, tile_y, ts);
    }

    let (nw, nh, fmt) = probe_file_dimensions(path)?;
    validate_tile_source_dims(nw, nh, "虚拟瓦片")?;
    let x0 = tile_x.checked_mul(ts).ok_or_else(|| MiaoError::InvalidArgs("瓦片 X 坐标溢出".into()))?;
    let y0 = tile_y.checked_mul(ts).ok_or_else(|| MiaoError::InvalidArgs("瓦片 Y 坐标溢出".into()))?;
    if x0 >= nw || y0 >= nh {
        return Err(MiaoError::InvalidArgs(format!("瓦片坐标越界：({tile_x},{tile_y}) 超出 {nw}×{nh}")));
    }

    let est_rgba = (nw as usize).saturating_mul(nh as usize).saturating_mul(4);
    if fmt == ImageFormat::Png && est_rgba > SESSION_CACHE_MAX_BYTES {
        let f = File::open(path)?;
        let (mut img, icc) = decode_png_tile_streaming(
            BufReader::with_capacity(64 * 1024, f),
            x0,
            y0,
            ts.min(nw - x0),
            ts.min(nh - y0),
            cancel,
        )?;
        if let Some(icc_bytes) = icc {
            decode::apply_rgb_icc_to_srgb_rgba8(&mut img.rgba, &icc_bytes);
        }
        resize::premultiply_rgba_inplace(&mut img.rgba, img.width, img.height)?;
        return Ok(DecodedTile { image: img, natural_width: nw, natural_height: nh, premultiplied: true });
    }
    let est_min = (nw as usize).saturating_mul(nh as usize).saturating_mul(3);
    if est_min > SESSION_CACHE_MAX_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "格式 .{} 超大图（{nw}×{nh}）缓冲超出会话预算上限（{} MiB）",
            fmt.ext(),
            SESSION_CACHE_MAX_BYTES / (1024 * 1024)
        )));
    }

    // 单飞串行加载会话：防止 8 路并发瓦片同时整图解码 100MP 原图引发内存尖刺
    let session = {
        let _load_guard = tile_session_load_lock().lock();
        if let Some(hit) = {
            let guard = tile_session_cache().lock();
            guard
                .as_ref()
                .filter(|s| s.path == path && s.mtime_ns == mtime_ns && s.file_len == file_len)
                .cloned()
        } {
            hit
        } else {
            check_cancelled_msg(cancel, CANCEL_MSG)?;
            let _budget = global_preview_budget().acquire_cancellable(est_min, cancel, CANCEL_MSG)?;
            let loaded = Arc::new(load_tile_session(path, fmt, mtime_ns, file_len, cancel)?);
            *tile_session_cache().lock() = Some(Arc::clone(&loaded));
            loaded
        }
    };
    crop_session_tile(&session, tile_x, tile_y, ts)
}

fn crop_session_tile(s: &CachedTileSession, tile_x: u32, tile_y: u32, ts: u32) -> MiaoResult<DecodedTile> {
    let x0 = tile_x.checked_mul(ts).ok_or_else(|| MiaoError::InvalidArgs("瓦片 X 坐标溢出".into()))?;
    let y0 = tile_y.checked_mul(ts).ok_or_else(|| MiaoError::InvalidArgs("瓦片 Y 坐标溢出".into()))?;
    if x0 >= s.width || y0 >= s.height {
        return Err(MiaoError::InvalidArgs(format!("瓦片坐标越界：({tile_x},{tile_y})")));
    }
    let (tw, th) = (ts.min(s.width - x0), ts.min(s.height - y0));
    let mut rgba = vec![0u8; (tw as usize) * (th as usize) * 4];
    let stride = (s.width as usize) * s.channels;

    for row in 0..(th as usize) {
        let src_off = ((y0 as usize) + row) * stride + (x0 as usize) * s.channels;
        let dst_row = &mut rgba[row * (tw as usize) * 4..(row + 1) * (tw as usize) * 4];
        if s.channels == 4 {
            dst_row.copy_from_slice(&s.pixels[src_off..src_off + (tw as usize) * 4]);
        } else {
            let src_slice = &s.pixels[src_off..src_off + (tw as usize) * 3];
            for (d, p) in dst_row.chunks_exact_mut(4).zip(src_slice.chunks_exact(3)) {
                d[0] = p[0];
                d[1] = p[1];
                d[2] = p[2];
                d[3] = 255;
            }
        }
    }
    if let Some(ref icc) = s.icc {
        decode::apply_rgb_icc_to_srgb_rgba8(&mut rgba, icc);
    }
    resize::premultiply_rgba_inplace(&mut rgba, tw, th)?;
    let image = DecodedImage::new_with_alpha(tw, th, rgba, s.channels == 4)?;
    Ok(DecodedTile { image, natural_width: s.width, natural_height: s.height, premultiplied: true })
}

fn load_tile_session(
    path: &Path,
    fmt: ImageFormat,
    mtime_ns: i128,
    file_len: u64,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<CachedTileSession> {
    let (pixels, w, h, ch, icc) = match fmt {
        ImageFormat::Png => {
            let f = File::open(path)?;
            decode_png_full_for_session(BufReader::with_capacity(64 * 1024, f), cancel)?
        }
        ImageFormat::Jpeg => decode_jpeg_large_raw(&fs::read(path)?, cancel)?,
        ImageFormat::Tiff => decode_tiff_large_raw(&fs::read(path)?, cancel)?,
        ImageFormat::WebP => decode_webp_large_raw(&fs::read(path)?, cancel)?,
        ImageFormat::PsdRgb8 => {
            let decoded = psd::decode_file(path)?.image;
            (decoded.rgba, decoded.width, decoded.height, 4, None)
        }
        _ => {
            let decoded = decode::decode(fmt, &fs::read(path)?)?;
            (decoded.rgba, decoded.width, decoded.height, 4, None)
        }
    };
    Ok(CachedTileSession {
        path: path.to_path_buf(),
        mtime_ns,
        file_len,
        width: w,
        height: h,
        channels: ch,
        pixels,
        icc,
    })
}

fn file_stamp(path: &Path) -> MiaoResult<(i128, u64)> {
    let meta = fs::metadata(path)?;
    if meta.len() == 0 {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", path.display())));
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    Ok((mtime_ns, meta.len()))
}

fn probe_file_dimensions(path: &Path) -> MiaoResult<(u32, u32, ImageFormat)> {
    let probe = decode::read_probe(path)?;
    if probe.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", path.display())));
    }
    let fmt = format::detect_format(path, &probe)?;
    let (w, h) = match fmt {
        ImageFormat::Png => {
            let mut f = File::open(path)?;
            let mut reader_buf = BufReader::with_capacity(32 * 1024, &mut f);
            let r = png::Decoder::new(&mut reader_buf)
                .read_info()
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 头部解析失败: {e}")))?;
            let (rw, rh) = (r.info().width, r.info().height);
            let pre_exif = r
                .info()
                .exif_metadata
                .as_deref()
                .and_then(decode::parse_tiff_orientation)
                .filter(|o| (1..=8).contains(o));
            drop(r);
            drop(reader_buf);
            let orient = pre_exif
                .or_else(|| super::tile_codecs::probe_png_exif_orientation_stream(&mut f))
                .unwrap_or(1);
            if matches!(orient, 5..=8) { (rh, rw) } else { (rw, rh) }
        }
        ImageFormat::Jpeg => probe_jpeg_dimensions_stream(path)?,
        ImageFormat::WebP => {
            let mut f = File::open(path)?;
            let mut head = vec![0u8; 64 * 1024];
            let n = f.read(&mut head)?;
            head.truncate(n);
            let (rw, rh) = super::router::webp_dimensions(&head)
                .ok_or_else(|| MiaoError::DecodeFailed("WebP 尺寸探测失败".into()))?;
            let orient = probe_webp_exif_orientation_stream(&mut f).unwrap_or(1);
            if matches!(orient, 5..=8) { (rh, rw) } else { (rw, rh) }
        }
        ImageFormat::Tiff => {
            let f = File::open(path)?;
            let mut dec = TiffDecoder::new(BufReader::new(f))
                .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 头部解析失败: {e}")))?;
            let (rw, rh) = dec.dimensions().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
            let orient = dec
                .find_tag_unsigned::<u16>(tiff::tags::Tag::Orientation)
                .ok()
                .flatten()
                .filter(|o| (1..=8).contains(o))
                .unwrap_or(1);
            if matches!(orient, 5..=8) { (rh, rw) } else { (rw, rh) }
        }
        ImageFormat::PsdRgb8 => {
            let f = File::open(path)?;
            let m = psd::header::scan(&mut BufReader::new(f))?;
            (m.width, m.height)
        }
        _ => {
            let mut f = File::open(path)?;
            let mut head = Vec::with_capacity(64 * 1024);
            (&mut f).take(256 * 1024).read_to_end(&mut head)?;
            if let Some(dims) = decode::probe_fast_dimensions(fmt, &head) {
                dims
            } else {
                let bytes = fs::read(path)?;
                decode::probe_fast_dimensions(fmt, &bytes)
                    .ok_or_else(|| MiaoError::DecodeFailed("无法探测图像尺寸".into()))?
            }
        }
    };
    Ok((w, h, fmt))
}

/// 零全量读盘流式探测 JPEG 尺寸与 EXIF Orientation（先读 64 KB 头部快路径，大 APP 段时逐段 `seek` 跳过）。
fn probe_jpeg_dimensions_stream(path: &Path) -> MiaoResult<(u32, u32)> {
    let mut f = File::open(path)?;
    let mut head = Vec::with_capacity(64 * 1024);
    (&mut f).take(64 * 1024).read_to_end(&mut head)?;
    let scan = decode::scan_jpeg_headers_once(&head);
    let reached_sos_in_head = head.len() < 64 * 1024
        || decode::for_each_jpeg_marker(&head, |_| std::ops::ControlFlow::Continue(())).is_some();
    if scan.width > 0 && scan.height > 0 && reached_sos_in_head {
        return Ok(if matches!(scan.exif_orientation, 5..=8) {
            (scan.height, scan.width)
        } else {
            (scan.width, scan.height)
        });
    }

    // 超大 APP/XMP/ICC 头部超出 64 KB：按标记段流式 seek 同时定位 SOF 与 APP1 EXIF（含位于 SOF 之后的 APP1 EXIF）
    f.seek(SeekFrom::Start(0))?;
    let mut soi = [0u8; 2];
    f.read_exact(&mut soi)
        .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 头部读取失败: {e}")))?;
    if soi != [0xFF, 0xD8] {
        return Err(MiaoError::DecodeFailed("JPEG 缺少 SOI 标记".into()));
    }

    let mut exif_orient: Option<u16> = None;
    let mut dims: Option<(u32, u32)> = (scan.width > 0 && scan.height > 0)
        .then_some((scan.width, scan.height));
    let mut b = [0u8; 1];
    for _ in 0..512 {
        loop {
            if f.read(&mut b)? == 0 {
                break;
            }
            if b[0] == 0xFF {
                break;
            }
        }
        let mut marker = 0xFFu8;
        while marker == 0xFF {
            if f.read(&mut b)? == 0 {
                break;
            }
            marker = b[0];
        }
        if marker == 0xFF || marker == 0xDA || marker == 0xD9 {
            break;
        }
        if matches!(marker, 0x01 | 0xD0..=0xD8) {
            continue;
        }
        let mut len_buf = [0u8; 2];
        if f.read_exact(&mut len_buf).is_err() {
            break;
        }
        let seg_len = u16::from_be_bytes(len_buf) as usize;
        if seg_len < 2 {
            break;
        }
        let payload_len = seg_len - 2;
        let is_sof = matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof && dims.is_none() && payload_len >= 5 {
            let mut sof = [0u8; 5];
            f.read_exact(&mut sof)
                .map_err(|e| MiaoError::DecodeFailed(format!("JPEG SOF 读取失败: {e}")))?;
            let rh = u32::from(u16::from_be_bytes([sof[1], sof[2]]));
            let rw = u32::from(u16::from_be_bytes([sof[3], sof[4]]));
            dims = Some((rw, rh));
            if exif_orient.is_some() {
                break;
            }
            let rem = payload_len - 5;
            if rem > 0 && f.seek(SeekFrom::Current(rem as i64)).is_err() {
                break;
            }
        } else if marker == 0xE1 && exif_orient.is_none() && (14..=256 * 1024).contains(&payload_len) {
            let mut payload = vec![0u8; payload_len];
            if f.read_exact(&mut payload).is_err() {
                break;
            }
            if let Some(tiff) = payload.strip_prefix(b"Exif\0\0") {
                exif_orient = Some(
                    decode::parse_tiff_orientation(tiff)
                        .filter(|&o| (1..=8).contains(&o))
                        .unwrap_or(1),
                );
                if dims.is_some() {
                    break;
                }
            }
        } else if f.seek(SeekFrom::Current(payload_len as i64)).is_err() {
            break;
        }
    }

    let orient = exif_orient.unwrap_or(scan.exif_orientation);
    let (rw, rh) = dims.filter(|&(w, h)| w > 0 && h > 0)
        .ok_or_else(|| MiaoError::DecodeFailed("JPEG 缺少尺寸".into()))?;
    Ok(if matches!(orient, 5..=8) { (rh, rw) } else { (rw, rh) })
}

/// 零全量读盘扫描 WebP RIFF 块头定位尾部/中部 `EXIF` 块，解析 EXIF Orientation。
fn probe_webp_exif_orientation_stream(f: &mut File) -> Option<u16> {
    f.seek(SeekFrom::Start(0)).ok()?;
    let mut riff = [0u8; 12];
    f.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return None;
    }
    let file_len = f.metadata().ok()?.len();
    let mut pos = 12u64;
    let mut hdr = [0u8; 8];
    for _ in 0..256 {
        if pos.checked_add(8)? > file_len {
            break;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        f.read_exact(&mut hdr).ok()?;
        let len = u64::from(u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]));
        let data_end = pos.checked_add(8)?.checked_add(len)?;
        if data_end > file_len {
            break;
        }
        if &hdr[0..4] == b"EXIF" && len > 0 && len <= 1024 * 1024 {
            let mut buf = vec![0u8; len as usize];
            f.read_exact(&mut buf).ok()?;
            let tiff = buf.strip_prefix(b"Exif\0\0").unwrap_or(&buf);
            return decode::parse_tiff_orientation(tiff).filter(|o| (1..=8).contains(o));
        }
        pos = data_end.checked_add(len & 1)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use jpeg_encoder::{ColorType, Encoder};

    fn minimal_exif_tiff_orientation_6() -> Vec<u8> {
        let mut t = Vec::with_capacity(26);
        t.extend_from_slice(b"II");
        t.extend_from_slice(&42u16.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&0x0112u16.to_le_bytes());
        t.extend_from_slice(&3u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&6u16.to_le_bytes());
        t.extend_from_slice(&0u16.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t
    }

    fn png_crc32_test(ctype: &[u8; 4], data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in ctype.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn jpeg_stream_probe_reads_exif_after_sof_past_64kb_header() {
        clear_tile_session_cache();
        // 构造原始 32x16 JPEG，在 SOF 前注入 >64 KB 的两段 APP2 块，并将 APP1 Exif(Orientation=6) 放在 SOF 之后、SOS 之前
        let mut raw_jpg = Vec::new();
        let enc = Encoder::new(&mut raw_jpg, 90);
        enc.encode(&[200u8, 100, 50].repeat(32 * 16), 32, 16, ColorType::Rgb)
            .unwrap();

        let mut sof_end = None;
        let _ = decode::for_each_jpeg_marker(&raw_jpg, |seg| {
            if matches!(seg.marker, 0xC0..=0xC3) {
                sof_end = Some(seg.payload_start + seg.payload.len());
                return std::ops::ControlFlow::Break(());
            }
            std::ops::ControlFlow::Continue(())
        });
        let split_at = sof_end.expect("应找到 SOF0 段尾");

        let mut crafted = Vec::with_capacity(raw_jpg.len() + 80_000);
        crafted.extend_from_slice(&[0xFF, 0xD8]);
        // 两段各 36 KB 的填充 APP2 段（总计 72 KB > 64 KB 快路径窗口）
        for _ in 0..2 {
            let pad = vec![0x42u8; 36 * 1024];
            crafted.extend_from_slice(&[0xFF, 0xE2]);
            crafted.extend_from_slice(&((pad.len() + 2) as u16).to_be_bytes());
            crafted.extend_from_slice(&pad);
        }
        // 写入原头部直至 SOF0 结束
        crafted.extend_from_slice(&raw_jpg[2..split_at]);
        // 在 SOF0 之后、SOS 之前写入 APP1 Exif (Orientation = 6 -> 顺时针 90°，宽高应交换为 16x32)
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&minimal_exif_tiff_orientation_6());
        crafted.extend_from_slice(&[0xFF, 0xE1]);
        crafted.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        crafted.extend_from_slice(&app1);
        // 写入剩余头部（DHT/SOS）与熵流
        crafted.extend_from_slice(&raw_jpg[split_at..]);

        let tmp = tempfile::TempDir::new().unwrap();
        let jpg_path = tmp.path().join("exif_after_sof.jpg");
        std::fs::write(&jpg_path, &crafted).unwrap();

        let info = probe_tile_info(&jpg_path).unwrap();
        assert_eq!(
            (info.width, info.height),
            (16, 32),
            "流式探测必须扫描 SOF 之后的 APP1 Exif 并交换宽高"
        );
        let tile = decode_tile_file(&jpg_path, 0, 0, 256, None).unwrap();
        assert_eq!((tile.natural_width, tile.natural_height), (16, 32));
        assert_eq!((tile.image.width, tile.image.height), (16, 32));
        clear_tile_session_cache();
    }

    #[test]
    fn png_tile_probe_and_decode_honor_post_idat_exif_orientation() {
        clear_tile_session_cache();
        // 构造 24x10 PNG（首像素红，其余蓝），将 eXIf (Orientation=6) 放置在 IDAT 之后、IEND 之前
        let mut base_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut base_png, 24, 10);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let mut rgb = [20u8, 60, 200].repeat(24 * 10);
            rgb[0..3].copy_from_slice(&[240, 10, 10]);
            writer.write_image_data(&rgb).unwrap();
        }
        // 在 IEND（最后 12 字节）之前插入 eXIf chunk
        assert!(base_png.len() > 20 && &base_png[base_png.len() - 8..base_png.len() - 4] == b"IEND");
        let iend_pos = base_png.len() - 12;
        let exif_tiff = minimal_exif_tiff_orientation_6();
        let mut post_idat_png = Vec::with_capacity(base_png.len() + exif_tiff.len() + 12);
        post_idat_png.extend_from_slice(&base_png[..iend_pos]);
        post_idat_png.extend_from_slice(&(exif_tiff.len() as u32).to_be_bytes());
        post_idat_png.extend_from_slice(b"eXIf");
        post_idat_png.extend_from_slice(&exif_tiff);
        post_idat_png.extend_from_slice(&png_crc32_test(b"eXIf", &exif_tiff).to_be_bytes());
        post_idat_png.extend_from_slice(&base_png[iend_pos..]);

        let tmp = tempfile::TempDir::new().unwrap();
        let png_path = tmp.path().join("post_idat_exif.png");
        std::fs::write(&png_path, &post_idat_png).unwrap();

        let info = probe_tile_info(&png_path).unwrap();
        assert_eq!(
            (info.width, info.height),
            (10, 24),
            "PNG 探测必须识别 IDAT 之后的 eXIf 并交换宽高"
        );
        let overview = decode_overview_file(&png_path, 256, None).unwrap();
        assert_eq!((overview.natural_width, overview.natural_height), (10, 24));
        assert_eq!((overview.image.width, overview.image.height), (10, 24));

        let tile = decode_tile_file(&png_path, 0, 0, 256, None).unwrap();
        assert_eq!((tile.natural_width, tile.natural_height), (10, 24));
        assert_eq!((tile.image.width, tile.image.height), (10, 24));

        let (stream_tile, _) = super::super::tile_codecs::decode_png_tile_streaming(
            Cursor::new(&post_idat_png),
            0,
            0,
            10,
            24,
            None,
        )
        .unwrap();
        assert_eq!((stream_tile.width, stream_tile.height), (10, 24));
        clear_tile_session_cache();
    }
}
