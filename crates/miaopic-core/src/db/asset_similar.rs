//! 64-bit 感知哈希（9×8 面积平均降采样 dHash）计算与相似图片反查。

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use rusqlite::{params, Connection, OptionalExtension};

use crate::db::asset_ctx::join_root_rel;
use crate::db::pool;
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
    let (mut r, mut g, mut b) = (
        u32::from(rgba[idx]),
        u32::from(rgba[idx + 1]),
        u32::from(rgba[idx + 2]),
    );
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
pub(crate) fn compute_dhash64(img: &DecodedImage) -> i64 {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.rgba.len() < w.saturating_mul(h).saturating_mul(4) {
        return 0;
    }

    const GW: usize = 9;
    const GH: usize = 8;
    let mut cell_sum = [0u64; GW * GH];
    let mut cell_cnt = [0u64; GW * GH];

    if w >= GW && h >= GH {
        // 标准尺寸：盒式面积平均；单格跨度 > 64px 时等距步长采样（每格至多 64×64）
        for gy in 0..GH {
            let y0 = gy * h / GH;
            let y1 = ((gy + 1) * h / GH).max(y0 + 1).min(h);
            let step_y = ((y1 - y0) / 64).max(1);
            for gx in 0..GW {
                let x0 = gx * w / GW;
                let x1 = ((gx + 1) * w / GW).max(x0 + 1).min(w);
                let step_x = ((x1 - x0) / 64).max(1);
                let (mut sum, mut cnt) = (0u64, 0u64);
                for y in (y0..y1).step_by(step_y) {
                    let row_off = y * w;
                    for x in (x0..x1).step_by(step_x) {
                        sum += u64::from(pixel_luma_x1000(&img.rgba, (row_off + x) * 4, img.has_alpha));
                        cnt += 1;
                    }
                }
                cell_sum[gy * GW + gx] = sum;
                cell_cnt[gy * GW + gx] = cnt.max(1);
            }
        }
    } else {
        // 极小图像（宽 < 9 或高 < 8）：按子像素面积重叠权重精确积分
        let (scale_x, scale_y) = (w as f64 / GW as f64, h as f64 / GH as f64);
        for gy in 0..GH {
            let (fy0, fy1) = (gy as f64 * scale_y, (gy + 1) as f64 * scale_y);
            let iy0 = (fy0.floor() as usize).min(h - 1);
            let iy1 = (fy1.ceil() as usize).clamp(iy0 + 1, h);
            for gx in 0..GW {
                let (fx0, fx1) = (gx as f64 * scale_x, (gx + 1) as f64 * scale_x);
                let ix0 = (fx0.floor() as usize).min(w - 1);
                let ix1 = (fx1.ceil() as usize).clamp(ix0 + 1, w);
                let (mut w_sum, mut weight_total) = (0.0f64, 0.0f64);
                for y in iy0..iy1 {
                    let wy = ((y + 1) as f64).min(fy1) - (y as f64).max(fy0);
                    if wy <= 0.0 {
                        continue;
                    }
                    for x in ix0..ix1 {
                        let wx = ((x + 1) as f64).min(fx1) - (x as f64).max(fx0);
                        if wx > 0.0 {
                            let weight = wx * wy;
                            w_sum += f64::from(pixel_luma_x1000(&img.rgba, (y * w + x) * 4, img.has_alpha)) * weight;
                            weight_total += weight;
                        }
                    }
                }
                cell_sum[gy * GW + gx] = if weight_total > 0.0 { (w_sum / weight_total).round() as u64 } else { 0 };
                cell_cnt[gy * GW + gx] = 1;
            }
        }
    }

    // 用 u128 交叉相乘替代整数除法比较均值，避免量化取整误差
    let mut bits = 0u64;
    let mut bit_idx = 0u32;
    for gy in 0..GH {
        for gx in 0..(GW - 1) {
            let l = gy * GW + gx;
            let r = l + 1;
            if u128::from(cell_sum[l]) * u128::from(cell_cnt[r])
                > u128::from(cell_sum[r]) * u128::from(cell_cnt[l])
            {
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
    abs_path
        .is_file()
        .then(|| decode::decode_file(abs_path).ok().map(|(_, img)| img))
        .flatten()
}

const MAX_MATCH_BUFFER: usize = 16_384;

struct SimilarCandidates {
    target_name: String,
    target_file_hash: String,
    target_phash: Option<i64>,
    target_abs_path: PathBuf,
    /// `target_phash` 已知时在行回调内实时过滤出的命中项（非相似行零 `String` 分配）。
    matched_hashed: Vec<(u32, String)>,
    /// `target_phash` 缺失时的紧凑 `(rowid, phash)` 缓冲（零 `String` 分配，仅对命中 rowid 反查 id）。
    unfiltered_hashed: Vec<(i64, i64)>,
    unhashed: Vec<(String, String, PathBuf)>,
}

fn load_similar_candidates(
    conn: &Connection,
    target_id: &str,
    max_dist: u32,
    cap: usize,
) -> MiaoResult<SimilarCandidates> {
    let Some((target_name, target_file_hash, target_phash, t_root, t_rel)): Option<(
        String,
        String,
        Option<i64>,
        String,
        String,
    )> = conn
        .query_row(
            "SELECT a.file_name, a.file_hash, a.phash, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id = ?1 AND a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0",
            params![target_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?
    else {
        return Err(MiaoError::AssetNotFound("目标素材不存在或已离线".into()));
    };

    let mut matched_hashed: Vec<(u32, String)> = Vec::new();
    let mut unfiltered_hashed: Vec<(i64, i64)> = Vec::new();

    if let Some(target_bits) = target_phash {
        let target_u64 = target_bits as u64;
        let mut stmt = conn.prepare_cached(
            "SELECT a.id, a.phash FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
               AND a.phash IS NOT NULL AND a.id != ?1",
        )?;
        let mut rows = stmt.query(params![target_id])?;
        while let Some(r) = rows.next()? {
            let bits: i64 = r.get(1)?;
            let dist = (target_u64 ^ (bits as u64)).count_ones();
            if dist <= max_dist {
                matched_hashed.push((dist, r.get::<_, String>(0)?));
                if matched_hashed.len() >= MAX_MATCH_BUFFER {
                    matched_hashed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    matched_hashed.truncate(cap);
                }
            }
        }
    } else {
        let mut stmt = conn.prepare_cached(
            "SELECT a.rowid, a.phash FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
               AND a.phash IS NOT NULL AND a.id != ?1",
        )?;
        let mut rows = stmt.query(params![target_id])?;
        while let Some(r) = rows.next()? {
            unfiltered_hashed.push((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?));
        }
    }

    let unhashed: Vec<(String, String, PathBuf)> = conn
        .prepare_cached(
            "SELECT a.id, a.file_hash, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
               AND a.phash IS NULL AND a.id != ?1
             ORDER BY a.imported_at DESC LIMIT 400",
        )?
        .query_map(params![target_id], |r| {
            let (rp, rel): (String, String) = (r.get(2)?, r.get(3)?);
            Ok((r.get(0)?, r.get(1)?, join_root_rel(&rp, &rel)))
        })?
        .flatten()
        .collect();

    Ok(SimilarCandidates {
        target_name,
        target_file_hash,
        target_phash,
        target_abs_path: join_root_rel(&t_root, &t_rel),
        matched_hashed,
        unfiltered_hashed,
        unhashed,
    })
}

fn resolve_ids_by_rowids(
    conn: &Connection,
    rowids: &[(u32, i64)],
) -> MiaoResult<Vec<(u32, String)>> {
    if rowids.is_empty() {
        return Ok(Vec::new());
    }
    let mut dist_by_rowid = std::collections::HashMap::with_capacity(rowids.len());
    for &(dist, rid) in rowids {
        dist_by_rowid.insert(rid, dist);
    }
    let mut out = Vec::with_capacity(rowids.len());
    for chunk in rowids.chunks(super::util::SQL_IN_CHUNK) {
        let ph = super::util::in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|(_, rid)| rid as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT rowid, id FROM assets WHERE rowid IN ({ph})"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (rid, id) = row?;
            if let Some(&dist) = dist_by_rowid.get(&rid) {
                out.push((dist, id));
            }
        }
    }
    Ok(out)
}

fn compute_similar_report(
    candidates: SimilarCandidates,
    db_path: &Path,
    cache_root: &Path,
    target_id: &str,
    max_dist: u32,
    cap: usize,
) -> MiaoResult<(SimilarAssetsReport, Vec<(String, i64)>)> {
    let cache = CacheStore::new(cache_root);
    let mut newly_computed = Vec::new();

    let target_bits = match candidates.target_phash {
        Some(bits) => bits,
        None => {
            let Some(img) = decode_for_hash(&cache, &candidates.target_file_hash, &candidates.target_abs_path)
            else {
                return Err(MiaoError::DecodeFailed("无法解码目标图片以计算感知哈希".into()));
            };
            let bits = compute_dhash64(&img);
            newly_computed.push((target_id.to_string(), bits));
            bits
        }
    };

    let target_u64 = target_bits as u64;
    let mut scored: Vec<(u32, String)> = Vec::with_capacity(candidates.matched_hashed.len() + 1);
    scored.push((0, target_id.to_string()));
    scored.extend(candidates.matched_hashed);

    if !candidates.unfiltered_hashed.is_empty() {
        let mut matched_rowids: Vec<(u32, i64)> = candidates
            .unfiltered_hashed
            .into_iter()
            .filter_map(|(rid, bits)| {
                let dist = (target_u64 ^ (bits as u64)).count_ones();
                (dist <= max_dist).then_some((dist, rid))
            })
            .collect();
        if matched_rowids.len() > MAX_MATCH_BUFFER {
            matched_rowids.sort_unstable();
            // 保留到第 cap 名同距离的全部候选项，保证后续按 id 决胜完全一致
            if let Some(&(cutoff_dist, _)) = matched_rowids.get(cap.saturating_sub(1)) {
                matched_rowids.retain(|&(d, _)| d <= cutoff_dist);
            }
            matched_rowids.truncate(MAX_MATCH_BUFFER);
        }
        if !matched_rowids.is_empty() {
            let resolved = pool::with_ro(db_path, |db| resolve_ids_by_rowids(db.conn(), &matched_rowids))?;
            scored.extend(resolved);
        }
    }

    // 锁外 Rayon 并行计算未生成 phash 的最新 400 张素材
    if !candidates.unhashed.is_empty() {
        let computed: Vec<(String, i64)> = candidates
            .unhashed
            .into_par_iter()
            .filter_map(|(id, fhash, abs_path)| {
                let img = decode_for_hash(&cache, &fhash, &abs_path)?;
                Some((id, compute_dhash64(&img)))
            })
            .collect();
        for (id, bits) in &computed {
            let dist = (target_u64 ^ (*bits as u64)).count_ones();
            if dist <= max_dist {
                scored.push((dist, id.clone()));
            }
        }
        newly_computed.extend(computed);
    }

    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(cap);
    Ok((
        SimilarAssetsReport {
            target_id: target_id.to_string(),
            target_name: candidates.target_name,
            asset_ids: scored.into_iter().map(|(_, id)| id).collect(),
        },
        newly_computed,
    ))
}

fn persist_phashes(conn: &Connection, computed: &[(String, i64)]) -> MiaoResult<()> {
    let mut upd = conn.prepare_cached("UPDATE assets SET phash = ?1 WHERE id = ?2")?;
    for (id, h) in computed {
        upd.execute(params![h, id])?;
    }
    Ok(())
}

/// 连接池版本：短 RO 读取候选集 → 零 DB 锁 Rayon 并行补算缺失 phash → 单次短 RW 事务合批回写。
pub fn find_similar_assets_pooled(
    db_path: &Path,
    cache_root: &Path,
    target_id: &str,
    max_distance: u32,
    limit: usize,
    persist_hashes: bool,
) -> MiaoResult<SimilarAssetsReport> {
    let max_dist = if max_distance == 0 { 16 } else { max_distance.min(32) };
    let cap = if limit == 0 { 60 } else { limit.min(300) };
    let candidates = pool::with_ro(db_path, |db| {
        load_similar_candidates(db.conn(), target_id, max_dist, cap)
    })?;
    let (report, newly_computed) =
        compute_similar_report(candidates, db_path, cache_root, target_id, max_dist, cap)?;
    if persist_hashes && !newly_computed.is_empty() {
        let _ = pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            persist_phashes(&tx, &newly_computed)?;
            tx.commit()?;
            Ok(())
        });
    }
    Ok(report)
}
