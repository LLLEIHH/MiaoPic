use crate::culling::cluster::{
    apply_cluster_stack_cover, apply_cluster_tag_cleanup, scan_near_duplicate_clusters,
    CullingScanOptions,
};
use crate::culling::sharpness::compute_sharpness;
use crate::db::ai_audit::ActionSource;
use crate::db::embeddings::{upsert_embedding_track, EmbeddingQuant, EmbeddingTrack};
use crate::db::{asset_detail, migrate, stacks, Db, OpenMode};
use crate::media::decode::DecodedImage;
use tempfile::TempDir;

fn make_checkerboard_image(w: u32, h: u32, block: u32) -> DecodedImage {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let v = if ((x / block) + (y / block)) % 2 == 0 { 220u8 } else { 35u8 };
            let off = ((y * w + x) * 4) as usize;
            rgba[off] = v;
            rgba[off + 1] = v;
            rgba[off + 2] = v;
            rgba[off + 3] = 255;
        }
    }
    DecodedImage { width: w, height: h, rgba, has_alpha: false }
}

fn make_flat_blurry_image(w: u32, h: u32, luma: u8) -> DecodedImage {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            // 极平缓渐变，模拟完全失焦的糊图
            let v = luma.saturating_add(((x + y) % 3) as u8);
            let off = ((y * w + x) * 4) as usize;
            rgba[off] = v;
            rgba[off + 1] = v;
            rgba[off + 2] = v;
            rgba[off + 3] = 255;
        }
    }
    DecodedImage { width: w, height: h, rgba, has_alpha: false }
}

#[test]
fn laplacian_sharpness_clearly_separates_sharp_vs_blurry_and_penalizes_clipping() {
    let sharp = compute_sharpness(&make_checkerboard_image(128, 128, 4));
    let blurry = compute_sharpness(&make_flat_blurry_image(128, 128, 120));
    let clipped = compute_sharpness(&make_flat_blurry_image(128, 128, 253));

    assert!(sharp.score > blurry.score + 30.0, "sharp={:?}, blurry={:?}", sharp, blurry);
    assert!(sharp.laplacian_variance > blurry.laplacian_variance * 10.0);
    assert!(clipped.overexposed_ratio > 0.9);
    assert!(clipped.score <= blurry.score);
}

