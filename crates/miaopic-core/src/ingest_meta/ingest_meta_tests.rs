//! `ingest_meta` 单元测试：PNG（ComfyUI/A1111/LoRA/C2PA caBX）、WebP（EXIF/XMP）、JPEG（XMP/APP11 C2PA）与全库增量补扫。

use std::io::Cursor;

use crate::db::ai_meta::{self, ProvenanceType};
use crate::db::migrate::migrate;
use crate::db::roots::{self, NewLibraryRoot, RootMode};
use crate::db::{Db, OpenMode};

use super::containers::{extract_jpeg_meta, extract_png_meta, extract_webp_meta};
use super::parsers::parse_raw_container_meta;
use super::*;

fn push_png_chunk(buf: &mut Vec<u8>, ctype: &[u8; 4], data: &[u8]) {
    buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
    buf.extend_from_slice(ctype);
    buf.extend_from_slice(data);
    buf.extend_from_slice(&0u32.to_be_bytes());
}

#[test]
fn parses_a1111_png_with_loras_and_provenance() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png, b"IHDR", &[0u8; 13]);
    let payload = b"parameters\0cyberpunk cat <lora:neon_style:0.75> <lora:detail_xl:0.5>\nNegative prompt: blurry, lowres\nSteps: 28, Sampler: Euler a, CFG scale: 7.5, Seed: 424242, Model: flux1-dev, Lora hashes: \"extra_lora: deadbeef\"";
    push_png_chunk(&mut png, b"tEXt", payload);
    push_png_chunk(&mut png, b"IEND", &[]);

    let raw = extract_png_meta(&mut Cursor::new(&png));
    let meta = parse_raw_container_meta("a1", "hash1", &raw);
    assert_eq!(meta.generator, "a1111");
    assert_eq!(meta.base_model, "flux1-dev");
    assert_eq!(meta.steps, Some(28));
    assert_eq!(meta.cfg_scale, Some(7.5));
    assert_eq!(meta.seed, "424242");
    assert_eq!(meta.sampler, "Euler a");
    assert_eq!(meta.provenance_type, ProvenanceType::AiGenerated);
    assert_eq!(meta.loras.len(), 3);
    assert_eq!(meta.loras[0].name, "neon_style");
    assert!((meta.loras[0].weight - 0.75).abs() < 1e-6);
    assert_eq!(meta.loras[1].name, "detail_xl");
    assert_eq!(meta.loras[2].name, "extra_lora");
}

#[test]
fn parses_comfyui_png_with_lora_loaders_and_workflow() {
    let prompt_json = r#"{
        "1": { "class_type": "CLIPTextEncode", "inputs": { "text": "masterpiece watercolor shrine" } },
        "2": { "class_type": "UNETLoader", "inputs": { "unet_name": "flux1-schnell.safetensors" } },
        "3": { "class_type": "LoraLoader", "inputs": { "model": ["2", 0], "lora_name": "styles/ghibli_v2.safetensors", "strength_model": 0.85 } },
        "4": { "class_type": "Power Lora Loader (rgthree)", "inputs": { "lora_1": { "on": true, "lora": "lighting_fix.safetensors", "strength": 0.6 }, "lora_2": { "on": false, "lora": "disabled.safetensors", "strength": 1.0 } } },
        "5": { "class_type": "KSampler", "inputs": { "model": ["3", 0], "positive": ["1", 0], "steps": 20, "cfg": 3.5, "seed": 9988776655, "sampler_name": "euler" } }
    }"#;
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png, b"IHDR", &[0u8; 13]);
    let mut chunk_data = b"prompt\0".to_vec();
    chunk_data.extend_from_slice(prompt_json.as_bytes());
    push_png_chunk(&mut png, b"tEXt", &chunk_data);
    push_png_chunk(&mut png, b"IEND", &[]);

    let raw = extract_png_meta(&mut Cursor::new(&png));
    let meta = parse_raw_container_meta("a2", "hash2", &raw);
    assert_eq!(meta.generator, "comfyui");
    assert_eq!(meta.base_model, "flux1-schnell.safetensors");
    assert_eq!(meta.positive_prompt, "masterpiece watercolor shrine");
    assert_eq!(meta.seed, "9988776655");
    assert_eq!(meta.steps, Some(20));
    assert!(!meta.raw_workflow_json.is_empty());
    assert_eq!(meta.loras.len(), 2);
    assert!(meta.loras.iter().any(|l| l.name == "ghibli_v2.safetensors" && (l.weight - 0.85).abs() < 1e-6));
    assert!(meta.loras.iter().any(|l| l.name == "lighting_fix.safetensors" && (l.weight - 0.6).abs() < 1e-6));
}

