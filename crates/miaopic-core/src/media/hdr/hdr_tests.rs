//! HDR 三大范式与 9 种格式综合单元测试。

use std::io::Cursor;

use half::f16;

use super::exr::{decode_exr, probe_exr_metadata};
use super::isobmff::probe_isobmff;
use super::math::{
    hlg_rgb_to_scrgb, mul_mat3, nits_to_pq, pq_eotf_to_scrgb, primaries_to_rec709_matrix,
    tone_map_agx, tone_map_bt2390, ColorPrimaries, TransferFunction, SDR_REF_WHITE_NITS,
};
use super::png3::{decode_png_hdr, probe_png_hdr};
use super::raw::{decode_radiance_hdr, extract_raw_embedded_jpeg};
use super::tiff_hdr::{decode_tiff_hdr, probe_tiff_hdr};
use super::ultrahdr::{decode_ultrahdr_linear, decode_ultrahdr_sdr_base_with_icc, probe_ultrahdr};
use super::{HdrKind, ToneMapOperator};
use crate::media::format::{detect_by_magic, detect_format, DetectedByMagic, ImageFormat};
use crate::media::testdata;

#[test]
fn pq_eotf_maps_203_nits_to_one_and_1000_nits_to_4_92() {
    let v_203 = nits_to_pq(SDR_REF_WHITE_NITS);
    let scrgb_203 = pq_eotf_to_scrgb(v_203);
    assert!((scrgb_203 - 1.0).abs() < 0.01, "203 nits 应精确落到 1.0，实际 {scrgb_203}");

    let v_1000 = nits_to_pq(1000.0);
    let scrgb_1000 = pq_eotf_to_scrgb(v_1000);
    assert!(
        (scrgb_1000 - (1000.0 / 203.0)).abs() < 0.05,
        "1000 nits 应落到 ~4.92，实际 {scrgb_1000}"
    );
}

#[test]
fn hlg_and_wide_gamut_preserve_negative_scrgb_values() {
    let peak = hlg_rgb_to_scrgb([1.0, 1.0, 1.0], ColorPrimaries::Bt2020);
    assert!(peak[0] > 4.0, "HLG 峰白应 > 4.0 scRGB，实际 {:?}", peak);

    // 纯 BT.2020 绿色转到 Rec.709 线性时 R 通道必为负值（不可截断）
    let mat = primaries_to_rec709_matrix(ColorPrimaries::Bt2020);
    let rec709 = mul_mat3(&mat, [0.0, 1.0, 0.0]);
    assert!(rec709[0] < -0.5, "BT.2020 纯绿在 scRGB 中 R 应为负值，实际 {:?}", rec709);
}

#[test]
fn tone_mappers_compress_high_dynamic_range_smoothly() {
    let agx_low = tone_map_agx([0.18, 0.18, 0.18]);
    let agx_hi = tone_map_agx([8.0, 8.0, 8.0]);
    assert!(agx_hi[0] > agx_low[0] && agx_hi[0] <= 1.0);

    let bt_mid = tone_map_bt2390([0.5, 0.5, 0.5], 1000.0);
    let bt_hi = tone_map_bt2390([4.5, 4.5, 4.5], 1000.0);
    assert!(bt_hi[0] > bt_mid[0] && bt_hi[0] <= 1.0);
}

/// 构造最小合法无压缩扫描线 OpenEXR（HALF 16-bit 浮点，含 >1.0 高光）。
fn build_minimal_exr(w: u32, h: u32, rgb: [f32; 3]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&[0x76, 0x2F, 0x31, 0x01]); // magic
    b.extend_from_slice(&2u32.to_le_bytes()); // version 2, scanline

    // channels attribute (B, G, R 按字母序, HALF = 1)
    let mut chlist = Vec::new();
    for name in [b"B\0".as_slice(), b"G\0".as_slice(), b"R\0".as_slice()] {
        chlist.extend_from_slice(name);
        chlist.extend_from_slice(&1i32.to_le_bytes()); // HALF
        chlist.push(0); // pLinear
        chlist.extend_from_slice(&[0, 0, 0]);
        chlist.extend_from_slice(&1i32.to_le_bytes()); // xSampling
        chlist.extend_from_slice(&1i32.to_le_bytes()); // ySampling
    }
    chlist.push(0);
    push_exr_attr(&mut b, "channels", "chlist", &chlist);
    push_exr_attr(&mut b, "compression", "compression", &[0u8]); // NO_COMPRESSION
    let mut dw = Vec::new();
    dw.extend_from_slice(&0i32.to_le_bytes());
    dw.extend_from_slice(&0i32.to_le_bytes());
    dw.extend_from_slice(&(w as i32 - 1).to_le_bytes());
    dw.extend_from_slice(&(h as i32 - 1).to_le_bytes());
    push_exr_attr(&mut b, "dataWindow", "box2i", &dw);
    push_exr_attr(&mut b, "displayWindow", "box2i", &dw);
    push_exr_attr(&mut b, "lineOrder", "lineOrder", &[0u8]);
    b.push(0); // end of header

    let table_start = b.len();
    b.resize(table_start + (h as usize) * 8, 0);

    let line_bytes = (w as usize) * 3 * 2;
    let b_h = f16::from_f32(rgb[2]).to_le_bytes();
    let g_h = f16::from_f32(rgb[1]).to_le_bytes();
    let r_h = f16::from_f32(rgb[0]).to_le_bytes();

    for y in 0..h {
        let off = b.len() as u64;
        let tpos = table_start + (y as usize) * 8;
        b[tpos..tpos + 8].copy_from_slice(&off.to_le_bytes());
        b.extend_from_slice(&(y as i32).to_le_bytes());
        b.extend_from_slice(&(line_bytes as u32).to_le_bytes());
        for _ in 0..w {
            b.extend_from_slice(&b_h);
        }
        for _ in 0..w {
            b.extend_from_slice(&g_h);
        }
        for _ in 0..w {
            b.extend_from_slice(&r_h);
        }
    }
    b
}

