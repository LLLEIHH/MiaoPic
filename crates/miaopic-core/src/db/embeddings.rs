//! 多轨语义与视觉向量存储（Schema v13：`asset_embeddings_v2`，支持 `visual`/`text` 双轨与 `f16`/`f32` 量化）。
//!
//! - 所有向量在落盘前执行 L2 归一化；
//! - `visual` 轨默认以 IEEE 754 `f16` 半精度落盘（768 维仅 1.5KB/图，节省 50% 磁盘与内存）；
//! - 保留旧版单轨 `text` API（`upsert_embedding` / `get_embedding` / `embedding_stats` / `search_knn_cosine`）完全向后兼容，
//!   底层统一读写 `asset_embeddings_v2` 并实时触发 [`crate::vector::index`] 内存缓存失效。

use std::collections::HashSet;

use half::f16;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 向量轨道类型（`visual` 图像多模态向量 / `text` 文本语义向量）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbeddingTrack {
    Visual,
    Text,
}

impl EmbeddingTrack {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Visual => "visual",
            Self::Text => "text",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "visual" | "image" | "img" => Ok(Self::Visual),
            "text" | "semantic" => Ok(Self::Text),
            other => Err(MiaoError::InvalidArgs(format!("未知向量轨道类型: {other}"))),
        }
    }
}

/// 向量存储量化格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbeddingQuant {
    F16,
    F32,
}

impl EmbeddingQuant {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::F32 => "f32",
        }
    }

    pub fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("f32") {
            Self::F32
        } else {
            Self::F16
        }
    }
}

/// 单轨语义/视觉索引覆盖率统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexStats {
    pub total_assets: usize,
    pub indexed_assets: usize,
    pub active_model_key: String,
    pub dimensions: usize,
}

/// 双轨向量索引综合统计（视觉轨 + 文本轨）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTrackIndexStats {
    pub total_assets: usize,
    pub visual: SemanticIndexStats,
    pub text: SemanticIndexStats,
}

/// 单条相似度命中结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticHit {
    pub asset_id: String,
    pub score: f32,
}

/// 将 `f32` 切片执行 L2 归一化（零向量保持不变）。
pub fn l2_normalize(vec: &[f32]) -> Vec<f32> {
    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    if norm_sq <= 1e-12 || !norm_sq.is_finite() {
        return vec.to_vec();
    }
    let inv = norm_sq.sqrt().recip();
    vec.iter().map(|v| v * inv).collect()
}

pub fn pack_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn unpack_f32_le(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

pub fn pack_f16_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 2);
    for &v in vec {
        out.extend_from_slice(&f16::from_f32(v).to_le_bytes());
    }
    out
}

pub fn unpack_f16_le(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|c| f16::from_le_bytes([c[0], c[1]]).to_f32())
        .collect()
}

/// 将任意量化格式的 BLOB 解码为紧凑 `f16` `u16` 位数组（供内存 SIMD `VectorIndex` 零膨胀加载）。
pub fn unpack_blob_to_f16_bits(bytes: &[u8], quant: EmbeddingQuant) -> Vec<u16> {
    match quant {
        EmbeddingQuant::F16 => bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect(),
        EmbeddingQuant::F32 => bytes
            .chunks_exact(4)
            .map(|c| f16::from_f32(f32::from_le_bytes([c[0], c[1], c[2], c[3]])).to_bits())
            .collect(),
    }
}

pub fn unpack_blob_to_f32(bytes: &[u8], quant: EmbeddingQuant) -> Vec<f32> {
    match quant {
        EmbeddingQuant::F16 => unpack_f16_le(bytes),
        EmbeddingQuant::F32 => unpack_f32_le(bytes),
    }
}

