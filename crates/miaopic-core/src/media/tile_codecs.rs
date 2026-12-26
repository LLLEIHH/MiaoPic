//! 超大图流式/大尺寸解码辅助（逐行流式 PNG 鸟瞰/切片、大图 JPEG/TIFF/WebP 原样读取与盒式降采样）。

use std::f64::consts::PI;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{MulDiv, PixelType};
use rayon::prelude::*;
use tiff::decoder::DecodingResult;
use tiff::ColorType as TiffColorType;
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::color_core;
use crate::error::{MiaoError, MiaoResult};

use super::decode::{
    apply_exif_orientation, extract_exif_orientation, orient_interleaved, parse_tiff_orientation,
    scan_jpeg_headers_once, DecodedImage, MAX_DECODE_ALLOC_BYTES,
};
use super::decode_color::{
    decode_jpeg_cmyk_raw, open_tiff_decoder, read_tiff_icc, resolve_jpeg_rgb_icc,
    split_interleaved_alpha,
};
use super::format::ImageFormat;
use super::resize::{fit_dimensions, reset_tls_resizer_buffers, resize_rgba_strip_horizontal};
use super::router_hdr::check_cancelled_msg;
use super::tile_engine::{
    validate_tile_source_dims, MAX_TILE_SOURCE_DIM, MAX_TILE_SOURCE_PIXELS,
    SESSION_CACHE_MAX_BYTES,
};

const CANCEL_MSG: &str = "虚拟瓦片解码已取消";

/// 流式 PNG 高质量 Lanczos3 降采样结果（非交错且尺寸超过阈值时直接产出目标分辨率，避免数百 MB 全图缓冲）。
pub(crate) enum PngStreamOutcome {
    Decoded {
        image: DecodedImage,
        natural_width: u32,
        natural_height: u32,
        icc: Option<Vec<u8>>,
    },
    FallbackFullDecode,
}

/// 边读盘边计算 BLAKE3 内容哈希的流式包装器（零全文件 `fs::read` 内存拷贝，单层 64 KB 缓冲零二次拷贝）。
struct HashingBufReader<R: Read + Seek> {
    inner: R,
    hasher: blake3::Hasher,
    bytes_read: u64,
    buf_pos: usize,
    buf_len: usize,
    buf: Vec<u8>,
    saw_seek: bool,
}

impl<R: Read + Seek> HashingBufReader<R> {
    fn new(reader: R) -> Self {
        Self {
            inner: reader,
            hasher: blake3::Hasher::new(),
            bytes_read: 0,
            buf_pos: 0,
            buf_len: 0,
            buf: vec![0u8; 64 * 1024],
            saw_seek: false,
        }
    }

    fn finish_hash(mut self) -> io::Result<Option<(String, u64)>> {
        if self.saw_seek {
            return Ok(None);
        }
        let mut sink = [0u8; 32 * 1024];
        loop {
            let n = self.read(&mut sink)?;
            if n == 0 {
                break;
            }
        }
        Ok(Some((self.hasher.finalize().to_hex().to_string(), self.bytes_read)))
    }
}

impl<R: Read + Seek> Read for HashingBufReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read + Seek> BufRead for HashingBufReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.buf_pos >= self.buf_len {
            let n = self.inner.read(&mut self.buf)?;
            if n > 0 && !self.saw_seek {
                self.hasher.update(&self.buf[..n]);
                self.bytes_read = self.bytes_read.saturating_add(n as u64);
            }
            self.buf_pos = 0;
            self.buf_len = n;
        }
        Ok(&self.buf[self.buf_pos..self.buf_len])
    }

    fn consume(&mut self, amt: usize) {
        self.buf_pos = (self.buf_pos + amt).min(self.buf_len);
    }
}

impl<R: Read + Seek> Seek for HashingBufReader<R> {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        let unread = (self.buf_len - self.buf_pos) as i64;
        if let io::SeekFrom::Current(0) = pos {
            let cur = self.inner.stream_position()?;
            return Ok(cur.saturating_sub(unread as u64));
        }
        self.saw_seek = true;
        if unread > 0 {
            self.inner.seek(io::SeekFrom::Current(-unread))?;
        }
        self.buf_pos = 0;
        self.buf_len = 0;
        self.inner.seek(pos)
    }
}

#[inline]
fn lanczos3_weight(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = PI * ax;
        (px.sin() / px) * ((px / 3.0).sin() / (px / 3.0))
    }
}

pub(crate) struct VerticalLanczosTable {
    pub(crate) y_start: Vec<usize>,
    pub(crate) y_end: Vec<usize>,
    pub(crate) weight_offsets: Vec<usize>,
    pub(crate) weights: Vec<f32>,
    pub(crate) ring_len: usize,
}

impl VerticalLanczosTable {
    pub(crate) fn build(src_h: usize, dst_h: usize) -> Self {
        let mut y_start = Vec::with_capacity(dst_h);
        let mut y_end = Vec::with_capacity(dst_h);
        let mut weight_offsets = Vec::with_capacity(dst_h);
        let mut weights = Vec::new();

        if src_h == dst_h {
            for dy in 0..dst_h {
                y_start.push(dy);
                y_end.push(dy);
                weight_offsets.push(dy);
                weights.push(1.0f32);
            }
            return Self { y_start, y_end, weight_offsets, weights, ring_len: 1 };
        }

        let scale = (dst_h as f64) / (src_h as f64);
        let filter_scale = scale.min(1.0);
        let support = 3.0 / filter_scale;
        let max_y = src_h.saturating_sub(1);

        for dy in 0..dst_h {
            let center = (dy as f64 + 0.5) / scale - 0.5;
            let sy0 = (center - support).floor().max(0.0) as usize;
            let sy1 = ((center + support).ceil().max(0.0) as usize).min(max_y).max(sy0);
            let off = weights.len();
            let mut sum = 0.0f64;
            for sy in sy0..=sy1 {
                let w = lanczos3_weight((sy as f64 - center) * filter_scale);
                weights.push(w as f32);
                sum += w;
            }
            if sum.abs() > 1e-12 {
                let inv = (1.0 / sum) as f32;
                for w in &mut weights[off..] {
                    *w *= inv;
                }
            } else if let Some(first) = weights.get_mut(off) {
                *first = 1.0;
            }
            y_start.push(sy0);
            y_end.push(sy1);
            weight_offsets.push(off);
        }

        // 计算任意源行 y 同时活跃的最大目标行数（严格保证 `dy % ring_len` 零冲突）
        let mut max_active = 1usize;
        let (mut lo, mut hi) = (0usize, 0usize);
        for sy in 0..src_h {
            while hi < dst_h && y_start[hi] <= sy {
                hi += 1;
            }
            while lo < hi && y_end[lo] < sy {
                lo += 1;
            }
            max_active = max_active.max(hi - lo);
        }

        Self { y_start, y_end, weight_offsets, weights, ring_len: max_active.max(1) }
    }
}

