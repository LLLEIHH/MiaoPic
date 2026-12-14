//! `agent_tools` 统一工具层集成测试：权限分级、只读拦截、白板编排、三级视觉与批次 Undo。

use std::sync::Arc;

use serde_json::json;
use tempfile::TempDir;

use crate::db::ai_audit::ActionSource;
use crate::db::{migrate, Db, OpenMode};

use super::*;

fn setup_test_library() -> (TempDir, std::path::PathBuf, String) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("miaopic.db");
    let img_dir = tmp.path().join("files");
    std::fs::create_dir_all(&img_dir).unwrap();
    let img_path = img_dir.join("sample.png");
    let png_bytes = crate::media::testdata::solid_png(64, 48, [40, 120, 220, 255]);
    std::fs::write(&img_path, &png_bytes).unwrap();

    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    db.conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('root1', '测试库', ?1, 'managed', 0, 100, 100)",
            [img_dir.to_string_lossy().as_ref()],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                 natural_width, natural_height, aspect_ratio, rating, note,
                                 source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
             VALUES ('asset1', 'root1', 'sample.png', 'sample.png', 'png', ?1, 'h1',
                     64, 48, 1.333, 2, '初始备注', '', 0, 0, 100, 100, 100)",
            [png_bytes.len() as i64],
        )
        .unwrap();
    (tmp, db_path, "asset1".to_string())
}

#[test]
fn metadata_update_board_mutate_and_batch_undo_roundtrip() {
    let (_tmp, db_path, asset_id) = setup_test_library();
    let perms = PermissionConfig::default();
    let ui = UiContextSnapshot {
        desktop_online: true,
        selected_asset_ids: vec![asset_id.clone()],
        ..Default::default()
    };
    let ctx = ToolContext {
        db_path: Some(&db_path),
        read_only: false,
        source: ActionSource::McpHttp,
        client_name: "TestAgent",
        permissions: &perms,
        ui_context: &ui,
        confirm_hook: Some(Arc::new(|_| Ok(true))),
    };

    // 1. 读取概览与实时 UI 上下文
    let ov = execute_tool(&ctx, "get_library_overview", json!({})).unwrap();
    assert_eq!(ov.data["counts"]["all"], 1);
    let ui_out = execute_tool(&ctx, "get_ui_context", json!({})).unwrap();
    assert_eq!(ui_out.data["selectedAssetIds"][0], "asset1");

    // 2. 更新标签与追加备注 -> 撤销后完整复原
    let upd = execute_tool(
        &ctx,
        "update_assets_metadata",
        json!({
            "assetIds": ["asset1"],
            "addTags": ["赛博朋克", "蓝调"],
            "rating": 5,
            "note": "AI补充说明",
            "noteMode": "append"
        }),
    )
    .unwrap();
    let batch_id = upd.data["batchId"].as_str().unwrap().to_string();
    let det = execute_tool(&ctx, "get_asset_details", json!({ "assetIds": ["asset1"] })).unwrap();
    assert_eq!(det.data["assets"][0]["detail"]["rating"], 5);
    assert!(det.data["assets"][0]["detail"]["note"].as_str().unwrap().contains("初始备注"));
    assert!(det.data["assets"][0]["detail"]["note"].as_str().unwrap().contains("AI补充说明"));

    execute_tool(&ctx, "undo_action_batch", json!({ "batchId": batch_id })).unwrap();
    let det_after = execute_tool(&ctx, "get_asset_details", json!({ "assetIds": ["asset1"] })).unwrap();
    assert_eq!(det_after.data["assets"][0]["detail"]["rating"], 2);
    assert_eq!(det_after.data["assets"][0]["detail"]["note"], "初始备注");

    // 3. L2 按需看图 + 局部裁切
    let img_out = execute_tool(
        &ctx,
        "inspect_asset_image",
        json!({
            "assetId": "asset1",
            "maxEdge": 128,
            "crop": { "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5 }
        }),
    )
    .unwrap();
    let rendered = img_out.image.expect("应返回图像字节");
    assert_eq!(rendered.mime_type, "image/webp");
    assert_eq!(rendered.width, 32);
    assert_eq!(rendered.height, 24);
    assert!(!rendered.bytes.is_empty());

    // 4. 新建白板、添加 Frame/Image/Text、排版并渲染白板预览图、然后撤销
    let b_out = execute_tool(&ctx, "create_board", json!({ "name": "测试灵感板" })).unwrap();
    let board_id = b_out.data["board"]["id"].as_str().unwrap().to_string();

    let m_out = execute_tool(
        &ctx,
        "mutate_board_nodes",
        json!({
            "boardId": board_id,
            "upserts": [
                { "id": "f1", "nodeType": "frame", "x": 0, "y": 0, "width": 500, "height": 320, "props": { "title": "配色参考" } },
                { "id": "i1", "parentId": "f1", "nodeType": "image", "assetId": "asset1", "x": 20, "y": 40, "width": 160, "height": 120 },
                { "id": "t1", "parentId": "f1", "nodeType": "text", "x": 220, "y": 40, "width": 200, "height": 90, "props": { "text": "高对比冷蓝色系" } }
            ]
        }),
    )
    .unwrap();
    let m_batch = m_out.data["batchId"].as_str().unwrap().to_string();

    let preview = execute_tool(
        &ctx,
        "render_board_preview",
        json!({ "boardId": board_id, "maxEdge": 512 }),
    )
    .unwrap();
    assert!(preview.image.unwrap().bytes.len() > 32);

    execute_tool(&ctx, "undo_action_batch", json!({ "batchId": m_batch })).unwrap();
    let contents = execute_tool(&ctx, "get_board_contents", json!({ "boardId": board_id })).unwrap();
    assert_eq!(contents.data["nodes"].as_array().unwrap().len(), 0);
}

#[test]
fn read_only_and_permission_guards_reject_writes() {
    let (_tmp, db_path, _asset_id) = setup_test_library();
    let perms = PermissionConfig {
        read: true,
        organize: false,
        board: false,
        generate_export: false,
        ..Default::default()
    };
    let ui = UiContextSnapshot::default();
    let ctx = ToolContext {
        db_path: Some(&db_path),
        read_only: false,
        source: ActionSource::McpStdio,
        client_name: "Test",
        permissions: &perms,
        ui_context: &ui,
        confirm_hook: None,
    };

    let err = execute_tool(&ctx, "create_folder", json!({ "name": "禁止创建" })).unwrap_err();
    assert!(err.to_string().contains("ERR_PERMISSION_DENIED"));

    let perms_all = PermissionConfig { generate_export: true, ..Default::default() };
    let ro_ctx = ToolContext {
        db_path: Some(&db_path),
        read_only: true,
        source: ActionSource::McpHttp,
        client_name: "Test",
        permissions: &perms_all,
        ui_context: &ui,
        confirm_hook: Some(Arc::new(|_| Ok(true))),
    };
    let ro_err = execute_tool(&ro_ctx, "create_folder", json!({ "name": "只读拦截" })).unwrap_err();
    assert!(ro_err.to_string().contains("ERR_READ_ONLY"));
}
