//! PSD 五段式二进制扫描。
//!
//! 严格按 PSD 规范顺序推进游标，**只读取必要字段，其余直接 seek 跳过**：
//!
//! ```text
//! [1. File Header 26B]      签名/版本/通道数/尺寸/位深/色彩模式
//! [2. Color Mode Data]      4B 长度 + 内容，直接跳过
//! [3. Image Resources]      遍历 8BIM，仅提取 ID 1039（内嵌 ICC）
//! [4. Layer and Mask]       读长度，窥视 layer_count 判断透明，然后 seek 跳过
//! [5. Image Data Section]   压缩方式 + 通道平面数据
//! ```
//!
//! 第 4 段通常占文件体积的 80%~95%。直接 seek 跳过是「几百 MB PSD 几十毫秒出图」
//! 的关键——不解码任何图层像素。

use std::io::{Read, Seek, SeekFrom};

use crate::error::{MiaoError, MiaoResult};

/// 文件头固定长度。
pub const HEADER_LEN: usize = 26;

/// 单个 PSD 允许的最大像素数（256 MP ≈ 16000×16000）。
///
/// 超过则降级 Tier 2：Tier 1 走全内存平面缓冲，超大图会撑爆内存。
pub const MAX_PIXELS: u64 = 256_000_000;

/// Image Resources 中内嵌 ICC Profile 的资源 ID。
pub const RES_ICC_PROFILE: u16 = 1039;

/// ICC Profile 的合理大小上限（16 MB），防御构造的超大资源块。
const MAX_ICC_BYTES: u32 = 16 * 1024 * 1024;

/// PSD 色彩模式（仅关注 Tier 1 能处理的三类）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsdMode {
    Grayscale,
    Rgb,
    Cmyk,
}

impl PsdMode {
    /// 该模式的基础通道数（不含 alpha / 专色）。
    pub fn base_channels(self) -> usize {
        match self {
            PsdMode::Grayscale => 1,
            PsdMode::Rgb => 3,
            PsdMode::Cmyk => 4,
        }
    }

    /// 映射到 `schema.sql` 的 `assets.color_mode`。
    pub fn as_db_str(self) -> &'static str {
        match self {
            PsdMode::Grayscale => "GRAYSCALE",
            PsdMode::Rgb => "RGB",
            PsdMode::Cmyk => "CMYK",
        }
    }
}

/// 解析出的完整头部信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsdMeta {
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    /// 位深：1 / 8 / 16 / 32
    pub depth: u16,
    pub mode: PsdMode,
    /// 是否存在真实透明通道（依据 `layer_count < 0` 判定）
    pub has_alpha: bool,
    /// 内嵌 ICC Profile（Image Resources ID 1039），可能为 None
    pub embedded_icc: Option<Vec<u8>>,
    /// Image Data Section 的起始偏移
    pub image_data_offset: u64,
    /// 压缩方式：0 = Raw，1 = PackBits RLE
    pub compression: u16,
}

impl PsdMeta {
    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// 每通道每行的字节数。
    pub fn row_bytes(&self) -> usize {
        self.width as usize * self.bytes_per_sample()
    }

    /// 每个样本的字节数（8-bit = 1，16-bit = 2）。
    pub fn bytes_per_sample(&self) -> usize {
        (self.depth as usize) / 8
    }

    /// 实际需要解码的通道数（基础通道 + 确认的 alpha）。
    pub fn needed_channels(&self) -> usize {
        self.mode.base_channels() + usize::from(self.has_alpha)
    }
}

/// 读取大端 u16。
fn read_u16_be<R: Read>(r: &mut R) -> MiaoResult<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 读取 u16 失败（文件被截断）: {e}")))?;
    Ok(u16::from_be_bytes(b))
}

/// 读取大端 i16。
fn read_i16_be<R: Read>(r: &mut R) -> MiaoResult<i16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 读取 i16 失败（文件被截断）: {e}")))?;
    Ok(i16::from_be_bytes(b))
}

/// 读取大端 u32。
fn read_u32_be<R: Read>(r: &mut R) -> MiaoResult<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 读取 u32 失败（文件被截断）: {e}")))?;
    Ok(u32::from_be_bytes(b))
}

/// seek 到绝对偏移，并对越界给出明确错误。
fn seek_to<R: Seek>(r: &mut R, pos: u64) -> MiaoResult<()> {
    r.seek(SeekFrom::Start(pos))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD seek 到 {pos} 失败: {e}")))?;
    Ok(())
}

/// 跳过 n 字节。
fn skip<R: Seek>(r: &mut R, n: u64) -> MiaoResult<()> {
    r.seek(SeekFrom::Current(n as i64))
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 跳过 {n} 字节失败: {e}")))?;
    Ok(())
}

