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

#[test]
fn fts_rowid_binds_to_assets_rowid_and_uses_rowid_index_for_delete() {
    let (db, _t) = open_db();
    let root = add_root(db.conn());
    let id1 = add_asset(db.conn(), &root, "alpha.png", "第一张");
    let id2 = add_asset(db.conn(), &root, "beta.png", "第二张");
    let id3 = add_asset(db.conn(), &root, "gamma.png", "第三张");

    // 制造 assets.rowid 间隙（删除 id1，再插 id4）
    db.conn()
        .execute("DELETE FROM assets WHERE id = ?1", [&id1])
        .unwrap();
    let id4 = add_asset(db.conn(), &root, "delta.png", "第四张");

    for (id, name, note) in [
        (&id2, "beta.png", "第二张"),
        (&id3, "gamma.png", "第三张"),
        (&id4, "delta.png", "第四张"),
    ] {
        insert_row(db.conn(), id, name, note, "").unwrap();
    }

    // 断言所有 assets_fts.rowid 严格等于 assets.rowid
    for id in [&id2, &id3, &id4] {
        let a_rowid: i64 = db
            .conn()
            .query_row("SELECT rowid FROM assets WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        let f_rowid: i64 = db
            .conn()
            .query_row(
                "SELECT rowid FROM assets_fts WHERE rowid = ?1 AND asset_id = ?2",
                rusqlite::params![a_rowid, id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(a_rowid, f_rowid, "assets_fts.rowid 必须严格对齐 assets.rowid");
    }

    // 验证按 rowid 删除走 FTS5 rowid 精确查找（VIRTUAL TABLE INDEX 0:=），
    // 对比按 UNINDEXED asset_id 删除的退化全表扫描（VIRTUAL TABLE INDEX 0:）。
    let plan_rowid: String = db
        .conn()
        .query_row(
            "EXPLAIN QUERY PLAN DELETE FROM assets_fts WHERE rowid = ?1",
            [2i64],
            |r| r.get(3),
        )
        .unwrap();
    let plan_unindexed: String = db
        .conn()
        .query_row(
            "EXPLAIN QUERY PLAN DELETE FROM assets_fts WHERE asset_id = ?1",
            [&id2],
            |r| r.get(3),
        )
        .unwrap();
    assert!(
        plan_rowid.contains("VIRTUAL TABLE INDEX 0:="),
        "按 rowid 删除应走 FTS5 rowid 精确查找 (0:=)，实际计划: {plan_rowid}"
    );
    assert!(
        !plan_unindexed.contains("0:="),
        "对照组按 UNINDEXED asset_id 应为全表扫描而非 0:=，实际计划: {plan_unindexed}"
    );

    // delete_row / delete_rows 在删 assets 前调用可精确清理
    delete_row(db.conn(), &id2).unwrap();
    db.conn()
        .execute("DELETE FROM assets WHERE id = ?1", [&id2])
        .unwrap();
    assert_eq!(indexed_count(db.conn()).unwrap(), 2);

    delete_rows(db.conn(), &[id3.clone(), id4.clone()]).unwrap();
    db.conn()
        .execute("DELETE FROM assets WHERE id IN (?1, ?2)", [&id3, &id4])
        .unwrap();
    assert_eq!(indexed_count(db.conn()).unwrap(), 0);
}

#[test]
fn migration_v6_realigns_legacy_misaligned_fts_rowids_and_lowercases_ext() {
    let tmp = tempfile::TempDir::new().unwrap();
    let path = tmp.path().join("legacy_v5.db");
    let mut db = Db::open(&path, OpenMode::ReadWrite).unwrap();

    db.conn_mut()
        .execute_batch(crate::db::migrate::BASELINE_SQL)
        .unwrap();
    db.conn_mut()
        .execute_batch(
            "INSERT INTO schema_migrations VALUES (1, 'baseline_core_schema', 0);
             INSERT INTO schema_migrations VALUES (2, 'assets_fts_jieba_tokens', 0);
             INSERT INTO schema_migrations VALUES (3, 'assets_hdr_type', 0);
             INSERT INTO schema_migrations VALUES (4, 'asset_annotations_table', 0);
             INSERT INTO schema_migrations VALUES (5, 'repair_isobmff_dimensions', 0);",
        )
        .unwrap();

    let root = add_root(db.conn());
    // 故意制造错位 rowid（assets.rowid = 42，assets_fts.rowid = 1）和大写扩展名 'PNG'
    let id = crate::db::ids::new_id();
    let now = crate::db::migrate::now_ms();
    db.conn()
        .execute(
            "INSERT INTO assets
             (rowid, id, root_id, rel_path, file_name, ext, file_size, file_hash,
              natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
              rating, note, source_url, is_offline, is_trashed, mtime_ms,
              imported_at, updated_at, hlc_ts)
             VALUES (42,?1,?2,'images/hero.PNG','hero.PNG','PNG',1,'h42',10,10,1.0,'RGB',8,0,'赛博灯光','',0,0,0,?3,?3,'')",
            rusqlite::params![id, root, now],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO assets_fts (rowid, asset_id, file_name, note, tags_text)
             VALUES (1, ?1, 'hero.PNG', '赛 博 灯光', '')",
            [&id],
        )
        .unwrap();

    // 白板节点也制造错位 rowid（board_nodes.rowid = 99，board_text_fts.rowid = 1）
    let board = crate::board::create_board(db.conn(), "旧白板", None, None).unwrap();
    db.conn()
        .execute(
            "INSERT INTO board_nodes
             (rowid, id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
             VALUES (99, 'bn99', ?1, NULL, 'text', NULL, 0, 0, 100, 100, 0, 'V', '{\"text\":\"极简构图\"}', ?2, '')",
            rusqlite::params![board.id, now],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO board_text_fts (rowid, node_id, board_id, content)
             VALUES (1, 'bn99', ?1, '极 简 构图')",
            [&board.id],
        )
        .unwrap();

    let report = crate::db::migrate::migrate(db.conn_mut()).unwrap();
    assert!(
        report.applied.contains(&6) && report.after == crate::db::migrate::CURRENT_SCHEMA_VERSION,
        "应应用 v6 并升至最新 schema，实际: {report:?}"
    );

    // 验证 v6 迁移后：assets.ext 已小写化，assets_fts 与 board_text_fts 的 rowid 全部严格对齐
    let ext: String = db
        .conn()
        .query_row("SELECT ext FROM assets WHERE id = ?1", [&id], |r| r.get(0))
        .unwrap();
    assert_eq!(ext, "png", "v6 应将历史大写 ext 规范为小写");

    let fts_rowid: i64 = db
        .conn()
        .query_row("SELECT rowid FROM assets_fts WHERE asset_id = ?1", [&id], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_rowid, 42, "v6 后 assets_fts.rowid 必须对齐 assets.rowid=42");

    let board_fts_rowid: i64 = db
        .conn()
        .query_row(
            "SELECT rowid FROM board_text_fts WHERE node_id = 'bn99'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(board_fts_rowid, 99, "v6 后 board_text_fts.rowid 必须对齐 board_nodes.rowid=99");
    assert_eq!(
        crate::board::search_board_text(db.conn(), "构图", None)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn vacuum_rowid_shift_is_detected_by_needs_rebuild_and_repaired() {
    let (mut db, _t) = open_db();
    let root = add_root(db.conn());
    let id1 = add_asset(db.conn(), &root, "first.png", "赛博城市");
    let id2 = add_asset(db.conn(), &root, "second.png", "极简建筑");
    insert_row(db.conn(), &id1, "first.png", "赛博城市", "").unwrap();
    insert_row(db.conn(), &id2, "second.png", "极简建筑", "").unwrap();

    // 删除第一条制造 rowid 空洞，随后手工 VACUUM 使第二条 assets.rowid 从 2 迁移到 1，
    // 而 assets_fts.rowid 仍留在 2（行数相同但 rowid 失配）。
    db.conn().execute("DELETE FROM assets WHERE id = ?1", [&id1]).unwrap();
    delete_row(db.conn(), &id1).unwrap();
    db.conn().execute_batch("VACUUM;").unwrap();

    assert!(
        needs_rebuild(db.conn()).unwrap(),
        "VACUUM 引起 rowid 错位后 needs_rebuild 必须返回 true"
    );

    // 调用安全封装 vacuum_and_reindex 应完整修复 rowid 对齐
    db.vacuum_and_reindex().unwrap();
    assert!(
        !needs_rebuild(db.conn()).unwrap(),
        "vacuum_and_reindex 后 assets_fts.rowid 必须严格重新对齐"
    );
    let expr = crate::search::fts::build_match_expr(&["极简".to_string()]).unwrap();
    assert_eq!(match_count(db.conn(), &expr), 1);
}
