//! 官方插件：全格式增强引擎 (ImageMagick Tier 2) Sidecar 管理动作（基于 `miaopic-plugin-sdk`）。

use miaopic_plugin_sdk::{ActionContext, ActionOutcome, SdkError};
use serde_json::{json, Value};

pub fn run_imagemagick_action(ctx: &mut ActionContext) -> Result<ActionOutcome, SdkError> {
    match ctx.action_id.as_str() {
        "im-configure" => {
            let user_path = ctx
                .options
                .get("userPath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let max_concurrency = ctx
                .options
                .get("maxConcurrency")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 4) as usize;
            let status = ctx.host.configure_magick(
                (!user_path.is_empty()).then_some(user_path.as_str()),
                Some(max_concurrency),
            )?;

            let _ = ctx.host.kv_set(
                "config",
                &json!({ "userPath": user_path, "maxConcurrency": max_concurrency }),
            );

            let summary = if status.available {
                let src = status.source.as_deref().unwrap_or("unknown");
                format!("ImageMagick Tier 2 已激活（来源：{src}，并发上限 {max_concurrency}）")
            } else {
                "未检测到可用 magick.exe，已回落至 Tier 1 纯 Rust 通道".into()
            };
            Ok(ActionOutcome::ok(summary).with_details(json!({
                "available": status.available,
                "binPath": status.bin_path,
                "source": status.source,
                "configDir": status.config_dir,
                "maxConcurrency": status.max_concurrency,
            })))
        }
        _ => {
            let status = ctx.host.magick_status()?;
            if !status.available {
                return Ok(ActionOutcome::info(
                    "未检测到 ImageMagick（magick.exe）。可在插件管理面板中手动指定路径，或放入 plugins-official/miaopic.format-imagemagick/bin/",
                )
                .with_details(json!({
                    "available": false,
                    "binPath": status.bin_path,
                    "source": status.source,
                    "maxConcurrency": status.max_concurrency,
                })));
            }

            let selected_count = if ctx.asset_ids.is_empty() {
                0
            } else {
                ctx.host
                    .get_asset_details(&ctx.asset_ids)
                    .map(|v| v.len())
                    .unwrap_or(0)
            };
            let source = status.source.as_deref().unwrap_or("unknown");
            let conc = status.max_concurrency;
            Ok(ActionOutcome::ok(format!(
                "ImageMagick Tier 2 已就绪（{source}，并发上限 {conc}），当前选中 {selected_count} 项素材支持专业格式处理"
            ))
            .with_details(json!({
                "available": true,
                "binPath": status.bin_path,
                "source": source,
                "maxConcurrency": conc,
                "selectedCount": selected_count,
            })))
        }
    }
}
