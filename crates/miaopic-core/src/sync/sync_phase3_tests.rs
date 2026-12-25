//! 阶段 3 回归集成测试：
//! 1. `ThumbEngine` 在 `skip_eager_stat = true` 下 `known_file_hash` 变更即时失效刷新；
//! 2. `sync_nas_thumbs` 超过 64 条未生成缩略图素材时不饿死已有本地缩略图补传；
//! 3. `SyncScanPolicy::MetadataOnly` vs `WithDiskScan` 拆频 + `snapshots/checkpoint.json` 冷启压缩；
//! 4. A 类（phash/EXIF/AI+LoRA+FTS/叠放/标签颜色）与 B 类（智能文件夹/参考包）全员同步、删除不复活及 C 类零泄漏。

use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use rusqlite::params;
use tempfile::TempDir;

use crate::db::{LibrarySession, OpenOptions};
use crate::media::thumb_db::COLOR_PIPE_VERSION;
use crate::media::{
    CacheStore, DisplayTier, ThumbCacheIndex, ThumbCacheRecord, ThumbEngine, ThumbEngineConfig,
    ThumbPriority, ThumbRequest, ThumbTier,
};
use crate::sync::backend::{FsSyncBackend, SyncBackend};
use crate::sync::engine::compact_snapshot_checkpoint;
use crate::sync::nas_indexed::init_nas_shared_library;
use crate::sync::{sync_now_with_policy, SyncScanPolicy};

fn write_png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
    img.save(path).unwrap();
}

#[test]
fn thumb_engine_invalidates_l1_and_l2_on_known_file_hash_change_even_when_skip_eager_stat() {
    let tmp = TempDir::new().unwrap();
    let cache_root = tmp.path().join("cache");
    let sync_dir = tmp.path().join("nas_sync");
    fs::create_dir_all(&sync_dir).unwrap();
    let img_path = tmp.path().join("photo.png");

    // 1) 版本 v1：红图 64x64
    write_png(&img_path, 64, 64, [240, 20, 20, 255]);
    let (hash_v1, _, _) = crate::media::cache::content_hash_file(&img_path, 0).unwrap();

    let cfg = ThumbEngineConfig {
        sync_thumbs_dir: Some(sync_dir), // 触发 skip_eager_stat = true
        ..ThumbEngineConfig::default()
    };
    let engine = ThumbEngine::new(&cache_root, cfg).unwrap();

    let make_req = |hash: &str| ThumbRequest {
        asset_id: "asset/hash_test_1".into(),
        source_path: img_path.clone(),
        known_file_hash: Some(hash.to_string()),
        bucket: 384,
        tier: ThumbTier::Quality,
        display_tier: DisplayTier::M,
        priority: ThumbPriority::High,
        lod_max_edge: 0,
        requested_edge: 0,
        cache_only: false,
    };

    let cancel = AtomicBool::new(false);
    let out1 = engine.resolve_blocking(&make_req(&hash_v1), &cancel).unwrap();
    assert_eq!(out1.pixels.source_hash, hash_v1);
    // L1 命中同哈希
    let out1_hit = engine.resolve_blocking(&make_req(&hash_v1), &cancel).unwrap();
    assert!(out1_hit.from_cache);
    assert_eq!(out1_hit.pixels.source_hash, hash_v1);

    // 2) 远端替换为版本 v2：蓝图 80x40（内容与哈希均变化）
    write_png(&img_path, 80, 40, [20, 60, 240, 255]);
    let (hash_v2, _, _) = crate::media::cache::content_hash_file(&img_path, 0).unwrap();
    assert_ne!(hash_v1, hash_v2);

    // 即使 skip_eager_stat = true，携带新 known_file_hash 必须立刻击穿陈旧 L1/L2 并返回新像素
    let out2 = engine.resolve_blocking(&make_req(&hash_v2), &cancel).unwrap();
    assert_eq!(out2.pixels.source_hash, hash_v2, "必须返回新哈希对应的缩略图");
    assert!(out2.pixels.width > out2.pixels.height, "新图宽高比应为横向 80x40");
}

