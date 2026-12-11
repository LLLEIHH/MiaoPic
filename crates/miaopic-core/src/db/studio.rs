//! MiaoPic v3 Studio 核心分析与工具引擎：
//! - 全库精确重复（SQL 索引分组 BLAKE3）与 4×16-bit Multi-Index Hashing 视觉相似聚类（带簇直径上限）
//! - 素材库健康度与存储洞察统计（`LibraryInsights`，单次 `DeferredReadTx` 快照）
//! - 批量转码 / 缩放 / 模板重命名导出（复用全局 Rayon 线程池 + 无 u32 溢出保护）

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use fast_image_resize::images::Image as FirImage;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{ColorType, ImageEncoder};
use rayon::prelude::*;
use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};

use crate::db::asset_similar::{compute_dhash64, decode_for_hash};
use crate::db::util::{
    in_placeholders, join_root_rel, sanitize_fs_component, with_savepoint, SQL_IN_CHUNK,
};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::decode;

/// 单次相似图扫描最多按需现算并补写的无 phash 素材数，避免超大未分析库卡顿。
const MAX_ON_DEMAND_HASH_BACKFILL: usize = 600;
const ACTIVE_ONLINE: &str = "a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0";
const DUP_ITEM_SELECT: &str =
    "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
            a.natural_width, a.natural_height, a.rating, r.root_path, a.rel_path, a.imported_at
     FROM assets a JOIN library_roots r ON r.id = a.root_id";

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

fn chunked_by_ids<T>(
    conn: &Connection,
    ids: &[String],
    select_from: &str,
    map_row: impl Fn(&Row<'_>) -> rusqlite::Result<(String, T)>,
) -> MiaoResult<HashMap<String, T>> {
    let mut map = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!("{select_from} WHERE a.id IN ({ph})"))?;
        for row in stmt.query_map(binds.as_slice(), &map_row)? {
            let (id, val) = row?;
            map.insert(id, val);
        }
    }
    Ok(map)
}

fn map_duplicate_item(r: &Row<'_>) -> rusqlite::Result<DuplicateItem> {
    let (rp, rel): (String, String) = (r.get(8)?, r.get(9)?);
    Ok(DuplicateItem {
        id: r.get(0)?,
        file_name: r.get(1)?,
        ext: r.get(2)?,
        file_hash: r.get(3)?,
        file_size: r.get(4)?,
        natural_width: r.get(5)?,
        natural_height: r.get(6)?,
        rating: r.get(7)?,
        abs_path: join_root_rel(&rp, &rel),
        imported_at: r.get(10)?,
        recommended_keep: false,
    })
}

