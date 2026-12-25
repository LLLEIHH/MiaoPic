//! PSD / PSB 五段式二进制扫描（流式读取头字段、提取 ICC / EXIF / 最大兼容性标记，直接 `seek()` 跳过图层区）。

use std::io::{Read, Seek, SeekFrom};

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::MAX_DECODE_DIM;

pub const HEADER_LEN: usize = 26;
pub const SIGNATURE: &[u8; 4] = b"8BPS";
pub const MAX_PSD_CHANNELS: u16 = 56;
pub const MAX_PIXELS: u64 = 256_000_000;
pub const RES_ICC_PROFILE: u16 = 1039;
pub const RES_VERSION_INFO: u16 = 1057;
pub const RES_EXIF_1: u16 = 1058;
pub const RES_EXIF_3: u16 = 1059;
const MAX_ICC_BYTES: u32 = 16 * 1024 * 1024;
const MAX_EXIF_BYTES: u32 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsdColorMode {
    Bitmap,
    Grayscale,
    Indexed,
    Rgb,
    Cmyk,
    Multichannel,
    Duotone,
    Lab,
    Unknown(u16),
}

impl PsdColorMode {
    pub fn from_u16(v: u16) -> Self {
        match v {
            0 => Self::Bitmap,
            1 => Self::Grayscale,
            2 => Self::Indexed,
            3 => Self::Rgb,
            4 => Self::Cmyk,
            7 => Self::Multichannel,
            8 => Self::Duotone,
            9 => Self::Lab,
            other => Self::Unknown(other),
        }
    }

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Cmyk => "CMYK",
            Self::Grayscale | Self::Bitmap => "GRAYSCALE",
            Self::Lab => "LAB",
            _ => "RGB",
        }
    }
}

/// 轻量 PSD/PSB 26 字节文件头解析结果（零 I/O、零像素读取，供色彩探测与元数据提取复用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsdBasicHeader {
    pub version: u16,
    pub channels: u16,
    pub height: u32,
    pub width: u32,
    pub depth: u16,
    pub color_mode: PsdColorMode,
}

impl PsdBasicHeader {
    pub fn is_psb(&self) -> bool {
        self.version == 2
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// 从内存前缀 O(1) 解析 PSD/PSB 前 26 字节文件头。
pub fn parse_header_bytes(bytes: &[u8]) -> MiaoResult<PsdBasicHeader> {
    if bytes.len() < HEADER_LEN {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件头不完整：需要 {HEADER_LEN} 字节，实际 {}",
            bytes.len()
        )));
    }
    if &bytes[0..4] != SIGNATURE {
        return Err(MiaoError::DecodeFailed("PSD 签名校验失败，不是有效的 PSD/PSB 文件".into()));
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != 1 && version != 2 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "不支持的 PSD 版本 {version}（仅接受 1=PSD, 2=PSB）"
        )));
    }
    if bytes[6..12].iter().any(|&b| b != 0) {
        return Err(MiaoError::DecodeFailed("PSD 文件头保留位非零，文件可能已损坏".into()));
    }
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    if channels == 0 || channels > MAX_PSD_CHANNELS {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 通道数非法：{channels}（应在 1..={MAX_PSD_CHANNELS}）"
        )));
    }
    let height = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let width = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    if width == 0 || height == 0 {
        return Err(MiaoError::DecodeFailed(format!("PSD 尺寸非法：{width}×{height}")));
    }
    let depth = u16::from_be_bytes([bytes[22], bytes[23]]);
    if !matches!(depth, 1 | 8 | 16 | 32) {
        return Err(MiaoError::DecodeFailed(format!("PSD 位深非法：{depth}（应为 1/8/16/32）")));
    }
    let color_mode = PsdColorMode::from_u16(u16::from_be_bytes([bytes[24], bytes[25]]));
    Ok(PsdBasicHeader { version, channels, height, width, depth, color_mode })
}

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
    let basic = parse_header_bytes(&header)?;
    let (is_psb, channels, width, height, depth) = (
        basic.is_psb(),
        usize::from(basic.channels),
        basic.width,
        basic.height,
        basic.depth,
    );

    let pixels = basic.pixel_count();
    if pixels > MAX_PIXELS {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 尺寸 {width}×{height} = {pixels} 像素，超过 Tier 1 上限 {MAX_PIXELS}"
        )));
    }
    if width > MAX_DECODE_DIM || height > MAX_DECODE_DIM {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 单边尺寸 {width}×{height} 超过安全上限 {MAX_DECODE_DIM}"
        )));
    }
    if depth != 8 && depth != 16 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "{depth}-bit PSD 不是 Tier 1 支持范围（仅 8/16-bit）"
        )));
    }
    let mode = match basic.color_mode {
        PsdColorMode::Grayscale => PsdMode::Grayscale,
        PsdColorMode::Rgb => PsdMode::Rgb,
        PsdColorMode::Cmyk => PsdMode::Cmyk,
        other => {
            return Err(MiaoError::UnsupportedFormat(format!(
                "PSD 色彩模式 {other:?} 不是 Tier 1 支持范围（仅 Gray / RGB / CMYK）"
            )))
        }
    };
    if channels < mode.base_channels() {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 通道数 {channels} 小于色彩模式要求的基础通道数 {}",
            mode.base_channels()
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

fn read_exact_bounded<R: Read>(r: &mut R, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(len.min(64 * 1024));
    r.take(len as u64).read_to_end(&mut buf)?;
    if buf.len() != len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "PSD 资源数据提前 EOF 截断",
        ));
    }
    Ok(buf)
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
        let name_skip = name_len + ((1 + name_len) & 1);
        if stream_pos(r)?
            .checked_add(name_skip)
            .and_then(|p| p.checked_add(4))
            .is_none_or(|p| p > end_pos)
        {
            break;
        }
        skip(r, name_skip)?;
        let data_size = read_u32_be(r)?;
        let padded_size = u64::from(data_size).saturating_add(u64::from(data_size & 1));
        let data_start = stream_pos(r)?;
        if data_start.checked_add(u64::from(data_size)).is_none_or(|e| e > end_pos) {
            break;
        }

        match res_id {
            RES_ICC_PROFILE if out.icc.is_none() && data_size > 0 && data_size <= MAX_ICC_BYTES => {
                let buf = read_exact_bounded(r, data_size as usize).map_err(|e| {
                    MiaoError::DecodeFailed(format!("PSD 内嵌 ICC 读取失败（文件被截断）: {e}"))
                })?;
                out.icc = Some(buf);
            }
            RES_VERSION_INFO if out.has_real_merged_data.is_none() && data_size >= 5 => {
                let ver = read_bytes::<5, _>(r, "VersionInfo")?;
                out.has_real_merged_data = Some(ver[4] != 0);
            }
            RES_EXIF_1 | RES_EXIF_3 if out.exif.is_none() && data_size > 0 && data_size <= MAX_EXIF_BYTES => {
                if let Ok(buf) = read_exact_bounded(r, data_size as usize) {
                    out.exif = Some(buf);
                }
            }
            _ => {}
        }
        let next_pos = data_start.saturating_add(padded_size).min(end_pos);
        seek_to(r, next_pos)?;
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