#[test]
fn parses_png_c2pa_cabx_and_webp_xmp_provenance() {
    // 1) PNG caBX containing C2PA trainedAlgorithmicMedia claim
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png, b"IHDR", &[0u8; 13]);
    let c2pa_payload = b"jumb\0c2pa.claim\0claim_generator: Adobe Firefly 3.0\0c2pa.created\0http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia";
    push_png_chunk(&mut png, b"caBX", c2pa_payload);
    push_png_chunk(&mut png, b"IEND", &[]);

    let raw_png = extract_png_meta(&mut Cursor::new(&png));
    let meta_png = parse_raw_container_meta("a3", "hash3", &raw_png);
    assert_eq!(meta_png.provenance_type, ProvenanceType::AiGenerated);
    assert!(meta_png.c2pa_json.contains("trainedAlgorithmicMedia"));
    assert!(meta_png.c2pa_json.contains("Adobe Firefly"));

    // 2) WebP XMP chunk with A1111 description + IPTC DigitalSourceType
    let xmp = r#"<x:xmpmeta><rdf:RDF><rdf:Description xmp:CreatorTool="ComfyUI" iptcExt:DigitalSourceType="http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia"><dc:description><rdf:Alt><rdf:li>neon samurai &lt;lora:katana:0.9&gt;
Steps: 24, Sampler: DPM++ 2M, CFG scale: 6, Seed: 777, Model: sdxlBase</rdf:li></rdf:Alt></dc:description></rdf:Description></rdf:RDF></x:xmpmeta>"#;
    let mut webp = Vec::new();
    webp.extend_from_slice(b"RIFF");
    let xmp_bytes = xmp.as_bytes();
    let pad = xmp_bytes.len() & 1;
    let riff_size = (4 + 8 + xmp_bytes.len() + pad) as u32;
    webp.extend_from_slice(&riff_size.to_le_bytes());
    webp.extend_from_slice(b"WEBP");
    webp.extend_from_slice(b"XMP ");
    webp.extend_from_slice(&(xmp_bytes.len() as u32).to_le_bytes());
    webp.extend_from_slice(xmp_bytes);
    if pad == 1 {
        webp.push(0);
    }

    let raw_webp = extract_webp_meta(&mut Cursor::new(&webp));
    let meta_webp = parse_raw_container_meta("a4", "hash4", &raw_webp);
    assert_eq!(meta_webp.provenance_type, ProvenanceType::AiGenerated);
    assert_eq!(meta_webp.base_model, "sdxlBase");
    assert_eq!(meta_webp.loras.len(), 1);
    assert_eq!(meta_webp.loras[0].name, "katana");
}

#[test]
fn parses_jpeg_app11_c2pa_camera_capture() {
    let mut jpg = vec![0xFF, 0xD8];
    let payload = b"JP\0\0\0\0\0\0c2pa.claim claim_generator: Leica M11-P digitalCapture c2pa.created";
    let seg_len = (payload.len() + 2) as u16;
    jpg.extend_from_slice(&[0xFF, 0xEB]);
    jpg.extend_from_slice(&seg_len.to_be_bytes());
    jpg.extend_from_slice(payload);
    jpg.extend_from_slice(&[0xFF, 0xD9]);

    let raw = extract_jpeg_meta(&mut Cursor::new(&jpg));
    let meta = parse_raw_container_meta("a5", "hash5", &raw);
    assert_eq!(meta.provenance_type, ProvenanceType::OriginalCommercial);
    assert!(meta.c2pa_json.contains("digitalCapture"));
}

