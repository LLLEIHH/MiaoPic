//! MiaoPic v3 Studio 核心分析与工具引擎（Phase 5 升级）：
//! - 全库无截断精确重复（SQL 索引分组 BLAKE3）与 4×16-bit Multi-Index Hashing 视觉相似聚类（带簇直径上限防链式雪球）
//! - 素材库健康度与存储洞察统计（LibraryInsights）
//! - 批量转码 / 缩放 / 模板重命名导出（复用全局 Rayon 线程池 + 无 u32 溢出保护）

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{ColorType, ImageEncoder};
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use crate::db::asset_ctx::join_root_rel;
use crate::db::asset_similar::{compute_dhash64, decode_for_hash};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::decode;

/// 单次相似图扫描最多按需现算并补写的无 phash 素材数，避免超大未分析库卡顿。
const MAX_ON_DEMAND_HASH_BACKFILL: usize = 600;

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

// ----------------------------------------------------------------------------
// 1. 全库无截断重复与 4×16-bit MIH 相似图聚类扫描
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateItem {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub file_size: i64,
    pub natural_width: i64,
    pub natural_height: i64,
    pub rating: i64,
    pub abs_path: String,
    pub imported_at: i64,
    pub recommended_keep: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub group_id: String,
    pub kind: String,
    pub reclaimable_bytes: i64,
    pub items: Vec<DuplicateItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScanReport {
    pub mode: String,
    pub max_distance: u32,
    pub group_count: usize,
    pub redundant_count: usize,
    pub total_reclaimable_bytes: i64,
    pub groups: Vec<DuplicateGroup>,
}

fn finalize_group(group_id: String, kind: &str, mut items: Vec<DuplicateItem>) -> DuplicateGroup {
    items.sort_by(|a, b| {
        let pa = a.natural_width.saturating_mul(a.natural_height);
        let pb = b.natural_width.saturating_mul(b.natural_height);
        pb.cmp(&pa)
            .then_with(|| b.rating.cmp(&a.rating))
            .then_with(|| b.file_size.cmp(&a.file_size))
            .then_with(|| a.imported_at.cmp(&b.imported_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut reclaim = 0i64;
    for (idx, it) in items.iter_mut().enumerate() {
        it.recommended_keep = idx == 0;
        if idx > 0 {
            reclaim = reclaim.saturating_add(it.file_size.max(0));
        }
    }
    DuplicateGroup {
        group_id,
        kind: kind.to_string(),
        reclaimable_bytes: reclaim,
        items,
    }
}

/// 生成 16-bit 块内所有汉明重量 `<= max_r`（`0..=3`）的异或掩码表。
fn build_u16_hamming_masks(max_r: usize) -> Vec<u16> {
    let mut masks = vec![0u16];
    if max_r >= 1 {
        for i in 0..16 {
            masks.push(1u16 << i);
        }
    }
    if max_r >= 2 {
        for i in 0..16 {
            for j in (i + 1)..16 {
                masks.push((1u16 << i) | (1u16 << j));
            }
        }
    }
    if max_r >= 3 {
        for i in 0..16 {
            for j in (i + 1)..16 {
                for k in (j + 1)..16 {
                    masks.push((1u16 << i) | (1u16 << j) | (1u16 << k));
                }
            }
        }
    }
    masks
}

/// 压缩稀疏行（CSR）16-bit 桶索引：65,536 槽零哈希碰撞、纯 L2 缓存连续寻址。
struct ChunkCsr {
    offsets: Vec<u32>,
    entries: Vec<u32>,
}

impl ChunkCsr {
    fn build(hashes: &[u64], shift: u32) -> Self {
        const BUCKETS: usize = 65_536;
        let mut counts = vec![0u32; BUCKETS];
        for &h in hashes {
            let b = ((h >> shift) & 0xFFFF) as usize;
            counts[b] += 1;
        }
        let mut offsets = vec![0u32; BUCKETS + 1];
        let mut acc = 0u32;
        for b in 0..BUCKETS {
            offsets[b] = acc;
            acc += counts[b];
        }
        offsets[BUCKETS] = acc;

        let mut cursor = offsets[..BUCKETS].to_vec();
        let mut entries = vec![0u32; hashes.len()];
        for (idx, &h) in hashes.iter().enumerate() {
            let b = ((h >> shift) & 0xFFFF) as usize;
            let pos = cursor[b] as usize;
            entries[pos] = idx as u32;
            cursor[b] += 1;
        }
        Self { offsets, entries }
    }

    #[inline]
    fn bucket(&self, key: u16) -> &[u32] {
        let k = usize::from(key);
        let start = self.offsets[k] as usize;
        let end = self.offsets[k + 1] as usize;
        &self.entries[start..end]
    }
}

/// 4×16-bit Multi-Index Hashing 精确近邻发现 + 簇直径受限聚类（防单链雪球效应）。
///
/// 数学性质：
/// - 当 `dist_limit <= 15` 时，由鸽笼原理，任意满足 `hamming(h_i, h_j) <= dist_limit` 的 64-bit 哈希对
///   至少存在 1 个 16-bit 分片汉明距离 `<= floor(dist_limit / 4)`，因此 4 表探查 100% 精确无漏报；
/// - 聚类阶段强制每个成员距中心 `<= dist_limit` 且簇内任意两点间汉明距离 `<= max_diameter`
///   （`max_diameter = (dist_limit + dist_limit / 2).min(24)`），根治 Union-Find 单链串联误合并无关图。
pub(crate) fn cluster_similar_hashes(hashes: &[u64], dist_limit: u32) -> Vec<Vec<usize>> {
    let n = hashes.len();
    if n < 2 {
        return Vec::new();
    }

    // 1. 精确近邻发现：输出上三角无重复边 `(i, j)`（i < j）
    let edges: Vec<(u32, u32)> = if dist_limit <= 15 && n >= 64 {
        let tables = [
            ChunkCsr::build(hashes, 0),
            ChunkCsr::build(hashes, 16),
            ChunkCsr::build(hashes, 32),
            ChunkCsr::build(hashes, 48),
        ];
        let masks = build_u16_hamming_masks((dist_limit / 4) as usize);

        let scan_one = |i: usize| -> Vec<(u32, u32)> {
            let hi = hashes[i];
            let chunks = [
                (hi & 0xFFFF) as u16,
                ((hi >> 16) & 0xFFFF) as u16,
                ((hi >> 32) & 0xFFFF) as u16,
                ((hi >> 48) & 0xFFFF) as u16,
            ];
            let mut local_neighbors: Vec<u32> = Vec::new();
            for t in 0..4 {
                let base = chunks[t];
                let csr = &tables[t];
                for &m in &masks {
                    let slice = csr.bucket(base ^ m);
                    for &j_u32 in slice {
                        let j = j_u32 as usize;
                        if j > i && (hi ^ hashes[j]).count_ones() <= dist_limit {
                            local_neighbors.push(j_u32);
                        }
                    }
                }
            }
            if local_neighbors.len() > 1 {
                local_neighbors.sort_unstable();
                local_neighbors.dedup();
            }
            local_neighbors
                .into_iter()
                .map(|j| (i as u32, j))
                .collect()
        };

        if n >= 512 {
            (0..n).into_par_iter().flat_map(scan_one).collect()
        } else {
            (0..n).flat_map(scan_one).collect()
        }
    } else {
        // 小样本（n < 64）或极端宽阈值（16..=24）：复用全局 Rayon 线程池做精确扫描
        let scan_one = |i: usize| -> Vec<(u32, u32)> {
            let hi = hashes[i];
            let mut out = Vec::new();
            for (j, &hj) in hashes.iter().enumerate().skip(i + 1) {
                if (hi ^ hj).count_ones() <= dist_limit {
                    out.push((i as u32, j as u32));
                }
            }
            out
        };
        if n >= 512 {
            (0..n).into_par_iter().flat_map(scan_one).collect()
        } else {
            (0..n).flat_map(scan_one).collect()
        }
    };

    if edges.is_empty() {
        return Vec::new();
    }

    // 2. 构建无向邻接表（仅活跃节点）
    let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (u, v) in edges {
        adj[u as usize].push(v);
        adj[v as usize].push(u);
    }

    let mut active_nodes: Vec<usize> = (0..n).filter(|&i| !adj[i].is_empty()).collect();
    // 优先以度数最高的密集中心建簇，同度按索引升序保证跨次运行 100% 确定性
    active_nodes.sort_by(|&a, &b| adj[b].len().cmp(&adj[a].len()).then_with(|| a.cmp(&b)));

    let max_diameter = (dist_limit + dist_limit / 2).min(24).max(dist_limit);
    let mut assigned = vec![false; n];
    let mut clusters: Vec<Vec<usize>> = Vec::new();

    for seed in active_nodes {
        if assigned[seed] {
            continue;
        }
        let h_seed = hashes[seed];
        let mut candidates: Vec<(u32, usize)> = adj[seed]
            .iter()
            .copied()
            .filter_map(|v_u32| {
                let v = v_u32 as usize;
                if assigned[v] {
                    None
                } else {
                    Some(((h_seed ^ hashes[v]).count_ones(), v))
                }
            })
            .collect();
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut cluster = Vec::with_capacity(candidates.len() + 1);
        cluster.push(seed);
        for (_, v) in candidates {
            let hv = hashes[v];
            // 簇直径硬约束：新成员与簇内所有已有成员的距离都必须 <= max_diameter
            let fits_diameter = cluster
                .iter()
                .all(|&m| (hashes[m] ^ hv).count_ones() <= max_diameter);
            if fits_diameter {
                cluster.push(v);
            }
        }
        if cluster.len() >= 2 {
            for &m in &cluster {
                assigned[m] = true;
            }
            clusters.push(cluster);
        }
    }

    clusters
}

fn hydrate_duplicate_items(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<HashMap<String, DuplicateItem>> {
    let mut map = HashMap::with_capacity(asset_ids.len());
    for chunk in asset_ids.chunks(400) {
        let placeholders = (1..=chunk.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                    a.natural_width, a.natural_height, a.rating, r.root_path, a.rel_path, a.imported_at
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.id IN ({placeholders})"
        );
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let rows = stmt
            .query_map(binds.as_slice(), |r| {
                let rp: String = r.get(8)?;
                let rel: String = r.get(9)?;
                Ok(DuplicateItem {
                    id: r.get(0)?,
                    file_name: r.get(1)?,
                    ext: r.get(2)?,
                    file_hash: r.get(3)?,
                    file_size: r.get(4)?,
                    natural_width: r.get(5)?,
                    natural_height: r.get(6)?,
                    rating: r.get(7)?,
                    abs_path: join_root_rel(&rp, &rel).to_string_lossy().to_string(),
                    imported_at: r.get(10)?,
                    recommended_keep: false,
                })
            })
            .map_err(db_err)?;
        for row in rows {
            let item = row.map_err(db_err)?;
            map.insert(item.id.clone(), item);
        }
    }
    Ok(map)
}

pub fn scan_duplicates(
    conn: &Connection,
    cache_root: &Path,
    mode: &str,
    max_distance: u32,
    max_groups: usize,
    persist_hashes: bool,
) -> MiaoResult<DuplicateScanReport> {
    let cap = if max_groups == 0 { 120 } else { max_groups.min(500) };
    let dist_limit = if max_distance == 0 { 8 } else { max_distance.min(24) };

    let mut groups = Vec::new();
    let norm_mode = if mode == "similar" { "similar" } else { "exact" };

    if norm_mode == "exact" {
        // 无 10,000 行截断：直接在 SQL 侧走 idx_assets_hash 分组，仅将真正重复的行读入 Rust 内存
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                        a.natural_width, a.natural_height, a.rating, r.root_path, a.rel_path, a.imported_at
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                   AND a.file_hash != ''
                   AND a.file_hash IN (
                       SELECT a2.file_hash
                       FROM assets a2
                       JOIN library_roots r2 ON r2.id = a2.root_id
                       WHERE a2.is_trashed = 0 AND a2.is_offline = 0 AND r2.is_offline = 0
                         AND a2.file_hash != ''
                       GROUP BY a2.file_hash
                       HAVING COUNT(*) > 1
                   )
                 ORDER BY a.file_hash ASC",
            )
            .map_err(db_err)?;

        let mut by_hash: HashMap<String, Vec<DuplicateItem>> = HashMap::new();
        let rows = stmt
            .query_map([], |r| {
                let rp: String = r.get(8)?;
                let rel: String = r.get(9)?;
                Ok(DuplicateItem {
                    id: r.get(0)?,
                    file_name: r.get(1)?,
                    ext: r.get(2)?,
                    file_hash: r.get(3)?,
                    file_size: r.get(4)?,
                    natural_width: r.get(5)?,
                    natural_height: r.get(6)?,
                    rating: r.get(7)?,
                    abs_path: join_root_rel(&rp, &rel).to_string_lossy().to_string(),
                    imported_at: r.get(10)?,
                    recommended_keep: false,
                })
            })
            .map_err(db_err)?;

        for row in rows {
            let item = row.map_err(db_err)?;
            by_hash.entry(item.file_hash.clone()).or_default().push(item);
        }
        for (hash, list) in by_hash {
            if list.len() < 2 {
                continue;
            }
            groups.push(finalize_group(
                hash[..hash.len().min(12)].to_string(),
                "exact",
                list,
            ));
        }
    } else {
        // 1. 全库无截断读取全部已有 phash 的在线非回收站素材（仅 id + i64 哈希，万级库 < 1MB）
        let mut asset_ids: Vec<String> = Vec::new();
        let mut hashes: Vec<u64> = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT a.id, a.phash
                     FROM assets a
                     JOIN library_roots r ON r.id = a.root_id
                     WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                       AND a.phash IS NOT NULL
                     ORDER BY a.imported_at DESC, a.id ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(db_err)?;
            for row in rows {
                let (id, ph) = row.map_err(db_err)?;
                asset_ids.push(id);
                hashes.push(ph as u64);
            }
        }

        // 2. 对尚未生成 phash 的最新 600 张素材复用全局 Rayon 线程池并发补算，并可选批量回写
        let unhashed: Vec<(String, String, PathBuf)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT a.id, a.file_hash, r.root_path, a.rel_path
                     FROM assets a
                     JOIN library_roots r ON r.id = a.root_id
                     WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                       AND a.phash IS NULL
                     ORDER BY a.imported_at DESC, a.id ASC
                     LIMIT ?1",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![MAX_ON_DEMAND_HASH_BACKFILL as i64], |r| {
                    let rp: String = r.get(2)?;
                    let rel: String = r.get(3)?;
                    Ok((r.get(0)?, r.get(1)?, join_root_rel(&rp, &rel)))
                })
                .map_err(db_err)?;
            rows.flatten().collect()
        };

        if !unhashed.is_empty() {
            let computed: Vec<(String, i64)> = unhashed
                .into_par_iter()
                .filter_map(|(id, fhash, abs_path)| {
                    let cache = CacheStore::new(cache_root);
                    let img = decode_for_hash(&cache, &fhash, &abs_path)?;
                    Some((id, compute_dhash64(&img)))
                })
                .collect();

            if persist_hashes && !computed.is_empty() {
                if let Ok(mut upd) = conn.prepare_cached("UPDATE assets SET phash = ?1 WHERE id = ?2")
                {
                    for (id, h) in &computed {
                        let _ = upd.execute(params![h, id]);
                    }
                }
            }
            for (id, h) in computed {
                asset_ids.push(id);
                hashes.push(h as u64);
            }
        }

        // 3. 4×16-bit MIH 精确近邻 + 簇直径受限聚类
        let clusters = cluster_similar_hashes(&hashes, dist_limit);

        if !clusters.is_empty() {
            let mut needed_ids: Vec<String> = Vec::new();
            for c in &clusters {
                for &idx in c {
                    needed_ids.push(asset_ids[idx].clone());
                }
            }
            let mut hydrated = hydrate_duplicate_items(conn, &needed_ids)?;
            for (cid, indices) in clusters.into_iter().enumerate() {
                let items: Vec<DuplicateItem> = indices
                    .into_iter()
                    .filter_map(|idx| hydrated.remove(&asset_ids[idx]))
                    .collect();
                if items.len() >= 2 {
                    groups.push(finalize_group(format!("sim-{cid}"), "similar", items));
                }
            }
        }
    }

    groups.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| b.items.len().cmp(&a.items.len()))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    groups.truncate(cap);

    let redundant_count = groups.iter().map(|g| g.items.len().saturating_sub(1)).sum();
    let total_reclaimable_bytes = groups.iter().map(|g| g.reclaimable_bytes).sum();

    Ok(DuplicateScanReport {
        mode: norm_mode.to_string(),
        max_distance: dist_limit,
        group_count: groups.len(),
        redundant_count,
        total_reclaimable_bytes,
        groups,
    })
}

