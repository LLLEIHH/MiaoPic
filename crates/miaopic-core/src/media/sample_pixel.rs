//! Lightbox 原始像素吸管（支持按归一化坐标 `(u, v)` 单点回查 CMYK PSD/TIFF/JPEG 真实 `C/M/Y/K %` 油墨值）。
//!
//! 内部维护单槽按 `(path, mtime_ns, file_len)` 键控的内存缓存，60fps 鼠标滑过取色为 O(1) 零 I/O 查表；
//! 切换素材或关闭 Lightbox 时通过 [`clear_sample_source_cache`] 立即释放内存。

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use serde::Serialize;
use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace};

use crate::color_core;
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    self, extract_exif_orientation, validate_decode_dims, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};
use super::decode_color::{
    decode_jpeg_cmyk_raw, decode_tiff_raw_with_decoder, open_tiff_decoder, read_tiff_icc,
    TiffRawPixels,
};
use super::format::{self, ImageFormat};
use super::mem_budget::{global_preview_budget, precheck_image_header_64k};
use super::psd::{self, PsdMode};
use super::track_b::orient_interleaved;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcePixelSample {
    pub has_cmyk: bool,
    pub c: f32,
    pub m: f32,
    pub y: f32,
    pub k: f32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub hex: String,
    pub color_mode: String,
    pub bit_depth: u8,
    pub px: u32,
    pub py: u32,
    pub width: u32,
    pub height: u32,
}

/// 按源色深紧凑保存 CMYK 油墨缓冲（8-bit 占一半常驻内存，16-bit 保留完整精度）。
enum CmykBuf {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

struct CachedSampleSource {
    path: PathBuf,
    mtime_ns: i128,
    file_len: u64,
    width: u32,
    height: u32,
    color_mode: String,
    bit_depth: u8,
    /// `width * height * 4` sRGB RGBA8（非预乘）
    srgb_rgba: Vec<u8>,
    /// 可选 `width * height * 4` 正向油墨 CMYK（8-bit `0..=255` 或 16-bit `0..=65535`）
    cmyk: Option<CmykBuf>,
}

impl CachedSampleSource {
    #[allow(clippy::too_many_arguments)]
    fn new(
        path: &Path,
        mtime_ns: i128,
        file_len: u64,
        width: u32,
        height: u32,
        color_mode: impl Into<String>,
        bit_depth: u8,
        srgb_rgba: Vec<u8>,
        cmyk: Option<CmykBuf>,
    ) -> Self {
        Self {
            path: path.to_path_buf(),
            mtime_ns,
            file_len,
            width,
            height,
            color_mode: color_mode.into(),
            bit_depth,
            srgb_rgba,
            cmyk,
        }
    }
}

fn sample_cache() -> &'static Mutex<Option<Arc<CachedSampleSource>>> {
    static CACHE: OnceLock<Mutex<Option<Arc<CachedSampleSource>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn sample_load_lock() -> &'static Mutex<()> {
    static LOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOAD_LOCK.get_or_init(|| Mutex::new(()))
}

/// 立即清空吸管单槽源文件像素缓存（关闭 Lightbox 或切库时调用）。
pub fn clear_sample_source_cache() {
    *sample_cache().lock() = None;
}

/// 按归一化坐标 `(norm_x, norm_y) ∈ [0, 1]²` 采样源文件精确像素与真实 CMYK 油墨百分比。
pub fn sample_source_pixel(path: &Path, norm_x: f64, norm_y: f64) -> MiaoResult<SourcePixelSample> {
    let meta = fs::metadata(path)?;
    let file_len = meta.len();
    if file_len == 0 {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", path.display())));
    }
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);

    if let Some(hit) = {
        let guard = sample_cache().lock();
        guard
            .as_ref()
            .filter(|h| h.path == path && h.mtime_ns == mtime_ns && h.file_len == file_len)
            .cloned()
    } {
        return Ok(read_sample_from_cached(&hit, norm_x, norm_y));
    }

    // 单飞串行加载：避免 60fps 并发鼠标滑过触发多路重复整图解码巨型 PSD/TIFF
    let loaded = {
        let _load_guard = sample_load_lock().lock();
        if let Some(hit) = {
            let guard = sample_cache().lock();
            guard
                .as_ref()
                .filter(|h| h.path == path && h.mtime_ns == mtime_ns && h.file_len == file_len)
                .cloned()
        } {
            hit
        } else {
            let fresh = Arc::new(load_sample_source(path, mtime_ns, file_len)?);
            *sample_cache().lock() = Some(Arc::clone(&fresh));
            fresh
        }
    };
    Ok(read_sample_from_cached(&loaded, norm_x, norm_y))
}