fn push_exr_attr(buf: &mut Vec<u8>, name: &str, ty: &str, val: &[u8]) {
    buf.extend_from_slice(name.as_bytes());
    buf.push(0);
    buf.extend_from_slice(ty.as_bytes());
    buf.push(0);
    buf.extend_from_slice(&(val.len() as u32).to_le_bytes());
    buf.extend_from_slice(val);
}

#[test]
fn decodes_openexr_linear_float_and_preserves_hdr_highlights() {
    let exr = build_minimal_exr(4, 3, [4.0, 2.0, 0.5]);
    assert_eq!(detect_by_magic(&exr), DetectedByMagic::Exr);
    let meta = probe_exr_metadata(&exr).unwrap();
    assert_eq!(meta.kind, HdrKind::SceneLinear);
    assert_eq!(meta.bit_depth, 16);

    let img = decode_exr(&exr).unwrap();
    assert_eq!((img.width, img.height), (4, 3));
    let r0 = f16::from_bits(img.rgba16f[0]).to_f32();
    let g0 = f16::from_bits(img.rgba16f[1]).to_f32();
    let b0 = f16::from_bits(img.rgba16f[2]).to_f32();
    assert!((r0 - 4.0).abs() < 0.02, "EXR 高光 4.0 不应被截断，实际 {r0}");
    assert!((g0 - 2.0).abs() < 0.02);
    assert!((b0 - 0.5).abs() < 0.02);

    let sdr = img.to_srgb_rgba8(ToneMapOperator::Auto, 0.0).unwrap();
    assert!(sdr.rgba[0] > sdr.rgba[1] && sdr.rgba[1] > sdr.rgba[2]);
}

#[test]
fn decodes_radiance_hdr_rgbe_natively() {
    // 构造标准 Radiance HDR 未压缩 RGBE（2×2，亮值 > 1.0）
    let mut hdr = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 2\n".to_vec();
    // RGBE: [200, 128, 64, 130] => scale = 2^(130-128)/256 = 4/256 => R ≈ 3.125, G ≈ 2.0, B ≈ 1.0
    for _ in 0..4 {
        hdr.extend_from_slice(&[200, 128, 64, 130]);
    }
    assert_eq!(detect_by_magic(&hdr), DetectedByMagic::RadianceHdr);
    let img = decode_radiance_hdr(&hdr).unwrap();
    assert_eq!((img.width, img.height), (2, 2));
    assert_eq!(img.kind, HdrKind::SceneLinear);
    let r = f16::from_bits(img.rgba16f[0]).to_f32();
    assert!(r > 2.5, "Radiance HDR 高光应 > 2.5，实际 {r}");
}

#[test]
fn decodes_png_3rd_edition_cicp_pq_16bit() {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut buf), 2, 2);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Sixteen);
        let mut writer = enc.write_header().unwrap();
        // 写入 W3C PNG 3rd Edition cICP: BT.2020(9), PQ(16), Identity(0), FullRange(1)
        writer
            .write_chunk(png::chunk::cICP, &[9, 16, 0, 1])
            .unwrap();
        // 75% PQ 信号 ≈ 1000 nits
        let pq_1000 = (nits_to_pq(1000.0) * 65535.0).round() as u16;
        let mut px = Vec::new();
        for _ in 0..4 {
            px.extend_from_slice(&pq_1000.to_be_bytes());
            px.extend_from_slice(&pq_1000.to_be_bytes());
            px.extend_from_slice(&pq_1000.to_be_bytes());
        }
        writer.write_image_data(&px).unwrap();
    }

    let meta = probe_png_hdr(&buf).expect("应识别 PNG 3rd Edition PQ");
    assert_eq!(meta.kind, HdrKind::DisplayPQ);
    assert_eq!(meta.bit_depth, 16);

    let img = decode_png_hdr(&buf).unwrap().unwrap();
    let r = f16::from_bits(img.rgba16f[0]).to_f32();
    assert!(r > 4.0 && r < 5.5, "1000 nits PQ PNG 应映射到 ~4.92 scRGB，实际 {r}");
}