#[test]
fn sync_nas_thumbs_does_not_starve_when_over_64_assets_lack_local_thumbs() {
    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_share");
    let local_dir = tmp.path().join("local_db");
    let cache_root = tmp.path().join("local_cache");
    fs::create_dir_all(&nas_dir).unwrap();
    fs::create_dir_all(&local_dir).unwrap();

    let session = LibrarySession::open(OpenOptions::new(&local_dir)).unwrap();
    let db_path = session.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, &nas_dir, Some("团队NAS")).unwrap();

    // 插入 80 条活跃资产：前 77 条（imported_at 更新）没有任何本地缩略图；最后 3 条（最老）有本地缩略图
    let cache = CacheStore::new(&cache_root);
    let idx = ThumbCacheIndex::open(&cache_root).unwrap();
    let mut expected_hashes = Vec::new();
    {
        let conn = session.db().conn();
        for i in 0..80i64 {
            let aid = format!("ast_{i:03}");
            let hash = format!("{i:064x}");
            conn.execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                  natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                  rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at, hlc_ts)
                 VALUES (?1,?2,?3,?4,'png',100,?5,32,32,1.0,'RGB',8,0,'','',0,0,?6,?6,?6,'')",
                params![aid, init.root_id, format!("p_{i:03}.png"), format!("p_{i:03}.png"), hash, 1000 + i],
            )
            .unwrap();
            if i < 3 {
                // 为最旧的 3 条写入真实桶缩略图 + thumb_cache.db 索引记录
                let webp_path = cache.bucket_thumb_path(384, &hash).unwrap();
                fs::create_dir_all(webp_path.parent().unwrap()).unwrap();
                fs::write(&webp_path, b"RIFFfakewebpdata").unwrap();
                idx.upsert(&ThumbCacheRecord {
                    asset_id: format!("asset/{aid}"),
                    file_mtime_ns: 1,
                    bucket_size: 384,
                    tier: ThumbTier::Quality,
                    thumb_width: 32,
                    thumb_height: 32,
                    is_cropped: false,
                    byte_size: 16,
                    last_accessed_at: 1000,
                    source_hash: hash.clone(),
                    color_pipe_ver: COLOR_PIPE_VERSION,
                })
                .unwrap();
                expected_hashes.push(hash);
            }
        }
    }
    session.close().unwrap();

    let backend = FsSyncBackend::new(nas_dir.join(".miaopic-sync")).unwrap();
    let rep = sync_now_with_policy(
        &db_path,
        &cache_root,
        &backend,
        "dev-starve-test",
        false,
        SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert_eq!(rep.thumbs_uploaded, 3, "即使有 77 条更新的未生成缩略图素材，最旧 3 条已缓存缩略图仍须立即上传");
    for h in expected_hashes {
        let remote_key = crate::sync::cas::bucket_thumb_key(384, &h).unwrap();
        assert!(backend.exists(&remote_key).unwrap(), "远端应存在已上传缩略图 {remote_key}");
    }
}

#[test]
fn split_sync_policy_and_snapshot_checkpoint_cold_start() {
    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_split");
    let dev_a_dir = tmp.path().join("dev_a");
    let dev_b_dir = tmp.path().join("dev_b");
    let dev_c_dir = tmp.path().join("dev_c");
    let cache_dir = tmp.path().join("cache");
    for d in [&nas_dir, &dev_a_dir, &dev_b_dir, &dev_c_dir] {
        fs::create_dir_all(d).unwrap();
    }
    write_png(&nas_dir.join("角色/initial.png"), 32, 32, [100, 150, 200, 255]);

    let sess_a = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
    let db_a = sess_a.db_path().to_path_buf();
    let init_a = init_nas_shared_library(&db_a, &nas_dir, Some("拆频库")).unwrap();
    sess_a.close().unwrap();

    let backend = FsSyncBackend::new(nas_dir.join(".miaopic-sync")).unwrap();
    // 首次 WithDiskScan 发现 initial.png
    let rep_a1 = sync_now_with_policy(
        &db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::WithDiskScan,
    )
    .unwrap();
    assert!(rep_a1.disk_scanned);
    assert_eq!(rep_a1.disk_added, 1);

    // 磁盘新增文件后执行 MetadataOnly：不得触发扫盘
    write_png(&nas_dir.join("角色/second.png"), 32, 32, [200, 100, 50, 255]);
    let rep_a2 = sync_now_with_policy(
        &db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert!(!rep_a2.disk_scanned);
    assert_eq!(rep_a2.disk_added, 0, "MetadataOnly 绝不应触发 SMB 扫盘");

    // 显式 WithDiskScan 立即扫到 second.png
    let rep_a3 = sync_now_with_policy(
        &db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::WithDiskScan,
    )
    .unwrap();
    assert!(rep_a3.disk_scanned);
    assert_eq!(rep_a3.disk_added, 1);

    // 生成检查点快照后，冷启新设备 C 直接消费快照而不逐片重读历史 OpLog
    let compacted_ops = compact_snapshot_checkpoint(&db_a, &backend, &init_a.root_id, "dev-a").unwrap();
    assert!(compacted_ops >= 2);
    assert!(backend.exists("snapshots/checkpoint.json").unwrap());

    let sess_c = LibrarySession::open(OpenOptions::new(&dev_c_dir)).unwrap();
    let db_c = sess_c.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_c, &nas_dir, Some("拆频库")).unwrap();
    sess_c.close().unwrap();

    let rep_c = sync_now_with_policy(
        &db_c, &cache_dir, &backend, "dev-c", false, SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert_eq!(rep_c.pulled_segments, 0, "冷启应跳过已被检查点覆盖的历史 OpLog 分片");
    assert!(rep_c.applied_ops >= 2, "冷启应从 checkpoint 恢复全部资产与目录");
    let sess_c2 = LibrarySession::open(OpenOptions::new(&dev_c_dir)).unwrap();
    let cnt_c: i64 = sess_c2
        .db()
        .conn()
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cnt_c, 2);
}

