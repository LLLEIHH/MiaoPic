use miaopic_plugin_sdk::{ActionContext, ActionOutcome, MetaEntry, PluginApp};
use serde_json::json;

fn main() {
    PluginApp::new()
        .action("compute-summary", |ctx: &mut ActionContext| {
            if ctx.asset_ids.is_empty() {
                return Ok(ActionOutcome::info("请先选择至少一张图片"));
            }

            let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
            let total = assets.len();
            for (idx, asset) in assets.iter().enumerate() {
                let pct = ((idx + 1) as f64 / total.max(1) as f64) * 100.0;
                ctx.host
                    .report_progress(Some(pct), format!("处理中 {}/{total}", idx + 1));

                let mp = (asset.natural_width as f64 * asset.natural_height as f64) / 1_000_000.0;
                let hash_short: String = asset.file_hash.chars().take(12).collect();
                let entries = vec![
                    MetaEntry::text("rust.fingerprint", hash_short),
                    MetaEntry::number("rust.megapixels", format!("{mp:.2} MP"), mp),
                ];
                ctx.host.set_asset_meta(&asset.id, &entries)?;
            }

            Ok(ActionOutcome::ok(format!("已完成 {total} 项素材指纹摘要"))
                .with_details(json!({ "processed": total }))
                .refresh_inspector())
        })
        .run();
}
