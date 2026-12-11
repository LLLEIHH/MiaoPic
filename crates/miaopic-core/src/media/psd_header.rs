//! PSD 文件头（前 26 字节）解析与骨架校验。

use crate::error::{MiaoError, MiaoResult};

pub const HEADER_LEN: usize = 26;
pub const SIGNATURE: &[u8; 4] = b"8BPS";
pub const MAX_PIXELS: u64 = 500_000_000;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsdHeader {
    pub version: u16,
    pub channels: u16,
    pub height: u32,
    pub width: u32,
    pub depth: u16,
    pub color_mode: PsdColorMode,
}

impl PsdHeader {
    pub fn is_psb(&self) -> bool {
        self.version == 2
    }

    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// 从字节前缀 O(1) 解析 PSD 文件头（前 26 字节）。
pub fn parse_header(bytes: &[u8]) -> MiaoResult<PsdHeader> {
    if bytes.len() < HEADER_LEN {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件头不完整：需要 {HEADER_LEN} 字节，实际 {}",
            bytes.len()
        )));
    }
    if &bytes[0..4] != SIGNATURE {
        return Err(MiaoError::DecodeFailed("PSD 签名校验失败，文件不是有效的 PSD".into()));
    }
    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != 1 && version != 2 {
        return Err(MiaoError::DecodeFailed(format!("不支持的 PSD 版本 {version}（只接受 1=PSD, 2=PSB）")));
    }
    if bytes[6..12].iter().any(|&b| b != 0) {
        return Err(MiaoError::DecodeFailed("PSD 文件头保留位非零，文件可能已损坏".into()));
    }
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    if channels == 0 || channels > 56 {
        return Err(MiaoError::DecodeFailed(format!("PSD 通道数非法：{channels}（应在 1..=56）")));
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
    Ok(PsdHeader { version, channels, height, width, depth, color_mode })
}

/// 快速排除 PSB 与超限尺寸（色彩模式与位深由 `psd::header::scan` 进一步分流）。
pub fn ensure_tier1_supported(header: &PsdHeader) -> MiaoResult<()> {
    if header.is_psb() {
        return Err(MiaoError::UnsupportedFormat(
            "PSB（超大 PSD）不支持旧版快速头校验路径，请改用原生流式 PSD 解码".into(),
        ));
    }
    if header.pixel_count() > MAX_PIXELS {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 尺寸过大：{}×{} = {} 像素，超过上限 {MAX_PIXELS}",
            header.width, header.height, header.pixel_count()
        )));
    }
    Ok(())
}

/// 读头 + 能力检查 + 最低限度四段骨架校验（防御 `psd` crate 越界切片 panic）。
pub fn prepare_psd(bytes: &[u8]) -> MiaoResult<PsdHeader> {
    let header = parse_header(bytes)?;
    ensure_tier1_supported(&header)?;
    ensure_min_structure(bytes)?;
    Ok(header)
}

fn ensure_min_structure(bytes: &[u8]) -> MiaoResult<()> {
    const MIN_LEN: usize = HEADER_LEN + 12;
    if bytes.len() < MIN_LEN {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件不完整：仅 {} 字节，至少需要 {MIN_LEN} 字节",
            bytes.len()
        )));
    }
    let mut offset = HEADER_LEN;
    for name in ["Color Mode Data", "Image Resources", "Layer and Mask Information"] {
        if bytes.len() < offset + 4 {
            return Err(MiaoError::DecodeFailed(format!("PSD 在 {name} 段处被截断")));
        }
        let len = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        offset = offset
            .checked_add(4)
            .and_then(|n| n.checked_add(len))
            .ok_or_else(|| MiaoError::DecodeFailed(format!("PSD {name} 段长度溢出")))?;
        if bytes.len() < offset {
            return Err(MiaoError::DecodeFailed(format!(
                "PSD {name} 段声明 {len} 字节，但文件剩余不足（需要偏移 {offset}，实际 {}）",
                bytes.len()
            )));
        }
    }
    if bytes.len() < offset + 2 {
        return Err(MiaoError::DecodeFailed("PSD 缺少 Image Data 段（文件被截断）".into()));
    }
    Ok(())
}

#[cfg(test)]
#[path = "psd_header_tests.rs"]
mod tests;