fn unpack_png_full_row_rgba(ct: png::ColorType, src: &[u8], w: usize, dst: &mut [u8]) {
    match ct {
        png::ColorType::Rgba => {
            let n = dst.len().min(src.len());
            dst[..n].copy_from_slice(&src[..n]);
        }
        png::ColorType::Rgb => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)).take(w) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(2)).take(w) {
                d[0] = s[0];
                d[1] = s[0];
                d[2] = s[0];
                d[3] = s[1];
            }
        }
        _ => {
            for (d, &g) in dst.chunks_exact_mut(4).zip(src.iter()).take(w) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
    }
}

fn finalize_vertical_row(acc_row: &[f32], has_alpha: bool, dst_row: &mut [u8]) {
    if has_alpha {
        for (dst, src) in dst_row.chunks_exact_mut(4).zip(acc_row.chunks_exact(4)) {
            let a = src[3].clamp(0.0, 255.0);
            if a <= 0.5 {
                dst.fill(0);
            } else if a >= 254.5 {
                dst[0] = src[0].round().clamp(0.0, 255.0) as u8;
                dst[1] = src[1].round().clamp(0.0, 255.0) as u8;
                dst[2] = src[2].round().clamp(0.0, 255.0) as u8;
                dst[3] = 255;
            } else {
                let inv = 255.0 / a;
                dst[0] = (src[0] * inv).round().clamp(0.0, 255.0) as u8;
                dst[1] = (src[1] * inv).round().clamp(0.0, 255.0) as u8;
                dst[2] = (src[2] * inv).round().clamp(0.0, 255.0) as u8;
                dst[3] = a.round().clamp(0.0, 255.0) as u8;
            }
        }
    } else {
        for (dst, src) in dst_row.chunks_exact_mut(4).zip(acc_row.chunks_exact(4)) {
            dst[0] = src[0].round().clamp(0.0, 255.0) as u8;
            dst[1] = src[1].round().clamp(0.0, 255.0) as u8;
            dst[2] = src[2].round().clamp(0.0, 255.0) as u8;
            dst[3] = 255;
        }
    }
}

