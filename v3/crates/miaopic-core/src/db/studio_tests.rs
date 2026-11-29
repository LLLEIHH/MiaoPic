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
