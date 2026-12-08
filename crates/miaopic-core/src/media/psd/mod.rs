//! PSD 原生解码（Tier 1）。
//!
//! ## 与 `psd` crate 的分工
//!
//! | 场景 | 路径 | 原因 |
//! |---|---|---|
//! | 8-bit RGB | **`psd` crate 快路径** | 库已成熟，代码量少，无 ICC 需求 |
//! | CMYK（任意位深） | **原生解码** | `psd` crate 返回 `InvalidChannel` 必然失败 |
//! | 16-bit（任意模式） | **原生解码** | `psd` crate 会硬 panic，必须绕开 |
//! | 8-bit 灰度 | `psd` crate 快路径 | 同 RGB |
//!
//! 原生路径的核心收益是**直接 `seek()` 跳过图层区**——那通常占文件 80%~95%。
//! 几百 MB 的电商 PSD 无需解析任何图层即可在几十毫秒内出图。
//!
//! ## 失败即降级
//!
//! 任何原生路径失败（缺 ICC、压缩方式不支持、尺寸超限）都返回
//! `ERR_UNSUPPORTED_FORMAT`，由上层交给 Tier 2（ImageMagick 插件）。
//! **绝不静默产出偏色的图**。

pub mod color;
pub mod header;
pub mod icc;
pub mod rle;
#[cfg(test)]
pub mod testpsd;

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use crate::error::{MiaoError, MiaoResult};

use super::decode::DecodedImage;

pub use header::{PsdMeta, PsdMode};

/// 回退 `psd` crate 全量读入保护上限（512 MB），防止畸形大文件撑爆内存。
const MAX_CRATE_FALLBACK_BYTES: u64 = 512 * 1024 * 1024;

/// 解码结果附带的信息，用于回填 `assets` 表。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsdDecodeInfo {
    pub width: u32,
    pub height: u32,
    pub color_mode: &'static str,
    pub bit_depth: u16,
    /// 是否使用了内嵌 ICC（而非系统默认）
    pub used_embedded_icc: bool,
}

/// PSD 解码的完整结果。
#[derive(Debug, Clone)]
pub struct PsdDecoded {
    pub image: DecodedImage,
    pub info: PsdDecodeInfo,
}

/// 从任意 `Read + Seek` 流直接解码 PSD（真流式 `seek()` 跳过 80%~95% 图层区，不将整文件读入内存）。
pub fn decode_reader<R: Read + Seek>(reader: &mut R) -> MiaoResult<PsdDecoded> {
    let meta = header::scan(reader)?;
    let use_native = needs_native_path(&meta);

    if use_native {
        decode_native_reader(reader, &meta)
    } else if meta.compression <= 1 {
        match decode_native_reader(reader, &meta) {
            Ok(out) => Ok(out),
            Err(_) => {
                let bytes = read_all_for_crate_fallback(reader)?;
                decode_with_crate(&bytes, &meta)
            }
        }
    } else {
        let bytes = read_all_for_crate_fallback(reader)?;
        decode_with_crate(&bytes, &meta)
    }
}

/// 从磁盘文件真流式解码 PSD（使用 64 KB `BufReader<File>` 直接 `seek()` 跳过图层区）。
pub fn decode_file(path: &Path) -> MiaoResult<PsdDecoded> {
    let file = File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件为空：{}",
            path.display()
        )));
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    decode_reader(&mut reader)
}

fn read_all_for_crate_fallback<R: Read + Seek>(reader: &mut R) -> MiaoResult<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 回退重定位失败: {e}")))?;
    let mut bytes = Vec::new();
    let limit = MAX_CRATE_FALLBACK_BYTES + 1;
    reader
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 回退读取失败: {e}")))?;
    if (bytes.len() as u64) > MAX_CRATE_FALLBACK_BYTES {
        return Err(MiaoError::UnsupportedFormat(
            "PSD 体积超过 Tier 1 回退上限 512 MB".into(),
        ));
    }
    Ok(bytes)
}

/// 解码内存中的 PSD 字节（自动选择原生 seek 路径或 `psd` crate 回退路径）。
pub fn decode(bytes: &[u8]) -> MiaoResult<PsdDecoded> {
    if bytes.is_empty() {
        return Err(MiaoError::DecodeFailed("PSD 文件为空".into()));
    }

    // 先扫描头部决定路由。这一步不读像素，极快。
    let mut cursor = Cursor::new(bytes);
    let meta = header::scan(&mut cursor)?;

    if needs_native_path(&meta) {
        decode_native_reader(&mut cursor, &meta)
    } else if meta.compression <= 1 {
        // 8-bit RGB/Grayscale 且合成图采用 Raw(0) / PackBits RLE(1) 时，优先走原生 seek 路径跳过 80~95% 图层区，
        // 极大降低多图层大 PSD 解码内存与耗时；若合成图缺失或失败再回退 psd crate。
        decode_native_reader(&mut cursor, &meta).or_else(|_| decode_with_crate(bytes, &meta))
    } else {
        decode_with_crate(bytes, &meta)
    }
}

