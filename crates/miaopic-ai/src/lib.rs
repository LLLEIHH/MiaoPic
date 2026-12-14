//! # MiaoPic AI 模型配置中心、视觉整理、语义检索、ComfyUI 生图与双向 MCP 调度层（`miaopic-ai`）

#![deny(clippy::all)]

pub mod agent;
pub mod client;
pub mod comfyui;
pub mod config;
pub mod embedding;
pub mod http;
pub mod image_gen;
pub mod mcp_client;
pub mod nl_search;
pub mod secrets;
pub mod vision;

pub use agent::{run_chat_turn, AgentTurnResult, ToolTraceItem};
pub use client::{complete_text, test_provider_connection, test_provider_direct, ProviderTestResult};
pub use comfyui::{inject_workflow_bindings, submit_and_fetch_images, upload_image_multipart};
pub use config::{
    external_mcp_secret_key, provider_secret_key, AiConfigStore, AiGlobalConfig, AiLimitsConfig,
    AiProtocol, AiProviderConfig, AiSlotBinding, AiSlotsConfig, ExternalMcpServerConfig,
    McpServerConfig, MCP_TOKEN_SECRET_KEY,
};
pub use embedding::{
    build_semantic_index_batch, embed_text, hybrid_semantic_search, SemanticBuildReport,
};
pub use http::{send_request, HttpRequest, HttpResponse};
pub use image_gen::{run_image_generation, ImageGenOutcome, ImageGenRequest};
pub use mcp_client::{
    call_external_tool, discover_enabled_external_tools, list_external_server_tools,
    test_external_mcp_server, ExternalMcpTestResult, ExternalToolDef,
};
pub use nl_search::{run_nl_search, NlSearchResult};
pub use secrets::{generate_secure_token, SecretStore};
pub use vision::{
    call_vision_text, extract_json_value, resolve_slot, run_vision_batch, VisionBatchMode,
    VisionBatchReport,
};
