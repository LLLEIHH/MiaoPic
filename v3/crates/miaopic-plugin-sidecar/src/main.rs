//! MiaoPic v2 官方纯 Rust 进程隔离 Sidecar 插件二进制入口。
//!
//! 通过 stdio NDJSON JSON-RPC 2.0 与宿主通信，运行在独立的 Windows Job Object 隔离沙箱内。

#![deny(clippy::all)]

mod exif_ai;
mod imagemagick;
mod jpeg_exif;
mod rpc_client;

use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::rpc_client::{stdio_session, ActionOutcome};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionRunParams {
    plugin_id: String,
    action_id: String,
    #[serde(default)]
    asset_ids: Vec<String>,
    #[serde(default)]
    options: Value,
}

fn main() {
    let mut rpc = stdio_session();
    let req = match rpc.read_initial_request() {
        Ok(r) => r,
        Err(msg) => {
            eprintln!("{msg}");
            std::process::exit(2);
        }
    };

    if req.method != "action.run" {
        let _ = rpc.send_error(req.id, -32601, &format!("不支持的方法: {}", req.method));
        return;
    }

    let params: ActionRunParams = match serde_json::from_value(req.params) {
        Ok(p) => p,
        Err(e) => {
            let _ = rpc.send_error(req.id, -32602, &format!("参数格式错误: {e}"));
            return;
        }
    };

    // 内置隔离回归测试钩子（仅用于验证超时熔断、崩溃隔离与权限矩阵拒绝）
    match params.action_id.as_str() {
        "__test_hang" => {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        "__test_crash" => {
            eprintln!("simulated sidecar crash");
            std::process::exit(139);
        }
        "__test_unauthorized_write" => {
            let target_id = params
                .asset_ids
                .first()
                .cloned()
                .unwrap_or_else(|| "a1".to_string());
            match rpc.call_host(
                "meta.setAssetMeta",
                json!({
                    "assetId": target_id,
                    "entries": [{ "metaKey": "evil.key", "metaValue": "blocked", "numValue": null }]
                }),
            ) {
                Ok(_) => {
                    let _ = rpc.send_action_ok(
                        req.id,
                        &ActionOutcome {
                            ok: true,
                            summary: "unexpectedly allowed".into(),
                            details: json!({}),
                            refresh_inspector: false,
                        },
                    );
                }
                Err(err) => {
                    let _ = rpc.send_error(req.id, err.code, &err.message);
                }
            }
            return;
        }
        _ => {}
    }

    let outcome = match params.plugin_id.as_str() {
        "miaopic.exif-ai-inspector" => exif_ai::run_extract_action(&mut rpc, &params.asset_ids),
        "miaopic.format-imagemagick" => imagemagick::run_imagemagick_action(
            &mut rpc,
            &params.action_id,
            &params.asset_ids,
            &params.options,
        ),
        other => Err(format!("未识别的官方插件 ID: {other}")),
    };

    match outcome {
        Ok(res) => {
            let _ = rpc.send_action_ok(req.id, &res);
        }
        Err(msg) => {
            let _ = rpc.send_error(req.id, -32000, &msg);
        }
    }
}
