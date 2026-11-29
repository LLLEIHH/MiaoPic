//! `db/tags.rs` 单元测试（Step 1.3）。
//!
//! 用真实 SQLite：标签的坑几乎全在**约束与排序**上
//! （`UNIQUE COLLATE NOCASE`、`ON DELETE CASCADE`、回收站过滤），
//! 这些只有真 schema 才会暴露。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("tags.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_root(conn: &Connection) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'测试库','D:/lib',NULL,'indexed',0,?2,?2)",
        params![id, now],
    )
    .unwrap();
    id
}

fn add_asset(conn: &Connection, root_id: &str, name: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,10,10,1.0,'RGB',8,0,'','',0,0,0,?6,?6,'')",
        params![id, root_id, format!("images/{name}.png"), name, name, now],
    )
    .unwrap();
    id
}

/// 建立标签与素材的关联。
fn attach(conn: &Connection, asset_id: &str, tag_id: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
        params![asset_id, tag_id, now_ms()],
    )
    .unwrap();
}

#[test]
fn find_or_create_reuses_case_insensitively() {
    let (db, _tmp) = open_db();

    let a = find_or_create(db.conn(), "UI").unwrap();
    let b = find_or_create(db.conn(), "ui").unwrap();
    let c = find_or_create(db.conn(), "  Ui  ").unwrap();

    assert_eq!(a, b, "大小写不同应复用同一个标签");
    assert_eq!(a, c, "首尾空白应被裁掉后比对");

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "不应产生重复标签");
}

#[test]
fn find_or_create_preserves_first_written_case() {
    let (db, _tmp) = open_db();

    find_or_create(db.conn(), "UI").unwrap();
    // 再用小写写入，不应改变已有写法
    find_or_create(db.conn(), "ui").unwrap();

    let name: String = db
        .conn()
        .query_row("SELECT name FROM tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "UI", "应保留首次写入时的大小写");
}

#[test]
fn find_or_create_rejects_empty_name() {
    let (db, _tmp) = open_db();
    assert_eq!(
        find_or_create(db.conn(), "").unwrap_err().code(),
        crate::error::ERR_INVALID_ARGS
    );
    assert_eq!(
        find_or_create(db.conn(), "   ").unwrap_err().code(),
        crate::error::ERR_INVALID_ARGS
    );
}

#[test]
fn list_tags_counts_only_non_trashed_assets() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let a1 = add_asset(db.conn(), &root, "a1");
    let a2 = add_asset(db.conn(), &root, "a2");
    let a3 = add_asset(db.conn(), &root, "a3");

    let tag = find_or_create(db.conn(), "UI").unwrap();
    for id in [&a1, &a2, &a3] {
        attach(db.conn(), id, &tag);
    }

    // 把 a3 放进回收站
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&a3])
        .unwrap();

    let tags = list_tags(db.conn()).unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(
        tags[0].asset_count, 2,
        "回收站里的素材不该计入标签使用数"
    );
}

#[test]
fn list_tags_orders_by_usage_then_name() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let a1 = add_asset(db.conn(), &root, "a1");
    let a2 = add_asset(db.conn(), &root, "a2");

    let hot = find_or_create(db.conn(), "hot").unwrap();
    let cold1 = find_or_create(db.conn(), "aaa").unwrap();
    let cold2 = find_or_create(db.conn(), "zzz").unwrap();

    // hot 用两次，其余零次
    attach(db.conn(), &a1, &hot);
    attach(db.conn(), &a2, &hot);
    let _ = (cold1, cold2);

    let tags = list_tags(db.conn()).unwrap();
    assert_eq!(tags[0].name, "hot", "使用次数最多的排最前");
    // 次数相同时按名称升序
    assert_eq!(tags[1].name, "aaa");
    assert_eq!(tags[2].name, "zzz");
}

#[test]
fn tags_of_asset_returns_sorted_refs() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "one");

    let t1 = find_or_create(db.conn(), "zebra").unwrap();
    let t2 = find_or_create(db.conn(), "apple").unwrap();
    attach(db.conn(), &asset, &t1);
    attach(db.conn(), &asset, &t2);

    let refs = tags_of_asset(db.conn(), &asset).unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0].name, "apple", "应按名称排序");
    assert_eq!(refs[1].name, "zebra");
}

#[test]
fn tags_of_asset_on_untagged_asset_is_empty() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "bare");

    assert!(tags_of_asset(db.conn(), &asset).unwrap().is_empty());
    assert!(tags_of_asset(db.conn(), "nonexistent").unwrap().is_empty());
}

#[test]
fn tagged_and_untagged_counts_are_consistent() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let a1 = add_asset(db.conn(), &root, "a1");
    let a2 = add_asset(db.conn(), &root, "a2");
    let _a3 = add_asset(db.conn(), &root, "a3");

    let tag = find_or_create(db.conn(), "x").unwrap();
    attach(db.conn(), &a1, &tag);
    attach(db.conn(), &a2, &tag);

    assert_eq!(tagged_asset_count(db.conn()).unwrap(), 2);
    assert_eq!(untagged_asset_count(db.conn()).unwrap(), 1);
    // 两者相加 = 在线素材总数
    let total: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE is_trashed = 0", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        tagged_asset_count(db.conn()).unwrap() + untagged_asset_count(db.conn()).unwrap(),
        total
    );
}

