//! 近似废片聚类（visual 向量余弦相似度 + pHash 汉明距离预筛）与安全处置动作。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::ai_audit::{self, ActionSource, NewActionOp};
use crate::db::asset_ctx::join_root_rel;
use crate::db::asset_detail::{self, AssetMetaPatch};
use crate::db::asset_ops::{self, AssignMode};
use crate::db::asset_similar::decode_for_hash;
use crate::db::embeddings::EmbeddingTrack;
use crate::db::migrate::now_ms;
use crate::db::stacks::{self, StackKind};
use crate::db::{folders, tags};
use crate::error::{MiaoError, MiaoResult};
use crate::media::cache::CacheStore;
use crate::vector::index::{dot_f16_bits, load_for_conn};

use super::sharpness::compute_sharpness;

/// 近似废片扫描参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CullingScanOptions {
    /// 视觉向量余弦相似度阈值（默认 `0.92`，有效范围 `0.75..0.995`）
    #[serde(default = "default_sim_threshold")]
    pub similarity_threshold: f32,
    /// pHash 64-bit 汉明距离上限（默认 `10`，有效范围 `0..20`）
    #[serde(default = "default_max_hamming")]
    pub max_hamming: u32,
    /// 最多返回的聚类簇数量（默认 `80`）
    #[serde(default = "default_max_clusters")]
    pub max_clusters: usize,
    /// 是否限制在特定资产子集内扫描（为空表示全库）
    #[serde(default)]
    pub scope_asset_ids: Vec<String>,
    /// 是否启用 pHash 补充聚类（视觉向量未覆盖的素材也能聚类）
    #[serde(default = "default_true")]
    pub include_phash_fallback: bool,
}

fn default_sim_threshold() -> f32 {
    0.92
}

fn default_max_hamming() -> u32 {
    10
}

fn default_max_clusters() -> usize {
    80
}

fn default_true() -> bool {
    true
}

impl Default for CullingScanOptions {
    fn default() -> Self {
        Self {
            similarity_threshold: default_sim_threshold(),
            max_hamming: default_max_hamming(),
            max_clusters: default_max_clusters(),
            scope_asset_ids: Vec::new(),
            include_phash_fallback: true,
        }
    }
}

/// 聚类簇内的单张素材条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CullingItem {
    pub asset_id: String,
    pub file_name: String,
    pub ext: String,
    pub width: i64,
    pub height: i64,
    pub file_size: i64,
    pub rating: i64,
    pub sharpness_score: f64,
    pub quality_rank_score: f64,
    pub recommended_keep: bool,
    pub stack_id: Option<String>,
    pub thumb_url: String,
}

/// 单个近似废片候选簇。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CullingCluster {
    pub cluster_id: String,
    pub avg_similarity: f32,
    /// `"visual_vector" | "phash" | "hybrid"`
    pub signal: String,
    pub recommended_asset_id: String,
    pub items: Vec<CullingItem>,
}

/// 全库/选区近似废片扫描报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CullingScanReport {
    pub total_scanned_assets: usize,
    pub visual_indexed_count: usize,
    pub cluster_count: usize,
    pub redundant_count: usize,
    pub similarity_threshold: f32,
    pub max_hamming: u32,
    pub clusters: Vec<CullingCluster>,
}

/// 安全处置动作执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CullingActionResult {
    pub action: String,
    pub stack_id: Option<String>,
    pub cover_asset_id: Option<String>,
    pub affected_count: usize,
    pub batch_id: Option<String>,
    pub summary: String,
}

struct AssetRowMeta {
    id: String,
    file_name: String,
    ext: String,
    file_hash: String,
    file_size: i64,
    width: i64,
    height: i64,
    rating: i64,
    phash: Option<i64>,
    sharpness_score: Option<f64>,
    stack_id: Option<String>,
    abs_path: PathBuf,
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect(), rank: vec![0; n] }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let p = self.parent[x];
            self.parent[x] = self.parent[p];
            x = p;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] += 1;
        }
    }
}

