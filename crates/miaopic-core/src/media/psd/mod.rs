//! PSD 原生解码（Tier 1：流式 `seek()` 跳过图层区直读复合图，或回退 `psd` crate）。

pub mod color;
pub mod header;
pub mod rle;
#[cfg(test)]
pub mod testpsd;

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;

pub use header::{PsdMeta, PsdMode};

const MAX_CRATE_FALLBACK_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PLANE_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsdDecodeInfo {
    pub width: u32,
    pub height: u32,
    pub color_mode: &'static str,
    pub bit_depth: u16,
    pub used_embedded_icc: bool,
}

#[derive(Debug, Clone)]
pub struct PsdDecoded {
    pub image: DecodedImage,
    pub info: PsdDecodeInfo,
}

/// 从任意 `Read + Seek` 流直接解码 PSD（真流式 `seek()` 跳过 80%~95% 图层区）。
pub fn decode_reader<R: Read + Seek>(reader: &mut R) -> MiaoResult<PsdDecoded> {
    decode_reader_scaled(reader, 0)
}

fn decode_reader_scaled<R: Read + Seek>(
    reader: &mut R,
    thumb_target_edge: u32,
) -> MiaoResult<PsdDecoded> {
    let meta = header::scan(reader)?;
    dispatch_decode(
        &meta,
        reader,
        |r| decode_native_reader(r, &meta, thumb_target_edge),
        |r| {
            let bytes = read_all_for_crate_fallback(r)?;
            decode_with_crate(&bytes, &meta)
        },
    )
}

/// 从磁盘文件真流式解码 PSD（64 KB `BufReader<File>` 直接 `seek()` 跳过图层区）。
pub fn decode_file(path: &Path) -> MiaoResult<PsdDecoded> {
    decode_file_for_thumb(path, 0)
}

/// 轨 A 缩略图专用 PSD 流式解码：大图先在原始 CMYK/RGB 通道平面预降采样，再执行 `moxcms` 色彩转换。
pub fn decode_file_for_thumb(path: &Path, thumb_target_edge: u32) -> MiaoResult<PsdDecoded> {
    let file = File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Err(MiaoError::DecodeFailed(format!("PSD 文件为空：{}", path.display())));
    }
    decode_reader_scaled(&mut BufReader::with_capacity(64 * 1024, file), thumb_target_edge)
}

/// 解码内存中的 PSD 字节（自动选择原生 seek 路径或 `psd` crate 回退路径）。
pub fn decode(bytes: &[u8]) -> MiaoResult<PsdDecoded> {
    decode_bytes_for_thumb(bytes, 0)
}

/// 内存字节流版 PSD 缩略图/导入分析解码：大图先在通道平面预降采样再做 `moxcms` 色彩转换，`info.width/height` 保留真实原图尺寸。
pub fn decode_bytes_for_thumb(bytes: &[u8], thumb_target_edge: u32) -> MiaoResult<PsdDecoded> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("PSD 文件为空".into()));
    }
    let mut cursor = Cursor::new(bytes);
    let meta = header::scan(&mut cursor)?;
    dispatch_decode(
        &meta,
        &mut cursor,
        |c| decode_native_reader(c, &meta, thumb_target_edge),
        |_| decode_with_crate(bytes, &meta),
    )
}

fn dispatch_decode<C>(
    meta: &PsdMeta,
    ctx: &mut C,
    native: impl FnOnce(&mut C) -> MiaoResult<PsdDecoded>,
    fallback: impl FnOnce(&mut C) -> MiaoResult<PsdDecoded>,
) -> MiaoResult<PsdDecoded> {
    // 防「未开启最大兼容性」白图误入缓存：当 ID 1057 明确标记无真实合成图且存在图层时，
    // 8-bit RGB PSD 尝试用 psd crate 合层，其余（PSB/CMYK/16-bit）直接拦截返回可操作错误。
    if meta.is_unmerged_placeholder() {
        if !meta.is_psb
            && meta.mode == PsdMode::Rgb
            && meta.depth == 8
            && crate::media::decode::validate_decode_dims(meta.width, meta.height, "PSD").is_ok()
        {
            if let Ok(composited) = fallback(ctx) {
                if !is_blank_white_or_transparent(&composited.image.rgba) {
                    return Ok(composited);
                }
            }
        }
        return Err(MiaoError::UnsupportedFormat(
            "该 PSD/PSB 未开启「最大兼容性」，缺少合成预览流（已拦截白图缓存）".into(),
        ));
    }

    if needs_native_path(meta) {
        native(ctx)
    } else if meta.compression <= 1 {
        match native(ctx) {
            Ok(decoded) => Ok(decoded),
            // 像素/内存上限或明确不支持错误禁止回退 psd crate，防止绕过 512 MB 防线
            Err(e @ MiaoError::UnsupportedFormat(_)) => Err(e),
            Err(e) if e.to_string().contains("超限") || e.to_string().contains("溢出") => Err(e),
            Err(_) => fallback(ctx),
        }
    } else {
        native(ctx)
    }
}

fn is_blank_white_or_transparent(rgba: &[u8]) -> bool {
    if rgba.len() < 4 {
        return true;
    }
    let all_white = rgba.chunks_exact(4).all(|p| p[0] >= 254 && p[1] >= 254 && p[2] >= 254 && p[3] >= 254);
    let all_transparent = rgba.chunks_exact(4).all(|p| p[3] == 0);
    all_white || all_transparent
}

