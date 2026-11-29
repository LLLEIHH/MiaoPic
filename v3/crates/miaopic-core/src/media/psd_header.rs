//! PSD 文件头解析与安全拦截。
//!
//! ## 为什么需要这个模块
//!
//! `psd` crate 0.3.5 有两个致命限制（实测确认，见 `docs/step-0.3-deps-validation.md`）：
//!
//! 1. **16-bit PSD 会 panic** —— `psd_channel.rs:130` 索引越界，
//!    且 `catch_unwind` 抓不住（`Psd` 未实现 `UnwindSafe`）。
//!    **一个 16-bit PSD 就能崩掉整个导入流程。**
//! 2. **CMYK PSD 返回 `LayerError(InvalidChannel)`** —— 不会 panic，但必然失败。
//!
//! 因此必须在把字节交给 `psd::Psd::from_bytes` **之前**先读文件头，
//! 拦截掉这两类文件并返回结构化错误。
//!
//! ## PSD 文件头布局（前 26 字节）
//!
//! | 偏移 | 长度 | 含义 |
//! |---|---|---|
//! | 0..4   | 4  | 签名 `8BPS` |
//! | 4..6   | 2  | 版本，1 = PSD，2 = PSB |
//! | 6..12  | 6  | 保留，必须全 0 |
//! | 12..14 | 2  | 通道数 1..56 |
//! | 14..18 | 4  | 高度（大端） |
//! | 18..22 | 4  | 宽度（大端） |
//! | 22..24 | 2  | 位深：1/8/16/32 |
//! | 24..26 | 2  | 色彩模式：0=Bitmap 1=Gray 2=Indexed 3=RGB 4=CMYK 7=Multi 8=Duo 9=Lab

use crate::error::{MiaoError, MiaoResult};

/// PSD 文件头固定长度。
pub const HEADER_LEN: usize = 26;

/// 签名。
pub const SIGNATURE: &[u8; 4] = b"8BPS";

/// 色彩模式（PSD 规范定义）。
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
    /// 规范外取值，保留原始数值便于诊断
    Unknown(u16),
}

impl PsdColorMode {
    pub fn from_u16(v: u16) -> Self {
        match v {
            0 => PsdColorMode::Bitmap,
            1 => PsdColorMode::Grayscale,
            2 => PsdColorMode::Indexed,
            3 => PsdColorMode::Rgb,
            4 => PsdColorMode::Cmyk,
            7 => PsdColorMode::Multichannel,
            8 => PsdColorMode::Duotone,
            9 => PsdColorMode::Lab,
            other => PsdColorMode::Unknown(other),
        }
    }

    /// 映射到 `schema.sql` 的 `assets.color_mode` 枚举。
    pub fn as_db_str(self) -> &'static str {
        match self {
            PsdColorMode::Cmyk => "CMYK",
            PsdColorMode::Grayscale | PsdColorMode::Bitmap => "GRAYSCALE",
            PsdColorMode::Lab => "LAB",
            _ => "RGB",
        }
    }
}

/// 解析出的 PSD 文件头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PsdHeader {
    /// 1 = PSD，2 = PSB（超大文档）
    pub version: u16,
    pub channels: u16,
    pub height: u32,
    pub width: u32,
    pub depth: u16,
    pub color_mode: PsdColorMode,
}

impl PsdHeader {
    /// 是否为 PSB（超大 PSD，Tier 1 不支持）。
    pub fn is_psb(&self) -> bool {
        self.version == 2
    }

    /// 像素总数，用于资源上限校验。
    pub fn pixel_count(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// 单张图允许的最大像素数（500 MP）。
///
/// 500MP 约为 22360×22360，远超任何真实设计稿。
/// 这个上限用于防御构造的超大尺寸文件（解压炸弹）。
pub const MAX_PIXELS: u64 = 500_000_000;

/// 从字节前缀解析 PSD 文件头。
///
/// 只读前 26 字节，不解码任何像素数据，因此对任意大小文件都是 O(1)。
pub fn parse_header(bytes: &[u8]) -> MiaoResult<PsdHeader> {
    if bytes.len() < HEADER_LEN {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件头不完整：需要 {HEADER_LEN} 字节，实际 {}",
            bytes.len()
        )));
    }
    if &bytes[0..4] != SIGNATURE {
        return Err(MiaoError::DecodeFailed(
            "PSD 签名校验失败，文件不是有效的 PSD".into(),
        ));
    }

    let version = u16::from_be_bytes([bytes[4], bytes[5]]);
    if version != 1 && version != 2 {
        return Err(MiaoError::DecodeFailed(format!(
            "不支持的 PSD 版本 {version}（只接受 1=PSD, 2=PSB）"
        )));
    }

    // 6..12 保留位必须全 0，非零通常表示文件损坏或被篡改
    if bytes[6..12].iter().any(|&b| b != 0) {
        return Err(MiaoError::DecodeFailed(
            "PSD 文件头保留位非零，文件可能已损坏".into(),
        ));
    }

    let channels = u16::from_be_bytes([bytes[12], bytes[13]]);
    if channels == 0 || channels > 56 {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 通道数非法：{channels}（应在 1..=56）"
        )));
    }

    let height = u32::from_be_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    let width = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);

    if width == 0 || height == 0 {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 尺寸非法：{width}×{height}"
        )));
    }

    let depth = u16::from_be_bytes([bytes[22], bytes[23]]);
    if !matches!(depth, 1 | 8 | 16 | 32) {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 位深非法：{depth}（应为 1/8/16/32）"
        )));
    }

    let color_mode = PsdColorMode::from_u16(u16::from_be_bytes([bytes[24], bytes[25]]));

    Ok(PsdHeader {
        version,
        channels,
        height,
        width,
        depth,
        color_mode,
    })
}

