//! 内置 EXIF 与 AI 生成参数 / C2PA 版权溯源解析管线。
//!
//! 覆盖：
//! - 常规容器：PNG（`tEXt`/`zTXt`/`iTXt`/`eXIf`/`caBX` + `Raw profile type exif`）、WebP、JPEG、TIFF
//! - 现代容器：AVIF / HEIF / HEIC / HIF（ISOBMFF `meta`/`iinf`/`iloc`）、JPEG XL（`Exif`/`xml `/`jumb`/`brob`）
//! - 相机 RAW 原片：DNG / CR2 / CR3 / NEF / ARW / RAF / ORF / RW2 / PEF 等（`rawler` + TIFF IFD）
//! - AI 引擎：A1111/Forge/SD.Next、ComfyUI（含 WebP EXIF & Flux/GGUF/UI workflow）、
//!   NovelAI v3/v4、SwarmUI、Fooocus、InvokeAI、Draw Things、Midjourney、C2PA/XMP。

pub mod comfy_parser;
pub mod containers;
pub mod exif_tiff;
pub mod isobmff_meta;
pub mod parsers;
pub mod raw_meta;

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use rayon::prelude::*;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db::ai_meta::{self, AssetAiMetadata};
use crate::db::exif_meta;
use crate::db::pool;
use crate::error::MiaoResult;
use crate::media::format::is_camera_raw_ext;

pub use parsers::ParsedAssetMetadata;

/// 当前内置解析器版本号（升级解析能力时递增，自动触发全库增量补扫）。
pub const CURRENT_PARSER_VERSION: i64 = 2;

/// 支持内置 EXIF / AI 解析的全部扩展名（统一小写无前导点）。
pub const SUPPORTED_META_EXTS: &[&str] = &[
    "png", "webp", "jpg", "jpeg", "jfif", "tif", "tiff", "avif", "heif", "heic", "hif", "jxl",
    "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef",
    "srw", "3fr", "fff", "iiq", "rwl", "erf", "dcr", "kdc", "mrw", "x3f", "raw",
];

/// 后台增量补扫汇总报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiMetaRescanReport {
    pub scanned: usize,
    pub parsed: usize,
    pub with_ai_data: usize,
    pub with_exif_data: usize,
    pub with_c2pa: usize,
}

/// 探测单个本地文件的完整内置 EXIF + AI 生成参数 + C2PA 版权信息。
pub fn inspect_file_metadata(
    asset_id: &str,
    path: &Path,
    ext: &str,
    file_hash: &str,
) -> Option<ParsedAssetMetadata> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let raw = match ext_lower.as_str() {
        "png" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            containers::extract_png_meta(&mut r)
        }
        "webp" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            containers::extract_webp_meta(&mut r)
        }
        "jpg" | "jpeg" | "jfif" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            containers::extract_jpeg_meta(&mut r)
        }
        "tif" | "tiff" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            containers::extract_tiff_meta(&mut r)
        }
        "avif" | "heif" | "heic" | "hif" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            isobmff_meta::extract_isobmff_meta(&mut r)
        }
        "jxl" => {
            let mut r = BufReader::with_capacity(16 * 1024, File::open(path).ok()?);
            isobmff_meta::extract_jxl_meta(&mut r)
        }
        other if is_camera_raw_ext(other) => raw_meta::extract_raw_meta(path),
        _ => return None,
    };

    Some(parsers::parse_raw_container_full_meta(asset_id, file_hash, &raw))
}