#[test]
fn decodes_ultrahdr_jpeg_xmp_and_gain_map() {
    let sdr_base = testdata::solid_jpeg(8, 8, [180, 180, 180]);
    let gain_map = testdata::solid_jpeg(4, 4, [250, 250, 250]); // 高增益（避开 testdata x%7==0 255+1 溢出）

    // 在主图 SOI 后插入带 hdrgm XMP 的 APP1，末尾拼接增益图副图
    let xmp_xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0" hdrgm:GainMapMin="0.0" hdrgm:GainMapMax="2.0" hdrgm:Gamma="1.0" hdrgm:OffsetSDR="0.015625" hdrgm:OffsetHDR="0.015625" hdrgm:HDRCapacityMax="2.0"/></rdf:RDF></x:xmpmeta>"#;
    let mut app1_payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    app1_payload.extend_from_slice(xmp_xml.as_bytes());
    let seg_len = (app1_payload.len() + 2) as u16;

    let mut uhdr = Vec::new();
    uhdr.extend_from_slice(&sdr_base[0..2]); // SOI
    uhdr.extend_from_slice(&[0xFF, 0xE1]);
    uhdr.extend_from_slice(&seg_len.to_be_bytes());
    uhdr.extend_from_slice(&app1_payload);
    uhdr.extend_from_slice(&sdr_base[2..]);
    uhdr.extend_from_slice(&gain_map);

    let meta = probe_ultrahdr(&uhdr).expect("应识别 Ultra HDR JPEG");
    assert_eq!(meta.kind, HdrKind::GainMap);

    let (base_img, _) = decode_ultrahdr_sdr_base_with_icc(&uhdr, false).unwrap();
    assert_eq!((base_img.width, base_img.height), (8, 8));

    let hdr_img = decode_ultrahdr_linear(&uhdr, 1.0).unwrap().unwrap();
    assert_eq!((hdr_img.width, hdr_img.height), (8, 8));
    let r_hdr = f16::from_bits(hdr_img.rgba16f[0]).to_f32();
    assert!(r_hdr > 1.5, "合成 Gain Map Max=2.0(4x) 后亮度应 > 1.5，实际 {r_hdr}");
}

#[test]
fn decodes_float32_hdr_tiff_natively() {
    let mut buf = Vec::new();
    {
        let mut enc = tiff::encoder::TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
        let pixels: Vec<f32> = vec![3.5, 1.5, 0.25, 3.5, 1.5, 0.25, 3.5, 1.5, 0.25, 3.5, 1.5, 0.25];
        enc.write_image::<tiff::encoder::colortype::RGB32Float>(2, 2, &pixels)
            .unwrap();
    }

    let meta = probe_tiff_hdr(&buf).expect("应识别 Float32 HDR TIFF");
    assert_eq!(meta.kind, HdrKind::SceneLinear);
    assert_eq!(meta.bit_depth, 32);

    let img = decode_tiff_hdr(&buf).unwrap().unwrap();
    let r = f16::from_bits(img.rgba16f[0]).to_f32();
    assert!((r - 3.5).abs() < 0.05, "Float TIFF 3.5 高光应保留，实际 {r}");
}

#[test]
fn probes_avif_heic_isobmff_cicp_and_apple_gainmap() {
    // 构造最小 ISOBMFF: ftyp(avif) + meta(iprp(ipco(ispe + pixi + colr(nclx BT.2020 PQ))))
    fn make_box(ty: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
        v.extend_from_slice(ty);
        v.extend_from_slice(body);
        v
    }
    let ftyp = make_box(b"ftyp", b"avif\0\0\0\0mif1avif");
    let ispe = make_box(b"ispe", &[0, 0, 0, 0, 0, 0, 7, 128, 0, 0, 4, 56]); // 1920x1080
    let pixi = make_box(b"pixi", &[0, 0, 0, 0, 3, 10, 10, 10]); // 10-bit
    let colr = make_box(b"colr", &[b'n', b'c', b'l', b'x', 0, 9, 0, 16, 0, 9, 0x80]); // BT.2020 PQ
    let mut ipco_body = Vec::new();
    ipco_body.extend_from_slice(&ispe);
    ipco_body.extend_from_slice(&pixi);
    ipco_body.extend_from_slice(&colr);
    let iprp = make_box(b"iprp", &make_box(b"ipco", &ipco_body));
    let mut meta_body = vec![0, 0, 0, 0];
    meta_body.extend_from_slice(&iprp);
    let meta_box = make_box(b"meta", &meta_body);

    let mut avif = Vec::new();
    avif.extend_from_slice(&ftyp);
    avif.extend_from_slice(&meta_box);

    assert_eq!(detect_by_magic(&avif), DetectedByMagic::Avif);
    let p = probe_isobmff(&avif);
    assert_eq!((p.width, p.height), (1920, 1080));
    assert_eq!(p.bit_depth, 10);
    let cicp = p.cicp.unwrap();
    assert_eq!(cicp.primaries, ColorPrimaries::Bt2020);
    assert_eq!(cicp.transfer, TransferFunction::Pq);
    assert_eq!(p.to_hdr_metadata("AVIF").unwrap().kind, HdrKind::DisplayPQ);

    // 模拟 Apple HEIC Gain Map
    let heic_ftyp = make_box(b"ftyp", b"heic\0\0\0\0mif1heic");
    let auxc = make_box(b"auxC", b"\0\0\0\0urn:com:apple:photo:2020:aux:hdrgainmap\0");
    let mut heic = Vec::new();
    heic.extend_from_slice(&heic_ftyp);
    let mut heic_meta = vec![0, 0, 0, 0];
    heic_meta.extend_from_slice(&make_box(b"iprp", &make_box(b"ipco", &auxc)));
    heic.extend_from_slice(&make_box(b"meta", &heic_meta));
    assert_eq!(detect_by_magic(&heic), DetectedByMagic::Heif);
    let ph = probe_isobmff(&heic);
    assert!(ph.has_gain_map && ph.is_apple_gain_map);
    assert_eq!(ph.to_hdr_metadata("HEIF/HEIC").unwrap().kind, HdrKind::GainMap);
}