/// 扫描近似废片簇，并按本地拉普拉斯清晰度与分辨率推荐最佳保留素材。
pub fn scan_near_duplicate_clusters(
    conn: &Connection,
    cache_root: &Path,
    opts: &CullingScanOptions,
) -> MiaoResult<CullingScanReport> {
    let sim_threshold = opts.similarity_threshold.clamp(0.75, 0.995);
    let max_hamming = opts.max_hamming.min(20);
    let max_clusters = opts.max_clusters.clamp(1, 300);

    // 1. 加载候选未入回收站、在线的图像素材元信息及缓存的 sharpness_score
    // 若用户显式指定了 scope_asset_ids，必须将范围下推到 SQL 查询，绝不能先全库 LIMIT 6000 丢弃选中的旧图
    let mut assets: Vec<AssetRowMeta> = Vec::new();
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<AssetRowMeta> {
        let rp: String = r.get(11)?;
        let rel: String = r.get(12)?;
        Ok(AssetRowMeta {
            id: r.get(0)?,
            file_name: r.get(1)?,
            ext: r.get(2)?,
            file_hash: r.get(3)?,
            file_size: r.get(4)?,
            width: r.get(5)?,
            height: r.get(6)?,
            rating: r.get(7)?,
            phash: r.get(8)?,
            sharpness_score: r.get(9)?,
            stack_id: r.get(10)?,
            abs_path: join_root_rel(&rp, &rel),
        })
    };

    if opts.scope_asset_ids.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                    a.natural_width, a.natural_height, a.rating, a.phash,
                    m.sharpness_score, si.stack_id, r.root_path, a.rel_path
             FROM assets a
             JOIN library_roots r ON r.id = a.root_id
             LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
             LEFT JOIN asset_stack_items si ON si.asset_id = a.id
             WHERE a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
             ORDER BY a.imported_at DESC
             LIMIT 6000",
        )?;
        for r in stmt.query_map([], map_row)? {
            assets.push(r?);
        }
    } else {
        let mut seen = HashSet::with_capacity(opts.scope_asset_ids.len());
        let unique_ids: Vec<&String> = opts
            .scope_asset_ids
            .iter()
            .filter(|id| !id.trim().is_empty() && seen.insert((*id).as_str()))
            .collect();
        for chunk in unique_ids.chunks(crate::db::util::SQL_IN_CHUNK) {
            let ph = crate::db::util::in_placeholders(1, chunk.len());
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| *id as &dyn rusqlite::ToSql).collect();
            let mut stmt = conn.prepare(&format!(
                "SELECT a.id, a.file_name, a.ext, a.file_hash, a.file_size,
                        a.natural_width, a.natural_height, a.rating, a.phash,
                        m.sharpness_score, si.stack_id, r.root_path, a.rel_path
                 FROM assets a
                 JOIN library_roots r ON r.id = a.root_id
                 LEFT JOIN asset_ai_metadata m ON m.asset_id = a.id
                 LEFT JOIN asset_stack_items si ON si.asset_id = a.id
                 WHERE a.id IN ({ph}) AND a.is_trashed = 0 AND a.is_offline = 0 AND r.is_offline = 0
                 ORDER BY a.imported_at DESC"
            ))?;
            for r in stmt.query_map(binds.as_slice(), map_row)? {
                assets.push(r?);
            }
        }
    }

    let n = assets.len();
    if n < 2 {
        return Ok(CullingScanReport {
            total_scanned_assets: n,
            visual_indexed_count: 0,
            cluster_count: 0,
            redundant_count: 0,
            similarity_threshold: sim_threshold,
            max_hamming,
            clusters: Vec::new(),
        });
    }

    let id_to_idx: HashMap<&str, usize> =
        assets.iter().enumerate().map(|(i, a)| (a.id.as_str(), i)).collect();

    let mut uf = UnionFind::new(n);
    // 记录边信号：(a_idx, b_idx, sim_score, is_vector)
    let mut edges: Vec<(usize, usize, f32, bool)> = Vec::new();

    // 2. 视觉向量轨聚类（利用缓存的 f16 VectorIndex）
    let vec_index = load_for_conn(conn)?;
    let mut visual_indexed_count = 0usize;
    if let Some(slab) = vec_index.largest_slab(EmbeddingTrack::Visual) {
        let dim = slab.dimensions;
        if dim > 0 && slab.len() >= 2 {
            // 仅映射存在于当前候选集中的向量条目
            let mut active_slab: Vec<(usize, usize)> = Vec::with_capacity(slab.len().min(n));
            for (si, aid) in slab.asset_ids.iter().enumerate() {
                if let Some(&aidx) = id_to_idx.get(aid.as_str()) {
                    active_slab.push((aidx, si));
                }
            }
            visual_indexed_count = active_slab.len();

            if active_slab.len() >= 2 {
                // 使用 Rayon 并行两两比较（单对点积为 8-wide f16，2000 张仅需 ~10ms）
                let vec_edges: Vec<(usize, usize, f32)> = (0..active_slab.len())
                    .into_par_iter()
                    .flat_map_iter(|i| {
                        let (aidx_i, si_i) = active_slab[i];
                        let vi = &slab.data_f16[si_i * dim..(si_i + 1) * dim];
                        let ph_i = assets[aidx_i].phash;
                        let mut local = Vec::new();
                        for &(aidx_j, si_j) in &active_slab[(i + 1)..] {
                            // 若两图均有 phash 且汉明距离极端悬殊（> 28），跳过以加速大规模扫描
                            if let (Some(p1), Some(p2)) = (ph_i, assets[aidx_j].phash) {
                                if ((p1 as u64) ^ (p2 as u64)).count_ones() > 28 {
                                    continue;
                                }
                            }
                            let vj = &slab.data_f16[si_j * dim..(si_j + 1) * dim];
                            let sim = dot_f16_bits(vi, vj);
                            if sim >= sim_threshold {
                                local.push((aidx_i, aidx_j, sim.min(1.0)));
                            }
                        }
                        local
                    })
                    .collect();

                for (a, b, sim) in vec_edges {
                    uf.union(a, b);
                    edges.push((a, b, sim, true));
                }
            }
        }
    }

    // 3. pHash 64-bit 汉明距离聚类（max_hamming <= 7 且规模 >= 256 走 4-band 16-bit 精确 MIH，其余走 Rayon 并行 POPCNT）
    if opts.include_phash_fallback {
        let hashed_indices: Vec<(usize, u64)> = assets
            .iter()
            .enumerate()
            .filter_map(|(i, a)| a.phash.map(|h| (i, h as u64)))
            .collect();
        if hashed_indices.len() >= 2 {
            let phash_edges: Vec<(usize, usize, f32)> =
                if max_hamming <= 7 && hashed_indices.len() >= 256 {
                    // 鸽巢原理：64 位拆 4×16-bit 桶，汉明距离 <= 7 时必有至少 1 个桶内差 <= floor(7/4) = 1 bit
                    let mut bands: [HashMap<u16, Vec<usize>>; 4] = Default::default();
                    for (pos, &(_, h)) in hashed_indices.iter().enumerate() {
                        for (b, band) in bands.iter_mut().enumerate() {
                            let key = ((h >> (b * 16)) & 0xFFFF) as u16;
                            band.entry(key).or_default().push(pos);
                        }
                    }
                    let allow_1bit = max_hamming >= 4;
                    (0..hashed_indices.len())
                        .into_par_iter()
                        .flat_map_iter(|i| {
                            let (aidx_i, h_i) = hashed_indices[i];
                            let mut seen_j = HashSet::new();
                            let mut local = Vec::new();
                            let mut check_bucket = |bucket: &[usize]| {
                                for &j in bucket {
                                    if j <= i || !seen_j.insert(j) {
                                        continue;
                                    }
                                    let (aidx_j, h_j) = hashed_indices[j];
                                    let dist = (h_i ^ h_j).count_ones();
                                    if dist <= max_hamming {
                                        let sim = 1.0 - (dist as f32 / 64.0);
                                        local.push((aidx_i, aidx_j, sim));
                                    }
                                }
                            };
                            for (b, band) in bands.iter().enumerate() {
                                let base = ((h_i >> (b * 16)) & 0xFFFF) as u16;
                                if let Some(bucket) = band.get(&base) {
                                    check_bucket(bucket);
                                }
                                if allow_1bit {
                                    for bit in 0..16u16 {
                                        if let Some(bucket) = band.get(&(base ^ (1u16 << bit))) {
                                            check_bucket(bucket);
                                        }
                                    }
                                }
                            }
                            local
                        })
                        .collect()
                } else {
                    (0..hashed_indices.len())
                        .into_par_iter()
                        .flat_map_iter(|i| {
                            let (aidx_i, h_i) = hashed_indices[i];
                            let mut local = Vec::new();
                            for &(aidx_j, h_j) in &hashed_indices[(i + 1)..] {
                                let dist = (h_i ^ h_j).count_ones();
                                if dist <= max_hamming {
                                    let sim = 1.0 - (dist as f32 / 64.0);
                                    local.push((aidx_i, aidx_j, sim));
                                }
                            }
                            local
                        })
                        .collect()
                };

            for (a, b, sim) in phash_edges {
                uf.union(a, b);
                edges.push((a, b, sim, false));
            }
        }
    }

    // 4. 聚合连通分量 -> 过滤出 >= 2 张的候选簇
    let mut comp_members: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        comp_members.entry(uf.find(i)).or_default().push(i);
    }

    let mut comp_sim_acc: HashMap<usize, (f32, usize, bool, bool)> = HashMap::new();
    for (a, _b, sim, is_vec) in &edges {
        let root = uf.find(*a);
        let entry = comp_sim_acc.entry(root).or_insert((0.0, 0, false, false));
        entry.0 += *sim;
        entry.1 += 1;
        if *is_vec {
            entry.2 = true;
        } else {
            entry.3 = true;
        }
    }

    let mut candidate_roots: Vec<(usize, Vec<usize>, f32, String)> = comp_members
        .into_iter()
        .filter(|(_, members)| members.len() >= 2)
        .map(|(root, members)| {
            let (sim_sum, sim_cnt, has_vec, has_ph) =
                comp_sim_acc.get(&root).copied().unwrap_or((sim_threshold, 1, false, true));
            let avg_sim = if sim_cnt > 0 { sim_sum / sim_cnt as f32 } else { sim_threshold };
            let signal = match (has_vec, has_ph) {
                (true, true) => "hybrid".to_string(),
                (true, false) => "visual_vector".to_string(),
                _ => "phash".to_string(),
            };
            (root, members, avg_sim, signal)
        })
        .collect();

    candidate_roots.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| b.2.total_cmp(&a.2))
    });
    candidate_roots.truncate(max_clusters);

    if candidate_roots.is_empty() {
        return Ok(CullingScanReport {
            total_scanned_assets: n,
            visual_indexed_count,
            cluster_count: 0,
            redundant_count: 0,
            similarity_threshold: sim_threshold,
            max_hamming,
            clusters: Vec::new(),
        });
    }

    // 5. 对入簇素材中尚无缓存 sharpness_score 的项执行 Rayon 并行本地拉普拉斯清晰度评分
    let mut need_score_indices: Vec<usize> = Vec::new();
    for (_, members, _, _) in &candidate_roots {
        for &idx in members {
            if assets[idx].sharpness_score.is_none() {
                need_score_indices.push(idx);
            }
        }
    }
    need_score_indices.sort_unstable();
    need_score_indices.dedup();

    let cache = CacheStore::new(cache_root);
    let freshly_scored: Vec<(usize, f64)> = need_score_indices
        .into_par_iter()
        .filter_map(|idx| {
            let a = &assets[idx];
            let img = decode_for_hash(&cache, &a.file_hash, &a.abs_path)?;
            let rep = compute_sharpness(&img);
            Some((idx, rep.score))
        })
        .collect();

    for (idx, sc) in &freshly_scored {
        assets[*idx].sharpness_score = Some(*sc);
    }

    // 将新算出的 sharpness_score 包裹在单事务 SAVEPOINT 中批量回写，消除逐条 autocommit fsync 阻塞
    if !freshly_scored.is_empty() {
        let now = now_ms();
        let sp_ok = conn.execute_batch("SAVEPOINT culling_sharpness_batch").is_ok();
        let mut ok_all = true;
        if let Ok(mut stmt) = conn.prepare_cached(
            "INSERT INTO asset_ai_metadata (asset_id, sharpness_score, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(asset_id) DO UPDATE SET sharpness_score = excluded.sharpness_score, updated_at = excluded.updated_at",
        ) {
            for (idx, sc) in &freshly_scored {
                let aid = &assets[*idx].id;
                if stmt.execute(params![aid, sc, now]).is_err() {
                    ok_all = false;
                    break;
                }
            }
        } else {
            ok_all = false;
        }
        if sp_ok {
            let _ = conn.execute_batch(if ok_all {
                "RELEASE SAVEPOINT culling_sharpness_batch"
            } else {
                "ROLLBACK TO SAVEPOINT culling_sharpness_batch; RELEASE SAVEPOINT culling_sharpness_batch"
            });
        }
    }

    // 6. 对每个簇按「清晰度 + 分辨率 + 人工星标」综合排名并标出推荐保留图
    let mut clusters = Vec::with_capacity(candidate_roots.len());
    let mut redundant_count = 0usize;

    for (c_idx, (_root, members, avg_sim, signal)) in candidate_roots.into_iter().enumerate() {
        let max_pixels = members
            .iter()
            .map(|&i| (assets[i].width.max(1) as f64) * (assets[i].height.max(1) as f64))
            .fold(1.0f64, f64::max);

        let mut items: Vec<CullingItem> = members
            .iter()
            .map(|&i| {
                let a = &assets[i];
                let sharp = a.sharpness_score.unwrap_or(0.0);
                let pixels = (a.width.max(1) as f64) * (a.height.max(1) as f64);
                let res_ratio = (pixels / max_pixels).clamp(0.0, 1.0);
                let rating_bonus = (a.rating.clamp(0, 5) as f64) * 3.0;
                // 综合选优分：70% 清晰度 + 20% 相对分辨率 + 最多 15 分人工星标偏好
                let rank_score = sharp * 0.70 + res_ratio * 20.0 + rating_bonus;
                CullingItem {
                    asset_id: a.id.clone(),
                    file_name: a.file_name.clone(),
                    ext: a.ext.clone(),
                    width: a.width,
                    height: a.height,
                    file_size: a.file_size,
                    rating: a.rating,
                    sharpness_score: (sharp * 10.0).round() / 10.0,
                    quality_rank_score: (rank_score * 10.0).round() / 10.0,
                    recommended_keep: false,
                    stack_id: a.stack_id.clone(),
                    thumb_url: format!("image://miaopic-thumb/asset/{}", a.id),
                }
            })
            .collect();

        items.sort_by(|a, b| {
            b.quality_rank_score
                .total_cmp(&a.quality_rank_score)
                .then_with(|| b.sharpness_score.total_cmp(&a.sharpness_score))
                .then_with(|| (b.width * b.height).cmp(&(a.width * a.height)))
                .then_with(|| a.asset_id.cmp(&b.asset_id))
        });

        let recommended_asset_id = items
            .first()
            .map(|it| it.asset_id.clone())
            .unwrap_or_default();
        if let Some(first) = items.first_mut() {
            first.recommended_keep = true;
        }
        redundant_count += items.len().saturating_sub(1);

        clusters.push(CullingCluster {
            cluster_id: format!("cull_{}", c_idx + 1),
            avg_similarity: (avg_sim * 1000.0).round() / 1000.0,
            signal,
            recommended_asset_id,
            items,
        });
    }

    Ok(CullingScanReport {
        total_scanned_assets: n,
        visual_indexed_count,
        cluster_count: clusters.len(),
        redundant_count,
        similarity_threshold: sim_threshold,
        max_hamming,
        clusters,
    })
}

