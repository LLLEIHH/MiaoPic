//! `db::fts` 测试：分词写入、索引重建、自检不变量。

use super::*;
use crate::db::{Db, OpenMode};

fn open_db() -> (Db, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("f.db"), OpenMode::ReadWrite).unwrap();
    crate::db::migrate::migrate(db.conn_mut()).unwrap();
    (db, tmp)
}

fn add_asset(conn: &Connection, root: &str, name: &str, note: &str) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash,
          natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
          rating, note, source_url, is_offline, is_trashed, mtime_ms,
          imported_at, updated_at, hlc_ts)
         VALUES (?1,?2,?3,?4,'png',1,?5,1,1,1.0,'RGB',8,0,?6,'',0,0,0,?7,?7,'')",
        rusqlite::params![id, root, format!("images/{name}"), name, id, note, now],
    )
    .unwrap();
    id
}

fn add_root(conn: &Connection) -> String {
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1,'库','D:/lib',NULL,'indexed',0,?2,?2)",
        rusqlite::params![id, now],
    )
    .unwrap();
    id
}

/// 直接对 FTS 做 MATCH（用 jieba 切好词后的查询串）。
fn match_count(conn: &Connection, expr: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH ?1",
        [expr],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn chinese_prefix_matches_long_phrase() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "赛博朋克风格");

    insert_row(db.conn(), &id, "a.png", "赛博朋克风格", "").unwrap();

    // ★ 这是 Step 1.4 的核心验收：接 jieba 前这里是 0
    let expr = crate::search::fts::build_match_expr(&["赛博朋克".to_string()]).unwrap();
    assert!(match_count(db.conn(), &expr) >= 1, "前缀词应能命中长短语");
}

#[test]
fn insert_row_is_idempotent() {
    // 重复写入不能产生多行（会让搜索结果出现重复卡片）
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "备注");

    for _ in 0..3 {
        insert_row(db.conn(), &id, "a.png", "备注", "").unwrap();
    }

    assert_eq!(indexed_count(db.conn()).unwrap(), 1);
}

#[test]
fn update_replaces_old_content() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "旧内容");

    insert_row(db.conn(), &id, "a.png", "旧内容", "").unwrap();
    insert_row(db.conn(), &id, "a.png", "新内容", "").unwrap();

    let old = crate::search::fts::build_match_expr(&["旧内容".to_string()]).unwrap();
    let new = crate::search::fts::build_match_expr(&["新内容".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &old), 0, "旧内容必须被清除");
    assert_eq!(match_count(db.conn(), &new), 1);
}

#[test]
fn tags_are_indexed_and_searchable() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "");

    insert_row(db.conn(), &id, "a.png", "", "卧室 暖色").unwrap();

    let expr = crate::search::fts::build_match_expr(&["卧室".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &expr), 1);
}

#[test]
fn empty_text_does_not_break_insert() {
    // 全空的素材也要能被索引（否则它永远搜不到，且行数自检会失败）
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "");

    insert_row(db.conn(), &id, "", "", "").unwrap();
    assert_eq!(indexed_count(db.conn()).unwrap(), 1);
}

#[test]
fn rebuild_index_covers_every_asset() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    for i in 0..5 {
        add_asset(db.conn(), &root, &format!("img{i}.png"), &format!("备注{i}"));
    }

    let n = rebuild_index(db.conn()).unwrap();
    assert_eq!(n, 5);
    assert_eq!(indexed_count(db.conn()).unwrap(), 5);
}

#[test]
fn rebuild_index_includes_tags() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "");

    // 造一个标签并关联
    let tag_id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO tags (id, group_name, name, color, created_at, updated_at)
             VALUES (?1,'','赛博',NULL,?2,?2)",
            rusqlite::params![tag_id, now],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1,?2,?3)",
            rusqlite::params![id, tag_id, now],
        )
        .unwrap();

    rebuild_index(db.conn()).unwrap();

    let expr = crate::search::fts::build_match_expr(&["赛博".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &expr), 1, "重建应包含标签文本");
}

