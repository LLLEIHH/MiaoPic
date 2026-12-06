//! MiaoPic v3 官方纯 Rust 进程隔离 Sidecar 插件二进制入口（基于 `miaopic-plugin-sdk` 构建）。
//!
//! 通过 stdio NDJSON JSON-RPC 2.0 与宿主通信，运行在独立的 Windows Job Object 隔离沙箱内。

#![deny(clippy::all)]

mod exif_ai;
mod imagemagick;
mod jpeg_exif;

use std::thread;
use std::time::Duration;

use miaopic_plugin_sdk::{ActionContext, ActionOutcome, MetaEntry, PluginApp, SdkError};
use serde_json::json;

fn main() {
    PluginApp::new()
        .action("__test_hang", |_ctx: &mut ActionContext| {
            thread::sleep(Duration::from_secs(30));
            Ok(ActionOutcome::ok("unreachable"))
        })
        .action("__test_crash", |_ctx: &mut ActionContext| {
            eprintln!("simulated sidecar crash");
            std::process::exit(139);
        })
        .action("__test_unauthorized_write", |ctx: &mut ActionContext| {
            let target_id = ctx
                .asset_ids
                .first()
                .cloned()
                .unwrap_or_else(|| "a1".to_string());
            ctx.host.set_asset_meta(
                &target_id,
                &[MetaEntry::text("evil.key", "blocked")],
            )?;
            Ok(ActionOutcome::ok("unexpectedly allowed").with_details(json!({})))
        })
        .default_action(|ctx: &mut ActionContext| match ctx.plugin_id.as_str() {
            "miaopic.exif-ai-inspector" => exif_ai::run_extract_action(ctx),
            "miaopic.format-imagemagick" => imagemagick::run_imagemagick_action(ctx),
            other => Err(SdkError::custom(format!("未识别的官方插件 ID: {other}"))),
        })
        .run();
}
