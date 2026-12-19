//! 按库缓存的紧凑内存 `f16` 多轨向量索引（仿 `color/index.rs`：平坦 Slab + 8-wide 展开点积 + `rayon` 并行 + 三重版本失效校验）。
//!
//! 768 维 `f16` 向量单图仅占 1.5 KiB，10 万图约 150 MiB，毫秒级完成全库 KNN 检索且零 C 扩展依赖。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use half::f16;
use parking_lot::Mutex;
use rayon::prelude::*;
use rusqlite::Connection;

use crate::db::embeddings::{
    l2_normalize, unpack_blob_to_f16_bits, EmbeddingQuant, EmbeddingTrack, SemanticHit,
};
use crate::db::indexed_fs::normalize_path_key;
use crate::error::MiaoResult;

const MAX_CACHED_LIBRARIES: usize = 4;
const RAYON_PARALLEL_THRESHOLD: usize = 4_096;

/// 同一 `(track, model_key)` 的平坦 `f16` 连续向量块。
#[derive(Debug)]
pub struct VectorSlab {
    pub track: EmbeddingTrack,
    pub model_key: String,
    pub dimensions: usize,
    pub asset_rowids: Vec<i64>,
    pub asset_ids: Vec<String>,
    /// 连续平坦 IEEE 754 `f16` bits（长度 = `asset_ids.len() * dimensions`）。
    pub data_f16: Vec<u16>,
}

impl VectorSlab {
    pub fn len(&self) -> usize {
        self.asset_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.asset_ids.is_empty()
    }

    /// 内存余弦相似度 KNN（支持候选集过滤与排除自身）。
    pub fn search(
        &self,
        q_norm: &[f32],
        candidate_ids: Option<&HashSet<String>>,
        exclude_asset_id: Option<&str>,
        top_k: usize,
    ) -> Vec<SemanticHit> {
        if self.dimensions == 0 || q_norm.len() != self.dimensions || self.is_empty() {
            return Vec::new();
        }
        let dim = self.dimensions;
        let eval = |i: usize| -> Option<SemanticHit> {
            let aid = &self.asset_ids[i];
            if exclude_asset_id == Some(aid.as_str()) {
                return None;
            }
            if let Some(allowed) = candidate_ids {
                if !allowed.contains(aid) {
                    return None;
                }
            }
            let start = i * dim;
            let slice = &self.data_f16[start..start + dim];
            let score = dot_f32_f16_bits(q_norm, slice);
            score.is_finite().then(|| SemanticHit {
                asset_id: aid.clone(),
                score,
            })
        };

        let mut scored: Vec<SemanticHit> = if self.len() >= RAYON_PARALLEL_THRESHOLD {
            (0..self.len()).into_par_iter().filter_map(eval).collect()
        } else {
            (0..self.len()).filter_map(eval).collect()
        };

        scored.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.asset_id.cmp(&b.asset_id))
        });
        scored.truncate(top_k);
        scored
    }
}

