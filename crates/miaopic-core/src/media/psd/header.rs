//! PSD / PSB 五段式二进制扫描（流式读取头字段、提取 ICC / EXIF / 最大兼容性标记，直接 `seek()` 跳过图层区）。

use std::io::{Read, Seek, SeekFrom};

use crate::error::{MiaoError, MiaoResult};

pub const HEADER_LEN: usize = 26;
pub const MAX_PIXELS: u64 = 256_000_000;
pub const RES_ICC_PROFILE: u16 = 1039;
pub const RES_VERSION_INFO: u16 = 1057;
pub const RES_EXIF_1: u16 = 1058;
pub const RES_EXIF_3: u16 = 1059;
const MAX_ICC_BYTES: u32 = 16 * 1024 * 1024;
const MAX_EXIF_BYTES: u32 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsdMode {
    Grayscale,
    Rgb,
    Cmyk,
}

impl PsdMode {
    pub fn base_channels(self) -> usize {
        match self {
            Self::Grayscale => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Grayscale => "GRAYSCALE",
            Self::Rgb => "RGB",
            Self::Cmyk => "CMYK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsdMeta {
    pub is_psb: bool,
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    pub depth: u16,
    pub mode: PsdMode,
    pub has_alpha: bool,
    pub layer_count: i16,
    /// 来自 Image Resource ID `1057` (`VersionInfo`)；`Some(false)` 表示未开启「最大兼容性」。
    pub has_real_merged_data: Option<bool>,
    pub embedded_icc: Option<Vec<u8>>,
    pub embedded_exif: Option<Vec<u8>>,
    pub image_data_offset: u64,
    pub compression: u16,
}

impl PsdMeta {
    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub fn row_bytes(&self) -> usize {
        self.width as usize * self.bytes_per_sample()
    }

    pub fn bytes_per_sample(&self) -> usize {
        (self.depth as usize) / 8
    }

    pub fn needed_channels(&self) -> usize {
        self.mode.base_channels() + usize::from(self.has_alpha)
    }

    /// 检测是否明确关闭了「最大兼容性」且含图层（防止把 Photoshop 占位白图写入缩略图缓存）。
    pub fn is_unmerged_placeholder(&self) -> bool {
        self.has_real_merged_data == Some(false) && self.layer_count != 0
    }
}

fn read_bytes<const N: usize, R: Read>(r: &mut R, label: &str) -> MiaoResult<[u8; N]> {
    let mut b = [0u8; N];
    r.read_exact(&mut b)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 读取 {label} 失败（文件被截断）: {e}")))?;
    Ok(b)
}

fn read_u16_be<R: Read>(r: &mut R) -> MiaoResult<u16> {
    Ok(u16::from_be_bytes(read_bytes::<2, _>(r, "u16")?))
}

fn read_u32_be<R: Read>(r: &mut R) -> MiaoResult<u32> {
    Ok(u32::from_be_bytes(read_bytes::<4, _>(r, "u32")?))
}

fn read_u64_be<R: Read>(r: &mut R) -> MiaoResult<u64> {
    Ok(u64::from_be_bytes(read_bytes::<8, _>(r, "u64")?))
}

fn stream_pos<R: Seek>(r: &mut R) -> MiaoResult<u64> {
    r.stream_position().map_err(|e| MiaoError::DecodeFailed(e.to_string()))
}

fn seek_to<R: Seek>(r: &mut R, pos: u64) -> MiaoResult<()> {
    r.seek(SeekFrom::Start(pos))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 到 {pos} 失败: {e}")))?;
    Ok(())
}

fn skip<R: Seek>(r: &mut R, n: u64) -> MiaoResult<()> {
    r.seek(SeekFrom::Current(n as i64))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 跳过 {n} 字节失败: {e}")))?;
    Ok(())
}

fn read_section_end<R: Read + Seek>(r: &mut R, name: &str, wide_64: bool) -> MiaoResult<(u64, u64)> {
    let len = if wide_64 { read_u64_be(r)? } else { u64::from(read_u32_be(r)?) };
    let end = stream_pos(r)?
        .checked_add(len)
        .ok_or_else(|| MiaoError::DecodeFailed(format!("PSD {name} 长度溢出")))?;
    Ok((len, end))
}

struct ScannedResources {
    icc: Option<Vec<u8>>,
    exif: Option<Vec<u8>>,
    has_real_merged_data: Option<bool>,
}

/// 执行五段式扫描（兼容 PSD v1 与 PSB v2），不读取任何像素数据。
pub fn scan<R: Read + Seek>(r: &mut R) -> MiaoResult<PsdMeta> {
    // 1. File Header (26B)
    let header = read_bytes::<HEADER_LEN, _>(r, "文件头")?;
    if &header[0..4] != b"8BPS" {
        return Err(MiaoError::DecodeFailed("PSD 签名校验失败，不是有效的 PSD/PSB 文件".into()));
    }
    let version = u16::from_be_bytes([header[4], header[5]]);
    let is_psb = match version {
        1 => false,
        2 => true,
        other => {
            return Err(MiaoError::UnsupportedFormat(format!(
                "不支持的 PSD 版本 {other}（仅接受 1=PSD, 2=PSB）"
            )))
        }
    };
    if header[6..12].iter().any(|&b| b != 0) {
        return Err(MiaoError::DecodeFailed("PSD 文件头保留位非零，文件可能已损坏".into()));
    }

    let channels = u16::from_be_bytes([header[12], header[13]]) as usize;
    let height = u32::from_be_bytes([header[14], header[15], header[16], header[17]]);
    let width = u32::from_be_bytes([header[18], header[19], header[20], header[21]]);
    let depth = u16::from_be_bytes([header[22], header[23]]);
    let mode_raw = u16::from_be_bytes([header[24], header[25]]);

    if width == 0 || height == 0 {
        return Err(MiaoError::DecodeFailed(format!("PSD 尺寸非法：{width}×{height}")));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 尺寸 {width}×{height} = {pixels} 像素，超过 Tier 1 上限 {MAX_PIXELS}"
        )));
    }
    if depth != 8 && depth != 16 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "{depth}-bit PSD 不是 Tier 1 支持范围（仅 8/16-bit）"
        )));
    }
    let mode = match mode_raw {
        1 => PsdMode::Grayscale,
        3 => PsdMode::Rgb,
        4 => PsdMode::Cmyk,
        other => {
            return Err(MiaoError::UnsupportedFormat(format!(
                "PSD 色彩模式 {other} 不是 Tier 1 支持范围（仅 1=Gray, 3=RGB, 4=CMYK）"
            )))
        }
    };
    if channels < mode.base_channels() {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 通道数 {channels} 小于色彩模式要求的基础通道数 {}",
            mode.base_channels()
        )));
    }
    if channels > crate::media::decode::MAX_DECODE_CHANNELS {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 通道数 {channels} 超过 Tier 1 安全上限 {}",
            crate::media::decode::MAX_DECODE_CHANNELS
        )));
    }

    // 2. Color Mode Data（PSD/PSB 均为 32-bit 长度）
    let color_mode_len = read_u32_be(r)?;
    skip(r, u64::from(color_mode_len))?;

    // 3. Image Resources（提取 ID 1039 ICC、ID 1057 最大兼容性标记、ID 1058/1059 EXIF）
    let (_, resources_end) = read_section_end(r, "Image Resources", false)?;
    let res = scan_resources(r, resources_end)?;
    seek_to(r, resources_end)?;

    // 4. Layer and Mask Information（PSD 32-bit / PSB 64-bit；窥视 layer_count 后 seek 跳过整个图层区）
    let (layer_section_len, layer_section_end) = read_section_end(r, "Layer&Mask", is_psb)?;
    let layer_count = peek_layer_count(r, layer_section_len, is_psb)?;
    let has_alpha = channels > mode.base_channels() && layer_count < 0;
    seek_to(r, layer_section_end)?;

    // 5. Image Data Section（0=Raw, 1=PackBits, 2=ZIP, 3=ZIP+Prediction）
    let image_data_offset = stream_pos(r)?;
    let compression = match read_u16_be(r) {
        Ok(c) => c,
        Err(_) if layer_count != 0 => {
            return Err(MiaoError::UnsupportedFormat(
                "该 PSD/PSB 未开启「最大兼容性」，缺少合成预览流（已拦截白图缓存）".into(),
            ));
        }
        Err(e) => return Err(e),
    };
    if compression > 3 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD Image Data 压缩方式 {compression} 不受支持（仅 0=Raw, 1=PackBits, 2=ZIP, 3=ZIP+Pred）"
        )));
    }

    Ok(PsdMeta {
        is_psb,
        width,
        height,
        channels,
        depth,
        mode,
        has_alpha,
        layer_count,
        has_real_merged_data: res.has_real_merged_data,
        embedded_icc: res.icc,
        embedded_exif: res.exif,
        image_data_offset: image_data_offset + 2,
        compression,
    })
}

