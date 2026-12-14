//! 语义向量存储与纯 Rust 余弦相似度 KNN 检索引擎（Schema v10）。
//!
//! 向量以 L2 归一化后的小端 `f32` 二进制 BLOB 落盘于 `asset_embeddings`，
//! 支持按 `model_key` 与 `source_hash` 增量构建，以及与 Omni-Bar 候选集交集混合检索。

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 语义索引覆盖率统计。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticIndexStats {
    pub total_assets: usize,
    pub indexed_assets: usize,
    pub active_model_key: String,
    pub dimensions: usize,
}

/// 单条语义相似度命中结果。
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

#[inline]
fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// 写入或更新单个素材的 L2 归一化语义向量。
pub fn upsert_embedding(
    conn: &Connection,
    asset_id: &str,
    model_key: &str,
    source_hash: &str,
    raw_vector: &[f32],
) -> MiaoResult<()> {
    if raw_vector.is_empty() {
        return Err(MiaoError::InvalidArgs("语义向量维度不能为空".into()));
    }
    let norm = l2_normalize(raw_vector);
    let blob = pack_f32_le(&norm);
    conn.execute(
        "INSERT INTO asset_embeddings (asset_id, model_key, dimensions, source_hash, vector_blob, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(asset_id) DO UPDATE SET
            model_key   = excluded.model_key,
            dimensions  = excluded.dimensions,
            source_hash = excluded.source_hash,
            vector_blob = excluded.vector_blob,
            updated_at  = excluded.updated_at",
        params![asset_id, model_key, norm.len() as i64, source_hash, blob, now_ms()],
    )?;
    Ok(())
}

/// 读取单个素材的已存储语义向量。
pub fn get_embedding(conn: &Connection, asset_id: &str) -> MiaoResult<Option<(String, Vec<f32>)>> {
    let row: Option<(String, Vec<u8>)> = conn
        .query_row(
            "SELECT model_key, vector_blob FROM asset_embeddings WHERE asset_id = ?1",
            [asset_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.map(|(mk, blob)| (mk, unpack_f32_le(&blob))))
}

/// 查询语义向量索引统计。
pub fn embedding_stats(conn: &Connection, preferred_model: Option<&str>) -> MiaoResult<SemanticIndexStats> {
    let total: i64 = conn.query_row(
        "SELECT COUNT(*) FROM assets WHERE is_trashed = 0",
        [],
        |r| r.get(0),
    )?;

    let (active_model, dims, indexed) = if let Some(mk) =
        preferred_model.map(str::trim).filter(|s| !s.is_empty())
    {
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM asset_embeddings e
             JOIN assets a ON a.id = e.asset_id
             WHERE a.is_trashed = 0 AND e.model_key = ?1",
            [mk],
            |r| r.get(0),
        )?;
        let d: Option<i64> = conn
            .query_row(
                "SELECT dimensions FROM asset_embeddings WHERE model_key = ?1 LIMIT 1",
                [mk],
                |r| r.get(0),
            )
            .optional()?;
        (mk.to_string(), d.unwrap_or(0).max(0) as usize, cnt.max(0) as usize)
    } else {
        let top: Option<(String, i64, i64)> = conn
            .query_row(
                "SELECT e.model_key, e.dimensions, COUNT(*) as c
                 FROM asset_embeddings e
                 JOIN assets a ON a.id = e.asset_id
                 WHERE a.is_trashed = 0
                 GROUP BY e.model_key, e.dimensions
                 ORDER BY c DESC LIMIT 1",
                [],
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

/// 查询尚未为 `model_key` 建索引或文件内容已变更的素材 ID（支持断点续跑）。
pub fn list_stale_or_unindexed_assets(
    conn: &Connection,
    model_key: &str,
    limit: usize,
) -> MiaoResult<Vec<String>> {
    let cap = limit.clamp(1, 5000) as i64;
    let mut stmt = conn.prepare(
        "SELECT a.id FROM assets a
         LEFT JOIN asset_embeddings e ON e.asset_id = a.id
         WHERE a.is_trashed = 0
           AND (e.asset_id IS NULL OR e.model_key != ?1 OR e.source_hash != a.file_hash)
         ORDER BY a.imported_at DESC, a.id ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![model_key, cap], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 余弦相似度 KNN 检索（支持与 `candidate_ids` 候选集求交集以实现 Omni-Bar 混合过滤）。
pub fn search_knn_cosine(
    conn: &Connection,
    query_vec: &[f32],
    model_key: Option<&str>,
    candidate_ids: Option<&HashSet<String>>,
    exclude_asset_id: Option<&str>,
    limit: usize,
) -> MiaoResult<Vec<SemanticHit>> {
    if query_vec.is_empty() {
        return Ok(Vec::new());
    }
    let q_norm = l2_normalize(query_vec);
    let q_dim = q_norm.len() as i64;
    let top_k = limit.clamp(1, 500);

    let mut stmt = if model_key.is_some() {
        conn.prepare(
            "SELECT e.asset_id, e.vector_blob
             FROM asset_embeddings e
             JOIN assets a ON a.id = e.asset_id
             WHERE a.is_trashed = 0 AND e.dimensions = ?1 AND e.model_key = ?2",
        )?
    } else {
        conn.prepare(
            "SELECT e.asset_id, e.vector_blob
             FROM asset_embeddings e
             JOIN assets a ON a.id = e.asset_id
             WHERE a.is_trashed = 0 AND e.dimensions = ?1",
        )?
    };

    let mut scored: Vec<SemanticHit> = Vec::new();
    let mut collect_row = |asset_id: String, blob: Vec<u8>| {
        if exclude_asset_id == Some(asset_id.as_str()) {
            return;
        }
        if let Some(allowed) = candidate_ids {
            if !allowed.contains(&asset_id) {
                return;
            }
        }
        let vec = unpack_f32_le(&blob);
        if vec.len() == q_norm.len() {
            let score = dot_product(&q_norm, &vec);
            if score.is_finite() {
                scored.push(SemanticHit { asset_id, score });
            }
        }
    };

    if let Some(mk) = model_key {
        let rows = stmt.query_map(params![q_dim, mk], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        for r in rows {
            let (id, blob) = r?;
            collect_row(id, blob);
        }
    } else {
        let rows = stmt.query_map(params![q_dim], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        for r in rows {
            let (id, blob) = r?;
            collect_row(id, blob);
        }
    }

    scored.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.asset_id.cmp(&b.asset_id)));
    scored.truncate(top_k);
    Ok(scored)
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

        let st = embedding_stats(db.conn(), Some("m1")).unwrap();
        assert_eq!(st.total_assets, 3);
        assert_eq!(st.indexed_assets, 3);
        assert_eq!(st.dimensions, 4);

        let hits = search_knn_cosine(db.conn(), &[1.0, 0.1, 0.0, 0.0], Some("m1"), None, None, 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].asset_id, "a1");
        assert_eq!(hits[1].asset_id, "a2");
        assert!(hits[0].score > hits[1].score);
    }
}
