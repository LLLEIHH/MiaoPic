//! 自由白板（Moodboard）核心引擎模块（Step 1.6）。
//!
//! ## 模块职责划分（对齐 `miaopic_v1_3.md` §七 与红线 8）
//!
//! | 子模块 | 职责 |
//! |---|---|
//! | [`store`] | `boards` / `board_nodes` / `board_text_fts` SQLite 读写与单事务脏节点落库 |
//! | [`geometry`] | 局部↔世界坐标换算、Frame 拖入/拖出、跨小画板对齐/分布、PureRef 四种规格化 |
//! | [`zorder`] | 基于 `db::fractional` 的 $O(1)$ 分数索引图层排序与键耗尽自动重排 |
//! | [`export`] | `.mboard` ZIP 导出（`board.json` + 可选原图打包，纯 Rust 零外链依赖） |
//!
//! ## 核心架构原则
//!
//! 1. **轻量场景图**：只存坐标、样式与 `asset_id` 轻量引用，绝不重复拷贝原图。
//! 2. **扁平存储 + 局部坐标系**：小画板（Frame）与组内节点同存 `board_nodes`，
//!    子节点的 `(x, y)` 相对 `parent_id` 存储，拖动含 50 张图的 Frame 仅需更新 1 行。
//! 3. **原图删除降级**：`board_nodes.asset_id` 声明 `ON DELETE SET NULL`，
//!    主库永久删除素材时白板节点保留原位并降级为占位符（`asset_id = None`）。
//! 4. **直通全文检索**：`text` 正文与 `frame` 标题经 jieba 分词同步写入 `board_text_fts`，
//!    支撑 Omni-Bar `B/` 白板检索。

pub mod export;
pub mod fts;
pub mod geometry;
pub mod patch;
pub mod store;
pub mod zorder;

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 白板背景网格样式（对齐 `boards.bg_style`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardBgStyle {
    Plain,
    #[default]
    Dots,
    Grid,
}

impl BoardBgStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            BoardBgStyle::Plain => "plain",
            BoardBgStyle::Dots => "dots",
            BoardBgStyle::Grid => "grid",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "plain" => Ok(BoardBgStyle::Plain),
            "dots" => Ok(BoardBgStyle::Dots),
            "grid" => Ok(BoardBgStyle::Grid),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知白板背景样式 {other:?}，只允许 plain / dots / grid"
            ))),
        }
    }
}

/// 白板节点类型（对齐 `board_nodes.type`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoardNodeType {
    Frame,
    Image,
    Text,
}

impl BoardNodeType {
    pub fn as_str(self) -> &'static str {
        match self {
            BoardNodeType::Frame => "frame",
            BoardNodeType::Image => "image",
            BoardNodeType::Text => "text",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "frame" => Ok(BoardNodeType::Frame),
            "image" => Ok(BoardNodeType::Image),
            "text" => Ok(BoardNodeType::Text),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知白板节点类型 {other:?}，只允许 frame / image / text"
            ))),
        }
    }
}

/// 白板视口状态。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            zoom: 1.0,
        }
    }
}

/// 白板元信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardMeta {
    pub id: String,
    pub name: String,
    pub folder_id: Option<String>,
    pub viewport: Viewport,
    pub bg_style: BoardBgStyle,
    pub thumb_path: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 白板列表摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardSummary {
    pub id: String,
    pub name: String,
    pub folder_id: Option<String>,
    pub bg_style: BoardBgStyle,
    pub node_count: i64,
    pub thumb_path: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 图片节点关联的主库素材摘要（`load_board` 通过 LEFT JOIN 附带）。
///
/// 原素材被删除后 `BoardNode.asset_id` 变为 `None`、`asset` 也为 `None`，
/// 前端据此渲染「原素材已移除，点击替换或移除」占位符。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardAssetRef {
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub natural_width: i64,
    pub natural_height: i64,
    pub abs_path: String,
    pub is_offline: bool,
    pub is_trashed: bool,
}

/// 完整的白板节点。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardNode {
    pub id: String,
    pub board_id: String,
    pub parent_id: Option<String>,
    pub node_type: BoardNodeType,
    pub asset_id: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub z_index: String,
    pub props_json: String,
    pub updated_at: i64,
    pub asset: Option<BoardAssetRef>,
}

/// 单个脏节点的增量补丁（用于 `commit_patch`）。
///
/// - 新节点：`id` 在库中不存在，必须提供 `node_type`，其余字段缺省用默认值。
/// - 既有节点：仅覆盖 `Some(...)` 字段；`parent_id` / `asset_id` 使用双层 `Option`
///   区分「不修改（`None`）」与「显式清空为 NULL（`Some(None)`）」。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardNodeUpsert {
    pub id: String,
    pub parent_id: Option<Option<String>>,
    pub node_type: Option<BoardNodeType>,
    pub asset_id: Option<Option<String>>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub rotation: Option<f64>,
    pub z_index: Option<String>,
    pub props_json: Option<String>,
}

/// 一次增量提交补丁（在单个 SQLite 事务中原子写入）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardPatch {
    pub viewport: Option<Viewport>,
    pub bg_style: Option<BoardBgStyle>,
    pub upserts: Vec<BoardNodeUpsert>,
    pub delete_ids: Vec<String>,
}

/// 白板文字 / Frame 标题全文检索命中项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardTextHit {
    pub board_id: String,
    pub board_name: String,
    pub node_id: String,
    pub node_type: BoardNodeType,
    pub content: String,
}

pub use export::{export_mboard, MboardExportOutcome};
pub use geometry::{
    align_nodes, normalize_nodes, reparent_node, to_local, to_world, AlignOp, NodeGeo,
    NormalizeMode,
};
pub use store::{
    commit_patch, create_board, delete_board, list_boards, load_board,
    referenced_boards_for_assets, rename_board, search_board_text,
};
pub use zorder::{
    bring_to_front, move_between, next_bottom, next_top, send_to_back, ZOrderChange,
};

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod geometry_tests;
