//! 统一 AI / MCP 工具层（供内置 AI 对话侧边栏与外部 MCP Server 共用）。
//!
//! 负责 4 档分级权限门控、只读素材库保护、高危/批量确认钩子、
//! 批次事务撤销日志（`ai_action_batches` / `ai_action_ops`）以及三级视觉供给协议。

pub mod read_tools;
pub mod visual;
pub mod write_tools;

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::ai_audit::ActionSource;
use crate::error::{MiaoError, MiaoResult};

/// 4 档可独立勾选的 AI/MCP 权限（默认不开放任何物理删除或回收站权限）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPermissionTier {
    Read,
    Organize,
    Board,
    GenerateExport,
}

/// 权限与安全护栏配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionConfig {
    pub read: bool,
    pub organize: bool,
    pub board: bool,
    pub generate_export: bool,
    pub max_batch_items_without_confirm: usize,
    #[serde(default)]
    pub allowed_export_dirs: Vec<String>,
    /// MCP / AI 写操作审批策略：`"strict_diff"`（默认，先审后改）| `"trust"`（高效信任模式）
    #[serde(default = "default_approval_mode")]
    pub approval_mode: String,
}

fn default_approval_mode() -> String {
    "strict_diff".to_string()
}

impl Default for PermissionConfig {
    fn default() -> Self {
        Self {
            read: true,
            organize: true,
            board: true,
            generate_export: false,
            max_batch_items_without_confirm: 20,
            allowed_export_dirs: Vec::new(),
            approval_mode: default_approval_mode(),
        }
    }
}

impl PermissionConfig {
    pub fn allows(&self, tier: AgentPermissionTier) -> bool {
        match tier {
            AgentPermissionTier::Read => self.read,
            AgentPermissionTier::Organize => self.organize,
            AgentPermissionTier::Board => self.board,
            AgentPermissionTier::GenerateExport => self.generate_export,
        }
    }

    /// 是否开启了严格「先审后改（Diff Plan）」模式（默认开启）。
    pub fn is_strict_diff(&self) -> bool {
        !self.approval_mode.trim().eq_ignore_ascii_case("trust")
    }
}

/// Qt 桌面端实时同步到 Rust 的当前界面上下文快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiContextSnapshot {
    pub desktop_online: bool,
    pub library_path: Option<String>,
    pub library_name: Option<String>,
    pub read_only: bool,
    pub active_view: String,
    pub selected_asset_ids: Vec<String>,
    pub active_folder_id: Option<String>,
    pub active_board_id: Option<String>,
    pub selected_board_node_ids: Vec<String>,
    #[serde(default)]
    pub theme_mode: String,
    #[serde(default)]
    pub is_dark_theme: bool,
    #[serde(default)]
    pub accent_preset: String,
}

/// 写操作完成后的增量 UI 刷新通知。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationNotice {
    pub batch_id: String,
    pub scopes: Vec<String>,
    pub board_id: Option<String>,
    pub asset_ids: Vec<String>,
}

/// Diff 审批提案创建通知（推送 `agent.proposal_created` 唤醒桌面端 `AiDiffPreviewModal.qml`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalNotice {
    pub proposal_id: String,
    pub source: String,
    pub client_name: String,
    pub title: String,
    pub summary: String,
    pub affected_count: usize,
}

/// 高危操作二次确认请求（桌面端弹窗审批）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmRequest {
    pub title: String,
    pub summary: String,
    pub affected_count: usize,
    pub risk_level: String,
    pub preview_items: Vec<String>,
}

/// 同步确认回调：返回 `Ok(true)` 表示用户放行，`Ok(false)` 表示用户拒绝。
pub type ConfirmCallback = Arc<dyn Fn(&ConfirmRequest) -> MiaoResult<bool> + Send + Sync>;

/// 写入前／确认后实时会话复核回调：校验最新权限、只读标志与库会话代次，阻止撤权或切库后的陈旧写操作落盘。
pub type WriteAuthRecheck =
    Arc<dyn Fn(Option<AgentPermissionTier>) -> MiaoResult<()> + Send + Sync>;

/// L2 按需看图返回图像帧。
#[derive(Debug, Clone, PartialEq)]
pub struct RenderedImage {
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub meta: Value,
}

