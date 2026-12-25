//! 设备隔离的不可变追加操作日志（`oplogs/{device_id}/{ts_ms:013}_{seq:04}.jsonl`）。

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

fn default_hdr_type() -> String {
    "none".to_string()
}

fn default_provenance_type() -> String {
    "unknown".to_string()
}

fn default_weight() -> f64 {
    1.0
}

fn default_ref_role() -> String {
    "reference".to_string()
}

/// 跨端同步的相机 EXIF 元数据载荷（A 类全员同步）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncedExifMeta {
    pub make: String,
    pub model: String,
    pub lens_make: String,
    pub lens_model: String,
    pub software: String,
    pub date_time_original: String,
    pub exposure_time_s: Option<f64>,
    pub exposure_label: String,
    pub f_number: Option<f64>,
    pub iso: Option<i64>,
    pub focal_length_mm: Option<f64>,
    pub focal_length_35mm: Option<i64>,
    pub exposure_bias_ev: Option<f64>,
    pub metering_mode: String,
    pub exposure_program: String,
    pub white_balance: String,
    pub flash: String,
    pub color_space: String,
    pub orientation: Option<i64>,
    pub artist: String,
    pub copyright: String,
    pub gps_lat: Option<f64>,
    pub gps_lon: Option<f64>,
    pub gps_alt: Option<f64>,
    pub raw_exif_json: String,
    pub parsed_hash: String,
    pub parser_version: i64,
}

/// 跨端同步的 LoRA 条目。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncedLora {
    pub lora_name: String,
    #[serde(default = "default_weight")]
    pub weight: f64,
}

/// 跨端同步的 AI 参数 / OCR / 溯源元数据载荷（A 类全员同步）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncedAiMeta {
    pub generator: String,
    pub positive_prompt: String,
    pub negative_prompt: String,
    pub seed: String,
    pub sampler: String,
    pub steps: Option<i64>,
    pub cfg_scale: Option<f64>,
    pub base_model: String,
    pub loras_json: String,
    pub raw_workflow_json: String,
    #[serde(default = "default_provenance_type")]
    pub provenance_type: String,
    pub c2pa_json: String,
    pub ocr_text: String,
    pub sharpness_score: Option<f64>,
    pub scheduler: String,
    pub clip_skip: Option<i64>,
    pub vae: String,
    pub model_hash: String,
    pub extra_params_json: String,
    pub parsed_hash: String,
    pub parser_version: i64,
    pub loras: Vec<SyncedLora>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phash: Option<i64>,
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
    /// A 类：标签颜色与分组名。
    TagMetaSet {
        tag_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<String>,
        #[serde(default)]
        group_name: String,
    },
    /// A 类：结构化相机 EXIF 元数据。
    AssetExifSet {
        asset_id: String,
        present: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Box<SyncedExifMeta>>,
    },
    /// A 类：结构化 AI 参数 / OCR / LoRA 元数据。
    AssetAiMetaSet {
        asset_id: String,
        present: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<Box<SyncedAiMeta>>,
    },
    /// A 类：素材叠放组。
    StackUpsert {
        id: String,
        kind: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cover_asset_id: Option<String>,
    },
    StackDelete { id: String },
    StackItemSet {
        stack_id: String,
        asset_id: String,
        present: bool,
        #[serde(default)]
        sort_order: String,
    },
    /// B 类：团队共享智能文件夹。
    SmartFolderUpsert {
        id: String,
        name: String,
        query_text: String,
        ast_json: String,
        sort_order: String,
    },
    SmartFolderDelete { id: String },
    /// B 类：团队共享多模态参考包。
    ReferencePackUpsert {
        id: String,
        name: String,
        prompt_template: String,
        negative_prompt: String,
        style_notes: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_board_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_frame_id: Option<String>,
    },
    ReferencePackDelete { id: String },
    ReferencePackItemSet {
        pack_id: String,
        asset_id: String,
        present: bool,
        #[serde(default = "default_ref_role")]
        role: String,
        #[serde(default = "default_weight")]
        weight: f64,
        #[serde(default)]
        sort_order: String,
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
