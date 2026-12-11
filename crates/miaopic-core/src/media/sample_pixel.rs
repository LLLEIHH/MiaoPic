//! Lightbox 原始像素吸管（支持按归一化坐标 `(u, v)` 单点回查 CMYK PSD/TIFF/JPEG 真实 `C/M/Y/K %` 油墨值）。
//!
//! 内部维护单槽按 `(path, mtime_ns, file_len)` 键控的内存缓存，60fps 鼠标滑过取色为 O(1) 零 I/O 查表；
//! 切换素材或关闭 Lightbox 时通过 [`clear_sample_source_cache`] 立即释放内存。

use std::fs::{self, File};
use std::io::{BufReader, Cursor, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use parking_lot::Mutex;
use serde::Serialize;
use tiff::decoder::{Decoder as TiffDecoder, DecodingResult, Limits as TiffLimits};
use tiff::tags::Tag;
use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core;
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    self, extract_exif_orientation, validate_decode_dims, MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM,
};
use super::decode_color::has_adobe_app14;
use super::format::{self, ImageFormat};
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
    /// 可选 `width * height * 4` 正向油墨 CMYK（`0 = 0%`, `65535 = 100%`）
    cmyk_u16: Option<Vec<u16>>,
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
        cmyk_u16: Option<Vec<u16>>,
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
            cmyk_u16,
        }
    }
}

fn sample_cache() -> &'static Mutex<Option<CachedSampleSource>> {
    static CACHE: OnceLock<Mutex<Option<CachedSampleSource>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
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

    {
        let guard = sample_cache().lock();
        if let Some(hit) = guard.as_ref() {
            if hit.path == path && hit.mtime_ns == mtime_ns && hit.file_len == file_len {
                return Ok(read_sample_from_cached(hit, norm_x, norm_y));
            }
        }
    }

    let loaded = load_sample_source(path, mtime_ns, file_len)?;
    let out = read_sample_from_cached(&loaded, norm_x, norm_y);
    *sample_cache().lock() = Some(loaded);
    Ok(out)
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
    let (has_cmyk, c, m, y, k) = src
        .cmyk_u16
        .as_deref()
        .filter(|cmyk| o + 4 <= cmyk.len())
        .map(|cmyk| {
            let pct = |v: u16| ((f32::from(v) * 100.0 / 65535.0) * 10.0).round() / 10.0;
            (true, pct(cmyk[o]), pct(cmyk[o + 1]), pct(cmyk[o + 2]), pct(cmyk[o + 3]))
        })
        .unwrap_or((false, 0.0, 0.0, 0.0, 0.0));
    SourcePixelSample {
        has_cmyk, c, m, y, k, r, g, b,
        hex: format!("#{r:02X}{g:02X}{b:02X}"),
        color_mode: src.color_mode.clone(),
        bit_depth: src.bit_depth,
        px, py, width: src.width, height: src.height,
    }
}