/// 统一工具执行结果。
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub data: Value,
    pub image: Option<RenderedImage>,
    pub mutation: Option<MutationNotice>,
    pub proposal: Option<ProposalNotice>,
}

impl ToolOutput {
    pub fn json(data: Value) -> Self {
        Self { data, image: None, mutation: None, proposal: None }
    }

    pub fn with_mutation(data: Value, mutation: MutationNotice) -> Self {
        Self { data, image: None, mutation: Some(mutation), proposal: None }
    }

    pub fn with_image(data: Value, image: RenderedImage) -> Self {
        Self { data, image: Some(image), mutation: None, proposal: None }
    }

    pub fn with_proposal(data: Value, proposal: ProposalNotice) -> Self {
        Self { data, image: None, mutation: None, proposal: Some(proposal) }
    }
}

/// 工具元数据与 JSON Schema 描述（同时提供给 MCP `tools/list` 与内置对话 Function Calling）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub tier: AgentPermissionTier,
    pub input_schema: Value,
}

/// 单次工具调用上下文。
pub struct ToolContext<'a> {
    pub db_path: Option<&'a Path>,
    pub read_only: bool,
    pub source: ActionSource,
    pub client_name: &'a str,
    pub permissions: &'a PermissionConfig,
    pub ui_context: &'a UiContextSnapshot,
    pub confirm_hook: Option<ConfirmCallback>,
    pub write_guard: Option<WriteAuthRecheck>,
}

impl<'a> ToolContext<'a> {
    pub fn verify_live_auth(&self, tier: Option<AgentPermissionTier>) -> MiaoResult<()> {
        if let Some(guard) = &self.write_guard {
            guard(tier)?;
        }
        Ok(())
    }

    pub fn require_tier(&self, tier: AgentPermissionTier) -> MiaoResult<()> {
        if !self.permissions.allows(tier) {
            return Err(MiaoError::InvalidArgs(format!(
                "ERR_PERMISSION_DENIED: 当前未开启 {:?} 权限，请在 MiaoPic 偏好设置 → MCP/AI 中勾选启用",
                tier
            )));
        }
        if !matches!(tier, AgentPermissionTier::Read) {
            self.verify_live_auth(Some(tier))?;
        }
        Ok(())
    }

    pub fn require_db(&self) -> MiaoResult<&'a Path> {
        self.db_path.ok_or_else(|| {
            MiaoError::InvalidArgs("ERR_NO_LIBRARY: 当前未打开任何素材库，请先在 MiaoPic 打开素材库或通过 --library 指定".into())
        })
    }

    pub fn require_writable_db(&self) -> MiaoResult<&'a Path> {
        if self.read_only {
            return Err(MiaoError::InvalidArgs(
                "ERR_READ_ONLY: 当前素材库处于只读模式，禁止一切写入操作".into(),
            ));
        }
        self.verify_live_auth(None)?;
        self.require_db()
    }

    pub fn require_confirmation(&self, req: ConfirmRequest) -> MiaoResult<()> {
        let Some(hook) = &self.confirm_hook else {
            return Err(MiaoError::InvalidArgs(format!(
                "ERR_CONFIRMATION_REQUIRED: 该高危/大批量操作需要桌面端弹窗确认（{}），当前处于离线无界面模式已拦截",
                req.title
            )));
        };
        if hook(&req)? {
            // 用户审批返回后立即复核当前会话代次、只读状态与权限，防止确认窗口期间切库或撤权穿透落盘
            self.verify_live_auth(None)?;
            Ok(())
        } else {
            Err(MiaoError::InvalidArgs(format!(
                "ERR_USER_REJECTED: 用户拒绝了操作「{}」",
                req.title
            )))
        }
    }
}

