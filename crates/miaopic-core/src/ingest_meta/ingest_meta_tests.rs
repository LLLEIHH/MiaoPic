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
