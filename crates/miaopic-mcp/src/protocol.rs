//! MCP JSON-RPC 2.0 核心协议处理器（Tools / Resources / Prompts，严格复用 `miaopic-core::agent_tools`）。

use std::path::PathBuf;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use parking_lot::RwLock;
use serde_json::{json, Value};

use miaopic_core::agent_tools::{
    execute_tool, list_tool_specs, AgentPermissionTier, ConfirmCallback, MutationNotice,
    PermissionConfig, ProposalNotice, ToolContext, UiContextSnapshot, WriteAuthRecheck,
};
use miaopic_core::db::ai_audit::ActionSource;
use miaopic_core::error::MiaoError;

use crate::pairing::{BrowserPairCallback, BrowserPairCancelCallback, PairingManager};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_SERVER_NAME: &str = "miaopic-mcp";
pub const MCP_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 当 MCP 写操作修改素材库或白板时触发的回调（供桌面端实时刷新 Qt 界面）。
pub type MutationCallback = Arc<dyn Fn(&MutationNotice) + Send + Sync>;

/// 当 MCP/AI 创建 Diff 预览提案时触发的回调（推送 `agent.proposal_created` 唤醒桌面审批弹窗）。
pub type ProposalCallback = Arc<dyn Fn(&ProposalNotice) + Send + Sync>;

/// 单锁原子维护的 MCP 活动库与权限代次快照，杜绝 `db_path`/`read_only`/`permissions` 撕裂读与撤权穿透。
#[derive(Debug, Clone)]
pub struct McpSessionSnapshot {
    pub db_path: Option<PathBuf>,
    pub read_only: bool,
    pub permissions: PermissionConfig,
    pub generation: u64,
}

impl Default for McpSessionSnapshot {
    fn default() -> Self {
        Self {
            db_path: None,
            read_only: false,
            permissions: PermissionConfig::default(),
            generation: 1,
        }
    }
}

/// MCP 服务端运行状态（桌面端与 headless 模式共用）。
pub struct McpRuntimeState {
    session: Arc<RwLock<McpSessionSnapshot>>,
    pub config_dir: RwLock<Option<PathBuf>>,
    pub ui_context: RwLock<UiContextSnapshot>,
    pub source: ActionSource,
    pub confirm_hook: RwLock<Option<ConfirmCallback>>,
    pub mutation_hook: RwLock<Option<MutationCallback>>,
    pub proposal_hook: RwLock<Option<ProposalCallback>>,
    /// 浏览器采集专用 Ingest Token（独立于 MCP 高权令牌，仅限 `/ingest/web-capture`）。
    pub ingest_token: RwLock<Option<String>>,
    /// 浏览器扩展首次自动连接审批通知回调（触发桌面端「允许连接」弹窗）。
    pub pair_hook: RwLock<Option<BrowserPairCallback>>,
    /// 浏览器扩展主动取消待审批请求时的桌面端通知回调。
    pub pair_cancel_hook: RwLock<Option<BrowserPairCancelCallback>>,
    /// 浏览器扩展一键自动配对状态管理器（内存态、阅后即焚、防刷冷却）。
    pub pairing: PairingManager,
}

impl McpRuntimeState {
    pub fn new(source: ActionSource) -> Self {
        Self {
            session: Arc::new(RwLock::new(McpSessionSnapshot::default())),
            config_dir: RwLock::new(None),
            ui_context: RwLock::new(UiContextSnapshot::default()),
            source,
            confirm_hook: RwLock::new(None),
            mutation_hook: RwLock::new(None),
            proposal_hook: RwLock::new(None),
            ingest_token: RwLock::new(None),
            pair_hook: RwLock::new(None),
            pair_cancel_hook: RwLock::new(None),
            pairing: PairingManager::new(),
        }
    }

    pub fn snapshot(&self) -> McpSessionSnapshot {
        self.session.read().clone()
    }

    pub fn set_config_dir(&self, dir: Option<PathBuf>) {
        *self.config_dir.write() = dir;
    }

    /// 原子切换库路径与只读状态；若有变更则推进代次并返回 `true`。
    pub fn set_library(&self, db_path: Option<PathBuf>, read_only: bool) -> bool {
        let mut s = self.session.write();
        if s.db_path == db_path && s.read_only == read_only {
            return false;
        }
        s.db_path = db_path;
        s.read_only = read_only;
        s.generation = s.generation.wrapping_add(1);
        true
    }