fn read_sample_from_cached(src: &CachedSampleSource, norm_x: f64, norm_y: f64) -> SourcePixelSample {
    let nx = if norm_x.is_finite() { norm_x.clamp(0.0, 1.0) } else { 0.0 };
    let ny = if norm_y.is_finite() { norm_y.clamp(0.0, 1.0) } else { 0.0 };
    let px = ((nx * f64::from(src.width.saturating_sub(1))).round() as u32)
        .min(src.width.saturating_sub(1));
    let py = ((ny * f64::from(src.height.saturating_sub(1))).round() as u32)
        .min(src.height.saturating_sub(1));
    let o = ((py as usize) * (src.width as usize) + (px as usize)) * 4;
    let (r, g, b) = if o + 3 <= src.srgb_rgba.len() {
        (src.srgb_rgba[o], src.srgb_rgba[o + 1], src.srgb_rgba[o + 2])
    } else {
        (0, 0, 0)
    };
    let (has_cmyk, c, m, y, k) = match src.cmyk.as_ref() {
        Some(CmykBuf::U8(buf)) if o + 4 <= buf.len() => {
            let pct = |v: u8| ((f32::from(v) * 100.0 / 255.0) * 10.0).round() / 10.0;
            (true, pct(buf[o]), pct(buf[o + 1]), pct(buf[o + 2]), pct(buf[o + 3]))
        }
        Some(CmykBuf::U16(buf)) if o + 4 <= buf.len() => {
            let pct = |v: u16| ((f32::from(v) * 100.0 / 65535.0) * 10.0).round() / 10.0;
            (true, pct(buf[o]), pct(buf[o + 1]), pct(buf[o + 2]), pct(buf[o + 3]))
        }
        _ => (false, 0.0, 0.0, 0.0, 0.0),
    };
    SourcePixelSample {
        has_cmyk, c, m, y, k, r, g, b,
        hex: format!("#{r:02X}{g:02X}{b:02X}"),
        color_mode: src.color_mode.clone(),
        bit_depth: src.bit_depth,
        px, py, width: src.width, height: src.height,
    }
}

fn load_sample_source(path: &Path, mtime_ns: i128, file_len: u64) -> MiaoResult<CachedSampleSource> {
    let est_bytes = match precheck_image_header_64k(path) {
        Ok(pre) => {
            if pre.is_progressive_jpeg_bomb() {
                return Err(MiaoError::DecodeFailed(format!(
                    "已拦截畸形超大 Progressive JPEG（{}×{}），拒绝吸管全量解码",
                    pre.width, pre.height
                )));
            }
            pre.estimated_decode_bytes
        }
        Err(_) => 32 * 1024 * 1024,
    };
    let _budget = global_preview_budget().acquire(est_bytes);

    let probe = decode::read_probe(path)?;
    let fmt = format::detect_format(path, &probe)?;
    match fmt {
        ImageFormat::PsdRgb8 => load_psd_sample(path, mtime_ns, file_len),
        ImageFormat::Tiff => {
            let bytes = fs::read(path)?;
            if let Some(cmyk_src) = try_load_cmyk_tiff_sample(path, &bytes, mtime_ns, file_len)? {
                return Ok(cmyk_src);
            }
            load_generic_sample(path, fmt, &bytes, mtime_ns, file_len)
        }
        ImageFormat::Jpeg => {
            let bytes = fs::read(path)?;
            if let Some(cmyk_src) = try_load_cmyk_jpeg_sample(path, &bytes, mtime_ns, file_len)? {
                return Ok(cmyk_src);
            }
            load_generic_sample(path, fmt, &bytes, mtime_ns, file_len)
        }
        _ => {
            let bytes = fs::read(path)?;
            load_generic_sample(path, fmt, &bytes, mtime_ns, file_len)
        }
    }
}