/// 大尺寸非交错 SDR PNG 条带流式 Lanczos3 降采样（64KB 读盘 + <=2MB 条带缓冲 + 滚动行环，
/// 消除 8K PNG 450MB 全图峰值分配并支持每条带即时取消）。
pub(crate) fn decode_png_scaled_streaming<R: BufRead + Seek>(
    mut reader_in: R,
    target_edge: u32,
    min_pixels_threshold: u64,
    cancel: Option<&AtomicBool>,
    cancel_msg: &str,
) -> MiaoResult<PngStreamOutcome> {
    if target_edge == 0 {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }
    check_cancelled_msg(cancel, cancel_msg)?;

    let mut decoder = png::Decoder::new_with_limits(
        &mut reader_in,
        png::Limits { bytes: 64 * 1024 * 1024 },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = match decoder.read_info() {
        Ok(r) => r,
        Err(_) => return Ok(PngStreamOutcome::FallbackFullDecode),
    };

    if super::hdr::png3::is_hdr_png_info(reader.info()) || reader.info().interlaced {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }

    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }
    let px = validate_tile_source_dims(w, h, "PNG 流式降采样")?;
    if px < min_pixels_threshold || w.max(h) <= target_edge {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }

    let (ct, bd) = reader.output_color_type();
    if bd != png::BitDepth::Eight {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }
    let has_alpha = matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);
    let icc = png_icc_or_cicp(reader.info());
    let pre_orient = png_exif_orientation_opt(reader.info());

    let (tw, th) = fit_dimensions(w, h, target_edge);
    if tw == w && th == h {
        return Ok(PngStreamOutcome::FallbackFullDecode);
    }

    let (w_u, h_u, tw_u, th_u) = (w as usize, h as usize, tw as usize, th as usize);
    let row_bytes_src = w_u.saturating_mul(4);
    let strip_rows = (2 * 1024 * 1024 / row_bytes_src.max(1)).clamp(8, 64).min(h_u);
    let mut src_strip = vec![0u8; row_bytes_src * strip_rows];
    let mut h_strip = if tw_u != w_u {
        vec![0u8; tw_u * 4 * strip_rows]
    } else {
        Vec::new()
    };

    let vtable = VerticalLanczosTable::build(h_u, th_u);
    let row_floats = tw_u * 4;
    let mut ring = vec![0.0f32; vtable.ring_len * row_floats];
    let mut out_rgba = vec![0u8; tw_u * th_u * 4];
    let mul_div = MulDiv::new();

    let mut seen_transparency = false;
    let mut y = 0usize;
    let mut active_lo = 0usize;
    let mut active_hi = 0usize;

    while y < h_u {
        check_cancelled_msg(cancel, cancel_msg)?;
        let strip_y0 = y;
        let mut count = 0usize;
        while count < strip_rows && y < h_u {
            let Some(row) = reader
                .next_row()
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 流式解码失败: {e}")))?
            else {
                break;
            };
            let dst = &mut src_strip[count * row_bytes_src..(count + 1) * row_bytes_src];
            unpack_png_full_row_rgba(ct, row.data(), w_u, dst);
            count += 1;
            y += 1;
        }
        if count == 0 {
            break;
        }

        let used_src_bytes = count * row_bytes_src;
        if has_alpha && src_strip[..used_src_bytes].chunks_exact(4).any(|p| p[3] < 255) {
            seen_transparency = true;
            let mut fir = FirImage::from_slice_u8(
                w,
                count as u32,
                &mut src_strip[..used_src_bytes],
                PixelType::U8x4,
            )
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 条带预乘视图失败: {e}")))?;
            mul_div
                .multiply_alpha_inplace(&mut fir)
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 条带预乘 Alpha 失败: {e}")))?;
        }

        let horiz_rows: &[u8] = if tw_u != w_u {
            let used_dst_bytes = count * tw_u * 4;
            resize_rgba_strip_horizontal(
                &src_strip[..used_src_bytes],
                w,
                count as u32,
                &mut h_strip[..used_dst_bytes],
                tw,
            )?;
            &h_strip[..used_dst_bytes]
        } else {
            &src_strip[..used_src_bytes]
        };

        for r in 0..count {
            let sy = strip_y0 + r;
            let src_row = &horiz_rows[r * row_floats..(r + 1) * row_floats];
            while active_hi < th_u && vtable.y_start[active_hi] <= sy {
                active_hi += 1;
            }
            for dy in active_lo..active_hi {
                let w_idx = vtable.weight_offsets[dy] + (sy - vtable.y_start[dy]);
                let weight = vtable.weights[w_idx];
                let slot = (dy % vtable.ring_len) * row_floats;
                let acc_row = &mut ring[slot..slot + row_floats];
                for (d, &s) in acc_row.iter_mut().zip(src_row.iter()) {
                    *d += f32::from(s) * weight;
                }
                if sy == vtable.y_end[dy] {
                    finalize_vertical_row(
                        acc_row,
                        has_alpha && seen_transparency,
                        &mut out_rgba[dy * row_floats..(dy + 1) * row_floats],
                    );
                    acc_row.fill(0.0);
                }
            }
            while active_lo < active_hi && vtable.y_end[active_lo] <= sy {
                active_lo += 1;
            }
        }
    }

    // 处理截断 PNG 尾部尚未冲刷的目标行
    for dy in active_lo..active_hi {
        let slot = (dy % vtable.ring_len) * row_floats;
        let acc_row = &mut ring[slot..slot + row_floats];
        finalize_vertical_row(
            acc_row,
            has_alpha && seen_transparency,
            &mut out_rgba[dy * row_floats..(dy + 1) * row_floats],
        );
        acc_row.fill(0.0);
    }

    if w > 2048 {
        reset_tls_resizer_buffers();
    }

    drop(reader);
    let orient = pre_orient
        .or_else(|| probe_png_exif_orientation_stream(&mut reader_in))
        .unwrap_or(1);

    let img = apply_exif_orientation(
        DecodedImage::new_with_alpha(tw, th, out_rgba, has_alpha && seen_transparency)?,
        orient,
    );
    let (nw, nh) = if matches!(orient, 5..=8) { (h, w) } else { (w, h) };
    Ok(PngStreamOutcome::Decoded { image: img, natural_width: nw, natural_height: nh, icc })
}

/// 直接从文件流式降采样大 PNG（零全文件 `fs::read` 内存拷贝）。
pub(crate) fn decode_png_scaled_streaming_file(
    source: &Path,
    target_edge: u32,
    min_pixels_threshold: u64,
    cancel: Option<&AtomicBool>,
    cancel_msg: &str,
) -> MiaoResult<PngStreamOutcome> {
    let f = File::open(source)?;
    decode_png_scaled_streaming(
        BufReader::with_capacity(64 * 1024, f),
        target_edge,
        min_pixels_threshold,
        cancel,
        cancel_msg,
    )
}

/// 大 PNG 边读盘边哈希并流式降采样的结果载荷：`(image, natural_width, natural_height, icc, hash)`。
pub(crate) type PngStreamHashedResult = (DecodedImage, u32, u32, Option<Vec<u8>>, String);

/// 边读盘边流式计算 BLAKE3 哈希并降采样大 PNG（供缩略图引擎零全文件 `fs::read` 使用）。
pub(crate) fn decode_png_scaled_streaming_file_with_hash(
    source: &Path,
    target_edge: u32,
    min_pixels_threshold: u64,
    cancel: Option<&AtomicBool>,
    cancel_msg: &str,
) -> MiaoResult<Option<PngStreamHashedResult>> {
    let f = File::open(source)?;
    let mut hashing = HashingBufReader::new(f);
    match decode_png_scaled_streaming(
        &mut hashing,
        target_edge,
        min_pixels_threshold,
        cancel,
        cancel_msg,
    )? {
        PngStreamOutcome::Decoded { image, natural_width, natural_height, icc } => {
            check_cancelled_msg(cancel, cancel_msg)?;
            let hash = match hashing.finish_hash()? {
                Some((h, _)) => h,
                None => super::cache::content_hash_file(source, 0)?.0,
            };
            Ok(Some((image, natural_width, natural_height, icc, hash)))
        }
        PngStreamOutcome::FallbackFullDecode => Ok(None),
    }
}

/// 大图原始交错像素会话载荷：`(pixels, width, height, channels, icc)`。
pub(crate) type LargeRawImage = (Vec<u8>, u32, u32, usize, Option<Vec<u8>>);

