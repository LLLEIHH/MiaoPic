//! Sidecar 进程隔离插件体系（stdio NDJSON JSON-RPC 2.0 + 多运行时 + 安全包导入）。
//!
//! 模块划分：
//! - [`runtime`]      Native / Python / Node.js 运行时识别与入口解析
//! - [`manifest`]     `manifest.json` 声明式契约校验、权限矩阵与目录发现
//! - [`job_object`]   `KillOnDrop` + Windows Job Object 崩溃/超时进程树强杀
//! - [`protocol`]     stdio NDJSON JSON-RPC 2.0 请求/响应/通知帧定义
//! - [`rpc_dispatch`] 宿主权限校验与 `host.*` / `meta.*` / `kv.*` 转发
//! - [`rpc_handlers`] `library.*` 读写与 `media.*` 处理管线转发
//! - [`host`]         Sidecar 子进程生命周期、取消/超时熔断与双向消息泵
//! - [`zip_reader`]   零外部依赖纯 Rust 安全 ZIP 读取器（防 Zip Slip / Zip Bomb）
//! - [`installer`]    `.mplugin` / `.zip` / 目录插件预检、原子导入与卸载

pub mod host;
pub mod installer;
pub mod job_object;
pub mod manifest;
pub mod protocol;
pub mod rpc_ai_board;
pub mod rpc_dispatch;
mod rpc_handlers;
mod rpc_media_export;
pub mod runtime;
pub mod zip_reader;

pub use host::{
    load_merged_plugin_settings, run_plugin_action, LogCallback, PluginRunOptions,
    ProgressCallback, DEFAULT_ACTION_TIMEOUT_SECS, MAX_ACTION_TIMEOUT_SECS,
};
pub use installer::{
    inspect_plugin_source, install_plugin, uninstall_plugin, PluginInstallReport,
    PluginPackagePreview,
};
pub use manifest::{
    discover_plugins, is_valid_plugin_id, load_plugin_dir, DiscoveredPlugin,
    PluginActionConfirmRule, PluginActionContrib, PluginActionInputContrib, PluginContributes,
    PluginInspectorPanelContrib, PluginManifest, PluginSearchFieldContrib, PluginSettingContrib,
    KNOWN_PERMISSIONS, KNOWN_PLACEMENTS,
};
pub use protocol::{
    ActionRunParams, ActionRunResult, RpcError, RpcNotification, RpcRequest, RpcResponse,
};
pub use rpc_ai_board::{register_plugin_ai_bridge, PluginAiBridgeFn};
pub use runtime::{is_runtime_available, PluginRuntime};

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "installer_tests.rs"]
mod installer_tests;