#[test]
fn probes_avif_multi_ispe_and_irot_effective_dimensions() {
    fn make_box(ty: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
        v.extend_from_slice(ty);
        v.extend_from_slice(body);
        v
    }
    let ftyp = make_box(b"ftyp", b"avif\0\0\0\0mif1avif");
    // 含缩略图/tile ispe (512x512)、窄高图 ispe (1024x3072) 与主图 ispe (4032x3024) + 90° 逆时针旋转 (irot=1)
    let ispe_tile = make_box(b"ispe", &[0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 2, 0]);
    let ispe_tall = make_box(b"ispe", &[0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 12, 0]);
    let ispe_main = make_box(b"ispe", &[0, 0, 0, 0, 0, 0, 15, 192, 0, 0, 11, 208]); // 4032x3024
    let irot = make_box(b"irot", &[1]); // 90 deg CCW => 宽高对调
    let mut ipco_body = Vec::new();
    ipco_body.extend_from_slice(&ispe_tile);
    ipco_body.extend_from_slice(&ispe_tall);
    ipco_body.extend_from_slice(&ispe_main);
    ipco_body.extend_from_slice(&irot);
    let iprp = make_box(b"iprp", &make_box(b"ipco", &ipco_body));
    let mut meta_body = vec![0, 0, 0, 0];
    meta_body.extend_from_slice(&iprp);
    let mut avif = Vec::new();
    avif.extend_from_slice(&ftyp);
    avif.extend_from_slice(&make_box(b"meta", &meta_body));

    let p = probe_isobmff(&avif);
    assert_eq!((p.width, p.height), (4032, 3024));
    assert_eq!(p.rotation_quarter_turns, 1);
    assert_eq!(p.effective_dimensions(), Some((3024, 4032)));
}

#[test]
fn camera_raw_detection_beats_tiff_magic_and_extracts_embedded_jpeg() {
    let embedded = testdata::solid_jpeg(32, 24, [120, 180, 220]);
    // 构造以 TIFF LE 魔数开头并内嵌高清 JPEG 的模拟 DNG / CR2 文件
    let mut raw_bytes = vec![0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00];
    raw_bytes.extend_from_slice(&[0u8; 64]);
    raw_bytes.extend_from_slice(&embedded);
    raw_bytes.extend_from_slice(&[0u8; 32]);

    assert_eq!(
        detect_format(std::path::Path::new("shot.dng"), &raw_bytes).unwrap(),
        ImageFormat::CameraRaw
    );
    assert_eq!(
        detect_format(std::path::Path::new("shot.arw"), &raw_bytes).unwrap(),
        ImageFormat::CameraRaw
    );

    let extracted = extract_raw_embedded_jpeg(&raw_bytes).expect("应提取出内嵌 JPEG");
    assert_eq!(extracted.len(), embedded.len());
}

#[test]
fn omni_bar_hdr_search_filters_by_hdr_type_and_color_shortcut() {
    use crate::db::conn::{Db, OpenMode};
    use crate::db::migrate::migrate;
    use crate::search::{search, SearchRequest};

    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("hdr-search.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    db.conn_mut()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r1','主库','C:/lib','managed',0,1,1)",
            [],
        )
        .unwrap();

    let rows = [
        ("a_sdr", "sdr.png", "png", "RGB", 8, "none"),
        ("a_exr", "sky.exr", "exr", "HDR", 16, "scene_linear"),
        ("a_pq", "tv.png", "png", "HDR", 16, "pq"),
        ("a_gm", "phone.jpg", "jpg", "HDR", 10, "gain_map"),
    ];
    for (id, name, ext, cm, bd, ht) in rows {
        db.conn_mut()
            .execute(
                "INSERT INTO assets
                 (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
                  aspect_ratio,color_mode,bit_depth,hdr_type,rating,note,source_url,is_offline,
                  is_trashed,mtime_ms,imported_at,updated_at,hlc_ts)
                 VALUES (?1,'r1',?2,?2,?3,100,?1,100,100,1.0,?4,?5,?6,0,'','',0,0,1,1,1,'')",
                rusqlite::params![id, name, ext, cm, bd, ht],
            )
            .unwrap();
    }

    let req = |q: &str| SearchRequest {
        query_text: q.to_string(),
        ..Default::default()
    };

    let r_all_hdr = search(db.conn(), &req("A/ HDR=1")).unwrap();
    assert_eq!(r_all_hdr.total, 3, "HDR=1 应命中 3 张 HDR 素材");

    let r_c_hdr = search(db.conn(), &req("A/ C=HDR")).unwrap();
    assert_eq!(r_c_hdr.total, 3, "C=HDR 快捷语法应与 HDR=1 等价");

    let r_pq = search(db.conn(), &req("A/ HDR=PQ")).unwrap();
    assert_eq!(r_pq.total, 1);
    assert_eq!(r_pq.cards[0].id, "a_pq");
    assert_eq!(r_pq.cards[0].hdr_type, "pq");

    let r_sdr = search(db.conn(), &req("A/ HDR=0")).unwrap();
    assert_eq!(r_sdr.total, 1);
    assert_eq!(r_sdr.cards[0].id, "a_sdr");
}

