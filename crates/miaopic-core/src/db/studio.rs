//! MiaoPic v3 Studio 核心分析与工具引擎：
//! - 全库精确重复（SQL 索引分组 BLAKE3）与 4×16-bit Multi-Index Hashing 视觉相似聚类（带簇直径上限）
//! - 素材库健康度与存储洞察统计（`LibraryInsights`，单次 `DeferredReadTx` 快照）
//! - 批量转码 / 缩放 / 模板重命名导出（复用全局 Rayon 线程池 + 无 u32 溢出保护）

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};

use crate::db::asset_similar::{compute_dhash64, decode_for_hash};
use crate::db::pool;
use crate::db::util::{
    in_placeholders, join_root_rel, join_root_rel_path, sanitize_fs_component, with_savepoint,
    SQL_IN_CHUNK,
};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::media::convert::{convert_single_image, ConvertSingleParams};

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

fn load_exact_duplicate_items(conn: &Connection) -> MiaoResult<HashMap<String, Vec<DuplicateItem>>> {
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
    Ok(by_hash)
}

type SimilarScanCandidates = (Vec<String>, Vec<u64>, Vec<(String, String, PathBuf)>);

fn load_similar_scan_candidates(conn: &Connection) -> MiaoResult<SimilarScanCandidates> {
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
            Ok((r.get(0)?, r.get(1)?, join_root_rel_path(&rp, &rel)))
        })?
        .flatten()
        .collect();

    Ok((asset_ids, hashes, unhashed))
}

fn compute_missing_phashes(
    cache_root: &Path,
    unhashed: Vec<(String, String, PathBuf)>,
) -> Vec<(String, i64)> {
    if unhashed.is_empty() {
        return Vec::new();
    }
    let cache = CacheStore::new(cache_root);
    unhashed
        .into_par_iter()
        .filter_map(|(id, fhash, abs_path)| {
            let img = decode_for_hash(&cache, &fhash, &abs_path)?;
            Some((id, compute_dhash64(&img)))
        })
        .collect()
}

fn write_computed_phashes(conn: &Connection, computed: &[(String, i64)]) -> MiaoResult<()> {
    let mut upd = conn.prepare_cached("UPDATE assets SET phash = ?1 WHERE id = ?2")?;
    for (id, h) in computed {
        upd.execute(params![h, id])?;
    }
    Ok(())
}

fn hydrate_duplicate_items(
    conn: &Connection,
    needed_ids: &[String],
) -> MiaoResult<HashMap<String, DuplicateItem>> {
    chunked_by_ids(conn, needed_ids, DUP_ITEM_SELECT, |r| {
        let it = map_duplicate_item(r)?;
        Ok((it.id.clone(), it))
    })
}

fn assemble_similar_groups(
    asset_ids: &[String],
    clusters: Vec<Vec<usize>>,
    mut hydrated: HashMap<String, DuplicateItem>,
) -> Vec<DuplicateGroup> {
    let mut groups = Vec::with_capacity(clusters.len());
    for (cid, indices) in clusters.into_iter().enumerate() {
        let items: Vec<DuplicateItem> = indices
            .into_iter()
            .filter_map(|idx| hydrated.remove(&asset_ids[idx]))
            .collect();
        if items.len() >= 2 {
            groups.push(finalize_group(format!("sim-{cid}"), "similar", items));
        }
    }
    groups
}

