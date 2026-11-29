//! 素材详情与元信息写入的单元测试。
//!
//! 重点覆盖：详情字段完整、多文件夹、主色调排序、补丁的部分更新语义、
//! 标签增删、FTS 同步、越界校验。

use super::*;
use crate::db::{Db, OpenMode};

pub(super) fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("d.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

pub(super) fn add_root(conn: &Connection) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'主库','D:/lib',NULL,'indexed',0,?2,?2)",
        params![id, now],
    )
    .unwrap();
    id
}

pub(super) fn add_asset(conn: &Connection, root_id: &str, name: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',2048,?5,800,600,1.3333,'RGB',8,0,'','',0,0,?6,?6,?6,'')",
        params![id, root_id, format!("images/{name}.png"), name, format!("hash-{name}"), now],
    )
    .unwrap();
    id
}

pub(super) fn add_palette(conn: &Connection, asset_id: &str, rank: i64, hex: &str, ratio: f64) {
    conn.execute(
        "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
         VALUES (?1,?2,?3,50.0,10.0,-5.0,?4)",
        params![asset_id, rank, hex, ratio],
    )
    .unwrap();
}

#[test]
fn detail_returns_all_core_fields() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "photo");
    db.conn()
        .execute(
            "UPDATE assets SET rating = 4, note = '备注', source_url = 'https://x.com'
             WHERE id = ?1",
            [&id],
        )
        .unwrap();

    let d = asset_detail(db.conn(), &id).unwrap().expect("应查到详情");
    assert_eq!(d.file_name, "photo");
    assert_eq!(d.ext, "png");
    assert_eq!(d.file_size, 2048);
    assert_eq!((d.natural_width, d.natural_height), (800, 600));
    assert_eq!(d.rating, 4);
    assert_eq!(d.note, "备注");
    assert_eq!(d.source_url, "https://x.com");
    assert_eq!(d.color_mode, "RGB");
    assert_eq!(d.bit_depth, 8);
    assert_eq!(d.root_name, "主库");
    assert_eq!(d.abs_path, "D:/lib/images/photo.png");
    assert!(d.imported_at > 0);
}

#[test]
fn detail_of_missing_asset_is_none_not_error() {
    let (db, _tmp) = open_db();
    // 查一个不存在的 ID 应返回 None —— 这是正常竞态，不是异常
    assert!(asset_detail(db.conn(), "NOT_EXIST").unwrap().is_none());
}

#[test]
fn detail_includes_palettes_in_rank_order() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "p");
    // 故意乱序插入
    add_palette(db.conn(), &id, 2, "#0000FF", 0.2);
    add_palette(db.conn(), &id, 0, "#FF0000", 0.5);
    add_palette(db.conn(), &id, 1, "#00FF00", 0.3);

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert_eq!(d.palettes.len(), 3);
    assert_eq!(d.palettes[0].rank, 0);
    assert_eq!(d.palettes[0].hex, "#FF0000");
    assert!((d.palettes[0].ratio - 0.5).abs() < 1e-9);
    assert_eq!(d.palettes[2].rank, 2);
    assert_eq!(d.palettes[2].hex, "#0000FF");
}

#[test]
fn detail_includes_multi_folder_membership() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let b = crate::db::folders::create(db.conn(), Some(&a.id), "卧室").unwrap();
    let id = add_asset(db.conn(), &root, "m");

    for f in [&a.id, &b.id] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                params![id, f, now_ms()],
            )
            .unwrap();
    }

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert_eq!(d.folders.len(), 2);
    let names: Vec<&str> = d.folders.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"人像"));
    assert!(names.contains(&"卧室"));
}

#[test]
fn detail_with_no_palettes_or_folders_is_valid() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "bare");
    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert!(d.palettes.is_empty());
    assert!(d.folders.is_empty());
}

// ---------- update_meta ----------

#[test]
fn patch_with_only_rating_does_not_touch_note() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");
    db.conn()
        .execute("UPDATE assets SET note = '原备注' WHERE id = ?1", [&id])
        .unwrap();

    let patch = AssetMetaPatch {
        rating: Some(5),
        ..Default::default()
    };
    let n = update_meta(db.conn_mut(), std::slice::from_ref(&id), &patch).unwrap();
    assert_eq!(n, 1);

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert_eq!(d.rating, 5);
    assert_eq!(d.note, "原备注", "没传 note 就不能覆盖它");
}