fn scan_resources<R: Read + Seek>(r: &mut R, end_pos: u64) -> MiaoResult<ScannedResources> {
    let mut out = ScannedResources { icc: None, exif: None, has_real_merged_data: None };
    while stream_pos(r)? + 11 <= end_pos {
        let mut sig = [0u8; 4];
        if r.read_exact(&mut sig).is_err() || (&sig != b"8BIM" && &sig != b"MeSa") {
            break;
        }
        let res_id = read_u16_be(r)?;
        let name_len = read_bytes::<1, _>(r, "资源名")?[0] as u64;
        skip(r, name_len + ((1 + name_len) & 1))?;
        let data_size = read_u32_be(r)?;
        let padded_size = u64::from(data_size) + u64::from(data_size & 1);
        let data_start = stream_pos(r)?;
        if data_start.saturating_add(u64::from(data_size)) > end_pos {
            break;
        }

        match res_id {
            RES_ICC_PROFILE if out.icc.is_none() && data_size > 0 && data_size <= MAX_ICC_BYTES => {
                let mut buf = vec![0u8; data_size as usize];
                r.read_exact(&mut buf).map_err(|e| {
                    MiaoError::DecodeFailed(format!("PSD 内嵌 ICC 读取失败（文件被截断）: {e}"))
                })?;
                out.icc = Some(buf);
            }
            RES_VERSION_INFO if out.has_real_merged_data.is_none() && data_size >= 5 => {
                let ver = read_bytes::<5, _>(r, "VersionInfo")?;
                out.has_real_merged_data = Some(ver[4] != 0);
            }
            RES_EXIF_1 | RES_EXIF_3 if out.exif.is_none() && data_size > 0 && data_size <= MAX_EXIF_BYTES => {
                let mut buf = vec![0u8; data_size as usize];
                if r.read_exact(&mut buf).is_ok() {
                    out.exif = Some(buf);
                }
            }
            _ => {}
        }
        seek_to(r, data_start + padded_size)?;
    }
    Ok(out)
}

fn peek_layer_count<R: Read + Seek>(r: &mut R, section_len: u64, is_psb: bool) -> MiaoResult<i16> {
    let hdr_bytes = if is_psb { 10u64 } else { 6u64 };
    if section_len < hdr_bytes {
        return Ok(0);
    }
    let saved = stream_pos(r)?;
    let layer_info_len = if is_psb { read_u64_be(r)? } else { u64::from(read_u32_be(r)?) };
    let count = if layer_info_len >= 2 {
        i16::from_be_bytes(read_bytes::<2, _>(r, "layer_count")?)
    } else {
        0
    };
    seek_to(r, saved)?;
    Ok(count)
}

#[cfg(test)]
#[path = "header_tests.rs"]
mod tests;
