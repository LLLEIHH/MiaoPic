//! 按设备隔离的不可变追加操作日志（Append-only OpLog，Phase 2.3 + Phase 5 完整实体覆盖）。
//!
//! 远端目录结构：
//! - `oplogs/{device_id}/{ts_ms}_{seq:04}.jsonl`：每台设备只写自己的目录，永不互相覆盖
//! - 每行一条 JSON `OpEntry`，携带 HLC 时间戳供字段级 LWW 合并

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

fn default_hdr_type() -> String {
    "none".to_string()
}

/// 单条同步操作日志记录。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpEntry {
    /// 全局唯一操作 ID（ULID）
    pub op_id: String,
    /// 规范 HLC 字符串（`{physical_ms:013}-{logical:06}-{device_id}`）
    pub hlc: String,
    /// 产生该操作的设备 ID
    pub device_id: String,
    /// 具体实体与字段变更载荷
    pub kind: OpKind,
}

/// 资产字段级 LWW 变更枚举：不同字段拥有独立 HLC 槽位，并发改星标与改备注互不覆盖。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum AssetFieldValue {
    Rating(i64),
    Note(String),
    SourceUrl(String),
    Trashed {
        is_trashed: bool,
        trashed_at: Option<i64>,
    },
}

/// 支持跨端同步的实体变更类型。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OpKind {
    /// 创建或补全基础素材记录（不含可独立并发修改的 rating/note/trashed 字段）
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
    /// 素材永久删除（墓碑水位防复活）
    AssetDelete { id: String },
    /// 素材字段级 LWW 修改（星标 / 备注 / 来源 / 回收站状态各自独立收敛）
    AssetSetField {
        asset_id: String,
        #[serde(flatten)]
        change: AssetFieldValue,
    },
    /// 素材与标签关联变更（按 tag_name 跨端归一化复用）
    AssetTagSet {
        asset_id: String,
        tag_name: String,
        present: bool,
    },
    /// 文件夹创建/更新
    FolderUpsert {
        id: String,
        parent_id: Option<String>,
        name: String,
        path: String,
        sort_order: String,
        color: Option<String>,
        icon: Option<String>,
    },
    /// 文件夹删除
    FolderDelete { id: String },
    /// 一图多分组关联变更
    AssetFolderSet {
        asset_id: String,
        folder_id: String,
        present: bool,
    },
    /// 白板元信息创建/更新
    BoardUpsert {
        id: String,
        name: String,
        folder_id: Option<String>,
        viewport_x: f64,
        viewport_y: f64,
        viewport_zoom: f64,
        bg_style: String,
    },
    /// 白板删除（墓碑水位防复活）
    BoardDelete { id: String },
    /// 白板节点创建/更新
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
    /// 白板节点删除
    BoardNodeDelete { board_id: String, node_id: String },
    /// 图像空间图钉批注创建/更新
    AnnotationUpsert {
        id: String,
        asset_id: String,
        x_norm: f64,
        y_norm: f64,
        content: String,
        color: String,
    },
    /// 图像空间图钉批注删除
    AnnotationDelete { id: String, asset_id: String },
    /// 插件/EXIF/AI 扩展元数据变更（present=false 表示删除）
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

/// 将一批操作记录编码为 JSONL 字节（一行一条，结尾换行）。
pub fn encode_jsonl(entries: &[OpEntry]) -> MiaoResult<Vec<u8>> {
    let mut out = String::new();
    for entry in entries {
        let line = serde_json::to_string(entry)
            .map_err(|e| MiaoError::Unknown(format!("序列化 OpLog 失败: {e}")))?;
        out.push_str(&line);
        out.push('\n');
    }
    Ok(out.into_bytes())
}

/// 从 JSONL 字节解码操作记录（跳过空行）。
pub fn decode_jsonl(bytes: &[u8]) -> MiaoResult<Vec<OpEntry>> {
    let text = std::str::from_utf8(bytes)
        .map_err(|e| MiaoError::InvalidArgs(format!("OpLog UTF-8 解码失败: {e}")))?;
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let entry: OpEntry = serde_json::from_str(trimmed).map_err(|e| {
            MiaoError::InvalidArgs(format!("OpLog 第 {} 行 JSON 非法: {e}", idx + 1))
        })?;
        out.push(entry);
    }
    Ok(out)
}

/// 构造设备隔离的远端日志路径：`oplogs/{device_id}/{ts_ms:013}_{seq:04}.jsonl`。
pub fn oplog_segment_key(device_id: &str, ts_ms: u64, seq: u32) -> String {
    format!("oplogs/{device_id}/{ts_ms:013}_{seq:04}.jsonl")
}