#[test]
fn patch_with_only_note_does_not_touch_rating() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");
    db.conn()
        .execute("UPDATE assets SET rating = 3 WHERE id = ?1", [&id])
        .unwrap();

    let patch = AssetMetaPatch {
        note: Some("新备注".into()),
        ..Default::default()
    };
    update_meta(db.conn_mut(), std::slice::from_ref(&id), &patch).unwrap();

    let d = asset_detail(db.conn(), &id).unwrap().unwrap();
    assert_eq!(d.rating, 3, "没传 rating 就不能覆盖它");
    assert_eq!(d.note, "新备注");
}

#[test]
fn batch_rating_updates_all_ids() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let ids: Vec<String> = (0..5)
        .map(|i| add_asset(db.conn(), &root, &format!("a{i}")))
        .collect();

    let patch = AssetMetaPatch {
        rating: Some(4),
        ..Default::default()
    };
    let n = update_meta(db.conn_mut(), &ids, &patch).unwrap();
    assert_eq!(n, 5);

    for id in &ids {
        assert_eq!(asset_detail(db.conn(), id).unwrap().unwrap().rating, 4);
    }
}

#[test]
fn rating_out_of_range_is_rejected() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");

    for bad in [-1i64, 6, 100] {
        let patch = AssetMetaPatch {
            rating: Some(bad),
            ..Default::default()
        };
        let err = update_meta(db.conn_mut(), std::slice::from_ref(&id), &patch).unwrap_err();
        assert_eq!(
            err.code(),
            crate::error::ERR_INVALID_ARGS,
            "rating={bad} 应被拒绝"
        );
    }
}

#[test]
fn empty_patch_or_empty_ids_is_noop() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");

    // 空补丁
    assert_eq!(
        update_meta(db.conn_mut(), std::slice::from_ref(&id), &AssetMetaPatch::default()).unwrap(),
        0
    );
    // 空 ID 列表
    let patch = AssetMetaPatch {
        rating: Some(1),
        ..Default::default()
    };
    assert_eq!(update_meta(db.conn_mut(), &[], &patch).unwrap(), 0);
}

#[test]
fn add_tags_creates_and_reuses_tag_records() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a = add_asset(db.conn(), &root, "a");
    let b = add_asset(db.conn(), &root, "b");

    let patch = AssetMetaPatch {
        add_tags: vec!["卧室".into()],
        ..Default::default()
    };
    update_meta(db.conn_mut(), &[a.clone(), b.clone()], &patch).unwrap();

    // 两个素材共用一个标签记录（不是建两条）
    let tag_count: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tag_count, 1);

    let link_count: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(link_count, 2);
}

#[test]
fn add_same_tag_twice_is_idempotent() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");

    let patch = AssetMetaPatch {
        add_tags: vec!["重复".into()],
        ..Default::default()
    };
    update_meta(db.conn_mut(), std::slice::from_ref(&id), &patch).unwrap();
    update_meta(db.conn_mut(), std::slice::from_ref(&id), &patch).unwrap();

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "INSERT OR IGNORE 应保证幂等");
}

#[test]
fn remove_tags_deletes_link_but_keeps_tag_record() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            add_tags: vec!["临时".into()],
            ..Default::default()
        },
    )
    .unwrap();

    update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            remove_tags: vec!["临时".into()],
            ..Default::default()
        },
    )
    .unwrap();

    let links: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(links, 0);
    // 标签记录保留（其它素材可能还在用，且用户可能在标签管理里见到它）
    let tags: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tags, 1);
}

#[test]
fn removing_nonexistent_tag_is_not_an_error() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "x");

    let r = update_meta(
        db.conn_mut(),
        std::slice::from_ref(&id),
        &AssetMetaPatch {
            remove_tags: vec!["从来没加过".into()],
            ..Default::default()
        },
    );
    assert!(r.is_ok(), "移除不存在的标签不应报错");
}