#[test]
fn binary_icc_with_raw_pq_bytes_outside_desc_is_not_hdr() {
    fn build_icc(desc_ascii: &str, extra_rtrc_bytes: &[u8]) -> Vec<u8> {
        // 标准 ICC v2 头 128B + tag_count(2) + 2*12B 目录表 = 156B
        let desc_offset: u32 = 160;
        let mut desc_tag = Vec::new();
        desc_tag.extend_from_slice(b"desc");
        desc_tag.extend_from_slice(&0u32.to_be_bytes());
        desc_tag.extend_from_slice(&((desc_ascii.len() + 1) as u32).to_be_bytes());
        desc_tag.extend_from_slice(desc_ascii.as_bytes());
        desc_tag.push(0);
        while desc_tag.len() % 4 != 0 {
            desc_tag.push(0);
        }

        let rtrc_offset: u32 = desc_offset + desc_tag.len() as u32;
        let mut rtrc_tag = extra_rtrc_bytes.to_vec();
        while rtrc_tag.len() % 4 != 0 {
            rtrc_tag.push(0);
        }

        let total_size = rtrc_offset + rtrc_tag.len() as u32;
        let mut icc = vec![0u8; total_size as usize];
        icc[0..4].copy_from_slice(&total_size.to_be_bytes());
        icc[36..40].copy_from_slice(b"acsp");
        icc[128..132].copy_from_slice(&2u32.to_be_bytes());

        // tag 0: desc
        icc[132..136].copy_from_slice(b"desc");
        icc[136..140].copy_from_slice(&desc_offset.to_be_bytes());
        icc[140..144].copy_from_slice(&(desc_tag.len() as u32).to_be_bytes());

        // tag 1: rTRC（包含随机二进制 "PQ"/"HLG" 字节序列）
        icc[144..148].copy_from_slice(b"rTRC");
        icc[148..152].copy_from_slice(&rtrc_offset.to_be_bytes());
        icc[152..156].copy_from_slice(&(rtrc_tag.len() as u32).to_be_bytes());

        icc[desc_offset as usize..desc_offset as usize + desc_tag.len()]
            .copy_from_slice(&desc_tag);
        icc[rtrc_offset as usize..rtrc_offset as usize + rtrc_tag.len()]
            .copy_from_slice(&rtrc_tag);
        icc
    }

    let sdr_icc_with_pq_noise = build_icc("sRGB IEC61966-2.1", b"curv\0\0\0\0PQ\0\0HLG\0pq");
    assert!(
        super::detect_hdr_from_icc_profile(&sdr_icc_with_pq_noise).is_none(),
        "ICC LUT/rTRC 二进制曲线内偶然出现 'PQ'/'HLG' 字节不得误判为 HDR"
    );

    let real_pq_icc = build_icc("ITU-R BT.2020 PQ", b"curv\0\0\0\0");
    let detected = super::detect_hdr_from_icc_profile(&real_pq_icc)
        .expect("desc 标签声明 BT.2020 PQ 应准确识别为 PQ CICP");
    assert_eq!(detected.transfer, TransferFunction::Pq);
}

#[test]
fn bt2390_cpu_matches_normalized_gpu_formula_and_soft_gamut_compress() {
    use super::math::{soft_gamut_compress, tone_map_bt2390_with_params, Bt2390Params};

    // 1. 验证 maxLumNorm 归一化与预计算参数一致性：1000 nits -> 203 nits SDR 目标
    let params = Bt2390Params::new(1000.0, 1.0);
    let expected_max_pq = nits_to_pq(1000.0);
    let expected_target_pq = nits_to_pq(SDR_REF_WHITE_NITS);
    let expected_norm = expected_target_pq / expected_max_pq;
    let expected_ks = 1.5 * expected_norm - 0.5;
    assert!((params.max_lum_pq - expected_max_pq).abs() < 1e-6);
    assert!((params.max_lum_norm - expected_norm).abs() < 1e-6);
    assert!((params.ks - expected_ks).abs() < 1e-6);

    // 膝点以下（e1Norm <= ks）必须严格恒等映射（0 亮度偏移）
    let below_knee = [0.25, 0.25, 0.25];
    let mapped_low = tone_map_bt2390_with_params(below_knee, &params);
    assert!(
        (mapped_low[0] - 0.25).abs() < 1e-3,
        "膝点以下 BT.2390 应保持恒等映射，实际 {:?}",
        mapped_low
    );

    // 峰值输入（1000 nits ≈ 4.926 scRGB）精确收敛至 1.0 SDR 白
    let peak_scrgb = 1000.0 / SDR_REF_WHITE_NITS;
    let mapped_peak = tone_map_bt2390_with_params([peak_scrgb; 3], &params);
    assert!(
        (mapped_peak[0] - 1.0).abs() < 1e-3,
        "峰值亮度经归一化 BT.2390 应收敛至 1.0，实际 {:?}",
        mapped_peak
    );

    // 2. 广色域负值（BT.2020 纯绿在 Rec.709 中的负 R）应被 soft_gamut_compress 沿亮度拉回 >= 0 且保留亮度
    let wide_green = [-0.5876, 1.1329, -0.1006];
    let orig_lum = 0.2126 * wide_green[0] + 0.7152 * wide_green[1] + 0.0722 * wide_green[2];
    let compressed = soft_gamut_compress(wide_green);
    assert!(compressed.iter().all(|&v| v >= 0.0));
    let comp_lum = 0.2126 * compressed[0] + 0.7152 * compressed[1] + 0.0722 * compressed[2];
    assert!(
        (comp_lum - orig_lum).abs() < 1e-3,
        "软色域压缩应保持亮度守恒: orig={orig_lum}, comp={comp_lum}"
    );
    let bt_wide = tone_map_bt2390(wide_green, 1000.0);
    assert!(bt_wide[0] > 0.0 && bt_wide[1] > bt_wide[0], "广色域负值经软压缩后应平滑去饱和而非硬截断 R=0");
}