#[inline]
fn div_round_u8(sum: u64, div: u64) -> u8 {
    sum.saturating_add(div / 2)
        .checked_div(div)
        .unwrap_or(0)
        .min(255) as u8
}

fn png_exif_orientation_opt(info: &png::Info<'_>) -> Option<u16> {
    info.exif_metadata
        .as_deref()
        .and_then(parse_tiff_orientation)
        .filter(|o| (1..=8).contains(o))
}

/// 通过 8 字节 PNG chunk 头与 `seek` 跳过 `IDAT`，扫描前置或位于 `IDAT` 之后的 `eXIf` 旋转方向标签。
pub(crate) fn probe_png_exif_orientation_stream<R: Read + Seek>(r: &mut R) -> Option<u16> {
    r.seek(io::SeekFrom::Start(0)).ok()?;
    let mut sig = [0u8; 8];
    r.read_exact(&mut sig).ok()?;
    if &sig != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut hdr = [0u8; 8];
    for _ in 0..65_536 {
        if r.read_exact(&mut hdr).is_err() {
            break;
        }
        let len = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
        let ctype = &hdr[4..8];
        if ctype == b"eXIf" {
            if (8..=256 * 1024).contains(&len) {
                let mut buf = vec![0u8; len as usize];
                r.read_exact(&mut buf).ok()?;
                return parse_tiff_orientation(&buf).filter(|o| (1..=8).contains(o));
            }
            return None;
        }
        if ctype == b"IEND" {
            break;
        }
        let skip = len.checked_add(4)?;
        let skip_i64 = i64::try_from(skip).ok()?;
        if r.seek(io::SeekFrom::Current(skip_i64)).is_err() {
            break;
        }
    }
    None
}

fn png_icc_or_cicp(info: &png::Info<'_>) -> Option<Vec<u8>> {
    info.icc_profile
        .as_ref()
        .map(|c| c.to_vec())
        .or_else(|| super::hdr::png3::cicp_wide_gamut_icc(info))
}

fn decode_png_interlaced_frame<R: BufRead + Seek>(
    reader: &mut png::Reader<R>,
    label: &str,
) -> MiaoResult<(Vec<u8>, usize)> {
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| MiaoError::DecodeFailed(format!("{label} 交错 PNG 缓冲尺寸溢出")))?;
    if buf_len > SESSION_CACHE_MAX_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "{label} 交错 PNG 帧缓冲超限：{buf_len} > {SESSION_CACHE_MAX_BYTES}"
        )));
    }
    let mut raw = vec![0u8; buf_len];
    let frame = reader
        .next_frame(&mut raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("{label} 交错 PNG 解码失败: {e}")))?;
    raw.truncate(frame.buffer_size());
    Ok((raw, frame.line_size))
}

/// 将已旋转坐标系下的瓦片矩形 `(x0, y0, tw, th)` 逆映射回未旋转源图坐标系 `(sx0, sy0, sw, sh)`。
fn inverse_orient_rect(
    w: u32,
    h: u32,
    x0: u32,
    y0: u32,
    tw: u32,
    th: u32,
    orient: u16,
) -> (u32, u32, u32, u32) {
    match orient {
        2 => (w.saturating_sub(x0.saturating_add(tw)), y0, tw, th),
        3 => (
            w.saturating_sub(x0.saturating_add(tw)),
            h.saturating_sub(y0.saturating_add(th)),
            tw,
            th,
        ),
        4 => (x0, h.saturating_sub(y0.saturating_add(th)), tw, th),
        5 => (y0, x0, th, tw),
        6 => (y0, h.saturating_sub(x0.saturating_add(tw)), th, tw),
        7 => (
            w.saturating_sub(y0.saturating_add(th)),
            h.saturating_sub(x0.saturating_add(tw)),
            th,
            tw,
        ),
        8 => (w.saturating_sub(y0.saturating_add(th)), x0, th, tw),
        _ => (x0, y0, tw, th),
    }
}

#[inline]
fn flush_png_overview_row(
    dy: usize,
    tw_u: usize,
    has_alpha: bool,
    row_acc: &mut [[u64; 5]],
    rgba: &mut [u8],
) {
    let dst_row = &mut rgba[dy * tw_u * 4..(dy + 1) * tw_u * 4];
    for (dst, b) in dst_row.chunks_exact_mut(4).zip(row_acc.iter_mut()) {
        let cnt = b[4].max(1);
        if has_alpha {
            let a_sum = b[3];
            dst[0] = div_round_u8(b[0], a_sum);
            dst[1] = div_round_u8(b[1], a_sum);
            dst[2] = div_round_u8(b[2], a_sum);
            dst[3] = div_round_u8(a_sum, cnt);
        } else {
            dst[0] = div_round_u8(b[0], cnt);
            dst[1] = div_round_u8(b[1], cnt);
            dst[2] = div_round_u8(b[2], cnt);
            dst[3] = 255;
        }
        *b = [0; 5];
    }
}

