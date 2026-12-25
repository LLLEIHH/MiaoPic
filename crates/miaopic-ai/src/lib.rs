//! # MiaoPic AI 模型配置中心、视觉整理、本地多模态推理、显存礼仪、ComfyUI 生图与双向 MCP 调度层（`miaopic-ai`）

#![deny(clippy::all)]

pub mod agent;
pub mod client;
pub mod comfyui;
pub mod config;
pub mod embedding;
pub mod http;
pub mod image_gen;
pub mod local_models;
pub mod local_worker;
pub mod mcp_client;
pub mod nl_search;
pub(crate) mod provider_http;
pub mod secrets;
pub mod vision;
pub mod vram_guard;

pub use agent::{run_chat_turn, run_chat_turn_cancellable, AgentTurnResult, ToolTraceItem};
pub use client::{test_provider_connection, test_provider_direct, ProviderTestResult};
pub use comfyui::{inject_workflow_bindings, submit_and_fetch_images, upload_image_multipart};
pub use config::{
    default_runtime_download_url, default_yield_whitelist, external_mcp_secret_key,
    provider_secret_key, AiConfigStore, AiGlobalConfig, AiLimitsConfig, AiProtocol,
    AiProviderConfig, AiSlotBinding, AiSlotsConfig, CustomLocalModelConfig,
    ExternalMcpServerConfig, LocalAiConfig, McpServerConfig, INGEST_TOKEN_SECRET_KEY,
    MCP_TOKEN_SECRET_KEY,
};
pub use embedding::{
    build_semantic_index_batch, build_visual_index_batch, embed_text,
    find_similar_visual_for_asset, hybrid_semantic_search, hybrid_semantic_search_detailed,
    run_local_ocr_batch, search_by_crop, search_by_image_bytes, search_by_image_path,
    CropSearchHitCard, CropVisualSearchResult, HybridSearchOutput, ImageVisualSearchResult,
    LocalOcrBatchReport, SemanticBuildReport, VisualSimilarReport,
};
pub use http::{download_to_file, send_request, HttpRequest, HttpResponse};
pub use image_gen::{
    run_image_generation, run_reference_pack_comfyui, ImageGenOutcome, ImageGenRequest,
};
pub use local_models::{
    catalog_file_specs, custom_file_specs, download_model_pack, ensure_onnx_runtime,
    import_local_model_dir, list_model_packs, normalize_tier, resolve_active_visual_model_key,
    resolve_download_url, resolve_models_dir, uninstall_model_pack, ModelFileSpec,
    ModelPackStatus,
};
pub use local_worker::{
    embed_image_path, embed_image_png_bytes, embed_text_local, locate_worker_binary,
    ocr_image_path, stop_local_worker_now, worker_status, LocalEmbedOutput, LocalOcrOutput,
    WorkerRuntimeStatus,
};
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
pub use vram_guard::{
    evaluate_guard_policy, is_process_in_whitelist, probe_hardware, recommend_tier_from_specs,
    resolve_effective_backend, resolve_effective_tier, GuardDecision, HardwareProfile,
};
