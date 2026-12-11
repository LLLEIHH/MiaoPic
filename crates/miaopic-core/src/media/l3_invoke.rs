//! L3 动态插件两步宿主内存托管调用器（`probe` → 预算分配 → `decode_into` / `encode_into` / `transcode_into`）。

use std::ffi::CString;
use std::ptr;

use miaopic_codec_abi::{
    MiaoCodecColorSpace, MiaoCodecEncodeParams, MiaoCodecHdrKind, MiaoCodecPixelFormat,
    MiaoCodecProbeInfo, MiaoCodecStatus,
};

use crate::error::{MiaoError, MiaoResult};

use super::decode::{validate_decode_dims, MAX_DECODE_ALLOC_BYTES};
use super::l3_host::{L3DecodedRaw, LoadedL3Codec};
use super::mem_budget::global_transcode_budget;

const MAX_PLUGIN_ICC_BYTES: usize = 16 * 1024 * 1024;

/// L3 宿主托管编码请求参数。
#[derive(Debug, Clone, Copy)]
pub struct L3EncodeRequest<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub format_ext: &'a str,
    pub quality: u8,
    pub lossless: bool,
    pub chroma_444: bool,
    pub icc: Option<&'a [u8]>,
}

impl LoadedL3Codec {
    /// 两步宿主托管解码：`probe` → 尺寸/字节预算校验 → 宿主分配 → `decode_into`。
    pub fn decode_bytes(&self, bytes: &[u8], ext: &str, max_edge: u32) -> MiaoResult<L3DecodedRaw> {
        if bytes.is_empty() {
            return Err(MiaoError::DecodeFailed("L3 解码输入为空".into()));
        }
        let ext_c = CString::new(ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("扩展名包含非法 NUL 字节".into()))?;
        let mut probe = MiaoCodecProbeInfo::default();
        let probe_rc = unsafe {
            (self.probe_fn)(bytes.as_ptr(), bytes.len(), ext_c.as_ptr(), max_edge, &mut probe)
        };
        if MiaoCodecStatus::from_i32(probe_rc) != MiaoCodecStatus::Ok {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} probe 失败 (status={probe_rc})",
                self.info.name
            )));
        }

        let pixels_n = validate_decode_dims(probe.width, probe.height, &self.info.name)?;
        let pixel_fmt = parse_pixel_format(probe.pixel_format)?;
        let min_bytes = pixels_n
            .checked_mul(pixel_fmt.bytes_per_pixel())
            .ok_or_else(|| MiaoError::DecodeFailed("L3 像素缓冲尺寸溢出".into()))?;
        if probe.required_pixel_bytes < min_bytes || probe.required_pixel_bytes > MAX_DECODE_ALLOC_BYTES {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 声明异常像素缓冲大小：{} bytes（合法区间 {min_bytes}..={MAX_DECODE_ALLOC_BYTES}）",
                self.info.name, probe.required_pixel_bytes
            )));
        }
        if probe.required_icc_bytes > MAX_PLUGIN_ICC_BYTES {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 声明异常 ICC 大小：{} bytes",
                self.info.name, probe.required_icc_bytes
            )));
        }

        let _budget = global_transcode_budget().acquire(probe.required_pixel_bytes);
        let mut pixel_buf = vec![0u8; probe.required_pixel_bytes];
        let mut icc_buf = vec![0u8; probe.required_icc_bytes];
        let mut written_icc: usize = 0;

        let dec_rc = unsafe {
            (self.decode_into_fn)(
                bytes.as_ptr(),
                bytes.len(),
                ext_c.as_ptr(),
                max_edge,
                pixel_buf.as_mut_ptr(),
                pixel_buf.len(),
                if icc_buf.is_empty() { ptr::null_mut() } else { icc_buf.as_mut_ptr() },
                icc_buf.len(),
                &mut written_icc,
            )
        };
        if MiaoCodecStatus::from_i32(dec_rc) != MiaoCodecStatus::Ok {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} decode_into 失败 (status={dec_rc})",
                self.info.name
            )));
        }
        pixel_buf.truncate(min_bytes);
        let icc = if written_icc > 0 && written_icc <= icc_buf.len() {
            icc_buf.truncate(written_icc);
            Some(icc_buf)
        } else {
            None
        };

        Ok(L3DecodedRaw {
            plugin_name: self.info.name.clone(),
            width: probe.width,
            height: probe.height,
            natural_width: probe.natural_width.max(probe.width),
            natural_height: probe.natural_height.max(probe.height),
            pixel_format: pixel_fmt,
            color_space: parse_color_space(probe.color_space),
            hdr_kind: parse_hdr_kind(probe.hdr_kind),
            bit_depth: probe.bit_depth.max(8),
            has_alpha: probe.has_alpha != 0,
            max_nits: if probe.max_nits.is_finite() && probe.max_nits > 0.0 {
                probe.max_nits
            } else {
                203.0
            },
            pixels: pixel_buf,
            icc,
        })
    }

    /// 两步宿主分配编码：先查询所需字节数，再由宿主受预算保护精确分配后写入。
    pub fn encode_rgba8(&self, req: &L3EncodeRequest<'_>) -> MiaoResult<Vec<u8>> {
        let Some(encode_fn) = self.encode_into_fn else {
            return Err(MiaoError::UnsupportedFormat(format!(
                "L3 插件 {} 未导出编码接口",
                self.info.name
            )));
        };
        let fmt_c = CString::new(req.format_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("目标格式名非法".into()))?;
        let params = MiaoCodecEncodeParams {
            width: req.width,
            height: req.height,
            quality: req.quality,
            lossless: u8::from(req.lossless),
            chroma_444: u8::from(req.chroma_444),
            _reserved: 0,
            format_ext_utf8: fmt_c.as_ptr(),
            icc_ptr: req.icc.map_or(ptr::null(), |b| b.as_ptr()),
            icc_len: req.icc.map_or(0, |b| b.len()),
        };

        let mut needed: usize = 0;
        let probe_rc = unsafe {
            encode_fn(req.rgba.as_ptr(), req.rgba.len(), &params, ptr::null_mut(), 0, &mut needed)
        };
        if MiaoCodecStatus::from_i32(probe_rc) != MiaoCodecStatus::BufferTooSmall
            || needed == 0
            || needed > MAX_DECODE_ALLOC_BYTES
        {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 编码尺寸查询失败 (status={probe_rc}, needed={needed})",
                self.info.name
            )));
        }

        let _budget = global_transcode_budget().acquire(needed);
        let mut out = vec![0u8; needed];
        let mut written: usize = 0;
        let enc_rc = unsafe {
            encode_fn(req.rgba.as_ptr(), req.rgba.len(), &params, out.as_mut_ptr(), out.len(), &mut written)
        };
        if MiaoCodecStatus::from_i32(enc_rc) != MiaoCodecStatus::Ok || written == 0 || written > out.len() {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 编码失败 (status={enc_rc}, written={written})",
                self.info.name
            )));
        }
        out.truncate(written);
        Ok(out)
    }

    /// 两步宿主分配无损重打包（如 `libjxl` JPEG⇄JXL）。
    pub fn transcode_bytes(&self, src: &[u8], src_ext: &str, dst_ext: &str) -> MiaoResult<Vec<u8>> {
        let Some(transcode_fn) = self.transcode_into_fn else {
            return Err(MiaoError::UnsupportedFormat(format!(
                "L3 插件 {} 未导出无损重打包接口",
                self.info.name
            )));
        };
        let src_c = CString::new(src_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("源格式名非法".into()))?;
        let dst_c = CString::new(dst_ext.trim().trim_start_matches('.').to_ascii_lowercase())
            .map_err(|_| MiaoError::InvalidArgs("目标格式名非法".into()))?;

        let mut needed: usize = 0;
        let probe_rc = unsafe {
            transcode_fn(
                src.as_ptr(),
                src.len(),
                src_c.as_ptr(),
                dst_c.as_ptr(),
                ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if MiaoCodecStatus::from_i32(probe_rc) != MiaoCodecStatus::BufferTooSmall
            || needed == 0
            || needed > MAX_DECODE_ALLOC_BYTES
        {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 无损转码尺寸查询失败 (status={probe_rc}, needed={needed})",
                self.info.name
            )));
        }

        let _budget = global_transcode_budget().acquire(needed);
        let mut out = vec![0u8; needed];
        let mut written: usize = 0;
        let rc = unsafe {
            transcode_fn(
                src.as_ptr(),
                src.len(),
                src_c.as_ptr(),
                dst_c.as_ptr(),
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        if MiaoCodecStatus::from_i32(rc) != MiaoCodecStatus::Ok || written == 0 || written > out.len() {
            return Err(MiaoError::DecodeFailed(format!(
                "L3 插件 {} 无损转码失败 (status={rc}, written={written})",
                self.info.name
            )));
        }
        out.truncate(written);
        Ok(out)
    }
}

fn parse_pixel_format(raw: u32) -> MiaoResult<MiaoCodecPixelFormat> {
    match raw {
        0 => Ok(MiaoCodecPixelFormat::Rgba8),
        1 => Ok(MiaoCodecPixelFormat::Rgba16F),
        2 => Ok(MiaoCodecPixelFormat::Rgba32F),
        other => Err(MiaoError::DecodeFailed(format!("L3 插件返回未知像素格式：{other}"))),
    }
}

fn parse_color_space(raw: u32) -> MiaoCodecColorSpace {
    match raw {
        1 => MiaoCodecColorSpace::LinearScRgb,
        2 => MiaoCodecColorSpace::LinearDisplayP3,
        3 => MiaoCodecColorSpace::Cmyk8,
        _ => MiaoCodecColorSpace::Srgb8,
    }
}

fn parse_hdr_kind(raw: u32) -> MiaoCodecHdrKind {
    match raw {
        1 => MiaoCodecHdrKind::SceneLinear,
        2 => MiaoCodecHdrKind::DisplayPq,
        3 => MiaoCodecHdrKind::DisplayHlg,
        4 => MiaoCodecHdrKind::GainMap,
        _ => MiaoCodecHdrKind::None,
    }
}