/// PNG 逐行流式鸟瞰降采样（非交错走 `next_row()` + 单行累加器仅占 ~80 KB；Adam7 交错图安全回退受限 `next_frame()`）。
pub(crate) fn decode_png_overview_streaming<R: BufRead + Seek>(
    mut reader_in: R,
    max_edge: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(DecodedImage, u32, u32, Option<Vec<u8>>)> {
    let mut decoder = png::Decoder::new_with_limits(
        &mut reader_in,
        png::Limits { bytes: SESSION_CACHE_MAX_BYTES },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 鸟瞰读取头失败: {e}")))?;
    let (w, h) = (reader.info().width, reader.info().height);
    validate_tile_source_dims(w, h, "PNG 鸟瞰")?;
    let icc = png_icc_or_cicp(reader.info());
    let pre_orient = png_exif_orientation_opt(reader.info());
    let interlaced = reader.info().interlaced;
    let (tw, th) = fit_dimensions(w, h, max_edge);

    let (w_u, h_u, tw_u, th_u) = (w as usize, h as usize, tw as usize, th as usize);
    // dy = y * th / h 严格单调递增，仅需 1 行累加缓冲（tw=2048 仅 ~80 KB，彻底消除 160–671 MiB 二维累加表）
    let mut row_acc = vec![[0u64; 5]; tw_u];
    let mut rgba = vec![0u8; tw_u * th_u * 4];
    let mut cur_dy = 0usize;
    let ct = reader.output_color_type().0;
    let has_alpha = matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);

    if interlaced {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let (raw, line_size) = decode_png_interlaced_frame(&mut reader, "PNG 鸟瞰")?;
        for y in 0..h_u {
            if y % 256 == 0 {
                check_cancelled_msg(cancel, CANCEL_MSG)?;
            }
            let row_start = y * line_size;
            let Some(row_data) = raw.get(row_start..row_start + line_size) else {
                break;
            };
            let dy = (y * th_u / h_u).min(th_u - 1);
            if dy != cur_dy {
                for flush_dy in cur_dy..dy {
                    flush_png_overview_row(flush_dy, tw_u, has_alpha, &mut row_acc, &mut rgba);
                }
                cur_dy = dy;
            }
            accumulate_png_row(ct, row_data, w_u, tw_u, &mut row_acc);
        }
    } else {
        let mut y = 0usize;
        while let Some(row) = reader
            .next_row()
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 流式鸟瞰解码失败: {e}")))?
        {
            if y % 256 == 0 {
                check_cancelled_msg(cancel, CANCEL_MSG)?;
            }
            let dy = (y * th_u / h_u).min(th_u - 1);
            if dy != cur_dy {
                for flush_dy in cur_dy..dy {
                    flush_png_overview_row(flush_dy, tw_u, has_alpha, &mut row_acc, &mut rgba);
                }
                cur_dy = dy;
            }
            accumulate_png_row(ct, row.data(), w_u, tw_u, &mut row_acc);
            y += 1;
            if y >= h_u {
                break;
            }
        }
    }

    for flush_dy in cur_dy..th_u {
        flush_png_overview_row(flush_dy, tw_u, has_alpha, &mut row_acc, &mut rgba);
    }
    drop(reader);
    let orient = pre_orient
        .or_else(|| probe_png_exif_orientation_stream(&mut reader_in))
        .unwrap_or(1);
    let img = apply_exif_orientation(DecodedImage::new_with_alpha(tw, th, rgba, has_alpha)?, orient);
    let (nw, nh) = if matches!(orient, 5..=8) { (h, w) } else { (w, h) };
    Ok((img, nw, nh, icc))
}

#[inline]
fn add_bucket(b: &mut [u64; 5], r: u64, g: u64, bl: u64, a: u64) {
    b[0] += r;
    b[1] += g;
    b[2] += bl;
    b[3] += a;
    b[4] += 1;
}

fn accumulate_png_row(ct: png::ColorType, data: &[u8], w_u: usize, tw_u: usize, row_dst: &mut [[u64; 5]]) {
    match ct {
        png::ColorType::Rgba => {
            for (x, px) in data.chunks_exact(4).take(w_u).enumerate() {
                let a = u64::from(px[3]);
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], u64::from(px[0]) * a, u64::from(px[1]) * a, u64::from(px[2]) * a, a);
            }
        }
        png::ColorType::Rgb => {
            for (x, px) in data.chunks_exact(3).take(w_u).enumerate() {
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], u64::from(px[0]), u64::from(px[1]), u64::from(px[2]), 255);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (x, px) in data.chunks_exact(2).take(w_u).enumerate() {
                let (g, a) = (u64::from(px[0]), u64::from(px[1]));
                let ga = g * a;
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], ga, ga, ga, a);
            }
        }
        _ => {
            for (x, &gv) in data.iter().take(w_u).enumerate() {
                let g = u64::from(gv);
                add_bucket(&mut row_dst[(x * tw_u / w_u).min(tw_u - 1)], g, g, g, 255);
            }
        }
    }
}

