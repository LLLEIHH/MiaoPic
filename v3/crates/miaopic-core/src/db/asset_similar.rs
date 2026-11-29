//! 64-bit 感知哈希（dHash/pHash）计算与相似图片反查。

use std::path::Path;

use rusqlite::{params, Connection};

use crate::db::asset_ctx::join_root_rel;
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::{CacheKind, CacheStore};
use crate::media::decode::{self, DecodedImage};
use crate::media::format::ImageFormat;

#[derive(Debug, Clone)]
pub struct SimilarAssetsReport {
    pub target_id: String,
    pub target_name: String,
    pub asset_ids: Vec<String>,
}

/// 64-bit 水平梯度感知哈希（9×8 灰度采样 → 64 位汉明空间）。
pub(crate) fn compute_dhash64(img: &DecodedImage) -> i64 {
    if img.width == 0 || img.height == 0 || img.rgba.len() < 4 {
        return 0;
    }
    const W: usize = 9;
    const H: usize = 8;
    let mut luma = [0u32; W * H];
    for gy in 0..H {
        let sy = ((gy as f64 + 0.5) * img.height as f64 / H as f64)
            .clamp(0.0, (img.height - 1) as f64) as usize;
        for gx in 0..W {
            let sx = ((gx as f64 + 0.5) * img.width as f64 / W as f64)
                .clamp(0.0, (img.width - 1) as f64) as usize;
            let idx = (sy * img.width as usize + sx) * 4;
            if idx + 2 < img.rgba.len() {
                let r = u32::from(img.rgba[idx]);
                let g = u32::from(img.rgba[idx + 1]);
                let b = u32::from(img.rgba[idx + 2]);
                luma[gy * W + gx] = (r * 299 + g * 587 + b * 114) / 1000;
            }
        }
    }
    let mut bits = 0u64;
    let mut bit_idx = 0u32;
    for gy in 0..H {
        for gx in 0..(W - 1) {
            if luma[gy * W + gx] > luma[gy * W + gx + 1] {
                bits |= 1u64 << bit_idx;
            }
            bit_idx += 1;
        }
    }
    bits as i64
}

pub(crate) fn decode_for_hash(
    cache: &CacheStore,
    file_hash: &str,
    abs_path: &Path,
) -> Option<DecodedImage> {
    if !file_hash.is_empty() {
        if let Some(webp_bytes) = cache.read(CacheKind::Thumb, file_hash) {
            if let Ok(img) = decode::decode(ImageFormat::WebP, &webp_bytes) {
                return Some(img);
            }
        }
    }
    if abs_path.is_file() {
        if let Ok((_, img)) = decode::decode_file(abs_path) {
            return Some(img);
        }
    }
    None
}

fn ensure_asset_phash(
    conn: &Connection,
    cache: &CacheStore,
    id: &str,
    existing: Option<i64>,
    file_hash: &str,
    abs_path: &Path,
    persist: bool,
) -> Option<i64> {
    if existing.is_some() {
        return existing;
    }
    let img = decode_for_hash(cache, file_hash, abs_path)?;
    let h = compute_dhash64(&img);
    if persist {
        let _ = conn.execute("UPDATE assets SET phash = ?1 WHERE id = ?2", params![h, id]);
    }
    Some(h)
}

/// 基于 64-bit 感知哈希反查相似图片（按汉明距离升序返回）。
pub fn find_similar_assets(
    conn: &Connection,
    cache_root: &Path,
    target_id: &str,
    max_distance: u32,
    limit: usize,
    persist_hashes: bool,
) -> MiaoResult<SimilarAssetsReport> {
    let max_dist = if max_distance == 0 { 16 } else { max_distance.min(32) };
    let cap = if limit == 0 { 60 } else { limit.min(300) };
    let cache = CacheStore::new(cache_root);

    let mut stmt = conn
        .prepare(
            "SELECT a.id, a.file_name, a.file_hash, a.phash, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
             ORDER BY a.imported_at DESC LIMIT 2000",
        )
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let rows: Vec<(String, String, String, Option<i64>, String, String)> = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?
        .flatten()
        .collect();
    drop(stmt);

    let Some((_, target_name, t_hash, t_phash, t_root, t_rel)) =
        rows.iter().find(|r| r.0 == target_id)
    else {
        return Err(MiaoError::AssetNotFound("目标素材不存在或已离线".into()));
    };
    let target_abs = join_root_rel(t_root, t_rel);
    let Some(target_bits) = ensure_asset_phash(
        conn,
        &cache,
        target_id,
        *t_phash,
        t_hash,
        &target_abs,
        persist_hashes,
    ) else {
        return Err(MiaoError::DecodeFailed(
            "无法解码目标图片以计算感知哈希".into(),
        ));
    };

    let mut scored: Vec<(u32, String)> = Vec::new();
    let mut newly_hashed = 0usize;
    for (id, _, fhash, ph, rp, rel) in &rows {
        let bits = if id == target_id {
            target_bits
        } else if let Some(h) = ph {
            *h
        } else if newly_hashed < 400 {
            newly_hashed += 1;
            match ensure_asset_phash(
                conn,
                &cache,
                id,
                None,
                fhash,
                &join_root_rel(rp, rel),
                persist_hashes,
            ) {
                Some(h) => h,
                None => continue,
            }
        } else {
            continue;
        };
        let dist = ((target_bits as u64) ^ (bits as u64)).count_ones();
        if dist <= max_dist {
            scored.push((dist, id.clone()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(cap);
    let asset_ids = scored.into_iter().map(|(_, id)| id).collect();
    Ok(SimilarAssetsReport {
        target_id: target_id.to_string(),
        target_name: target_name.clone(),
        asset_ids,
    })
}
