//! 动图流式双缓冲解码状态机（GIF / APNG / 动图 WebP）。
//!
//! - 内存仅常驻两块画布缓冲（当前合成画布 `canvas` + 前序参考帧 `prev_canvas`），绝不把全帧解进内存；
//! - 内嵌非 sRGB ICC（如 Display P3 APNG / WebP）在输出前统一经 `moxcms` 收敛至 `sRGB8` 并预乘 Alpha。

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use gif::DecodeOptions as GifOptions;
use image_webp::{LoopCount as WebpLoop, WebPDecoder};
use serde::Serialize;

use crate::color_core;
use crate::error::{MiaoError, MiaoResult};

use super::anim_backends::{ApngStream, GifStream, RawAnimFrame, WebpStream};
use super::format::{self, ImageFormat};
use super::resize;

pub(super) const MIN_FRAME_DELAY_MS: u32 = 16;
pub(super) const DEFAULT_FRAME_DELAY_MS: u32 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnimProbeInfo {
    pub animated: bool,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    /// `0` 表示无限循环。
    pub loop_count: u32,
}

#[derive(Debug, Clone)]
pub struct AnimFrame {
    pub width: u32,
    pub height: u32,
    /// 预乘 `sRGB8` `RGBA8888`（对齐 `QImage::Format_RGBA8888_Premultiplied`）。
    pub rgba_premul: Vec<u8>,
    pub delay_ms: u32,
    pub frame_index: u32,
    pub frame_count: u32,
}

/// 零全帧解码探测文件是否为多帧动图（支持 GIF / APNG / 动图 WebP）。
pub fn probe_animation(path: &Path) -> MiaoResult<AnimProbeInfo> {
    let head = super::decode::read_probe(path)?;
    if head.is_empty() {
        return Err(MiaoError::DecodeFailed(format!("源文件为空：{}", path.display())));
    }
    let fmt = format::detect_format(path, &head)?;
    match fmt {
        ImageFormat::Gif => probe_gif(path),
        ImageFormat::Png => probe_apng(path),
        ImageFormat::WebP => probe_webp(path),
        _ => Ok(AnimProbeInfo {
            animated: false,
            format: fmt.ext().to_string(),
            width: 0,
            height: 0,
            frame_count: 1,
            loop_count: 0,
        }),
    }
}

fn probe_gif(path: &Path) -> MiaoResult<AnimProbeInfo> {
    let mut opts = GifOptions::new();
    opts.set_color_output(gif::ColorOutput::Indexed);
    let mut dec = opts
        .read_info(BufReader::new(File::open(path)?))
        .map_err(|e| MiaoError::DecodeFailed(format!("GIF 探测失败: {e}")))?;
    let (w, h) = (u32::from(dec.width()), u32::from(dec.height()));
    let mut frames = 0u32;
    while dec.next_frame_info().ok().flatten().is_some() {
        frames = frames.saturating_add(1);
        if frames >= 2 {
            break;
        }
    }
    Ok(AnimProbeInfo {
        animated: frames >= 2,
        format: "gif".to_string(),
        width: w,
        height: h,
        frame_count: frames,
        loop_count: 0,
    })
}

fn probe_apng(path: &Path) -> MiaoResult<AnimProbeInfo> {
    let reader = png::Decoder::new(BufReader::new(File::open(path)?))
        .read_info()
        .map_err(|e| MiaoError::DecodeFailed(format!("PNG/APNG 探测失败: {e}")))?;
    let info = reader.info();
    let (animated, frame_count, loop_count) = match info.animation_control() {
        Some(ac) if ac.num_frames > 1 => (true, ac.num_frames, ac.num_plays),
        _ => (false, 1, 0),
    };
    Ok(AnimProbeInfo {
        animated,
        format: if animated { "apng" } else { "png" }.to_string(),
        width: info.width,
        height: info.height,
        frame_count,
        loop_count,
    })
}