// ----------------------------------------------------------------------------
// 2. 素材库洞察与存储健康统计（LibraryInsights）
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BucketCount {
    pub label: String,
    pub count: i64,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInsights {
    pub total_assets: i64,
    pub total_bytes: i64,
    pub total_folders: i64,
    pub total_tags: i64,
    pub total_boards: i64,
    pub total_smart_folders: i64,
    pub total_annotations: i64,
    pub untagged_count: i64,
    pub orphan_count: i64,
    pub trashed_count: i64,
    pub offline_count: i64,
    pub rated_count: i64,
    pub five_star_count: i64,
    pub hdr_count: i64,
    pub cmyk_count: i64,
    pub duplicate_extra_count: i64,
    pub duplicate_reclaimable_bytes: i64,
    pub formats: Vec<BucketCount>,
    pub resolutions: Vec<BucketCount>,
    pub top_tags: Vec<BucketCount>,
}

pub fn library_insights(conn: &Connection) -> MiaoResult<LibraryInsights> {
    let (
        total_assets,
        total_bytes,
        rated_count,
        five_star_count,
        hdr_count,
        cmyk_count,
        offline_count,
    ): (i64, i64, i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(a.file_size), 0),
                COALESCE(SUM(CASE WHEN a.rating > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.rating >= 5 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.hdr_type != 'none' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN UPPER(a.color_mode) = 'CMYK' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END), 0)
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .map_err(db_err)?;

    let trashed_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE is_trashed = 1",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let untagged_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets a
             WHERE a.is_trashed = 0
               AND NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let orphan_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets a
             WHERE a.is_trashed = 0
               AND NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let total_folders: i64 = conn
        .query_row("SELECT COUNT(*) FROM folders", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_tags: i64 = conn
        .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_boards: i64 = conn
        .query_row("SELECT COUNT(*) FROM boards", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_smart_folders: i64 = conn
        .query_row("SELECT COUNT(*) FROM smart_folders", [], |r| r.get(0))
        .map_err(db_err)?;
    let total_annotations: i64 = conn
        .query_row("SELECT COUNT(*) FROM asset_annotations", [], |r| r.get(0))
        .unwrap_or(0);

    let (duplicate_extra_count, duplicate_reclaimable_bytes): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(SUM(cnt - 1), 0), COALESCE(SUM(total_sz - max_sz), 0)
             FROM (
                SELECT file_hash, COUNT(*) AS cnt, SUM(file_size) AS total_sz, MAX(file_size) AS max_sz
                FROM assets
                WHERE is_trashed = 0 AND file_hash != ''
                GROUP BY file_hash
                HAVING COUNT(*) > 1
             )",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0));

    let mut fmt_stmt = conn
        .prepare(
            "SELECT UPPER(ext), COUNT(*), COALESCE(SUM(file_size), 0)
             FROM assets
             WHERE is_trashed = 0
             GROUP BY UPPER(ext)
             ORDER BY COUNT(*) DESC
             LIMIT 10",
        )
        .map_err(db_err)?;
    let formats: Vec<BucketCount> = fmt_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .flatten()
        .collect();

    let mut res_stmt = conn
        .prepare(
            "SELECT
                CASE
                    WHEN MAX(natural_width, natural_height) >= 3840 THEN '4K+'
                    WHEN MAX(natural_width, natural_height) >= 2048 THEN '2K - 4K'
                    WHEN MAX(natural_width, natural_height) >= 1280 THEN 'HD - 2K'
                    ELSE '< HD'
                END AS tier,
                COUNT(*),
                COALESCE(SUM(file_size), 0)
             FROM assets
             WHERE is_trashed = 0
             GROUP BY tier",
        )
        .map_err(db_err)?;
    let mut res_map: HashMap<String, BucketCount> = res_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: r.get(2)?,
            })
        })
        .map_err(db_err)?
        .flatten()
        .map(|b| (b.label.clone(), b))
        .collect();
    let resolutions = ["4K+", "2K - 4K", "HD - 2K", "< HD"]
        .into_iter()
        .map(|k| {
            res_map.remove(k).unwrap_or(BucketCount {
                label: k.to_string(),
                count: 0,
                bytes: 0,
            })
        })
        .collect();

    let mut tag_stmt = conn
        .prepare(
            "SELECT t.name, COUNT(at.asset_id) AS cnt
             FROM tags t
             JOIN asset_tags at ON at.tag_id = t.id
             JOIN assets a ON a.id = at.asset_id AND a.is_trashed = 0
             GROUP BY t.id
             ORDER BY cnt DESC, t.name ASC
             LIMIT 12",
        )
        .map_err(db_err)?;
    let top_tags: Vec<BucketCount> = tag_stmt
        .query_map([], |r| {
            Ok(BucketCount {
                label: r.get(0)?,
                count: r.get(1)?,
                bytes: 0,
            })
        })
        .map_err(db_err)?
        .flatten()
        .collect();

    Ok(LibraryInsights {
        total_assets,
        total_bytes,
        total_folders,
        total_tags,
        total_boards,
        total_smart_folders,
        total_annotations,
        untagged_count,
        orphan_count,
        trashed_count,
        offline_count,
        rated_count,
        five_star_count,
        hdr_count,
        cmyk_count,
        duplicate_extra_count,
        duplicate_reclaimable_bytes,
        formats,
        resolutions,
        top_tags,
    })
}

