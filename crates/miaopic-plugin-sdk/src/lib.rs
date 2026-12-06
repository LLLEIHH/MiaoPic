//! # MiaoPic v3 Official Rust Plugin SDK (`miaopic-plugin-sdk`)
//!
//! 用于编写 MiaoPic v3 Sidecar 进程隔离插件（stdio NDJSON JSON-RPC 2.0）。
//! 零重型依赖，提供强类型 Host RPC 客户端、动作路由器、进度上报与标准结果构建器。
//!
//! ## 快速开始
//!
//! ```no_run
//! use miaopic_plugin_sdk::{ActionContext, ActionOutcome, MetaEntry, PluginApp};
//!
//! fn main() {
//!     PluginApp::new()
//!         .action("demo", |ctx: &mut ActionContext| {
//!             let assets = ctx.host.get_asset_details(&ctx.asset_ids)?;
//!             for a in &assets {
//!                 ctx.host.set_asset_meta(&a.id, &[MetaEntry::text("demo.ext", &a.ext)])?;
//!             }
//!             Ok(ActionOutcome::ok(format!("已处理 {} 项素材", assets.len())).refresh_inspector())
//!         })
//!         .run();
//! }
//! ```

#![deny(clippy::all)]

pub mod app;
pub mod client;
pub mod types;

pub use app::{ActionContext, PluginApp};
pub use client::HostClient;
pub use types::{
    ActionOutcome, AssetCard, AssetDetail, AssetMetaItem, AssetMetaPatch, AssetQueryParams,
    AssetQueryResult, AssignMode, FolderCreated, FolderNode, FolderRef, HostInfo, KvEntry,
    MagickStatus, MediaExportParams, MediaExportResult, MediaProbeInfo, MetaEntry, PaletteSwatch,
    SdkError, TagInfo, TagRef, JSONRPC_VERSION, RPC_ERR_CANCELLED, RPC_ERR_INTERNAL,
    RPC_ERR_INVALID_PARAMS, RPC_ERR_INVALID_REQUEST, RPC_ERR_IO, RPC_ERR_METHOD_NOT_FOUND,
    RPC_ERR_NOT_FOUND, RPC_ERR_PARSE, RPC_ERR_PERMISSION_DENIED, RPC_ERR_READ_ONLY,
};

#[cfg(test)]
#[path = "sdk_tests.rs"]
mod tests;