/// 8-wide 循环展开的 `f32 · f16` 点积（便于 LLVM 在 x86_64/AVX2 下自动向量化）。
#[inline]
pub fn dot_f32_f16_bits(q: &[f32], v_bits: &[u16]) -> f32 {
    let n = q.len().min(v_bits.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut s4 = 0.0f32;
    let mut s5 = 0.0f32;
    let mut s6 = 0.0f32;
    let mut s7 = 0.0f32;

    let mut i = 0;
    let unroll_end = n & !7;
    while i < unroll_end {
        s0 += q[i] * f16::from_bits(v_bits[i]).to_f32();
        s1 += q[i + 1] * f16::from_bits(v_bits[i + 1]).to_f32();
        s2 += q[i + 2] * f16::from_bits(v_bits[i + 2]).to_f32();
        s3 += q[i + 3] * f16::from_bits(v_bits[i + 3]).to_f32();
        s4 += q[i + 4] * f16::from_bits(v_bits[i + 4]).to_f32();
        s5 += q[i + 5] * f16::from_bits(v_bits[i + 5]).to_f32();
        s6 += q[i + 6] * f16::from_bits(v_bits[i + 6]).to_f32();
        s7 += q[i + 7] * f16::from_bits(v_bits[i + 7]).to_f32();
        i += 8;
    }
    let mut tail = 0.0f32;
    while i < n {
        tail += q[i] * f16::from_bits(v_bits[i]).to_f32();
        i += 1;
    }
    ((s0 + s1) + (s2 + s3)) + ((s4 + s5) + (s6 + s7)) + tail
}

/// 8-wide 展开的 `f16 · f16` 点积（用于全库视觉向量两两余弦相似度聚类）。
#[inline]
pub fn dot_f16_bits(a: &[u16], b: &[u16]) -> f32 {
    let n = a.len().min(b.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut s4 = 0.0f32;
    let mut s5 = 0.0f32;
    let mut s6 = 0.0f32;
    let mut s7 = 0.0f32;

    let mut i = 0;
    let unroll_end = n & !7;
    while i < unroll_end {
        s0 += f16::from_bits(a[i]).to_f32() * f16::from_bits(b[i]).to_f32();
        s1 += f16::from_bits(a[i + 1]).to_f32() * f16::from_bits(b[i + 1]).to_f32();
        s2 += f16::from_bits(a[i + 2]).to_f32() * f16::from_bits(b[i + 2]).to_f32();
        s3 += f16::from_bits(a[i + 3]).to_f32() * f16::from_bits(b[i + 3]).to_f32();
        s4 += f16::from_bits(a[i + 4]).to_f32() * f16::from_bits(b[i + 4]).to_f32();
        s5 += f16::from_bits(a[i + 5]).to_f32() * f16::from_bits(b[i + 5]).to_f32();
        s6 += f16::from_bits(a[i + 6]).to_f32() * f16::from_bits(b[i + 6]).to_f32();
        s7 += f16::from_bits(a[i + 7]).to_f32() * f16::from_bits(b[i + 7]).to_f32();
        i += 8;
    }
    let mut tail = 0.0f32;
    while i < n {
        tail += f16::from_bits(a[i]).to_f32() * f16::from_bits(b[i]).to_f32();
        i += 1;
    }
    ((s0 + s1) + (s2 + s3)) + ((s4 + s5) + (s6 + s7)) + tail
}

/// 按库加载的多轨内存向量索引。
#[derive(Debug)]
pub struct VectorIndex {
    slabs: HashMap<(EmbeddingTrack, String), VectorSlab>,
    fingerprint: (i64, i64),
}

impl VectorIndex {
    /// 从 SQLite `asset_embeddings_v2` 加载全库未入回收站素材的多轨向量 Slab。
    pub fn load(conn: &Connection) -> MiaoResult<Self> {
        let fingerprint = read_table_fingerprint(conn)?;
        let mut stmt = conn.prepare_cached(
            "SELECT a.rowid, e.asset_id, e.track, e.model_key, e.dimensions, e.quant, e.vector_blob
             FROM asset_embeddings_v2 e
             JOIN assets a ON a.id = e.asset_id
             WHERE a.is_trashed = 0",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Vec<u8>>(6)?,
            ))
        })?;

        let mut slabs: HashMap<(EmbeddingTrack, String), VectorSlab> = HashMap::new();
        for row in rows {
            let (rowid, asset_id, track_s, model_key, dims_i64, quant_s, blob) = row?;
            let Ok(track) = EmbeddingTrack::parse(&track_s) else {
                continue;
            };
            let dims = dims_i64.max(0) as usize;
            if dims == 0 {
                continue;
            }
            let bits = unpack_blob_to_f16_bits(&blob, EmbeddingQuant::parse(&quant_s));
            if bits.len() != dims {
                continue;
            }
            let entry = slabs
                .entry((track, model_key.clone()))
                .or_insert_with(|| VectorSlab {
                    track,
                    model_key,
                    dimensions: dims,
                    asset_rowids: Vec::new(),
                    asset_ids: Vec::new(),
                    data_f16: Vec::new(),
                });
            if entry.dimensions != dims {
                continue;
            }
            entry.asset_rowids.push(rowid);
            entry.asset_ids.push(asset_id);
            entry.data_f16.extend_from_slice(&bits);
        }

        Ok(Self { slabs, fingerprint })
    }

    pub fn slab(&self, track: EmbeddingTrack, model_key: &str) -> Option<&VectorSlab> {
        self.slabs.get(&(track, model_key.to_string()))
    }

    /// 返回指定轨道样本量最大的 `VectorSlab`（供聚类与废片选优零拷贝读取）。
    pub fn largest_slab(&self, track: EmbeddingTrack) -> Option<&VectorSlab> {
        self.slabs
            .iter()
            .filter(|((t, _), _)| *t == track)
            .max_by_key(|(_, s)| s.len())
            .map(|(_, s)| s)
    }

    pub fn total_vectors(&self) -> usize {
        self.slabs.values().map(VectorSlab::len).sum()
    }

    /// 在指定轨道执行内存 KNN 检索（若 `model_key` 为 `None`，自动选择维度匹配且样本最多的 Slab）。
    pub fn search(
        &self,
        track: EmbeddingTrack,
        query_vec: &[f32],
        model_key: Option<&str>,
        candidate_ids: Option<&HashSet<String>>,
        exclude_asset_id: Option<&str>,
        limit: usize,
    ) -> Vec<SemanticHit> {
        if query_vec.is_empty() {
            return Vec::new();
        }
        let q_norm = l2_normalize(query_vec);
        let top_k = limit.clamp(1, 500);

        if let Some(mk) = model_key.map(str::trim).filter(|s| !s.is_empty()) {
            return self
                .slabs
                .get(&(track, mk.to_string()))
                .map(|s| s.search(&q_norm, candidate_ids, exclude_asset_id, top_k))
                .unwrap_or_default();
        }

        // 未指定 model_key 时：挑选同轨、维度匹配且覆盖率最大的 Slab
        let best_slab = self
            .slabs
            .iter()
            .filter(|((t, _), s)| *t == track && s.dimensions == q_norm.len())
            .max_by_key(|(_, s)| s.len())
            .map(|(_, s)| s);

        best_slab
            .map(|s| s.search(&q_norm, candidate_ids, exclude_asset_id, top_k))
            .unwrap_or_default()
    }
}

