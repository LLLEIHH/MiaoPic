# MiaoPic v3 内置 AI API 与 MCP 架构设计规范

> **状态**：设计定稿（待 M1 立项实施）  
> **适用版本**：MiaoPic v3.1+（Rust `miaopic-core` + `miaopic-ffi` + Qt 6 Quick）  
> **前置基线**：SQLite Schema `v8`（见 [schema.sql](../schema.sql) 与 [migrate.rs](../crates/miaopic-core/src/db/migrate.rs)）、Sidecar 插件协议 `apiVersion = "1.0"`（见 [plugin-development.md](./plugin-development.md)）

---

## 目录

1. [产品定位与核心架构原则](#1-产品定位与核心架构原则)
2. [总体架构与 Crate 划分](#2-总体架构与-crate-划分)
3. [模块一：统一 AI 模型与凭证配置中心（`miaopic-ai`）](#3-模块一统一-ai-模型与凭证配置中心miaopic-ai)
4. [模块二：统一工具层、分级权限与批次撤销护栏](#4-模块二统一工具层分级权限与批次撤销护栏)
5. [模块三：混合形态 MCP Server 与二期 MCP Client（`miaopic-mcp`）](#5-模块三混合形态-mcp-server-与二期-mcp-clientmiaopic-mcp)
6. [模块四：内置 AI 对话侧边栏、视觉整理与语义检索](#6-模块四内置-ai-对话侧边栏视觉整理与语义检索)
7. [模块五：ComfyUI 模板注册表、生图/修图与衍生血缘](#7-模块五comfyui-模板注册表生图修图与衍生血缘)
8. [数据库 Schema 扩展规划（v9 ~ v11）](#8-数据库-schema-扩展规划v9--v11)
9. [Sidecar 插件宿主 RPC 扩展（`ai.*` / `board.*` / `annotation.*`）](#9-sidecar-插件宿主-rpc-扩展ai--board--annotation)
10. [分阶段实施路线与验收标准（M1 → M2 → M3）](#10-分阶段实施路线与验收标准m1--m2--m3)

---

## 1. 产品定位与核心架构原则

### 1.1 三大核心产品定位

1. **内置「AI 视觉整理与语义检索」**：让 MiaoPic 自身看懂图片，提供 VLM 自动打标/摘要/OCR、自然语言转 Omni-Bar、`sqlite-vec` 语义搜图、智能归类与空间图钉批注（`asset_annotations`）。
2. **内置「AIGC 创作闭环」**：内置对接 ComfyUI Workflow 模板、云端生图/修图 API 与反推 Prompt，并与画廊、灯箱、Moodboard 白板深度联动（生成产物自动血缘溯源与白板落位）。
3. **成为外部 AI Agent 最顺手的本地视觉素材库与白板引擎**：通过内置混合形态 MCP Server，让 Cursor、Claude Desktop、Antigravity 等外部 AI 实时感知当前桌面选区、按需看图、批量整理素材、编排白板并导出工程资源。

### 1.2 核心架构红线

- **统一工具层，零重复逻辑**：桌面端「内置 AI 对话侧边栏」与外部「MCP Server」共享同一套 Rust 工具注册表、权限矩阵、批次撤销日志与三级视觉供给管线。
- **永不覆盖原图，默认禁止删除**：所有生图/修图产物均存为新素材并建立衍生血缘；AI 与 MCP 默认不开放删除/移入回收站权限；只读素材库（`readOnly = true`）在核心层硬拦截一切写操作。
- **凭证与数据严格隔离**：API Key、Bearer Token 与本地服务密钥仅存于本机操作系统加密存储（Windows DPAPI / 凭据管理器等），绝不写入 `library.db`，绝不随 OpLog/NAS 同步泄露。
- **GPL-3.0 与轻量化约束**：所有新增 Rust 依赖必须通过 [deny.toml](../deny.toml) 许可证校验并支持 `.cargo-vendor` 离线构建；本地 ONNX 推理模型作为可选按需下载包，不撑大主安装包体积。

---

## 2. 总体架构与 Crate 划分

### 2.1 分层拓扑

```text
 外部 Agent (Cursor / Claude / Antigravity)         MiaoPic Qt 6 桌面端
       │                         │                  ├─ Preferences：AI 配置中心 / MCP 面板
  stdio (离线/代理)      Streamable HTTP            ├─ 右侧常驻：内置 AI 对话侧边栏 (M2)
       ▼                         │                  ├─ Omni-Bar：自然语言 & 语义混合检索
 [miaopic-mcp.exe] ──(在线代理)──┴──▶ [桌面内嵌 127.0.0.1 MCP Server] ◀──▶ Qt 实时选区 & UI 刷新
       │ (桌面未运行时直连 WAL)                  │
       └────────────────────────┬────────────────┘
                                ▼
       ┌──────────────────────────────────────────────────────────────┐
       │      统一工具层 + 4 档权限 + 批次撤销护栏 (miaopic-core)       │
       │  • 上下文感知   • 检索/语义/色彩   • 三级视觉供给 & 转码导出   │
       │  • 标签/目录/智能文件夹/图钉批注   • 白板编排与渲染            │
       │  • ComfyUI / 生图 / 修图 / 反推   • 批次 Undo                │
       └───────────────┬──────────────────────────────┬───────────────┘
                       ▼                              ▼
        [miaopic-core 引擎底座]                [miaopic-ai 协议与调度层]
        • SQLite WAL + FTS5 + sqlite-vec      • OpenAI 兼容 / Ollama / LM Studio
        • CIELAB / pHash / Moodboard          • Gemini / Anthropic 原生适配
        • PSD/RAW/HDR 解码与色调映射          • ComfyUI HTTP + WebSocket 客户端
        • Sidecar 插件宿主 (`ai.*` RPC)       • 可选本地 ONNX 运行包管理 (M2+)
```

### 2.2 Workspace Crate 划分

在现有 `v3/Cargo.toml` 成员基础上新增 2 个纯 Rust crate，避免将网络/协议依赖直接污染无网纯核心计算路径：

| Crate | 定位 | 核心职责 |
|---|---|---|
| `miaopic-core`（扩展） | 业务与数据内核 | 新增 `agent_tools/`（统一工具执行器、权限校验、批次撤销、三级视觉预览/裁切）、`db/ai_audit.rs`、`db/lineage.rs`、`db/vec_index.rs`（M2）；扩展 `plugin/rpc_dispatch.rs`（M3） |
| `miaopic-ai`（新增 `rlib`） | AI 协议与凭证层 | 全局加密凭证存储（DPAPI）、模型配置与槽位路由、OpenAI 兼容 / Gemini / Anthropic / ComfyUI HTTP+WS 客户端、结构化输出解析、工具调用 Loop（供内置对话侧边栏使用）、可选本地 ONNX 包管理 |
| `miaopic-mcp`（新增 `lib` + `bin`） | MCP 协议层与桥接器 | `lib`：可嵌入桌面端 `MiaoEngineHandle` Tokio 运行时的 Streamable HTTP MCP Server + 工具 Schema 映射；`bin`（`miaopic-mcp.exe`）：stdio MCP 桥接进程（自动探测桌面端发现文件并转发，离线时直连 SQLite WAL） |
| `miaopic-ffi`（扩展） | C ABI 边界 | 新增 `ai_api.rs`、`mcp_api.rs`、`agent_api.rs`；复用 `MiaoEngineHandle` 的 Tokio 运行时与 `MiaoFfiEventCallback` 向 Qt 推送流式回复、高危确认弹窗、MCP 写库后的 UI 增量刷新事件 |
| `apps/desktop-qt`（扩展） | Qt 6 表现层 | 新增 `AiController`、`McpController`、`PreferencesAiTab.qml`、`PreferencesMcpTab.qml`、`AiChatSidebar.qml`（M2）、`AiConfirmModal.qml`、`ComfyWorkflowModal.qml`（M3） |

### 2.3 桌面端实时联动机制（复用 `MiaoEngineHandle`）

[runtime.rs](../crates/miaopic-ffi/src/runtime.rs) 已提供 `MiaoEngineHandle`（多线程 Tokio 运行时 + `MiaoFfiEventCallback` 后台推事件）。在 `MiaoEngineHandle` 上挂载两个共享状态槽即可实现双向实时联动：

1. **Qt → Rust 实时上下文快照（`Arc<RwLock<UiContextSnapshot>>`）**：
   每当用户在 Qt 界面切换素材库、更改画廊选区、切换目录或打开/切换白板时，C++ 控制器通过零阻塞 FFI 调用 `miaopic_ui_sync_context(handle, json)` 更新快照，内容包括：
   - `libraryPath` / `libraryName` / `readOnly`
   - `activeView`: `"gallery" | "lightbox" | "board"`
   - `selectedAssetIds`: `string[]`
   - `activeFolderId`: `string | null`
   - `activeBoardId`: `string | null`
   - `selectedBoardNodeIds`: `string[]`
2. **Rust → Qt 异步推送事件（复用 `MiaoFfiEventCallback`）**：
   - `mcp.library_mutated`：`{ batchId, scopes: ["assets"|"folders"|"tags"|"smartFolders"|"annotations"|"board"], boardId?, assetIds? }` → Qt 立即定向刷新画廊、检查器或白板场景图。
   - `agent.confirm_required`：`{ requestId, source: "mcp"|"sidebar", title, summary, affectedCount, riskLevel, previewItems }` → Qt 弹出 `AiConfirmModal`，用户点击允许/拒绝后调用 `miaopic_agent_resolve_confirm(handle, requestId, approved)` 唤醒挂起的 Tokio `oneshot::Sender`。
   - `ai.chat_delta` / `ai.task_progress` → 驱动内置 AI 对话侧边栏流式打字与后台队列进度条。

### 2.4 新增 Rust 依赖选型原则（GPL-3.0 合规）

所有新增 crate 均采用 MIT / Apache-2.0（严格满足 [deny.toml](../deny.toml)）并同步 vendoring 到 `.cargo-vendor`：
- **HTTP 客户端**：`reqwest`（`rustls-tls-native-roots`, `json`, `stream`，零 OpenSSL 外部 DLL 依赖）。
- **本地 HTTP MCP Server**：`axum` + `hyper` + `tokio`（已在 workspace 中；仅绑定 `127.0.0.1`）。
- **WebSocket（ComfyUI 实时进度）**：`tokio-tungstenite`（`rustls-tls-native-roots`）。
- **Windows DPAPI 加密**：直接复用 `windows-sys` 新增 `Win32_Security_Cryptography` feature（零额外外部 crate）。
- **向量扩展（M2）**：`sqlite-vec`（Apache-2.0 / MIT），随 bundled SQLite 静态注册扩展入口。

---

## 3. 模块一：统一 AI 模型与凭证配置中心（`miaopic-ai`）

### 3.1 配置文件与加密凭证拆分

全局配置位于用户配置目录（例如 `%APPDATA%/MiaoPic/` 或便携目录 `.app-config/`）：

- **`ai-providers.json`（非敏感结构化配置）**：记录 Provider 列表、Base URL、协议类型、可用模型清单、任务槽位绑定、请求超时与并发限流。
- **敏感凭证（API Key / 自定义 Header Token / MCP Bearer Token）**：
  - 不以明文落入 `ai-providers.json` 或 `library.db`。
  - Windows 通过 `CryptProtectData` / `CryptUnprotectData`（DPAPI 当前用户范围）加密后存入独立 `ai-secrets.bin`；跨平台回退系统 Keyring。
  - `ai-providers.json` 中仅保留 `secretRef: "provider:<id>"` 占位引用。

### 3.2 支持的协议适配器

| 协议标识 (`protocol`) | 典型接入对象 | 支持能力 |
|---|---|---|
| `openai-compatible` | OpenAI / DeepSeek / 硅基流动 / OpenRouter / 阿里云百炼 / **Ollama** / **LM Studio** / vLLM | Chat (Text & Vision)、Tool Calling、Embeddings、Image Gen/Edit |
| `gemini` | Google Gemini API（Native REST） | Chat (Text & Vision + Grounding 坐标)、Tool Calling、Embeddings、Imagen / Nano Banana 生图修图 |
| `anthropic` | Anthropic Claude API（Native Messages） | Chat (Text & Vision)、Tool Calling |
| `comfyui` | 本地或局域网 ComfyUI 服务（HTTP + WebSocket） | 工作流提交 (`/prompt`)、上传参考图 (`/upload/image`)、WS 进度监听、拉取输出图 (`/view`) |
| `local-onnx`（M2+ 可选包） | 按需下载的本地模型包（SigLIP / CLIP / WD14 Tagger） | 离线零 Token 语义向量提取与高速批量打标 |

### 3.3 任务能力槽位路由（Role-Based Slots）

用户一次配置多个 Provider 后，在设置页按任务角色指派默认模型：

```json
{
  "slots": {
    "vlm": { "providerId": "gemini-main", "model": "gemini-2.5-flash", "maxImageEdge": 1024 },
    "llm": { "providerId": "openai-main", "model": "gpt-4.1-mini" },
    "embedding": { "providerId": "ollama-local", "model": "siglip-so400m", "dimensions": 512 },
    "imageGen": { "providerId": "gemini-main", "model": "gemini-2.5-flash-image" },
    "comfyui": { "providerId": "comfy-local", "endpoint": "http://127.0.0.1:8188" }
  },
  "limits": {
    "maxConcurrency": 3,
    "maxBatchItemsWithoutConfirm": 20,
    "dailyTokenBudget": 0
  }
}
```

### 3.4 单素材库级覆盖（存于 `library.db` 的 `ai_library_prefs`）

不同素材库（例如「UI 设计库」「摄影原片库」「二次元抽卡库」）可单独配置：
- `tag_taxonomy_json`：推荐标签分组与受控词表（引导 AI 优先复用已有标签，减少脏标签）。
- `system_prompt_overrides_json`：自定义打标语言（中/英/双语）、摘要风格、Prompt 反推格式。
- `generated_output_policy`：索引库下的 AI 产物落盘策略（`library_ai_dir` 统一目录 / `sibling_dir` 原图同级目录）及子目录路径。

---

## 4. 模块二：统一工具层、分级权限与批次撤销护栏

### 4.1 4 档分级权限矩阵

桌面设置页为 **外部 MCP Server** 与 **内置 AI 侧边栏** 分别提供 4 档可独立勾选的权限开关（只读素材库下强制降级为仅 `read`）：

| 权限档位 | 标识 | 默认状态 | 允许范围 |
|---|---|---|---|
| **1. 只读查询** | `read` | 开启 | 读取库概览、当前桌面选区、Omni-Bar / 语义 / 主色检索、素材详情、EXIF/AI 元数据、三级预览看图、白板只读、图钉批注只读 |
| **2. 元数据与整理写入** | `organize` | 内置开启 / MCP 可选 | 写入标签/备注/星标/来源链接、写入插件/AI 扩展元数据、创建文件夹与归档、创建/更新智能文件夹、增改空间图钉批注 |
| **3. 白板编排** | `board` | 内置开启 / MCP 可选 | 新建白板、批量增删改 `frame`/`image`/`text` 节点、自动网格/分组排版、调整视口定位 |
| **4. 生图与磁盘导出** | `generate_export` | 默认关闭（需显式开启） | 调用 `export_asset` 转码写出文件到允许的目录、发起 ComfyUI 或云端生图/修图任务并入库 |

> **硬禁区**：`delete`（物理删文件）与 `trash`（移入回收站）**默认不在任何权限档位中暴露**；若后续需要，仅可作为“给素材打上 `AI-待清理` 标签由人工在 UI 审阅删除”的软流程实现。

### 4.2 批次事务撤销机制（Batch Undo）

每次 AI 或 MCP 发起一组写操作（例如一次批量打标、一次白板自动排版、一次归类），工具执行器自动分配 `batch_id`（ULID）并记录变更前快照（Before-State）到 `ai_action_batches` 与 `ai_action_ops`：

- 支持的原子回滚类型：
  - `asset_meta_patch`：还原修改前的 `rating`、`note`、`source_url`、`tags` 集合与 `plugin_asset_meta` 键值。
  - `asset_folder_assign`：还原变更前的 `asset_folders` 关联。
  - `folder_create` / `smart_folder_create`：删除空新建目录或新建智能文件夹。
  - `annotation_create` / `annotation_update`：删除新增图钉或还原旧坐标与文本。
  - `board_patch`：回放白板节点逆向 Patch（复用 `miaopic-core::board::patch`）。
- 桌面端在「AI 操作历史」抽屉与 Toast 提示中提供 **一键撤销（Undo Batch）**，MCP 也暴露 `undo_action_batch` 供 Agent 自纠。

### 4.3 高危与预算确认门控

触发以下任意条件时，工具层不会直接落盘，而是通过 `agent.confirm_required` 挂起等待用户审批（桌面未运行时的 headless stdio 模式直接返回 `ERR_CONFIRMATION_REQUIRED` 拒绝执行）：
1. 单次调用影响素材数量 `> maxBatchItemsWithoutConfirm`（默认 20）。
2. 调用 `export_asset` 写出到磁盘（白名单目录外强制弹窗确认目标路径）。
3. 发起云端付费生图/修图或批量 ComfyUI 队列任务（展示预估张数与模型名称）。

### 4.4 三级视觉供给协议（解决大模型看大图痛点）

针对 PSD、RAW、OpenEXR、UltraHDR、4K+ 超大图：

| 层级 | 触发方式 | 返回载体 | 关键处理 |
|---|---|---|---|
| **L1 轻量元信息** | `search_assets` / `get_asset_details` | 纯 JSON 文本 | 返回 ID、文件名、宽高、纵横比、CIELAB 主色 HEX、标签、备注、EXIF/AI 元数据、文件夹与缩略图缓存路径，单条 < 400 tokens |
| **L2 按需看图预览** | `inspect_asset_image` / `render_board_preview` | MCP `ImageContent`（Base64 WebP/JPEG） | 复用 `miaopic-core` 解码管线：自动处理 PSD 合成层、RAW 显影、HDR→SDR（AgX/BT.2390）色调映射；默认缩放长边 `<= 1024px`（可选 `512`~`2048`）；支持传入归一化裁剪框 `crop: { x, y, w, h }` 局部放大查看细节 |
| **L3 工程转码导出** | `export_asset` | 目标磁盘路径 + 导出元信息 | 复用 `rpc_media_export` 管线，输出 `webp/png/jpg/avif/ico/...`，支持指定长边、质量、透明底色、HDR 色调映射，直接服务 IDE 前端/游戏工程取料 |

---

## 5. 模块三：混合形态 MCP Server 与二期 MCP Client（`miaopic-mcp`）

### 5.1 混合传输与运行生命周期

#### 模式 A：桌面端内嵌 Streamable HTTP MCP Server（首选）
- 开关位于「偏好设置 → MCP 服务」，开启后仅监听 `http://127.0.0.1:<port>/mcp`（默认端口 `47821`，端口冲突自动顺延），强制校验 `Authorization: Bearer <token>` 与 `Origin` 头防 DNS Rebinding 攻击。
- 启动后在用户运行目录写入发现文件 `%LOCALAPPDATA%/MiaoPic/mcp-runtime.json`（权限仅当前用户可读）：
  ```json
  {
    "pid": 18420,
    "endpoint": "http://127.0.0.1:47821/mcp",
    "token": "mp_mcp_...",
    "activeLibraryPath": "D:/Assets/MiaoLib",
    "startedAt": 1797168000000
  }
  ```
- 桌面端关闭时自动清理 `mcp-runtime.json`。

#### 模式 B：轻量 stdio 桥接可执行文件（`miaopic-mcp.exe`）
- 兼容仅支持 stdio 的 MCP 客户端（如 Claude Desktop 及传统配置），支持参数：
  - `miaopic-mcp --library <可选默认库路径> --readonly <可选强制只读>`
- **路由策略**：
  1. 启动及每次调用前检查 `mcp-runtime.json` 对应 PID 与本地 HTTP `/health` 是否存活；
  2. **桌面在线**：透明将 JSON-RPC 请求代理到桌面端 `127.0.0.1` HTTP MCP Server（享受当前桌面选区感知 + Qt 实时刷新 + 桌面确认弹窗）；
  3. **桌面离线**：若提供 `--library`（或存在最近打开的默认库配置），则降级为 headless 模式，使用 `miaopic-core` 直接以 SQLite WAL 模式打开库并执行只读/受控操作（此时 `get_ui_context` 返回 `desktopOnline: false`，高危需弹窗类操作返回明确提示）。

### 5.2 MCP Tools 完整清单

所有 Tool 名称采用 `snake_case`，与内置 AI 对话侧边栏的 Function Calling Schema 完全同源：

#### A. 上下文与库概览（权限：`read`）
| Tool 名称 | 用途 | 核心入参 | 返回摘要 |
|---|---|---|---|
| `get_library_overview` | 获取当前库统计、根目录/离线状态、文件夹树概览、高频标签与已启用的搜索字段 | `{ includeFolders?: bool, topTagsLimit?: int }` | 库模式、只读状态、总素材数、文件夹树、Top 标签、自定义 `searchFields` |
| `get_ui_context` | 获取桌面端实时上下文（当前视图、选中素材、当前目录、活动白板及选中节点） | `{}` | `{ desktopOnline, activeView, selectedAssetIds, activeFolderId, activeBoardId, selectedBoardNodeIds }` |

#### B. 检索与发现（权限：`read`）
| Tool 名称 | 用途 | 核心入参 | 返回摘要 |
|---|---|---|---|
| `search_assets` | 综合检索（支持 Omni-Bar 指令、目录、标签、星标、主色 HEX+容差、**M2 语义文本/以图搜图**） | `{ queryText?, semanticQuery?, similarToAssetId?, colorHex?, colorTolerance?, folderId?, tagIds?, minRating?, sort?, limit?(<=100), offset? }` | `{ total, items: AssetCardLite[] }`（L1 轻量元信息） |
| `get_asset_details` | 批量获取素材完整元数据、路径、CIELAB 配色板、EXIF/AI 参数、衍生血缘与图钉批注 | `{ assetIds: string[] }` | `AssetDetailFull[]` |
| `inspect_asset_image` | **L2 按需看图**：返回缩放/色调映射后的图像内容，支持归一化局部裁切看细节 | `{ assetId, maxEdge?(默认1024), format?("webp"|"jpeg"), crop?: { x, y, w, h } }` | MCP `ImageContent` + 实际渲染尺寸与裁切说明 |
| `list_folders` | 获取完整文件夹树与素材计数 | `{ parentId? }` | `FolderNode[]` |
| `list_tags` | 获取标签列表（按分组或关键词筛选） | `{ groupName?, keyword? }` | `TagInfo[]` |
| `list_smart_folders` | 获取所有智能文件夹及其 Omni-Bar 指令 | `{}` | `SmartFolderInfo[]` |
| `list_annotations` | 获取指定素材的所有空间图钉批注 | `{ assetId }` | `AssetAnnotation[]` |

#### C. 整理、标注与批注（权限：`organize`）
| Tool 名称 | 用途 | 核心入参 | 返回摘要 |
|---|---|---|---|
| `update_assets_metadata` | 批量增删标签、更新备注/星标/来源链接（支持 `appendNote` 避免覆盖人工备注） | `{ assetIds, addTags?, removeTags?, rating?, note?, noteMode?("append"|"replace"), sourceUrl?, reason? }` | `{ batchId, updated }` |
| `set_asset_custom_meta` | 写入结构化 AI/自定义元数据（自动可被 Omni-Bar `META:` 检索） | `{ assetId, namespace?("miaopic.ai"), entries: [{ key, value, numValue? }] }` | `{ batchId, written }` |
| `create_folder` | 创建新目录 | `{ name, parentId?, color?, icon? }` | `{ batchId, folder }` |
| `assign_assets_to_folders` | 批量将素材加入/移动/移出文件夹 | `{ assetIds, folderIds, mode: "add"|"replace"|"remove" }` | `{ batchId, affected }` |
| `upsert_smart_folder` | 创建或更新智能文件夹（自动校验 Omni-Bar AST 合法性） | `{ id?, name, queryText }` | `{ batchId, smartFolder }` |
| `add_asset_annotations` | 在素材上添加带归一化坐标 `(xNorm, yNorm)` 的空间图钉批注 | `{ assetId, pins: [{ xNorm, yNorm, content, color? }] }` | `{ batchId, annotations }` |
| `update_asset_annotation` | 更新已有图钉的文案、位置或颜色 | `{ annotationId, content?, xNorm?, yNorm?, color? }` | `{ batchId, annotation }` |

#### D. Moodboard 白板读取与编排（读取：`read` / 写入：`board`）
| Tool 名称 | 用途 | 核心入参 | 返回摘要 |
|---|---|---|---|
| `list_boards` | 列出所有白板元信息 | `{ folderId?, keyword? }` | `BoardMeta[]` |
| `get_board_contents` | 读取白板全部节点（`frame` / `image` / `text`、坐标、层次、关联素材摘要与便签文本） | `{ boardId, includeAssetSummary?: bool }` | `{ board, nodes, linkedAssets }` |
| `render_board_preview` | **L2 白板看图**：渲染白板整板或指定 Frame 的预览图，让 Agent 直观检查排版视觉效果 | `{ boardId, frameNodeId?, maxEdge?(默认1280) }` | MCP `ImageContent` + 画布边界坐标 |
| `create_board` | 新建白板（可选关联目录与背景网格样式） | `{ name, folderId?, bgStyle?("plain"|"dots"|"grid") }` | `{ batchId, board }` |
| `mutate_board_nodes` | 批量增删改白板 `frame`/`image`/`text` 节点（支持父子挂载、位置、宽高、旋转、配色、非破坏裁剪框） | `{ boardId, ops: BoardNodeOp[] }` | `{ batchId, createdIds, updatedCount, removedCount }` |
| `arrange_board_layout` | 调用内置排版引擎对白板节点或 Frame 内元素执行网格/瀑布流/分区自动排布 | `{ boardId, frameNodeId?, nodeIds?, mode: "grid"|"masonry"|"columns"|"row", gap?, columns? }` | `{ batchId, arrangedCount, bounds }` |

#### E. AIGC、导出与撤回（`generate_export` / `organize`）
| Tool 名称 | 用途 | 核心入参 | 返回摘要 |
|---|---|---|---|
| `export_asset` | **L3 工程导出**：转码/缩放/色调映射并落盘到指定路径（如 IDE 项目 `public/assets/`） | `{ assetId, outputPath, format, quality?, maxEdge?, hdrToSdr?, toneMap?, backgroundHex? }` | `{ outputPath, width, height, bytes, format }` |
| `reverse_prompt`（M2/M3） | 调用内置 VLM 为指定素材反推 SD / Flux / Midjourney 提示词并可选写入元数据 | `{ assetId, targetStyle?("flux"|"sdxl"|"midjourney"|"general"), saveToMeta?: bool }` | `{ prompt, negativePrompt?, tags, batchId? }` |
| `list_comfy_workflows`（M3） | 列出用户已注册的 ComfyUI 工作流模板与可调参数槽位 | `{}` | `ComfyWorkflowTemplate[]` |
| `run_image_generation`（M3） | 通过云端生图/修图 API 或 ComfyUI 模板生成新图，自动入库记录血缘，可选落位到指定白板参考图旁 | `{ provider: "cloud"|"comfyui", workflowId?, prompt, negativePrompt?, referenceAssetIds?, params?, placeOnBoardId?, anchorNodeId? }` | `{ taskId, status, generatedAssetIds?, placedNodeIds? }` |
| `undo_action_batch` | 撤销指定 `batchId` 的 AI/MCP 写操作 | `{ batchId }` | `{ undoneOps, summary }` |

### 5.3 MCP Resources 与 Prompts

- **Resources（便于支持 `@` 引用的客户端直接订阅/挂载）**：
  - `miaopic://library/overview` — 当前素材库统计、目录树与标签概览（JSON）
  - `miaopic://ui/selection` — 桌面端当前选区与活动白板上下文（JSON）
  - `miaopic://asset/{asset_id}/meta` — 单素材完整元数据与血缘（JSON）
  - `miaopic://board/{board_id}` — 白板完整结构化场景图（JSON）
- **Prompts（内置高质量工作流模板）**：
  - `build_moodboard_from_brief` — 根据主题 Brief 自动检索素材、新建白板、分 Frame 排版并写设计说明卡片。
  - `audit_library_hygiene` — 体检标签同义重复、空目录、未分类素材与离线卷并输出整理提案。
  - `board_to_design_spec` — 读取指定白板的参考图与文字节点，提炼配色 Token 与设计规范文档。

### 5.4 客户端一键配置（桌面设置页自动生成）

**方式 1：Streamable HTTP（推荐 Cursor / Antigravity 等原生 HTTP MCP 客户端）**
```json
{
  "mcpServers": {
    "miaopic": {
      "url": "http://127.0.0.1:47821/mcp",
      "headers": {
        "Authorization": "Bearer mp_mcp_<自动生成随机令牌>"
      }
    }
  }
}
```

**方式 2：Stdio 桥接器（推荐 Claude Desktop 或需要离线访问场景）**
```json
{
  "mcpServers": {
    "miaopic": {
      "command": "C:/Program Files/MiaoPic/miaopic-mcp.exe",
      "args": ["--library", "D:/Assets/MiaoLib"]
    }
  }
}
```

### 5.5 二期扩展：内置 AI 侧边栏的 MCP Client（M3）

在 M3 为 `miaopic-ai` 增加轻量 **MCP Client Manager**：
- 用户在「偏好设置 → 外部 MCP 工具」添加第三方 MCP Server（如 Figma MCP、Blender MCP、Notion/Obsidian MCP、Web Search MCP，支持 stdio 与 Streamable HTTP）。
- 内置 AI 对话侧边栏的 Agent Loop 自动把 **MiaoPic 内置工具** 与 **外部 MCP 工具** 合并进同一个工具池（外部工具以 `ext.<server>.<tool>` 命名空间隔离，并在调用前按配置显示确认卡片）。

---

## 6. 模块四：内置 AI 对话侧边栏、视觉整理与语义检索

### 6.1 右侧常驻 AI 对话侧边栏（`AiChatSidebar.qml`）

- **布局协同**：位于主窗口右侧，可与 `FloatingInspector` 切换或并列折叠，沿用 Monolith Glass 视觉语言。
- **自动附着上下文 Chips**：底部输入框上方自动显示当前画廊选中项（如 `已选 6 张素材`）或当前打开的白板（如 `当前白板：品牌视觉提案`），用户可勾选“随消息附带缩略图”。
- **Agent Loop 执行闭环**：
  1. 用户提问（如“帮我给这几张图打标签并提取海报文案，再挑出 3 张冷色调的放到新白板里”）。
  2. Rust `miaopic-ai` 执行多轮 Function Calling（直接调用第 4 节统一工具层），实时推送思考/工具调用折叠条与流式 Markdown 回复。
  3. 回复中渲染**可点击的素材缩略图卡片**、**跳转白板按钮**与该轮次变更的**一键撤销按钮**。
- **会话持久化**：按素材库保存在 `ai_chat_sessions` / `ai_chat_messages` 表中，支持新建、切换、清空会话。

### 6.2 批量视觉整理流水线（打标 / 摘要 / OCR / 归类 / 图钉）

- **统一后台任务队列**：支持暂停、取消、失败重试与断点续跑（跳过已处理且 `file_hash` 未变的素材）。
- **省 Token 预处理**：默认先用 `miaopic-core` 缩放为 `<= 1024px` WebP（JPEG 回退），避免直接上传几十 MB 原图；支持单张或 2x2 拼图模式提速。
- **智能标签与备注合并规则**：
  - 优先对齐当前库已有的 `tags`（防止同义词碎片化），新标签可按设置打入 `AI` 分组或直接合并。
  - 默认以追加/结构化段落方式更新 `note`，不覆盖用户手工填写的备注。
- **空间图钉批注（`asset_annotations`）**：
  - 调用支持 Grounding 的 VLM，约定严格 JSON 输出 `[{ "x": 0.42, "y": 0.31, "label": "视觉焦点", "comment": "...", "color": "#FF5A1F" }]`，校验坐标 `[0.0, 1.0]` 后直接调用 `add_asset_annotations` 落库并在灯箱/检查器即时高亮展示。

### 6.3 `sqlite-vec` 语义检索与自然语言转 Omni-Bar

- **混合检索引擎**：
  - 启用 [schema.sql](../schema.sql#L266-L271) 预留的 `vec_assets` 虚拟表，配套 `asset_embeddings_meta` 记录模型名、维度与 `file_hash`（模型切换或图片修改时自动增量重建，避免混用不同空间向量）。
  - 支持 **以文搜图**（Query Text → Embedding → KNN）、**以图搜图**（直接取目标 `asset_id` 向量或现算上传图向量 → KNN）。
  - **混合打分融合**：先应用 Omni-Bar 结构化过滤（目录/格式/分辨率/星标/CIELAB 主色/扩展元数据），再与 FTS5 + 向量相似度做 RRF（Reciprocal Rank Fusion）重排。
- **自然语言转 Omni-Bar**：
  - 在 `OmniBarShell.qml` 输入 `?` 前缀或点击 AI 搜索图标，输入自然语言（如“上周导入的高清竖图赛博朋克角色”）。
  - LLM 将结构化条件翻译为标准 Omni-Bar 指令（如 `H/W+1.2 W+1500 D-7d`），把语义描述部分（“赛博朋克角色”）交给 `sqlite-vec` 语义通道，两路联合执行并把翻译结果透明展示在搜索栏下方供用户微调或一键存为智能文件夹。

---

## 7. 模块五：ComfyUI 模板注册表、生图/修图与衍生血缘

### 7.1 ComfyUI Workflow 模板注册表

用户可导入任意从 ComfyUI 导出的 **API Format JSON**，并在模板编辑器中把关键节点字段绑定为强类型输入槽位：

```json
{
  "id": "tpl_flux_img2img",
  "name": "Flux 图生图重绘",
  "category": "edit",
  "workflowJson": { "...": "原始 ComfyUI API JSON" },
  "bindings": [
    { "paramKey": "prompt", "label": "正向提示词", "type": "string", "nodeId": "6", "inputKey": "text" },
    { "paramKey": "image", "label": "参考图", "type": "asset_image", "nodeId": "12", "inputKey": "image" },
    { "paramKey": "denoise", "label": "重绘幅度", "type": "number", "min": 0.1, "max": 1.0, "default": 0.65, "nodeId": "3", "inputKey": "denoise" },
    { "paramKey": "seed", "label": "随机种子", "type": "seed", "nodeId": "3", "inputKey": "seed" }
  ],
  "outputNodeIds": ["9"]
}
```

- **执行流程**：
  1. `asset_image` 类型参数自动经 `miaopic-core` 导出标准 PNG 并上传至 ComfyUI `/upload/image`；
  2. 将表单/Agent 参数注入 `workflowJson` 提交 `/prompt`；
  3. 通过 WebSocket 订阅实时节点进度推送至 Qt 进度条；
  4. 执行完毕后拉取输出图，按落盘策略入库。
- **开箱预设**：官方内置常见轻量模板示例（一键抠图 RMBG、2x/4x 超分放大、文生图、图生图局部重绘）与云端统一生图/修图适配器。

### 7.2 产物落盘规则与衍生血缘（`asset_lineage`）

- **永不覆盖原图**：
  - **托管库（`managed`）**：按常规托管路径导入新素材，命名自动附带后缀（如 `<原名>_ai_<短时间戳>.png`）。
  - **索引库（`indexed`）**：按库级设置落盘至「AI 产物专用根目录」或「原图同级 `_ai_outputs/` 目录」，随后立刻执行单文件索引入库。
- **血缘记录**：
  - 写入 `asset_lineage(child_asset_id, parent_asset_id, relation_type, provider, model, workflow_id, prompt, params_json, created_at)`；
  - 同步写入 `plugin_asset_meta`（命名空间 `miaopic.ai`）以便检查器直接展示提示词/模型并支持 Omni-Bar 检索；
  - 右侧检查器新增「衍生关系」区块，支持在原图与衍生版本间一键跳转与并排对比（联动 `CompareOverlay.qml`）。
- **白板自动落位**：
  - 当从白板选中某参考图（或通过侧边栏/MCP 指定 `placeOnBoardId` + `anchorNodeId`）触发生成时，新素材入库后自动在锚点节点右侧偏移 `+32px` 处创建同比例 `image` 节点（若同组有多张生成图则纵向整齐排列），并通过 `mcp.library_mutated` 实时显示在白板上。

---

## 8. 数据库 Schema 扩展规划（v9 ~ v11）

当前 `CURRENT_SCHEMA_VERSION = 8`（见 [migrate.rs](../crates/miaopic-core/src/db/migrate.rs#L11)），按里程碑增量演进：

### 8.1 Migration `v9`（M1：审计撤销、血缘、单库 AI 偏好）

```sql
-- 1. AI / MCP 批次操作审计与事务撤销表
CREATE TABLE IF NOT EXISTS ai_action_batches (
    id              TEXT    PRIMARY KEY, -- ULID
    source          TEXT    NOT NULL CHECK (source IN ('mcp_http', 'mcp_stdio', 'sidebar', 'builtin_action')),
    client_name     TEXT    NOT NULL DEFAULT '',
    summary         TEXT    NOT NULL DEFAULT '',
    status          TEXT    NOT NULL DEFAULT 'applied' CHECK (status IN ('applied', 'undone', 'failed')),
    affected_count  INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    undone_at       INTEGER
);

CREATE TABLE IF NOT EXISTS ai_action_ops (
    id              TEXT    PRIMARY KEY, -- ULID
    batch_id        TEXT    NOT NULL REFERENCES ai_action_batches(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    op_type         TEXT    NOT NULL,    -- 'asset_meta_patch' | 'asset_folder_assign' | 'board_patch' | ...
    target_id       TEXT    NOT NULL,    -- asset_id / folder_id / board_id / annotation_id
    before_json     TEXT    NOT NULL,    -- 回滚所需的变更前快照
    after_json      TEXT    NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ai_action_batches_time ON ai_action_batches(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_ai_action_ops_batch    ON ai_action_ops(batch_id, seq DESC);

-- 2. AI 衍生血缘关系表（支持多参考图生图 N:M）
CREATE TABLE IF NOT EXISTS asset_lineage (
    child_asset_id  TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    parent_asset_id TEXT    NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    relation_type   TEXT    NOT NULL, -- 'img2img' | 'upscale' | 'rmbg' | 'inpaint' | 'variation' | 'export_copy'
    provider        TEXT    NOT NULL DEFAULT '',
    model           TEXT    NOT NULL DEFAULT '',
    workflow_id     TEXT    NOT NULL DEFAULT '',
    prompt          TEXT    NOT NULL DEFAULT '',
    params_json     TEXT    NOT NULL DEFAULT '{}',
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (child_asset_id, parent_asset_id)
);

CREATE INDEX IF NOT EXISTS idx_asset_lineage_parent ON asset_lineage(parent_asset_id, created_at DESC);

-- 3. 单素材库级 AI 偏好（不存密钥，仅存标签词表/提示词模板/索引库产物目录策略）
CREATE TABLE IF NOT EXISTS ai_library_prefs (
    key         TEXT    PRIMARY KEY,
    value_json  TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL
);
```

### 8.2 Migration `v10`（M2：语义向量索引 `sqlite-vec` 与内置对话会话）

```sql
-- 1. 语义向量元信息（跟踪模型/维度/文件哈希，支持切换模型自动增量重建）
CREATE TABLE IF NOT EXISTS asset_embeddings_meta (
    asset_id        TEXT    PRIMARY KEY REFERENCES assets(id) ON DELETE CASCADE,
    model_key       TEXT    NOT NULL, -- 如 'ollama:siglip-so400m' 或 'local:siglip-base'
    dimensions      INTEGER NOT NULL,
    source_hash     TEXT    NOT NULL, -- 对应 assets.file_hash
    updated_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_asset_emb_model ON asset_embeddings_meta(model_key, updated_at DESC);

-- 2. sqlite-vec 虚拟表（按当前库激活的向量维度动态创建，默认 512 / 768 / 1024）
-- CREATE VIRTUAL TABLE IF NOT EXISTS vec_assets USING vec0(
--     asset_id TEXT PRIMARY KEY,
--     embedding float[512] distance_metric=cosine
-- );

-- 3. 内置 AI 对话侧边栏会话持久化
CREATE TABLE IF NOT EXISTS ai_chat_sessions (
    id              TEXT    PRIMARY KEY, -- ULID
    title           TEXT    NOT NULL,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS ai_chat_messages (
    id              TEXT    PRIMARY KEY, -- ULID
    session_id      TEXT    NOT NULL REFERENCES ai_chat_sessions(id) ON DELETE CASCADE,
    role            TEXT    NOT NULL CHECK (role IN ('user', 'assistant', 'tool')),
    content         TEXT    NOT NULL DEFAULT '',
    attachments_json TEXT   NOT NULL DEFAULT '[]', -- 引用的 assetIds / boardId
    tool_calls_json TEXT    NOT NULL DEFAULT '[]',
    batch_id        TEXT    REFERENCES ai_action_batches(id) ON DELETE SET NULL,
    created_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ai_chat_msgs_session ON ai_chat_messages(session_id, created_at ASC);
```

### 8.3 Migration `v11`（M3：ComfyUI 模板库）

```sql
CREATE TABLE IF NOT EXISTS comfy_workflow_templates (
    id              TEXT    PRIMARY KEY, -- ULID 或内置固定 ID
    name            TEXT    NOT NULL,
    category        TEXT    NOT NULL DEFAULT 'general', -- 'txt2img' | 'img2img' | 'upscale' | 'rmbg' | 'inpaint' | 'general'
    description     TEXT    NOT NULL DEFAULT '',
    workflow_json   TEXT    NOT NULL,
    bindings_json   TEXT    NOT NULL DEFAULT '[]',
    output_nodes_json TEXT  NOT NULL DEFAULT '[]',
    is_builtin      INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);
```

> **同步策略说明**：`ai_action_batches`、`ai_action_ops`、`asset_embeddings_meta`、`vec_assets`、`ai_chat_*` 均为**本机派生/审计表**，不进入 Phase 2 OpLog 跨设备同步；`asset_lineage` 与 `ai_library_prefs`、`comfy_workflow_templates` 可按需纳入同步白名单。

---

## 9. Sidecar 插件宿主 RPC 扩展（`ai.*` / `board.*` / `annotation.*`）

在现有 [rpc_dispatch.rs](../crates/miaopic-core/src/plugin/rpc_dispatch.rs) 的 20 项 Host RPC 基础上，规划向后兼容的 `apiVersion = "1.1"` 扩展，让所有 Python / Node.js / Rust Sidecar 插件复用宿主 AI 配置与白板/图钉能力：

### 9.1 新增插件权限声明（`manifest.json`）

| 权限名 | 风险级别 | 说明 |
|---|---|---|
| `ai:invoke` | **高（调用模型/可能计费）** | 允许插件通过宿主配置的默认槽位调用 `ai.chat` / `ai.embed` / `ai.reversePrompt`（插件永远拿不到明文 API Key！） |
| `ai:generate` | **高（生图/外部服务）** | 允许插件触发 `ai.runComfyWorkflow` / `ai.generateImage` |
| `board:read` / `board:write` | 低 / 中 | 读写 Moodboard 白板与节点 |
| `annotation:write` | 中 | 读写图像空间图钉批注 |

### 9.2 新增 Plugin → Host RPC 方法

| 方法名 | 所需权限 | 能力说明 |
|---|---|---|
| `ai.capabilities` | `ai:invoke` | 查询宿主当前已配置哪些任务槽位（不返回任何密钥） |
| `ai.complete` | `ai:invoke` | 发起文本或带 `assetIds` 的多模态推理（宿主自动缩图、路由槽位并统计配额） |
| `ai.embed` | `ai:invoke` | 为文本或 `assetId` 生成语义向量 |
| `board.list` / `board.get` | `board:read` | 读取白板列表与节点场景图 |
| `board.create` / `board.mutateNodes` / `board.arrange` | `board:write` | 创建白板、批量增删改节点与自动排版（自动纳入批次撤销日志） |
| `annotation.list` | `library:read` | 列出素材图钉批注 |
| `annotation.add` / `annotation.update` | `annotation:write` | 添加/更新图钉批注 |
| `smartFolder.list` / `smartFolder.upsert` | `library:read` / `library:write` | 读取与创建智能文件夹 |

---

## 10. 分阶段实施路线与验收标准（M1 → M2 → M3）

### M1：统一内核 + AI 配置中心 + 混合形态 MCP Server（首期核心 MVP）

- **核心交付物**：
  1. `miaopic-ai`：Windows DPAPI 加密凭证存储、`ai-providers.json` 配置模型、OpenAI 兼容（含 Ollama/LM Studio）+ Gemini 协议客户端与连通性测试。
  2. `miaopic-core`：Migration `v9`（`ai_action_batches` / `ai_action_ops` / `asset_lineage` / `ai_library_prefs`）、统一工具层（`read` / `organize` / `board` / `export`）、4 档权限门控、批次 Undo、三级视觉供给（含 PSD/RAW/HDR 色调映射缩图与裁切、白板预览渲染）。
  3. `miaopic-mcp`：桌面内嵌 `127.0.0.1` Streamable HTTP MCP Server + `mcp-runtime.json` 发现协议 + `miaopic-mcp.exe` stdio 桥接器（在线代理 / 离线直连 SQLite WAL）。
  4. `miaopic-ffi` + `apps/desktop-qt`：实时桌面选区同步、MCP 变更定向刷新 UI、高危操作确认弹窗 `AiConfirmModal`、设置页 `PreferencesAiTab` & `PreferencesMcpTab`（含一键复制 Cursor/Antigravity/Claude 配置与操作撤销抽屉）。
- **M1 验收标准**：
  - 在 Cursor / Antigravity / Claude Desktop 中无需手写脚本，30 秒内完成配置并连通 MiaoPic；
  - 外部 Agent 能读取当前桌面选中的素材、用 L2 预览看懂 PSD/RAW/HDR 原图、批量打标签/建目录并**在 Qt 画廊实时刷新**；
  - 外部 Agent 能根据自然语言要求在 MiaoPic 中新建白板、创建 Frame、排布参考图与说明文字并**在 Qt 白板实时可见**；
  - 点击桌面端「一键撤销」可完整回滚该批次标签/目录/白板改动；只读素材库下所有写调用被 `ERR_READ_ONLY` 硬拦截。

### M2：内置 AI 对话侧边栏 + 视觉整理流水线 + `sqlite-vec` 语义搜图

- **核心交付物**：
  1. Migration `v10`（`asset_embeddings_meta`、`vec_assets`、`ai_chat_sessions` / `ai_chat_messages`）。
  2. Qt 右侧常驻 `AiChatSidebar.qml`（复用 M1 统一工具层、流式回复、选区/白板附着、资产卡片跳转与批次撤销）。
  3. 批量 VLM 整理任务队列：自动打标、摘要、OCR、智能归类、空间图钉批注（`asset_annotations`）与反推 Prompt。
  4. 启用 `sqlite-vec` 语义以文搜图 / 以图搜图 + Omni-Bar `?` 自然语言转结构化/混合检索 + 可选本地 ONNX 模型包下载管理。
- **M2 验收标准**：
  - 选中 50 张混合格式素材（含 PSD/JPG/PNG）一键运行视觉打标与摘要，支持中途取消/断点续跑，处理后可立即在 Omni-Bar 搜到图内文字与风格标签；
  - 在 Omni-Bar 输入自然语言可同时命中语义相近与结构化过滤条件，10 万级以下素材库语义检索延迟可控；
  - 在右侧 AI 对话侧边栏圈选当前白板，能连续多轮指挥 AI 增删节点、补全参考图与添加图钉批注。

### M3：ComfyUI 创作闭环 + Sidecar `ai.*` 宿主 RPC + 内置 MCP Client

- **核心交付物**：
  1. Migration `v11`（`comfy_workflow_templates`）、ComfyUI HTTP/WS 客户端与参数槽位映射编辑器、云端生图/修图统一适配。
  2. 衍生血缘检查器面板、托管/索引库产物落盘策略与白板参考图旁自动落位。
  3. 扩展 [rpc_dispatch.rs](../crates/miaopic-core/src/plugin/rpc_dispatch.rs) 升级至 `apiVersion = "1.1"`，开放 `ai.*` / `board.*` / `annotation.*` / `smartFolder.*`。
  4. `miaopic-ai` 新增 MCP Client Manager，允许内置 AI 对话侧边栏挂载外部 MCP Server（Figma / Blender / Notion 等）。
- **M3 验收标准**：
  - 导入任意 ComfyUI API JSON 并映射 3 个参数槽位后，可在灯箱或白板选中参考图一键生成新图，新图自动入库、记录 `asset_lineage` 并落位至白板参考图旁；
  - Python/Node Sidecar 插件声明 `ai:invoke` 权限即可免密钥调用宿主 VLM 能力；
  - 内置 AI 侧边栏可同时调用 MiaoPic 内部工具与 1 个外部 MCP Server 完成跨软件任务。