#[test]
fn openexr_supports_decreasing_y_and_rejects_chroma_subsampling() {
    // 1. 构造 DECREASING_Y 顺序、不同行不同颜色的 EXR（y=0 红, y=1 绿, y=2 蓝，但块按 y=2,1,0 存放）
    let mut b = Vec::new();
    b.extend_from_slice(&[0x76, 0x2F, 0x31, 0x01]);
    b.extend_from_slice(&2u32.to_le_bytes());

    let mut chlist = Vec::new();
    for name in [b"B\0".as_slice(), b"G\0".as_slice(), b"R\0".as_slice()] {
        chlist.extend_from_slice(name);
        chlist.extend_from_slice(&1i32.to_le_bytes());
        chlist.push(0);
        chlist.extend_from_slice(&[0, 0, 0]);
        chlist.extend_from_slice(&1i32.to_le_bytes());
        chlist.extend_from_slice(&1i32.to_le_bytes());
    }
    chlist.push(0);
    push_exr_attr(&mut b, "channels", "chlist", &chlist);
    push_exr_attr(&mut b, "compression", "compression", &[0u8]);
    let mut dw = Vec::new();
    dw.extend_from_slice(&0i32.to_le_bytes());
    dw.extend_from_slice(&10i32.to_le_bytes()); // 非零 y_min = 10
    dw.extend_from_slice(&1i32.to_le_bytes());  // width = 2
    dw.extend_from_slice(&12i32.to_le_bytes()); // height = 3 (y = 10, 11, 12)
    push_exr_attr(&mut b, "dataWindow", "box2i", &dw);
    push_exr_attr(&mut b, "displayWindow", "box2i", &dw);
    push_exr_attr(&mut b, "lineOrder", "lineOrder", &[1u8]); // DECREASING_Y
    b.push(0);

    let table_start = b.len();
    b.resize(table_start + 3 * 8, 0);
    let row_colors = [[1.0f32, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 3.0]];
    let line_bytes = 2usize * 3 * 2;
    // 按倒序写入 chunk (y = 12, 11, 10)
    for (idx, row_i) in [2usize, 1, 0].into_iter().enumerate() {
        let off = b.len() as u64;
        b[table_start + idx * 8..table_start + (idx + 1) * 8].copy_from_slice(&off.to_le_bytes());
        let chunk_y = 10i32 + row_i as i32;
        b.extend_from_slice(&chunk_y.to_le_bytes());
        b.extend_from_slice(&(line_bytes as u32).to_le_bytes());
        let c = row_colors[row_i];
        for ch_val in [c[2], c[1], c[0]] {
            let hbits = f16::from_f32(ch_val).to_le_bytes();
            b.extend_from_slice(&hbits);
            b.extend_from_slice(&hbits);
        }
    }

    let img = decode_exr(&b).expect("DECREASING_Y + 非零 y_min 应准确解码");
    assert_eq!((img.width, img.height), (2, 3));
    // row 0 (y=10) -> R=1.0
    assert!((f16::from_bits(img.rgba16f[0]).to_f32() - 1.0).abs() < 0.01);
    // row 1 (y=11) -> G=2.0
    assert!((f16::from_bits(img.rgba16f[2 * 4 + 1]).to_f32() - 2.0).abs() < 0.01);
    // row 2 (y=12) -> B=3.0
    assert!((f16::from_bits(img.rgba16f[4 * 4 + 2]).to_f32() - 3.0).abs() < 0.01);

    // 2. xSampling = 2 子采样 EXR 必须被拒绝以交由 L3 插件
    let mut sub = Vec::new();
    sub.extend_from_slice(&[0x76, 0x2F, 0x31, 0x01]);
    sub.extend_from_slice(&2u32.to_le_bytes());
    let mut ch_sub = Vec::new();
    for (name, xs) in [(b"RY\0".as_slice(), 2i32), (b"Y\0".as_slice(), 1i32)] {
        ch_sub.extend_from_slice(name);
        ch_sub.extend_from_slice(&1i32.to_le_bytes());
        ch_sub.push(0);
        ch_sub.extend_from_slice(&[0, 0, 0]);
        ch_sub.extend_from_slice(&xs.to_le_bytes());
        ch_sub.extend_from_slice(&1i32.to_le_bytes());
    }
    ch_sub.push(0);
    push_exr_attr(&mut sub, "channels", "chlist", &ch_sub);
    push_exr_attr(&mut sub, "compression", "compression", &[0u8]);
    push_exr_attr(&mut sub, "dataWindow", "box2i", &dw);
    sub.push(0);
    assert!(decode_exr(&sub).is_err(), "子采样 EXR 必须返回 Err 交由 L3 插件");
}