    /// 原子更新权限配置；若有变更则推进代次并返回 `true`。
    pub fn set_permissions(&self, perms: PermissionConfig) -> bool {
        let mut s = self.session.write();
        if s.permissions == perms {
            return false;
        }
        s.permissions = perms;
        s.generation = s.generation.wrapping_add(1);
        true
    }

    /// 构造写入前／确认后复核闭包：确认活动会话代次、库路径、只读状态与目标权限未被撤销或切换。
    pub fn make_write_guard(&self, expected: &McpSessionSnapshot) -> WriteAuthRecheck {
        let session = Arc::clone(&self.session);
        let expected_gen = expected.generation;
        let expected_db = expected.db_path.clone();
        Arc::new(move |tier: Option<AgentPermissionTier>| {
            let live = session.read();
            if live.generation != expected_gen || live.db_path != expected_db {
                return Err(MiaoError::InvalidArgs(
                    "ERR_SESSION_CHANGED: 素材库已切换或 MCP 权限已更新，已中止在途写操作".into(),
                ));
            }
            if live.read_only {
                return Err(MiaoError::InvalidArgs(
                    "ERR_READ_ONLY: 素材库已切换为只读模式，已中止在途写操作".into(),
                ));
            }
            if let Some(t) = tier {
                if !live.permissions.allows(t) {
                    return Err(MiaoError::InvalidArgs(format!(
                        "ERR_PERMISSION_DENIED: 权限 {:?} 已被撤销，已中止在途写操作",
                        t
                    )));
                }
            }
            Ok(())
        })
    }

    pub fn set_ui_context(&self, ctx: UiContextSnapshot) {
        *self.ui_context.write() = ctx;
    }

    pub fn set_confirm_hook(&self, hook: Option<ConfirmCallback>) {
        *self.confirm_hook.write() = hook;
    }

    pub fn set_mutation_hook(&self, hook: Option<MutationCallback>) {
        *self.mutation_hook.write() = hook;
    }

    pub fn set_proposal_hook(&self, hook: Option<ProposalCallback>) {
        *self.proposal_hook.write() = hook;
    }

    pub fn set_ingest_token(&self, token: Option<String>) {
        *self.ingest_token.write() = token;
    }

    pub fn set_pair_hook(&self, hook: Option<BrowserPairCallback>) {
        *self.pair_hook.write() = hook;
    }

    pub fn set_pair_cancel_hook(&self, hook: Option<BrowserPairCancelCallback>) {
        *self.pair_cancel_hook.write() = hook;
    }
}

