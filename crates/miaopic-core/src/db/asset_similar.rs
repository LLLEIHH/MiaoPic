//! 64-bit 感知哈希（面积平均降采样 dHash）计算与相似图片反查（Phase 5 升级）。

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::asset_ctx::join_root_rel;
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::decode::{self, DecodedImage};
use crate::media::format::ImageFormat;

#[derive(Debug, Clone)]
pub struct SimilarAssetsReport {
    pub target_id: String,
    pub target_name: String,
    pub asset_ids: Vec<String>,
}

#[inline]
fn pixel_luma_x1000(rgba: &[u8], idx: usize, has_alpha: bool) -> u32 {
    let mut r = u32::from(rgba[idx]);
    let mut g = u32::from(rgba[idx + 1]);
    let mut b = u32::from(rgba[idx + 2]);
    if has_alpha {
        let a = u32::from(rgba[idx + 3]);
        if a < 255 {
            // 半透明/全透明像素统一在白底上预混合，避免透明通道脏 RGB 扰动感知哈希
            let inv = 255 - a;
            r = (r * a + 255 * inv) / 255;
            g = (g * a + 255 * inv) / 255;
            b = (b * a + 255 * inv) / 255;
        }
    }
    r * 299 + g * 587 + b * 114
}

/// 64-bit 水平梯度感知哈希（9×8 面积平均降采样 → 64 位汉明空间）。
///
/// 相比单点最近邻采样，面积平均（Box Filter）天然具备抗锯齿与抗高频噪声能力：
/// 同图不同分辨率缩放、轻微 JPEG 重压缩或 1–2px 裁剪偏移下汉明距离保持极低。
pub(crate) fn compute_dhash64(img: &DecodedImage) -> i64 {
    let w = img.width as usize;
    let h = img.height as usize;
    if w == 0 || h == 0 || img.rgba.len() < w.saturating_mul(h).saturating_mul(4) {
        return 0;
    }

    const GW: usize = 9;
    const GH: usize = 8;

    let mut cell_sum = [0u64; GW * GH];
    let mut cell_cnt = [0u64; GW * GH];

    if w >= GW && h >= GH {
        // 标准尺寸图像：对每个 9×8 单元格覆盖的精确矩形区域执行盒式面积平均；
        // 单格跨度 > 64px 时按等距步长采样（每格至多 64×64 = 4096 样本），兼顾 8K 原图亚毫秒速度与抗锯齿精度。
        for gy in 0..GH {
            let y0 = gy * h / GH;
            let y1 = ((gy + 1) * h / GH).max(y0 + 1).min(h);
            let step_y = ((y1 - y0) / 64).max(1);
            for gx in 0..GW {
                let x0 = gx * w / GW;
                let x1 = ((gx + 1) * w / GW).max(x0 + 1).min(w);
                let step_x = ((x1 - x0) / 64).max(1);

                let mut sum = 0u64;
                let mut cnt = 0u64;
                let mut y = y0;
                while y < y1 {
                    let row_off = y * w;
                    let mut x = x0;
                    while x < x1 {
                        let idx = (row_off + x) * 4;
                        sum += u64::from(pixel_luma_x1000(&img.rgba, idx, img.has_alpha));
                        cnt += 1;
                        x += step_x;
                    }
                    y += step_y;
                }
                cell_sum[gy * GW + gx] = sum;
                cell_cnt[gy * GW + gx] = cnt.max(1);
            }
        }
    } else {
        // 极小图像（宽 < 9 或高 < 8）：按子像素面积重叠权重精确积分
        let scale_x = w as f64 / GW as f64;
        let scale_y = h as f64 / GH as f64;
        for gy in 0..GH {
            let fy0 = gy as f64 * scale_y;
            let fy1 = (gy + 1) as f64 * scale_y;
            let iy0 = (fy0.floor() as usize).min(h - 1);
            let iy1 = (fy1.ceil() as usize).clamp(iy0 + 1, h);
            for gx in 0..GW {
                let fx0 = gx as f64 * scale_x;
                let fx1 = (gx + 1) as f64 * scale_x;
                let ix0 = (fx0.floor() as usize).min(w - 1);
                let ix1 = (fx1.ceil() as usize).clamp(ix0 + 1, w);

                let mut w_sum = 0.0f64;
                let mut weight_total = 0.0f64;
                for y in iy0..iy1 {
                    let wy = ((y + 1) as f64).min(fy1) - (y as f64).max(fy0);
                    if wy <= 0.0 {
                        continue;
                    }
                    for x in ix0..ix1 {
                        let wx = ((x + 1) as f64).min(fx1) - (x as f64).max(fx0);
                        if wx <= 0.0 {
                            continue;
                        }
                        let weight = wx * wy;
                        let idx = (y * w + x) * 4;
                        w_sum += f64::from(pixel_luma_x1000(&img.rgba, idx, img.has_alpha)) * weight;
                        weight_total += weight;
                    }
                }
                let avg = if weight_total > 0.0 {
                    (w_sum / weight_total).round() as u64
                } else {
                    0
                };
                cell_sum[gy * GW + gx] = avg;
                cell_cnt[gy * GW + gx] = 1;
            }
        }
    }

    // 用 u128 交叉相乘替代整数除法比较均值，彻底避免量化取整误差
    let mut bits = 0u64;
    let mut bit_idx = 0u32;
    for gy in 0..GH {
        for gx in 0..(GW - 1) {
            let l_idx = gy * GW + gx;
            let r_idx = l_idx + 1;
            let lhs = u128::from(cell_sum[l_idx]) * u128::from(cell_cnt[r_idx]);
            let rhs = u128::from(cell_sum[r_idx]) * u128::from(cell_cnt[l_idx]);
            if lhs > rhs {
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
        if let Some((_, _, webp_bytes)) = cache.find_any_thumb(file_hash) {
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

    // 先精确查目标素材本身，避免大库中较早导入的目标素材被截断
    let target_row: Option<(String, String, Option<i64>, String, String)> = conn
        .query_row(
            "SELECT a.file_name, a.file_hash, a.phash, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1 AND a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0",
            params![target_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| MiaoError::DbMigration(e.to_string()))?;

    let Some((target_name, t_hash, t_phash, t_root, t_rel)) = target_row else {
        return Err(MiaoError::AssetNotFound("目标素材不存在或已离线".into()));
    };
    let target_abs = join_root_rel(&t_root, &t_rel);
    let Some(target_bits) = ensure_asset_phash(
        conn,
        &cache,
        target_id,
        t_phash,
        &t_hash,
        &target_abs,
        persist_hashes,
    ) else {
        return Err(MiaoError::DecodeFailed(
            "无法解码目标图片以计算感知哈希".into(),
        ));
    };

    let mut scored: Vec<(u32, String)> = vec![(0, target_id.to_string())];

    // 1) 全库已计算 phash 的候选集直接按 64-bit 异或汉明距离扫描（纯整数比对，万级资产 < 5ms）
    {
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.phash
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                   AND a.phash IS NOT NULL AND a.id != ?1",
            )
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        let rows = stmt
            .query_map(params![target_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        for row in rows.flatten() {
            let (id, bits) = row;
            let dist = ((target_bits as u64) ^ (bits as u64)).count_ones();
            if dist <= max_dist {
                scored.push((dist, id));
            }
        }
    }

    // 2) 对尚未生成 phash 的最新 400 张素材按需现算（并可选回写），平衡首次检索耗时与覆盖率
    {
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.file_hash, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                   AND a.phash IS NULL AND a.id != ?1
                 ORDER BY a.imported_at DESC LIMIT 400",
            )
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?;
        let unhashed: Vec<(String, String, String, String)> = stmt
            .query_map(params![target_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|e| MiaoError::DbMigration(e.to_string()))?
            .flatten()
            .collect();
        drop(stmt);

        for (id, fhash, rp, rel) in &unhashed {
            if let Some(bits) = ensure_asset_phash(
                conn,
                &cache,
                id,
                None,
                fhash,
                &join_root_rel(rp, rel),
                persist_hashes,
            ) {
                let dist = ((target_bits as u64) ^ (bits as u64)).count_ones();
                if dist <= max_dist {
                    scored.push((dist, id.clone()));
                }
            }
        }
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(cap);
    let asset_ids = scored.into_iter().map(|(_, id)| id).collect();
    Ok(SimilarAssetsReport {
        target_id: target_id.to_string(),
        target_name,
        asset_ids,
    })
}
