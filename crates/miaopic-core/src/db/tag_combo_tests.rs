//! 组合筛选与计数一致性测试（Step 1.3）。
//!
//! 从 `tag_query_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 第一部分覆盖「单一维度的筛选语义」（标签 AND/OR、untagged、星级），
//! 本文件覆盖「多条件交集」与「list 与 count 必须一致」这两类
//! 组合正确性 —— 它们是最容易漏测、也最容易出 bug 的部分。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("combq.db");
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

fn add_asset(conn: &rusqlite::Connection, root_id: &str, name: &str, rating: i64) -> String {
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
    let tag_id = crate::db::tags::find_or_create(conn, tag_name).unwrap();
    conn.execute(
        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
        rusqlite::params![asset_id, tag_id, crate::db::migrate::now_ms()],
    )
    .unwrap();
}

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
    crate::db::tags::find_or_create(conn, name).unwrap()
}
// 组合条件（交集）
// ===========================================================================

#[test]
fn folder_and_tag_filters_are_intersected() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let folder = crate::db::folders::create(db.conn(), None, "人像").unwrap();

    let inside_tagged = add_asset(db.conn(), &root, "inside-tagged", 0);
    let inside_bare = add_asset(db.conn(), &root, "inside-bare", 0);
    let outside_tagged = add_asset(db.conn(), &root, "outside-tagged", 0);

    for id in [&inside_tagged, &inside_bare] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                rusqlite::params![id, folder.id, crate::db::migrate::now_ms()],
            )
            .unwrap();
    }
    attach_tag(db.conn(), &inside_tagged, "ui");
    attach_tag(db.conn(), &outside_tagged, "ui");

    let ui = tag_id(db.conn(), "ui");
    let got = names(
        db.conn(),
        &AssetQuery {
            folder_id: Some(folder.id),
            tag_ids: vec![ui],
            tag_mode: TagMatchMode::And,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["inside-tagged"], "文件夹与标签应取交集");
}

#[test]
fn folder_tag_and_rating_all_intersected() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let folder = crate::db::folders::create(db.conn(), None, "f").unwrap();

    let hit = add_asset(db.conn(), &root, "hit", 5);
    let low_rating = add_asset(db.conn(), &root, "low", 2);

    for id in [&hit, &low_rating] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                rusqlite::params![id, folder.id, crate::db::migrate::now_ms()],
            )
            .unwrap();
        attach_tag(db.conn(), id, "t");
    }

    let t = tag_id(db.conn(), "t");
    let got = names(
        db.conn(),
        &AssetQuery {
            folder_id: Some(folder.id),
            tag_ids: vec![t],
            tag_mode: TagMatchMode::And,
            min_rating: 4,
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["hit"], "三个条件应同时生效");
}

#[test]
fn trashed_assets_never_appear_under_any_filter() {
    // 基线条件：无论怎么筛，回收站素材都不该出现
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let a = add_asset(db.conn(), &root, "a", 5);
    attach_tag(db.conn(), &a, "t");
    db.conn()
        .execute("UPDATE assets SET is_trashed = 1 WHERE id = ?1", [&a])
        .unwrap();

    let t = tag_id(db.conn(), "t");
    let queries = [
        AssetQuery::default(),
        AssetQuery {
            tag_ids: vec![t.clone()],
            ..Default::default()
        },
        AssetQuery {
            min_rating: 1,
            ..Default::default()
        },
        AssetQuery {
            untagged: true,
            ..Default::default()
        },
    ];
    for q in queries {
        assert!(
            names(db.conn(), &q).is_empty(),
            "回收站素材不该出现在任何筛选结果里: {q:?}"
        );
    }
}

// ===========================================================================
// count 与 list 必须一致
// ===========================================================================

