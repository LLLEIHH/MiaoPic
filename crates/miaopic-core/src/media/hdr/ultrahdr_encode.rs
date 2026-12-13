//! UltraHDR JPEG（ISO 21496-1 + XMP `hdrgm` + MPF）纯 Rust 合规编码器。
//!
//! 采用纯 `Apache-2.0` 的 `ultrahdr-core`（无 AGPL `zentone` / `zenjpeg` 依赖）计算增益图与元数据，
//! 配合 `jpeg-encoder` 编码主图（嵌入目标 SDR ICC）与低分辨率增益图，并完成字节精确的 MPF 封装。

use half::f16;
use jpeg_encoder::{ColorType, Encoder};
use ultrahdr_core::gainmap::{compute_gainmap, GainMapConfig};
use ultrahdr_core::{
    pixel_buffer_from_vec, serialize_iso21496_fmt, ColorPrimaries, GainMapMetadata, Iso21496Format,
    PixelFormat, TransferFunction, Unstoppable,
};

use crate::error::{MiaoError, MiaoResult};
use crate::media::decode::DecodedImage;

use super::math::SDR_REF_WHITE_NITS;
use super::{HdrLinearImage, LinearColorSpace};

const XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const ISO_21496_PRIMARY_STUB: &[u8] = b"urn:iso:std:iso:ts:21496:-1\0\0\0\0\0";
const MPF_PREFIX: &[u8] = b"MPF\0";
const MPF_PAYLOAD_LEN: usize = 86; // 4 ("MPF\0") + 8 (TIFF) + 2 (cnt) + 36 (3 IFDs) + 4 (next) + 32 (2 entries)

/// 使用 `ultrahdr-core` + `jpeg-encoder` 将线性 HDR 图与对应 8-bit SDR 基图编码为标准 UltraHDR JPEG。
pub fn encode_ultrahdr_jpeg(
    hdr: &HdrLinearImage,
    sdr_base: &DecodedImage,
    quality: u8,
    sdr_icc: Option<&[u8]>,
    sdr_is_display_p3: bool,
) -> MiaoResult<Vec<u8>> {
    if hdr.width == 0 || hdr.height == 0 || hdr.width > 65_535 || hdr.height > 65_535 {
        return Err(MiaoError::InvalidArgs(format!(
            "UltraHDR JPEG 尺寸越界：{}×{}（最大 65535）",
            hdr.width, hdr.height
        )));
    }
    if hdr.width != sdr_base.width || hdr.height != sdr_base.height {
        return Err(MiaoError::InvalidArgs(format!(
            "UltraHDR 编码 HDR ({}×{}) 与 SDR 基图 ({}×{}) 尺寸不一致",
            hdr.width, hdr.height, sdr_base.width, sdr_base.height
        )));
    }

    let hdr_bytes = half_slice_to_le_bytes(&hdr.rgba16f);
    let hdr_primaries = match hdr.color_space {
        LinearColorSpace::ScRgb => ColorPrimaries::Bt709,
        LinearColorSpace::LinearDisplayP3 => ColorPrimaries::DisplayP3,
    };
    let hdr_buf = pixel_buffer_from_vec(
        hdr_bytes,
        hdr.width,
        hdr.height,
        PixelFormat::RgbaF16,
        hdr_primaries,
        TransferFunction::Linear,
    )
    .map_err(|e| MiaoError::DecodeFailed(format!("构造 UltraHDR HDR 缓冲失败: {e}")))?;

    let sdr_primaries = if sdr_is_display_p3 {
        ColorPrimaries::DisplayP3
    } else {
        ColorPrimaries::Bt709
    };
    let sdr_buf = pixel_buffer_from_vec(
        sdr_base.rgba.clone(),
        sdr_base.width,
        sdr_base.height,
        PixelFormat::Rgba8,
        sdr_primaries,
        TransferFunction::Srgb,
    )
    .map_err(|e| MiaoError::DecodeFailed(format!("构造 UltraHDR SDR 缓冲失败: {e}")))?;

    let max_boost = (hdr.max_nits / SDR_REF_WHITE_NITS).clamp(1.25, 16.0);
    let scale_factor = if hdr.width.min(hdr.height) >= 64 { 4 } else { 1 };
    let config = GainMapConfig {
        scale_factor,
        gamma: 1.0,
        multi_channel: false,
        min_boost: 1.0,
        max_boost,
        base_offset: 1.0 / 64.0,
        alternate_offset: 1.0 / 64.0,
        base_hdr_headroom: 1.0,
        alternate_hdr_headroom: max_boost,
    };

    let (gainmap, meta) = compute_gainmap(&hdr_buf, &sdr_buf, &config, Unstoppable)
        .map_err(|e| MiaoError::DecodeFailed(format!("ultrahdr-core 计算增益图失败: {e}")))?;

    let gm_quality = quality.clamp(70, 95);
    let gm_jpeg = encode_gainmap_jpeg(&gainmap, &meta, gm_quality)?;
    let primary_jpeg = encode_primary_jpeg(sdr_base, quality.clamp(1, 100), sdr_icc, gm_jpeg.len())?;

    let mut out = Vec::with_capacity(primary_jpeg.len() + gm_jpeg.len());
    out.extend_from_slice(&primary_jpeg);
    out.extend_from_slice(&gm_jpeg);
    Ok(out)
}