/// 返回 M1 全部内置工具清单及 JSON Schema。
pub fn list_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "get_library_overview",
            description: "获取当前素材库统计、根目录与离线状态、文件夹树概览及高频标签",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "includeFolders": { "type": "boolean", "default": true },
                    "topTagsLimit": { "type": "integer", "default": 30 }
                }
            }),
        },
        ToolSpec {
            name: "get_ui_context",
            description: "获取 MiaoPic 桌面端实时状态（当前视图、选中素材 ID、活动目录、活动白板与选中节点）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "search_assets",
            description: "L1 轻量检索素材：支持 Omni-Bar 指令(queryText)、语义以图搜图(similarToAssetId)、目录、标签、星标、主色 HEX 与排序分页",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "queryText": { "type": "string", "description": "Omni-Bar 检索语法或关键词，如 'A/W+2000 F=PNG *+4' 或中文关键词" },
                    "similarToAssetId": { "type": "string", "description": "基于已构建语义向量的相似图检索目标素材 ID" },
                    "folderId": { "type": "string" },
                    "tagIds": { "type": "array", "items": { "type": "string" } },
                    "minRating": { "type": "integer", "minimum": 0, "maximum": 5 },
                    "colorHex": { "type": "string", "description": "目标主色调，如 '#2563EB'" },
                    "colorTolerance": { "type": "number", "description": "CIELAB ΔE 容差，默认 22" },
                    "onlyOrphans": { "type": "boolean" },
                    "untagged": { "type": "boolean" },
                    "limit": { "type": "integer", "default": 40, "maximum": 100 },
                    "offset": { "type": "integer", "default": 0 }
                }
            }),
        },
        ToolSpec {
            name: "get_asset_details",
            description: "批量获取素材完整元数据、路径、主色板、标签、目录、插件/AI 扩展元数据、空间图钉批注与衍生血缘",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["assetIds"],
                "properties": {
                    "assetIds": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 50 }
                }
            }),
        },
        ToolSpec {
            name: "inspect_asset_image",
            description: "L2 按需看图：返回经缩放与 PSD/RAW/HDR 自动色调映射的图像预览，支持归一化 crop 局部放大看细节",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["assetId"],
                "properties": {
                    "assetId": { "type": "string" },
                    "maxEdge": { "type": "integer", "default": 1024, "minimum": 128, "maximum": 2048 },
                    "format": { "type": "string", "enum": ["webp", "jpeg"], "default": "webp" },
                    "crop": {
                        "type": "object",
                        "description": "归一化局部裁切框 [0.0..1.0]",
                        "properties": {
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "w": { "type": "number" },
                            "h": { "type": "number" }
                        },
                        "required": ["x", "y", "w", "h"]
                    }
                }
            }),
        },
        ToolSpec {
            name: "list_folders",
            description: "获取素材库文件夹树与素材计数",
            tier: AgentPermissionTier::Read,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "list_tags",
            description: "获取素材库标签列表（支持按分组名或关键词过滤）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "groupName": { "type": "string" },
                    "keyword": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "list_smart_folders",
            description: "列出全部智能文件夹及其 Omni-Bar 指令",
            tier: AgentPermissionTier::Read,
            input_schema: json!({ "type": "object", "properties": {} }),
        },
        ToolSpec {
            name: "list_annotations",
            description: "列出指定素材的全部空间图钉批注",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["assetId"],
                "properties": { "assetId": { "type": "string" } }
            }),
        },
        ToolSpec {
            name: "list_boards",
            description: "列出 Moodboard 白板元信息列表",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "folderId": { "type": "string" },
                    "keyword": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "get_board_contents",
            description: "读取指定白板的完整节点场景图（frame/image/text、坐标、层次及关联素材摘要）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["boardId"],
                "properties": { "boardId": { "type": "string" } }
            }),
        },
        ToolSpec {
            name: "render_board_preview",
            description: "L2 白板看图：将白板整板或指定 Frame 渲染为预览图供直观审阅排版",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["boardId"],
                "properties": {
                    "boardId": { "type": "string" },
                    "frameNodeId": { "type": "string" },
                    "maxEdge": { "type": "integer", "default": 1280, "minimum": 256, "maximum": 2048 },
                    "format": { "type": "string", "enum": ["webp", "jpeg"], "default": "webp" }
                }
            }),
        },
        ToolSpec {
            name: "update_assets_metadata",
            description: "批量增删标签、更新备注/星标/来源链接（支持 append 避免覆盖人工备注），自动记录批次撤销日志",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["assetIds"],
                "properties": {
                    "assetIds": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "addTags": { "type": "array", "items": { "type": "string" } },
                    "removeTags": { "type": "array", "items": { "type": "string" } },
                    "rating": { "type": "integer", "minimum": 0, "maximum": 5 },
                    "note": { "type": "string" },
                    "noteMode": { "type": "string", "enum": ["append", "replace"], "default": "append" },
                    "sourceUrl": { "type": "string" },
                    "reason": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "set_asset_custom_meta",
            description: "写入结构化 AI / 扩展元数据至 plugin_asset_meta（自动可被 Omni-Bar META: 检索）",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["assetId", "entries"],
                "properties": {
                    "assetId": { "type": "string" },
                    "namespace": { "type": "string", "default": "miaopic.ai" },
                    "entries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["key", "value"],
                            "properties": {
                                "key": { "type": "string" },
                                "value": { "type": "string" },
                                "numValue": { "type": "number" }
                            }
                        }
                    }
                }
            }),
        },
        ToolSpec {
            name: "create_folder",
            description: "创建素材库文件夹（可选父目录与颜色）",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "parentId": { "type": "string" },
                    "color": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "assign_assets_to_folders",
            description: "批量将素材加入、移动到或移出指定文件夹",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["assetIds", "folderIds"],
                "properties": {
                    "assetIds": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "folderIds": { "type": "array", "items": { "type": "string" } },
                    "mode": { "type": "string", "enum": ["add", "replace", "remove"], "default": "add" }
                }
            }),
        },
        ToolSpec {
            name: "upsert_smart_folder",
            description: "创建或更新智能文件夹（自动校验 Omni-Bar 指令合法性）",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["name", "queryText"],
                "properties": {
                    "id": { "type": "string" },
                    "name": { "type": "string" },
                    "queryText": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "add_asset_annotations",
            description: "在素材图像上批量添加带归一化坐标 (xNorm, yNorm) 的空间图钉批注",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["assetId", "pins"],
                "properties": {
                    "assetId": { "type": "string" },
                    "pins": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["xNorm", "yNorm", "content"],
                            "properties": {
                                "xNorm": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                "yNorm": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                "content": { "type": "string" },
                                "color": { "type": "string" }
                            }
                        }
                    }
                }
            }),
        },
        ToolSpec {
            name: "create_board",
            description: "新建一块 Moodboard 白板",
            tier: AgentPermissionTier::Board,
            input_schema: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "folderId": { "type": "string" },
                    "bgStyle": { "type": "string", "enum": ["plain", "dots", "grid"], "default": "dots" }
                }
            }),
        },
        ToolSpec {
            name: "mutate_board_nodes",
            description: "批量增删改白板中的 frame / image / text 节点并同步全文检索与撤销日志",
            tier: AgentPermissionTier::Board,
            input_schema: json!({
                "type": "object",
                "required": ["boardId"],
                "properties": {
                    "boardId": { "type": "string" },
                    "upserts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string", "description": "省略时自动生成新节点 ULID" },
                                "parentId": { "type": ["string", "null"] },
                                "nodeType": { "type": "string", "enum": ["frame", "image", "text"] },
                                "assetId": { "type": ["string", "null"] },
                                "x": { "type": "number" },
                                "y": { "type": "number" },
                                "width": { "type": "number" },
                                "height": { "type": "number" },
                                "rotation": { "type": "number" },
                                "zIndex": { "type": "string" },
                                "props": { "type": "object", "description": "文字内容、标题、颜色等 JSON 属性" }
                            }
                        }
                    },
                    "deleteIds": { "type": "array", "items": { "type": "string" } }
                }
            }),
        },
        ToolSpec {
            name: "arrange_board_layout",
            description: "对白板全部顶层节点、指定 Frame 内节点或指定 nodeIds 执行自动排版（compact/grid/row/column）",
            tier: AgentPermissionTier::Board,
            input_schema: json!({
                "type": "object",
                "required": ["boardId"],
                "properties": {
                    "boardId": { "type": "string" },
                    "frameNodeId": { "type": "string" },
                    "nodeIds": { "type": "array", "items": { "type": "string" } },
                    "mode": { "type": "string", "enum": ["compact", "grid", "row", "column"], "default": "grid" },
                    "gap": { "type": "number", "default": 18.0 }
                }
            }),
        },
        ToolSpec {
            name: "export_asset",
            description: "L3 工程导出：转码/缩放/色调映射素材并写出至指定目标文件路径（严禁覆盖原图）",
            tier: AgentPermissionTier::GenerateExport,
            input_schema: json!({
                "type": "object",
                "required": ["assetId", "outputPath"],
                "properties": {
                    "assetId": { "type": "string" },
                    "outputPath": { "type": "string" },
                    "format": { "type": "string", "default": "webp" },
                    "quality": { "type": "integer", "default": 88, "minimum": 1, "maximum": 100 },
                    "lossless": { "type": "boolean", "default": false },
                    "maxEdge": { "type": "integer", "default": 0 },
                    "hdrToSdr": { "type": "boolean", "default": true },
                    "toneMap": { "type": "string", "default": "auto" },
                    "backgroundHex": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "undo_action_batch",
            description: "撤销指定 batchId 的 AI / MCP 写操作批次",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["batchId"],
                "properties": { "batchId": { "type": "string" } }
            }),
        },
        ToolSpec {
            name: "list_stacks",
            description: "列出素材库内的素材叠（衍生血缘叠 / 抽卡批次叠 / 手动叠）摘要",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": { "limit": { "type": "integer", "default": 100 } }
            }),
        },
        ToolSpec {
            name: "get_stack_detail",
            description: "查询指定素材叠（或某素材所在叠）的成员列表与栈内衍生血缘 DAG 关系",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "stackId": { "type": "string" },
                    "assetId": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "manage_asset_stack",
            description: "创建/追加/移出/解散素材叠，或切换叠放精选封面",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["create", "add", "remove", "dissolve", "set_cover"] },
                    "stackId": { "type": "string" },
                    "assetIds": { "type": "array", "items": { "type": "string" } },
                    "coverAssetId": { "type": "string" },
                    "kind": { "type": "string", "enum": ["lineage", "batch", "manual"] },
                    "title": { "type": "string" }
                }
            }),
        },
        ToolSpec {
            name: "set_asset_provenance",
            description: "设置素材版权/来源溯源标识（original_commercial / ai_generated / reference_only / unknown）",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["assetId", "provenanceType"],
                "properties": {
                    "assetId": { "type": "string" },
                    "provenanceType": { "type": "string", "enum": ["original_commercial", "ai_generated", "reference_only", "unknown"] }
                }
            }),
        },
        ToolSpec {
            name: "propose_batch_organize",
            description: "提交一组计划整理变更（打标、归类目录、重命名、新建目录、叠放调整），经只读/受控词表/重名冲突预检后生成持久化 Diff 预览提案，唤醒桌面端先审后改",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "required": ["ops"],
                "properties": {
                    "title": { "type": "string", "description": "本次批量整理提案标题" },
                    "summary": { "type": "string", "description": "变更意图说明" },
                    "ops": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "required": ["opType"],
                            "properties": {
                                "opType": {
                                    "type": "string",
                                    "enum": ["update_asset_meta", "assign_folders", "rename_asset", "create_folder", "manage_stack"]
                                }
                            }
                        }
                    }
                }
            }),
        },
        ToolSpec {
            name: "list_change_proposals",
            description: "列出当前素材库的待审/历史 AI 变更预览提案（Diff Plan）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "approved", "rejected", "all"], "default": "pending" },
                    "limit": { "type": "integer", "default": 30 }
                }
            }),
        },
        ToolSpec {
            name: "list_suggested_tags",
            description: "列出被受控词表拦截的候选新标签审核池（ai_suggested_tags）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "accepted", "mapped", "ignored", "all"], "default": "pending" },
                    "limit": { "type": "integer", "default": 100 }
                }
            }),
        },
        ToolSpec {
            name: "find_near_duplicate_clusters",
            description: "基于视觉向量余弦相似度与 pHash 聚出近似废片抽卡簇，并结合纯本地拉普拉斯清晰度与分辨率标出推荐保留主图",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "similarityThreshold": { "type": "number", "default": 0.92, "minimum": 0.75, "maximum": 0.995 },
                    "maxHamming": { "type": "integer", "default": 10, "minimum": 0, "maximum": 20 },
                    "maxClusters": { "type": "integer", "default": 50, "minimum": 1, "maximum": 200 },
                    "scopeAssetIds": { "type": "array", "items": { "type": "string" } },
                    "includePhashFallback": { "type": "boolean", "default": true }
                }
            }),
        },
        ToolSpec {
            name: "list_reference_packs",
            description: "列出素材库中已保存的多模态参考包（ReferencePack）列表，包含角色/风格/光影设定摘要",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "default": 50, "minimum": 1, "maximum": 500 }
                }
            }),
        },
        ToolSpec {
            name: "get_reference_pack",
            description: "读取指定 ReferencePack 的完整 Prompt 模板、风格便签与有序参考图（含角色 role 与权重 weight）",
            tier: AgentPermissionTier::Read,
            input_schema: json!({
                "type": "object",
                "required": ["packId"],
                "properties": {
                    "packId": { "type": "string", "description": "参考包 ID" }
                }
            }),
        },
        ToolSpec {
            name: "create_reference_pack",
            description: "创建新的多模态参考包 ReferencePack（或从指定 Moodboard 白板 Frame 一键同步创建）",
            tier: AgentPermissionTier::Organize,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "参考包名称" },
                    "promptTemplate": { "type": "string", "description": "正向 Prompt 模板" },
                    "negativePrompt": { "type": "string", "description": "反向 Prompt" },
                    "styleNotes": { "type": "string", "description": "风格/配色/灯光便签说明" },
                    "sourceBoardId": { "type": "string", "description": "可选：来源白板 ID（传入后若未提供 items 则自动从该白板/Frame 同步）" },
                    "sourceFrameId": { "type": "string", "description": "可选：来源 Frame 节点 ID" },
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["assetId"],
                            "properties": {
                                "assetId": { "type": "string" },
                                "role": { "type": "string", "enum": ["character", "style", "lighting", "composition", "reference"], "default": "reference" },
                                "weight": { "type": "number", "default": 1.0 }
                            }
                        }
                    }
                }
            }),
        },
    ]
}