#[test]
fn rescan_library_populates_ai_meta_loras_and_fts() {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("miaopic.db");
    let img_path = tmp.path().join("gen.png");

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png, b"IHDR", &[0u8; 13]);
    push_png_chunk(
        &mut png,
        b"tEXt",
        b"parameters\0aurora temple <lora:ink_wash:0.8>\nSteps: 30, Sampler: Euler, CFG scale: 7, Seed: 101, Model: fluxPro",
    );
    push_png_chunk(&mut png, b"IEND", &[]);
    std::fs::write(&img_path, &png).unwrap();

    {
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        let root = roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "test",
                root_path: &tmp.path().to_string_lossy(),
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )
        .unwrap();
        db.conn()
            .execute(
                "INSERT INTO assets
                 (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
                  aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,
                  mtime_ms,imported_at,updated_at,hlc_ts)
                 VALUES ('a1',?1,'gen.png','gen.png','png',100,'h1',512,512,1.0,'RGB',8,0,'','',0,0,1,1,1,'')",
                [root.id],
            )
            .unwrap();
        crate::db::fts::insert_row(db.conn(), "a1", "gen.png", "", "").unwrap();
    }

    let report = rescan_library_ai_metadata(&db_path, None, 100).unwrap();
    assert_eq!(report.scanned, 1);
    assert_eq!(report.with_ai_data, 1);

    let db = Db::open(&db_path, OpenMode::ReadOnly).unwrap();
    let saved = ai_meta::get_ai_metadata(db.conn(), "a1").unwrap().unwrap();
    assert_eq!(saved.base_model, "fluxPro");
    assert_eq!(saved.loras.len(), 1);
    assert_eq!(saved.loras[0].name, "ink_wash");

    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH 'aurora'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "AI 正向提示词应写入 FTS5 可直接搜到");
}

