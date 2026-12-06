//! `miaopic-plugin-sdk` 单元测试：使用内存双向流验证完整 JSON-RPC 2.0 往返与错误处理。

use std::io::Cursor;

use serde_json::{json, Value};

use crate::{ActionContext, ActionOutcome, HostClient, MetaEntry, PluginApp, RPC_ERR_PERMISSION_DENIED};

#[test]
fn plugin_app_dispatches_action_calls_host_rpc_and_sends_progress() {
    // 模拟宿主发出的 1 条初始请求 + 2 条对插件 RPC 的回复
    let inbound = format!(
        "{}\n{}\n{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "action.run",
            "params": {
                "pluginId": "test.sdk",
                "actionId": "tag-size",
                "assetIds": ["a1"],
                "placement": "inspector",
                "settings": { "labelPrefix": "SIZE" },
                "options": {}
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 100,
            "result": [{
                "id": "a1",
                "fileName": "hero.png",
                "ext": "png",
                "fileHash": "abcd",
                "fileSize": 1024,
                "naturalWidth": 1920,
                "naturalHeight": 1080,
                "aspectRatio": 1.777,
                "absPath": "C:/demo/hero.png",
                "isOffline": false
            }]
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 101,
            "result": { "written": 1 }
        })
    );

    let app = PluginApp::<Cursor<Vec<u8>>, Vec<u8>>::with_io_types().action(
        "tag-size",
        |ctx: &mut ActionContext<'_, Cursor<Vec<u8>>, Vec<u8>>| {
            let prefix = ctx.setting_str("labelPrefix").unwrap_or("S").to_string();
            let details = ctx.host.get_asset_details(&ctx.asset_ids)?;
            assert_eq!(details.len(), 1);
            ctx.host.report_progress(Some(50.0), "writing meta");
            let w = ctx.host.set_asset_meta(
                &details[0].id,
                &[MetaEntry::text(
                    "demo.dim",
                    format!("{prefix}:{}x{}", details[0].natural_width, details[0].natural_height),
                )],
            )?;
            assert_eq!(w, 1);
            Ok(ActionOutcome::ok("完成").refresh_inspector())
        },
    );

    let mut client = HostClient::new(Cursor::new(inbound.into_bytes()), Vec::new());
    app.dispatch_with_client(&mut client).unwrap();

    let out_str = String::from_utf8(client.into_writer()).unwrap();
    let frames: Vec<Value> = out_str
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();
    // 4 frames: getAssetDetails req, host.progress notif, setAssetMeta req, final response
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0]["method"], "library.getAssetDetails");
    assert_eq!(frames[1]["method"], "host.progress");
    assert!(frames[1].get("id").is_none());
    assert_eq!(frames[2]["method"], "meta.setAssetMeta");
    assert_eq!(frames[3]["id"], 1);
    assert_eq!(frames[3]["result"]["ok"], true);
    assert_eq!(frames[3]["result"]["refreshInspector"], true);
}

#[test]
fn host_permission_error_propagates_with_exact_code() {
    let inbound = format!(
        "{}\n{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "action.run",
            "params": { "pluginId": "test.ro", "actionId": "write", "assetIds": ["a1"] }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 100,
            "error": { "code": RPC_ERR_PERMISSION_DENIED, "message": "ERR_PERMISSION_DENIED" }
        })
    );

    let app = PluginApp::<Cursor<Vec<u8>>, Vec<u8>>::with_io_types().action(
        "write",
        |ctx: &mut ActionContext<'_, Cursor<Vec<u8>>, Vec<u8>>| {
            ctx.host
                .set_asset_meta("a1", &[MetaEntry::text("k", "v")])?;
            Ok(ActionOutcome::ok("unreachable"))
        },
    );
    let mut client = HostClient::new(Cursor::new(inbound.into_bytes()), Vec::new());
    app.dispatch_with_client(&mut client).unwrap();

    let out_str = String::from_utf8(client.into_writer()).unwrap();
    let last: Value = serde_json::from_str(out_str.lines().last().unwrap()).unwrap();
    assert_eq!(last["id"], 1);
    assert_eq!(last["error"]["code"], RPC_ERR_PERMISSION_DENIED);
}
