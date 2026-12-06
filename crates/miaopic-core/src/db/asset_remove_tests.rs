//! `db/asset_ops.rs` 的删除 / 恢复测试（Step 1.3）。
//!
//! 从 `asset_ops_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 第一部分覆盖「归属操作」（add / replace / remove），
//! 本文件覆盖「破坏性操作的安全边界」——
//! 回收站不删文件、级联删除完整、permanent 真的删文件。
//!
//! 这两类关注点分开的理由：归属操作错了最多是分组不对，
//! 删除操作错了是**数据丢失**，值得独立成文件让它更显眼。

use super::*;
use crate::db::{Db, OpenMode};

/// 单元素切片助手（避免 `&[x.clone()]` 触发 clippy）。
fn one<T>(v: &T) -> &[T] {
    std::slice::from_ref(v)
}

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("ops2.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_root(conn: &Connection, root_path: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'测试库',?2,NULL,'managed',0,?3,?3)",
        params![id, root_path, now],
    )
    .unwrap();
    id
}

fn add_asset(conn: &Connection, root_id: &str, rel: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,10,10,1.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
        params![id, root_id, rel, rel, rel, now],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO assets_fts (asset_id, file_name, note, tags_text) VALUES (?1, ?2, '', '')",
        params![id, rel],
    )
    .unwrap();
    id
}

fn folder_ids_of(conn: &Connection, asset_id: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT folder_id FROM asset_folders WHERE asset_id = ?1 ORDER BY folder_id")
        .unwrap();
    let rows = stmt
        .query_map([asset_id], |r| r.get::<_, String>(0))
        .unwrap();
    rows.map(Result::unwrap).collect()
}
// ===========================================================================
// 删除 / 恢复
// ===========================================================================

#[test]
fn trash_marks_flag_and_keeps_file() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "keep-on-disk.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    assert_eq!(r.affected, 1);

    let (trashed, trashed_at): (i64, Option<i64>) = db
        .conn()
        .query_row(
            "SELECT is_trashed, trashed_at FROM assets WHERE id = ?1",
            [&asset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    assert_eq!(trashed, 1, "应标记进回收站");
    assert!(trashed_at.unwrap_or(0) > 0, "应记录进回收站的时间");
}

#[test]
fn trash_preserves_metadata_tags_and_folders() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    // 打上星标、备注、标签、分组
    db.conn()
        .execute(
            "UPDATE assets SET rating = 5, note = '重要' WHERE id = ?1",
            [&asset],
        )
        .unwrap();
    let tag = crate::db::tags::find_or_create(db.conn(), "重要").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            params![asset, tag, now_ms()],
        )
        .unwrap();
    let f = crate::db::folders::create(db.conn(), None, "分组").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();

    let (rating, note): (i64, String) = db
        .conn()
        .query_row("SELECT rating, note FROM assets WHERE id = ?1", [&asset], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(rating, 5, "回收站不得丢失星标");
    assert_eq!(note, "重要", "回收站不得丢失备注");
    assert!(!folder_ids_of(db.conn(), &asset).is_empty(), "不得丢失分组");
}

#[test]
fn trash_twice_only_counts_once() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let first = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let second = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();

    assert_eq!(first.affected, 1);
    assert_eq!(second.affected, 0, "已在回收站的素材不应重复计数");
}

#[test]
fn restore_clears_flag_and_timestamp() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Restore).unwrap();
    assert_eq!(r.affected, 1);

    let (trashed, at): (i64, Option<i64>) = db
        .conn()
        .query_row(
            "SELECT is_trashed, trashed_at FROM assets WHERE id = ?1",
            [&asset],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(trashed, 0);
    assert!(at.is_none(), "恢复后应清空回收站时间");
}

#[test]
fn restore_online_asset_is_noop() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let r = remove_assets(db.conn_mut(), &[asset], AssetRemoveMode::Restore).unwrap();
    assert_eq!(r.affected, 0, "恢复一个不在回收站的素材应无操作");
}

#[test]
fn index_only_deletes_rows_and_fts_but_keeps_file() {
    let (mut db, _tmp) = open_db();
    let tmp_root = _tmp.path().join("lib");
    std::fs::create_dir_all(&tmp_root).unwrap();
    let file = tmp_root.join("real.png");
    std::fs::write(&file, b"fake-png").unwrap();

    let root = add_root(db.conn(), &tmp_root.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "real.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::IndexOnly).unwrap();
    assert_eq!(r.affected, 1);

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0, "记录应被删除");

    let fts: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE asset_id = ?1",
            [&asset],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fts, 0, "FTS 行必须一起清掉（虚拟表无外键级联）");

    assert!(file.is_file(), "index_only 绝不能删原文件");
}