fn finalize_group(group_id: String, kind: &str, mut items: Vec<DuplicateItem>) -> DuplicateGroup {
    items.sort_by(|a, b| {
        b.natural_width
            .saturating_mul(b.natural_height)
            .cmp(&a.natural_width.saturating_mul(a.natural_height))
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
    DuplicateGroup { group_id, kind: kind.to_string(), reclaimable_bytes: reclaim, items }
}

/// 生成 16-bit 块内所有汉明重量 `<= max_r`（`0..=3`）的异或掩码表。
fn build_u16_hamming_masks(max_r: usize) -> Vec<u16> {
    fn gen(start: usize, rem: usize, cur: u16, out: &mut Vec<u16>) {
        if rem == 0 {
            out.push(cur);
            return;
        }
        for bit in start..16 {
            gen(bit + 1, rem - 1, cur | (1u16 << bit), out);
        }
    }
    let mut masks = Vec::new();
    for w in 0..=max_r.min(3) {
        gen(0, w, 0, &mut masks);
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
            counts[((h >> shift) & 0xFFFF) as usize] += 1;
        }
        let mut offsets = vec![0u32; BUCKETS + 1];
        for (b, &c) in counts.iter().enumerate() {
            offsets[b + 1] = offsets[b] + c;
        }
        let mut cursor = offsets[..BUCKETS].to_vec();
        let mut entries = vec![0u32; hashes.len()];
        for (idx, &h) in hashes.iter().enumerate() {
            let b = ((h >> shift) & 0xFFFF) as usize;
            entries[cursor[b] as usize] = idx as u32;
            cursor[b] += 1;
        }
        Self { offsets, entries }
    }

    #[inline]
    fn bucket(&self, key: u16) -> &[u32] {
        let k = usize::from(key);
        &self.entries[self.offsets[k] as usize..self.offsets[k + 1] as usize]
    }
}

fn flat_map_edges<F: Fn(usize) -> Vec<(u32, u32)> + Sync + Send>(n: usize, scan: F) -> Vec<(u32, u32)> {
    if n >= 512 {
        (0..n).into_par_iter().flat_map(scan).collect()
    } else {
        (0..n).flat_map(scan).collect()
    }
}

/// 4×16-bit Multi-Index Hashing 精确近邻发现 + 簇直径受限聚类（防单链雪球效应）。
///
/// - 当 `dist_limit <= 15` 时，由鸽笼原理 4 表探查 100% 精确无漏报；
/// - 聚类强制成员距中心 `<= dist_limit` 且簇内任意两点间汉明距离 `<= max_diameter`。
pub(crate) fn cluster_similar_hashes(hashes: &[u64], dist_limit: u32) -> Vec<Vec<usize>> {
    let n = hashes.len();
    if n < 2 {
        return Vec::new();
    }

    // 按 16-bit 分片半径动态选择 MIH 切入阈值（避免小样本高掩码数下随机查表慢于 L1 线性 POPCNT）
    let mih_r = (dist_limit / 4) as usize;
    let mih_min_n = match mih_r {
        0 | 1 => 2_500,
        2 => 6_000,
        _ => 12_000,
    };
    let edges: Vec<(u32, u32)> = if dist_limit <= 15 && n >= mih_min_n {
        let tables = [0, 16, 32, 48].map(|s| ChunkCsr::build(hashes, s));
        let masks = build_u16_hamming_masks(mih_r);

        flat_map_edges(n, |i| {
            let hi = hashes[i];
            let mut local = Vec::new();
            for (t, csr) in tables.iter().enumerate() {
                let base = ((hi >> (t * 16)) & 0xFFFF) as u16;
                for &m in &masks {
                    for &j_u32 in csr.bucket(base ^ m) {
                        let j = j_u32 as usize;
                        if j > i && (hi ^ hashes[j]).count_ones() <= dist_limit {
                            local.push(j_u32);
                        }
                    }
                }
            }
            if local.len() > 1 {
                local.sort_unstable();
                local.dedup();
            }
            local.into_iter().map(|j| (i as u32, j)).collect()
        })
    } else {
        flat_map_edges(n, |i| {
            let hi = hashes[i];
            hashes
                .iter()
                .enumerate()
                .skip(i + 1)
                .filter(|&(_, &hj)| (hi ^ hj).count_ones() <= dist_limit)
                .map(|(j, _)| (i as u32, j as u32))
                .collect()
        })
    };

    if edges.is_empty() {
        return Vec::new();
    }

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
    let mut clusters = Vec::new();

    for seed in active_nodes {
        if assigned[seed] {
            continue;
        }
        let h_seed = hashes[seed];
        let mut candidates: Vec<(u32, usize)> = adj[seed]
            .iter()
            .map(|&v| v as usize)
            .filter(|&v| !assigned[v])
            .map(|v| ((h_seed ^ hashes[v]).count_ones(), v))
            .collect();
        if candidates.is_empty() {
            continue;
        }
        candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut cluster = Vec::with_capacity(candidates.len() + 1);
        cluster.push(seed);
        for (_, v) in candidates {
            let hv = hashes[v];
            if cluster.iter().all(|&m| (hashes[m] ^ hv).count_ones() <= max_diameter) {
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
    let norm_mode = if mode == "similar" { "similar" } else { "exact" };
    let mut groups = Vec::new();

    if norm_mode == "exact" {
        // 无 10,000 行截断：直接在 SQL 侧走 idx_assets_hash 分组，仅将真正重复的行读入内存
        let mut stmt = conn.prepare(&format!(
            "{DUP_ITEM_SELECT}
             WHERE {ACTIVE_ONLINE} AND a.file_hash != ''
               AND a.file_hash IN (
                   SELECT a2.file_hash FROM assets a2 JOIN library_roots r2 ON r2.id = a2.root_id
                   WHERE a2.is_trashed = 0 AND a2.is_offline = 0 AND r2.is_offline = 0
                     AND a2.file_hash != ''
                   GROUP BY a2.file_hash HAVING COUNT(*) > 1
               )
             ORDER BY a.file_hash ASC"
        ))?;
        let mut by_hash: HashMap<String, Vec<DuplicateItem>> = HashMap::new();
        for row in stmt.query_map([], map_duplicate_item)? {
            let item = row?;
            by_hash.entry(item.file_hash.clone()).or_default().push(item);
        }
        for (hash, list) in by_hash {
            if list.len() >= 2 {
                groups.push(finalize_group(hash[..hash.len().min(12)].to_string(), "exact", list));
            }
        }
    } else {
        let mut asset_ids = Vec::new();
        let mut hashes = Vec::new();
        {
            let mut stmt = conn.prepare(&format!(
                "SELECT a.id, a.phash FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE {ACTIVE_ONLINE} AND a.phash IS NOT NULL
                 ORDER BY a.imported_at DESC, a.id ASC"
            ))?;
            for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (id, ph) = row?;
                asset_ids.push(id);
                hashes.push(ph as u64);
            }
        }

        let unhashed: Vec<(String, String, PathBuf)> = conn
            .prepare(&format!(
                "SELECT a.id, a.file_hash, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE {ACTIVE_ONLINE} AND a.phash IS NULL
                 ORDER BY a.imported_at DESC, a.id ASC LIMIT ?1"
            ))?
            .query_map(params![MAX_ON_DEMAND_HASH_BACKFILL as i64], |r| {
                let (rp, rel): (String, String) = (r.get(2)?, r.get(3)?);
                Ok((r.get(0)?, r.get(1)?, PathBuf::from(join_root_rel(&rp, &rel))))
            })?
            .flatten()
            .collect();

        if !unhashed.is_empty() {
            let computed: Vec<(String, i64)> = unhashed
                .into_par_iter()
                .filter_map(|(id, fhash, abs_path)| {
                    let img = decode_for_hash(&CacheStore::new(cache_root), &fhash, &abs_path)?;
                    Some((id, compute_dhash64(&img)))
                })
                .collect();

            if persist_hashes && !computed.is_empty() {
                // 使用 SAVEPOINT 合批回写 phash，避免逐条 autocommit fsync
                let _ = with_savepoint(conn, "sp_phash_backfill", || {
                    let mut upd = conn.prepare_cached("UPDATE assets SET phash = ?1 WHERE id = ?2")?;
                    for (id, h) in &computed {
                        upd.execute(params![h, id])?;
                    }
                    Ok(())
                });
            }
            for (id, h) in computed {
                asset_ids.push(id);
                hashes.push(h as u64);
            }
        }

        let clusters = cluster_similar_hashes(&hashes, dist_limit);
        if !clusters.is_empty() {
            let needed_ids: Vec<String> = clusters
                .iter()
                .flat_map(|c| c.iter().map(|&idx| asset_ids[idx].clone()))
                .collect();
            let mut hydrated = chunked_by_ids(conn, &needed_ids, DUP_ITEM_SELECT, |r| {
                let it = map_duplicate_item(r)?;
                Ok((it.id.clone(), it))
            })?;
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

    Ok(DuplicateScanReport {
        mode: norm_mode.to_string(),
        max_distance: dist_limit,
        group_count: groups.len(),
        redundant_count: groups.iter().map(|g| g.items.len().saturating_sub(1)).sum(),
        total_reclaimable_bytes: groups.iter().map(|g| g.reclaimable_bytes).sum(),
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

struct DeferredReadTx<'a> {
    conn: &'a Connection,
    active: bool,
}

impl<'a> DeferredReadTx<'a> {
    fn begin(conn: &'a Connection) -> MiaoResult<Self> {
        let active = if conn.is_autocommit() {
            conn.execute_batch("BEGIN DEFERRED;")?;
            true
        } else {
            false
        };
        Ok(Self { conn, active })
    }
}

impl Drop for DeferredReadTx<'_> {
    fn drop(&mut self) {
        if self.active && !self.conn.is_autocommit() {
            let _ = self.conn.execute_batch("COMMIT;");
        }
    }
}

fn query_buckets(conn: &Connection, sql: &str, with_bytes: bool) -> MiaoResult<Vec<BucketCount>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(BucketCount {
            label: r.get(0)?,
            count: r.get(1)?,
            bytes: if with_bytes { r.get(2)? } else { 0 },
        })
    })?;
    Ok(rows.flatten().collect())
}

pub fn library_insights(conn: &Connection) -> MiaoResult<LibraryInsights> {
    // 洞察查询包裹在单次 DEFERRED 快照事务中：消除跨查询撕裂读并避免重复获取读锁
    let _read_tx = DeferredReadTx::begin(conn)?;

    let (total_assets, total_bytes, rated_count, five_star_count, hdr_count, cmyk_count, offline_count): (
        i64, i64, i64, i64, i64, i64, i64,
    ) = conn
        .prepare_cached(
            "SELECT
                COUNT(*),
                COALESCE(SUM(a.file_size), 0),
                COALESCE(SUM(CASE WHEN a.rating > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.rating >= 5 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.hdr_type != 'none' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN UPPER(a.color_mode) = 'CMYK' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END), 0)
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0",
        )?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?;

    let count_of = |sql: &str| -> MiaoResult<i64> {
        Ok(conn.prepare_cached(sql)?.query_row([], |r| r.get(0))?)
    };

    let (duplicate_extra_count, duplicate_reclaimable_bytes): (i64, i64) = conn
        .prepare_cached(
            "SELECT COALESCE(SUM(cnt - 1), 0), COALESCE(SUM(total_sz - max_sz), 0)
             FROM (
                SELECT file_hash, COUNT(*) AS cnt, SUM(file_size) AS total_sz, MAX(file_size) AS max_sz
                FROM assets WHERE is_trashed = 0 AND file_hash != ''
                GROUP BY file_hash HAVING COUNT(*) > 1
             )",
        )
        .and_then(|mut s| s.query_row([], |r| Ok((r.get(0)?, r.get(1)?))))
        .unwrap_or((0, 0));

    let formats = query_buckets(
        conn,
        "SELECT UPPER(ext), COUNT(*), COALESCE(SUM(file_size), 0)
         FROM assets WHERE is_trashed = 0
         GROUP BY UPPER(ext) ORDER BY COUNT(*) DESC LIMIT 10",
        true,
    )?;

    let mut res_map: HashMap<String, BucketCount> = query_buckets(
        conn,
        "SELECT CASE
             WHEN MAX(natural_width, natural_height) >= 3840 THEN '4K+'
             WHEN MAX(natural_width, natural_height) >= 2048 THEN '2K - 4K'
             WHEN MAX(natural_width, natural_height) >= 1280 THEN 'HD - 2K'
             ELSE '< HD'
         END AS tier, COUNT(*), COALESCE(SUM(file_size), 0)
         FROM assets WHERE is_trashed = 0 GROUP BY tier",
        true,
    )?
    .into_iter()
    .map(|b| (b.label.clone(), b))
    .collect();
    let resolutions = ["4K+", "2K - 4K", "HD - 2K", "< HD"]
        .into_iter()
        .map(|k| {
            res_map
                .remove(k)
                .unwrap_or(BucketCount { label: k.to_string(), count: 0, bytes: 0 })
        })
        .collect();

    let top_tags = query_buckets(
        conn,
        "SELECT t.name, COUNT(at.asset_id) AS cnt
         FROM tags t
         JOIN asset_tags at ON at.tag_id = t.id
         JOIN assets a ON a.id = at.asset_id AND a.is_trashed = 0
         GROUP BY t.id ORDER BY cnt DESC, t.name ASC LIMIT 12",
        false,
    )?;

    Ok(LibraryInsights {
        total_assets,
        total_bytes,
        total_folders: count_of("SELECT COUNT(*) FROM folders")?,
        total_tags: count_of("SELECT COUNT(*) FROM tags")?,
        total_boards: count_of("SELECT COUNT(*) FROM boards")?,
        total_smart_folders: count_of("SELECT COUNT(*) FROM smart_folders")?,
        total_annotations: count_of("SELECT COUNT(*) FROM asset_annotations").unwrap_or(0),
        untagged_count: count_of(
            "SELECT COUNT(*) FROM assets a WHERE a.is_trashed = 0
             AND NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id)",
        )?,
        orphan_count: count_of(
            "SELECT COUNT(*) FROM assets a WHERE a.is_trashed = 0
             AND NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)",
        )?,
        trashed_count: count_of("SELECT COUNT(*) FROM assets WHERE is_trashed = 1")?,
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
    pub format: String,
    #[serde(default = "default_quality")]
    pub quality: u8,
    #[serde(default)]
    pub max_edge: u32,
    #[serde(default = "default_pattern")]
    pub rename_pattern: String,
}

fn default_original() -> String { "original".to_string() }
fn default_quality() -> u8 { 90 }
fn default_pattern() -> String { "{name}".to_string() }

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchExportReport {
    pub exported: usize,
    pub failed: usize,
    pub dest_dir: String,
    pub errors: Vec<String>,
}

struct ExportJob {
    abs_path: PathBuf,
    stem: String,
    out_path: PathBuf,
    out_ext: String,
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned = sanitize_fs_component(raw, "asset");
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() { "asset".to_string() } else { trimmed.to_string() }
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
    Resizer::new()
        .resize(
            &src,
            &mut dst,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .map_err(|e| MiaoError::DecodeFailed(format!("高质量缩放失败: {e}")))?;
    Ok((dst.into_vec(), dst_w, dst_h))
}

fn checked_pixel_buf_len(w: u32, h: u32, channels: usize) -> MiaoResult<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(channels))
        .ok_or_else(|| MiaoError::DecodeFailed(format!("导出图像尺寸超出缓冲区上限: {w}x{h}")))
}

/// 以 `usize` 溢出保护计算 RGB 缓冲区字节数，避免 `w * h * 3` 在 `u32` 下溢出或回绕。
pub(crate) fn checked_rgb_buffer_len(w: u32, h: u32) -> MiaoResult<usize> {
    checked_pixel_buf_len(w, h, 3)
}

fn encode_and_write(
    rgba: &[u8],
    w: u32,
    h: u32,
    fmt: &str,
    quality: u8,
    dest_path: &Path,
) -> MiaoResult<()> {
    let expected = checked_pixel_buf_len(w, h, 4)?;
    if rgba.len() < expected {
        return Err(MiaoError::DecodeFailed(format!(
            "像素缓冲长度不足: 期望 {expected} 字节，实际 {} 字节",
            rgba.len()
        )));
    }
    let q = quality.clamp(50, 100);
    let pixels = &rgba[..expected];

    match fmt {
        "png" => {
            let mut buf = Vec::new();
            image::codecs::png::PngEncoder::new(&mut buf)
                .write_image(pixels, w, h, ColorType::Rgba8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("PNG 编码失败: {e}")))?;
            fs::write(dest_path, buf)?;
        }
        "jpg" | "jpeg" => {
            let mut rgb = Vec::with_capacity(checked_rgb_buffer_len(w, h)?);
            for px in pixels.chunks_exact(4) {
                let a = u16::from(px[3]);
                for &c in &px[..3] {
                    rgb.push(((u16::from(c) * a + 255 * (255 - a)) / 255) as u8);
                }
            }
            let mut buf = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q)
                .encode(&rgb, w, h, ColorType::Rgb8.into())
                .map_err(|e| MiaoError::DecodeFailed(format!("JPEG 编码失败: {e}")))?;
            fs::write(dest_path, buf)?;
        }
        "webp" => {
            let mem = webp::Encoder::from_rgba(pixels, w, h).encode(f32::from(q));
            fs::write(dest_path, &*mem)?;
        }
        other => return Err(MiaoError::InvalidArgs(format!("不支持的导出格式: {other}"))),
    }
    Ok(())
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
    let pattern = match req.rename_pattern.trim() {
        "" => "{name}",
        p => p,
    };

    // 批量查出待导出素材元数据，避免逐条 N+1 查询
    type AssetMeta = (String, String, i64, i64, String, String);
    let meta_map: HashMap<String, AssetMeta> = chunked_by_ids(
        conn,
        &req.asset_ids,
        "SELECT a.id, a.file_name, a.ext, a.natural_width, a.natural_height, r.root_path, a.rel_path
         FROM assets a JOIN library_roots r ON r.id = a.root_id",
        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))),
    )?;

    let max_edge = req.max_edge;
    let copy_direct = (target_fmt == "original" || target_fmt.is_empty()) && max_edge == 0;
    let mut used = HashSet::new();
    let mut planned = Vec::with_capacity(req.asset_ids.len());

    for (idx, aid) in req.asset_ids.iter().enumerate() {
        let Some((file_name, ext, nw, nh, rp, rel)) = meta_map.get(aid) else {
            continue;
        };
        let stem = Path::new(file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name)
            .to_string();
        let orig_ext = ext.to_ascii_lowercase();
        let raw_ext = match target_fmt.as_str() {
            "" | "original" => if orig_ext.is_empty() { "png" } else { orig_ext.as_str() },
            "jpeg" => "jpg",
            other => other,
        };
        let out_ext = if copy_direct || matches!(raw_ext, "png" | "jpg" | "jpeg" | "webp") {
            raw_ext.to_string()
        } else {
            "png".to_string()
        };
        let rendered = pattern
            .replace("{name}", &stem)
            .replace("{w}", &nw.to_string())
            .replace("{h}", &nh.to_string())
            .replace("{index}", &format!("{:03}", idx + 1))
            .replace("{ext}", &out_ext);
        let base_stem = sanitize_stem(&rendered);
        let mut candidate = format!("{base_stem}.{out_ext}");
        let mut seq = 2usize;
        while used.contains(&candidate.to_ascii_lowercase()) || dest_dir.join(&candidate).exists() {
            candidate = format!("{base_stem}_{seq}.{out_ext}");
            seq += 1;
        }
        used.insert(candidate.to_ascii_lowercase());
        planned.push(ExportJob {
            abs_path: PathBuf::from(join_root_rel(rp, rel)),
            stem,
            out_path: dest_dir.join(candidate),
            out_ext,
        });
    }

    let quality = req.quality;
    let results: Vec<Result<(), String>> = planned
        .into_par_iter()
        .map(|job| {
            if !job.abs_path.is_file() {
                return Err(format!("原文件不存在: {}", job.abs_path.display()));
            }
            if copy_direct {
                return fs::copy(&job.abs_path, &job.out_path)
                    .map(|_| ())
                    .map_err(|e| format!("复制 {} 失败: {e}", job.stem));
            }
            let (_, decoded) = decode::decode_file(&job.abs_path)
                .map_err(|e| format!("解码 {} 失败: {e}", job.stem))?;
            let (pixels, w, h) =
                resize_rgba_owned(decoded.rgba, decoded.width, decoded.height, max_edge)
                    .map_err(|e| format!("缩放 {} 失败: {e}", job.stem))?;
            let enc_fmt = match job.out_ext.as_str() {
                "png" | "jpg" | "jpeg" | "webp" => job.out_ext.as_str(),
                _ => "png",
            };
            encode_and_write(&pixels, w, h, enc_fmt, quality, &job.out_path)
                .map_err(|e| format!("导出 {} 失败: {e}", job.stem))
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
        dest_dir: dest_dir.to_string_lossy().into_owned(),
        errors,
    })
}

#[cfg(test)]
#[path = "studio_tests.rs"]
mod tests;
