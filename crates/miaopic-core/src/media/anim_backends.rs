//! 流式双缓冲动图格式后端实现（GIF / APNG / 动图 WebP）。

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use gif::{DecodeOptions as GifOptions, DisposalMethod};
use image_webp::{DecodingError as WebpError, WebPDecoder};
use png::{BlendOp, ColorType as PngColorType, DisposeOp, Transformations};

use crate::error::{MiaoError, MiaoResult};

use super::anim::DEFAULT_FRAME_DELAY_MS;
use super::decode::{validate_decode_dims, DecodedImage};

pub(super) struct RawAnimFrame {
    pub image: DecodedImage,
    pub delay_ms: u32,
    pub frame_index: u32,
    pub frame_count: u32,
    pub icc: Option<Vec<u8>>,
}

pub(super) struct GifStream {
    decoder: gif::Decoder<BufReader<File>>,
    width: u32,
    height: u32,
    canvas: Vec<u8>,
    prev_canvas: Vec<u8>,
    pending_dispose: DisposalMethod,
    prev_rect: (u32, u32, u32, u32),
    frame_index: u32,
}

impl GifStream {
    pub(super) fn open(path: &Path) -> MiaoResult<Self> {
        let mut opts = GifOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let decoder = opts
            .read_info(BufReader::new(File::open(path)?))
            .map_err(|e| MiaoError::DecodeFailed(format!("打开 GIF 动图流失败: {e}")))?;
        let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
        let px = validate_decode_dims(w, h, "GIF 动图")?;
        Ok(Self {
            decoder,
            width: w,
            height: h,
            canvas: vec![0u8; px * 4],
            prev_canvas: vec![0u8; px * 4],
            pending_dispose: DisposalMethod::Any,
            prev_rect: (0, 0, w, h),
            frame_index: 0,
        })
    }

    pub(super) fn next_frame(&mut self) -> MiaoResult<Option<RawAnimFrame>> {
        match self.pending_dispose {
            DisposalMethod::Background => clear_rect(&mut self.canvas, self.width, self.prev_rect),
            DisposalMethod::Previous => self.canvas.copy_from_slice(&self.prev_canvas),
            DisposalMethod::Any | DisposalMethod::Keep => {}
        }
        let Some(frame) = self
            .decoder
            .read_next_frame()
            .map_err(|e| MiaoError::DecodeFailed(format!("GIF 帧解码失败: {e}")))?
        else {
            return Ok(None);
        };
        if frame.dispose == DisposalMethod::Previous {
            self.prev_canvas.copy_from_slice(&self.canvas);
        }
        let rect = (
            u32::from(frame.left),
            u32::from(frame.top),
            u32::from(frame.width),
            u32::from(frame.height),
        );
        blit_rgba_over(&mut self.canvas, self.width, self.height, &frame.buffer, rect, true);
        self.pending_dispose = frame.dispose;
        self.prev_rect = rect;
        let idx = self.frame_index;
        self.frame_index = self.frame_index.saturating_add(1);
        Ok(Some(RawAnimFrame {
            image: DecodedImage::new(self.width, self.height, self.canvas.clone())?,
            delay_ms: u32::from(frame.delay) * 10,
            frame_index: idx,
            frame_count: 0,
            icc: None,
        }))
    }
}

pub(super) struct ApngStream {
    reader: png::Reader<BufReader<File>>,
    width: u32,
    height: u32,
    frame_count: u32,
    icc: Option<Vec<u8>>,
    canvas: Vec<u8>,
    prev_canvas: Vec<u8>,
    pending_dispose: DisposeOp,
    prev_rect: (u32, u32, u32, u32),
    frame_index: u32,
}