// ----------------------------------------------------------------------------
// 3. 批量转码 / 缩放 / 模板重命名导出（BatchTranscodeExport）
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReq {
    pub asset_ids: Vec<String>,
    pub dest_dir: String,
    #[serde(default = "default_original")]
    pub format: String, // "original" | "png" | "jpg" | "webp"
    #[serde(default = "default_quality")]
    pub quality: u8, // 50..=100
    #[serde(default)]
    pub max_edge: u32, // 0 = 原尺寸
    #[serde(default = "default_pattern")]
    pub rename_pattern: String, // 例如 "{name}" / "{name}_{w}x{h}" / "export_{index}"
}

fn default_original() -> String {
    "original".to_string()
}
fn default_quality() -> u8 {
    90
}
fn default_pattern() -> String {
    "{name}".to_string()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReport {
    pub exported: usize,
    pub failed: usize,
    pub dest_dir: String,
    pub errors: Vec<String>,
}

struct ExportJob {
    index: usize,
    abs_path: PathBuf,
    stem: String,
    orig_ext: String,
    natural_w: i64,
    natural_h: i64,
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "asset".to_string()
    } else {
        trimmed.to_string()
    }
}

fn resize_rgba_owned(rgba: Vec<u8>, w: u32, h: u32, max_edge: u32) -> MiaoResult<(Vec<u8>, u32, u32)> {
    if max_edge == 0 || (w <= max_edge && h <= max_edge) {
        return Ok((rgba, w, h));
    }
    let scale = f64::from(max_edge) / f64::from(w.max(h));
    let dst_w = ((f64::from(w) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(h) * scale).round() as u32).max(1);

    let src = FirImage::from_vec_u8(w, h, rgba, PixelType::U8x4)
        .map_err(|e| MiaoError::DecodeFailed(format!("构建缩放源图失败: {e}")))?;
    let mut dst = FirImage::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
    resizer
        .resize(
            &src,
            &mut dst,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("高质量缩放失败: {e}")))?;
    Ok((dst.into_vec(), dst_w, dst_h))
}

