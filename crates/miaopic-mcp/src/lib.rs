//! # MiaoPic 混合形态 MCP Server（`miaopic-mcp`）

#![deny(clippy::all)]

pub mod discovery;
pub mod http_server;
pub mod pairing;
pub mod pinterest_search;
pub mod protocol;
pub mod stdio_cli;
pub mod web_capture;

pub use discovery::{
    default_discovery_path, read_discovery, remove_discovery, write_discovery, McpRuntimeDiscovery,
};
pub use http_server::McpHttpServerHandle;
pub use pairing::{
    is_browser_extension_origin, BrowserPairApprovalEvent, BrowserPairCallback,
    BrowserPairCancelCallback, PairingManager,
};
pub use pinterest_search::{CreatedPinterestSession, PinterestSearchServerHandle};
pub use protocol::{
    handle_jsonrpc_frame, McpRuntimeState, MutationCallback, MCP_PROTOCOL_VERSION, MCP_SERVER_NAME,
    MCP_SERVER_VERSION,
};

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