/// 处理单条 MCP JSON-RPC 2.0 帧；对于无 `id` 的通知帧返回 `None`。
pub fn handle_jsonrpc_frame(
    state: &McpRuntimeState,
    client_name: &str,
    frame: &Value,
) -> Option<Value> {
    let id = frame.get("id").cloned();
    let Some(method) = frame.get("method").and_then(Value::as_str) else {
        return id.map(|req_id| jsonrpc_error(req_id, -32600, "Invalid Request: missing method"));
    };
    let params = frame.get("params").cloned().unwrap_or_else(|| json!({}));

    // 通知帧（无 id）按 MCP 规范静默接收，不回包
    let req_id = id?;

    match method {
        "initialize" => {
            let negotiated = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(MCP_PROTOCOL_VERSION);
            Some(jsonrpc_ok(
                req_id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false },
                        "prompts": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": MCP_SERVER_NAME,
                        "version": MCP_SERVER_VERSION
                    },
                    "instructions": "MiaoPic 本地视觉素材库与 Moodboard 白板引擎。请优先调用 get_ui_context / get_library_overview 了解当前选区与库结构；检索优先用 search_assets（L1 轻量元信息），需要看图像细节时再调用 inspect_asset_image 或 render_board_preview（L2）。"
                }),
            ))
        }
        "ping" => Some(jsonrpc_ok(req_id, json!({}))),
        "tools/list" => {
            let perms = state.snapshot().permissions;
            let mut tools: Vec<Value> = list_tool_specs()
                .into_iter()
                .map(|t| {
                    let allowed = perms.allows(t.tier);
                    let desc = if allowed {
                        t.description.to_string()
                    } else {
                        format!("[当前未授权 {:?}] {}", t.tier, t.description)
                    };
                    json!({
                        "name": t.name,
                        "description": desc,
                        "inputSchema": t.input_schema,
                    })
                })
                .collect();
            tools.push(json!({
                "name": "get_local_ai_status",
                "description": "获取本机 GPU/显存礼仪状态、硬件自动推荐模型档位（Lite/Pro）、本地推理 Sidecar 运行状态与双轨向量索引覆盖率。",
                "inputSchema": { "type": "object", "properties": {} }
            }));
            tools.push(json!({
                "name": "search_visual_crop",
                "description": "对指定素材按归一化局部裁剪框 (x, y, w, h) 进行本地多模态视觉特征匹配，查找相似构图、材质或光影素材。",
                "inputSchema": {
                    "type": "object",
                    "required": ["assetId"],
                    "properties": {
                        "assetId": { "type": "string", "description": "源素材 ID" },
                        "x": { "type": "number", "description": "裁剪框左上角归一化 X (0..1)", "default": 0.0 },
                        "y": { "type": "number", "description": "裁剪框左上角归一化 Y (0..1)", "default": 0.0 },
                        "w": { "type": "number", "description": "裁剪框归一化宽度 (0.01..1)", "default": 1.0 },
                        "h": { "type": "number", "description": "裁剪框归一化高度 (0.01..1)", "default": 1.0 },
                        "omniQuery": { "type": "string", "description": "可选叠加的 Omni-Bar 结构化过滤指令" },
                        "limit": { "type": "integer", "description": "返回最大条数 (1..100)", "default": 20 }
                    }
                }
            }));
            Some(jsonrpc_ok(req_id, json!({ "tools": tools })))
        }
        "tools/call" => Some(handle_tools_call(state, client_name, req_id, &params)),
        "resources/list" => Some(jsonrpc_ok(
            req_id,
            json!({
                "resources": [
                    {
                        "uri": "miaopic://library/overview",
                        "name": "当前素材库概览",
                        "description": "素材库统计、文件夹树与高频标签",
                        "mimeType": "application/json"
                    },
                    {
                        "uri": "miaopic://ui/selection",
                        "name": "桌面端当前选区与白板上下文",
                        "description": "当前视图、选中素材 ID、活动目录与活动白板",
                        "mimeType": "application/json"
                    }
                ]
            }),
        )),
        "resources/templates/list" => Some(jsonrpc_ok(
            req_id,
            json!({
                "resourceTemplates": [
                    {
                        "uriTemplate": "miaopic://asset/{asset_id}/meta",
                        "name": "单素材完整元数据与血缘",
                        "mimeType": "application/json"
                    },
                    {
                        "uriTemplate": "miaopic://board/{board_id}",
                        "name": "Moodboard 白板节点场景图",
                        "mimeType": "application/json"
                    },
                    {
                        "uriTemplate": "miaopic://reference-pack/{pack_id}",
                        "name": "多模态参考包 ReferencePack（含角色、权重与 Prompt 模板）",
                        "mimeType": "application/json"
                    }
                ]
            }),
        )),
        "resources/read" => Some(handle_resources_read(state, client_name, req_id, &params)),
        "prompts/list" => Some(jsonrpc_ok(
            req_id,
            json!({
                "prompts": [
                    {
                        "name": "build_moodboard_from_brief",
                        "description": "根据主题 Brief 从素材库挑图、新建白板、分 Frame 自动排版并撰写设计说明卡片",
                        "arguments": [
                            { "name": "brief", "description": "项目/视觉提案主题描述", "required": true }
                        ]
                    },
                    {
                        "name": "audit_library_hygiene",
                        "description": "体检素材库的同义重复标签、未分类素材、离线卷与整理建议",
                        "arguments": []
                    },
                    {
                        "name": "board_to_design_spec",
                        "description": "读取指定白板的参考图、配色与便签，提炼设计规范与配色 Token",
                        "arguments": [
                            { "name": "boardId", "description": "目标白板 ID（省略则使用当前桌面打开的白板）", "required": false }
                        ]
                    }
                ]
            }),
        )),
        "prompts/get" => Some(handle_prompts_get(req_id, &params)),
        other => Some(jsonrpc_error(req_id, -32601, &format!("Method not found: {other}"))),
    }
}