fn half_slice_to_le_bytes(halfs: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(halfs.len() * 2);
    for &bits in halfs {
        // 确保写入非 NaN / 非负半精度，避免异常值污染增益图范围
        let v = f16::from_bits(bits).to_f32();
        let clean = if v.is_finite() { v.clamp(-16.0, 65_000.0) } else { 0.0 };
        bytes.extend_from_slice(&f16::from_f32(clean).to_le_bytes());
    }
    bytes
}

fn encode_gainmap_jpeg(
    gm: &ultrahdr_core::GainMap,
    meta: &GainMapMetadata,
    quality: u8,
) -> MiaoResult<Vec<u8>> {
    let (w, h) = (
        u16::try_from(gm.width).map_err(|_| MiaoError::InvalidArgs("GainMap 宽度超限".into()))?,
        u16::try_from(gm.height).map_err(|_| MiaoError::InvalidArgs("GainMap 高度超限".into()))?,
    );
    let mut buf = Vec::new();
    let mut enc = Encoder::new(&mut buf, quality);
    enc.set_optimized_huffman_tables(true);

    let xmp = build_gainmap_xmp_segment(meta);
    enc.add_app_segment(1, xmp)
        .map_err(|e| MiaoError::DecodeFailed(format!("写入 GainMap XMP APP1 失败: {e}")))?;

    let iso_body = serialize_iso21496_fmt(meta, Iso21496Format::JpegApp2BodyWithUrn);
    enc.add_app_segment(2, iso_body)
        .map_err(|e| MiaoError::DecodeFailed(format!("写入 GainMap ISO 21496-1 APP2 失败: {e}")))?;

    let color_type = if gm.channels == 1 { ColorType::Luma } else { ColorType::Rgb };
    enc.encode(&gm.data, w, h, color_type)
        .map_err(|e| MiaoError::DecodeFailed(format!("GainMap JPEG 编码失败: {e}")))?;
    Ok(buf)
}

fn encode_primary_jpeg(
    sdr: &DecodedImage,
    quality: u8,
    sdr_icc: Option<&[u8]>,
    gm_byte_len: usize,
) -> MiaoResult<Vec<u8>> {
    let (w, h) = (
        u16::try_from(sdr.width).map_err(|_| MiaoError::InvalidArgs("SDR 主图宽度超限".into()))?,
        u16::try_from(sdr.height).map_err(|_| MiaoError::InvalidArgs("SDR 主图高度超限".into()))?,
    );
    let mut rgb = Vec::with_capacity((sdr.width as usize) * (sdr.height as usize) * 3);
    for px in sdr.rgba.chunks_exact(4) {
        if px[3] == 255 {
            rgb.extend_from_slice(&px[..3]);
        } else {
            let a = u16::from(px[3]);
            let inv = 255 - a;
            rgb.push(((u16::from(px[0]) * a + 255 * inv) / 255) as u8);
            rgb.push(((u16::from(px[1]) * a + 255 * inv) / 255) as u8);
            rgb.push(((u16::from(px[2]) * a + 255 * inv) / 255) as u8);
        }
    }

    let mut primary = Vec::new();
    let mut enc = Encoder::new(&mut primary, quality);
    enc.set_optimized_huffman_tables(true);
    if let Some(icc) = sdr_icc.filter(|b| !b.is_empty()) {
        enc.add_icc_profile(icc)
            .map_err(|e| MiaoError::DecodeFailed(format!("写入 UltraHDR 主图 ICC 失败: {e}")))?;
    }
    enc.add_app_segment(1, build_primary_xmp_segment(gm_byte_len))
        .map_err(|e| MiaoError::DecodeFailed(format!("写入 UltraHDR 主图 XMP 失败: {e}")))?;
    enc.add_app_segment(2, ISO_21496_PRIMARY_STUB.to_vec())
        .map_err(|e| MiaoError::DecodeFailed(format!("写入 UltraHDR 主图 ISO 标记失败: {e}")))?;
    enc.add_app_segment(2, build_mpf_payload(0, 0, 0))
        .map_err(|e| MiaoError::DecodeFailed(format!("写入 UltraHDR MPF 占位段失败: {e}")))?;

    enc.encode(&rgb, w, h, ColorType::Rgb)
        .map_err(|e| MiaoError::DecodeFailed(format!("UltraHDR 主图 JPEG 编码失败: {e}")))?;

    patch_mpf_offsets(&mut primary, gm_byte_len)?;
    Ok(primary)
}

fn build_primary_xmp_segment(gm_len: usize) -> Vec<u8> {
    let xml = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="http://ns.google.com/photos/1.0/container/item/" hdrgm:Version="1.0"><Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="Primary" Item:Mime="image/jpeg"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Semantic="GainMap" Item:Mime="image/jpeg" Item:Length="{gm_len}"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#
    );
    let mut out = Vec::with_capacity(XMP_PREFIX.len() + xml.len());
    out.extend_from_slice(XMP_PREFIX);
    out.extend_from_slice(xml.as_bytes());
    out
}