fn probe_webp(path: &Path) -> MiaoResult<AnimProbeInfo> {
    let dec = WebPDecoder::new(BufReader::new(File::open(path)?))
        .map_err(|e| MiaoError::DecodeFailed(format!("WebP 动图探测失败: {e}")))?;
    let (w, h) = dec.dimensions();
    let animated = dec.is_animated() && dec.num_frames() > 1;
    let loop_count = match dec.loop_count() {
        WebpLoop::Forever => 0,
        WebpLoop::Times(n) => u32::from(n.get()),
    };
    Ok(AnimProbeInfo {
        animated,
        format: "webp".to_string(),
        width: w,
        height: h,
        frame_count: if animated { dec.num_frames() } else { 1 },
        loop_count,
    })
}

enum StreamBackend {
    Gif(Box<GifStream>),
    Apng(Box<ApngStream>),
    WebP(Box<WebpStream>),
}

/// 流式双缓冲动图解码器（单句柄仅常驻 2 帧画布内存，支持 `next_frame` / `reset`）。
pub struct AnimationStream {
    path: PathBuf,
    fmt: ImageFormat,
    max_edge: u32,
    backend: StreamBackend,
}

impl AnimationStream {
    pub fn open(path: &Path, max_edge: u32) -> MiaoResult<Self> {
        let head = super::decode::read_probe(path)?;
        let fmt = format::detect_format(path, &head)?;
        let backend = open_backend(path, fmt)?;
        Ok(Self { path: path.to_path_buf(), fmt, max_edge, backend })
    }

    /// 重置流到第 0 帧（用于无缝循环播放，零全帧缓存）。
    pub fn reset(&mut self) -> MiaoResult<()> {
        self.backend = open_backend(&self.path, self.fmt)?;
        Ok(())
    }

    /// 流式解码下一帧；到达末尾返回 `Ok(None)`（调用方可调用 `reset()` 循环）。
    pub fn next_frame(&mut self) -> MiaoResult<Option<AnimFrame>> {
        let raw: Option<RawAnimFrame> = match &mut self.backend {
            StreamBackend::Gif(g) => g.next_frame()?,
            StreamBackend::Apng(a) => a.next_frame()?,
            StreamBackend::WebP(w) => w.next_frame()?,
        };
        let Some(mut f) = raw else {
            return Ok(None);
        };
        if self.max_edge > 0 && f.image.width.max(f.image.height) > self.max_edge {
            f.image = resize::fit_and_resize(f.image, self.max_edge)?;
        }
        if let Some(icc_bytes) = f.icc {
            let _ = color_core::convert_rgba8_icc_to_srgb8_inplace(&mut f.image.rgba, &icc_bytes);
        }
        resize::premultiply_rgba_inplace(&mut f.image.rgba, f.image.width, f.image.height)?;
        Ok(Some(AnimFrame {
            width: f.image.width,
            height: f.image.height,
            rgba_premul: f.image.rgba,
            delay_ms: normalize_delay_ms(f.delay_ms),
            frame_index: f.frame_index,
            frame_count: f.frame_count,
        }))
    }
}

fn open_backend(path: &Path, fmt: ImageFormat) -> MiaoResult<StreamBackend> {
    match fmt {
        ImageFormat::Gif => Ok(StreamBackend::Gif(Box::new(GifStream::open(path)?))),
        ImageFormat::Png => Ok(StreamBackend::Apng(Box::new(ApngStream::open(path)?))),
        ImageFormat::WebP => Ok(StreamBackend::WebP(Box::new(WebpStream::open(path)?))),
        _ => Err(MiaoError::UnsupportedFormat(format!(
            "格式 .{} 不支持流式动图播放",
            fmt.ext()
        ))),
    }
}

fn normalize_delay_ms(delay_ms: u32) -> u32 {
    if delay_ms == 0 {
        DEFAULT_FRAME_DELAY_MS
    } else {
        delay_ms.max(MIN_FRAME_DELAY_MS)
    }
}
