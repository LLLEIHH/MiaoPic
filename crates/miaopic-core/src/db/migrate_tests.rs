//! `db/migrate.rs` 单元测试（按红线 8 拆出独立测试文件）。

use super::*;
use crate::db::conn::{Db, OpenMode};
use tempfile::TempDir;

/// 迁移后必须存在的业务表（对应 schema.sql 的 12 个分组）
const REQUIRED_TABLES: &[&str] = &[
    "schema_migrations",
    "library_roots",
    "assets",
    "folders",
    "asset_folders",
    "tags",
    "asset_tags",
    "asset_colors",
    "smart_folders",
    "boards",
    "board_nodes",
    "plugin_kv",
    "plugin_asset_meta",
    "asset_annotations",
    "ai_action_batches",
    "ai_action_ops",
    "asset_lineage",
    "ai_library_prefs",
    "asset_embeddings",
    "asset_embeddings_v2",
    "ai_chat_sessions",
    "ai_chat_messages",
    "comfy_workflow_templates",
    "asset_ai_metadata",
    "asset_loras",
    "asset_stacks",
    "asset_stack_items",
    "ai_change_proposals",
    "ai_suggested_tags",
    "reference_packs",
    "reference_pack_items",
    "watch_inboxes",
    "sync_state",
    "assets_fts",
    "board_text_fts",
];

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE name=?1 AND type IN ('table','view')",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

#[test]
fn fresh_db_migrates_to_current_version() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("m.db"), OpenMode::ReadWrite).unwrap();

    let report = migrate(db.conn_mut()).unwrap();
    assert_eq!(report.before, 0);
    assert_eq!(report.after, CURRENT_SCHEMA_VERSION);
    assert!(report.changed());
    // 新库也要跑完全部版本（v2..v15 在空库上幂等）
    assert_eq!(report.applied, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
}

#[test]
fn all_schema_tables_exist_after_migration() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("t.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    for t in REQUIRED_TABLES {
        assert!(table_exists(db.conn(), t), "缺少表: {t}");
    }
}

#[test]
fn migration_is_idempotent() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("i.db"), OpenMode::ReadWrite).unwrap();

    let first = migrate(db.conn_mut()).unwrap();
    assert!(first.changed());

    let second = migrate(db.conn_mut()).unwrap();
    assert!(!second.changed(), "重复迁移不应再应用任何版本");
    assert_eq!(second.before, CURRENT_SCHEMA_VERSION);
    assert_eq!(second.after, CURRENT_SCHEMA_VERSION);
    assert!(second.applied.is_empty());

    // 版本记录不得重复插入
    assert_eq!(applied_versions(db.conn()).unwrap(), vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
}

#[test]
fn migration_preserves_existing_data() {
    let tmp = TempDir::new().unwrap();
    let p = tmp.path().join("keep.db");
    let mut db = Db::open(&p, OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    db.conn_mut()
        .execute(
            "INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r1','主库','C:/x','managed',0,1,1)",
            [],
        )
        .unwrap();

    let again = migrate(db.conn_mut()).unwrap();
    assert!(!again.changed());

    let n: i64 = db
        .conn()
        .query_row("SELECT COUNT(*) FROM library_roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "重复迁移不得丢数据");
}

#[test]
fn foreign_keys_are_on_after_migration() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("fk.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    assert!(db.is_foreign_keys_on().unwrap(), "迁移后外键必须恢复开启");
}

#[test]
fn foreign_key_violation_is_rejected() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("v.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    // root_id 指向不存在的 library_roots -> 必须被外键拦截
    let err = db
        .conn_mut()
        .execute(
            "INSERT INTO assets
             (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,
              aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,
              mtime_ms,imported_at,updated_at,hlc_ts)
             VALUES ('a1','no-such-root','x.png','x.png','png',1,'h',1,1,1.0,'RGB',8,0,'','',0,0,0,1,1,'')",
            [],
        )
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("foreign key"),
        "应触发外键约束，实际: {err}"
    );
}

#[test]
fn fts_tables_are_usable_after_migration() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("f.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    db.conn_mut()
        .execute(
            "INSERT INTO assets_fts (asset_id, file_name, note, tags_text)
             VALUES ('a1','详情页-主图.png','电商详情页 灯光 白底','标签A')",
            [],
        )
        .unwrap();

    let hit: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM assets_fts WHERE assets_fts MATCH '灯光'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hit, 1, "FTS5 应当能检索中文内容");
}

#[test]
fn partial_indexes_and_views_exist() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("idx.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    let idx: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name LIKE 'idx_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(idx >= 14, "schema.sql 定义了多个索引，实际只有 {idx} 个");

    // 确认 v7 新增高 ROI 索引均已就位且冗余 idx_folders_path 已删除
    for required in [
        "idx_assets_trashed",
        "idx_assets_imported_id",
        "idx_assets_size",
        "idx_assets_unhashed",
        "idx_boards_folder",
        "idx_folders_parent_sort",
    ] {
        let exists: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [required],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 1, "缺少 v7 性能索引: {required}");
    }
    for redundant_name in ["idx_folders_path", "idx_assets_imported"] {
        let redundant: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [redundant_name],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(redundant, 0, "冗余索引 {redundant_name} 应已移除");
    }
}

#[test]
fn verify_foreign_keys_passes_on_clean_db() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("c.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    verify_foreign_keys(db.conn()).unwrap();
}

#[test]
fn v14_creates_proposals_and_suggested_tags_tables() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("v14.db"), OpenMode::ReadWrite).unwrap();
    let report = migrate(db.conn_mut()).unwrap();
    assert_eq!(report.after, CURRENT_SCHEMA_VERSION);
    assert!(report.after >= 14);

    for tbl in ["ai_change_proposals", "ai_suggested_tags"] {
        let cnt: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [tbl],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 1, "缺少 v14 表: {tbl}");
    }
    for idx in ["idx_proposals_status_time", "idx_suggested_tags_status"] {
        let cnt: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [idx],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 1, "缺少 v14 索引: {idx}");
    }
}

#[test]
fn v15_creates_reference_packs_and_watch_inboxes_tables() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("v15.db"), OpenMode::ReadWrite).unwrap();
    let report = migrate(db.conn_mut()).unwrap();
    assert_eq!(report.after, CURRENT_SCHEMA_VERSION);
    assert!(report.after >= 15);

    for tbl in ["reference_packs", "reference_pack_items", "watch_inboxes"] {
        let cnt: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [tbl],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 1, "缺少 v15 表: {tbl}");
    }
    for idx in [
        "idx_ref_packs_board",
        "idx_ref_packs_updated",
        "idx_ref_pack_items_pack",
        "idx_watch_inboxes_enabled",
    ] {
        let cnt: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [idx],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cnt, 1, "缺少 v15 索引: {idx}");
    }
}