fn build_gainmap_xmp_segment(meta: &GainMapMetadata) -> Vec<u8> {
    let c0 = &meta.channels[0];
    let xml = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0" hdrgm:GainMapMin="{:.6}" hdrgm:GainMapMax="{:.6}" hdrgm:Gamma="{:.6}" hdrgm:OffsetSDR="{:.6}" hdrgm:OffsetHDR="{:.6}" hdrgm:HDRCapacityMin="{:.6}" hdrgm:HDRCapacityMax="{:.6}" hdrgm:BaseRenditionIsHDR="False"/></rdf:RDF></x:xmpmeta>"#,
        c0.min,
        c0.max,
        c0.gamma,
        c0.base_offset,
        c0.alternate_offset,
        meta.base_hdr_headroom,
        meta.alternate_hdr_headroom,
    );
    let mut out = Vec::with_capacity(XMP_PREFIX.len() + xml.len());
    out.extend_from_slice(XMP_PREFIX);
    out.extend_from_slice(xml.as_bytes());
    out
}

/// 构造固定 86 字节的大端 MPF APP2 载荷（`MPF\0` + TIFF 头 + 3 个 IFD 标签 + 2 个 MP Entry）。
fn build_mpf_payload(primary_size: u32, gm_size: u32, gm_rel_offset: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(MPF_PAYLOAD_LEN);
    v.extend_from_slice(MPF_PREFIX);
    // TIFF Header (Big-Endian: MM 00 2A, IFD0 offset = 8)
    v.extend_from_slice(&[0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08]);
    // IFD0 entry count = 3
    v.extend_from_slice(&3u16.to_be_bytes());
    // Tag 0xB000 MPFVersion (UNDEFINED, count=4, value="0100")
    v.extend_from_slice(&[0xB0, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x04]);
    v.extend_from_slice(b"0100");
    // Tag 0xB001 NumberOfImages (LONG, count=1, value=2)
    v.extend_from_slice(&[0xB0, 0x01, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01]);
    v.extend_from_slice(&2u32.to_be_bytes());
    // Tag 0xB002 MPEntry (UNDEFINED, count=32, offset=8 + 2 + 36 + 4 = 50)
    v.extend_from_slice(&[0xB0, 0x02, 0x00, 0x07, 0x00, 0x00, 0x00, 0x20]);
    v.extend_from_slice(&50u32.to_be_bytes());
    // Next IFD offset = 0
    v.extend_from_slice(&0u32.to_be_bytes());
    // MP Entry 0: Primary JPEG (attr = 0x030000 baseline primary, size, offset=0, dep=0)
    v.extend_from_slice(&0x0003_0000u32.to_be_bytes());
    v.extend_from_slice(&primary_size.to_be_bytes());
    v.extend_from_slice(&0u32.to_be_bytes());
    v.extend_from_slice(&0u32.to_be_bytes());
    // MP Entry 1: Gain Map JPEG (attr = 0x000000 undefined, size, rel_offset, dep=0)
    v.extend_from_slice(&0u32.to_be_bytes());
    v.extend_from_slice(&gm_size.to_be_bytes());
    v.extend_from_slice(&gm_rel_offset.to_be_bytes());
    v.extend_from_slice(&0u32.to_be_bytes());
    debug_assert_eq!(v.len(), MPF_PAYLOAD_LEN);
    v
}

fn patch_mpf_offsets(primary: &mut [u8], gm_byte_len: usize) -> MiaoResult<()> {
    let seg_len_be = ((MPF_PAYLOAD_LEN + 2) as u16).to_be_bytes();
    let needle = [0xFF, 0xE2, seg_len_be[0], seg_len_be[1], b'M', b'P', b'F', 0x00];
    let seg_start = primary
        .windows(needle.len())
        .position(|w| w == needle)
        .ok_or_else(|| MiaoError::DecodeFailed("UltraHDR 编码未找到 MPF 占位段".into()))?;
    let mpf_tiff_base = seg_start + 8; // 跳过 FF E2 + u16 len + "MPF\0"
    let primary_len = u32::try_from(primary.len())
        .map_err(|_| MiaoError::DecodeFailed("UltraHDR 主图体积超过 4GB".into()))?;
    let gm_len = u32::try_from(gm_byte_len)
        .map_err(|_| MiaoError::DecodeFailed("UltraHDR GainMap 体积超过 4GB".into()))?;
    let gm_rel_off = u32::try_from(primary.len().saturating_sub(mpf_tiff_base))
        .map_err(|_| MiaoError::DecodeFailed("UltraHDR MPF 偏移溢出".into()))?;

    let patched = build_mpf_payload(primary_len, gm_len, gm_rel_off);
    primary[seg_start + 4..seg_start + 4 + MPF_PAYLOAD_LEN].copy_from_slice(&patched);
    Ok(())
}