/// 构造最小 Little-Endian TIFF 字节块，包含相机/镜头/曝光/ISO/焦距/35mm/EV/日期/作者/版权/GPS(南纬西经) 与可选自定义 ASCII IFD0 字符串。
fn build_sample_tiff_exif(extra_make: Option<&str>, extra_desc: Option<&str>) -> Vec<u8> {
    let mut buf = Vec::<u8>::new();
    buf.extend_from_slice(b"II");
    buf.extend_from_slice(&42u16.to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8

    struct Entry {
        tag: u16,
        dtype: u16,
        count: u32,
        inline_or_data: Vec<u8>,
        is_inline: bool,
    }
    let ascii_entry = |tag: u16, s: &str| {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        let is_inline = b.len() <= 4;
        let count = b.len() as u32;
        Entry { tag, dtype: 2, count, inline_or_data: b, is_inline }
    };
    let short_entry = |tag: u16, v: u16| {
        let mut b = v.to_le_bytes().to_vec();
        b.extend_from_slice(&[0, 0]);
        Entry { tag, dtype: 3, count: 1, inline_or_data: b, is_inline: true }
    };
    let urat_entry = |tag: u16, n: u32, d: u32| {
        let mut b = n.to_le_bytes().to_vec();
        b.extend_from_slice(&d.to_le_bytes());
        Entry { tag, dtype: 5, count: 1, inline_or_data: b, is_inline: false }
    };
    let srat_entry = |tag: u16, n: i32, d: i32| {
        let mut b = n.to_le_bytes().to_vec();
        b.extend_from_slice(&d.to_le_bytes());
        Entry { tag, dtype: 10, count: 1, inline_or_data: b, is_inline: false }
    };
    let gps_dms_entry = |tag: u16, deg: u32, min: u32, sec_n: u32, sec_d: u32| {
        let mut b = Vec::new();
        b.extend_from_slice(&deg.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&min.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&sec_n.to_le_bytes());
        b.extend_from_slice(&sec_d.to_le_bytes());
        Entry { tag, dtype: 5, count: 3, inline_or_data: b, is_inline: false }
    };

    let write_ifd = |buf: &mut Vec<u8>, entries: Vec<Entry>| -> usize {
        let start = buf.len();
        buf.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let table_end = start + 2 + entries.len() * 12 + 4;
        let mut data_off = table_end;
        let mut extra_data = Vec::new();
        for e in &entries {
            buf.extend_from_slice(&e.tag.to_le_bytes());
            buf.extend_from_slice(&e.dtype.to_le_bytes());
            buf.extend_from_slice(&e.count.to_le_bytes());
            if e.is_inline {
                let mut cell = [0u8; 4];
                cell[..e.inline_or_data.len().min(4)].copy_from_slice(&e.inline_or_data[..e.inline_or_data.len().min(4)]);
                buf.extend_from_slice(&cell);
            } else {
                buf.extend_from_slice(&(data_off as u32).to_le_bytes());
                extra_data.extend_from_slice(&e.inline_or_data);
                data_off += e.inline_or_data.len();
            }
        }
        buf.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0
        buf.extend_from_slice(&extra_data);
        start
    };

    // 预留 IFD0 指针，先放占位再回填 Exif/GPS offset
    let mut ifd0_entries = Vec::new();
    if let Some(desc) = extra_desc {
        ifd0_entries.push(ascii_entry(0x010E, desc));
    }
    ifd0_entries.push(ascii_entry(0x010F, extra_make.unwrap_or("SONY")));
    ifd0_entries.push(ascii_entry(0x0110, "ILCE-7M4"));
    ifd0_entries.push(ascii_entry(0x0131, "Lightroom 13"));
    ifd0_entries.push(ascii_entry(0x013B, "MiaoPhotographer"));
    ifd0_entries.push(ascii_entry(0x8298, "(c) MiaoPic"));
    let exif_ptr_idx = ifd0_entries.len();
    ifd0_entries.push(Entry { tag: 0x8769, dtype: 4, count: 1, inline_or_data: vec![0; 4], is_inline: true });
    let gps_ptr_idx = ifd0_entries.len();
    ifd0_entries.push(Entry { tag: 0x8825, dtype: 4, count: 1, inline_or_data: vec![0; 4], is_inline: true });

    let ifd0_off = write_ifd(&mut buf, ifd0_entries);
    let exif_off = write_ifd(
        &mut buf,
        vec![
            urat_entry(0x829A, 1, 500),
            urat_entry(0x829D, 28, 10),
            short_entry(0x8822, 3),
            short_entry(0x8827, 400),
            ascii_entry(0x9003, "2026:05:10 14:30:00"),
            ascii_entry(0x9011, "+08:00"),
            srat_entry(0x9204, 3, 10),
            short_entry(0x9207, 5),
            short_entry(0x9209, 16),
            urat_entry(0x920A, 50, 1),
            short_entry(0xA001, 1),
            short_entry(0xA403, 0),
            short_entry(0xA405, 75),
            ascii_entry(0xA433, "SONY"),
            ascii_entry(0xA434, "FE 50mm F1.4 GM"),
        ],
    );
    let gps_off = write_ifd(
        &mut buf,
        vec![
            ascii_entry(0x0001, "S"),
            gps_dms_entry(0x0002, 33, 51, 540, 10),
            ascii_entry(0x0003, "W"),
            gps_dms_entry(0x0004, 151, 12, 360, 10),
        ],
    );
    // 回填 Exif/GPS SubIFD 指针
    let exif_field = ifd0_off + 2 + exif_ptr_idx * 12 + 8;
    let gps_field = ifd0_off + 2 + gps_ptr_idx * 12 + 8;
    buf[exif_field..exif_field + 4].copy_from_slice(&(exif_off as u32).to_le_bytes());
    buf[gps_field..gps_field + 4].copy_from_slice(&(gps_off as u32).to_le_bytes());
    buf
}

#[test]
fn parses_full_jpeg_exif_and_tiff_exif_fields() {
    let tiff = build_sample_tiff_exif(None, None);
    // JPEG APP1 Exif
    let mut jpg = vec![0xFF, 0xD8];
    let mut app1 = b"Exif\0\0".to_vec();
    app1.extend_from_slice(&tiff);
    jpg.extend_from_slice(&[0xFF, 0xE1]);
    jpg.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    jpg.extend_from_slice(&app1);
    jpg.extend_from_slice(&[0xFF, 0xD9]);

    let full = inspect_bytes_metadata("j1", &jpg, "jpg", "hj").unwrap();
    assert_eq!(full.ai.provenance_type, ProvenanceType::OriginalCommercial);
    let e = &full.exif;
    assert_eq!(e.make, "SONY");
    assert_eq!(e.model, "ILCE-7M4");
    assert_eq!(e.lens_model, "FE 50mm F1.4 GM");
    assert_eq!(e.iso, Some(400));
    assert_eq!(e.f_number, Some(2.8));
    assert_eq!(e.exposure_label, "1/500s");
    assert_eq!(e.focal_length_mm, Some(50.0));
    assert_eq!(e.focal_length_35mm, Some(75));
    assert_eq!(e.exposure_bias_ev, Some(0.3));
    assert_eq!(e.date_time_original, "2026-05-10 14:30:00+08:00");
    assert_eq!(e.artist, "MiaoPhotographer");
    assert_eq!(e.copyright, "(c) MiaoPic");
    assert!(e.gps_lat.unwrap() < -33.8 && e.gps_lat.unwrap() > -33.9);
    assert!(e.gps_lon.unwrap() < -151.2 && e.gps_lon.unwrap() > -151.3);

    // 直接 TIFF 解析
    let full_tif = inspect_bytes_metadata("t1", &tiff, "tiff", "ht").unwrap();
    assert_eq!(full_tif.exif.model, "ILCE-7M4");
    assert_eq!(full_tif.exif.iso, Some(400));
}

#[test]
fn parses_png_exif_chunk_and_raw_profile_hex() {
    let tiff = build_sample_tiff_exif(None, None);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png, b"IHDR", &[0u8; 13]);
    push_png_chunk(&mut png, b"eXIf", &tiff);
    push_png_chunk(&mut png, b"IEND", &[]);
    let p1 = inspect_bytes_metadata("p1", &png, "png", "hp1").unwrap();
    assert_eq!(p1.exif.make, "SONY");
    assert_eq!(p1.exif.iso, Some(400));

    let hex: String = tiff.iter().map(|b| format!("{b:02x}")).collect();
    let raw_prof = format!("Raw profile type exif\0\nexif\n{}\n{hex}\n", tiff.len());
    let mut png2 = b"\x89PNG\r\n\x1a\n".to_vec();
    push_png_chunk(&mut png2, b"IHDR", &[0u8; 13]);
    push_png_chunk(&mut png2, b"tEXt", raw_prof.as_bytes());
    push_png_chunk(&mut png2, b"IEND", &[]);
    let p2 = inspect_bytes_metadata("p2", &png2, "png", "hp2").unwrap();
    assert_eq!(p2.exif.lens_model, "FE 50mm F1.4 GM");
    assert_eq!(p2.exif.f_number, Some(2.8));
}