/// 多路加权 RRF（Reciprocal Rank Fusion）排序融合（跨 `visual` + `text` + `FTS5/Omni-Bar`）。
pub fn fuse_rrf(
    ranked_lists: &[(&[String], f64)],
    k: f64,
    limit: usize,
) -> Vec<(String, f64)> {
    let k_safe = if k.is_finite() && k > 0.0 { k } else { 60.0 };
    let mut scores: HashMap<String, f64> = HashMap::new();
    for &(list, weight) in ranked_lists {
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        for (rank, id) in list.iter().enumerate() {
            *scores.entry(id.clone()).or_default() += weight / (k_safe + (rank as f64) + 1.0);
        }
    }
    let mut out: Vec<(String, f64)> = scores.into_iter().collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    out
}

struct CachedLibraryVectors {
    index: Arc<VectorIndex>,
    loaded_gen: u64,
    last_used_tick: u64,
    seen_conns: HashMap<usize, (i64, u64)>,
}

#[derive(Default)]
struct VectorCacheState {
    entries: HashMap<String, CachedLibraryVectors>,
    gens: HashMap<String, u64>,
    tick: u64,
}

fn cache_store() -> &'static Mutex<VectorCacheState> {
    static STORE: OnceLock<Mutex<VectorCacheState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(VectorCacheState::default()))
}

static GLOBAL_GEN: AtomicU64 = AtomicU64::new(1);

fn db_file_key(conn: &Connection) -> Option<String> {
    let trimmed = conn.path()?.trim();
    (!trimmed.is_empty() && trimmed != ":memory:").then(|| normalize_path_key(Path::new(trimmed)))
}

fn conn_state_token(conn: &Connection) -> (usize, i64, u64) {
    let ptr = (conn as *const Connection) as usize;
    let data_ver = conn
        .prepare_cached("PRAGMA data_version")
        .ok()
        .and_then(|mut s| s.query_row([], |r| r.get(0)).ok())
        .unwrap_or(0);
    (ptr, data_ver, conn.total_changes())
}

fn read_table_fingerprint(conn: &Connection) -> MiaoResult<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(updated_at), 0), COUNT(*) FROM asset_embeddings_v2",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn invalidate_key(key: String) {
    let next = GLOBAL_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let mut state = cache_store().lock();
    state.gens.insert(key.clone(), next);
    state.entries.remove(&key);
}

/// 通知指定库的内存向量索引已过期。
pub fn invalidate(db_path: &Path) {
    invalidate_key(normalize_path_key(db_path));
}

