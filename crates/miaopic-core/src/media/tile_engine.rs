//! 超大图（单边 `> 8192 px` 或 `> 64MP`）鸟瞰底图 + `2048×2048` 视口虚拟瓦片调度引擎。
//!
//! - 探测尺寸超限时先生成 1 张 `<= 2048 px` 鸟瞰底图，再按 `2048×2048` 网格按需裁剪解码可视区瓦片；
//! - 超出 256 MB 会话预算的巨型 PNG 走零全图内存逐行流式切片；
//! - 预算内的大图（如 `1920×32000` 电商长图）装入单槽会话缓存，后续所有瓦片 `< 1 ms` 命中。

use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use serde::Serialize;
use tiff::decoder::Decoder as TiffDecoder;
use zune_jpeg::zune_core::{bytestream::ZCursor, options::DecoderOptions};

use crate::error::{MiaoError, MiaoResult};

use super::decode::{self, extract_exif_orientation, DecodedImage};
use super::format::{self, ImageFormat};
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

fn tile_session_cache() -> &'static Mutex<Option<CachedTileSession>> {
    static CACHE: OnceLock<Mutex<Option<CachedTileSession>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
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
        let bytes = fs::read(path)?;
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        decode_oversized_overview_bytes(fmt, &bytes, target)?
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

    {
        let guard = tile_session_cache().lock();
        if let Some(hit) =
            guard.as_ref().filter(|s| s.path == path && s.mtime_ns == mtime_ns && s.file_len == file_len)
        {
            return crop_session_tile(hit, tile_x, tile_y, ts);
        }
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

    let session = load_tile_session(path, fmt, mtime_ns, file_len, cancel)?;
    let tile = crop_session_tile(&session, tile_x, tile_y, ts)?;
    *tile_session_cache().lock() = Some(session);
    Ok(tile)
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
            let f = File::open(path)?;
            let dec = png::Decoder::new(BufReader::with_capacity(32 * 1024, f));
            let r = dec.read_info().map_err(|e| MiaoError::DecodeFailed(format!("PNG 头部解析失败: {e}")))?;
            (r.info().width, r.info().height)
        }
        ImageFormat::Jpeg => {
            let bytes = fs::read(path)?;
            let opts = DecoderOptions::default()
                .set_max_width(MAX_TILE_SOURCE_DIM as usize)
                .set_max_height(MAX_TILE_SOURCE_DIM as usize);
            let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(&bytes), opts);
            dec.decode_headers().map_err(|e| MiaoError::DecodeFailed(format!("JPEG 头部解析失败: {e:?}")))?;
            let info = dec.info().ok_or_else(|| MiaoError::DecodeFailed("JPEG 缺少尺寸".into()))?;
            let (rw, rh) = (u32::from(info.width), u32::from(info.height));
            if matches!(extract_exif_orientation(ImageFormat::Jpeg, &bytes), 5..=8) { (rh, rw) } else { (rw, rh) }
        }
        ImageFormat::WebP => {
            let mut f = File::open(path)?;
            let mut head = vec![0u8; 64 * 1024];
            let n = f.read(&mut head)?;
            head.truncate(n);
            super::router::webp_dimensions(&head)
                .ok_or_else(|| MiaoError::DecodeFailed("WebP 尺寸探测失败".into()))?
        }
        ImageFormat::Tiff => {
            let f = File::open(path)?;
            let mut dec = TiffDecoder::new(BufReader::new(f))
                .map_err(|e| MiaoError::DecodeFailed(format!("TIFF 头部解析失败: {e}")))?;
            dec.dimensions().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?
        }
        ImageFormat::PsdRgb8 => {
            let f = File::open(path)?;
            let m = psd::header::scan(&mut BufReader::new(f))?;
            (m.width, m.height)
        }
        _ => {
            let bytes = fs::read(path)?;
            decode::probe_fast_dimensions(fmt, &bytes)
                .ok_or_else(|| MiaoError::DecodeFailed("无法探测图像尺寸".into()))?
        }
    };
    Ok((w, h, fmt))
}