/// 以 `usize` 溢出保护计算 RGB 缓冲区字节数，避免 `w * h * 3` 在 `u32` 下溢出或回绕。
pub(crate) fn checked_rgb_buffer_len(w: u32, h: u32) -> MiaoResult<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| MiaoError::DecodeFailed(format!("导出图像尺寸超出缓冲区上限: {w}x{h}")))
}

fn encode_and_write(
    rgba: &[u8],
    w: u32,
    h: u32,
    fmt: &str,
    quality: u8,
    dest_path: &Path,
) -> MiaoResult<()> {
    let expected_rgba = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| MiaoError::DecodeFailed(format!("导出图像尺寸溢出: {w}x{h}")))?;
    if rgba.len() < expected_rgba {
        return Err(MiaoError::DecodeFailed(format!(
            "像素缓冲长度不足: 期望 {expected_rgba} 字节，实际 {} 字节",
            rgba.len()
        )));
    }

    match fmt {
        "png" => {
            let mut buf = Vec::new();
            let enc = image::codecs::png::PngEncoder::new(&mut buf);
            enc.write_image(&rgba[..expected_rgba], w, h, ColorType::Rgba8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码失败: {e}")))?;
            fs::write(dest_path, buf).map_err(MiaoError::from)
        }
        "jpg" | "jpeg" => {
            let rgb_len = checked_rgb_buffer_len(w, h)?;
            let mut rgb = Vec::with_capacity(rgb_len);
            for px in rgba[..expected_rgba].chunks_exact(4) {
                let a = u16::from(px[3]);
                let bg = 255u16;
                let blend = |c: u8| -> u8 { ((u16::from(c) * a + bg * (255 - a)) / 255) as u8 };
                rgb.push(blend(px[0]));
                rgb.push(blend(px[1]));
                rgb.push(blend(px[2]));
            }
            let mut buf = Vec::new();
            let mut enc =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality.clamp(50, 100));
            enc.encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 编码失败: {e}")))?;
            fs::write(dest_path, buf).map_err(MiaoError::from)
        }
        "webp" => {
            let enc = webp::Encoder::from_rgba(&rgba[..expected_rgba], w, h);
            let mem = enc.encode(f32::from(quality.clamp(50, 100)));
            fs::write(dest_path, &*mem).map_err(MiaoError::from)
        }
        other => Err(MiaoError::InvalidArgs(format!("不支持的导出格式: {other}"))),
    }
}