#[test]
fn parses_comfyui_webp_exif_without_polluting_camera_make() {
    let prompt = r#"Prompt:{"1":{"class_type":"CLIPTextEncode","inputs":{"text":"misty bamboo forest"}},"2":{"class_type":"UnetLoaderGGUF","inputs":{"unet_name":"flux1-dev-Q4.gguf"}},"3":{"class_type":"FluxGuidance","inputs":{"guidance":3.5,"conditioning":["1",0]}},"4":{"class_type":"RandomNoise","inputs":{"noise_seed":777}},"5":{"class_type":"BasicGuider","inputs":{"model":["2",0],"conditioning":["3",0]}},"6":{"class_type":"KSamplerSelect","inputs":{"sampler_name":"euler"}},"7":{"class_type":"BasicScheduler","inputs":{"scheduler":"simple","steps":22}},"8":{"class_type":"SamplerCustomAdvanced","inputs":{"noise":["4",0],"guider":["5",0],"sampler":["6",0],"sigmas":["7",0]}}}"#;
    let tiff = build_sample_tiff_exif(Some(prompt), Some(r#"Workflow:{"nodes":[]}"#));
    let mut webp = b"RIFF".to_vec();
    let pad = tiff.len() & 1;
    webp.extend_from_slice(&((4 + 8 + tiff.len() + pad) as u32).to_le_bytes());
    webp.extend_from_slice(b"WEBPEXIF");
    webp.extend_from_slice(&(tiff.len() as u32).to_le_bytes());
    webp.extend_from_slice(&tiff);
    if pad == 1 {
        webp.push(0);
    }

    let full = inspect_bytes_metadata("w1", &webp, "webp", "hw1").unwrap();
    assert_eq!(full.ai.generator, "comfyui");
    assert_eq!(full.ai.provenance_type, ProvenanceType::AiGenerated);
    assert_eq!(full.ai.base_model, "flux1-dev-Q4.gguf");
    assert_eq!(full.ai.positive_prompt, "misty bamboo forest");
    assert_eq!(full.ai.sampler, "euler");
    assert_eq!(full.ai.scheduler, "simple");
    assert_eq!(full.ai.steps, Some(22));
    assert_eq!(full.ai.cfg_scale, Some(3.5));
    assert_eq!(full.ai.seed, "777");
    assert!(full.exif.make.is_empty(), "ComfyUI Prompt 不得写入相机 make");
}

#[test]
fn parses_jxl_exif_box() {
    let tiff = build_sample_tiff_exif(None, None);
    let mut jxl = b"\x00\x00\x00\x0cJXL \r\n\x87\n".to_vec();
    let mut payload = 0u32.to_be_bytes().to_vec();
    payload.extend_from_slice(&tiff);
    let box_len = (8 + payload.len()) as u32;
    jxl.extend_from_slice(&box_len.to_be_bytes());
    jxl.extend_from_slice(b"Exif");
    jxl.extend_from_slice(&payload);

    let full = inspect_bytes_metadata("x1", &jxl, "jxl", "hx1").unwrap();
    assert_eq!(full.exif.make, "SONY");
    assert_eq!(full.exif.model, "ILCE-7M4");
    assert_eq!(full.exif.iso, Some(400));
}

#[test]
fn parses_extended_ai_generators_and_quoted_a1111() {
    // 1) A1111 带引号逗号 + Schedule type + Clip skip + VAE + <lyco:>
    let mut a1111_raw = containers::RawContainerMeta::default();
    a1111_raw.text_chunks.insert(
        "parameters".into(),
        "anime portrait <lyco:cel_shade:0.65>\nNegative prompt: worst quality\nSteps: 30, Sampler: DPM++ 2M, Schedule type: Karras, CFG scale: 6.5, Seed: 888, Size: 1024x1536, Clip skip: 2, VAE: sdxl_vae.safetensors, Model hash: abcd1234, Model: ponyXL, Lora hashes: \"lora_a: 1111, lora_b: 2222\"".into(),
    );
    let a1111 = parse_raw_container_meta("g1", "h", &a1111_raw);
    assert_eq!(a1111.generator, "a1111");
    assert_eq!(a1111.scheduler, "Karras");
    assert_eq!(a1111.clip_skip, Some(2));
    assert_eq!(a1111.vae, "sdxl_vae.safetensors");
    assert_eq!(a1111.model_hash, "abcd1234");
    assert_eq!(a1111.base_model, "ponyXL");
    assert!(a1111.extra_params_json.contains("1024x1536"));
    assert_eq!(a1111.loras.len(), 3);

    // 2) NovelAI v4 Comment JSON (even when Description is plain text)
    let mut nai_raw = containers::RawContainerMeta::default();
    nai_raw.text_chunks.insert("Software".into(), "NovelAI".into());
    nai_raw.text_chunks.insert("Source".into(), "NovelAI Diffusion V4".into());
    nai_raw.text_chunks.insert("Description".into(), "fallback text".into());
    nai_raw.text_chunks.insert(
        "Comment".into(),
        r#"{"v4_prompt":{"caption":{"base_caption":"starry library"}},"v4_negative_prompt":{"caption":{"base_caption":"lowres"}},"steps":28,"scale":5.5,"seed":9001,"sampler":"k_euler_ancestral","noise_schedule":"karras"}"#.into(),
    );
    let nai = parse_raw_container_meta("g2", "h", &nai_raw);
    assert_eq!(nai.generator, "novelai");
    assert_eq!(nai.positive_prompt, "starry library");
    assert_eq!(nai.negative_prompt, "lowres");
    assert_eq!(nai.base_model, "NovelAI Diffusion V4");
    assert_eq!(nai.scheduler, "karras");
    assert_eq!(nai.cfg_scale, Some(5.5));

    // 3) SwarmUI
    let mut sui_raw = containers::RawContainerMeta::default();
    sui_raw.text_chunks.insert(
        "parameters".into(),
        r#"{"sui_image_params":{"prompt":"crystal dragon","negativeprompt":"blurry","model":"flux1Dev","steps":20,"cfgscale":4.0,"seed":55,"sampler":"euler","scheduler":"normal","vae":"ae.safetensors","loras":["fantasy"],"loraweights":[0.8],"width":1024,"height":1024}}"#.into(),
    );
    let sui = parse_raw_container_meta("g3", "h", &sui_raw);
    assert_eq!(sui.generator, "swarmui");
    assert_eq!(sui.base_model, "flux1Dev");
    assert_eq!(sui.loras.len(), 1);
    assert_eq!(sui.vae, "ae.safetensors");

    // 4) Fooocus
    let mut foo_raw = containers::RawContainerMeta::default();
    foo_raw.text_chunks.insert(
        "parameters".into(),
        r#"{"prompt":"autumn cabin","negative_prompt":"watermark","base_model":"juggernautXL.safetensors","steps":30,"guidance_scale":4.0,"seed":123,"sampler":"dpmpp_2m_sde_gpu","scheduler":"karras","fooocus_scheme":"fooocus"}"#.into(),
    );
    let foo = parse_raw_container_meta("g4", "h", &foo_raw);
    assert_eq!(foo.generator, "fooocus");
    assert_eq!(foo.base_model, "juggernautXL.safetensors");

    // 5) InvokeAI
    let mut inv_raw = containers::RawContainerMeta::default();
    inv_raw.text_chunks.insert(
        "invokeai_metadata".into(),
        r#"{"positive_prompt":"retro diner","negative_prompt":"text","model":{"name":"sdxl-base"},"steps":25,"cfg_scale":7.0,"seed":77,"scheduler":"euler_k"}"#.into(),
    );
    let inv = parse_raw_container_meta("g5", "h", &inv_raw);
    assert_eq!(inv.generator, "invokeai");
    assert_eq!(inv.base_model, "sdxl-base");

    // 6) Draw Things (XMP UserComment)
    let mut dt_raw = containers::RawContainerMeta::default();
    dt_raw.xmp_xml.push(r#"<x:xmpmeta><rdf:Description><exif:UserComment>{"c":"desert oasis","uc":"people","model":"dreamshaper","steps":20,"scale":7.5,"seed":42,"sampler":"UniPC"}</exif:UserComment></rdf:Description></x:xmpmeta>"#.into());
    let dt = parse_raw_container_meta("g6", "h", &dt_raw);
    assert_eq!(dt.generator, "draw_things");
    assert_eq!(dt.positive_prompt, "desert oasis");
    assert_eq!(dt.negative_prompt, "people");

    // 7) Midjourney --no / --niji / --ar / --s
    let mut mj_raw = containers::RawContainerMeta::default();
    mj_raw.text_chunks.insert("Description".into(), "floating island castle --no text watermark --niji 6 --ar 16:9 --s 250 --seed 1357".into());
    let mj = parse_raw_container_meta("g7", "h", &mj_raw);
    assert_eq!(mj.generator, "midjourney");
    assert_eq!(mj.positive_prompt, "floating island castle");
    assert_eq!(mj.negative_prompt, "text watermark");
    assert_eq!(mj.base_model, "Midjourney Niji 6");
    assert_eq!(mj.seed, "1357");
    assert!(mj.extra_params_json.contains("16:9"));
}
