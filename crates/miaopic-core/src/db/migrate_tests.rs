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
    "asset_exif_metadata",
    "asset_video_metadata",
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
    // 新库也要跑完全部版本（v2..v17 在空库上幂等）
    assert_eq!(report.applied, (1..=CURRENT_SCHEMA_VERSION).collect::<Vec<_>>());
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
    assert_eq!(applied_versions(db.conn()).unwrap(), (1..=CURRENT_SCHEMA_VERSION).collect::<Vec<_>>());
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

#[test]
fn v16_migrates_legacy_exif_ai_plugin_meta_and_cleans_up() {
    let tmp = TempDir::new().unwrap();
    let mut db = Db::open(tmp.path().join("v16.db"), OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();

    // 模拟停留在 v15 的存量库，写入旧官方插件数据后重跑 v16
    db.conn_mut().pragma_update(None, "foreign_keys", "OFF").unwrap();
    db.conn_mut()
        .execute_batch(
            "DELETE FROM schema_migrations WHERE version >= 16;
             DROP TABLE IF EXISTS asset_exif_metadata;
             INSERT INTO library_roots (id,name,root_path,mode,is_offline,created_at,updated_at)
             VALUES ('r1','root','C:/tmp','managed',0,1,1);
             INSERT INTO assets (id,root_id,rel_path,file_name,ext,file_size,file_hash,natural_width,natural_height,aspect_ratio,color_mode,bit_depth,rating,note,source_url,is_offline,is_trashed,mtime_ms,imported_at,updated_at,hlc_ts)
             VALUES ('a1','r1','p.jpg','p.jpg','jpg',100,'h1',800,600,1.333,'RGB',8,0,'','',0,0,1,1,1,'');
             INSERT INTO plugin_asset_meta (asset_id,plugin_id,meta_key,meta_value,num_value,updated_at) VALUES
               ('a1','miaopic.exif-ai-inspector','exif.make','SONY',NULL,1),
               ('a1','miaopic.exif-ai-inspector','exif.model','ILCE-7M4',NULL,1),
               ('a1','miaopic.exif-ai-inspector','exif.iso','800',800.0,1),
               ('a1','miaopic.exif-ai-inspector','exif.fnumber','f/2.8',2.8,1),
               ('a1','miaopic.exif-ai-inspector','exif.exposure','1/250s',NULL,1),
               ('a1','miaopic.exif-ai-inspector','exif.focal_length','50mm',50.0,1),
               ('a1','miaopic.exif-ai-inspector','ai.model','flux_dev',NULL,1),
               ('a1','miaopic.exif-ai-inspector','ai.prompt','neon alley',NULL,1),
               ('a1','third.other','custom.key','keep_me',NULL,1);
             INSERT INTO plugin_kv (plugin_id,key,value_json,updated_at) VALUES
               ('miaopic.exif-ai-inspector','last','1',1),
               ('third.other','k','2',1);",
        )
        .unwrap();
    db.conn_mut().pragma_update(None, "foreign_keys", "ON").unwrap();

    let report = migrate(db.conn_mut()).unwrap();
    assert_eq!(report.before, 15);
    assert_eq!(report.after, CURRENT_SCHEMA_VERSION);
    assert!(report.applied.contains(&16));

    let exif = crate::db::exif_meta::get_exif_metadata(db.conn(), "a1")
        .unwrap()
        .expect("旧 exif.* 应回填至 asset_exif_metadata");
    assert_eq!(exif.make, "SONY");
    assert_eq!(exif.model, "ILCE-7M4");
    assert_eq!(exif.iso, Some(800));
    assert_eq!(exif.f_number, Some(2.8));
    assert!((exif.exposure_time_s.unwrap() - 0.004).abs() < 1e-6);
    assert_eq!(exif.exposure_label, "1/250s");
    assert_eq!(exif.focal_length_mm, Some(50.0));
    assert_eq!(exif.parser_version, 0);

    let ai = crate::db::ai_meta::get_ai_metadata(db.conn(), "a1")
        .unwrap()
        .expect("旧 ai.* 应回填至 asset_ai_metadata");
    assert_eq!(ai.base_model, "flux_dev");
    assert_eq!(ai.positive_prompt, "neon alley");

    let old_meta_cnt: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM plugin_asset_meta WHERE plugin_id = 'miaopic.exif-ai-inspector'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let other_meta_cnt: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM plugin_asset_meta WHERE plugin_id = 'third.other'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let old_kv_cnt: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM plugin_kv WHERE plugin_id = 'miaopic.exif-ai-inspector'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old_meta_cnt, 0);
    assert_eq!(other_meta_cnt, 1, "不得误删第三方插件数据");
    assert_eq!(old_kv_cnt, 0);
}