fn handle_tools_call(
    state: &McpRuntimeState,
    client_name: &str,
    req_id: Value,
    params: &Value,
) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return jsonrpc_error(req_id, -32602, "Invalid params: missing tool name");
    };
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    let snap = state.snapshot();
    let db_path = snap.db_path.clone();
    let read_only = snap.read_only;
    let permissions = snap.permissions.clone();
    let write_guard = Some(state.make_write_guard(&snap));
    let ui_context = state.ui_context.read().clone();
    let confirm_hook = state.confirm_hook.read().clone();
    let mutation_hook = state.mutation_hook.read().clone();
    let proposal_hook = state.proposal_hook.read().clone();

    // E2 扩展只读工具：本地多模态状态查询 & 局部框选视觉搜图
    if matches!(name, "get_local_ai_status" | "search_visual_crop") {
        if !permissions.read {
            return jsonrpc_ok(
                req_id,
                json!({
                    "content": [{ "type": "text", "text": "当前未授权 Read 权限" }],
                    "isError": true
                }),
            );
        }
        let cfg_dir = state
            .config_dir
            .read()
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("miaopic-ai-cfg"));
        let store = miaopic_ai::AiConfigStore::in_dir(&cfg_dir);
        let res_val = if name == "get_local_ai_status" {
            let local_cfg = store.load().map(|c| c.local_ai).unwrap_or_default();
            let hw = miaopic_ai::probe_hardware(&local_cfg);
            let guard = miaopic_ai::evaluate_guard_policy(&local_cfg, &hw, false);
            let worker = miaopic_ai::worker_status(&local_cfg);
            let packs = miaopic_ai::list_model_packs(&local_cfg, &hw);
            let vector_stats = db_path.as_deref().and_then(|p| {
                miaopic_core::db::pool::with_ro(p, |db| {
                    miaopic_core::db::embeddings::multi_track_stats(db.conn(), None, None)
                })
                .ok()
            });
            Ok(json!({
                "hardware": hw,
                "guardDecision": guard,
                "worker": worker,
                "modelPacks": packs,
                "vectorStats": vector_stats,
            }))
        } else {
            let Some(dbp) = db_path.as_deref() else {
                return jsonrpc_ok(
                    req_id,
                    json!({
                        "content": [{ "type": "text", "text": "当前尚未打开素材库" }],
                        "isError": true
                    }),
                );
            };
            let asset_id = args.get("assetId").and_then(Value::as_str).unwrap_or("");
            let crop = miaopic_core::media::NormalizedCropRect {
                x: args.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                y: args.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32,
                w: args.get("w").and_then(Value::as_f64).unwrap_or(1.0) as f32,
                h: args.get("h").and_then(Value::as_f64).unwrap_or(1.0) as f32,
            };
            let omni = args.get("omniQuery").and_then(Value::as_str);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            miaopic_ai::search_by_crop(&store, dbp, asset_id, crop, omni, None, limit)
                .map(|r| serde_json::to_value(r).unwrap_or_else(|_| json!({})))
        };
        return match res_val {
            Ok(data) => jsonrpc_ok(
                req_id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".into())
                    }],
                    "isError": false
                }),
            ),
            Err(err) => jsonrpc_ok(
                req_id,
                json!({
                    "content": [{ "type": "text", "text": err.to_string() }],
                    "isError": true
                }),
            ),
        };
    }

    let ctx = ToolContext {
        db_path: db_path.as_deref(),
        read_only,
        source: state.source,
        client_name,
        permissions: &permissions,
        ui_context: &ui_context,
        confirm_hook,
        write_guard,
    };

    match execute_tool(&ctx, name, args) {
        Ok(out) => {
            if let (Some(notice), Some(hook)) = (&out.mutation, &mutation_hook) {
                hook(notice);
            }
            if let (Some(prop_notice), Some(hook)) = (&out.proposal, &proposal_hook) {
                hook(prop_notice);
            }
            let mut content = vec![json!({
                "type": "text",
                "text": serde_json::to_string_pretty(&out.data).unwrap_or_else(|_| "{}".into()),
            })];
            if let Some(img) = out.image {
                content.push(json!({
                    "type": "image",
                    "data": BASE64.encode(&img.bytes),
                    "mimeType": img.mime_type,
                }));
            }
            jsonrpc_ok(req_id, json!({ "content": content, "isError": false }))
        }
        Err(err) => jsonrpc_ok(
            req_id,
            json!({
                "content": [{ "type": "text", "text": err.to_string() }],
                "isError": true
            }),
        ),
    }
}

