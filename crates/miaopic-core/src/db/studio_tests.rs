//! MiaoPic v3 Studio 模块单元测试（批注 CRUD / 精确去重 / 库洞察 / 批量转码导出）。

use rusqlite::params;
use tempfile::TempDir;

use super::*;
use crate::db::annotations;
use crate::db::conn::{Db, OpenMode};
use crate::db::migrate;
use crate::db::query::{query_assets, AssetQuery, SortField, SortOrder};

fn setup_db() -> (TempDir, Db) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    migrate::migrate(db.conn_mut()).unwrap();
    db.conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', 'Main', ?1, 'managed', 0, 1000, 1000)",
            [tmp.path().to_string_lossy().to_string()],
        )
        .unwrap();
    (tmp, db)
}

#[allow(clippy::too_many_arguments)]
fn insert_asset(
    conn: &Connection,
    id: &str,
    name: &str,
    ext: &str,
    hash: &str,
    size: i64,
    w: i64,
    h: i64,
    rating: i64,
    imported: i64,
) {
    let ar = if h > 0 { w as f64 / h as f64 } else { 1.0 };
    conn.execute(
        "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                             natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                             hdr_type, rating, note, source_url, is_offline, is_trashed,
                             mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1, 'r1', ?2, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'RGB', 8, 'none', ?9, '', '', 0, 0, ?10, ?10, ?10, '')",
        params![id, name, ext, size, hash, w, h, ar, rating, imported],
    )
    .unwrap();
}

#[test]
fn annotations_crud_works() {
    let (_tmp, db) = setup_db();
    insert_asset(db.conn(), "a1", "hero.png", "png", "h1", 1024, 1920, 1080, 5, 100);

    let pin = annotations::add_annotation(db.conn(), "a1", 0.25, 0.75, "高光溢出需微调", Some("#38BDF8")).unwrap();
    assert_eq!(pin.asset_id, "a1");
    assert!((pin.x_norm - 0.25).abs() < 1e-6);

    let list = annotations::list_annotations(db.conn(), "a1").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].content, "高光溢出需微调");

    let updated = annotations::update_annotation(db.conn(), &pin.id, Some("已修正高光"), Some(0.5), None, None).unwrap();
    assert_eq!(updated.content, "已修正高光");
    assert!((updated.x_norm - 0.5).abs() < 1e-6);

    assert!(annotations::delete_annotation(db.conn(), &pin.id).unwrap());
    assert!(annotations::list_annotations(db.conn(), "a1").unwrap().is_empty());
}

#[test]
fn exact_duplicates_and_insights_work() {
    let (tmp, db) = setup_db();
    insert_asset(db.conn(), "a1", "low.jpg", "jpg", "same_hash", 500, 800, 600, 3, 100);
    insert_asset(db.conn(), "a2", "hi.jpg", "jpg", "same_hash", 2500, 3840, 2160, 5, 200);
    insert_asset(db.conn(), "a3", "unique.png", "png", "other_hash", 1200, 1080, 1920, 4, 300);

    let report = scan_duplicates(db.conn(), tmp.path(), "exact", 8, 50, false).unwrap();
    assert_eq!(report.group_count, 1);
    assert_eq!(report.redundant_count, 1);
    assert_eq!(report.total_reclaimable_bytes, 500);
    assert_eq!(report.groups[0].items[0].id, "a2");
    assert!(report.groups[0].items[0].recommended_keep);
    assert!(!report.groups[0].items[1].recommended_keep);

    let ins = library_insights(db.conn()).unwrap();
    assert_eq!(ins.total_assets, 3);
    assert_eq!(ins.total_bytes, 4200);
    assert_eq!(ins.duplicate_extra_count, 1);
    assert_eq!(ins.five_star_count, 1);
}