#[test]
fn hdr_tiff_rejects_oversized_dimensions_before_allocating() {
    // 构造一个带完整必选 Strip tag 但声称 20000x20000 (4 亿像素) 的 IEEEFP TIFF 头（仅百余字节），验证不会 OOM
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II"); // little-endian
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD offset = 8
    tiff.extend_from_slice(&8u16.to_le_bytes()); // 8 tags (按 tag ID 升序)

    let push_tag = |buf: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32| {
        buf.extend_from_slice(&tag.to_le_bytes());
        buf.extend_from_slice(&ty.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&val.to_le_bytes());
    };
    push_tag(&mut tiff, 256, 4, 1, 20_000); // ImageWidth = 20000
    push_tag(&mut tiff, 257, 4, 1, 20_000); // ImageLength = 20000
    push_tag(&mut tiff, 258, 3, 1, 32);     // BitsPerSample = 32
    push_tag(&mut tiff, 262, 3, 1, 1);      // Photometric = BlackIsZero
    push_tag(&mut tiff, 273, 4, 1, 128);    // StripOffsets = 128
    push_tag(&mut tiff, 277, 3, 1, 1);      // SamplesPerPixel = 1
    push_tag(&mut tiff, 279, 4, 1, 4);      // StripByteCounts = 4
    push_tag(&mut tiff, 339, 3, 1, 3);      // SampleFormat = IEEEFP (3)
    tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
    tiff.resize(132, 0);

    let err = decode_tiff_hdr(&tiff).expect_err("超限 HDR TIFF 必须在分配像素前被 DoS 防护拒绝");
    assert!(
        err.to_string().contains("超限") || err.to_string().contains("非法"),
        "预期超限错误信息，实际: {err}"
    );
}

#[test]
fn ultrahdr_log_domain_interpolation_avoids_linear_halo_and_preserves_icc() {
    // 构造 3x1 主图 + 2x1 增益图（左像素 0 -> boost=1x，右像素 255 -> boost=16x，GainMapMax=4.0）
    // 中间像素 (x=1, tx=0.5):
    // - 正确对数域插值: 2^((0 + 4) / 2) = 2^2 = 4.0x
    // - 错误线性域插值: (1 + 16) / 2 = 8.5x（严重偏亮光晕！）
    let mut base_img = image::RgbImage::new(3, 1);
    for x in 0..3 {
        base_img.put_pixel(x, 0, image::Rgb([128, 128, 128]));
    }
    let mut base_jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut base_jpeg, 100)
        .encode_image(&base_img)
        .unwrap();

    let mut gm_img = image::RgbImage::new(2, 1);
    gm_img.put_pixel(0, 0, image::Rgb([0, 0, 0]));
    gm_img.put_pixel(1, 0, image::Rgb([255, 255, 255]));
    let mut gm_jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut gm_jpeg, 100)
        .encode_image(&gm_img)
        .unwrap();

    let xmp_xml = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:hdrgm="http://ns.adobe.com/hdr-gain-map/1.0/" hdrgm:Version="1.0" hdrgm:GainMapMin="0.0" hdrgm:GainMapMax="4.0" hdrgm:Gamma="1.0" hdrgm:OffsetSDR="0.0" hdrgm:OffsetHDR="0.0" hdrgm:HDRCapacityMax="4.0"/></rdf:RDF></x:xmpmeta>"#;
    let mut app1_payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    app1_payload.extend_from_slice(xmp_xml.as_bytes());
    let app1_len = (app1_payload.len() + 2) as u16;

    // 构造一个最小的 Display P3 ICC profile APP2 段，验证 SDR 主图提取能够透传 ICC
    let desc_ascii = b"Display P3\0";
    let mut p3_icc = vec![0u8; 180];
    p3_icc[0..4].copy_from_slice(&(180u32).to_be_bytes());
    p3_icc[36..40].copy_from_slice(b"acsp");
    p3_icc[128..132].copy_from_slice(&1u32.to_be_bytes());
    p3_icc[132..136].copy_from_slice(b"desc");
    p3_icc[136..140].copy_from_slice(&144u32.to_be_bytes());
    p3_icc[140..144].copy_from_slice(&36u32.to_be_bytes());
    p3_icc[144..148].copy_from_slice(b"desc");
    p3_icc[152..156].copy_from_slice(&(desc_ascii.len() as u32).to_be_bytes());
    p3_icc[156..156 + desc_ascii.len()].copy_from_slice(desc_ascii);

    let mut app2_icc = b"ICC_PROFILE\0\x01\x01".to_vec();
    app2_icc.extend_from_slice(&p3_icc);
    let app2_len = (app2_icc.len() + 2) as u16;

    let mut uhdr = Vec::new();
    uhdr.extend_from_slice(&base_jpeg[0..2]); // SOI
    uhdr.extend_from_slice(&[0xFF, 0xE1]);
    uhdr.extend_from_slice(&app1_len.to_be_bytes());
    uhdr.extend_from_slice(&app1_payload);
    uhdr.extend_from_slice(&[0xFF, 0xE2]);
    uhdr.extend_from_slice(&app2_len.to_be_bytes());
    uhdr.extend_from_slice(&app2_icc);
    uhdr.extend_from_slice(&base_jpeg[2..]);
    uhdr.extend_from_slice(&gm_jpeg);

    // 1. 验证 SDR 主图透传 ICC
    let (_, icc) = super::ultrahdr::decode_ultrahdr_sdr_base_with_icc(&uhdr, true).unwrap();
    assert!(icc.is_some(), "Ultra HDR SDR 主图解码必须透传内嵌 Display P3 ICC");

    // 2. 验证对数域双线性插值（中间像素 boost ≈ 4x，远低于线性插值的 8.5x）
    let hdr_img = decode_ultrahdr_linear(&uhdr, 1.0).unwrap().unwrap();
    let sdr_lin_128 = super::math::srgb_to_linear(128.0 / 255.0);
    let mid_r = f16::from_bits(hdr_img.rgba16f[4]).to_f32();
    let expected_mid = sdr_lin_128 * 4.0;
    let linear_wrong = sdr_lin_128 * 8.5;
    assert!(
        (mid_r - expected_mid).abs() < 0.25 && mid_r < linear_wrong * 0.7,
        "中间像素应对数域插值至 ~{expected_mid:.3}（而非线性光晕 {linear_wrong:.3}），实际 {mid_r:.3}"
    );
    assert!(
        hdr_img.profile_label.contains("Display P3"),
        "应识别主图 Display P3 原色并在 profile_label 标注，实际: {}",
        hdr_img.profile_label
    );
}