fn finalize_duplicate_report(
    norm_mode: &str,
    dist_limit: u32,
    cap: usize,
    mut groups: Vec<DuplicateGroup>,
) -> DuplicateScanReport {
    groups.sort_by(|a, b| {
        b.reclaimable_bytes
            .cmp(&a.reclaimable_bytes)
            .then_with(|| b.items.len().cmp(&a.items.len()))
            .then_with(|| a.group_id.cmp(&b.group_id))
    });
    groups.truncate(cap);

    DuplicateScanReport {
        mode: norm_mode.to_string(),
        max_distance: dist_limit,
        group_count: groups.len(),
        redundant_count: groups.iter().map(|g| g.items.len().saturating_sub(1)).sum(),
        total_reclaimable_bytes: groups.iter().map(|g| g.reclaimable_bytes).sum(),
        groups,
    }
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

    let groups = if norm_mode == "exact" {
        // 无 10,000 行截断：直接在 SQL 侧走 idx_assets_hash 分组，仅将真正重复的行读入内存
        load_exact_duplicate_items(conn)?
            .into_iter()
            .filter(|(_, list)| list.len() >= 2)
            .map(|(hash, list)| finalize_group(hash[..hash.len().min(12)].to_string(), "exact", list))
            .collect()
    } else {
        let (mut asset_ids, mut hashes, unhashed) = load_similar_scan_candidates(conn)?;
        let computed = compute_missing_phashes(cache_root, unhashed);
        if persist_hashes && !computed.is_empty() {
            // 使用 SAVEPOINT 合批回写 phash，避免逐条 autocommit fsync
            let _ = with_savepoint(conn, "sp_phash_backfill", || {
                write_computed_phashes(conn, &computed)
            });
        }
        for (id, h) in computed {
            asset_ids.push(id);
            hashes.push(h as u64);
        }

        let clusters = cluster_similar_hashes(&hashes, dist_limit);
        if clusters.is_empty() {
            Vec::new()
        } else {
            let needed_ids: Vec<String> = clusters
                .iter()
                .flat_map(|c| c.iter().map(|&idx| asset_ids[idx].clone()))
                .collect();
            let hydrated = hydrate_duplicate_items(conn, &needed_ids)?;
            assemble_similar_groups(&asset_ids, clusters, hydrated)
        }
    };

    Ok(finalize_duplicate_report(norm_mode, dist_limit, cap, groups))
}

