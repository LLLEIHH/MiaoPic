//! 设备隔离的不可变追加操作日志（`oplogs/{device_id}/{ts_ms:013}_{seq:04}.jsonl`）。

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

fn default_hdr_type() -> String {
    "none".to_string()
}

/// 单条同步操作日志记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpEntry {
    pub op_id: String,
    pub hlc: String,
    pub device_id: String,
    pub kind: OpKind,
}

/// 资产字段级 LWW 变更枚举（不同字段独立槽位，并发编辑互不覆盖）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum AssetFieldValue {
    Rating(i64),
    Note(String),
    SourceUrl(String),
    Trashed { is_trashed: bool, trashed_at: Option<i64> },
}

/// 支持跨端同步的实体变更类型。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OpKind {
    AssetUpsert {
        id: String,
        rel_path: String,
        file_name: String,
        ext: String,
        file_size: i64,
        file_hash: String,
        natural_width: i64,
        natural_height: i64,
        aspect_ratio: f64,
        color_mode: String,
        bit_depth: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icc_profile: Option<String>,
        #[serde(default = "default_hdr_type")]
        hdr_type: String,
        imported_at: i64,
        mtime_ms: i64,
    },
    AssetDelete { id: String },
    AssetSetField {
        asset_id: String,
        #[serde(flatten)]
        change: AssetFieldValue,
    },
    AssetTagSet { asset_id: String, tag_name: String, present: bool },
    FolderUpsert {
        id: String,
        parent_id: Option<String>,
        name: String,
        path: String,
        sort_order: String,
        color: Option<String>,
        icon: Option<String>,
    },
    FolderDelete { id: String },
    AssetFolderSet { asset_id: String, folder_id: String, present: bool },
    BoardUpsert {
        id: String,
        name: String,
        folder_id: Option<String>,
        viewport_x: f64,
        viewport_y: f64,
        viewport_zoom: f64,
        bg_style: String,
    },
    BoardDelete { id: String },
    BoardNodeUpsert {
        id: String,
        board_id: String,
        parent_id: Option<String>,
        node_type: String,
        asset_id: Option<String>,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        rotation: f64,
        z_index: String,
        props_json: String,
    },
    BoardNodeDelete { board_id: String, node_id: String },
    AnnotationUpsert {
        id: String,
        asset_id: String,
        x_norm: f64,
        y_norm: f64,
        content: String,
        color: String,
    },
    AnnotationDelete { id: String, asset_id: String },
    PluginMetaSet {
        asset_id: String,
        plugin_id: String,
        meta_key: String,
        present: bool,
        #[serde(default)]
        meta_value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        num_value: Option<f64>,
    },
}

pub fn encode_jsonl(entries: &[OpEntry]) -> MiaoResult<Vec<u8>> {
    let mut out = String::new();
    for entry in entries {
        out.push_str(
            &serde_json::to_string(entry)
                .map_err(|e| MiaoError::Unknown(format!("序列化 OpLog 失败: {e}")))?,
        );
        out.push('\n');
    }
    Ok(out.into_bytes())
}

pub fn decode_jsonl(bytes: &[u8]) -> MiaoResult<Vec<OpEntry>> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| MiaoError::InvalidArgs(format!("OpLog UTF-8 解码失败: {e}")))?;
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then(|| {
                serde_json::from_str::<OpEntry>(trimmed).map_err(|e| {
                    MiaoError::InvalidArgs(format!("OpLog 第 {} 行 JSON 非法: {e}", idx + 1))
                })
            })
        })
        .collect()
}

pub fn oplog_segment_key(device_id: &str, ts_ms: u64, seq: u32) -> String {
    format!("oplogs/{device_id}/{ts_ms:013}_{seq:04}.jsonl")
}