impl ApngStream {
    pub(super) fn open(path: &Path) -> MiaoResult<Self> {
        let mut dec = png::Decoder::new(BufReader::new(File::open(path)?));
        dec.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
        let reader = dec
            .read_info()
            .map_err(|e| MiaoError::DecodeFailed(format!("打开 APNG 流失败: {e}")))?;
        let info = reader.info();
        let (w, h) = (info.width, info.height);
        let px = validate_decode_dims(w, h, "APNG 动图")?;
        let frame_count = info.animation_control().map_or(1, |ac| ac.num_frames);
        let icc = info.icc_profile.as_ref().map(|c| c.to_vec());
        Ok(Self {
            reader,
            width: w,
            height: h,
            frame_count,
            icc,
            canvas: vec![0u8; px * 4],
            prev_canvas: vec![0u8; px * 4],
            pending_dispose: DisposeOp::None,
            prev_rect: (0, 0, w, h),
            frame_index: 0,
        })
    }

    pub(super) fn next_frame(&mut self) -> MiaoResult<Option<RawAnimFrame>> {
        if self.frame_index >= self.frame_count {
            return Ok(None);
        }
        match self.pending_dispose {
            DisposeOp::Background => clear_rect(&mut self.canvas, self.width, self.prev_rect),
            DisposeOp::Previous => self.canvas.copy_from_slice(&self.prev_canvas),
            DisposeOp::None => {}
        }
        let Some(buf_len) = self.reader.output_buffer_size() else {
            return Ok(None);
        };
        let mut raw = vec![0u8; buf_len];
        let Ok(out_info) = self.reader.next_frame(&mut raw) else {
            return Ok(None);
        };
        let (fx, fy, fw, fh, dispose, blend, delay_ms) = match self.reader.info().frame_control() {
            Some(c) => {
                let den = if c.delay_den == 0 { 100u32 } else { u32::from(c.delay_den) };
                let ms = (u32::from(c.delay_num) * 1000) / den;
                (c.x_offset, c.y_offset, c.width, c.height, c.dispose_op, c.blend_op, ms)
            }
            None => (0, 0, out_info.width, out_info.height, DisposeOp::None, BlendOp::Source, DEFAULT_FRAME_DELAY_MS),
        };
        if dispose == DisposeOp::Previous {
            self.prev_canvas.copy_from_slice(&self.canvas);
        }
        let frame_rgba = expand_png_frame_to_rgba(&raw[..out_info.buffer_size()], out_info.color_type);
        let rect = (fx, fy, fw, fh);
        blit_rgba_over(&mut self.canvas, self.width, self.height, &frame_rgba, rect, blend == BlendOp::Over);
        self.pending_dispose = dispose;
        self.prev_rect = rect;
        let idx = self.frame_index;
        self.frame_index = self.frame_index.saturating_add(1);
        Ok(Some(RawAnimFrame {
            image: DecodedImage::new(self.width, self.height, self.canvas.clone())?,
            delay_ms,
            frame_index: idx,
            frame_count: self.frame_count,
            icc: self.icc.clone(),
        }))
    }
}

pub(super) struct WebpStream {
    decoder: WebPDecoder<BufReader<File>>,
    width: u32,
    height: u32,
    has_alpha: bool,
    frame_count: u32,
    icc: Option<Vec<u8>>,
    frame_buf: Vec<u8>,
    frame_index: u32,
}

impl WebpStream {
    pub(super) fn open(path: &Path) -> MiaoResult<Self> {
        let mut dec = WebPDecoder::new(BufReader::new(File::open(path)?))
            .map_err(|e| MiaoError::DecodeFailed(format!("打开 WebP 动图流失败: {e}")))?;
        let (w, h) = dec.dimensions();
        validate_decode_dims(w, h, "WebP 动图")?;
        if !dec.is_animated() {
            return Err(MiaoError::UnsupportedFormat("该 WebP 为静态图，无需流式动图解码".into()));
        }
        let has_alpha = dec.has_alpha();
        let frame_count = dec.num_frames();
        let icc = dec.icc_profile().ok().flatten();
        let buf_len = dec
            .output_buffer_size()
            .ok_or_else(|| MiaoError::DecodeFailed("WebP 动图帧缓冲大小溢出".into()))?;
        Ok(Self {
            decoder: dec,
            width: w,
            height: h,
            has_alpha,
            frame_count,
            icc,
            frame_buf: vec![0u8; buf_len],
            frame_index: 0,
        })
    }