fn load_sample_source(path: &Path, mtime_ns: i128, file_len: u64) -> MiaoResult<CachedSampleSource> {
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

    if meta.mode == PsdMode::Cmyk
        && matches!(meta.depth, 8 | 16)
        && meta.compression <= 3
        && !meta.is_unmerged_placeholder()
    {
        let (w, h, bps, needed) = (
            meta.width as usize,
            meta.height as usize,
            meta.bytes_per_sample(),
            meta.needed_channels(),
        );
        let plane_bytes = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(bps))
            .and_then(|n| n.checked_mul(needed))
            .ok_or_else(|| MiaoError::DecodeFailed("CMYK PSD 吸管缓冲溢出".into()))?;
        if plane_bytes <= MAX_DECODE_ALLOC_BYTES {
            reader
                .seek(SeekFrom::Start(meta.image_data_offset))
                .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 失败: {e}")))?;
            let planes = psd::rle::decode_planes_with_psb(
                &mut reader, w, h, meta.channels, needed, bps, meta.compression, meta.is_psb,
            )?;
            let n = w * h;
            let mut cmyk_u16 = vec![0u16; n * 4];
            let srgb_rgba = if meta.depth == 8 {
                let mut cmyk8 = vec![0u8; n * 4];
                for (i, (dst8, dst16)) in cmyk8
                    .chunks_exact_mut(4)
                    .zip(cmyk_u16.chunks_exact_mut(4))
                    .enumerate()
                {
                    let vals = [!planes[0][i], !planes[1][i], !planes[2][i], !planes[3][i]];
                    dst8.copy_from_slice(&vals);
                    for (o, &v) in dst16.iter_mut().zip(&vals) {
                        *o = u16::from(v) * 257;
                    }
                }
                let alpha = meta.has_alpha.then(|| planes[4].as_slice());
                color_core::convert_cmyk8_to_srgb8(&cmyk8, alpha, meta.embedded_icc.as_deref())
                    .map_err(MiaoError::DecodeFailed)?
            } else {
                let rd16 = |p: &[u8], i: usize| u16::from_be_bytes([p[i * 2], p[i * 2 + 1]]);
                for (i, dst) in cmyk_u16.chunks_exact_mut(4).enumerate() {
                    dst[0] = !rd16(&planes[0], i);
                    dst[1] = !rd16(&planes[1], i);
                    dst[2] = !rd16(&planes[2], i);
                    dst[3] = !rd16(&planes[3], i);
                }
                let alpha: Option<Vec<u8>> = meta
                    .has_alpha
                    .then(|| (0..n).map(|i| (rd16(&planes[4], i) >> 8) as u8).collect());
                color_core::convert_cmyk16_to_srgb8(
                    &cmyk_u16,
                    alpha.as_deref(),
                    meta.embedded_icc.as_deref(),
                )
                .map_err(MiaoError::DecodeFailed)?
            };
            return Ok(CachedSampleSource::new(
                path, mtime_ns, file_len, meta.width, meta.height,
                "CMYK", meta.depth as u8, srgb_rgba, Some(cmyk_u16),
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
    let mut limits = TiffLimits::default();
    limits.decoding_buffer_size = MAX_DECODE_ALLOC_BYTES;
    limits.intermediate_buffer_size = MAX_DECODE_ALLOC_BYTES;
    let Ok(mut dec) = TiffDecoder::new(Cursor::new(bytes)).map(|d| d.with_limits(limits)) else {
        return Ok(None);
    };
    let Ok(ct) = dec.colortype() else { return Ok(None) };
    if !matches!(ct, TiffColorType::CMYK(8 | 16) | TiffColorType::CMYKA(8 | 16)) {
        return Ok(None);
    }
    let (w, h) = dec.dimensions().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let n = validate_decode_dims(w, h, "CMYK TIFF 吸管")?;
    let icc = dec.find_tag_unsigned_vec::<u8>(Tag::Unknown(34675)).ok().flatten().filter(|v| !v.is_empty());
    let has_alpha = matches!(ct, TiffColorType::CMYKA(_));
    let ch = if has_alpha { 5 } else { 4 };
    let res = dec.read_image().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;

    let (cmyk_u16, srgb_rgba, bit_depth) = match (ct, res) {
        (TiffColorType::CMYK(8) | TiffColorType::CMYKA(8), DecodingResult::U8(raw)) if raw.len() >= n * ch => {
            let mut cmyk8 = Vec::with_capacity(n * 4);
            let mut cmyk16 = Vec::with_capacity(n * 4);
            let mut alpha = has_alpha.then(|| Vec::with_capacity(n));
            for px in raw[..n * ch].chunks_exact(ch) {
                cmyk8.extend_from_slice(&px[..4]);
                for &v in &px[..4] {
                    cmyk16.push(u16::from(v) * 257);
                }
                if let Some(ref mut a) = alpha {
                    a.push(px[4]);
                }
            }
            let srgb = color_core::convert_cmyk8_to_srgb8(&cmyk8, alpha.as_deref(), icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (cmyk16, srgb, 8u8)
        }
        (TiffColorType::CMYK(16) | TiffColorType::CMYKA(16), DecodingResult::U16(raw)) if raw.len() >= n * ch => {
            let mut cmyk16 = Vec::with_capacity(n * 4);
            let mut alpha = has_alpha.then(|| Vec::with_capacity(n));
            for px in raw[..n * ch].chunks_exact(ch) {
                cmyk16.extend_from_slice(&px[..4]);
                if let Some(ref mut a) = alpha {
                    a.push((px[4] >> 8) as u8);
                }
            }
            let srgb = color_core::convert_cmyk16_to_srgb8(&cmyk16, alpha.as_deref(), icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (cmyk16, srgb, 16u8)
        }
        _ => return Ok(None),
    };

    let orient = extract_exif_orientation(ImageFormat::Tiff, bytes);
    let (cmyk_u16, ow, oh) = orient_interleaved(cmyk_u16, w, h, 4, orient);
    let img = decode::apply_exif_orientation(decode::DecodedImage::new_with_alpha(w, h, srgb_rgba, has_alpha)?, orient);
    Ok(Some(CachedSampleSource::new(
        path, mtime_ns, file_len, ow, oh, "CMYK", bit_depth, img.rgba, Some(cmyk_u16),
    )))
}

fn try_load_cmyk_jpeg_sample(
    path: &Path,
    bytes: &[u8],
    mtime_ns: i128,
    file_len: u64,
) -> MiaoResult<Option<CachedSampleSource>> {
    let mut probe = zune_jpeg::JpegDecoder::new(ZCursor::new(bytes));
    if probe.decode_headers().is_err() {
        return Ok(None);
    }
    let is_ycck = match probe.input_colorspace() {
        Some(ColorSpace::YCCK) => true,
        Some(ColorSpace::CMYK) => false,
        _ => return Ok(None),
    };
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(if is_ycck { ColorSpace::YCCK } else { ColorSpace::CMYK })
        .set_max_width(MAX_DECODE_DIM as usize)
        .set_max_height(MAX_DECODE_DIM as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 头部解析失败: {e:?}")))?;
    let info = dec.info().ok_or_else(|| MiaoError::DecodeFailed("CMYK JPEG 缺少尺寸头".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let n = validate_decode_dims(w, h, "CMYK JPEG 吸管")?;
    let (icc, _) = color_core::extract_jpeg_icc_and_exif_adobe_rgb(bytes);

    let mut raw = dec.decode().map_err(|e| MiaoError::DecodeFailed(format!("CMYK JPEG 解码失败: {e:?}")))?;
    if raw.len() < n * 4 {
        return Err(MiaoError::DecodeFailed("CMYK JPEG 缓冲不足".into()));
    }
    raw.truncate(n * 4);
    if is_ycck {
        for px in raw.chunks_exact_mut(4) {
            let (y, cb, cr) = (f32::from(px[0]), f32::from(px[1]) - 128.0, f32::from(px[2]) - 128.0);
            px[0] = (y + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            px[1] = (y - 0.344_136 * cb - 0.714_136 * cr).round().clamp(0.0, 255.0) as u8;
            px[2] = (y + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
            px[3] = !px[3];
        }
    } else if has_adobe_app14(bytes) {
        for b in &mut raw {
            *b = !*b;
        }
    }
    let cmyk_u16: Vec<u16> = raw.iter().map(|&b| u16::from(b) * 257).collect();
    let srgb = color_core::convert_cmyk8_to_srgb8(&raw, None, icc.as_deref())
        .map_err(MiaoError::DecodeFailed)?;
    let orient = extract_exif_orientation(ImageFormat::Jpeg, bytes);
    let (cmyk_u16, ow, oh) = orient_interleaved(cmyk_u16, w, h, 4, orient);
    let img = decode::apply_exif_orientation(decode::DecodedImage::new_opaque(w, h, srgb)?, orient);
    Ok(Some(CachedSampleSource::new(
        path, mtime_ns, file_len, ow, oh, "CMYK", 8, img.rgba, Some(cmyk_u16),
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
