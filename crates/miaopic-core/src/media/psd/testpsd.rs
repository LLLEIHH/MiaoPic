//! PSD 测试文件构造器。
//!
//! 用程序化方式生成**结构完整**的 PSD 字节流，覆盖：
//! - 三种色彩模式（Gray / RGB / CMYK）
//! - 两种位深（8 / 16）
//! - 两种压缩（Raw / PackBits）
//! - 带/不带 alpha、带/不带内嵌 ICC
//!
//! 这样测试不依赖外部 fixture 文件，CI 上无需 ImageMagick。

/// 构造 PSD 的便捷构建器。
pub struct PsdBuilder {
    width: u32,
    height: u32,
    mode_raw: u16,
    base_channels: usize,
    depth: u16,
    /// 各通道的样本值（平面顺序），长度 = width * height * channels
    pixel_source: PixelSource,
    compression: u16,
    /// 是否把第 (base_channels+1) 个通道作为 alpha
    with_alpha: bool,
    /// layer_count < 0 表示有真实透明通道
    negative_layer_count: bool,
    /// 内嵌 ICC
    icc: Option<Vec<u8>>,
    /// 额外填充到 Layer and Mask 段的占位字节数（用于验证 seek 跳过大体积图层区）
    extra_layer_padding: usize,
    /// 是否构建 PSB（version 2，64-bit Layer&Mask + 32-bit RLE 行长表）
    psb: bool,
    /// 可选写入 Image Resource ID 1057 (`VersionInfo`) 的 `has_real_merged_data` 标记
    has_real_merged_data: Option<bool>,
}

/// 像素数据来源。
pub enum PixelSource {
    /// 各通道填相同的 PSD 原始值。
    ///
    /// **注意语义**：这是写入文件的**原始字节**，不是油墨百分比。
    /// PSD 的 CMYK 是反相存储的：`255` 表示 0% 油墨（白），`0` 表示 100% 油墨。
    /// 因此"纯白"应传 `255`，"纯黑"应传 `K=0`。
    Solid(u16),
    /// 按像素索引生成渐变（便于验证平面转交错是否正确）
    Gradient,
    /// 显式指定各通道平面（长度必须匹配）
    Planes(Vec<Vec<u8>>),
}