/// 巨型 PNG 零全图内存逐行流式裁切单块瓦片（自动支持 Adam7 交错图与 EXIF Orientation）。
pub(crate) fn decode_png_tile_streaming<R: BufRead + Seek>(
    mut reader_in: R,
    x0: u32,
    y0: u32,
    tw: u32,
    th: u32,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<(DecodedImage, Option<Vec<u8>>)> {
    let stream_orient = probe_png_exif_orientation_stream(&mut reader_in);
    reader_in.seek(io::SeekFrom::Start(0))?;
    let mut decoder = png::Decoder::new_with_limits(
        reader_in,
        png::Limits { bytes: SESSION_CACHE_MAX_BYTES },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 瓦片头失败: {e}")))?;
    let (w, h) = (reader.info().width, reader.info().height);
    validate_tile_source_dims(w, h, "PNG 瓦片")?;
    let icc = png_icc_or_cicp(reader.info());
    let orient = png_exif_orientation_opt(reader.info())
        .or(stream_orient)
        .unwrap_or(1);
    let interlaced = reader.info().interlaced;
    let ct = reader.output_color_type().0;
    let has_alpha = matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha);

    let (sx0, sy0, sw, sh) = inverse_orient_rect(w, h, x0, y0, tw, th, orient);
    let mut rgba = vec![0u8; (sw as usize) * (sh as usize) * 4];
    let (sy1, sx0_u, sw_u) = (sy0.saturating_add(sh), sx0 as usize, sw as usize);

    if interlaced {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let (raw, line_size) = decode_png_interlaced_frame(&mut reader, "PNG 瓦片")?;
        for y in sy0..sy1.min(h) {
            let row_start = (y as usize) * line_size;
            let Some(row_data) = raw.get(row_start..row_start + line_size) else {
                break;
            };
            let dst = &mut rgba[((y - sy0) as usize) * sw_u * 4..((y - sy0 + 1) as usize) * sw_u * 4];
            unpack_png_row_slice(ct, row_data, sx0_u, sw_u, dst);
        }
    } else {
        let mut y = 0u32;
        while let Some(row) = reader
            .next_row()
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 流式瓦片失败: {e}")))?
        {
            if y % 256 == 0 {
                check_cancelled_msg(cancel, CANCEL_MSG)?;
            }
            if y >= sy1 {
                break;
            }
            if y >= sy0 {
                let dst = &mut rgba[((y - sy0) as usize) * sw_u * 4..((y - sy0 + 1) as usize) * sw_u * 4];
                unpack_png_row_slice(ct, row.data(), sx0_u, sw_u, dst);
            }
            y += 1;
        }
    }
    let raw_tile = DecodedImage::new_with_alpha(sw, sh, rgba, has_alpha)?;
    Ok((apply_exif_orientation(raw_tile, orient), icc))
}

/// 将预算内（`<= 256 MB`）的大图 PNG 解码装入单槽瓦片会话缓存（兼容 Adam7 交错图与 EXIF Orientation）。
pub(crate) fn decode_png_full_for_session<R: BufRead + Seek>(
    mut reader_in: R,
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    let mut decoder = png::Decoder::new_with_limits(
        &mut reader_in,
        png::Limits { bytes: SESSION_CACHE_MAX_BYTES },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG 会话头失败: {e}")))?;
    let (w, h) = (reader.info().width, reader.info().height);
    validate_tile_source_dims(w, h, "PNG 会话")?;
    let icc = png_icc_or_cicp(reader.info());
    let pre_orient = png_exif_orientation_opt(reader.info());
    let interlaced = reader.info().interlaced;
    let ct = reader.output_color_type().0;
    let ch = if matches!(ct, png::ColorType::Rgba | png::ColorType::GrayscaleAlpha) { 4 } else { 3 };
    let total_bytes = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(ch))
        .ok_or_else(|| MiaoError::DecodeFailed("PNG 会话缓冲长度溢出".into()))?;
    if total_bytes > SESSION_CACHE_MAX_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "PNG 会话缓冲超限：{total_bytes} > {SESSION_CACHE_MAX_BYTES}"
        )));
    }
    let mut pixels = vec![0u8; total_bytes];

    let copy_row = |data: &[u8], dst: &mut [u8]| match (ct, ch) {
        (png::ColorType::Rgba, 4) | (png::ColorType::Rgb, 3) => {
            let copy_len = dst.len().min(data.len());
            dst[..copy_len].copy_from_slice(&data[..copy_len]);
        }
        (png::ColorType::GrayscaleAlpha, 4) => {
            for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(2)) {
                d.copy_from_slice(&[s[0], s[0], s[0], s[1]]);
            }
        }
        _ => {
            for (d, &g) in dst.chunks_exact_mut(3).zip(data.iter()) {
                d.copy_from_slice(&[g, g, g]);
            }
        }
    };

    if interlaced {
        check_cancelled_msg(cancel, CANCEL_MSG)?;
        let (raw, line_size) = decode_png_interlaced_frame(&mut reader, "PNG 会话")?;
        for y in 0..(h as usize) {
            if y % 256 == 0 {
                check_cancelled_msg(cancel, CANCEL_MSG)?;
            }
            let row_start = y * line_size;
            let Some(data) = raw.get(row_start..row_start + line_size) else {
                break;
            };
            let dst = &mut pixels[y * (w as usize) * ch..(y + 1) * (w as usize) * ch];
            copy_row(data, dst);
        }
    } else {
        let mut y = 0usize;
        while let Some(row) = reader
            .next_row()
            .map_err(|e| MiaoError::DecodeFailed(format!("PNG 会话解码失败: {e}")))?
        {
            if y % 256 == 0 {
                check_cancelled_msg(cancel, CANCEL_MSG)?;
            }
            let dst = &mut pixels[y * (w as usize) * ch..(y + 1) * (w as usize) * ch];
            copy_row(row.data(), dst);
            y += 1;
            if y >= h as usize {
                break;
            }
        }
    }
    drop(reader);
    let orient = pre_orient
        .or_else(|| probe_png_exif_orientation_stream(&mut reader_in))
        .unwrap_or(1);
    let (pixels, ow, oh) = orient_interleaved(pixels, w, h, ch, orient);
    Ok((pixels, ow, oh, ch, icc))
}