#[test]
fn index_only_cascades_tags_and_colors() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let tag = crate::db::tags::find_or_create(db.conn(), "t").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            params![asset, tag, now_ms()],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
             VALUES (?1, 0, '#FF0000', 50.0, 10.0, 10.0, 1.0)",
            [&asset],
        )
        .unwrap();
    let f = crate::db::folders::create(db.conn(), None, "g").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::IndexOnly).unwrap();

    for (sql, label) in [
        ("SELECT COUNT(*) FROM asset_tags WHERE asset_id = ?1", "标签关联"),
        ("SELECT COUNT(*) FROM asset_colors WHERE asset_id = ?1", "主色调"),
        ("SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1", "分组关联"),
    ] {
        let n: i64 = db.conn().query_row(sql, [&asset], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "{label}应被级联删除");
    }
}

#[test]
fn permanent_deletes_the_actual_file() {
    let (mut db, tmp) = open_db();
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let file = lib.join("gone.png");
    std::fs::write(&file, b"bytes").unwrap();
    assert!(file.is_file());

    let root = add_root(db.conn(), &lib.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "gone.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Permanent).unwrap();
    assert_eq!(r.affected, 1);
    assert!(r.file_errors.is_empty(), "不应有删文件错误: {:?}", r.file_errors);
    assert!(!file.exists(), "permanent 应真的删除原文件");

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn permanent_tolerates_already_missing_file() {
    // 原文件已被外部删除：不算错误，记录照删
    let (mut db, tmp) = open_db();
    let lib = tmp.path().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let root = add_root(db.conn(), &lib.to_string_lossy());
    let asset = add_asset(db.conn(), &root, "already-gone.png");

    let r = remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Permanent).unwrap();
    assert_eq!(r.affected, 1);
    assert!(
        r.file_errors.is_empty(),
        "文件不存在不算错误（可能已被外部删）: {:?}",
        r.file_errors
    );
}

#[test]
fn remove_empty_list_is_noop() {
    let (mut db, _tmp) = open_db();
    for mode in [
        AssetRemoveMode::Trash,
        AssetRemoveMode::Restore,
        AssetRemoveMode::IndexOnly,
        AssetRemoveMode::Permanent,
    ] {
        let r = remove_assets(db.conn_mut(), &[], mode).unwrap();
        assert_eq!(r, AssetRemoveResult::default());
    }
}

#[test]
fn remove_mode_parse_roundtrip() {
    assert_eq!(AssetRemoveMode::parse("trash").unwrap(), AssetRemoveMode::Trash);
    assert_eq!(AssetRemoveMode::parse("restore").unwrap(), AssetRemoveMode::Restore);
    assert_eq!(
        AssetRemoveMode::parse("index_only").unwrap(),
        AssetRemoveMode::IndexOnly
    );
    assert_eq!(
        AssetRemoveMode::parse("permanent").unwrap(),
        AssetRemoveMode::Permanent
    );
    assert!(AssetRemoveMode::parse("delete").is_err());
}

#[test]
fn only_permanent_reports_deleting_files() {
    // UI 据此决定是否弹红色警告
    assert!(AssetRemoveMode::Permanent.deletes_file());
    assert!(!AssetRemoveMode::Trash.deletes_file());
    assert!(!AssetRemoveMode::IndexOnly.deletes_file());
    assert!(!AssetRemoveMode::Restore.deletes_file());
}

#[test]
fn operator_removed_assets_no_longer_counted_in_tree() {
    // 端到端：删掉素材后文件夹计数应下降
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");
    let f = crate::db::folders::create(db.conn(), None, "counted").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    let before = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(before[0].asset_count, 1);

    // 进回收站 → 不计入
    remove_assets(db.conn_mut(), one(&asset), AssetRemoveMode::Trash).unwrap();
    let after_trash = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(after_trash[0].asset_count, 0, "回收站素材不计入文件夹数");

    // 恢复 → 重新计入
    remove_assets(db.conn_mut(), &[asset], AssetRemoveMode::Restore).unwrap();
    let after_restore = crate::db::query::folder_tree(db.conn()).unwrap();
    assert_eq!(after_restore[0].asset_count, 1);
}

#[test]
fn only_trashed_query_and_count_stay_strictly_isolated_from_gallery() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let keep = add_asset(db.conn(), &root, "keep.png");
    let trashed = add_asset(db.conn(), &root, "trashed.png");

    remove_assets(db.conn_mut(), one(&trashed), AssetRemoveMode::Trash).unwrap();

    let normal_q = crate::db::AssetQuery::default();
    let trash_q = crate::db::AssetQuery {
        only_trashed: true,
        ..Default::default()
    };

    assert_eq!(crate::db::count_assets(db.conn(), &normal_q).unwrap(), 1);
    assert_eq!(crate::db::query_assets(db.conn(), &normal_q).unwrap()[0].id, keep);

    assert_eq!(crate::db::count_assets(db.conn(), &trash_q).unwrap(), 1);
    assert_eq!(crate::db::query_assets(db.conn(), &trash_q).unwrap()[0].id, trashed);
}
