//! 自由白板（Moodboard）核心引擎模块：轻量场景图 + 局部坐标系 + FTS5 全文检索。

pub mod arrange;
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
            Self::Plain => "plain",
            Self::Dots => "dots",
            Self::Grid => "grid",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "plain" => Ok(Self::Plain),
            "dots" => Ok(Self::Dots),
            "grid" => Ok(Self::Grid),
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
            Self::Frame => "frame",
            Self::Image => "image",
            Self::Text => "text",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "frame" => Ok(Self::Frame),
            "image" => Ok(Self::Image),
            "text" => Ok(Self::Text),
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
        Self { x: 0.0, y: 0.0, zoom: 1.0 }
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

/// 单个脏节点的增量补丁（双层 `Option` 区分「不改」与「显式清空为 NULL」）。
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

pub use arrange::{arrange_nodes, ArrangeMode};
pub use export::{export_mboard, export_mboard_pooled, MboardExportOutcome};
pub use geometry::{
    align_nodes, normalize_nodes, reparent_node, to_local, to_world, AlignOp, NodeGeo,
    NormalizeMode,
};
pub use store::{
    commit_patch, create_board, delete_board, list_boards, load_board,
    referenced_boards_for_assets, rename_board, search_board_text,
};
pub use zorder::{
    bring_batch_to_front, bring_forward, bring_to_front, move_between, next_bottom, next_top,
    send_backward, send_batch_to_back, send_to_back, ZOrderChange,
};

#[cfg(test)]
#[path = "board_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod geometry_tests;