fn unpack_png_row_slice(ct: png::ColorType, data: &[u8], x0: usize, tw: usize, dst: &mut [u8]) {
    match ct {
        png::ColorType::Rgba => {
            let start = x0 * 4;
            let end = (start + tw * 4).min(data.len());
            if start < end {
                dst[..end - start].copy_from_slice(&data[start..end]);
            }
        }
        png::ColorType::Rgb => {
            for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(3).skip(x0)).take(tw) {
                d.copy_from_slice(&[s[0], s[1], s[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (d, s) in dst.chunks_exact_mut(4).zip(data.chunks_exact(2).skip(x0)).take(tw) {
                d.copy_from_slice(&[s[0], s[0], s[0], s[1]]);
            }
        }
        _ => {
            for (d, &g) in dst.chunks_exact_mut(4).zip(data.iter().skip(x0)).take(tw) {
                d.copy_from_slice(&[g, g, g, 255]);
            }
        }
    }
}

pub(crate) fn decode_jpeg_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    if scan_jpeg_headers_once(bytes).is_progressive_bomb_with_limits(
        MAX_TILE_SOURCE_DIM,
        MAX_TILE_SOURCE_PIXELS as usize,
        MAX_DECODE_ALLOC_BYTES,
    ) {
        return Err(MiaoError::DecodeFailed(
            "大图渐进式 JPEG DCT 系数缓冲超出安全上限，已拒绝解码".into(),
        ));
    }
    let opts = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(MAX_TILE_SOURCE_DIM as usize)
        .set_max_height(MAX_TILE_SOURCE_DIM as usize);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers()
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 JPEG 头部失败: {e:?}")))?;
    let info = dec.info().ok_or_else(|| MiaoError::DecodeFailed("大图 JPEG 缺少尺寸".into()))?;
    let (w, h) = (u32::from(info.width), u32::from(info.height));
    let px = validate_tile_source_dims(w, h, "大图 JPEG")? as usize;
    let est_ch = if matches!(dec.input_colorspace(), Some(ColorSpace::CMYK | ColorSpace::YCCK)) {
        4usize
    } else {
        3usize
    };
    if px.saturating_mul(est_ch) > SESSION_CACHE_MAX_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "大图 JPEG（{w}×{h}）像素缓冲超出会话预算上限（{} MiB）",
            SESSION_CACHE_MAX_BYTES / (1024 * 1024)
        )));
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;

    let icc = resolve_jpeg_rgb_icc(bytes, dec.icc_profile());
    let (pixels, ch, final_icc) = match dec.input_colorspace() {
        Some(cs @ (ColorSpace::CMYK | ColorSpace::YCCK)) => {
            let is_ycck = matches!(cs, ColorSpace::YCCK);
            let (raw, _, _, _) = decode_jpeg_cmyk_raw(bytes, is_ycck, None, MAX_TILE_SOURCE_DIM)?;
            let rgba = color_core::convert_cmyk8_to_srgb8(&raw, None, icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        _ => {
            let mut rgb = dec
                .decode()
                .map_err(|e| MiaoError::DecodeFailed(format!("大图 JPEG 解码失败: {e:?}")))?;
            if rgb.len() < px * 3 {
                return Err(MiaoError::DecodeFailed("大图 JPEG 像素缓冲不足".into()));
            }
            rgb.truncate(px * 3);
            (rgb, 3, icc)
        }
    };
    let orient = extract_exif_orientation(ImageFormat::Jpeg, bytes);
    let (pixels, ow, oh) = orient_interleaved(pixels, w, h, ch, orient);
    Ok((pixels, ow, oh, ch, final_icc))
}

pub(crate) fn decode_tiff_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    let mut dec = open_tiff_decoder(bytes, SESSION_CACHE_MAX_BYTES)
        .ok_or_else(|| MiaoError::DecodeFailed("大图 TIFF 头部失败".into()))?;
    let (w, h) = dec.dimensions().map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let px = validate_tile_source_dims(w, h, "大图 TIFF")? as usize;
    let ct = dec
        .colortype()
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 TIFF 色彩类型读取失败: {e}")))?;
    let out_ch = match ct {
        TiffColorType::RGB(_) | TiffColorType::Gray(_) => 3usize,
        _ => 4usize,
    };
    if px.saturating_mul(out_ch) > SESSION_CACHE_MAX_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "大图 TIFF（{w}×{h}）像素缓冲超出会话预算上限（{} MiB）",
            SESSION_CACHE_MAX_BYTES / (1024 * 1024)
        )));
    }
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    let icc = read_tiff_icc(&mut dec);
    let res = dec
        .read_image()
        .map_err(|e| MiaoError::DecodeFailed(format!("大图 TIFF 解码失败: {e}")))?;
    let (pixels, ch, final_icc) = match (ct, res) {
        (TiffColorType::CMYK(8), DecodingResult::U8(raw)) if raw.len() >= px * 4 => {
            let rgba = color_core::convert_cmyk8_to_srgb8(&raw[..px * 4], None, icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        (TiffColorType::CMYKA(8), DecodingResult::U8(raw)) if raw.len() >= px * 5 => {
            let (cmyk, alpha) = split_interleaved_alpha(&raw, px, 4);
            let rgba = color_core::convert_cmyk8_to_srgb8(&cmyk, Some(&alpha), icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        (TiffColorType::CMYK(16), DecodingResult::U16(raw)) if raw.len() >= px * 4 => {
            let rgba = color_core::convert_cmyk16_to_srgb8(&raw[..px * 4], None, icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        (TiffColorType::CMYKA(16), DecodingResult::U16(raw)) if raw.len() >= px * 5 => {
            let (cmyk, alpha16) = split_interleaved_alpha(&raw, px, 4);
            let alpha: Vec<u8> = alpha16.into_iter().map(|v| (v >> 8) as u8).collect();
            let rgba = color_core::convert_cmyk16_to_srgb8(&cmyk, Some(&alpha), icc.as_deref())
                .map_err(MiaoError::DecodeFailed)?;
            (rgba, 4, None)
        }
        (TiffColorType::RGBA(8), DecodingResult::U8(mut raw)) if raw.len() >= px * 4 => {
            raw.truncate(px * 4);
            (raw, 4, icc)
        }
        (TiffColorType::RGB(8), DecodingResult::U8(mut raw)) if raw.len() >= px * 3 => {
            raw.truncate(px * 3);
            (raw, 3, icc)
        }
        (TiffColorType::Gray(8), DecodingResult::U8(raw)) if raw.len() >= px => {
            let mut rgb = Vec::with_capacity(px * 3);
            for &g in &raw[..px] {
                rgb.extend_from_slice(&[g, g, g]);
            }
            (rgb, 3, None)
        }
        (TiffColorType::GrayA(8), DecodingResult::U8(raw)) if raw.len() >= px * 2 => {
            let mut rgba = Vec::with_capacity(px * 4);
            for p in raw[..px * 2].chunks_exact(2) {
                rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
            (rgba, 4, None)
        }
        (TiffColorType::RGBA(16), DecodingResult::U16(raw)) if raw.len() >= px * 4 => {
            let mut rgba = Vec::with_capacity(px * 4);
            for &v in &raw[..px * 4] {
                rgba.push((v >> 8) as u8);
            }
            (rgba, 4, icc)
        }
        (TiffColorType::RGB(16), DecodingResult::U16(raw)) if raw.len() >= px * 3 => {
            let mut rgb = Vec::with_capacity(px * 3);
            for &v in &raw[..px * 3] {
                rgb.push((v >> 8) as u8);
            }
            (rgb, 3, icc)
        }
        _ => return Err(MiaoError::DecodeFailed("大图 TIFF 暂不支持该样本格式".into())),
    };
    let orient = extract_exif_orientation(ImageFormat::Tiff, bytes);
    let (pixels, ow, oh) = orient_interleaved(pixels, w, h, ch, orient);
    Ok((pixels, ow, oh, ch, final_icc))
}

pub(crate) fn decode_webp_large_raw(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> MiaoResult<LargeRawImage> {
    check_cancelled_msg(cancel, CANCEL_MSG)?;
    if let Some((pw, ph)) = super::router::webp_dimensions(bytes) {
        let px = validate_tile_source_dims(pw, ph, "大图 WebP")? as usize;
        if px.saturating_mul(4) > SESSION_CACHE_MAX_BYTES {
            return Err(MiaoError::DecodeFailed(format!(
                "大图 WebP（{pw}×{ph}）像素缓冲超出会话预算上限（{} MiB）",
                SESSION_CACHE_MAX_BYTES / (1024 * 1024)
            )));
        }
    }
    let icc = color_core::extract_webp_icc(bytes);
    let wimg = webp::Decoder::new(bytes)
        .decode()
        .ok_or_else(|| MiaoError::DecodeFailed("大图 WebP 解码失败".into()))?;
    let (w, h) = (wimg.width(), wimg.height());
    let px = validate_tile_source_dims(w, h, "大图 WebP")? as usize;
    let raw = &*wimg;
    let (pixels, ch) = if raw.len() >= px * 4 {
        (raw[..px * 4].to_vec(), 4)
    } else if raw.len() >= px * 3 {
        (raw[..px * 3].to_vec(), 3)
    } else {
        return Err(MiaoError::DecodeFailed("大图 WebP 像素缓冲不足".into()));
    };
    let orient = extract_exif_orientation(ImageFormat::WebP, bytes);
    let (pixels, ow, oh) = orient_interleaved(pixels, w, h, ch, orient);
    Ok((pixels, ow, oh, ch, icc))
}

pub(crate) fn box_downsample_interleaved(
    src: &[u8],
    w: u32,
    h: u32,
    ch: usize,
    max_edge: u32,
) -> MiaoResult<DecodedImage> {
    const PAR_PIXEL_THRESHOLD: usize = 65_536;
    let (tw, th) = fit_dimensions(w, h, max_edge);
    let (w_u, h_u, tw_u, th_u) = (w as usize, h as usize, tw as usize, th as usize);
    let mut rgba = vec![0u8; tw_u * th_u * 4];
    let has_alpha = ch == 4;

    let process_row = |(dy, dst_row): (usize, &mut [u8])| {
        let y0 = dy * h_u / th_u;
        let y1 = ((dy + 1) * h_u / th_u).max(y0 + 1).min(h_u);
        for (dx, dst_px) in dst_row.chunks_exact_mut(4).enumerate() {
            let x0 = dx * w_u / tw_u;
            let x1 = ((dx + 1) * w_u / tw_u).max(x0 + 1).min(w_u);
            if has_alpha {
                // 预乘 Alpha 加权平均：消除透明背景脏 RGB 渗入半透明边缘产生黑/白边晕
                let (mut r, mut g, mut b, mut a_sum, mut cnt) = (0u64, 0u64, 0u64, 0u64, 0u64);
                for sy in y0..y1 {
                    let row = sy * w_u * 4;
                    for sx in x0..x1 {
                        let o = row + sx * 4;
                        let a = u64::from(src[o + 3]);
                        r += u64::from(src[o]) * a;
                        g += u64::from(src[o + 1]) * a;
                        b += u64::from(src[o + 2]) * a;
                        a_sum += a;
                        cnt += 1;
                    }
                }
                let c = cnt.max(1);
                if a_sum > 0 {
                    dst_px[0] = div_round_u8(r, a_sum);
                    dst_px[1] = div_round_u8(g, a_sum);
                    dst_px[2] = div_round_u8(b, a_sum);
                    dst_px[3] = div_round_u8(a_sum, c);
                } else {
                    dst_px.fill(0);
                }
            } else {
                let (mut r, mut g, mut b, mut cnt) = (0u64, 0u64, 0u64, 0u64);
                for sy in y0..y1 {
                    let row = sy * w_u * ch;
                    for sx in x0..x1 {
                        let o = row + sx * ch;
                        r += u64::from(src[o]);
                        g += u64::from(src[o + 1]);
                        b += u64::from(src[o + 2]);
                        cnt += 1;
                    }
                }
                let c = cnt.max(1);
                dst_px[0] = div_round_u8(r, c);
                dst_px[1] = div_round_u8(g, c);
                dst_px[2] = div_round_u8(b, c);
                dst_px[3] = 255;
            }
        }
    };

    if w_u.saturating_mul(h_u) >= PAR_PIXEL_THRESHOLD || tw_u.saturating_mul(th_u) >= PAR_PIXEL_THRESHOLD {
        rgba.par_chunks_exact_mut(tw_u * 4)
            .enumerate()
            .for_each(process_row);
    } else {
        rgba.chunks_exact_mut(tw_u * 4)
            .enumerate()
            .for_each(process_row);
    }

    DecodedImage::new_with_alpha(tw, th, rgba, has_alpha)
}