#[test]
fn agx_preserves_neutral_gray_balance_without_pink_cast() {
    for &v in &[0.05f32, 0.18, 0.5, 1.0, 4.0, 12.0] {
        let out = tone_map_agx([v, v, v]);
        assert!(
            (out[0] - out[1]).abs() < 2e-3 && (out[1] - out[2]).abs() < 2e-3,
            "AgX 对中性灰 {v} 必须保持 RGB 均衡无偏粉，实际 {:?}",
            out
        );
    }
}

#[test]
fn isobmff_pitm_ipma_isolates_primary_properties_from_auxiliary_item() {
    fn make_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(payload);
        out
    }

    // pitm: version=0, flags=0, primary_item_id = 1
    let pitm = make_box(b"pitm", &[0, 0, 0, 0, 0, 1]);

    // ipco 属性表（1-based）：
    // #1: 主图 ispe (100x50)
    let mut ispe1 = vec![0u8; 12];
    ispe1[4..8].copy_from_slice(&100u32.to_be_bytes());
    ispe1[8..12].copy_from_slice(&50u32.to_be_bytes());
    // #2: 主图 irot = 3 (270° CCW)
    let irot1 = [3u8];
    // #3: 主图 colr nclx Display P3 (primaries=12, transfer=13, matrix=0, full=1)
    let mut colr1 = b"nclx".to_vec();
    colr1.extend_from_slice(&12u16.to_be_bytes());
    colr1.extend_from_slice(&13u16.to_be_bytes());
    colr1.extend_from_slice(&0u16.to_be_bytes());
    colr1.push(0x80);
    // #4: 缩略图/辅助图 ispe (320x240 更大，若未按 pitm/ipma 隔离会覆盖主图尺寸)
    let mut ispe2 = vec![0u8; 12];
    ispe2[4..8].copy_from_slice(&320u32.to_be_bytes());
    ispe2[8..12].copy_from_slice(&240u32.to_be_bytes());
    // #5: 辅助图 irot = 0
    let irot2 = [0u8];
    // #6: 辅助图 colr nclx sRGB (primaries=1, transfer=13)
    let mut colr2 = b"nclx".to_vec();
    colr2.extend_from_slice(&1u16.to_be_bytes());
    colr2.extend_from_slice(&13u16.to_be_bytes());
    colr2.extend_from_slice(&0u16.to_be_bytes());
    colr2.push(0x80);

    let mut ipco_body = Vec::new();
    ipco_body.extend_from_slice(&make_box(b"ispe", &ispe1));
    ipco_body.extend_from_slice(&make_box(b"irot", &irot1));
    ipco_body.extend_from_slice(&make_box(b"colr", &colr1));
    ipco_body.extend_from_slice(&make_box(b"ispe", &ispe2));
    ipco_body.extend_from_slice(&make_box(b"irot", &irot2));
    ipco_body.extend_from_slice(&make_box(b"colr", &colr2));
    let ipco = make_box(b"ipco", &ipco_body);

    // ipma: version=0, flags=0, entry_count=2
    // item 1 -> props [1, 2, 3]; item 2 -> props [4, 5, 6]
    let mut ipma_body = vec![0u8, 0, 0, 0];
    ipma_body.extend_from_slice(&2u32.to_be_bytes());
    ipma_body.extend_from_slice(&1u16.to_be_bytes());
    ipma_body.push(3);
    ipma_body.extend_from_slice(&[1, 2, 3]);
    ipma_body.extend_from_slice(&2u16.to_be_bytes());
    ipma_body.push(3);
    ipma_body.extend_from_slice(&[4, 5, 6]);
    let ipma = make_box(b"ipma", &ipma_body);

    let mut iprp_body = Vec::new();
    iprp_body.extend_from_slice(&ipco);
    iprp_body.extend_from_slice(&ipma);
    let iprp = make_box(b"iprp", &iprp_body);

    let mut meta_body = vec![0u8; 4]; // fullbox version+flags
    meta_body.extend_from_slice(&pitm);
    meta_body.extend_from_slice(&iprp);
    let meta = make_box(b"meta", &meta_body);

    let mut buf = make_box(b"ftyp", b"avif\0\0\0\0mif1avif");
    buf.extend_from_slice(&meta);

    let probe = super::isobmff::probe_isobmff(&buf);
    assert_eq!((probe.width, probe.height), (100, 50), "主图尺寸不得被辅助图 ispe 覆盖");
    assert_eq!(probe.rotation_quarter_turns, 3, "主图 irot 不得被辅助图覆盖");
    assert_eq!(
        probe.cicp.map(|c| c.primaries),
        Some(super::math::ColorPrimaries::DisplayP3),
        "主图 Display P3 colr 不得被辅助图 sRGB colr 覆盖"
    );
}