/// 快路径：用 `psd` crate 解 8-bit RGB/Grayscale。
fn decode_with_crate(bytes: &[u8], meta: &PsdMeta) -> MiaoResult<PsdDecoded> {
    let psd = psd::Psd::from_bytes(bytes)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 解析失败: {e:?}")))?;

    // 交叉校验：crate 报告的尺寸必须与我们扫描的一致，否则说明解析错位
    if psd.width() != meta.width || psd.height() != meta.height {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 尺寸不一致：文件头 {}×{}，解析器 {}×{}",
            meta.width,
            meta.height,
            psd.width(),
            psd.height()
        )));
    }

    let rgba = psd.rgba();
    let image = DecodedImage::new_with_alpha(meta.width, meta.height, rgba, meta.has_alpha)?;

    Ok(PsdDecoded {
        image,
        info: PsdDecodeInfo {
            width: meta.width,
            height: meta.height,
            color_mode: meta.mode.as_db_str(),
            bit_depth: meta.depth,
            used_embedded_icc: false,
        },
    })
}

/// 原生路径：从 `Read + Seek` 直接定位并读取 Image Data Section，跳过全部图层区。
fn decode_native_reader<R: Read + Seek>(reader: &mut R, meta: &PsdMeta) -> MiaoResult<PsdDecoded> {
    let width = meta.width as usize;
    let height = meta.height as usize;
    let bps = meta.bytes_per_sample();
    let needed = meta.needed_channels();

    // 内存上限保护：平面缓冲 = 宽 × 高 × 每样本字节 × 通道数
    let plane_bytes = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(bps))
        .and_then(|n| n.checked_mul(needed))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD 平面缓冲大小溢出".into()))?;

    // 512 MB 上限：超过则降级 Tier 2，避免 OOM
    const MAX_PLANE_BYTES: usize = 512 * 1024 * 1024;
    if plane_bytes > MAX_PLANE_BYTES {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 解码缓冲需要 {:.0} MB，超过 Tier 1 上限 512 MB",
            plane_bytes as f64 / (1024.0 * 1024.0)
        )));
    }

    // 直接 seek 到 Image Data Section（不将前端 80%~95% 图层数据读入内存）
    reader
        .seek(SeekFrom::Start(meta.image_data_offset))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 到图像数据失败: {e}")))?;

    let planes = rle::decode_planes(
        reader,
        width,
        height,
        meta.channels,
        needed,
        bps,
        meta.compression,
    )?;

    // 调试断言：平面长度必须与期望一致，否则后续转交错会错位
    let expected_plane = width * height * bps;
    for (i, p) in planes.iter().enumerate() {
        debug_assert_eq!(
            p.len(),
            expected_plane,
            "通道 {i} 长度异常：期望 {expected_plane}，实际 {}",
            p.len()
        );
    }
    debug_assert_eq!(
        bps,
        (meta.depth as usize) / 8,
        "每样本字节数与位深不一致：depth={} bps={}",
        meta.depth,
        bps
    );

    let use_embedded = meta
        .embedded_icc
        .as_deref()
        .map(|b| !b.is_empty())
        .unwrap_or(false);

    let rgba = color::planes_to_srgb_rgba8(
        &planes,
        width,
        height,
        meta.mode,
        meta.depth,
        meta.has_alpha,
        meta.embedded_icc.as_deref(),
    )
    .map_err(MiaoError::from)?;

    let image = DecodedImage::new_with_alpha(meta.width, meta.height, rgba, meta.has_alpha)?;

    Ok(PsdDecoded {
        image,
        info: PsdDecodeInfo {
            width: meta.width,
            height: meta.height,
            color_mode: meta.mode.as_db_str(),
            bit_depth: meta.depth,
            used_embedded_icc: use_embedded,
        },
    })
}

/// 判断该 PSD 是否需要原生路径（供路由层提前决策，避免重复扫描）。
pub fn needs_native_path(meta: &PsdMeta) -> bool {
    matches!(
        (meta.mode, meta.depth),
        (PsdMode::Cmyk, _) | (_, 16) | (_, 32)
    )
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
