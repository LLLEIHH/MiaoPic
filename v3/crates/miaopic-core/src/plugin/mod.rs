//! Step 2.1 Sidecar 进程隔离插件体系（脱离 Node.js，stdio JSON-RPC 2.0）。
//!
//! 模块划分：
//! - [`manifest`]     `manifest.json` 声明式契约校验、权限矩阵与目录发现
//! - [`job_object`]   `KillOnDrop` + Windows Job Object 崩溃/超时进程树强杀
//! - [`protocol`]     stdio NDJSON JSON-RPC 2.0 通信帧定义
//! - [`rpc_dispatch`] 宿主权限校验与 `miaopic-core` 受控转发（绝不向插件暴露 SQLite）
//! - [`host`]         Sidecar 子进程生命周期、超时熔断与双向消息泵

pub mod host;
pub mod job_object;
pub mod manifest;
pub mod protocol;
pub mod rpc_dispatch;

pub use host::{run_plugin_action, PluginRunOptions, DEFAULT_ACTION_TIMEOUT_SECS};
pub use manifest::{
    discover_plugins, load_plugin_dir, DiscoveredPlugin, PluginActionContrib, PluginContributes,
    PluginFormatContrib, PluginInspectorPanelContrib, PluginManifest, KNOWN_PERMISSIONS,
};
pub use protocol::{ActionRunParams, ActionRunResult, RpcError, RpcRequest, RpcResponse};

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