/// 安全处置 A：将推荐主图设为 Stack 封面并收拢同簇其余变体（绝不删除磁盘原文件）。
pub fn apply_cluster_stack_cover(
    conn: &Connection,
    asset_ids: &[String],
    cover_asset_id: &str,
    title: &str,
    source: ActionSource,
    client_name: &str,
) -> MiaoResult<CullingActionResult> {
    if asset_ids.len() < 2 {
        return Err(MiaoError::InvalidArgs("收拢为素材叠至少需要 2 项素材".into()));
    }
    let stack_title = if title.trim().is_empty() {
        "选优抽卡叠"
    } else {
        title.trim()
    };
    let info = stacks::create_stack(
        conn,
        StackKind::Batch,
        stack_title,
        asset_ids,
        Some(cover_asset_id),
    )?;
    let batch_id = ai_audit::record_batch(
        conn,
        source,
        client_name,
        &format!("选优收拢 {} 项素材为叠（封面 {}）", asset_ids.len(), cover_asset_id),
        asset_ids.len(),
        &[NewActionOp {
            op_type: "stack_create".into(),
            target_id: info.id.clone(),
            before_json: json!({ "existed": false }),
            after_json: json!({
                "stackId": info.id,
                "coverAssetId": cover_asset_id,
                "assetIds": asset_ids,
            }),
        }],
    )?;

    Ok(CullingActionResult {
        action: "stack_cover".into(),
        stack_id: Some(info.id),
        cover_asset_id: Some(cover_asset_id.to_string()),
        affected_count: asset_ids.len(),
        batch_id: Some(batch_id),
        summary: format!("已设精选封面并收拢 {} 项变体进素材叠", asset_ids.len()),
    })
}