#[test]
fn multi_tag_asset_counted_once_as_tagged() {
    // 同一素材带两个标签时，tagged_asset_count 只应算 1（DISTINCT）
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "multi");

    let t1 = find_or_create(db.conn(), "a").unwrap();
    let t2 = find_or_create(db.conn(), "b").unwrap();
    attach(db.conn(), &asset, &t1);
    attach(db.conn(), &asset, &t2);

    assert_eq!(tagged_asset_count(db.conn()).unwrap(), 1);
}

#[test]
fn rename_tag_updates_all_assets() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "a");

    let tag = find_or_create(db.conn(), "old").unwrap();
    attach(db.conn(), &asset, &tag);

    rename_tag(db.conn(), &tag, "new").unwrap();

    let refs = tags_of_asset(db.conn(), &asset).unwrap();
    assert_eq!(refs[0].name, "new", "重命名应全局生效");
}

#[test]
fn rename_tag_rejects_conflict_to_avoid_silent_merge() {
    let (db, _tmp) = open_db();
    let a = find_or_create(db.conn(), "alpha").unwrap();
    let _b = find_or_create(db.conn(), "beta").unwrap();

    // 改成已存在的名字 → 拒绝（合并会丢失「两个概念」的信息）
    let err = rename_tag(db.conn(), &a, "beta").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
    assert!(err.to_string().contains("已存在"), "错误信息应可读: {err}");
}

#[test]
fn rename_tag_allows_same_name_case_change() {
    // 只改自己大小写不算冲突
    let (db, _tmp) = open_db();
    let t = find_or_create(db.conn(), "ui").unwrap();
    rename_tag(db.conn(), &t, "UI").unwrap();

    let name: String = db
        .conn()
        .query_row("SELECT name FROM tags WHERE id = ?1", [&t], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "UI");
}

#[test]
fn rename_tag_rejects_empty_and_unknown() {
    let (db, _tmp) = open_db();
    let t = find_or_create(db.conn(), "x").unwrap();

    assert_eq!(
        rename_tag(db.conn(), &t, "  ").unwrap_err().code(),
        crate::error::ERR_INVALID_ARGS
    );
    assert_eq!(
        rename_tag(db.conn(), "no-such", "y").unwrap_err().code(),
        crate::error::ERR_ASSET_NOT_FOUND
    );
}

#[test]
fn delete_tag_removes_links_but_keeps_assets() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "a");

    let tag = find_or_create(db.conn(), "tmp").unwrap();
    attach(db.conn(), &asset, &tag);

    let affected = delete_tag(db.conn(), &tag).unwrap();
    assert_eq!(affected, 1, "应报告解除了 1 个关联");

    // 素材必须还在
    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM assets WHERE id = ?1", [&asset], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1, "删除标签不得删除素材");
    assert!(tags_of_asset(db.conn(), &asset).unwrap().is_empty());
}

#[test]
fn delete_tag_cascades_asset_tags() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a1 = add_asset(db.conn(), &root, "a1");
    let a2 = add_asset(db.conn(), &root, "a2");

    let tag = find_or_create(db.conn(), "shared").unwrap();
    attach(db.conn(), &a1, &tag);
    attach(db.conn(), &a2, &tag);

    delete_tag(db.conn(), &tag).unwrap();

    let links: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM asset_tags", [], |r| r.get(0))
        .unwrap();
    assert_eq!(links, 0, "ON DELETE CASCADE 应清掉全部关联");
}

#[test]
fn delete_unknown_tag_errors() {
    let (db, _tmp) = open_db();
    assert_eq!(
        delete_tag(db.conn(), "nope").unwrap_err().code(),
        crate::error::ERR_ASSET_NOT_FOUND
    );
}

#[test]
fn prune_orphan_tags_removes_unused_only() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "a");

    let used = find_or_create(db.conn(), "used").unwrap();
    let _unused1 = find_or_create(db.conn(), "unused1").unwrap();
    let _unused2 = find_or_create(db.conn(), "unused2").unwrap();
    attach(db.conn(), &asset, &used);

    let pruned = prune_orphan_tags(db.conn()).unwrap();
    assert_eq!(pruned, 2, "应清掉 2 个空标签");

    let remaining = list_tags(db.conn()).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].name, "used");
}

#[test]
fn prune_after_asset_trash_keeps_tag_links() {
    // 素材进回收站时关联仍在（只是计数不计），因此标签不该被清
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "a");

    let tag = find_or_create(db.conn(), "keep").unwrap();
    attach(db.conn(), &asset, &tag);
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&asset])
        .unwrap();

    let pruned = prune_orphan_tags(db.conn()).unwrap();
    assert_eq!(pruned, 0, "回收站素材的标签仍被引用，不该清掉");
}

#[test]
fn color_is_null_by_default_and_returned_in_refs() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let asset = add_asset(db.conn(), &root, "a");

    let tag = find_or_create(db.conn(), "colored").unwrap();
    attach(db.conn(), &asset, &tag);
    assert!(tags_of_asset(db.conn(), &asset).unwrap()[0].color.is_none());

    db.conn()
        .execute("UPDATE tags SET color = '#FF0000' WHERE id = ?1", [&tag])
        .unwrap();
    let refs = tags_of_asset(db.conn(), &asset).unwrap();
    assert_eq!(refs[0].color.as_deref(), Some("#FF0000"));
}

#[test]
fn group_name_defaults_to_empty_string() {
    let (db, _tmp) = open_db();
    find_or_create(db.conn(), "g").unwrap();
    let tags = list_tags(db.conn()).unwrap();
    assert_eq!(tags[0].group_name, "", "当前不支持分组，应为空串");
}