    pub(super) fn next_frame(&mut self) -> MiaoResult<Option<RawAnimFrame>> {
        match self.decoder.read_frame(&mut self.frame_buf) {
            Ok(delay_ms) => {
                let rgba = if self.has_alpha {
                    self.frame_buf.clone()
                } else {
                    let mut out = Vec::with_capacity((self.width as usize) * (self.height as usize) * 4);
                    for rgb in self.frame_buf.chunks_exact(3) {
                        out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                    }
                    out
                };
                let idx = self.frame_index;
                self.frame_index = self.frame_index.saturating_add(1);
                Ok(Some(RawAnimFrame {
                    image: DecodedImage::new_with_alpha(self.width, self.height, rgba, self.has_alpha)?,
                    delay_ms,
                    frame_index: idx,
                    frame_count: self.frame_count,
                    icc: self.icc.clone(),
                }))
            }
            Err(WebpError::NoMoreFrames) => Ok(None),
            Err(e) => Err(MiaoError::DecodeFailed(format!("WebP 动图帧解码失败: {e}"))),
        }
    }
}

fn clear_rect(canvas: &mut [u8], cw: u32, rect: (u32, u32, u32, u32)) {
    let (rx, ry, rw, rh) = rect;
    let cw_u = cw as usize;
    let ch_u = canvas.len() / (cw_u * 4);
    for y in (ry as usize)..((ry + rh) as usize).min(ch_u) {
        let start = (y * cw_u + (rx as usize).min(cw_u)) * 4;
        let end = (y * cw_u + ((rx + rw) as usize).min(cw_u)) * 4;
        if start < end {
            canvas[start..end].fill(0);
        }
    }
}

fn blit_rgba_over(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    src: &[u8],
    rect: (u32, u32, u32, u32),
    blend_over: bool,
) {
    let (rx, ry, rw, rh) = rect;
    let (cw_u, ch_u, rw_u) = (cw as usize, ch as usize, rw as usize);
    for sy in 0..(rh as usize) {
        let dy = (ry as usize) + sy;
        if dy >= ch_u {
            break;
        }
        for sx in 0..rw_u {
            let dx = (rx as usize) + sx;
            if dx >= cw_u {
                break;
            }
            let so = (sy * rw_u + sx) * 4;
            let doff = (dy * cw_u + dx) * 4;
            if so + 4 > src.len() || doff + 4 > canvas.len() {
                continue;
            }
            let sa = src[so + 3];
            if !blend_over || sa == 255 {
                canvas[doff..doff + 4].copy_from_slice(&src[so..so + 4]);
            } else if sa > 0 {
                let da = u32::from(canvas[doff + 3]);
                let sa_u = u32::from(sa);
                let inv_sa = 255 - sa_u;
                let out_a = sa_u * 255 + da * inv_sa;
                for c in 0..3 {
                    let num = u32::from(src[so + c]) * sa_u * 255 + u32::from(canvas[doff + c]) * da * inv_sa;
                    canvas[doff + c] = num.checked_div(out_a).unwrap_or(0).min(255) as u8;
                }
                canvas[doff + 3] = ((out_a + 127) / 255).min(255) as u8;
            }
        }
    }
}

fn expand_png_frame_to_rgba(raw: &[u8], ct: PngColorType) -> Vec<u8> {
    match ct {
        PngColorType::Rgba => raw.to_vec(),
        PngColorType::Rgb => {
            let mut out = Vec::with_capacity(raw.len() / 3 * 4);
            for p in raw.chunks_exact(3) {
                out.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
            out
        }
        PngColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(raw.len() * 2);
            for p in raw.chunks_exact(2) {
                out.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
            out
        }
        _ => {
            let mut out = Vec::with_capacity(raw.len() * 4);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
    }
}