fn collect_explicit_index_names(conn: &Connection) -> std::collections::BTreeSet<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL ORDER BY name ASC")
        .unwrap();
    stmt.query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn collect_all_index_signatures(conn: &Connection) -> Vec<(String, String, Vec<String>, String)> {
    let mut tbl_stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name ASC")
        .unwrap();
    let tables: Vec<String> = tbl_stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();

    let mut out = Vec::new();
    for tbl in tables {
        let mut idx_stmt = conn.prepare(&format!("PRAGMA index_list(\"{tbl}\")")).unwrap();
        let idx_names: Vec<String> = idx_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for idx_name in idx_names {
            let mut info_stmt = conn.prepare(&format!("PRAGMA index_info(\"{idx_name}\")")).unwrap();
            let cols: Vec<String> = info_stmt
                .query_map([], |r| r.get::<_, Option<String>>(2))
                .unwrap()
                .map(|c| c.unwrap().unwrap_or_default())
                .collect();
            let sql_opt: Option<String> = conn
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [&idx_name],
                    |r| r.get(0),
                )
                .ok()
                .flatten();
            let where_clause = sql_opt
                .as_deref()
                .and_then(|s| {
                    let up = s.to_ascii_uppercase();
                    up.find(" WHERE ").map(|pos| {
                        s[pos + 7..]
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ")
                            .to_ascii_lowercase()
                    })
                })
                .unwrap_or_default();
            out.push((tbl.clone(), idx_name, cols, where_clause));
        }
    }
    out
}

#[test]
fn v18_drops_duplicate_indexes_and_matches_fresh_schema() {
    let tmp = TempDir::new().unwrap();

    // 1) 全新初始化数据库
    let mut fresh = Db::open(tmp.path().join("fresh.db"), OpenMode::ReadWrite).unwrap();
    let rep_fresh = migrate(fresh.conn_mut()).unwrap();
    assert_eq!(rep_fresh.after, CURRENT_SCHEMA_VERSION);
    let fresh_names = collect_explicit_index_names(fresh.conn());

    // 2) 模拟停留在 v17 且带有旧重复索引的存量升级库
    let mut upgraded = Db::open(tmp.path().join("upgraded.db"), OpenMode::ReadWrite).unwrap();
    migrate(upgraded.conn_mut()).unwrap();
    upgraded
        .conn_mut()
        .execute_batch(
            "DELETE FROM schema_migrations WHERE version >= 18;
             DROP INDEX IF EXISTS idx_indexed_ignored_root;
             CREATE INDEX IF NOT EXISTS idx_assets_file_hash ON assets(file_hash);
             CREATE INDEX IF NOT EXISTS idx_assets_root_rel ON assets(root_id, rel_path);
             CREATE INDEX IF NOT EXISTS idx_asset_folders_folder_asset ON asset_folders(folder_id, asset_id);
             CREATE INDEX IF NOT EXISTS idx_asset_tags_tag_asset ON asset_tags(tag_id, asset_id);
             CREATE INDEX IF NOT EXISTS idx_ignored_paths_root_time ON indexed_ignored_paths(root_id, ignored_at DESC);
             CREATE INDEX IF NOT EXISTS idx_assets_active_rating ON assets(rating DESC) WHERE is_trashed = 0 AND rating > 0;",
        )
        .unwrap();

    let rep_up = migrate(upgraded.conn_mut()).unwrap();
    assert_eq!(rep_up.before, 17);
    assert_eq!(rep_up.after, CURRENT_SCHEMA_VERSION);
    assert_eq!(rep_up.applied, (18..=CURRENT_SCHEMA_VERSION).collect::<Vec<_>>());

    let upgraded_names = collect_explicit_index_names(upgraded.conn());
    assert_eq!(
        fresh_names, upgraded_names,
        "全新初始化库与 v17 升级库必须拥有完全一致的索引集合"
    );

    for dropped in [
        "idx_assets_file_hash",
        "idx_assets_root_rel",
        "idx_asset_folders_folder_asset",
        "idx_asset_tags_tag_asset",
        "idx_ignored_paths_root_time",
        "idx_assets_active_rating",
    ] {
        assert!(!upgraded_names.contains(dropped), "重复索引 {dropped} 应已被 v18 移除");
    }

    // 3) 校验全库零重复列集索引（含 sqlite_autoindex_* 与显式索引）
    let mut seen = std::collections::HashMap::<(String, Vec<String>, String), String>::new();
    for (tbl, idx_name, cols, where_clause) in collect_all_index_signatures(fresh.conn()) {
        let key = (tbl.clone(), cols.clone(), where_clause.clone());
        if let Some(prev) = seen.insert(key, idx_name.clone()) {
            panic!(
                "表 {tbl} 存在重复索引：{prev} 与 {idx_name}（列={cols:?}, where={where_clause:?}）"
            );
        }
    }
}