#[test]
fn category_a_and_b_sync_full_roundtrip_and_category_c_zero_leak() {
    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_ab");
    let dev_a_dir = tmp.path().join("dev_a");
    let dev_b_dir = tmp.path().join("dev_b");
    let cache_dir = tmp.path().join("cache");
    for d in [&nas_dir, &dev_a_dir, &dev_b_dir] {
        fs::create_dir_all(d).unwrap();
    }
    write_png(&nas_dir.join("样张/concept.png"), 40, 40, [20, 180, 220, 255]);

    let sess_a = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
    let db_a = sess_a.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_a, &nas_dir, Some("全员协同")).unwrap();
    sess_a.close().unwrap();

    let sess_b = LibrarySession::open(OpenOptions::new(&dev_b_dir)).unwrap();
    let db_b = sess_b.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_b, &nas_dir, Some("全员协同")).unwrap();
    sess_b.close().unwrap();

    let backend = FsSyncBackend::new(nas_dir.join(".miaopic-sync")).unwrap();
    // 初次扫盘入库
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::WithDiskScan).unwrap();

    // 设备 A 写入全部 A 类、B 类与 C 类数据
    let (aid, sf_id, stack_id, pack_id) = {
        let sess = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
        let conn = sess.db().conn();
        let aid: String = conn.query_row("SELECT id FROM assets LIMIT 1", [], |r| r.get(0)).unwrap();
        let now = crate::db::migrate::now_ms();

        // A1: phash
        conn.execute("UPDATE assets SET phash = 9876543210 WHERE id = ?1", [&aid]).unwrap();
        // A2: 标签颜色与分组
        let tid = crate::db::tags::find_or_create(conn, "赛博核心").unwrap();
        conn.execute(
            "UPDATE tags SET color = '#FF5500', group_name = '风格组' WHERE id = ?1",
            [&tid],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, ?3)",
            params![aid, tid, now],
        )
        .unwrap();
        // A3: EXIF 元数据（扫盘可能已写入空解析占位行，使用 INSERT OR REPLACE 覆盖）
        conn.execute(
            "INSERT OR REPLACE INTO asset_exif_metadata (asset_id, make, model, lens_model, iso, f_number, focal_length_mm, updated_at)
             VALUES (?1, 'SONY', 'ILCE-7M4', 'FE 35mm F1.4 GM', 400, 1.4, 35.0, ?2)",
            params![aid, now],
        )
        .unwrap();
        // A4: AI 元数据（含 Prompt / OCR）+ LoRA
        conn.execute(
            "INSERT OR REPLACE INTO asset_ai_metadata
             (asset_id, generator, positive_prompt, negative_prompt, base_model, provenance_type, ocr_text, steps, cfg_scale, updated_at)
             VALUES (?1, 'comfyui', 'neon cyberpunk mecha', 'blurry', 'flux-dev', 'ai_generated', '机甲设计说明书', 28, 7.0, ?2)",
            params![aid, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_loras (asset_id, lora_name, weight) VALUES (?1, 'mecha_detail_v2', 0.85)",
            [&aid],
        )
        .unwrap();
        // A5: 叠放组 + 条目
        let stack_id = "stk_team_01".to_string();
        conn.execute(
            "INSERT INTO asset_stacks (id, kind, title, cover_asset_id, created_at, updated_at)
             VALUES (?1, 'manual', '主角三视图', ?2, ?3, ?3)",
            params![stack_id, aid, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_stack_items (stack_id, asset_id, sort_order, added_at) VALUES (?1, ?2, 'a0', ?3)",
            params![stack_id, aid, now],
        )
        .unwrap();

        // B1: 智能文件夹
        let sf = crate::db::smart_folders::create(conn, "高分PNG", "F=PNG").unwrap();
        // B2: 多模态参考包 + 条目
        let pack_id = "pack_team_01".to_string();
        conn.execute(
            "INSERT INTO reference_packs (id, name, prompt_template, negative_prompt, style_notes, created_at, updated_at)
             VALUES (?1, '赛博立绘参考包', 'cyberpunk hero', 'lowres', '强对比霓虹', ?2, ?2)",
            params![pack_id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO reference_pack_items (pack_id, asset_id, role, weight, sort_order, added_at)
             VALUES (?1, ?2, 'style', 1.2, 'a0', ?3)",
            params![pack_id, aid, now],
        )
        .unwrap();

        // C 类（必须保持本机私有，严禁泄漏）：AI 对话、本地向量、单库 AI 偏好
        conn.execute(
            "INSERT INTO ai_chat_sessions (id, title, created_at, updated_at) VALUES ('chat_priv_1', '私人对话', ?1, ?1)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_chat_messages (id, session_id, role, content, created_at) VALUES ('msg_priv_1', 'chat_priv_1', 'user', '私有提问', ?1)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_embeddings (asset_id, model_key, dimensions, source_hash, vector_blob, updated_at)
             VALUES (?1, 'clip', 4, 'h1', X'0000803F', ?2)",
            params![aid, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO asset_embeddings_v2 (asset_id, track, model_key, dimensions, quant, source_hash, vector_blob, updated_at)
             VALUES (?1, 'visual', 'siglip', 4, 'f16', 'h1', X'003C', ?2)",
            params![aid, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ai_library_prefs (key, value_json, updated_at) VALUES ('private_key', '\"secret\"', ?1)",
            [now],
        )
        .unwrap();
        (aid, sf.id, stack_id, pack_id)
    };

    // A 推送 -> B 拉取（仅 MetadataOnly 即可完整接收全部 A/B 类数据）
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::MetadataOnly).unwrap();
    sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();

    // 验证设备 B 完整收到所有 A 类 & B 类数据，且 C 类零泄漏
    {
        let sess = LibrarySession::open(OpenOptions::new(&dev_b_dir)).unwrap();
        let conn = sess.db().conn();

        let phash: Option<i64> =
            conn.query_row("SELECT phash FROM assets WHERE id = ?1", [&aid], |r| r.get(0)).unwrap();
        assert_eq!(phash, Some(9876543210), "A1: phash 必须全员同步");

        let (tcol, tgrp): (Option<String>, String) = conn
            .query_row("SELECT color, group_name FROM tags WHERE name = '赛博核心'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(tcol.as_deref(), Some("#FF5500"), "A2: 标签颜色必须全员同步");
        assert_eq!(tgrp, "风格组", "A2: 标签分组必须全员同步");

        let (cam, iso): (String, Option<i64>) = conn
            .query_row("SELECT model, iso FROM asset_exif_metadata WHERE asset_id = ?1", [&aid], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((cam.as_str(), iso), ("ILCE-7M4", Some(400)), "A3: EXIF 必须全员同步");

        let (prompt, ocr): (String, String) = conn
            .query_row(
                "SELECT positive_prompt, ocr_text FROM asset_ai_metadata WHERE asset_id = ?1",
                [&aid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(prompt, "neon cyberpunk mecha");
        assert_eq!(ocr, "机甲设计说明书");
        let lora_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM asset_loras WHERE asset_id = ?1 AND lora_name = 'mecha_detail_v2'",
                [&aid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(lora_cnt, 1, "A4: LoRA 列表必须全员同步");

        // A4 FTS 检索验证：成员 B 合并后立即可搜到 OCR 与 Prompt
        let ocr_expr = crate::search::fts::build_match_expr(&["机甲设计".to_string()]).unwrap();
        let ocr_hit: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1", [&ocr_expr], |r| r.get(0))
            .unwrap();
        assert_eq!(ocr_hit, 1, "同步合并 OCR 后必须立刻刷新 assets_fts");

        let stack_title: String = conn
            .query_row("SELECT title FROM asset_stacks WHERE id = ?1", [&stack_id], |r| r.get(0))
            .unwrap();
        assert_eq!(stack_title, "主角三视图", "A5: 叠放组必须全员同步");
        let stack_item_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM asset_stack_items WHERE stack_id = ?1 AND asset_id = ?2", params![stack_id, aid], |r| r.get(0))
            .unwrap();
        assert_eq!(stack_item_cnt, 1);

        let sf_name: String = conn
            .query_row("SELECT name FROM smart_folders WHERE id = ?1", [&sf_id], |r| r.get(0))
            .unwrap();
        assert_eq!(sf_name, "高分PNG", "B1: 智能文件夹必须全员共享");

        let pack_name: String = conn
            .query_row("SELECT name FROM reference_packs WHERE id = ?1", [&pack_id], |r| r.get(0))
            .unwrap();
        assert_eq!(pack_name, "赛博立绘参考包", "B2: 参考包必须全员共享");
        let pack_item_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM reference_pack_items WHERE pack_id = ?1 AND asset_id = ?2", params![pack_id, aid], |r| r.get(0))
            .unwrap();
        assert_eq!(pack_item_cnt, 1);

        // C 类零泄漏强断言
        for table in [
            "ai_chat_sessions",
            "ai_chat_messages",
            "asset_embeddings",
            "asset_embeddings_v2",
            "ai_library_prefs",
        ] {
            let cnt: i64 =
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(cnt, 0, "C 类表 {table} 必须保持本机私有，严禁跨设备泄漏");
        }

        // 在设备 B 上删除智能文件夹、叠放与参考包，验证双端删除不复活
        conn.execute("DELETE FROM smart_folders WHERE id = ?1", [&sf_id]).unwrap();
        conn.execute("DELETE FROM asset_stacks WHERE id = ?1", [&stack_id]).unwrap();
        conn.execute("DELETE FROM reference_packs WHERE id = ?1", [&pack_id]).unwrap();
    }

    sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::MetadataOnly).unwrap();
    // 再来回同步一轮确保删除不会复活
    sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();

    let sess_a_end = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
    let conn_a = sess_a_end.db().conn();
    let sf_left: i64 = conn_a.query_row("SELECT COUNT(*) FROM smart_folders WHERE id = ?1", [&sf_id], |r| r.get(0)).unwrap();
    let stk_left: i64 = conn_a.query_row("SELECT COUNT(*) FROM asset_stacks WHERE id = ?1", [&stack_id], |r| r.get(0)).unwrap();
    let pack_left: i64 = conn_a.query_row("SELECT COUNT(*) FROM reference_packs WHERE id = ?1", [&pack_id], |r| r.get(0)).unwrap();
    assert_eq!((sf_left, stk_left, pack_left), (0, 0, 0), "删除后的智能文件夹、叠放与参考包绝不得复活");
}

#[test]
fn disk_scan_dir_mtime_cache_preserves_non_leaf_direct_files_and_cleans_empty_folders() {
    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_nonleaf");
    let local_dir = tmp.path().join("local_db");
    fs::create_dir_all(&nas_dir).unwrap();
    fs::create_dir_all(&local_dir).unwrap();

    // 构造 2 级混合目录树：parent 同时包含直属文件 a.png 和子目录 child/b.png，另含同级空目录 empty_sibling
    write_png(&nas_dir.join("parent/a.png"), 32, 32, [220, 40, 40, 255]);
    write_png(&nas_dir.join("parent/child/b.png"), 32, 32, [40, 120, 220, 255]);
    fs::create_dir_all(nas_dir.join("empty_sibling")).unwrap();

    let sess = LibrarySession::open(OpenOptions::new(&local_dir)).unwrap();
    let db_path = sess.db_path().to_path_buf();
    let init = init_nas_shared_library(&db_path, &nas_dir, Some("非叶目录回归库")).unwrap();
    sess.close().unwrap();

    let mut dir_mtime_cache = std::collections::HashMap::new();

    // 第 1 轮扫盘：写入两张资产与 3 个目录并填充 dir_mtime_cache
    let mut opts1 = crate::sync::disk_scan::DiskScanOptions::nas_shared(init.library_id.as_str());
    opts1.dir_mtime_cache = Some(&mut dir_mtime_cache);
    let s1 = crate::sync::disk_scan::scan_disk_pooled(&db_path, &init.root_id, &nas_dir, &mut opts1).unwrap();
    assert_eq!(s1.assets_added, 2);
    assert_eq!(s1.assets_marked_offline, 0);
    assert!(dir_mtime_cache.contains_key("parent"));
    assert!(dir_mtime_cache.contains_key("parent/child"));

    // 外部删除同级空目录，但保持 parent 与 parent/child 原地不变（mtime 未变）
    fs::remove_dir(nas_dir.join("empty_sibling")).unwrap();

    // 第 2 轮扫盘复用 dir_mtime_cache：
    // 1) 非叶目录 parent 的直属文件 a.png 绝不可被误标 is_offline = 1；
    // 2) 外部已删空目录 empty_sibling 仍须被正常清理。
    let mut opts2 = crate::sync::disk_scan::DiskScanOptions::nas_shared(init.library_id.as_str());
    opts2.dir_mtime_cache = Some(&mut dir_mtime_cache);
    let s2 = crate::sync::disk_scan::scan_disk_pooled(&db_path, &init.root_id, &nas_dir, &mut opts2).unwrap();
    assert_eq!(s2.assets_marked_offline, 0, "非叶目录直属文件绝不可在二次扫盘被误标离线");
    assert_eq!(s2.folders_removed, 1, "存在未变叶子目录时仍应清理外部已删空文件夹");

    {
        let sess_chk = LibrarySession::open(OpenOptions::new(&local_dir)).unwrap();
        let conn = sess_chk.db().conn();
        let offline_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM assets WHERE is_offline != 0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(offline_cnt, 0, "parent/a.png 与 parent/child/b.png 均须保持在线");
        let empty_cnt: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders WHERE name = 'empty_sibling'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(empty_cnt, 0, "empty_sibling 应已从 folders 表清理");
    }

    // 原地覆写 parent/a.png 为不同尺寸后启用 force_full_stat，必须立刻捕获变更
    write_png(&nas_dir.join("parent/a.png"), 80, 40, [30, 210, 80, 255]);
    let mut opts3 = crate::sync::disk_scan::DiskScanOptions::nas_shared(init.library_id.as_str());
    opts3.dir_mtime_cache = Some(&mut dir_mtime_cache);
    opts3.force_full_stat = true;
    let s3 = crate::sync::disk_scan::scan_disk_pooled(&db_path, &init.root_id, &nas_dir, &mut opts3).unwrap();
    assert_eq!(s3.assets_updated, 1, "force_full_stat 必须捕获原地改写的文件");
    let sess_end = LibrarySession::open(OpenOptions::new(&local_dir)).unwrap();
    let new_w: i64 = sess_end
        .db()
        .conn()
        .query_row("SELECT natural_width FROM assets WHERE rel_path = 'parent/a.png'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(new_w, 80);
}

#[test]
fn snapshot_checkpoint_v2_preserves_real_hlc_lww_and_tombstones_across_three_devices() {
    use crate::sync::hlc::{system_now_ms, HlcTimestamp};
    use crate::sync::oplog::{encode_jsonl, oplog_segment_key, AssetFieldValue, OpEntry, OpKind};

    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_cp_v2");
    let dev_a_dir = tmp.path().join("dev_a");
    let dev_c_dir = tmp.path().join("dev_c");
    let dev_d_dir = tmp.path().join("dev_d_v1_compat");
    let cache_dir = tmp.path().join("cache");
    for d in [&nas_dir, &dev_a_dir, &dev_c_dir, &dev_d_dir] {
        fs::create_dir_all(d).unwrap();
    }
    write_png(&nas_dir.join("album/x.png"), 32, 32, [200, 40, 40, 255]);
    write_png(&nas_dir.join("album/y.png"), 32, 32, [40, 180, 220, 255]);

    let sess_a = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
    let db_a = sess_a.db_path().to_path_buf();
    let init_a = init_nas_shared_library(&db_a, &nas_dir, Some("快照LWW库")).unwrap();
    sess_a.close().unwrap();

    let backend = FsSyncBackend::new(nas_dir.join(".miaopic-sync")).unwrap();
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::WithDiskScan).unwrap();

    // 设备 A：获取 X/Y ID，对 Y 写入 rating=4 / note="from-A" / 先设后清空 source_url，再删除 X
    let (id_x, id_y) = {
        let sess = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
        let conn = sess.db().conn();
        let id_x: String = conn
            .query_row("SELECT id FROM assets WHERE rel_path = 'album/x.png'", [], |r| r.get(0))
            .unwrap();
        let id_y: String = conn
            .query_row("SELECT id FROM assets WHERE rel_path = 'album/y.png'", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "UPDATE assets SET rating = 4, note = 'from-A', source_url = 'https://a.initial' WHERE id = ?1",
            [&id_y],
        )
        .unwrap();
        (id_x, id_y)
    };
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::MetadataOnly).unwrap();

    // 隔开物理毫秒，清空 source_url 并删除 X，让这些操作拥有严格递增的真实 HLC
    std::thread::sleep(std::time::Duration::from_millis(20));
    {
        let sess = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
        let conn = sess.db().conn();
        conn.execute("UPDATE assets SET source_url = '' WHERE id = ?1", [&id_y]).unwrap();
        conn.execute("DELETE FROM assets WHERE id = ?1", [&id_x]).unwrap();
    }
    let _ = fs::remove_file(nas_dir.join("album/x.png"));
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::MetadataOnly).unwrap();

    // 读取设备 A 真实的字段水位与墓碑 HLC
    let (hlc_y_rating, hlc_y_note, hlc_y_url_clear, hlc_x_del): (HlcTimestamp, HlcTimestamp, HlcTimestamp, HlcTimestamp) = {
        let sess = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
        let conn = sess.db().conn();
        let get_hlc = |etype: &str, eid: &str, field: &str| -> HlcTimestamp {
            let s: String = conn
                .query_row(
                    "SELECT hlc_ts FROM sync_field_hlc WHERE entity_type = ?1 AND entity_id = ?2 AND field_name = ?3",
                    params![etype, eid, field],
                    |r| r.get(0),
                )
                .unwrap();
            s.parse().unwrap()
        };
        let del_s: String = conn
            .query_row(
                "SELECT deleted_hlc FROM sync_tombstones WHERE entity_type = 'asset' AND entity_id = ?1",
                [&id_x],
                |r| r.get(0),
            )
            .unwrap();
        (
            get_hlc("asset", &id_y, "rating"),
            get_hlc("asset", &id_y, "note"),
            get_hlc("asset", &id_y, "source_url"),
            del_s.parse().unwrap(),
        )
    };

    // 留出时间窗口后由设备 A 压缩检查点，使 t_a_rating < t_b_rating_newer < t_compact
    std::thread::sleep(std::time::Duration::from_millis(25));
    let compacted_ops = compact_snapshot_checkpoint(&db_a, &backend, &init_a.root_id, "dev-a").unwrap();
    assert!(compacted_ops >= 2);

    let cp_raw = backend.get("snapshots/checkpoint.json").unwrap().unwrap();
    let cp_json: serde_json::Value = serde_json::from_slice(&cp_raw).unwrap();
    assert_eq!(cp_json["version"].as_u64(), Some(2), "新生成的检查点必须是 version 2");
    assert!(
        cp_json["tombstones"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|t| t["entity_id"].as_str() == Some(id_x.as_str()))),
        "v2 检查点必须携带已删资产 X 的因果墓碑"
    );

    // 模拟设备 B 推送在检查点覆盖集合之外的并发分片：
    // 1) X 的陈旧 Upsert（hlc < hlc_x_del）-> 必须被墓碑拦截，绝不复活；
    // 2) Y.rating = 5（hlc_y_rating < hlc < t_compact）-> 真实 LWW 必须胜过 A 的 rating=4；
    // 3) Y.note = "stale-B"（hlc < hlc_y_note）-> 必须败给 A 的 note="from-A"；
    // 4) Y.source_url = "https://stale-b"（hlc < hlc_y_url_clear）-> 必须败给 A 已清空的 source_url=""。
    let hlc_x_stale = HlcTimestamp::new(hlc_x_del.physical_ms.saturating_sub(1), 0, "dev-b").to_canonical();
    let hlc_y_rating_newer = HlcTimestamp::new(hlc_y_rating.physical_ms + 5, 0, "dev-b").to_canonical();
    let hlc_y_note_stale = HlcTimestamp::new(hlc_y_note.physical_ms.saturating_sub(1), 0, "dev-b").to_canonical();
    let hlc_y_url_stale = HlcTimestamp::new(hlc_y_url_clear.physical_ms.saturating_sub(1), 0, "dev-b").to_canonical();

    let b_ops = vec![
        OpEntry {
            op_id: "op_b_x_stale".into(),
            hlc: hlc_x_stale,
            device_id: "dev-b".into(),
            kind: OpKind::AssetUpsert {
                id: id_x.clone(),
                rel_path: "album/x.png".into(),
                file_name: "x.png".into(),
                ext: "png".into(),
                file_size: 128,
                file_hash: "a".repeat(64),
                phash: None,
                natural_width: 32,
                natural_height: 32,
                aspect_ratio: 1.0,
                color_mode: "RGB".into(),
                bit_depth: 8,
                icc_profile: None,
                hdr_type: "none".into(),
                imported_at: 1000,
                mtime_ms: 1000,
            },
        },
        OpEntry {
            op_id: "op_b_y_rating_newer".into(),
            hlc: hlc_y_rating_newer,
            device_id: "dev-b".into(),
            kind: OpKind::AssetSetField {
                asset_id: id_y.clone(),
                change: AssetFieldValue::Rating(5),
            },
        },
        OpEntry {
            op_id: "op_b_y_note_stale".into(),
            hlc: hlc_y_note_stale,
            device_id: "dev-b".into(),
            kind: OpKind::AssetSetField {
                asset_id: id_y.clone(),
                change: AssetFieldValue::Note("stale-B".into()),
            },
        },
        OpEntry {
            op_id: "op_b_y_url_stale".into(),
            hlc: hlc_y_url_stale,
            device_id: "dev-b".into(),
            kind: OpKind::AssetSetField {
                asset_id: id_y.clone(),
                change: AssetFieldValue::SourceUrl("https://stale-b".into()),
            },
        },
    ];
    let b_seg_key = oplog_segment_key("dev-b", system_now_ms(), 1);
    backend.put_atomic(&b_seg_key, &encode_jsonl(&b_ops).unwrap()).unwrap();

    // 设备 C 冷启：消费 v2 检查点 + 设备 B 的并发分片
    let sess_c = LibrarySession::open(OpenOptions::new(&dev_c_dir)).unwrap();
    let db_c = sess_c.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_c, &nas_dir, Some("快照LWW库")).unwrap();
    sess_c.close().unwrap();

    let rep_c = sync_now_with_policy(
        &db_c, &cache_dir, &backend, "dev-c", false, SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert_eq!(rep_c.pulled_segments, 1, "应仅拉取未被检查点覆盖的 dev-b 分片");

    {
        let sess_c2 = LibrarySession::open(OpenOptions::new(&dev_c_dir)).unwrap();
        let conn_c = sess_c2.db().conn();
        let x_cnt: i64 = conn_c
            .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&id_x], |r| r.get(0))
            .unwrap();
        assert_eq!(x_cnt, 0, "已删资产 X 绝不得因 B 的陈旧 Upsert 复活");

        let (rating_c, note_c, url_c): (i64, String, String) = conn_c
            .query_row(
                "SELECT rating, note, source_url FROM assets WHERE id = ?1",
                [&id_y],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(rating_c, 5, "B 更新的真实 HLC rating=5 必须胜过 A 的 rating=4（即使早于检查点压缩时刻）");
        assert_eq!(note_c, "from-A", "A 更新的 note='from-A' 必须胜过 B 的陈旧编辑");
        assert_eq!(url_c, "", "A 已清空的 source_url='' 必须保留真实 HLC 水位并抵御 B 的陈旧写入");
    }

    // 兼容验证：纯 v1 格式（不含 field_hlcs / tombstones / id_aliases 字段）的检查点仍可无损解码与冷启
    let v1_json = serde_json::json!({
        "version": 1,
        "created_at": cp_json["created_at"],
        "covered_segments": cp_json["covered_segments"],
        "ops": cp_json["ops"],
    });
    backend
        .put_atomic("snapshots/checkpoint.json", &serde_json::to_vec(&v1_json).unwrap())
        .unwrap();
    let sess_d = LibrarySession::open(OpenOptions::new(&dev_d_dir)).unwrap();
    let db_d = sess_d.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_d, &nas_dir, Some("快照LWW库")).unwrap();
    sess_d.close().unwrap();

    let rep_d = sync_now_with_policy(
        &db_d, &cache_dir, &backend, "dev-d", false, SyncScanPolicy::MetadataOnly,
    )
    .unwrap();
    assert!(rep_d.applied_ops >= 2, "v1 旧格式检查点必须保持完全向后兼容");
}

#[test]
fn sync_device_cursors_filters_pulled_segments_and_falls_back_for_new_device() {
    use crate::sync::hlc::{system_now_ms, HlcTimestamp};
    use crate::sync::oplog::{encode_jsonl, oplog_segment_key, AssetFieldValue, OpEntry, OpKind};

    let tmp = TempDir::new().unwrap();
    let nas_dir = tmp.path().join("nas_cursor");
    let dev_a_dir = tmp.path().join("dev_a");
    let dev_b_dir = tmp.path().join("dev_b");
    let cache_dir = tmp.path().join("cache");
    for d in [&nas_dir, &dev_a_dir, &dev_b_dir] {
        fs::create_dir_all(d).unwrap();
    }
    write_png(&nas_dir.join("cat/a.png"), 32, 32, [120, 180, 90, 255]);

    let sess_a = LibrarySession::open(OpenOptions::new(&dev_a_dir)).unwrap();
    let db_a = sess_a.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_a, &nas_dir, Some("游标测试库")).unwrap();
    sess_a.close().unwrap();

    let sess_b = LibrarySession::open(OpenOptions::new(&dev_b_dir)).unwrap();
    let db_b = sess_b.db_path().to_path_buf();
    let _ = init_nas_shared_library(&db_b, &nas_dir, Some("游标测试库")).unwrap();
    sess_b.close().unwrap();

    let backend = FsSyncBackend::new(nas_dir.join(".miaopic-sync")).unwrap();
    // A 扫盘并推送 -> 自身 sync_device_cursors 必须记录 dev-a 游标
    sync_now_with_policy(&db_a, &cache_dir, &backend, "dev-a", false, SyncScanPolicy::WithDiskScan).unwrap();
    // B 拉取 -> B 的 sync_device_cursors 必须记录 dev-a 游标
    let rep_b1 = sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();
    assert_eq!(rep_b1.pulled_segments, 1);

    let (aid, cur_a_on_b): (String, String) = {
        let sess = LibrarySession::open(OpenOptions::new(&dev_b_dir)).unwrap();
        let conn = sess.db().conn();
        let aid: String = conn.query_row("SELECT id FROM assets LIMIT 1", [], |r| r.get(0)).unwrap();
        let cur: String = conn
            .query_row(
                "SELECT last_segment_key FROM sync_device_cursors WHERE device_id = 'dev-a'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        (aid, cur)
    };
    assert!(cur_a_on_b.starts_with("oplogs/dev-a/"));

    // 1) 在远端写入早于已知游标的 dev-a 分片：游标过滤必须跳过而不重拉
    let old_seg = oplog_segment_key("dev-a", 1_000, 1);
    let old_op = OpEntry {
        op_id: "op_old_below_cursor".into(),
        hlc: HlcTimestamp::new(system_now_ms(), 1, "dev-a").to_canonical(),
        device_id: "dev-a".into(),
        kind: OpKind::AssetSetField { asset_id: aid.clone(), change: AssetFieldValue::Rating(1) },
    };
    backend.put_atomic(&old_seg, &encode_jsonl(&[old_op]).unwrap()).unwrap();

    // 2) 在远端写入全新设备 dev-c（无游标记录）的分片：必须安全回退并正常拉取
    let c_seg = oplog_segment_key("dev-c", system_now_ms(), 1);
    let c_op = OpEntry {
        op_id: "op_new_device_c".into(),
        hlc: HlcTimestamp::new(system_now_ms() + 1, 1, "dev-c").to_canonical(),
        device_id: "dev-c".into(),
        kind: OpKind::AssetSetField { asset_id: aid.clone(), change: AssetFieldValue::Rating(5) },
    };
    backend.put_atomic(&c_seg, &encode_jsonl(&[c_op]).unwrap()).unwrap();

    let rep_b2 = sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();
    assert_eq!(rep_b2.pulled_segments, 1, "应跳过 <= cursor 的 dev-a 历史分片并拉取无游标新设备 dev-c 分片");

    let sess_b_end = LibrarySession::open(OpenOptions::new(&dev_b_dir)).unwrap();
    let rating: i64 = sess_b_end
        .db()
        .conn()
        .query_row("SELECT rating FROM assets WHERE id = ?1", [&aid], |r| r.get(0))
        .unwrap();
    assert_eq!(rating, 5);
    sess_b_end.close().unwrap();

    // 验证 pool::evict 清理同步运行时缓存且不破坏后续同步
    crate::db::pool::evict(&db_b);
    let rep_b3 = sync_now_with_policy(&db_b, &cache_dir, &backend, "dev-b", false, SyncScanPolicy::MetadataOnly).unwrap();
    assert_eq!(rep_b3.pulled_segments, 0);
}

#[test]
fn tag_rename_with_color_or_group_emits_tag_meta_sync_op_and_upgrades_old_trigger() {
    use crate::sync::hlc::HlcClock;
    use crate::sync::oplog::OpKind;
    use crate::sync::{merge, tracker};

    let tmp = TempDir::new().unwrap();
    let mut db = crate::db::Db::open(tmp.path().join("tag_trg.db"), crate::db::OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    merge::ensure_sync_tables(db.conn()).unwrap();

    // 模拟历史旧库中不含 `name` 的旧触发器定义，验证 ensure_tracker_tables 会自动刷新
    db.conn()
        .execute_batch(
            "DROP TRIGGER IF EXISTS trg_sync_tag_meta_au;
             CREATE TRIGGER trg_sync_tag_meta_au AFTER UPDATE OF color, group_name ON tags
             WHEN (SELECT active FROM sync_suppress WHERE id = 1) = 0
             BEGIN
               INSERT INTO sync_change_log (entity_type, entity_id, field_name, action, aux_text, changed_at)
               VALUES ('tag_meta', lower(trim(NEW.name)), '__meta', 'upsert', NEW.name, 0);
             END;",
        )
        .unwrap();
    tracker::ensure_tracker_tables(db.conn()).unwrap();

    let tag_id = crate::db::tags::find_or_create(db.conn(), "旧风格").unwrap();
    db.conn()
        .execute(
            "UPDATE tags SET color = '#FF5A1F', group_name = '风格' WHERE id = ?1",
            [&tag_id],
        )
        .unwrap();
    let seq_before = tracker::max_change_seq(db.conn()).unwrap();

    // 仅重命名标签（颜色与分组不变）：应触发 trg_sync_tag_meta_au 并物化出新名称的 TagMetaSet
    db.conn()
        .execute("UPDATE tags SET name = '新赛博风格' WHERE id = ?1", [&tag_id])
        .unwrap();
    let seq_after = tracker::max_change_seq(db.conn()).unwrap();
    assert!(seq_after > seq_before, "重命名带颜色/分组的标签必须写入 sync_change_log");

    let mut clock = HlcClock::new("dev-tag");
    let mat = tracker::materialize_dirty_ops_scoped(
        db.conn(),
        "root_dummy",
        seq_before,
        seq_after,
        &mut clock,
        "dev-tag",
    )
    .unwrap();
    assert!(
        mat.ops.iter().any(|op| matches!(
            &op.kind,
            OpKind::TagMetaSet { tag_name, color, group_name }
                if tag_name == "新赛博风格"
                && color.as_deref() == Some("#FF5A1F")
                && group_name == "风格"
        )),
        "重命名带颜色/分组的标签必须生成对应的 TagMetaSet 同步操作，实际: {:?}",
        mat.ops
    );
}