fn load_psd_sample(path: &Path, mtime_ns: i128, file_len: u64) -> MiaoResult<CachedSampleSource> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let meta = psd::header::scan(&mut reader)?;
    let n = validate_decode_dims(meta.width, meta.height, "PSD 吸管")?;

    if meta.mode == PsdMode::Cmyk
        && matches!(meta.depth, 8 | 16)
        && meta.compression <= 3
        && !meta.is_unmerged_placeholder()
    {
        if let Some(planes) = psd::read_planes_streaming(&mut reader, &meta, MAX_DECODE_ALLOC_BYTES)? {
            let (cmyk_buf, srgb_rgba) = if meta.depth == 8 {
                let mut cmyk8 = vec![0u8; n * 4];
                for (i, dst8) in cmyk8.chunks_exact_mut(4).enumerate() {
                    dst8[0] = !planes[0][i];
                    dst8[1] = !planes[1][i];
                    dst8[2] = !planes[2][i];
                    dst8[3] = !planes[3][i];
                }
                let alpha = meta.has_alpha.then(|| planes[4].clone());
                drop(planes);
                let srgb = color_core::convert_cmyk8_to_srgb8(
                    &cmyk8,
                    alpha.as_deref(),
                    meta.embedded_icc.as_deref(),
                )
                .map_err(MiaoError::DecodeFailed)?;
                (CmykBuf::U8(cmyk8), srgb)
            } else {
                let rd16 = |p: &[u8], i: usize| u16::from_be_bytes([p[i * 2], p[i * 2 + 1]]);
                let mut cmyk16 = vec![0u16; n * 4];
                for (i, dst) in cmyk16.chunks_exact_mut(4).enumerate() {
                    dst[0] = !rd16(&planes[0], i);
                    dst[1] = !rd16(&planes[1], i);
                    dst[2] = !rd16(&planes[2], i);
                    dst[3] = !rd16(&planes[3], i);
                }
                let alpha: Option<Vec<u8>> = meta
                    .has_alpha
                    .then(|| (0..n).map(|i| (rd16(&planes[4], i) >> 8) as u8).collect());
                drop(planes);
                let srgb = color_core::convert_cmyk16_to_srgb8(
                    &cmyk16,
                    alpha.as_deref(),
                    meta.embedded_icc.as_deref(),
                )
                .map_err(MiaoError::DecodeFailed)?;
                (CmykBuf::U16(cmyk16), srgb)
            };
            return Ok(CachedSampleSource::new(
                path, mtime_ns, file_len, meta.width, meta.height,
                "CMYK", meta.depth as u8, srgb_rgba, Some(cmyk_buf),
            ));
        }
    }

    let decoded = psd::decode_file(path)?;
    Ok(CachedSampleSource::new(
        path, mtime_ns, file_len, decoded.image.width, decoded.image.height,
        decoded.info.color_mode.to_string(), decoded.info.bit_depth as u8,
        decoded.image.rgba, None,
    ))
}

