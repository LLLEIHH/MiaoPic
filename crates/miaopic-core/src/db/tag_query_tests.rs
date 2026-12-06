//! 标签与星级筛选的查询层测试（Step 1.3）。
//!
//! 从 `query_tests2.rs` 独立出来：这一组覆盖的是 **`build_spec`
//! 的条件组合**，与「文件夹树 / 分页 / 字段映射」是不同关注点。
//!
//! 组合矩阵（这是最容易漏测的部分）：
//! - 标签 AND / OR × 单个 / 多个标签
//! - 标签筛选 × 文件夹筛选 × 星级筛选（三者取交集）
//! - `untagged` 与 `tagIds` 的互斥语义
//! - `query_assets` 与 `count_assets` 必须返回一致的计数

use super::*;
use crate::db::tags::find_or_create;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("tagq.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_root(conn: &rusqlite::Connection) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'测试库','D:/lib',NULL,'indexed',0,?2,?2)",
        rusqlite::params![id, now],
    )
    .unwrap();
    id
}

fn add_asset(
    conn: &rusqlite::Connection,
    root_id: &str,
    name: &str,
    rating: i64,
) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,10,10,1.0,'RGB',8,?6,'','',0,0,0,?7,?7,'')",
        rusqlite::params![id, root_id, format!("images/{name}.png"), name, name, rating, now],
    )
    .unwrap();
    id
}

fn attach_tag(conn: &rusqlite::Connection, asset_id: &str, tag_name: &str) {
    let tag_id = find_or_create(conn, tag_name).unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
        rusqlite::params![asset_id, tag_id, crate::db::migrate::now_ms()],
    )
    .unwrap();
}

/// 查出的素材名集合（便于断言，不关心 ULID 顺序）。
fn names(conn: &rusqlite::Connection, q: &AssetQuery) -> Vec<String> {
    let mut v: Vec<String> = query_assets(conn, q)
        .unwrap()
        .into_iter()
        .map(|c| c.file_name)
        .collect();
    v.sort();
    v
}

fn tag_id(conn: &rusqlite::Connection, name: &str) -> String {
    find_or_create(conn, name).unwrap()
}

// ===========================================================================
// 标签 OR / AND
// ===========================================================================

#[test]
fn tag_filter_or_returns_union() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let a = add_asset(db.conn(), &root, "a", 0);
    let b = add_asset(db.conn(), &root, "b", 0);
    let _c = add_asset(db.conn(), &root, "c", 0);

    attach_tag(db.conn(), &a, "ui");
    attach_tag(db.conn(), &b, "icon");
    // c 无标签

    let ui = tag_id(db.conn(), "ui");
    let icon = tag_id(db.conn(), "icon");

    let got = names(
        db.conn(),
        &AssetQuery {
            tag_ids: vec![ui, icon],
            tag_mode: TagMatchMode::Or,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["a", "b"], "OR 应返回并集");
}

#[test]
fn tag_filter_and_requires_all() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let both = add_asset(db.conn(), &root, "both", 0);
    let only_ui = add_asset(db.conn(), &root, "only-ui", 0);

    attach_tag(db.conn(), &both, "ui");
    attach_tag(db.conn(), &both, "dark");
    attach_tag(db.conn(), &only_ui, "ui");

    let ui = tag_id(db.conn(), "ui");
    let dark = tag_id(db.conn(), "dark");

    let got = names(
        db.conn(),
        &AssetQuery {
            tag_ids: vec![ui, dark],
            tag_mode: TagMatchMode::And,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["both"], "AND 必须同时带两个标签");
}

#[test]
fn tag_filter_single_tag_works_in_both_modes() {
    // 单个标签时 AND 与 OR 语义相同 —— 两条路径都要能跑通
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a = add_asset(db.conn(), &root, "a", 0);
    let _b = add_asset(db.conn(), &root, "b", 0);
    attach_tag(db.conn(), &a, "x");

    let x = tag_id(db.conn(), "x");
    for mode in [TagMatchMode::And, TagMatchMode::Or] {
        let got = names(
            db.conn(),
            &AssetQuery {
                tag_ids: vec![x.clone()],
                tag_mode: mode,
                ..Default::default()
            },
        );
        assert_eq!(got, vec!["a"], "单标签在 {mode:?} 下应返回同一结果");
    }
}

#[test]
fn tag_filter_and_with_missing_tag_returns_nothing() {
    // AND 里有一个不存在的标签 → 不可能满足
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a = add_asset(db.conn(), &root, "a", 0);
    attach_tag(db.conn(), &a, "real");

    let real = tag_id(db.conn(), "real");
    let got = names(
        db.conn(),
        &AssetQuery {
            tag_ids: vec![real, "no-such-tag-id".into()],
            tag_mode: TagMatchMode::And,
            ..Default::default()
        },
    );
    assert!(got.is_empty());
}

#[test]
fn empty_tag_ids_means_no_filter() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "a", 0);
    add_asset(db.conn(), &root, "b", 0);

    let got = names(
        db.conn(),
        &AssetQuery {
            tag_ids: Vec::new(),
            ..Default::default()
        },
    );
    assert_eq!(got.len(), 2, "空 tagIds 不应过滤");
}

// ===========================================================================
// untagged
// ===========================================================================

#[test]
fn untagged_returns_only_assets_without_any_tag() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    let tagged = add_asset(db.conn(), &root, "tagged", 0);
    add_asset(db.conn(), &root, "bare", 0);
    attach_tag(db.conn(), &tagged, "x");

    let got = names(
        db.conn(),
        &AssetQuery {
            untagged: true,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["bare"]);
}

// ===========================================================================
// 星级
// ===========================================================================

#[test]
fn min_rating_filters_inclusively() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());

    add_asset(db.conn(), &root, "r0", 0);
    add_asset(db.conn(), &root, "r3", 3);
    add_asset(db.conn(), &root, "r5", 5);

    let got = names(
        db.conn(),
        &AssetQuery {
            min_rating: 3,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["r3", "r5"], "minRating 应含边界值");
}

#[test]
fn zero_min_rating_means_no_filter() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "a", 0);
    add_asset(db.conn(), &root, "b", 5);

    let got = names(
        db.conn(),
        &AssetQuery {
            min_rating: 0,
            ..Default::default()
        },
    );
    assert_eq!(got.len(), 2);
}

// ===========================================================================