#[test]
fn rebuild_is_idempotent() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    add_asset(db.conn(), &root, "a.png", "备注");

    let n1 = rebuild_index(db.conn()).unwrap();
    let n2 = rebuild_index(db.conn()).unwrap();
    assert_eq!(n1, n2);
    assert_eq!(indexed_count(db.conn()).unwrap(), 1, "重建不能翻倍");
}

#[test]
fn rebuild_on_empty_db_is_fine() {
    let (db, _t) = open_db();
    assert_eq!(rebuild_index(db.conn()).unwrap(), 0);
    assert_eq!(indexed_count(db.conn()).unwrap(), 0);
}

#[test]
fn needs_rebuild_detects_mismatch() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "");

    assert!(needs_rebuild(db.conn()).unwrap(), "未写 FTS 时应判定需重建");

    insert_row(db.conn(), &id, "a.png", "", "").unwrap();
    assert!(!needs_rebuild(db.conn()).unwrap(), "行数一致后不应再报");
}

#[test]
fn migration_v2_rebuilds_legacy_index() {
    // 模拟 v1 时代的索引：整串原文（jieba 切不出来）
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("legacy.db");
    let mut db = Db::open(&path, OpenMode::ReadWrite).unwrap();

    // 先只跑 v1（手工建表 + 写旧式索引）
    db.conn_mut().execute_batch(crate::db::migrate::BASELINE_SQL).unwrap();
    db.conn_mut()
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version INTEGER PRIMARY KEY, name TEXT NOT NULL, applied_at INTEGER NOT NULL);
             INSERT INTO schema_migrations VALUES (1, 'baseline_core_schema', 0);",
        )
        .unwrap();

    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "a.png", "赛博朋克风格");
    // 旧写法：原文直接进索引（不切词）
    db.conn()
        .execute(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES (?1, 'a.png', '赛博朋克风格', '')",
            [&id],
        )
        .unwrap();

    // 旧索引下，切词后的查询匹配不到
    let expr = crate::search::fts::build_match_expr(&["赛博朋克".to_string()]).unwrap();
    assert_eq!(
        match_count(db.conn(), &expr),
        0,
        "前置条件：旧索引必须匹配不到（否则这个测试没意义）"
    );

    // 跑迁移 v2
    crate::db::migrate::migrate(db.conn_mut()).unwrap();

    assert!(
        match_count(db.conn(), &expr) >= 1,
        "迁移 v2 后旧素材必须能被新式查询命中"
    );
    assert_eq!(indexed_count(db.conn()).unwrap(), 1, "重建不能产生重复行");
}

#[test]
fn fts_columns_isolate_cross_field_phrase_false_positives() {
    // 文件名末尾「主」与备注开头「图」分别写在独立列，不应跨列拼成短语「主 图」
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id = add_asset(db.conn(), &root, "主", "图");
    insert_row(db.conn(), &id, "主", "图", "").unwrap();

    let expr = crate::search::fts::build_match_expr(&["主图".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &expr), 0, "不应跨列产生虚假短语命中");
}

#[test]
fn tag_rename_and_delete_sync_fts_index() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let asset_id = add_asset(db.conn(), &root, "poster.png", "");
    let tag_id = crate::db::tags::find_or_create(db.conn(), "旧标签").unwrap();
    db.conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES (?1, ?2, 1)",
            rusqlite::params![asset_id, tag_id],
        )
        .unwrap();
    insert_row(db.conn(), &asset_id, "poster.png", "", "旧标签").unwrap();

    // 重命名标签后：旧词不再命中，新词立即可搜
    crate::db::tags::rename_tag(db.conn(), &tag_id, "新视觉").unwrap();
    let old_expr = crate::search::fts::build_match_expr(&["旧标签".to_string()]).unwrap();
    let new_expr = crate::search::fts::build_match_expr(&["新视觉".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &old_expr), 0, "旧标签名不应残留在 FTS");
    assert_eq!(match_count(db.conn(), &new_expr), 1, "新标签名应同步进 FTS");

    // 删除标签后：新词也同步清理
    crate::db::tags::delete_tag(db.conn(), &tag_id).unwrap();
    assert_eq!(match_count(db.conn(), &new_expr), 0, "删除标签后 FTS 应同步移除");
}