/// 写入或更新单个素材指定轨道的 L2 归一化向量（并失效内存向量索引）。
pub fn upsert_embedding_track(
    conn: &Connection,
    asset_id: &str,
    track: EmbeddingTrack,
    model_key: &str,
    source_hash: &str,
    raw_vector: &[f32],
    quant: EmbeddingQuant,
) -> MiaoResult<()> {
    if raw_vector.is_empty() {
        return Err(MiaoError::InvalidArgs("语义向量维度不能为空".into()));
    }
    let norm = l2_normalize(raw_vector);
    let blob = match quant {
        EmbeddingQuant::F16 => pack_f16_le(&norm),
        EmbeddingQuant::F32 => pack_f32_le(&norm),
    };
    let ts = now_ms();
    conn.execute(
        "INSERT INTO asset_embeddings_v2
            (asset_id, track, model_key, dimensions, quant, source_hash, vector_blob, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(asset_id, track) DO UPDATE SET
            model_key   = excluded.model_key,
            dimensions  = excluded.dimensions,
            quant       = excluded.quant,
            source_hash = excluded.source_hash,
            vector_blob = excluded.vector_blob,
            updated_at  = excluded.updated_at",
        params![
            asset_id,
            track.as_str(),
            model_key,
            norm.len() as i64,
            quant.as_str(),
            source_hash,
            blob,
            ts
        ],
    )?;
    crate::vector::index::invalidate_conn(conn);
    Ok(())
}

/// 向后兼容入口：写入 `text` 轨向量（默认 `f16` 紧凑存储）。
pub fn upsert_embedding(
    conn: &Connection,
    asset_id: &str,
    model_key: &str,
    source_hash: &str,
    raw_vector: &[f32],
) -> MiaoResult<()> {
    upsert_embedding_track(
        conn,
        asset_id,
        EmbeddingTrack::Text,
        model_key,
        source_hash,
        raw_vector,
        EmbeddingQuant::F16,
    )
}

/// 读取单个素材指定轨道的已存储向量。
pub fn get_embedding_track(
    conn: &Connection,
    asset_id: &str,
    track: EmbeddingTrack,
) -> MiaoResult<Option<(String, Vec<f32>)>> {
    let row: Option<(String, String, Vec<u8>)> = conn
        .query_row(
            "SELECT model_key, quant, vector_blob
             FROM asset_embeddings_v2
             WHERE asset_id = ?1 AND track = ?2",
            params![asset_id, track.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.map(|(mk, q, blob)| (mk, unpack_blob_to_f32(&blob, EmbeddingQuant::parse(&q)))))
}

/// 向后兼容入口：读取 `text` 轨（若不存在则回退尝试 `visual` 轨）。
pub fn get_embedding(conn: &Connection, asset_id: &str) -> MiaoResult<Option<(String, Vec<f32>)>> {
    if let Some(hit) = get_embedding_track(conn, asset_id, EmbeddingTrack::Text)? {
        return Ok(Some(hit));
    }
    get_embedding_track(conn, asset_id, EmbeddingTrack::Visual)
}

/// 查询指定轨道的向量索引覆盖率统计。
pub fn embedding_stats_for_track(
    conn: &Connection,
    track: EmbeddingTrack,
    preferred_model: Option<&str>,
) -> MiaoResult<SemanticIndexStats> {
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM assets WHERE is_trashed = 0",
        [],
        |r| r.get(0),
    )?;

    let track_s = track.as_str();
    let (active_model, dims, indexed) = if let Some(mk) =
        preferred_model.map(str::trim).filter(|s| !s.is_empty())
    {
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM asset_embeddings_v2 e
             JOIN assets a ON a.id = e.asset_id
             WHERE a.is_trashed = 0 AND e.track = ?1 AND e.model_key = ?2",
            params![track_s, mk],
            |r| r.get(0),
        )?;
        let d: Option<i64> = conn
            .query_row(
                "SELECT dimensions FROM asset_embeddings_v2
                 WHERE track = ?1 AND model_key = ?2 LIMIT 1",
                params![track_s, mk],
                |r| r.get(0),
            )
            .optional()?;
        (mk.to_string(), d.unwrap_or(0).max(0) as usize, cnt.max(0) as usize)
    } else {
        let top: Option<(String, i64, i64)> = conn
            .query_row(
                "SELECT e.model_key, e.dimensions, COUNT(*) as c
                 FROM asset_embeddings_v2 e
                 JOIN assets a ON a.id = e.asset_id
                 WHERE a.is_trashed = 0 AND e.track = ?1
                 GROUP BY e.model_key, e.dimensions
                 ORDER BY c DESC LIMIT 1",
                params![track_s],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        match top {
            Some((mk, d, c)) => (mk, d.max(0) as usize, c.max(0) as usize),
            None => (String::new(), 0, 0),
        }
    };

    Ok(SemanticIndexStats {
        total_assets: total.max(0) as usize,
        indexed_assets: indexed,
        active_model_key: active_model,
        dimensions: dims,
    })
}

/// 查询双轨（视觉 + 文本）综合向量覆盖率。
pub fn multi_track_stats(
    conn: &Connection,
    preferred_visual_model: Option<&str>,
    preferred_text_model: Option<&str>,
) -> MiaoResult<MultiTrackIndexStats> {
    let visual = embedding_stats_for_track(conn, EmbeddingTrack::Visual, preferred_visual_model)?;
    let text = embedding_stats_for_track(conn, EmbeddingTrack::Text, preferred_text_model)?;
    Ok(MultiTrackIndexStats {
        total_assets: visual.total_assets,
        visual,
        text,
    })
}

/// 向后兼容入口：查询 `text` 轨统计（若 `text` 为空且未指定模型则展示 `visual` 轨）。
pub fn embedding_stats(
    conn: &Connection,
    preferred_model: Option<&str>,
) -> MiaoResult<SemanticIndexStats> {
    let st = embedding_stats_for_track(conn, EmbeddingTrack::Text, preferred_model)?;
    if st.indexed_assets == 0 && preferred_model.is_none() {
        let vst = embedding_stats_for_track(conn, EmbeddingTrack::Visual, None)?;
        if vst.indexed_assets > 0 {
            return Ok(vst);
        }
    }
    Ok(st)
}

/// 查询指定轨道中尚未为 `model_key` 建索引或文件内容已变更的素材 ID（支持断点续跑与切换档位增量隔离）。
/// `limit == 0` 表示不截断、返回全库所有待索引素材。
pub fn list_stale_or_unindexed_assets_for_track(
    conn: &Connection,
    track: EmbeddingTrack,
    model_key: &str,
    limit: usize,
) -> MiaoResult<Vec<String>> {
    if limit == 0 {
        let mut stmt = conn.prepare(
            "SELECT a.id FROM assets a
             JOIN library_roots r ON r.id = a.root_id AND r.is_offline = 0
             LEFT JOIN asset_embeddings_v2 e ON e.asset_id = a.id AND e.track = ?1
             WHERE a.is_trashed = 0 AND a.is_offline = 0
               AND (e.asset_id IS NULL OR e.model_key != ?2 OR e.source_hash != a.file_hash)
             ORDER BY a.imported_at DESC, a.id ASC",
        )?;
        let rows = stmt.query_map(params![track.as_str(), model_key], |r| r.get::<_, String>(0))?;
        return Ok(rows.collect::<Result<Vec<_>, _>>()?);
    }
    let cap = limit.min(1_000_000) as i64;
    let mut stmt = conn.prepare(
        "SELECT a.id FROM assets a
         JOIN library_roots r ON r.id = a.root_id AND r.is_offline = 0
         LEFT JOIN asset_embeddings_v2 e ON e.asset_id = a.id AND e.track = ?1
         WHERE a.is_trashed = 0 AND a.is_offline = 0
           AND (e.asset_id IS NULL OR e.model_key != ?2 OR e.source_hash != a.file_hash)
         ORDER BY a.imported_at DESC, a.id ASC
         LIMIT ?3",
    )?;
    let rows = stmt.query_map(params![track.as_str(), model_key, cap], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 向后兼容入口：查询 `text` 轨待建索引素材。
pub fn list_stale_or_unindexed_assets(
    conn: &Connection,
    model_key: &str,
    limit: usize,
) -> MiaoResult<Vec<String>> {
    list_stale_or_unindexed_assets_for_track(conn, EmbeddingTrack::Text, model_key, limit)
}

/// 指定轨道余弦相似度 KNN 检索（底层自动经由内存 `f16` SIMD [`crate::vector::index`] 加速）。
pub fn search_knn_cosine_track(
    conn: &Connection,
    track: EmbeddingTrack,
    query_vec: &[f32],
    model_key: Option<&str>,
    candidate_ids: Option<&HashSet<String>>,
    exclude_asset_id: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<SemanticHit>> {
    crate::vector::index::search_conn(
        conn,
        track,
        query_vec,
        model_key,
        candidate_ids,
        exclude_asset_id,
        limit,
    )
}

/// 向后兼容入口：`text` 轨 KNN 检索。
pub fn search_knn_cosine(
    conn: &Connection,
    query_vec: &[f32],
    model_key: Option<&str>,
    candidate_ids: Option<&HashSet<String>>,
    exclude_asset_id: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<SemanticHit>> {
    search_knn_cosine_track(
        conn,
        EmbeddingTrack::Text,
        query_vec,
        model_key,
        candidate_ids,
        exclude_asset_id,
        limit,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    #[test]
    fn embeddings_upsert_stats_and_knn_search() {
        let tmp = TempDir::new().unwrap();
        let mut db = Db::open(tmp.path().join("emb.db"), OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        db.conn()
            .execute(
                "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
                 VALUES ('r1', '主库', 'C:/x', 'managed', 0, 1, 1)",
                [],
            )
            .unwrap();
        for (id, h) in [("a1", "h1"), ("a2", "h2"), ("a3", "h3")] {
            db.conn()
                .execute(
                    "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                         natural_width, natural_height, aspect_ratio, rating, note,
                                         source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                     VALUES (?1, 'r1', ?1, ?1, 'png', 100, ?2, 100, 100, 1.0, 0, '', '', 0, 0, 1, 1, 1)",
                    params![id, h],
                )
                .unwrap();
        }

        upsert_embedding(db.conn(), "a1", "m1", "h1", &[1.0, 0.0, 0.0, 0.0]).unwrap();
        upsert_embedding(db.conn(), "a2", "m1", "h2", &[0.8, 0.6, 0.0, 0.0]).unwrap();
        upsert_embedding(db.conn(), "a3", "m1", "h3", &[0.0, 0.0, 1.0, 0.0]).unwrap();

        upsert_embedding_track(
            db.conn(),
            "a1",
            EmbeddingTrack::Visual,
            "local:siglip-base-lite",
            "h1",
            &[0.0, 1.0, 0.0, 0.0],
            EmbeddingQuant::F16,
        )
        .unwrap();

        let st = embedding_stats(db.conn(), Some("m1")).unwrap();
        assert_eq!(st.total_assets, 3);
        assert_eq!(st.indexed_assets, 3);
        assert_eq!(st.dimensions, 4);

        let mt = multi_track_stats(db.conn(), Some("local:siglip-base-lite"), Some("m1")).unwrap();
        assert_eq!(mt.visual.indexed_assets, 1);
        assert_eq!(mt.text.indexed_assets, 3);

        let hits = search_knn_cosine(db.conn(), &[1.0, 0.1, 0.0, 0.0], Some("m1"), None, None, 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].asset_id, "a1");
        assert_eq!(hits[1].asset_id, "a2");
        assert!(hits[0].score > hits[1].score);

        // limit == 0 返回全库待建索引素材，且严格跳过已命中同 model_key + file_hash 的素材
        let stale_all = list_stale_or_unindexed_assets_for_track(
            db.conn(),
            EmbeddingTrack::Visual,
            "local:siglip-base-lite",
            0,
        )
        .unwrap();
        assert_eq!(stale_all.len(), 2);
        assert!(!stale_all.contains(&"a1".to_string()));
        let stale_one = list_stale_or_unindexed_assets_for_track(
            db.conn(),
            EmbeddingTrack::Visual,
            "local:siglip-base-lite",
            1,
        )
        .unwrap();
        assert_eq!(stale_one.len(), 1);
    }
}