fn read_all_for_crate_fallback<R: Read + Seek>(reader: &mut R) -> MiaoResult<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 回退重定位失败: {e}")))?;
    let mut bytes = Vec::new();
    reader
        .take(MAX_CRATE_FALLBACK_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 回退读取失败: {e}")))?;
    if (bytes.len() as u64) > MAX_CRATE_FALLBACK_BYTES {
        return Err(MiaoError::UnsupportedFormat("PSD 体积超过 Tier 1 回退上限 512 MB".into()));
    }
    Ok(bytes)
}

fn decode_with_crate(bytes: &[u8], meta: &PsdMeta) -> MiaoResult<PsdDecoded> {
    // 第三方 `psd = "0.3"` crate 内部无尺寸/内存护栏：进入前强制执行统一维度校验与内存预算门禁
    let pixels = crate::media::decode::validate_decode_dims(meta.width, meta.height, "PSD")?;
    let rgba_bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 像素缓冲大小溢出".into()))?;
    if rgba_bytes > MAX_PLANE_BYTES || rgba_bytes > crate::media::decode::MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 像素缓冲大小 {rgba_bytes} 超过安全上限"
        )));
    }
    let est_bytes = rgba_bytes
        .saturating_mul(2)
        .min(crate::media::decode::MAX_DECODE_ALLOC_BYTES);
    let _budget = crate::media::mem_budget::active_decode_budget(
        crate::media::mem_budget::BudgetPool::Preview,
    )
    .acquire(est_bytes);

    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let psd = psd::Psd::from_bytes(bytes)
            .map_err(|e| MiaoError::DecodeFailed(format!("PSD 解析失败: {e:?}")))?;
        if psd.width() != meta.width || psd.height() != meta.height {
            return Err(MiaoError::DecodeFailed(format!(
                "PSD 尺寸不一致：文件头 {}×{}，解析器 {}×{}",
                meta.width, meta.height, psd.width(), psd.height()
            )));
        }
        Ok(psd.rgba())
    }))
    .map_err(|_| MiaoError::DecodeFailed("PSD 第三方解析器发生内部异常，已拦截".into()))??;

    let mut parsed = parsed;
    let applied_icc = if meta.mode == PsdMode::Rgb {
        meta.embedded_icc
            .as_deref()
            .is_some_and(|icc| crate::color_core::convert_rgba8_icc_to_srgb8_inplace(&mut parsed, icc))
    } else {
        false
    };
    let image = DecodedImage::new_with_alpha(meta.width, meta.height, parsed, meta.has_alpha)?;
    Ok(build_decoded(image, meta, applied_icc))
}

/// 校验 PSD 平面字节预算，在流上定位至 `image_data_offset` 并流式解码所需通道平面。
/// 当总平面字节数超出 `max_plane_bytes` 时返回 `Ok(None)`（便于轨 B / 吸管优雅回退）。
pub(crate) fn read_planes_streaming<R: Read + Seek>(
    reader: &mut R,
    meta: &PsdMeta,
    max_plane_bytes: usize,
) -> MiaoResult<Option<Vec<Vec<u8>>>> {
    let (width, height, bps, needed) = (
        meta.width as usize,
        meta.height as usize,
        meta.bytes_per_sample(),
        meta.needed_channels(),
    );
    let plane_bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(bps))
        .and_then(|n| n.checked_mul(needed))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 平面缓冲大小溢出".into()))?;
    if plane_bytes > max_plane_bytes {
        return Ok(None);
    }
    reader
        .seek(SeekFrom::Start(meta.image_data_offset))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 到图像数据失败: {e}")))?;
    let planes = rle::decode_planes_with_psb(
        reader,
        width,
        height,
        meta.channels,
        needed,
        bps,
        meta.compression,
        meta.is_psb,
    )?;
    Ok(Some(planes))
}

fn decode_native_reader<R: Read + Seek>(
    reader: &mut R,
    meta: &PsdMeta,
    thumb_target_edge: u32,
) -> MiaoResult<PsdDecoded> {
    let (width, height) = (meta.width as usize, meta.height as usize);
    let Some(planes) = read_planes_streaming(reader, meta, MAX_PLANE_BYTES)? else {
        let plane_mb = (width as f64)
            * (height as f64)
            * (meta.bytes_per_sample() as f64)
            * (meta.needed_channels() as f64)
            / (1024.0 * 1024.0);
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 解码缓冲需要 {plane_mb:.0} MB，超过 Tier 1 上限 512 MB"
        )));
    };

    let (rgba, out_w, out_h, used_embedded) = color::planes_to_srgb_rgba8_scaled_with_icc_flag(
        &planes,
        width,
        height,
        meta.mode,
        meta.depth,
        meta.has_alpha,
        meta.embedded_icc.as_deref(),
        thumb_target_edge,
    )?;
    let image = DecodedImage::new_with_alpha(out_w as u32, out_h as u32, rgba, meta.has_alpha)?;
    Ok(build_decoded(image, meta, used_embedded))
}

fn build_decoded(image: DecodedImage, meta: &PsdMeta, used_embedded_icc: bool) -> PsdDecoded {
    PsdDecoded {
        image,
        info: PsdDecodeInfo {
            width: meta.width,
            height: meta.height,
            color_mode: meta.mode.as_db_str(),
            bit_depth: meta.depth,
            used_embedded_icc,
        },
    }
}

/// 判断该 PSD/PSB 是否需要原生流式路径（PSB、ZIP 压缩、CMYK 或 16/32-bit）。
pub fn needs_native_path(meta: &PsdMeta) -> bool {
    meta.is_psb
        || meta.compression >= 2
        || matches!((meta.mode, meta.depth), (PsdMode::Cmyk, _) | (_, 16) | (_, 32))
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
