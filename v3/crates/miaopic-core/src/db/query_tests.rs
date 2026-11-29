//! 素材查询层单元测试。
//!
//! 用内存 SQLite + 手工构造数据，验证「跨表读」的正确性：
//! 文件夹子树过滤、孤儿统计、分页稳定性、路径拼接。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let db_path = tmp.path().join("q.db");
    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

/// 造一个根 + 两级子文件夹，返回其 ID。
struct Fixture {
    root: String,
    child: String,
    grandchild: String,
}

fn make_folders(db: &Db) -> Fixture {
    let root = crate::db::folders::create(db.conn(), None, "人像").unwrap();
    let child = crate::db::folders::create(db.conn(), Some(&root.id), "卧室").unwrap();
    let grandchild = crate::db::folders::create(db.conn(), Some(&child.id), "主卧").unwrap();
    Fixture {
        root: root.id,
        child: child.id,
        grandchild: grandchild.id,
    }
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

#[allow(clippy::too_many_arguments)]
fn add_asset(
    conn: &rusqlite::Connection,
    root_id: &str,
    name: &str,
    hash: &str,
    w: i64,
    h: i64,
    folders: &[&str],
) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    let ar = if w > 0 && h > 0 { w as f64 / h as f64 } else { 1.0 };
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,?6,?7,?8,'RGB',8,0,'','',0,0,0,?9,?9,'')",
        rusqlite::params![id, root_id, format!("images/{name}.png"), name, hash, w, h, ar, now],
    )
    .unwrap();
    for f in folders {
        conn.execute(
            "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1,?2,?3)",
            rusqlite::params![id, f, now],
        )
        .unwrap();
    }
    id
}

#[test]
fn folder_tree_nests_correctly_with_counts() {
    let (db, _tmp) = open_db();
    let fx = make_folders(&db);
    let root_id = add_root(db.conn());
    // 根文件夹 1 个，子 1 个，孙 2 个
    add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[&fx.root]);
    add_asset(db.conn(), &root_id, "b", "h2", 100, 100, &[&fx.child]);
    add_asset(db.conn(), &root_id, "c", "h3", 100, 100, &[&fx.grandchild]);
    add_asset(db.conn(), &root_id, "d", "h4", 100, 100, &[&fx.grandchild]);

    let tree = folder_tree(db.conn()).unwrap();
    assert_eq!(tree.len(), 1, "应只有一个根文件夹");
    let root = &tree[0];
    assert_eq!(root.name, "人像");
    assert_eq!(root.asset_count, 1, "直接素材数");
    assert_eq!(root.total_count, 4, "含子孙的总数");
    assert_eq!(root.children.len(), 1);

    let child = &root.children[0];
    assert_eq!(child.name, "卧室");
    assert_eq!(child.asset_count, 1);
    assert_eq!(child.total_count, 3);

    let grand = &child.children[0];
    assert_eq!(grand.name, "主卧");
    assert_eq!(grand.asset_count, 2);
    assert_eq!(grand.total_count, 2);
    assert!(grand.children.is_empty());
}

#[test]
fn multiple_root_folders_are_all_returned() {
    let (db, _tmp) = open_db();
    crate::db::folders::create(db.conn(), None, "A").unwrap();
    crate::db::folders::create(db.conn(), None, "B").unwrap();
    let tree = folder_tree(db.conn()).unwrap();
    assert_eq!(tree.len(), 2);
}

#[test]
fn folder_tree_on_empty_db_returns_empty() {
    let (db, _tmp) = open_db();
    assert!(folder_tree(db.conn()).unwrap().is_empty());
}

#[test]
fn query_by_folder_includes_descendants() {
    let (db, _tmp) = open_db();
    let fx = make_folders(&db);
    let root_id = add_root(db.conn());
    let a = add_asset(db.conn(), &root_id, "a", "h1", 100, 100, &[&fx.root]);
    let b = add_asset(db.conn(), &root_id, "b", "h2", 100, 100, &[&fx.child]);
    let c = add_asset(db.conn(), &root_id, "c", "h3", 100, 100, &[&fx.grandchild]);

    // 查根 → 应包含全部 3 个（子孙递归）
    let all = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(fx.root.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let ids: std::collections::HashSet<&str> = all.iter().map(|x| x.id.as_str()).collect();
    assert!(ids.contains(a.as_str()));
    assert!(ids.contains(b.as_str()));
    assert!(ids.contains(c.as_str()));
    assert_eq!(all.len(), 3);

    // 查子 → 应只含 b 与 c
    let sub = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(fx.child.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sub.len(), 2);

    // 查孙 → 只含 c
    let leaf = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some(fx.grandchild.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(leaf.len(), 1);
    assert_eq!(leaf[0].id, c);
}

#[test]
fn query_by_missing_folder_errors() {
    let (db, _tmp) = open_db();
    let err = query_assets(
        db.conn(),
        &AssetQuery {
            folder_id: Some("NOPE".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}