/// 统一工具分发执行入口。
pub fn execute_tool(ctx: &ToolContext<'_>, name: &str, args: Value) -> MiaoResult<ToolOutput> {
    match name {
        "get_library_overview" => read_tools::get_library_overview(ctx, args),
        "get_ui_context" => read_tools::get_ui_context(ctx),
        "search_assets" => read_tools::search_assets(ctx, args),
        "get_asset_details" => read_tools::get_asset_details(ctx, args),
        "inspect_asset_image" => visual::inspect_asset_image(ctx, args),
        "list_folders" => read_tools::list_folders(ctx),
        "list_tags" => read_tools::list_tags(ctx, args),
        "list_smart_folders" => read_tools::list_smart_folders(ctx),
        "list_annotations" => read_tools::list_annotations(ctx, args),
        "list_boards" => read_tools::list_boards(ctx, args),
        "get_board_contents" => read_tools::get_board_contents(ctx, args),
        "render_board_preview" => visual::render_board_preview(ctx, args),
        "update_assets_metadata" => write_tools::update_assets_metadata(ctx, args),
        "set_asset_custom_meta" => write_tools::set_asset_custom_meta(ctx, args),
        "create_folder" => write_tools::create_folder(ctx, args),
        "assign_assets_to_folders" => write_tools::assign_assets_to_folders(ctx, args),
        "upsert_smart_folder" => write_tools::upsert_smart_folder(ctx, args),
        "add_asset_annotations" => write_tools::add_asset_annotations(ctx, args),
        "create_board" => write_tools::create_board(ctx, args),
        "mutate_board_nodes" => write_tools::mutate_board_nodes(ctx, args),
        "arrange_board_layout" => write_tools::arrange_board_layout(ctx, args),
        "export_asset" => visual::export_asset(ctx, args),
        "undo_action_batch" => write_tools::undo_action_batch(ctx, args),
        "list_stacks" => read_tools::list_stacks(ctx, args),
        "get_stack_detail" => read_tools::get_stack_detail(ctx, args),
        "manage_asset_stack" => write_tools::manage_asset_stack(ctx, args),
        "set_asset_provenance" => write_tools::set_asset_provenance(ctx, args),
        "propose_batch_organize" => write_tools::propose_batch_organize(ctx, args),
        "list_change_proposals" => read_tools::list_change_proposals(ctx, args),
        "list_suggested_tags" => read_tools::list_suggested_tags(ctx, args),
        "find_near_duplicate_clusters" => read_tools::find_near_duplicate_clusters(ctx, args),
        "list_reference_packs" => read_tools::list_reference_packs(ctx, args),
        "get_reference_pack" => read_tools::get_reference_pack(ctx, args),
        "create_reference_pack" => write_tools::create_reference_pack(ctx, args),
        other => Err(MiaoError::InvalidArgs(format!("未知工具: {other}"))),
    }
}

#[cfg(test)]
#[path = "agent_tools_tests.rs"]
mod tests;
