//! `miaopic-mcp` 端到端测试：Streamable HTTP 鉴权、Origin 防护、Tools/Resources/Prompts 与实时变更回调。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;

use miaopic_ai::http::{send_request, HttpRequest};
use miaopic_core::agent_tools::{PermissionConfig, UiContextSnapshot};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::db::{migrate, Db, OpenMode};

use crate::{McpHttpServerHandle, McpRuntimeState};

fn make_temp_db() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("miaopic.db");
    let files_dir = tmp.path().join("files");
    std::fs::create_dir_all(&files_dir).unwrap();

    // 生成一张最小合法 1x1 PNG 文件用于 L2 看图测试
    let mut img = miaopic_core::media::DecodedImage::new_opaque(4, 4, vec![60; 4 * 4 * 4]).unwrap();
    for px in img.rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[30, 140, 240, 255]);
    }
    let webp_bytes = miaopic_core::media::resize::encode_webp(&img, 85);
    std::fs::write(files_dir.join("hero.webp"), &webp_bytes).unwrap();

    let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
    migrate(db.conn_mut()).unwrap();
    db.conn()
        .execute(
            "INSERT INTO library_roots (id, name, root_path, mode, is_offline, created_at, updated_at)
             VALUES ('r1', '主库', ?1, 'managed', 0, 10, 10)",
            [files_dir.to_string_lossy().as_ref()],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                 natural_width, natural_height, aspect_ratio, rating, note,
                                 source_url, is_offline, is_trashed, mtime_ms, imported_at, updated_at)
             VALUES ('a1', 'r1', 'hero.webp', 'hero.webp', 'webp', ?1, 'hh1',
                     4, 4, 1.0, 4, '赛博海报', '', 0, 0, 10, 10, 10)",
            [webp_bytes.len() as i64],
        )
        .unwrap();
    (tmp, db_path)
}

fn post_mcp(url: &str, token: Option<&str>, origin: Option<&str>, payload: &Value) -> (u16, Value) {
    let mut headers = vec![("Content-Type".into(), "application/json".into())];
    if let Some(t) = token {
        headers.push(("Authorization".into(), format!("Bearer {t}")));
    }
    if let Some(o) = origin {
        headers.push(("Origin".into(), o.into()));
    }
    let resp = send_request(&HttpRequest {
        method: "POST".into(),
        url: url.into(),
        headers,
        body: Some(serde_json::to_vec(payload).unwrap()),
        timeout_ms: 10_000,
    })
    .unwrap();
    let v = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
    (resp.status, v)
}

#[test]
fn http_mcp_server_end_to_end_auth_tools_resources_and_live_mutation() {
    let (tmp, db_path) = make_temp_db();
    let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
    state.set_library(Some(db_path), false);
    state.set_permissions(PermissionConfig::default());
    state.set_ui_context(UiContextSnapshot {
        desktop_online: true,
        active_view: "gallery".into(),
        selected_asset_ids: vec!["a1".into()],
        ..Default::default()
    });

    let mutation_hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&mutation_hits);
    state.set_mutation_hook(Some(Arc::new(move |_| {
        hits_c.fetch_add(1, Ordering::SeqCst);
    })));

    let disc_path = tmp.path().join("mcp-runtime.json");
    let token = "mp_mcp_test_secret_token_0123456789".to_string();
    let mut server =
        McpHttpServerHandle::start(0, token.clone(), Arc::clone(&state), Some(disc_path.clone()))
            .unwrap();
    assert!(disc_path.exists());

    // 1. 缺少 Bearer Token -> 401
    let (st_unauth, _) = post_mcp(&server.endpoint(), None, None, &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));
    assert_eq!(st_unauth, 401);

    // 2. 恶意跨站 Origin -> 403
    let (st_origin, _) = post_mcp(
        &server.endpoint(),
        Some(&token),
        Some("https://evil.example.com"),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
    );
    assert_eq!(st_origin, 403);

    // 3. initialize & tools/list
    let (st_init, init_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-03-26" } }),
    );
    assert_eq!(st_init, 200);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "miaopic-mcp");

    let (st_list, list_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    assert_eq!(st_list, 200);
    assert!(list_resp["result"]["tools"].as_array().unwrap().len() >= 20);

    // 4. L2 inspect_asset_image 返回 text + base64 image
    let (st_img, img_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "inspect_asset_image", "arguments": { "assetId": "a1", "maxEdge": 256 } }
        }),
    );
    assert_eq!(st_img, 200);
    let content = img_resp["result"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 2);
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/webp");

    // 5. 默认 strict_diff 下无 confirm_hook 时，外部 MCP 写工具（如 create_board）必须被阻断；
    //    安装确认回调后，审批通过才会落盘并触发 mutation_hook
    let (st_blocked, blocked_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 40,
            "method": "tools/call",
            "params": { "name": "create_board", "arguments": { "name": "未审批白板" } }
        }),
    );
    assert_eq!(st_blocked, 200);
    assert_eq!(blocked_resp["result"]["isError"], true);
    assert_eq!(mutation_hits.load(Ordering::SeqCst), 0);

    let confirm_hits = Arc::new(AtomicUsize::new(0));
    let ch_c = Arc::clone(&confirm_hits);
    state.set_confirm_hook(Some(Arc::new(move |_| {
        ch_c.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    })));

    let (st_b, b_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "create_board", "arguments": { "name": "AI 自动白板" } }
        }),
    );
    assert_eq!(st_b, 200);
    assert_eq!(b_resp["result"]["isError"], false);
    assert_eq!(confirm_hits.load(Ordering::SeqCst), 1);
    assert_eq!(mutation_hits.load(Ordering::SeqCst), 1);

    // 5b. 模拟审批期间撤权/切库：即使 confirm_hook 返回 true，write_guard 必须拦下写提交（B#7）
    let state_for_revoke = Arc::clone(&state);
    state.set_confirm_hook(Some(Arc::new(move |_| {
        let p = PermissionConfig {
            board: false,
            ..PermissionConfig::default()
        };
        state_for_revoke.set_permissions(p);
        Ok(true)
    })));
    let (st_revoked, revoked_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 41,
            "method": "tools/call",
            "params": { "name": "create_board", "arguments": { "name": "撤权后白板" } }
        }),
    );
    assert_eq!(st_revoked, 200);
    assert_eq!(revoked_resp["result"]["isError"], true);
    assert_eq!(mutation_hits.load(Ordering::SeqCst), 1);

    // 5c. 严格 Origin 校验：拒绝 Origin: null 与前缀伪装 http://localhost.evil.com（P0#8）
    for bad_origin in ["null", "http://localhost.evil.com", "https://127.0.0.1.evil.com"] {
        let (st_bad, _) = post_mcp(
            &server.endpoint(),
            Some(&token),
            Some(bad_origin),
            &json!({ "jsonrpc": "2.0", "id": 42, "method": "ping" }),
        );
        assert_eq!(st_bad, 403, "origin {bad_origin} must be rejected");
    }

    // 6. resources/read 读取实时选区
    let (st_res, res_resp) = post_mcp(
        &server.endpoint(),
        Some(&token),
        None,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "resources/read",
            "params": { "uri": "miaopic://ui/selection" }
        }),
    );
    assert_eq!(st_res, 200);
    let sel_text = res_resp["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(sel_text.contains("\"a1\""));

    server.stop();
    assert!(!disc_path.exists(), "停服后必须自动清理发现文件");
}
