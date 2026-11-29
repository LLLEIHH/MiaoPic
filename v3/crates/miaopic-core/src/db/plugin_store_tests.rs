use rusqlite::params;
use tempfile::TempDir;

use super::*;
use crate::db::{LibrarySession, OpenOptions};

fn seed_asset(session: &mut LibrarySession, id: &str) {
    let conn = session.db_mut().conn_mut();
    conn.execute(
        "INSERT OR IGNORE INTO library_roots
           (id, name, root_path, mode, is_offline, created_at, updated_at)
         VALUES ('root1', '测试库', 'D:/lib', 'managed', 0, 1, 1)",
        params![],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO assets
           (id, root_id, rel_path, file_name, ext, file_size, file_hash,
            natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
            rating, note, source_url, is_offline, is_trashed, imported_at, mtime_ms, updated_at)
         VALUES (?1, 'root1', 'a.png', 'a.png', 'png', 1024, 'h1',
                 800, 600, 1.333, 'RGB', 8,
                 0, '', '', 0, 0, 1, 1, 1)",
        params![id],
    )
    .unwrap();
}

#[test]
fn plugin_kv_roundtrip_and_isolation() {
    let tmp = TempDir::new().unwrap();
    let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    let conn = session.db().conn();

    assert_eq!(kv_get(conn, "plug.a", "api_key").unwrap(), None);

    kv_set(conn, "plug.a", "api_key", r#""secret-1""#).unwrap();
    kv_set(conn, "plug.a", "quality", "85").unwrap();
    kv_set(conn, "plug.b", "api_key", r#""other-secret""#).unwrap();

    assert_eq!(
        kv_get(conn, "plug.a", "api_key").unwrap().as_deref(),
        Some(r#""secret-1""#)
    );
    assert_eq!(
        kv_get(conn, "plug.b", "api_key").unwrap().as_deref(),
        Some(r#""other-secret""#)
    );

    // 覆盖写
    kv_set(conn, "plug.a", "quality", "92").unwrap();
    let list_a = kv_list(conn, "plug.a").unwrap();
    assert_eq!(list_a.len(), 2);
    assert_eq!(list_a[0].key, "api_key");
    assert_eq!(list_a[1].key, "quality");
    assert_eq!(list_a[1].value_json, "92");

    // 删除
    assert!(kv_delete(conn, "plug.a", "quality").unwrap());
    assert!(!kv_delete(conn, "plug.a", "quality").unwrap());
    assert_eq!(kv_list(conn, "plug.a").unwrap().len(), 1);
    assert_eq!(kv_list(conn, "plug.b").unwrap().len(), 1);
}

#[test]
fn plugin_kv_rejects_invalid_json_and_empty_ids() {
    let tmp = TempDir::new().unwrap();
    let session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    let conn = session.db().conn();

    let err = kv_set(conn, "plug.a", "bad", "{not-json").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);

    let err2 = kv_set(conn, "  ", "k", "1").unwrap_err();
    assert_eq!(err2.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn plugin_asset_meta_batch_upsert_query_and_cleanup() {
    let tmp = TempDir::new().unwrap();
    let mut session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();
    seed_asset(&mut session, "asset_1");

    let written = meta_set_batch(
        session.db_mut().conn_mut(),
        "miaopic.exif-ai-inspector",
        "asset_1",
        &[
            PluginMetaUpsert {
                meta_key: "exif.iso".into(),
                meta_value: "1600".into(),
                num_value: Some(1600.0),
            },
            PluginMetaUpsert {
                meta_key: "ai.prompt".into(),
                meta_value: "cyberpunk neon city".into(),
                num_value: None,
            },
        ],
    )
    .unwrap();
    assert_eq!(written, 2);

    // 另一插件写同一素材互不干扰
    meta_set_batch(
        session.db_mut().conn_mut(),
        "plug.other",
        "asset_1",
        &[PluginMetaUpsert {
            meta_key: "custom.score".into(),
            meta_value: "9.5".into(),
            num_value: Some(9.5),
        }],
    )
    .unwrap();
    kv_set(
        session.db().conn(),
        "miaopic.exif-ai-inspector",
        "auto_parse",
        "true",
    )
    .unwrap();

    let all = meta_list_for_asset(session.db().conn(), "asset_1", None).unwrap();
    assert_eq!(all.len(), 3);

    let only_exif = meta_list_for_asset(
        session.db().conn(),
        "asset_1",
        Some("miaopic.exif-ai-inspector"),
    )
    .unwrap();
    assert_eq!(only_exif.len(), 2);
    assert_eq!(only_exif[1].meta_key, "exif.iso");
    assert_eq!(only_exif[1].num_value, Some(1600.0));

    // 卸载清理只清目标插件，不伤及另一插件
    let report =
        cleanup_plugin_data(session.db_mut().conn_mut(), "miaopic.exif-ai-inspector").unwrap();
    assert_eq!(report.kv_deleted, 1);
    assert_eq!(report.meta_deleted, 2);

    let remaining = meta_list_for_asset(session.db().conn(), "asset_1", None).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].plugin_id, "plug.other");
}

#[test]
fn plugin_asset_meta_rejects_missing_asset() {
    let tmp = TempDir::new().unwrap();
    let mut session = LibrarySession::open(OpenOptions::new(tmp.path())).unwrap();

    let err = meta_set_batch(
        session.db_mut().conn_mut(),
        "plug.a",
        "missing_asset",
        &[PluginMetaUpsert {
            meta_key: "k".into(),
            meta_value: "v".into(),
            num_value: None,
        }],
    )
    .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}
