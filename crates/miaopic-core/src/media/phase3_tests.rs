//! 阶段三全格式与流式动图回归测试：
//! PSB / ZIP PSD / 未开启最大兼容性白图防呆 / hayro PDF / AI XMP 缩略图 / DOS-EPS /
//! 设计工程容器（Sketch/Figma/KRA/ORA/Blend/Affinity）/ ICO / QOI / 流式双缓冲动图（GIF/APNG）。

use std::io::Write;

use flate2::write::{DeflateEncoder, GzEncoder};
use flate2::Compression;

use super::anim::{self, AnimationStream};
use super::container;
use super::decode;
use super::eps;
use super::format::{self, ImageFormat};
use super::pdf_ai;
use super::psd::{self, testpsd::PsdBuilder};
use super::qoi;
use super::testdata;

fn build_zip_single(entry_name: &str, payload: &[u8], deflate: bool) -> Vec<u8> {
    let (method, comp): (u16, Vec<u8>) = if deflate {
        let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
        e.write_all(payload).unwrap();
        (8, e.finish().unwrap())
    } else {
        (0, payload.to_vec())
    };
    let name_bytes = entry_name.as_bytes();
    let mut out = Vec::new();
    // Local File Header
    out.extend_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(&comp);

    let cd_offset = out.len() as u32;
    // Central Directory Entry
    out.extend_from_slice(&[0x50, 0x4B, 0x01, 0x02]);
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // local header offset = 0
    out.extend_from_slice(name_bytes);
    let cd_size = (out.len() as u32) - cd_offset;

    // EOCD
    out.extend_from_slice(&[0x50, 0x4B, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_minimal_red_pdf() -> Vec<u8> {
    let stream = b"1 0 0 rg 0 0 100 100 re f\n";
    let mut pdf = Vec::new();
    let mut offsets = vec![0usize];
    pdf.extend_from_slice(b"%PDF-1.4\n");

    let mut push_obj = |body: &[u8]| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(body);
    };
    push_obj(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    push_obj(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    push_obj(b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >>\nendobj\n");
    let obj4 = format!(
        "4 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
        stream.len(),
        std::str::from_utf8(stream).unwrap()
    );
    push_obj(obj4.as_bytes());

    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn psb_zip_psd_and_unmerged_white_placeholder_guard() {
    // 1. PSB v2 (RLE 32-bit 行长表 + 64-bit Layer&Mask)
    let psb_bytes = PsdBuilder::cmyk8(24, 16).psb(true).compression(1).solid(255).build();
    let psb_dec = psd::decode(&psb_bytes).expect("PSB RLE 应原生解码成功");
    assert_eq!((psb_dec.image.width, psb_dec.image.height), (24, 16));
    assert_eq!(psb_dec.info.color_mode, "CMYK");

    // 2. ZIP (compression 2) & ZIP+Prediction (compression 3, 16-bit)
    let zip2 = PsdBuilder::rgb8(16, 12).compression(2).gradient().build();
    let dec2 = psd::decode(&zip2).expect("PSD ZIP (comp=2) 应解码成功");
    assert_eq!((dec2.image.width, dec2.image.height), (16, 12));
    assert_eq!(dec2.image.rgba[0], 200);

    let zip3_16 = PsdBuilder::rgb8(16, 10).depth(16).compression(3).gradient().build();
    let dec3 = psd::decode(&zip3_16).expect("PSD 16-bit ZIP+Pred (comp=3) 应解码成功");
    assert_eq!((dec3.image.width, dec3.image.height), (16, 10));

    // 3. 未开启最大兼容性（ID 1057 has_real_merged_data = false）必须拦截，防止把白图写入缓存
    let unmerged = PsdBuilder::cmyk8(16, 16)
        .solid(255)
        .has_real_merged_data(Some(false))
        .build();
    let err = psd::decode(&unmerged).expect_err("未开启最大兼容性的多图层 CMYK PSD 应阻断白图");
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
    assert!(err.to_string().contains("最大兼容性"));
}

#[test]
fn hayro_renders_pdf_and_ai_xmp_thumbnail_fallback_works() {
    let pdf = build_minimal_red_pdf();
    assert!(pdf_ai::has_pdf_header(&pdf));
    let (img, nw, nh) = pdf_ai::decode_pdf_or_ai_scaled(&pdf, Some(128), false)
        .expect("hayro 应纯 Rust 光栅化最小红色 PDF");
    assert_eq!((img.width, img.height), (128, 128));
    assert!(nw >= 128 && nh >= 128);
    let mid = ((64 * 128) + 64) * 4;
    assert!(img.rgba[mid] > 220 && img.rgba[mid + 1] < 30 && img.rgba[mid + 2] < 30, "中心像素应为红色");

    // 非 PDF 兼容旧版 .ai 内嵌 XMP Base64 JPEG 缩略图回退
    let jpg = testdata::solid_jpeg(32, 24, [30, 180, 90]);
    let b64 = encode_base64_for_test(&jpg);
    let fake_ai = format!(
        "%!PS-Adobe-3.0\n<x:xmpmeta><xmpGImg:image>{b64}</xmpGImg:image></x:xmpmeta>\n%%EOF"
    );
    let (ai_img, _, _) = pdf_ai::decode_pdf_or_ai_scaled(fake_ai.as_bytes(), Some(128), true)
        .expect("旧版 .ai 应抽取 XMP 内嵌 JPEG 缩略图");
    assert_eq!((ai_img.width, ai_img.height), (32, 24));
    assert!(ai_img.rgba[1] > ai_img.rgba[0] + 60);
}

#[test]
fn dos_eps_fast_lane_extracts_embedded_tiff_without_gs() {
    let mut tiff_buf = Vec::new();
    let img = image::RgbaImage::from_pixel(20, 14, image::Rgba([40, 120, 220, 255]));
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut tiff_buf), image::ImageFormat::Tiff)
        .unwrap();

    let mut dos_eps = Vec::new();
    dos_eps.extend_from_slice(&eps::DOS_EPS_MAGIC);
    dos_eps.extend_from_slice(&30u32.to_le_bytes()); // ps_off
    dos_eps.extend_from_slice(&12u32.to_le_bytes()); // ps_len
    dos_eps.extend_from_slice(&0u32.to_le_bytes()); // wmf_off
    dos_eps.extend_from_slice(&0u32.to_le_bytes()); // wmf_len
    dos_eps.extend_from_slice(&42u32.to_le_bytes()); // tiff_off
    dos_eps.extend_from_slice(&(tiff_buf.len() as u32).to_le_bytes()); // tiff_len
    dos_eps.extend_from_slice(&0xFFFFu16.to_le_bytes()); // checksum
    dos_eps.extend_from_slice(b"%!PS-Adobe\n\n");
    dos_eps.extend_from_slice(&tiff_buf);

    let (dec, nw, nh) = eps::decode_eps_scaled(&dos_eps, Some(256)).expect("DOS-EPS 快车道应直提 TIFF");
    assert_eq!((dec.width, dec.height, nw, nh), (20, 14, 20, 14));
    assert!(dec.rgba[2] > 180 && dec.rgba[0] < 80);
}

#[test]
fn design_containers_ico_and_qoi_decode_cleanly() {
    let png = testdata::solid_png(16, 12, [210, 80, 40, 255]);
    // Sketch (Deflate ZIP)
    let sketch = build_zip_single("previews/preview.png", &png, true);
    let (sk_img, _, _) = container::decode_design_container_bytes(&sketch, "sketch").unwrap();
    assert_eq!((sk_img.width, sk_img.height), (16, 12));
    assert_eq!(sk_img.rgba[0], 210);

    // Krita (Stored ZIP)
    let kra = build_zip_single("mergedimage.png", &png, false);
    let (kr_img, _, _) = container::decode_design_container_bytes(&kra, "kra").unwrap();
    assert_eq!((kr_img.width, kr_img.height), (16, 12));

    // Blender Gzip .blend with TEST block (4x2 bottom-up RGBA)
    let mut blend = Vec::new();
    blend.extend_from_slice(b"BLENDER-v304"); // 64-bit LE
    blend.extend_from_slice(b"TEST");
    let test_payload_len = 8 + 4 * 2 * 4;
    blend.extend_from_slice(&(test_payload_len as u32).to_le_bytes());
    blend.extend_from_slice(&0u64.to_le_bytes()); // old_addr
    blend.extend_from_slice(&0u32.to_le_bytes()); // sdna
    blend.extend_from_slice(&1u32.to_le_bytes()); // count
    blend.extend_from_slice(&4i32.to_le_bytes()); // w
    blend.extend_from_slice(&2i32.to_le_bytes()); // h
    // bottom row (y=0 in blend) = blue, top row (y=1 in blend) = green
    for _ in 0..4 {
        blend.extend_from_slice(&[0, 0, 255, 255]);
    }
    for _ in 0..4 {
        blend.extend_from_slice(&[0, 255, 0, 255]);
    }
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&blend).unwrap();
    let blend_gz = gz.finish().unwrap();
    let (bl_img, _, _) = container::decode_design_container_bytes(&blend_gz, "blend").unwrap();
    assert_eq!((bl_img.width, bl_img.height), (4, 2));
    assert_eq!(&bl_img.rgba[0..4], &[0, 255, 0, 255], "垂直翻转后首行应为绿色");
    assert_eq!(&bl_img.rgba[16..20], &[0, 0, 255, 255], "尾行应为蓝色");

    // Affinity binary prefix with embedded PNG
    let mut af = vec![0x00, 0xFF, 0x4B, 0x41, 0, 0, 0, 0];
    af.extend_from_slice(&png);
    let (af_img, _, _) = container::decode_design_container_bytes(&af, "afdesign").unwrap();
    assert_eq!((af_img.width, af_img.height), (16, 12));

    // QOI RGBA roundtrip
    let qoi_src: Vec<u8> = (0..32)
        .flat_map(|i| [(i * 7) as u8, (i * 11) as u8, 120, if i % 2 == 0 { 255 } else { 128 }])
        .collect();
    let qoi_bytes = qoi::encode_qoi_for_test(8, 4, &qoi_src, 4);
    assert_eq!(qoi::probe_qoi_dimensions(&qoi_bytes), Some((8, 4)));
    let qoi_dec = decode::decode(ImageFormat::Qoi, &qoi_bytes).unwrap();
    assert_eq!(qoi_dec.rgba, qoi_src);

    // ICO decode via image crate
    let mut ico_buf = Vec::new();
    let ico_img = image::RgbaImage::from_pixel(16, 16, image::Rgba([90, 200, 250, 255]));
    image::DynamicImage::ImageRgba8(ico_img)
        .write_to(&mut std::io::Cursor::new(&mut ico_buf), image::ImageFormat::Ico)
        .unwrap();
    assert_eq!(format::detect_by_magic(&ico_buf), format::DetectedByMagic::Ico);
    let ico_dec = decode::decode(ImageFormat::Ico, &ico_buf).unwrap();
    assert_eq!((ico_dec.width, ico_dec.height), (16, 16));
}

#[test]
fn streaming_animation_decodes_multiframe_gif_and_resets() {
    let dir = tempfile::tempdir().unwrap();
    let gif_path = dir.path().join("anim.gif");
    {
        let mut f = std::fs::File::create(&gif_path).unwrap();
        let mut enc = gif::Encoder::new(&mut f, 8, 8, &[]).unwrap();
        enc.set_repeat(gif::Repeat::Infinite).unwrap();
        let mut f1 = gif::Frame::from_rgba(8, 8, &mut [255, 0, 0, 255].repeat(64));
        f1.delay = 5; // 50ms
        enc.write_frame(&f1).unwrap();
        let mut f2 = gif::Frame::from_rgba(8, 8, &mut [0, 0, 255, 255].repeat(64));
        f2.delay = 8; // 80ms
        enc.write_frame(&f2).unwrap();
    }

    let probe = anim::probe_animation(&gif_path).unwrap();
    assert!(probe.animated);
    assert_eq!((probe.width, probe.height), (8, 8));

    let mut stream = AnimationStream::open(&gif_path, 0).unwrap();
    let a = stream.next_frame().unwrap().expect("应读出第 0 帧");
    assert_eq!((a.frame_index, a.delay_ms), (0, 50));
    assert!(a.rgba_premul[0] > 200 && a.rgba_premul[2] < 30);

    let b = stream.next_frame().unwrap().expect("应读出第 1 帧");
    assert_eq!((b.frame_index, b.delay_ms), (1, 80));
    assert!(b.rgba_premul[2] > 200 && b.rgba_premul[0] < 30);

    assert!(stream.next_frame().unwrap().is_none(), "流尾应返回 None");
    stream.reset().unwrap();
    let a_again = stream.next_frame().unwrap().expect("reset 后应回到第 0 帧");
    assert_eq!(a_again.frame_index, 0);
}

#[test]
fn pdf_scale_guard_blocks_oversized_mediabox_oom_and_qoi_rejects_truncation() {
    // 1) 超大 PDF 页面 (1,000,000 × 1,000,000 pt)：移除 0.05 下限后输出边长必须收敛至 MAX_PDF_RENDER_EDGE 以内
    let (scale, out_w, out_h) = pdf_ai::compute_pdf_render_scale(1_000_000.0, 1_000_000.0, 2560)
        .expect("超大 PDF 页面应按比例安全缩小而非触发 OOM");
    assert!(scale < 0.05, "不得再被 0.05 下限钳制导致 50000×50000 炸弹，实际 scale={scale}");
    assert!(
        out_w.max(out_h) <= pdf_ai::MAX_PDF_RENDER_EDGE,
        "输出尺寸超限：{out_w}×{out_h}"
    );
    assert!(pdf_ai::compute_pdf_render_scale(0.0, 100.0, 2560).is_err());
    assert!(pdf_ai::compute_pdf_render_scale(f32::NAN, 100.0, 2560).is_err());

    // 2) QOI 截断像素流与缺失结束标记必须报错，不得静默填充残留像素
    let qoi_src = vec![200u8; 8 * 4 * 4];
    let valid_qoi = qoi::encode_qoi_for_test(8, 4, &qoi_src, 4);
    assert!(qoi::decode_qoi(&valid_qoi).is_ok());

    let mut bad_marker = valid_qoi.clone();
    *bad_marker.last_mut().unwrap() = 0x00; // 破坏 8 字节结束标记
    assert!(qoi::decode_qoi(&bad_marker).is_err(), "损坏的 QOI 结束标记必须报错");

    let mut truncated_stream = Vec::new();
    truncated_stream.extend_from_slice(&valid_qoi[..14]); // 仅保留 14 字节头
    truncated_stream.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]); // 无像素数据直接结束
    assert!(qoi::decode_qoi(&truncated_stream).is_err(), "截断的 QOI 像素流必须报错");
}

fn encode_base64_for_test(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}