/// 从已读入内存的字节流直接解析完整内置 EXIF + AI + C2PA 元数据。
pub fn inspect_bytes_metadata(
    asset_id: &str,
    bytes: &[u8],
    ext: &str,
    file_hash: &str,
) -> Option<ParsedAssetMetadata> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let mut cursor = std::io::Cursor::new(bytes);
    let raw = match ext_lower.as_str() {
        "png" => containers::extract_png_meta(&mut cursor),
        "webp" => containers::extract_webp_meta(&mut cursor),
        "jpg" | "jpeg" | "jfif" => containers::extract_jpeg_meta(&mut cursor),
        "tif" | "tiff" => containers::extract_tiff_meta(&mut cursor),
        "avif" | "heif" | "heic" | "hif" => isobmff_meta::extract_isobmff_meta(&mut cursor),
        "jxl" => isobmff_meta::extract_jxl_meta(&mut cursor),
        other if is_camera_raw_ext(other) => raw_meta::extract_raw_bytes_meta(bytes),
        _ => return None,
    };
    Some(parsers::parse_raw_container_full_meta(asset_id, file_hash, &raw))
}

/// 兼容包装：探测单个本地文件的 AI 生成参数。
pub fn inspect_file_ai_metadata(
    asset_id: &str,
    path: &Path,
    ext: &str,
    file_hash: &str,
) -> Option<AssetAiMetadata> {
    inspect_file_metadata(asset_id, path, ext, file_hash).map(|p| p.ai)
}

/// 兼容包装：从字节流解析 AI 生成参数。
pub fn inspect_bytes_ai_metadata(
    asset_id: &str,
    bytes: &[u8],
    ext: &str,
    file_hash: &str,
) -> Option<AssetAiMetadata> {
    inspect_bytes_metadata(asset_id, bytes, ext, file_hash).map(|p| p.ai)
}

/// 将解析结果写入 `asset_ai_metadata` 与 `asset_exif_metadata`（始终记录 `parsed_hash` + `parser_version` 防止重复补扫）。
pub fn persist_parsed_metadata(
    conn: &Connection,
    parsed: &ParsedAssetMetadata,
    refresh_fts: bool,
) -> MiaoResult<()> {
    let need_fts = refresh_fts && (!parsed.ai.positive_prompt.is_empty() || !parsed.ai.ocr_text.is_empty());
    ai_meta::upsert_ai_metadata(conn, &parsed.ai, need_fts)?;
    exif_meta::upsert_exif_metadata(conn, &parsed.exif)?;
    Ok(())
}

/// 两阶段无锁补扫：短 RO 查询未解析/旧版本/哈希已变更素材 → 锁外并行流式解析 → 单次短 RW 事务批量落库。
pub fn rescan_library_ai_metadata(
    db_path: &Path,
    asset_ids: Option<&[String]>,
    limit: usize,
) -> MiaoResult<AiMetaRescanReport> {
    let targets: Vec<(String, String, String, String)> = pool::with_ro(db_path, |db| {
        if let Some(ids) = asset_ids.filter(|s| !s.is_empty()) {
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(det) = crate::db::asset_detail::asset_detail(db.conn(), id)? {
                    if !det.is_offline {
                        out.push((det.id, det.abs_path, det.ext, det.file_hash));
                    }
                }
            }
            Ok(out)
        } else {
            ai_meta::list_unparsed_assets(db.conn(), limit)
        }
    })?;

    if targets.is_empty() {
        return Ok(AiMetaRescanReport::default());
    }

    let parsed: Vec<ParsedAssetMetadata> = targets
        .par_iter()
        .filter_map(|(id, abs_path, ext, hash)| {
            inspect_file_metadata(id, Path::new(abs_path), ext, hash)
        })
        .collect();

    let mut report = AiMetaRescanReport {
        scanned: targets.len(),
        parsed: parsed.len(),
        with_ai_data: 0,
        with_exif_data: 0,
        with_c2pa: 0,
    };

    if parsed.is_empty() {
        return Ok(report);
    }

    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        for item in &parsed {
            if item.ai.has_meaningful_data() {
                report.with_ai_data += 1;
            }
            if item.exif.has_meaningful_data() {
                report.with_exif_data += 1;
            }
            if !item.ai.c2pa_json.is_empty() {
                report.with_c2pa += 1;
            }
            persist_parsed_metadata(&tx, item, true)?;
        }
        tx.commit()?;
        Ok(())
    })?;

    Ok(report)
}

#[cfg(test)]
#[path = "ingest_meta_tests.rs"]
mod tests;