/// 连接池版本：短 RO 读取候选集 → 零 DB 锁 Rayon 计算缺失 phash 与 MIH 聚类 → 单次短 RW 事务回写 phash → 短 RO 水合结果。
pub fn scan_duplicates_pooled(
    db_path: &Path,
    cache_root: &Path,
    mode: &str,
    max_distance: u32,
    max_groups: usize,
    persist_hashes: bool,
) -> MiaoResult<DuplicateScanReport> {
    let cap = if max_groups == 0 { 120 } else { max_groups.min(500) };
    let dist_limit = if max_distance == 0 { 8 } else { max_distance.min(24) };
    let norm_mode = if mode == "similar" { "similar" } else { "exact" };

    let groups = if norm_mode == "exact" {
        let by_hash = pool::with_ro(db_path, |db| load_exact_duplicate_items(db.conn()))?;
        by_hash
            .into_iter()
            .filter(|(_, list)| list.len() >= 2)
            .map(|(hash, list)| finalize_group(hash[..hash.len().min(12)].to_string(), "exact", list))
            .collect()
    } else {
        let (mut asset_ids, mut hashes, unhashed) =
            pool::with_ro(db_path, |db| load_similar_scan_candidates(db.conn()))?;

        // 零 DB 锁并行计算缺失 phash 与 4×16-bit MIH 相似图聚类
        let computed = compute_missing_phashes(cache_root, unhashed);
        for (id, h) in &computed {
            asset_ids.push(id.clone());
            hashes.push(*h as u64);
        }
        let clusters = cluster_similar_hashes(&hashes, dist_limit);

        if persist_hashes && !computed.is_empty() {
            let _ = pool::with_rw(db_path, |db| {
                let tx = db.conn_mut().transaction()?;
                write_computed_phashes(&tx, &computed)?;
                tx.commit()?;
                Ok(())
            });
        }

        if clusters.is_empty() {
            Vec::new()
        } else {
            let needed_ids: Vec<String> = clusters
                .iter()
                .flat_map(|c| c.iter().map(|&idx| asset_ids[idx].clone()))
                .collect();
            let hydrated = pool::with_ro(db_path, |db| hydrate_duplicate_items(db.conn(), &needed_ids))?;
            assemble_similar_groups(&asset_ids, clusters, hydrated)
        }
    };

    Ok(finalize_duplicate_report(norm_mode, dist_limit, cap, groups))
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

    struct CoreAgg {
        total_assets: i64,
        total_bytes: i64,
        rated_count: i64,
        five_star_count: i64,
        hdr_count: i64,
        cmyk_count: i64,
        offline_count: i64,
        untagged_count: i64,
        orphan_count: i64,
        res_4k_cnt: i64,
        res_4k_bytes: i64,
        res_2k_cnt: i64,
        res_2k_bytes: i64,
        res_hd_cnt: i64,
        res_hd_bytes: i64,
        res_lt_cnt: i64,
        res_lt_bytes: i64,
    }

    // 单遍扫描 assets 同步汇总基础统计、4 档分辨率分桶、无标签与未归类计数（消去 3 次独立全表扫描）
    let agg = conn
        .prepare_cached(
            "SELECT
                COUNT(*),
                COALESCE(SUM(a.file_size), 0),
                COALESCE(SUM(CASE WHEN a.rating > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.rating >= 5 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.hdr_type != 'none' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN UPPER(a.color_mode) = 'CMYK' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN a.is_offline = 1 OR r.is_offline = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 3840 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 3840 THEN a.file_size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 2048 AND MAX(a.natural_width, a.natural_height) < 3840 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 2048 AND MAX(a.natural_width, a.natural_height) < 3840 THEN a.file_size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 1280 AND MAX(a.natural_width, a.natural_height) < 2048 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) >= 1280 AND MAX(a.natural_width, a.natural_height) < 2048 THEN a.file_size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) < 1280 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN MAX(a.natural_width, a.natural_height) < 1280 THEN a.file_size ELSE 0 END), 0)
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.is_trashed = 0",
        )?
        .query_row([], |r| {
            Ok(CoreAgg {
                total_assets: r.get(0)?,
                total_bytes: r.get(1)?,
                rated_count: r.get(2)?,
                five_star_count: r.get(3)?,
                hdr_count: r.get(4)?,
                cmyk_count: r.get(5)?,
                offline_count: r.get(6)?,
                untagged_count: r.get(7)?,
                orphan_count: r.get(8)?,
                res_4k_cnt: r.get(9)?,
                res_4k_bytes: r.get(10)?,
                res_2k_cnt: r.get(11)?,
                res_2k_bytes: r.get(12)?,
                res_hd_cnt: r.get(13)?,
                res_hd_bytes: r.get(14)?,
                res_lt_cnt: r.get(15)?,
                res_lt_bytes: r.get(16)?,
            })
        })?;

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

    let resolutions = vec![
        BucketCount { label: "4K+".to_string(), count: agg.res_4k_cnt, bytes: agg.res_4k_bytes },
        BucketCount { label: "2K - 4K".to_string(), count: agg.res_2k_cnt, bytes: agg.res_2k_bytes },
        BucketCount { label: "HD - 2K".to_string(), count: agg.res_hd_cnt, bytes: agg.res_hd_bytes },
        BucketCount { label: "< HD".to_string(), count: agg.res_lt_cnt, bytes: agg.res_lt_bytes },
    ];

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
        total_assets: agg.total_assets,
        total_bytes: agg.total_bytes,
        total_folders: count_of("SELECT COUNT(*) FROM folders")?,
        total_tags: count_of("SELECT COUNT(*) FROM tags")?,
        total_boards: count_of("SELECT COUNT(*) FROM boards")?,
        total_smart_folders: count_of("SELECT COUNT(*) FROM smart_folders")?,
        total_annotations: count_of("SELECT COUNT(*) FROM asset_annotations").unwrap_or(0),
        untagged_count: agg.untagged_count,
        orphan_count: agg.orphan_count,
        trashed_count: count_of("SELECT COUNT(*) FROM assets WHERE is_trashed = 1")?,
        offline_count: agg.offline_count,
        rated_count: agg.rated_count,
        five_star_count: agg.five_star_count,
        hdr_count: agg.hdr_count,
        cmyk_count: agg.cmyk_count,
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