impl PsdBuilder {
    pub fn rgb8(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            mode_raw: 3,
            base_channels: 3,
            depth: 8,
            pixel_source: PixelSource::Solid(0),
            compression: 0,
            with_alpha: false,
            negative_layer_count: false,
            icc: None,
            extra_layer_padding: 0,
            psb: false,
            has_real_merged_data: None,
        }
    }

    pub fn cmyk8(width: u32, height: u32) -> Self {
        Self {
            mode_raw: 4,
            base_channels: 4,
            ..Self::rgb8(width, height)
        }
    }

    pub fn gray8(width: u32, height: u32) -> Self {
        Self {
            mode_raw: 1,
            base_channels: 1,
            ..Self::rgb8(width, height)
        }
    }

    pub fn depth(mut self, depth: u16) -> Self {
        self.depth = depth;
        self
    }

    pub fn solid(mut self, value: u16) -> Self {
        self.pixel_source = PixelSource::Solid(value);
        self
    }

    pub fn gradient(mut self) -> Self {
        self.pixel_source = PixelSource::Gradient;
        self
    }

    pub fn planes(mut self, p: Vec<Vec<u8>>) -> Self {
        self.pixel_source = PixelSource::Planes(p);
        self
    }

    pub fn compression(mut self, c: u16) -> Self {
        self.compression = c;
        self
    }

    pub fn with_alpha(mut self, yes: bool) -> Self {
        self.with_alpha = yes;
        self
    }

    pub fn negative_layer_count(mut self, yes: bool) -> Self {
        self.negative_layer_count = yes;
        self
    }

    pub fn with_icc(mut self, icc: Vec<u8>) -> Self {
        self.icc = Some(icc);
        self
    }

    /// 在 Layer and Mask 段追加大量无效占位数据，模拟百 MB 多图层 PSD 的图层体量。
    pub fn with_extra_layer_padding(mut self, padding_bytes: usize) -> Self {
        self.extra_layer_padding = padding_bytes;
        self
    }

    pub fn psb(mut self, yes: bool) -> Self {
        self.psb = yes;
        self
    }

    pub fn has_real_merged_data(mut self, flag: Option<bool>) -> Self {
        self.has_real_merged_data = flag;
        self
    }

    /// 生成完整的 PSD 字节流。
    pub fn build(self) -> Vec<u8> {
        let bps = (self.depth as usize) / 8;
        let pixel_count = (self.width as usize) * (self.height as usize);
        let channels = self.base_channels + usize::from(self.with_alpha);

        let mut out = Vec::new();

        // ---------- 1. 文件头 ----------
        out.extend_from_slice(b"8BPS");
        let version: u16 = if self.psb { 2 } else { 1 };
        out.extend_from_slice(&version.to_be_bytes());
        out.extend_from_slice(&[0u8; 6]); // reserved
        out.extend_from_slice(&(channels as u16).to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.depth.to_be_bytes());
        out.extend_from_slice(&self.mode_raw.to_be_bytes());

        // ---------- 2. Color Mode Data ----------
        out.extend_from_slice(&0u32.to_be_bytes());

        // ---------- 3. Image Resources ----------
        let mut resources = Vec::new();
        if let Some(icc) = &self.icc {
            resources.extend_from_slice(b"8BIM");
            resources.extend_from_slice(&1039u16.to_be_bytes());
            resources.push(0);
            resources.push(0);
            resources.extend_from_slice(&(icc.len() as u32).to_be_bytes());
            resources.extend_from_slice(icc);
            if icc.len() % 2 == 1 {
                resources.push(0);
            }
        }
        if let Some(merged_flag) = self.has_real_merged_data {
            resources.extend_from_slice(b"8BIM");
            resources.extend_from_slice(&1057u16.to_be_bytes());
            resources.push(0);
            resources.push(0);
            let payload: [u8; 6] = [0, 0, 0, 1, u8::from(merged_flag), 0];
            resources.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            resources.extend_from_slice(&payload);
        }
        out.extend_from_slice(&(resources.len() as u32).to_be_bytes());
        out.extend_from_slice(&resources);

        // ---------- 4. Layer and Mask Information ----------
        let mut layer = Vec::new();
        let count: i16 = if self.negative_layer_count { -1 } else { 1 };
        if self.psb {
            layer.extend_from_slice(&8u64.to_be_bytes()); // 64-bit layer_info_len
        } else {
            layer.extend_from_slice(&8u32.to_be_bytes()); // 32-bit layer_info_len
        }
        layer.extend_from_slice(&count.to_be_bytes()); // layer_count
        layer.extend_from_slice(&0u32.to_be_bytes()); // channel image data len
        layer.extend_from_slice(&0u32.to_be_bytes()); // global layer mask len
        if self.extra_layer_padding > 0 {
            layer.resize(layer.len() + self.extra_layer_padding, 0xAB);
        }
        if self.psb {
            out.extend_from_slice(&(layer.len() as u64).to_be_bytes());
        } else {
            out.extend_from_slice(&(layer.len() as u32).to_be_bytes());
        }
        out.extend_from_slice(&layer);

        // ---------- 5. Image Data Section ----------
        out.extend_from_slice(&self.compression.to_be_bytes());

        let planes = self.make_planes(pixel_count, bps);

        match self.compression {
            0 => {
                for p in &planes {
                    out.extend_from_slice(p);
                }
            }
            1 => {
                let row_bytes = self.width as usize * bps;
                let rows_per_channel = self.height as usize;
                let mut encoded_rows: Vec<Vec<u8>> = Vec::new();
                for p in &planes {
                    for y in 0..rows_per_channel {
                        let row = &p[y * row_bytes..(y + 1) * row_bytes];
                        encoded_rows.push(packbits_encode(row));
                    }
                }
                for er in &encoded_rows {
                    if self.psb {
                        out.extend_from_slice(&(er.len() as u32).to_be_bytes());
                    } else {
                        out.extend_from_slice(&(er.len() as u16).to_be_bytes());
                    }
                }
                for er in &encoded_rows {
                    out.extend_from_slice(er);
                }
            }
            2 | 3 => {
                use flate2::{write::ZlibEncoder, Compression};
                use std::io::Write;
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                let w = self.width as usize;
                let h = self.height as usize;
                let row_bytes = w * bps;
                for p in &planes {
                    if self.compression == 2 {
                        enc.write_all(p).unwrap();
                    } else {
                        let mut pred = p.clone();
                        for y in 0..h {
                            let row = &mut pred[y * row_bytes..(y + 1) * row_bytes];
                            if bps == 1 {
                                for x in (1..w).rev() {
                                    row[x] = row[x].wrapping_sub(row[x - 1]);
                                }
                            } else if bps == 2 {
                                for x in (1..w).rev() {
                                    let cur = u16::from_be_bytes([row[x * 2], row[x * 2 + 1]]);
                                    let prev = u16::from_be_bytes([row[(x - 1) * 2], row[(x - 1) * 2 + 1]]);
                                    row[x * 2..x * 2 + 2].copy_from_slice(&cur.wrapping_sub(prev).to_be_bytes());
                                }
                            }
                        }
                        enc.write_all(&pred).unwrap();
                    }
                }
                out.extend_from_slice(&enc.finish().unwrap());
            }
            _ => unreachable!("测试构造器支持 0/1/2/3 压缩"),
        }

        out
    }

    /// 生成通道平面数据。
    fn make_planes(&self, pixel_count: usize, bps: usize) -> Vec<Vec<u8>> {
        if let PixelSource::Planes(ref p) = self.pixel_source {
            return p.clone();
        }

        let channels = self.base_channels + usize::from(self.with_alpha);
        let mut planes = Vec::with_capacity(channels);

        for c in 0..channels {
            let mut plane = Vec::with_capacity(pixel_count * bps);
            for i in 0..pixel_count {
                let v: u16 = match self.pixel_source {
                    PixelSource::Solid(s) => s,
                    PixelSource::Gradient => {
                        // 每个通道不同基色，便于验证平面转交错
                        let base = match c {
                            0 => 200u16,
                            1 => 120u16,
                            2 => 60u16,
                            3 => 255u16, // alpha / K
                            _ => 128u16,
                        };
                        // 按像素位置做轻微变化
                        base.wrapping_add((i % 8) as u16)
                    }
                    PixelSource::Planes(_) => unreachable!(),
                };

                if bps == 2 {
                    plane.extend_from_slice(&v.to_be_bytes());
                } else {
                    plane.push(v as u8);
                }
            }
            planes.push(plane);
        }
        planes
    }
}

