//! `vector/index.rs` 单元测试：验证 `f16` 量化精度、多轨隔离、候选集过滤、写入自动失效与多路 RRF 融合。

use super::*;
use crate::db::embeddings::{upsert_embedding_track, EmbeddingQuant, EmbeddingTrack};
use crate::db::{migrate, Db, OpenMode};
use rusqlite::params;
use tempfile::TempDir;

fn seed_db(tmp: &TempDir) -> Db {
    let mut db = Db::open(tmp.path().join("vec.db"), OpenMode::ReadWrite).unwrap();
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
    db
}

#[test]
fn vector_index_tracks_isolation_and_invalidation() {
    let tmp = TempDir::new().unwrap();
    let db = seed_db(&tmp);

    // 写入 16 维向量以覆盖 8-wide 展开与尾项路径
    let mut v1 = vec![0.0f32; 17];
    v1[0] = 1.0;
    let mut v2 = vec![0.0f32; 17];
    v2[0] = 0.7;
    v2[1] = 0.7;
    let mut v3 = vec![0.0f32; 17];
    v3[16] = 1.0;

    upsert_embedding_track(db.conn(), "a1", EmbeddingTrack::Visual, "local:lite", "h1", &v1, EmbeddingQuant::F16).unwrap();
    upsert_embedding_track(db.conn(), "a2", EmbeddingTrack::Visual, "local:lite", "h2", &v2, EmbeddingQuant::F16).unwrap();

    let hits = search_conn(db.conn(), EmbeddingTrack::Visual, &v1, Some("local:lite"), None, None, 5).unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].asset_id, "a1");
    assert!((hits[0].score - 1.0).abs() < 0.01);

    // 写入新向量后缓存应自动失效并立刻可见
    upsert_embedding_track(db.conn(), "a3", EmbeddingTrack::Visual, "local:lite", "h3", &v3, EmbeddingQuant::F16).unwrap();
    let hits3 = search_conn(db.conn(), EmbeddingTrack::Visual, &v3, Some("local:lite"), None, None, 1).unwrap();
    assert_eq!(hits3.len(), 1);
    assert_eq!(hits3[0].asset_id, "a3");

    // 候选集过滤应只保留子集
    let allowed: HashSet<String> = ["a2".to_string(), "a3".to_string()].into_iter().collect();
    let filtered = search_conn(db.conn(), EmbeddingTrack::Visual, &v1, Some("local:lite"), Some(&allowed), None, 5).unwrap();
    assert_eq!(filtered[0].asset_id, "a2");

    // 不同 model_key 应完全隔离
    let other_model = search_conn(db.conn(), EmbeddingTrack::Visual, &v1, Some("local:pro"), None, None, 5).unwrap();
    assert!(other_model.is_empty());
}

#[test]
fn rrf_fuses_multiple_tracks_deterministically() {
    let visual = vec!["a1".into(), "a2".into(), "a3".into()];
    let text = vec!["a2".into(), "a4".into(), "a1".into()];
    let fts = vec!["a2".into(), "a1".into()];
    let fused = fuse_rrf(&[(&visual, 1.0), (&text, 0.8), (&fts, 0.5)], 60.0, 3);
    assert_eq!(fused.len(), 3);
    // a2 在三路排名均为 2 / 1 / 1，总分应最高
    assert_eq!(fused[0].0, "a2");
    assert_eq!(fused[1].0, "a1");
}

#[test]
fn vector_index_limit_zero_returns_all_over_500() {
    let tmp = TempDir::new().unwrap();
    let db = seed_db(&tmp);
    for i in 0..600usize {
        let id = format!("bulk_{i:04}");
        let hash = format!("hb_{i:04}");
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                     natural_width, natural_height, aspect_ratio, rating, note,
                                     source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?1, ?1, 'png', 100, ?2, 100, 100, 1.0, 0, '', '', 0, 0, 1, 1, 1)",
                params![id, hash],
            )
            .unwrap();
        let angle = (i as f32) * 0.001;
        let vec = [angle.cos(), angle.sin(), 0.0, 0.0];
        upsert_embedding_track(
            db.conn(),
            &id,
            EmbeddingTrack::Visual,
            "local:bulk",
            &hash,
            &vec,
            EmbeddingQuant::F16,
        )
        .unwrap();
    }

    let query = [1.0f32, 0.0, 0.0, 0.0];
    let all_hits = search_conn(db.conn(), EmbeddingTrack::Visual, &query, Some("local:bulk"), None, None, 0).unwrap();
    assert_eq!(all_hits.len(), 600);
    assert_eq!(all_hits[0].asset_id, "bulk_0000");
    assert!(all_hits[0].score >= all_hits[599].score);
}
