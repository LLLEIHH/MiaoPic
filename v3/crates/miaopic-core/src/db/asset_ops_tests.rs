//! `db/asset_ops.rs` 单元测试（Step 1.3）。
//!
//! 重点验证**破坏性操作的安全性**：
//! 回收站不删文件、级联删除完整、Permanent 模式真的删文件、
//! 以及「操作一半失败」不会留下半截状态。

use super::*;
use crate::db::{Db, OpenMode};

/// 单元素切片助手。
///
/// 用 `std::slice::from_ref` 而不是 `&[x.clone()]`：后者会触发 clippy 的
/// `cloned_ref_to_slice_refs`，而 clone 本身也是多余的。
fn one<T>(v: &T) -> &[T] {
    std::slice::from_ref(v)
}
fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("ops.db");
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
    // FTS 行（删除时必须一起清）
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
// 归属操作
// ===========================================================================

#[test]
fn assign_add_keeps_existing_folders() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let f1 = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let f2 = crate::db::folders::create(db.conn(), None, "风景").unwrap();

    assign_folders(
        db.conn_mut(),
        one(&asset),
        one(&f1.id),
        AssignMode::Add,
    )
    .unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f2.id), AssignMode::Add).unwrap();

    let got = folder_ids_of(db.conn(), &asset);
    assert_eq!(got.len(), 2, "add 模式应保留原有归属（一图多分组）");
    assert!(got.contains(&f1.id) && got.contains(&f2.id));
}

#[test]
fn assign_replace_clears_then_writes() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let f1 = crate::db::folders::create(db.conn(), None, "old").unwrap();
    let f2 = crate::db::folders::create(db.conn(), None, "new").unwrap();

    assign_folders(db.conn_mut(), one(&asset), one(&f1.id), AssignMode::Add).unwrap();
    assign_folders(
        db.conn_mut(),
        one(&asset),
        one(&f2.id),
        AssignMode::Replace,
    )
    .unwrap();

    let got = folder_ids_of(db.conn(), &asset);
    assert_eq!(got, vec![f2.id], "replace 应只留下新文件夹");
}

#[test]
fn assign_replace_with_empty_list_moves_to_orphan() {
    // replace + 空数组 = 全部移出（移入未分类）
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let f = crate::db::folders::create(db.conn(), None, "somewhere").unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    assign_folders(db.conn_mut(), one(&asset), &[], AssignMode::Replace).unwrap();

    assert!(
        folder_ids_of(db.conn(), &asset).is_empty(),
        "空 replace 应让素材变成未分类"
    );
}

#[test]
fn assign_remove_keeps_other_folders() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    let f1 = crate::db::folders::create(db.conn(), None, "keep").unwrap();
    let f2 = crate::db::folders::create(db.conn(), None, "drop").unwrap();

    assign_folders(
        db.conn_mut(),
        one(&asset),
        &[f1.id.clone(), f2.id.clone()],
        AssignMode::Add,
    )
    .unwrap();
    assign_folders(db.conn_mut(), one(&asset), one(&f2.id), AssignMode::Remove)
        .unwrap();

    let got = folder_ids_of(db.conn(), &asset);
    assert_eq!(got, vec![f1.id], "remove 只移除指定文件夹");
}

#[test]
fn assign_add_is_idempotent() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");
    let f = crate::db::folders::create(db.conn(), None, "dup").unwrap();

    let first =
        assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();
    let second =
        assign_folders(db.conn_mut(), one(&asset), one(&f.id), AssignMode::Add).unwrap();

    assert_eq!(first, 1);
    assert_eq!(second, 0, "重复加入应无变化");
    assert_eq!(folder_ids_of(db.conn(), &asset).len(), 1);
}

#[test]
fn assign_rejects_unknown_folder_before_writing() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");
    let good = crate::db::folders::create(db.conn(), None, "good").unwrap();

    // 一个好 + 一个坏 → 整体失败，不能写一半
    let err = assign_folders(
        db.conn_mut(),
        one(&asset),
        &[good.id.clone(), "no-such-folder".into()],
        AssignMode::Add,
    )
    .unwrap_err();

    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
    assert!(
        folder_ids_of(db.conn(), &asset).is_empty(),
        "校验失败时不该写入任何关联"
    );
}

#[test]
fn assign_rejects_empty_folder_list_for_add_and_remove() {
    let (mut db, _tmp) = open_db();
    let root = add_root(db.conn(), "D:/lib");
    let asset = add_asset(db.conn(), &root, "a.png");

    for mode in [AssignMode::Add, AssignMode::Remove] {
        let err = assign_folders(db.conn_mut(), one(&asset), &[], mode).unwrap_err();
        assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
    }
}

#[test]
fn assign_empty_asset_list_is_noop() {
    let (mut db, _tmp) = open_db();
    let f = crate::db::folders::create(db.conn(), None, "x").unwrap();
    assert_eq!(
        assign_folders(db.conn_mut(), &[], one(&f.id), AssignMode::Add).unwrap(),
        0
    );
}

#[test]
fn assign_mode_parse_roundtrip() {
    assert_eq!(AssignMode::parse("add").unwrap(), AssignMode::Add);
    assert_eq!(AssignMode::parse("replace").unwrap(), AssignMode::Replace);
    assert_eq!(AssignMode::parse("remove").unwrap(), AssignMode::Remove);
    assert!(AssignMode::parse("move").is_err());
}