/// 安全处置 B：将次选变体打上 `AI-待清理` 标签（可选同时移入待清理文件夹），并记录可撤销审计批次（绝不删除磁盘原文件）。
pub fn apply_cluster_tag_cleanup(
    conn: &mut Connection,
    non_keeper_ids: &[String],
    tag_name: Option<&str>,
    target_folder_id: Option<&str>,
    source: ActionSource,
    client_name: &str,
) -> MiaoResult<CullingActionResult> {
    if non_keeper_ids.is_empty() {
        return Err(MiaoError::InvalidArgs("待标记的次选素材列表不能为空".into()));
    }
    let cleanup_tag = tag_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("AI-待清理");
    // 明确由用户点击「打标待清理」触发，确保该治理标签存在于 tags 表
    tags::find_or_create(conn, cleanup_tag)?;

    let mut ops = Vec::new();
    let mut updated = 0usize;
    for aid in non_keeper_ids {
        let Some(before) = asset_detail::asset_detail(conn, aid)? else {
            continue;
        };
        let before_snap = json!({
            "rating": before.rating,
            "note": before.note,
            "sourceUrl": before.source_url,
            "tags": before.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
        });
        let patch = AssetMetaPatch {
            add_tags: vec![cleanup_tag.to_string()],
            ..Default::default()
        };
        updated += asset_detail::update_meta(conn, std::slice::from_ref(aid), &patch)?;
        let after = asset_detail::asset_detail(conn, aid)?;
        let after_snap = after
            .as_ref()
            .map(|a| {
                json!({
                    "rating": a.rating,
                    "note": a.note,
                    "sourceUrl": a.source_url,
                    "tags": a.tags.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                })
            })
            .unwrap_or(Value::Null);
        ops.push(NewActionOp {
            op_type: "asset_meta_patch".into(),
            target_id: aid.clone(),
            before_json: before_snap,
            after_json: after_snap,
        });

        if let Some(fid) = target_folder_id.map(str::trim).filter(|s| !s.is_empty()) {
            let prev_folders = folders::folders_of_asset(conn, aid)?;
            asset_ops::assign_folders(conn, std::slice::from_ref(aid), &[fid.to_string()], AssignMode::Add)?;
            ops.push(NewActionOp {
                op_type: "asset_folder_assign".into(),
                target_id: aid.clone(),
                before_json: json!({ "folderIds": prev_folders }),
                after_json: json!({ "mode": "add", "folderIds": [fid] }),
            });
        }
    }

    let summary = format!("将 {} 项次选素材标记为「{}」", updated, cleanup_tag);
    let batch_id = if ops.is_empty() {
        None
    } else {
        Some(ai_audit::record_batch(
            conn,
            source,
            client_name,
            &summary,
            updated,
            &ops,
        )?)
    };

    Ok(CullingActionResult {
        action: "tag_cleanup".into(),
        stack_id: None,
        cover_asset_id: None,
        affected_count: updated,
        batch_id,
        summary,
    })
}