/// 执行五段式扫描，返回元信息。
///
/// **不读取任何像素数据**，因此对几百 MB 的文件也是毫秒级。
pub fn scan<R: Read + Seek>(r: &mut R) -> MiaoResult<PsdMeta> {
    // ---------- 1. File Header ----------
    let mut header = [0u8; HEADER_LEN];
    r.read_exact(&mut header)
        .map_err(|e| MiaoError::DecodeFailed(format!("PSD 文件头不完整: {e}")))?;

    if &header[0..4] != b"8BPS" {
        return Err(MiaoError::DecodeFailed(
            "PSD 签名校验失败，不是有效的 PSD 文件".into(),
        ));
    }

    let version = u16::from_be_bytes([header[4], header[5]]);
    if version != 1 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD 版本 {version}（PSB）需要「全格式增强插件」处理"
        )));
    }

    if header[6..12].iter().any(|&b| b != 0) {
        return Err(MiaoError::DecodeFailed(
            "PSD 文件头保留位非零，文件可能已损坏".into(),
        ));
    }

    let channels = u16::from_be_bytes([header[12], header[13]]) as usize;
    let height = u32::from_be_bytes([header[14], header[15], header[16], header[17]]);
    let width = u32::from_be_bytes([header[18], header[19], header[20], header[21]]);
    let depth = u16::from_be_bytes([header[22], header[23]]);
    let mode_raw = u16::from_be_bytes([header[24], header[25]]);

    if width == 0 || height == 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 尺寸非法：{width}×{height}"
        )));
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

    // ---------- 2. Color Mode Data ----------
    let color_mode_len = read_u32_be(r)?;
    skip(r, u64::from(color_mode_len))?;

    // ---------- 3. Image Resources ----------
    let resources_len = read_u32_be(r)?;
    let resources_start = r
        .stream_position()
        .map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let resources_end = resources_start
        .checked_add(u64::from(resources_len))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD Image Resources 长度溢出".into()))?;

    let embedded_icc = extract_icc(r, resources_end)?;
    seek_to(r, resources_end)?;

    // ---------- 4. Layer and Mask Information ----------
    let layer_section_len = read_u32_be(r)?;
    let layer_section_start = r
        .stream_position()
        .map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let layer_section_end = layer_section_start
        .checked_add(u64::from(layer_section_len))
        .ok_or_else(|| MiaoError::DecodeFailed("PSD Layer&Mask 长度溢出".into()))?;

    // 仅窥视 layer_count 判断是否存在真实透明通道
    let has_alpha = peek_has_transparency(r, layer_section_len)?;

    // 关键性能点：直接跳过整个图层区（通常占文件 80%~95%）
    seek_to(r, layer_section_end)?;

    // ---------- 5. Image Data Section ----------
    let image_data_offset = r
        .stream_position()
        .map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
    let compression = read_u16_be(r)?;
    if compression != 0 && compression != 1 {
        return Err(MiaoError::UnsupportedFormat(format!(
            "PSD Image Data 压缩方式 {compression} 不受支持（仅 0=Raw, 1=PackBits）"
        )));
    }

    Ok(PsdMeta {
        width,
        height,
        channels,
        depth,
        mode,
        has_alpha,
        embedded_icc,
        image_data_offset: image_data_offset + 2, // 跳过 compression 字段
        compression,
    })
}

/// 遍历 Image Resources，提取 ID 1039 的内嵌 ICC Profile。
///
/// 资源块结构：`8BIM` + 资源ID(u16) + Pascal 名称（长度含首字节，补齐偶数）
/// + 数据长度(u32) + 数据（补齐偶数）。
fn extract_icc<R: Read + Seek>(r: &mut R, end_pos: u64) -> MiaoResult<Option<Vec<u8>>> {
    loop {
        let pos = r
            .stream_position()
            .map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;
        // 至少需要 4(sig) + 2(id) + 1(name_len) + 4(data_len) = 11 字节
        if pos + 11 > end_pos {
            return Ok(None);
        }

        let mut sig = [0u8; 4];
        if r.read_exact(&mut sig).is_err() {
            return Ok(None);
        }
        if &sig != b"8BIM" {
            // 非 8BIM 块，说明格式异常或已到末尾
            return Ok(None);
        }

        let res_id = read_u16_be(r)?;

        // Pascal 字符串：首字节是长度（不含自身），随后是字符，总长补齐到偶数
        let mut name_len_buf = [0u8; 1];
        r.read_exact(&mut name_len_buf)
            .map_err(|e| MiaoError::DecodeFailed(format!("PSD 资源名读取失败: {e}")))?;
        let name_len = name_len_buf[0] as u64;

        // 名字域总字节 = 1(长度字节) + name_len，需补齐到偶数
        let name_total = 1 + name_len;
        let name_pad = if name_total % 2 == 1 { name_total + 1 } else { name_total };
        skip(r, name_pad - 1)?; // 已读过长度字节

        let data_size = read_u32_be(r)?;

        if res_id == RES_ICC_PROFILE && data_size > 0 && data_size <= MAX_ICC_BYTES {
            let mut buf = vec![0u8; data_size as usize];
            r.read_exact(&mut buf).map_err(|e| {
                MiaoError::DecodeFailed(format!("PSD 内嵌 ICC 读取失败（文件被截断）: {e}"))
            })?;
            return Ok(Some(buf));
        }

        // 跳过数据（补齐偶数）
        let padded = u64::from(data_size) + u64::from(data_size % 2);
        skip(r, padded)?;
    }
}

/// 窥视 Layer and Mask 段开头，判断是否存在真实透明通道。
///
/// **Adobe 规范**：`layer_count < 0` 才表示第 1 个额外通道是合并图像的真实
/// 透明通道；否则第 4 通道只是普通选区蒙版，不能当透明度用（否则图会被扣黑）。
fn peek_has_transparency<R: Read + Seek>(r: &mut R, section_len: u32) -> MiaoResult<bool> {
    if section_len < 6 {
        return Ok(false);
    }

    // 记录起始位置，窥视后要回到原处（调用方会 seek 到 end，但保持契约清晰）
    let saved = r
        .stream_position()
        .map_err(|e| MiaoError::DecodeFailed(e.to_string()))?;

    let layer_info_len = read_u32_be(r)?;
    let has = if layer_info_len >= 2 {
        let layer_count = read_i16_be(r)?;
        layer_count < 0
    } else {
        false
    };

    seek_to(r, saved)?;
    Ok(has)
}

#[cfg(test)]
#[path = "header_tests.rs"]
mod tests;