#[test]
fn vector_clustering_ranks_sharpest_keeper_and_executes_safe_dispositions() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("cull.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    db.conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', 'main', ?1, 'managed', 0, 1, 1)",
            [tmp.path().to_string_lossy().as_ref()],
        )
        .unwrap();

    // 插入 3 张素材：a1/a2 为高相似抽卡变体（a2 清晰度更高），a3 为完全不相关的独立素材
    for (id, name, sharp) in [("a1", "v1_blur.png", 18.0), ("a2", "v2_sharp.png", 86.5), ("a3", "other.png", 70.0)] {
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 2048, ?1, 1024, 1024, 1.0, 0, 1, 1, 1)",
                rusqlite::params![id, name],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO asset_ai_metadata (asset_id, sharpness_score, updated_at) VALUES (?1, ?2, 1)",
                rusqlite::params![id, sharp],
            )
            .unwrap();
    }

    // 写入视觉轨向量：a1 & a2 余弦相似度 > 0.99，a3 正交
    upsert_embedding_track(db.conn(), "a1", EmbeddingTrack::Visual, "local-v1", "h1", &[1.0, 0.05, 0.0, 0.0], EmbeddingQuant::F16).unwrap();
    upsert_embedding_track(db.conn(), "a2", EmbeddingTrack::Visual, "local-v1", "h2", &[1.0, 0.0, 0.0, 0.0], EmbeddingQuant::F16).unwrap();
    upsert_embedding_track(db.conn(), "a3", EmbeddingTrack::Visual, "local-v1", "h3", &[0.0, 0.0, 1.0, 0.0], EmbeddingQuant::F16).unwrap();

    let report = scan_near_duplicate_clusters(
        db.conn(),
        &tmp.path().join("cache"),
        &CullingScanOptions {
            similarity_threshold: 0.92,
            max_hamming: 8,
            max_clusters: 20,
            scope_asset_ids: Vec::new(),
            include_phash_fallback: false,
        },
    )
    .unwrap();

    assert_eq!(report.cluster_count, 1);
    assert_eq!(report.redundant_count, 1);
    let c = &report.clusters[0];
    assert_eq!(c.recommended_asset_id, "a2");
    assert_eq!(c.items.len(), 2);
    assert!(c.items[0].recommended_keep);
    assert_eq!(c.items[0].asset_id, "a2");

    // 1. 测试安全处置 A：设为 Stack 封面并收拢
    let stack_res = apply_cluster_stack_cover(
        db.conn(),
        &["a2".into(), "a1".into()],
        "a2",
        "抽卡选优",
        ActionSource::BuiltinAction,
        "CullingStudio",
    )
    .unwrap();
    let sid = stack_res.stack_id.unwrap();
    let detail = stacks::get_stack_detail(db.conn(), &sid).unwrap().unwrap();
    assert_eq!(detail.stack.cover_asset_id.as_deref(), Some("a2"));
    assert_eq!(detail.items.len(), 2);

    // 2. 测试安全处置 B：将次选 a1 打标「AI-待清理」
    let tag_res = apply_cluster_tag_cleanup(
        db.conn_mut(),
        &["a1".into()],
        None,
        None,
        ActionSource::BuiltinAction,
        "CullingStudio",
    )
    .unwrap();
    assert_eq!(tag_res.affected_count, 1);
    assert!(tag_res.batch_id.is_some());
    let a1_detail = asset_detail::asset_detail(db.conn(), "a1").unwrap().unwrap();
    assert!(a1_detail.tags.iter().any(|t| t.name == "AI-待清理"));
}

#[test]
fn cluster_diameter_guard_blocks_transitive_chaining_drift() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("cull_chain.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    db.conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', 'main', ?1, 'managed', 0, 1, 1)",
            [tmp.path().to_string_lossy().as_ref()],
        )
        .unwrap();

    // 构造 4 节点 pHash 传递链：相邻汉明距均为 6（<= max_hamming=6），但首尾 c0 与 c3 汉明距为 18（> max_diameter=9）
    let hashes: [(&str, u64); 4] = [
        ("c0", 0x0000_0000_0000_0000),
        ("c1", 0x0000_0000_0000_003F), // 6 bits
        ("c2", 0x0000_0000_0000_0FFF), // 12 bits
        ("c3", 0x0000_0000_0003_FFFF), // 18 bits
    ];
    for (id, ph) in hashes {
        db.conn()
            .execute(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash, natural_width, natural_height, aspect_ratio, rating, mtime_ms, imported_at, updated_at)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 1024, ?1, ?3, 512, 512, 1.0, 0, 1, 1, 1)",
                rusqlite::params![id, format!("{id}.png"), ph as i64],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO asset_ai_metadata (asset_id, sharpness_score, updated_at) VALUES (?1, 50.0, 1)",
                [id],
            )
            .unwrap();
    }

    let report = scan_near_duplicate_clusters(
        db.conn(),
        &tmp.path().join("cache"),
        &CullingScanOptions {
            similarity_threshold: 0.92,
            max_hamming: 6,
            max_clusters: 20,
            scope_asset_ids: Vec::new(),
            include_phash_fallback: true,
        },
    )
    .unwrap();

    // 直径守卫必须阻止 c0 与 c3 落入同一簇
    for cluster in &report.clusters {
        let ids: Vec<&str> = cluster.items.iter().map(|it| it.asset_id.as_str()).collect();
        assert!(
            !(ids.contains(&"c0") && ids.contains(&"c3")),
            "传递链首尾 c0 与 c3（汉明距 18）绝不能合并进同一簇: {ids:?}"
        );
    }
}