#[test]
fn count_matches_list_for_every_filter_shape() {
    // 这是 Step 1.2 那个 count_assets 漏改 bug 的回归防线：
    // 两边共用 build_spec，因此任何组合下都必须相等。
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let folder = crate::db::folders::create(db.conn(), None, "f").unwrap();

    let a = add_asset(db.conn(), &root, "a", 5);
    let b = add_asset(db.conn(), &root, "b", 3);
    let c = add_asset(db.conn(), &root, "c", 0);

    for id in [&a, &b] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                rusqlite::params![id, folder.id, crate::db::migrate::now_ms()],
            )
            .unwrap();
    }
    attach_tag(db.conn(), &a, "t1");
    attach_tag(db.conn(), &b, "t1");
    attach_tag(db.conn(), &c, "t2");

    let t1 = tag_id(db.conn(), "t1");
    let t2 = tag_id(db.conn(), "t2");

    let cases = vec![
        AssetQuery::default(),
        AssetQuery {
            folder_id: Some(folder.id.clone()),
            ..Default::default()
        },
        AssetQuery {
            tag_ids: vec![t1.clone()],
            ..Default::default()
        },
        AssetQuery {
            tag_ids: vec![t1.clone(), t2.clone()],
            tag_mode: TagMatchMode::Or,
            ..Default::default()
        },
        AssetQuery {
            tag_ids: vec![t1.clone(), t2.clone()],
            tag_mode: TagMatchMode::And,
            ..Default::default()
        },
        AssetQuery {
            untagged: true,
            ..Default::default()
        },
        AssetQuery {
            min_rating: 4,
            ..Default::default()
        },
        AssetQuery {
            folder_id: Some(folder.id.clone()),
            tag_ids: vec![t1.clone()],
            min_rating: 4,
            ..Default::default()
        },
        AssetQuery {
            only_orphans: true,
            ..Default::default()
        },
    ];

    for q in cases {
        let listed = query_assets(db.conn(), &q).unwrap().len() as i64;
        let counted = count_assets(db.conn(), &q).unwrap();
        assert_eq!(
            listed, counted,
            "list 与 count 必须一致（{q:?}）：list={listed} count={counted}"
        );
    }
}

#[test]
fn pagination_does_not_affect_count() {
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    for i in 0..5 {
        add_asset(db.conn(), &root, &format!("p{i}"), 0);
    }

    let q = AssetQuery {
        limit: Some(2),
        offset: Some(1),
        ..Default::default()
    };
    assert_eq!(query_assets(db.conn(), &q).unwrap().len(), 2);
    assert_eq!(count_assets(db.conn(), &q).unwrap(), 5, "count 忽略分页");
}

// ===========================================================================
// 多分组去重（EXISTS 方案的关键好处）
// ===========================================================================

#[test]
fn asset_in_two_matching_folders_appears_once() {
    // 用 JOIN 会返回两行，还必须 GROUP BY；EXISTS 天然去重。
    let (db, _tmp) = open_db();
    let root = add_root(db.conn());
    let f1 = crate::db::folders::create(db.conn(), None, "parent").unwrap();
    let f2 = crate::db::folders::create(db.conn(), Some(&f1.id), "child").unwrap();

    let a = add_asset(db.conn(), &root, "a", 0);
    for fid in [&f1.id, &f2.id] {
        db.conn()
            .execute(
                "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
                rusqlite::params![a, fid, crate::db::migrate::now_ms()],
            )
            .unwrap();
    }

    // 查父文件夹（含子）→ 该素材只应出现一次
    let got = names(
        db.conn(),
        &AssetQuery {
            folder_id: Some(f1.id),
            ..Default::default()
        },
    );
    assert_eq!(got, vec!["a"], "同一素材挂在父子两个文件夹下时应只出现一次");
}

#[test]
fn tag_match_mode_parse_roundtrip() {
    assert_eq!(TagMatchMode::parse("and").unwrap(), TagMatchMode::And);
    assert_eq!(TagMatchMode::parse("or").unwrap(), TagMatchMode::Or);
    assert_eq!(TagMatchMode::parse("").unwrap(), TagMatchMode::Or);
    assert!(TagMatchMode::parse("xor").is_err());
    assert_eq!(TagMatchMode::default(), TagMatchMode::Or);
}
