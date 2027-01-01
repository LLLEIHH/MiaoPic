//! MiaoPic v3 官方内置插件：外部素材库转换器（Eagle / Billfish → MiaoPic 托管库 / 索引库）。
//!
//! 严格遵循 Sidecar 隔离架构，不直接触碰 SQLite；通过宿主 JSON-RPC
//! (`library.inspectExternal` / `library.convertExternal`) 完成预检与整库转换，
//! 保留完整文件夹层级、颜色、标签（含多级分组/颜色）、评分、备注、来源链接、主色调以及一图多文件夹引用关系。

use miaopic_plugin_sdk::{ActionContext, ActionOutcome, PluginApp, SdkError};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectResult {
    format: String,
    supported: bool,
    library_name: String,
    folder_count: usize,
    estimated_item_count: usize,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConvertResult {
    source_format: String,
    target_kind: String,
    library_name: String,
    output_dir: String,
    output_db_path: String,
    root_id: String,
    folders_created: usize,
    assets_converted: usize,
    multi_folder_assets: usize,
    multi_folder_links: usize,
    orphan_assets: usize,
    tags_created: usize,
    colors_created: usize,
    assets_skipped_deleted: usize,
    assets_skipped_invalid: usize,
    elapsed_ms: u64,
}

fn opt_str<'a>(val: &'a Value, key: &str) -> &'a str {
    val.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

fn opt_bool(val: &Value, key: &str, default: bool) -> bool {
    val.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn format_display_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "eagle" => "Eagle".to_string(),
        "billfish" => "Billfish".to_string(),
        other => other.to_uppercase(),
    }
}

fn handle_convert_library(ctx: &mut ActionContext) -> Result<ActionOutcome, SdkError> {
    let source_dir = opt_str(&ctx.options, "sourceLibraryDir").to_string();
    let target_kind = {
        let raw = opt_str(&ctx.options, "targetKind");
        if raw.is_empty() { "managed".to_string() } else { raw.to_string() }
    };
    let output_parent_dir = opt_str(&ctx.options, "outputParentDir").to_string();
    let custom_name = opt_str(&ctx.options, "libraryName").to_string();
    let open_after = opt_bool(&ctx.options, "openAfterConvert", true);
    let include_deleted = opt_bool(&ctx.options, "includeDeleted", false);

    if source_dir.is_empty() {
        return Err(SdkError::custom(
            "请先选择要转换的源素材库目录（支持 Eagle *.library 或 Billfish 素材库目录）",
        ));
    }
    if output_parent_dir.is_empty() {
        return Err(SdkError::custom("请先选择转换后的保存路径"));
    }

    ctx.host.report_progress(Some(1.0), "正在识别源素材库格式...");
    let inspect: InspectResult = ctx.host.call_typed(
        "library.inspectExternal",
        json!({ "sourcePath": source_dir }),
    )?;

    if !inspect.supported {
        let msg = if inspect.message.is_empty() {
            format!("当前版本暂不支持 {} 素材库转换", format_display_name(&inspect.format))
        } else {
            inspect.message
        };
        return Ok(ActionOutcome::info(msg).with_details(json!({
            "sourceFormat": inspect.format,
            "supported": false,
        })));
    }

    let source_label = format_display_name(&inspect.format);
    ctx.host.report_progress(
        Some(3.0),
        format!(
            "已识别 {} 素材库「{}」：{} 个文件夹，约 {} 项素材，开始转换...",
            source_label, inspect.library_name, inspect.folder_count, inspect.estimated_item_count
        ),
    );

    let mut params = json!({
        "sourcePath": source_dir,
        "targetKind": target_kind,
        "outputParentDir": output_parent_dir,
        "includeDeleted": include_deleted,
    });
    if !custom_name.is_empty() {
        params["libraryName"] = Value::String(custom_name);
    }

    let report: ConvertResult = ctx.host.call_typed("library.convertExternal", params)?;
    let kind_label = if report.target_kind == "indexed" { "索引库" } else { "托管库" };
    let multi_note = if report.multi_folder_assets > 0 {
        format!("（含 {} 项多文件夹引用）", report.multi_folder_assets)
    } else {
        String::new()
    };
    let summary = format!(
        "已将 {} 素材库「{}」转换为 MiaoPic {}：{} 个文件夹、{} 项素材{} → {}",
        format_display_name(&report.source_format),
        report.library_name,
        kind_label,
        report.folders_created,
        report.assets_converted,
        multi_note,
        report.output_dir
    );

    let mut details = json!({
        "sourceFormat": report.source_format,
        "targetKind": report.target_kind,
        "libraryName": report.library_name,
        "outputDir": report.output_dir,
        "outputDbPath": report.output_db_path,
        "rootId": report.root_id,
        "foldersCreated": report.folders_created,
        "assetsConverted": report.assets_converted,
        "multiFolderAssets": report.multi_folder_assets,
        "multiFolderLinks": report.multi_folder_links,
        "orphanAssets": report.orphan_assets,
        "tagsCreated": report.tags_created,
        "colorsCreated": report.colors_created,
        "assetsSkippedDeleted": report.assets_skipped_deleted,
        "assetsSkippedInvalid": report.assets_skipped_invalid,
        "elapsedMs": report.elapsed_ms,
    });
    if open_after {
        details["openLibraryDbPath"] = Value::String(report.output_db_path);
    }

    Ok(ActionOutcome::ok(summary).with_details(details))
}

fn main() {
    PluginApp::new()
        .action("convert-library", handle_convert_library)
        .run();
}