fn try_load_cmyk_tiff_sample(
    path: &Path,
    bytes: &[u8],
    mtime_ns: i128,
    file_len: u64,
) -> MiaoResult<Option<CachedSampleSource>> {
    let Some(mut dec) = open_tiff_decoder(bytes, MAX_DECODE_ALLOC_BYTES) else {
        return Ok(None);
    };
    let Ok((w, h)) = dec.dimensions() else { return Ok(None) };
    let icc = read_tiff_icc(&mut dec);
    let Some(raw) = decode_tiff_raw_with_decoder(dec, w, h, icc, |ct, _| {
        matches!(ct, TiffColorType::CMYK(8 | 16) | TiffColorType::CMYKA(8 | 16))
    })?
    else {
        return Ok(None);
    };

    let icc_ref = raw.icc.as_deref();
    let orient = extract_exif_orientation(ImageFormat::Tiff, bytes);
    let (cmyk_buf, srgb_rgba, has_alpha, bit_depth, ow, oh) = match raw.pixels {
        TiffRawPixels::Cmyk8 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let srgb = color_core::convert_cmyk8_to_srgb8(&cmyk, alpha.as_deref(), icc_ref)
                .map_err(MiaoError::DecodeFailed)?;
            let (cmyk, ow, oh) = orient_interleaved(cmyk, w, h, 4, orient);
            (CmykBuf::U8(cmyk), srgb, has_a, 8u8, ow, oh)
        }
        TiffRawPixels::Cmyk16 { cmyk, alpha } => {
            let has_a = alpha.is_some();
            let alpha8: Option<Vec<u8>> =
                alpha.map(|a| a.into_iter().map(|v| (v >> 8) as u8).collect());
            let srgb = color_core::convert_cmyk16_to_srgb8(&cmyk, alpha8.as_deref(), icc_ref)
                .map_err(MiaoError::DecodeFailed)?;
            let (cmyk, ow, oh) = orient_interleaved(cmyk, w, h, 4, orient);
            (CmykBuf::U16(cmyk), srgb, has_a, 16u8, ow, oh)
        }
        _ => return Ok(None),
    };

    let img = decode::apply_exif_orientation(
        decode::DecodedImage::new_with_alpha(w, h, srgb_rgba, has_alpha)?,
        orient,
    );
    Ok(Some(CachedSampleSource::new(
        path, mtime_ns, file_len, ow, oh, "CMYK", bit_depth, img.rgba, Some(cmyk_buf),
    )))
}

fn try_load_cmyk_jpeg_sample(
    path: &Path,
    bytes: &[u8],
    mtime_ns: i128,
    file_len: u64,
) -> MiaoResult<Option<CachedSampleSource>> {
    if decode::scan_jpeg_headers_once(bytes).is_progressive_bomb() {
        return Err(MiaoError::DecodeFailed(
            "CMYK JPEG 渐进式扫描像素数超出安全上限，已拒绝吸管采样".into(),
        ));
    }
    let mut probe = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
    if probe.decode_headers().is_err() {
        return Ok(None);
    }
    let is_ycck = match probe.input_colorspace() {
        Some(ColorSpace::YCCK) => true,
        Some(ColorSpace::CMYK) => false,
        _ => return Ok(None),
    };
    let (raw, w, h, zune_icc) = decode_jpeg_cmyk_raw(bytes, is_ycck, None, MAX_DECODE_DIM)?;
    validate_decode_dims(w, h, "CMYK JPEG 吸管")?;
    let icc = zune_icc.or_else(|| color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes).0);
    let srgb = color_core::convert_cmyk8_to_srgb8(&raw, None, icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;
    let orient = extract_exif_orientation(ImageFormat::Jpeg, bytes);
    let (cmyk8, ow, oh) = orient_interleaved(raw, w, h, 4, orient);
    let img = decode::apply_exif_orientation(decode::DecodedImage::new_opaque(w, h, srgb)?, orient);
    Ok(Some(CachedSampleSource::new(
        path, mtime_ns, file_len, ow, oh, "CMYK", 8, img.rgba, Some(CmykBuf::U8(cmyk8)),
    )))
}

fn load_generic_sample(
    path: &Path,
    fmt: ImageFormat,
    bytes: &[u8],
    mtime_ns: i128,
    file_len: u64,
) -> MiaoResult<CachedSampleSource> {
    let img = decode::decode(fmt, bytes)?;
    let meta = color_core::probe_source_color_meta(fmt, bytes, None);
    let mode = if meta.is_hdr { "HDR".to_string() } else { meta.model.as_db_str().to_string() };
    Ok(CachedSampleSource::new(
        path, mtime_ns, file_len, img.width, img.height, mode, meta.bit_depth, img.rgba, None,
    ))
}