/// 极简 PackBits 编码（字面量模式即可，测试只需能被正确解压）。
///
/// 每 128 字节一组字面量，这是最坏情况但完全合法。
pub(crate) fn packbits_encode(row: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < row.len() {
        let chunk = (row.len() - i).min(128);
        out.push((chunk - 1) as u8);
        out.extend_from_slice(&row[i..i + chunk]);
        i += chunk;
    }
    if out.is_empty() {
        // 空行：写一个空操作
        out.push(0x80);
    }
    out
}

/// 生成「纯白」的 PSD 原始值。
///
/// PSD 的 CMYK 反相存储：255 = 0% 油墨 = 白。
/// RGB/灰度同样用 255 表示白。
pub fn white_value() -> u16 {
    255
}

/// 生成「纯黑」的 CMYK 通道平面。
///
/// PSD 中纯黑是 C=M=Y=255（0% 彩色油墨）、K=0（100% 黑油墨）。
pub fn cmyk_black_planes(n: usize) -> Vec<Vec<u8>> {
    let mut planes = Vec::with_capacity(4);
    for _ in 0..3 {
        planes.push(vec![255u8; n]); // C/M/Y = 0% 油墨
    }
    planes.push(vec![0u8; n]); // K = 100% 油墨
    planes
}

/// 生成「纯白」的 CMYK 通道平面（全 255 = 0% 油墨）。
pub fn cmyk_white_planes(n: usize) -> Vec<Vec<u8>> {
    (0..4).map(|_| vec![255u8; n]).collect()
}

/// PSD 原始值 → lcms2 期望的正向油墨值。
///
/// 供测试断言使用，明确说明两者的反相关系。
pub fn psd_to_ink(v: u8) -> u8 {
    255u8.wrapping_sub(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_produces_valid_signature() {
        let psd = PsdBuilder::rgb8(4, 4).build();
        assert_eq!(&psd[0..4], b"8BPS");
        assert_eq!(u16::from_be_bytes([psd[4], psd[5]]), 1);
    }

    #[test]
    fn builder_encodes_dimensions_correctly() {
        let psd = PsdBuilder::rgb8(7, 5).build();
        assert_eq!(u32::from_be_bytes([psd[14], psd[15], psd[16], psd[17]]), 5); // height
        assert_eq!(u32::from_be_bytes([psd[18], psd[19], psd[20], psd[21]]), 7); // width
        assert_eq!(u16::from_be_bytes([psd[24], psd[25]]), 3); // RGB
    }

    #[test]
    fn packbits_encode_roundtrips_through_decoder() {
        let data: Vec<u8> = (0..=255u8).collect();
        let enc = packbits_encode(&data);
        let mut dst = vec![0u8; data.len()];
        let n = super::super::rle::decode_row(&enc, &mut dst).unwrap();
        assert_eq!(n, data.len());
        assert_eq!(dst, data);
    }
}