#[test]
fn sort_and_visual_facets_work() {
    let (_tmp, db) = setup_db();
    insert_asset(db.conn(), "a1", "zeta.png", "png", "h1", 500, 4000, 2000, 2, 100);
    insert_asset(db.conn(), "a2", "alpha.jpg", "jpg", "h2", 9000, 1000, 2000, 5, 200);
    insert_asset(db.conn(), "a3", "beta.png", "png", "h3", 1500, 1000, 1000, 4, 300);

    let by_name = query_assets(
        db.conn(),
        &AssetQuery {
            sort_field: SortField::FileName,
            sort_order: SortOrder::Asc,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(by_name[0].id, "a2");
    assert_eq!(by_name[1].id, "a3");
    assert_eq!(by_name[2].id, "a1");

    let by_res = query_assets(
        db.conn(),
        &AssetQuery {
            sort_field: SortField::Resolution,
            sort_order: SortOrder::Desc,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(by_res[0].id, "a1");

    let portrait_only = query_assets(
        db.conn(),
        &AssetQuery {
            orientation: Some("portrait".to_string()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(portrait_only.len(), 1);
    assert_eq!(portrait_only[0].id, "a2");

    let png_4k = query_assets(
        db.conn(),
        &AssetQuery {
            extensions: vec!["png".to_string()],
            min_width: Some(3840),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(png_4k.len(), 1);
    assert_eq!(png_4k[0].id, "a1");
}

#[test]
fn batch_transcode_export_resizes_and_converts() {
    let (tmp, db) = setup_db();
    let img_path = tmp.path().join("src.png");
    let mut img = image::RgbaImage::new(16, 8);
    for px in img.pixels_mut() {
        *px = image::Rgba([255, 90, 31, 255]);
    }
    img.save(&img_path).unwrap();
    insert_asset(db.conn(), "a1", "src.png", "png", "h1", 100, 16, 8, 5, 100);

    let out_dir = tmp.path().join("exported");
    let report = batch_transcode_export(
        db.conn(),
        &BatchExportReq {
            asset_ids: vec!["a1".to_string()],
            dest_dir: out_dir.to_string_lossy().to_string(),
            format: "webp".to_string(),
            quality: 88,
            max_edge: 8,
            rename_pattern: "{name}_{w}x{h}_{index}".to_string(),
        },
    )
    .unwrap();
    assert_eq!(report.exported, 1);
    assert_eq!(report.failed, 0);
    assert!(out_dir.join("src_16x8_001.webp").is_file());
}

#[test]
fn area_averaged_dhash_is_robust_across_resolutions_and_minor_shift() {
    use crate::media::decode::DecodedImage;

    let make_gradient = |w: u32, h: u32, shift_x: i32| -> DecodedImage {
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h {
            for x in 0..w {
                let fx = ((x as i32 + shift_x).clamp(0, w as i32 - 1) as f64) / (w as f64);
                let fy = (y as f64) / (h as f64);
                let r = (((fx * 0.7 + fy * 0.3) * 255.0) as u8).saturating_add(if (x + y) % 2 == 0 { 4 } else { 0 });
                let g = ((1.0 - fx * 0.5) * fy * 220.0) as u8;
                let b = ((fx * fx * 0.6 + (1.0 - fy) * 0.4) * 240.0) as u8;
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
        DecodedImage {
            width: w,
            height: h,
            rgba,
            has_alpha: false,
        }
    };

    let hi = make_gradient(256, 256, 0);
    let lo = make_gradient(64, 64, 0);
    let shifted = make_gradient(256, 256, 2);

    let h_hi = compute_dhash64(&hi) as u64;
    let h_lo = compute_dhash64(&lo) as u64;
    let h_shift = compute_dhash64(&shifted) as u64;

    assert!(
        (h_hi ^ h_lo).count_ones() <= 4,
        "面积平均 dHash 跨 4× 分辨率缩放汉明距离应极低，实际 {}",
        (h_hi ^ h_lo).count_ones()
    );
    assert!(
        (h_hi ^ h_shift).count_ones() <= 4,
        "面积平均 dHash 轻微平移汉明距离应极低，实际 {}",
        (h_hi ^ h_shift).count_ones()
    );
}

#[test]
fn large_library_over_10k_dedup_has_no_truncation_and_mih_bounds_cluster_diameter() {
    let (tmp, mut db) = setup_db();

    // 批量写入 10,500 张唯一素材（早年导入的 2 组重复/相似素材放在最老的位置，验证突破旧 10,000 截断）
    {
        let tx = db.conn_mut().transaction().unwrap();
        let mut stmt = tx
            .prepare(
                "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
                                     natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                                     hdr_type, rating, note, source_url, is_offline, is_trashed,
                                     mtime_ms, imported_at, updated_at, hlc_ts)
                 VALUES (?1, 'r1', ?2, ?2, 'png', 1024, ?3, ?4, 100, 100, 1.0, 'RGB', 8,
                         'none', 0, '', '', 0, 0, ?5, ?5, ?5, '')",
            )
            .unwrap();

        // 最老的两张精确重复素材（imported_at = 1, 2）
        stmt.execute(params!["old_dup_1", "old_dup_1.png", "exact_hash_beyond_10k", 0x1111_2222_3333_4444u64 as i64, 1i64])
            .unwrap();
        stmt.execute(params!["old_dup_2", "old_dup_2.png", "exact_hash_beyond_10k", 0x1111_2222_3333_4444u64 as i64, 2i64])
            .unwrap();

        // 最老的两张视觉相似素材（phash 汉明距离 = 5 <= 8，imported_at = 3, 4）
        let sim_base: u64 = 0xDEAD_BEEF_CAFE_0000;
        let sim_near: u64 = sim_base ^ 0b0001_0101_0001_0001; // 4 bits diff
        stmt.execute(params!["old_sim_1", "old_sim_1.png", "h_sim_1", sim_base as i64, 3i64])
            .unwrap();
        stmt.execute(params!["old_sim_2", "old_sim_2.png", "h_sim_2", sim_near as i64, 4i64])
            .unwrap();

        // 10,500 张较新的不重复背景素材（imported_at = 100..10600，伪随机 64-bit phash 分散分布）
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        for i in 0..10_500u64 {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            // 强制与 sim_base / exact 保持较大距离，避免随机碰撞干扰计数断言
            let ph = rng ^ (0xA5A5_5A5A_0000_0000u64 | (i << 1));
            let id = format!("bg_{i:05}");
            let name = format!("bg_{i:05}.png");
            let fh = format!("uniq_hash_{i:05}");
            let ts = (100 + i) as i64;
            stmt.execute(params![id, name, fh, ph as i64, ts]).unwrap();
        }
        drop(stmt);
        tx.commit().unwrap();
    }

    // 1. 精确去重必须突破 10,000 限制找到最老的 old_dup_1 / old_dup_2
    let exact_rep = scan_duplicates(db.conn(), tmp.path(), "exact", 8, 50, false).unwrap();
    assert_eq!(exact_rep.group_count, 1, "SQL 精确去重不得被 10k 截断");
    let exact_ids: Vec<&str> = exact_rep.groups[0].items.iter().map(|i| i.id.as_str()).collect();
    assert!(exact_ids.contains(&"old_dup_1") && exact_ids.contains(&"old_dup_2"));

    // 2. 4×16-bit MIH 相似聚类必须突破 10,000 限制找到最老的 old_sim_1 / old_sim_2
    let sim_rep = scan_duplicates(db.conn(), tmp.path(), "similar", 8, 50, false).unwrap();
    let found_sim_pair = sim_rep.groups.iter().any(|g| {
        let ids: Vec<&str> = g.items.iter().map(|i| i.id.as_str()).collect();
        ids.contains(&"old_sim_1") && ids.contains(&"old_sim_2")
    });
    assert!(found_sim_pair, "MIH 相似聚类必须突破 10k 限制找到最老的相似对");

    // 3. 簇直径限制验证：构造 A-6-B-6-C-6-D 单链（dist(A,D)=18 > max_diameter=12），严禁雪球式并入同簇
    let h_a: u64 = 0;
    let h_b: u64 = 0x0000_0000_0000_003F; // 6 bits from A
    let h_c: u64 = 0x0000_0000_0000_0FFF; // 6 bits from B, 12 from A
    let h_d: u64 = 0x0000_0000_0003_FFFF; // 6 bits from C, 18 from A
    let chain = vec![h_a, h_b, h_c, h_d];
    let clusters = cluster_similar_hashes(&chain, 8);
    for c in &clusters {
        for &u in c {
            for &v in c {
                assert!(
                    (chain[u] ^ chain[v]).count_ones() <= 12,
                    "簇内任意两点汉明距离不得超过直径上限 12，实际 {}（簇={c:?}）",
                    (chain[u] ^ chain[v]).count_ones()
                );
            }
        }
    }
    assert!(
        !clusters.iter().any(|c| c.contains(&0) && c.contains(&3)),
        "相距 18 bit 的链端 A 与 D 绝不得因单链雪球效应被并入同一相似簇"
    );

    // 4. u32 溢出保护验证（40,000 × 40,000 × 3 > u32::MAX，在 64 位平台上必须安全返回精确 usize）
    #[cfg(target_pointer_width = "64")]
    assert_eq!(checked_rgb_buffer_len(40_000, 40_000).unwrap(), 4_800_000_000usize);
}

#[test]
fn batch_transcode_export_ext_placeholder_does_not_duplicate_extension() {
    let (tmp, db) = setup_db();
    let img_path = tmp.path().join("hero.png");
    let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([40, 120, 220, 255]));
    img.save(&img_path).unwrap();
    insert_asset(db.conn(), "a_ext", "hero.png", "png", "hext", 100, 8, 8, 4, 100);

    let out_dir = tmp.path().join("exported_ext");
    let report = batch_transcode_export(
        db.conn(),
        &BatchExportReq {
            asset_ids: vec!["a_ext".to_string()],
            dest_dir: out_dir.to_string_lossy().to_string(),
            format: "webp".to_string(),
            quality: 90,
            max_edge: 0,
            rename_pattern: "{index}_{name}.{ext}".to_string(),
        },
    )
    .unwrap();
    assert_eq!(report.exported, 1);
    assert_eq!(report.failed, 0);
    assert!(
        out_dir.join("001_hero.webp").is_file(),
        "含 {{ext}} 模板不得生成 .webp.webp 双重扩展名"
    );
    assert!(!out_dir.join("001_hero.webp.webp").exists());
}