/// 以 `usize` 溢出保护计算 RGB 缓冲区字节数，避免 `w * h * 3` 在 `u32` 下溢出或回绕。
#[cfg(test)]
pub(crate) fn checked_rgb_buffer_len(w: u32, h: u32) -> MiaoResult<usize> {
    (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| MiaoError::DecodeFailed(format!("导出图像尺寸超出缓冲区上限: {w}x{h}")))
}

type BatchExportAssetMeta = (String, String, i64, i64, String, String);

fn validate_batch_export_req(req: &BatchExportReq) -> MiaoResult<PathBuf> {
    if req.asset_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("待导出素材列表为空".into()));
    }
    let dest_dir = PathBuf::from(req.dest_dir.trim());
    if dest_dir.as_os_str().is_empty() {
        return Err(MiaoError::InvalidArgs("导出目录不能为空".into()));
    }
    Ok(dest_dir)
}

fn load_batch_export_meta(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<HashMap<String, BatchExportAssetMeta>> {
    chunked_by_ids(
        conn,
        asset_ids,
        "SELECT a.id, a.file_name, a.ext, a.natural_width, a.natural_height, r.root_path, a.rel_path
         FROM assets a JOIN library_roots r ON r.id = a.root_id",
        |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))),
    )
}

fn execute_batch_export(
    dest_dir: PathBuf,
    meta_map: HashMap<String, BatchExportAssetMeta>,
    req: &BatchExportReq,
) -> MiaoResult<BatchExportReport> {
    fs::create_dir_all(&dest_dir)?;

    let target_fmt = req.format.trim().to_ascii_lowercase();
    let pattern = match req.rename_pattern.trim() {
        "" => "{name}",
        p => p,
    };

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
            abs_path: join_root_rel_path(rp, rel),
            stem,
            out_path: dest_dir.join(candidate),
            out_ext,
        });
    }

    let quality = req.quality.clamp(50, 100);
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
            let enc_fmt = match job.out_ext.as_str() {
                "png" | "jpg" | "jpeg" | "webp" => job.out_ext.as_str(),
                _ => "png",
            };
            let params = ConvertSingleParams {
                src_path: job.abs_path,
                output_path: job.out_path,
                asset_id: None,
                format: enc_fmt.to_string(),
                quality,
                lossless: false,
                max_edge,
                hdr_to_sdr: true,
                tone_map: "auto".to_string(),
                exposure_ev: 0.0,
                background_hex: None,
                overwrite_original: false,
                overwrite_confirmed: false,
                color_space: String::new(),
                strip_metadata: true,
                rotate_degrees: 0,
            };
            convert_single_image(&params, None, true)
                .map(|_| ())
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

pub fn batch_transcode_export(conn: &Connection, req: &BatchExportReq) -> MiaoResult<BatchExportReport> {
    let dest_dir = validate_batch_export_req(req)?;
    let meta_map = load_batch_export_meta(conn, &req.asset_ids)?;
    execute_batch_export(dest_dir, meta_map, req)
}

/// 连接池版本：短 RO 批量读取素材元数据 → 彻底释放池锁 → 锁外 Rayon 并发复制/解码/缩放/编码导出。
pub fn batch_transcode_export_pooled(
    db_path: &Path,
    req: &BatchExportReq,
) -> MiaoResult<BatchExportReport> {
    let dest_dir = validate_batch_export_req(req)?;
    let meta_map = pool::with_ro(db_path, |db| load_batch_export_meta(db.conn(), &req.asset_ids))?;
    execute_batch_export(dest_dir, meta_map, req)
}

#[cfg(test)]
#[path = "studio_tests.rs"]
mod tests;