fn handle_resources_read(
    state: &McpRuntimeState,
    client_name: &str,
    req_id: Value,
    params: &Value,
) -> Value {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return jsonrpc_error(req_id, -32602, "Invalid params: missing uri");
    };

    let (tool_name, tool_args) = if uri == "miaopic://library/overview" {
        ("get_library_overview", json!({}))
    } else if uri == "miaopic://ui/selection" {
        ("get_ui_context", json!({}))
    } else if let Some(rest) = uri.strip_prefix("miaopic://asset/") {
        let aid = rest.trim_end_matches("/meta");
        ("get_asset_details", json!({ "assetIds": [aid] }))
    } else if let Some(bid) = uri.strip_prefix("miaopic://board/") {
        ("get_board_contents", json!({ "boardId": bid }))
    } else if let Some(pid) = uri.strip_prefix("miaopic://reference-pack/") {
        ("get_reference_pack", json!({ "packId": pid }))
    } else {
        return jsonrpc_error(req_id, -32602, &format!("未知 Resource URI: {uri}"));
    };

    let snap = state.snapshot();
    let ui_context = state.ui_context.read().clone();
    let ctx = ToolContext {
        db_path: snap.db_path.as_deref(),
        read_only: snap.read_only,
        source: state.source,
        client_name,
        permissions: &snap.permissions,
        ui_context: &ui_context,
        confirm_hook: None,
        write_guard: None,
    };

    match execute_tool(&ctx, tool_name, tool_args) {
        Ok(out) => jsonrpc_ok(
            req_id,
            json!({
                "contents": [{
                    "uri": uri,
                    "mimeType": "application/json",
                    "text": serde_json::to_string_pretty(&out.data).unwrap_or_else(|_| "{}".into()),
                }]
            }),
        ),
        Err(e) => jsonrpc_error(req_id, -32000, &e.to_string()),
    }
}

fn handle_prompts_get(req_id: Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return jsonrpc_error(req_id, -32602, "Invalid params: missing prompt name");
    };
    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

    let text = match name {
        "build_moodboard_from_brief" => {
            let brief = args.get("brief").and_then(Value::as_str).unwrap_or("未指定主题");
            format!(
                "请基于以下视觉提案 Brief，利用 MiaoPic MCP 工具搭建一块结构清晰的 Moodboard 白板：\n\
                 主题：{brief}\n\n\
                 执行步骤：\n\
                 1. 先调用 `get_library_overview` 与 `search_assets`（结合关键词与主色 HEX）筛选 8~16 张高匹配度参考图；\n\
                 2. 必要时调用 `inspect_asset_image` 核对候选图画面内容；\n\
                 3. 调用 `create_board` 新建白板，再用 `mutate_board_nodes` 按维度创建 3~4 个 Frame 分区，放入参考图与中文设计说明文字节点；\n\
                 4. 调用 `arrange_board_layout` 自动排版，最后用 `render_board_preview` 自检排版效果并汇报 `batchId`。"
            )
        }
        "audit_library_hygiene" => {
            "请调用 `get_library_overview`、`list_tags`、`list_folders` 和 `search_assets`（分别查 `onlyOrphans: true` 与 `untagged: true`），\
             输出一份素材库健康体检报告：列出近义重复标签、长期空目录、未分类与无标签素材占比，并给出分步整理建议（经我确认后再执行写入）。"
                .to_string()
        }
        "board_to_design_spec" => {
            let bid = args.get("boardId").and_then(Value::as_str).unwrap_or("");
            if bid.is_empty() {
                "请先调用 `get_ui_context` 获取当前打开的 `activeBoardId`，再用 `get_board_contents`、`get_asset_details`（提取主色板）与 `render_board_preview` 读取该白板，\
                 输出一份包含设计方向、主/辅色 CSS Design Tokens、版式规律与组件参考的设计规范文档。"
                    .to_string()
            } else {
                format!(
                    "请调用 `get_board_contents(boardId=\"{bid}\")`、`get_asset_details` 与 `render_board_preview` 深度解析该白板，\
                     提炼设计方向、主/辅色 CSS Design Tokens、字号层级与核心参考要点。"
                )
            }
        }
        other => return jsonrpc_error(req_id, -32602, &format!("未知 Prompt: {other}")),
    };

    jsonrpc_ok(
        req_id,
        json!({
            "messages": [{
                "role": "user",
                "content": { "type": "text", "text": text }
            }]
        }),
    )
}

pub fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

pub fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}