pub fn batch_transcode_export(conn: &Connection, req: &BatchExportReq) -> MiaoResult<BatchExportReport> {
    if req.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("待导出素材列表为空".into()));
    }
    let dest_dir = PathBuf::from(req.dest_dir.trim());
    if dest_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目录不能为空".into()));
    }
    fs::create_dir_all(&dest_dir)?;

    let target_fmt = req.format.trim().to_ascii_lowercase();
    let pattern = if req.rename_pattern.trim().is_empty() {
        "{name}"
    } else {
        req.rename_pattern.trim()
    };

    let mut jobs = Vec::new();
    for (idx, aid) in req.asset_ids.iter().enumerate() {
        let row: Option<(String, String, i64, i64, String, String)> = conn
            .query_row(
                "SELECT a.file_name, a.ext, a.natural_width, a.natural_height, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1",
                [aid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .ok();
        if let Some((file_name, ext, nw, nh, rp, rel)) = row {
            let stem = Path::new(&file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&file_name)
                .to_string();
            jobs.push(ExportJob {
                index: idx + 1,
                abs_path: join_root_rel(&rp, &rel),
                stem,
                orig_ext: ext.to_ascii_lowercase(),
                natural_w: nw,
                natural_h: nh,
            });
        }
    }

    // 预分配唯一目标路径避免并行写入重名冲突；非直拷转码若原格式不可写（如 PSD/TIFF），扩展名与实际编码格式保持一致（png）
    let max_edge = req.max_edge;
    let copy_direct = (target_fmt == "original" || target_fmt.is_empty()) && max_edge == 0;
    let mut used: HashSet<String> = HashSet::new();
    let mut planned: Vec<(ExportJob, PathBuf, String)> = Vec::with_capacity(jobs.len());
    for job in jobs {
        let raw_ext = if target_fmt == "original" || target_fmt.is_empty() {
            if job.orig_ext.is_empty() {
                "png".to_string()
            } else {
                job.orig_ext.clone()
            }
        } else if target_fmt == "jpeg" {
            "jpg".to_string()
        } else {
            target_fmt.clone()
        };
        let out_ext = if copy_direct || matches!(raw_ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            raw_ext
        } else {
            "png".to_string()
        };
        let rendered = pattern
            .replace("{name}", &job.stem)
            .replace("{w}", &job.natural_w.to_string())
            .replace("{h}", &job.natural_h.to_string())
            .replace("{index}", &format!("{:03}", job.index))
            .replace("{ext}", &out_ext);
        let base_stem = sanitize_stem(&rendered);
        let mut candidate = format!("{base_stem}.{out_ext}");
        let mut seq = 2usize;
        while used.contains(&candidate.to_ascii_lowercase()) || dest_dir.join(&candidate).exists() {
            candidate = format!("{base_stem}_{seq}.{out_ext}");
            seq += 1;
        }
        used.insert(candidate.to_ascii_lowercase());
        planned.push((job, dest_dir.join(candidate), out_ext));
    }

    // 直接复用进程统一收敛后的全局 Rayon 线程池，不再每次导出重复创建/销毁 OS 线程池
    let quality = req.quality;
    let results: Vec<Result<(), String>> = planned
        .into_par_iter()
        .map(|(job, out_path, out_ext)| {
            if !job.abs_path.is_file() {
                return Err(format!("原文件不存在: {}", job.abs_path.display()));
            }
            if copy_direct {
                fs::copy(&job.abs_path, &out_path)
                    .map(|_| ())
                    .map_err(|e| format!("复制 {} 失败: {e}", job.stem))
            } else {
                let (_, decoded) = decode::decode_file(&job.abs_path)
                    .map_err(|e| format!("解码 {} 失败: {e}", job.stem))?;
                let (pixels, w, h) =
                    resize_rgba_owned(decoded.rgba, decoded.width, decoded.height, max_edge)
                        .map_err(|e| format!("缩放 {} 失败: {e}", job.stem))?;
                let enc_fmt = if matches!(out_ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
                    out_ext.as_str()
                } else {
                    "png"
                };
                encode_and_write(&pixels, w, h, enc_fmt, quality, &out_path)
                    .map_err(|e| format!("导出 {} 失败: {e}", job.stem))
            }
        })
        .collect();

    let mut exported = 0usize;
    let mut errors = Vec::new();
    for r in results {
        match r {
            Ok(()) => exported += 1,
            Err(e) => errors.push(e),
        }
    }

    Ok(BatchExportReport {
        exported,
        failed: errors.len(),
        dest_dir: dest_dir.to_string_lossy().to_string(),
        errors,
    })
}

#[cfg(test)]
#[path = "studio_tests.rs"]
mod tests;
