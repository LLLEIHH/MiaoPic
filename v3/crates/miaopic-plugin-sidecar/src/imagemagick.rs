//! 官方插件：全格式增强引擎 (ImageMagick Tier 2) Sidecar 管理动作。

use std::io::{BufRead, Write};

use serde_json::{json, Value};

use crate::rpc_client::{ActionOutcome, RpcSession};

pub fn run_imagemagick_action<R: BufRead, W: Write>(
    rpc: &mut RpcSession<R, W>,
    action_id: &str,
    asset_ids: &[String],
    options: &Value,
) -> Result<ActionOutcome, String> {
    match action_id {
        "im-configure" => {
            let user_path = options
                .get("userPath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let max_concurrency = options
                .get("maxConcurrency")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 4);
            let status = rpc
                .call_host(
                    "media.configureMagick",
                    json!({
                        "userPath": if user_path.is_empty() { Value::Null } else { Value::String(user_path.clone()) },
                        "maxConcurrency": max_concurrency,
                    }),
                )
                .map_err(|e| format!("配置 ImageMagick 失败 ({}): {}", e.code, e.message))?;

            let _ = rpc.call_host(
                "kv.set",
                json!({
                    "key": "config",
                    "value": { "userPath": user_path, "maxConcurrency": max_concurrency }
                }),
            );

            let available = status.get("available").and_then(Value::as_bool).unwrap_or(false);
            let summary = if available {
                let src = status.get("source").and_then(Value::as_str).unwrap_or("unknown");
                format!("ImageMagick Tier 2 已激活（来源：{src}，并发上限 {max_concurrency}）")
            } else {
                "未检测到可用 magick.exe，已回落至 Tier 1 纯 Rust 通道".into()
            };
            Ok(ActionOutcome {
                ok: true,
                summary,
                details: status,
                refresh_inspector: false,
            })
        }
        _ => {
            let status = rpc
                .call_host("media.magickStatus", json!({}))
                .map_err(|e| format!("查询 ImageMagick 状态失败 ({}): {}", e.code, e.message))?;
            let available = status.get("available").and_then(Value::as_bool).unwrap_or(false);
            if !available {
                return Ok(ActionOutcome {
                    ok: true,
                    summary: "未检测到 ImageMagick（magick.exe）。可在插件管理面板中手动指定路径，或放入 plugins-official/miaopic.format-imagemagick/bin/".into(),
                    details: status,
                    refresh_inspector: false,
                });
            }

            let selected_count = if asset_ids.is_empty() {
                0
            } else {
                rpc.call_host("library.getAssetDetails", json!({ "assetIds": asset_ids }))
                    .ok()
                    .and_then(|v| v.as_array().map(|a| a.len()))
                    .unwrap_or(0)
            };
            let source = status.get("source").and_then(Value::as_str).unwrap_or("unknown");
            let conc = status
                .get("maxConcurrency")
                .and_then(Value::as_u64)
                .unwrap_or(2);
            Ok(ActionOutcome {
                ok: true,
                summary: format!(
                    "ImageMagick Tier 2 已就绪（{source}，并发上限 {conc}），当前选中 {selected_count} 项素材支持专业格式处理"
                ),
                details: json!({
                    "available": true,
                    "binPath": status.get("binPath").cloned().unwrap_or(Value::Null),
                    "source": source,
                    "maxConcurrency": conc,
                    "selectedCount": selected_count,
                }),
                refresh_inspector: false,
            })
        }
    }
}
