//! 入库自动 AI 元数据与 C2PA 版权溯源解析管线（E1）。
//!
//! 覆盖 PNG（`tEXt`/`zTXt`/`iTXt`/`caBX`）、WebP（`EXIF`/`XMP `/`C2PA`）、JPEG（`APP1`/`APP11`/`COM`），
//! 自动解析 ComfyUI、A1111、Midjourney、即梦、可灵参数与 LoRA 列表，并支持全库后台增量补扫。

pub mod containers;
pub mod parsers;

use std::fs::File;
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::db::ai_meta::{self, AssetAiMetadata};
use crate::db::pool;
use crate::error::MiaoResult;

/// 后台增量补扫汇总报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiMetaRescanReport {
    pub scanned: usize,
    pub parsed: usize,
    pub with_ai_data: usize,
    pub with_c2pa: usize,
}

/// 探测单个本地文件的 AI 生成参数、LoRA 列表与 C2PA 版权信息。
///
/// 始终返回 `Option<AssetAiMetadata>`：仅支持 PNG/WebP/JPEG，不匹配或文件不可读返回 `None`。
pub fn inspect_file_ai_metadata(
    asset_id: &str,
    path: &Path,
    ext: &str,
    file_hash: &str,
) -> Option<AssetAiMetadata> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let raw = match ext_lower.as_str() {
        "png" => {
            let mut f = File::open(path).ok()?;
            containers::extract_png_meta(&mut f)
        }
        "webp" => {
            let mut f = File::open(path).ok()?;
            containers::extract_webp_meta(&mut f)
        }
        "jpg" | "jpeg" | "jfif" => {
            let mut f = File::open(path).ok()?;
            containers::extract_jpeg_meta(&mut f)
        }
        _ => return None,
    };

    let meta = parsers::parse_raw_container_meta(asset_id, file_hash, &raw);
    Some(meta)
}

/// 从已读入内存的字节流直接解析 AI 生成参数与 C2PA（供导入流水线零额外磁盘 I/O 复用）。
pub fn inspect_bytes_ai_metadata(
    asset_id: &str,
    bytes: &[u8],
    ext: &str,
    file_hash: &str,
) -> Option<AssetAiMetadata> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let mut cursor = std::io::Cursor::new(bytes);
    let raw = match ext_lower.as_str() {
        "png" => containers::extract_png_meta(&mut cursor),
        "webp" => containers::extract_webp_meta(&mut cursor),
        "jpg" | "jpeg" | "jfif" => containers::extract_jpeg_meta(&mut cursor),
        _ => return None,
    };
    Some(parsers::parse_raw_container_meta(asset_id, file_hash, &raw))
}

/// 两阶段无锁补扫：短 RO 查询未解析或哈希已变更的素材 → 锁外并行流式解析 → 单次短 RW 事务批量落库。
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

    // 锁外并行流式解析（跳过像素块，几乎零内存开销）
    let parsed: Vec<AssetAiMetadata> = targets
        .par_iter()
        .filter_map(|(id, abs_path, ext, hash)| {
            inspect_file_ai_metadata(id, Path::new(abs_path), ext, hash)
        })
        .collect();

    let mut report = AiMetaRescanReport {
        scanned: targets.len(),
        parsed: parsed.len(),
        with_ai_data: 0,
        with_c2pa: 0,
    };

    if parsed.is_empty() {
        return Ok(report);
    }

    pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        for meta in &parsed {
            if meta.has_meaningful_data() {
                report.with_ai_data += 1;
            }
            if !meta.c2pa_json.is_empty() {
                report.with_c2pa += 1;
            }
            // 仅当有实质 AI/OCR 文本时刷新 FTS，避免纯无参数图片做多余分词
            let need_fts = !meta.positive_prompt.is_empty() || !meta.ocr_text.is_empty();
            ai_meta::upsert_ai_metadata(&tx, meta, need_fts)?;
        }
        tx.commit()?;
        Ok(())
    })?;

    Ok(report)
}

#[cfg(test)]
#[path = "ingest_meta_tests.rs"]
mod tests;