/// Tier 1 能力判定：这个 PSD 是否值得尝试解码。
///
/// **注意（Step 0.3a 后期变更）**：CMYK 与 16-bit 现在**已由原生解码器
/// [`crate::media::psd`] 支持**，不再在此处拦截。本函数只做快速健康检查，
/// 真正的路由由 [`crate::media::psd::needs_native_path`] 决定。
///
/// 保留本函数是为了让路由层能在不解码像素的前提下快速排除明显不可用的文件。
pub fn ensure_tier1_supported(header: &PsdHeader) -> MiaoResult<()> {
    if header.is_psb() {
        return Err(MiaoError::UnsupportedFormat(
            "PSB（超大 PSD）需要「全格式增强插件」(ImageMagick) 才能预览".into(),
        ));
    }

    if header.pixel_count() > MAX_PIXELS {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 尺寸过大：{}×{} = {} 像素，超过上限 {MAX_PIXELS}",
            header.width,
            header.height,
            header.pixel_count()
        )));
    }

    // 色彩模式与位深的支持性由 psd::header::scan 进一步校验
    Ok(())
}

/// 一次完成"读头 + 能力校验"，供解码器直接调用。
///
/// 这是唯一允许接触 PSD 字节的入口——绕过它就等于把 `psd` crate 暴露给
/// 任意用户文件，随时可能 panic。
pub fn prepare_psd(bytes: &[u8]) -> MiaoResult<PsdHeader> {
    let header = parse_header(bytes)?;
    ensure_tier1_supported(&header)?;
    ensure_min_structure(bytes)?;
    Ok(header)
}

/// 校验文件至少具备 PSD 的骨架结构。
///
/// ## 为什么需要这一层
///
/// `psd` crate 0.3.5 的字节读取器**完全没有边界检查**：
///
/// ```ignore
/// pub fn read(&mut self, count: u32) -> &[u8] {
///     let start = self.cursor.position() as usize;
///     let end = start + count as usize;
///     &self.cursor.get_ref()[start..end]   // ← 越界直接 panic
/// }
/// ```
///
/// 因此即使文件头合法，只要文件被截断（下载中断、磁盘损坏、恶意构造），
/// 解析过程就会 panic。而 `catch_unwind` 抓不住（`Psd` 不是 `UnwindSafe`）。
///
/// 这里做的是**最低限度**的结构校验：按 PSD 规范逐段读取长度字段并累加，
/// 确认文件确实包含这些段落。不做像素级校验（那需要完整解码）。
fn ensure_min_structure(bytes: &[u8]) -> MiaoResult<()> {
    // 至少要有完整文件头 + 后续三段各自的长度字段
    const MIN_TAIL: usize = 4 + 4 + 4;
    if bytes.len() < HEADER_LEN + MIN_TAIL {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 文件不完整：仅 {} 字节，至少需要 {} 字节（文件可能已损坏或下载中断）",
            bytes.len(),
            HEADER_LEN + MIN_TAIL
        )));
    }

    let mut offset = HEADER_LEN;

    // 段 1：Color Mode Data —— 4 字节长度 + 内容
    offset = skip_section(bytes, offset, "Color Mode Data")?;
    // 段 2：Image Resources —— 4 字节长度 + 内容
    offset = skip_section(bytes, offset, "Image Resources")?;
    // 段 3：Layer and Mask Information —— 4 字节长度 + 内容
    offset = skip_section(bytes, offset, "Layer and Mask Information")?;

    // 段 4：Image Data —— 至少要有 2 字节压缩方式标志
    if bytes.len() < offset + 2 {
        return Err(MiaoError::DecodeFailed(
            "PSD 缺少 Image Data 段（文件被截断）".into(),
        ));
    }

    Ok(())
}

/// 跳过一个「4 字节大端长度 + 内容」的段落，返回下一段的起始偏移。
fn skip_section(bytes: &[u8], offset: usize, name: &str) -> MiaoResult<usize> {
    if bytes.len() < offset + 4 {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD 在 {name} 段处被截断"
        )));
    }
    let len = u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ]) as usize;

    let next = offset
        .checked_add(4)
        .and_then(|n| n.checked_add(len))
        .ok_or_else(|| MiaoError::DecodeFailed(format!("PSD {name} 段长度溢出")))?;

    if bytes.len() < next {
        return Err(MiaoError::DecodeFailed(format!(
            "PSD {name} 段声明 {len} 字节，但文件剩余不足（需要偏移 {next}，实际 {}）",
            bytes.len()
        )));
    }
    Ok(next)
}

#[cfg(test)]
#[path = "psd_header_tests.rs"]
mod tests;