/// 通知指定连接所属库的内存向量索引已过期。
pub fn invalidate_conn(conn: &Connection) {
    if let Some(key) = db_file_key(conn) {
        invalidate_key(key);
    }
}

/// 切库或关闭库时主动驱逐并释放该库的内存向量索引。
pub fn evict(db_path: &Path) {
    let key = normalize_path_key(db_path);
    let mut state = cache_store().lock();
    state.entries.remove(&key);
    state.gens.remove(&key);
}

/// 关闭连接前注销指针，避免新连接地址复用导致 `seen_conns` ABA。
pub fn forget_conn(conn: &Connection) {
    let ptr = (conn as *const Connection) as usize;
    let mut state = cache_store().lock();
    for entry in state.entries.values_mut() {
        entry.seen_conns.remove(&ptr);
    }
}

/// 清空全部缓存的向量索引。
pub fn evict_all() {
    let mut state = cache_store().lock();
    state.entries.clear();
    state.gens.clear();
}

/// 按需懒加载并缓存指定数据库连接对应的内存 `VectorIndex`。
pub fn load_for_conn(conn: &Connection) -> MiaoResult<Arc<VectorIndex>> {
    let Some(key) = db_file_key(conn) else {
        return Ok(Arc::new(VectorIndex::load(conn)?));
    };

    let (conn_ptr, data_ver, total_changes) = conn_state_token(conn);

    let (gen_before, fp_candidate) = {
        let mut guard = cache_store().lock();
        let state = &mut *guard;
        let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
        if let Some(entry) = state.entries.get_mut(&key).filter(|e| e.loaded_gen == cur_gen) {
            match entry.seen_conns.get(&conn_ptr) {
                Some(&prev) if prev == (data_ver, total_changes) => {
                    state.tick += 1;
                    entry.last_used_tick = state.tick;
                    return Ok(Arc::clone(&entry.index));
                }
                None => (cur_gen, Some((Arc::clone(&entry.index), entry.index.fingerprint))),
                Some(_) => (cur_gen, None),
            }
        } else {
            (cur_gen, None)
        }
    };

    if let Some((cached_idx, cached_fp)) = fp_candidate {
        if read_table_fingerprint(conn)? == cached_fp {
            let mut guard = cache_store().lock();
            let state = &mut *guard;
            let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
            if cur_gen == gen_before {
                if let Some(e) = state.entries.get_mut(&key).filter(|e| e.loaded_gen == cur_gen) {
                    state.tick += 1;
                    e.last_used_tick = state.tick;
                    e.seen_conns.insert(conn_ptr, (data_ver, total_changes));
                    return Ok(Arc::clone(&e.index));
                }
                return Ok(cached_idx);
            }
        }
    }

    let load_gen = cache_store().lock().gens.get(&key).copied().unwrap_or(0);
    let fresh = Arc::new(VectorIndex::load(conn)?);
    let (conn_ptr2, data_ver2, total_changes2) = conn_state_token(conn);

    let mut state = cache_store().lock();
    let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
    if cur_gen == load_gen {
        state.tick += 1;
        let now_tick = state.tick;
        state.entries.insert(
            key.clone(),
            CachedLibraryVectors {
                index: Arc::clone(&fresh),
                loaded_gen: cur_gen,
                last_used_tick: now_tick,
                seen_conns: HashMap::from([(conn_ptr2, (data_ver2, total_changes2))]),
            },
        );
    }

    while state.entries.len() > MAX_CACHED_LIBRARIES {
        let Some(old_k) = state
            .entries
            .iter()
            .filter(|(k, _)| *k != &key)
            .min_by_key(|(_, v)| v.last_used_tick)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        state.entries.remove(&old_k);
    }

    Ok(fresh)
}

/// 便捷入口：按需加载库内存 `VectorIndex` 并执行指定轨道的余弦相似度 KNN 检索。
pub fn search_conn(
    conn: &Connection,
    track: EmbeddingTrack,
    query_vec: &[f32],
    model_key: Option<&str>,
    candidate_ids: Option<&HashSet<String>>,
    exclude_asset_id: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<SemanticHit>> {
    let idx = load_for_conn(conn)?;
    Ok(idx.search(track, query_vec, model_key, candidate_ids, exclude_asset_id, limit))
}

#[cfg(test)]
#[path = "vector_tests.rs"]
mod tests;
