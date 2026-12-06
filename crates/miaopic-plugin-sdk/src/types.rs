//! MiaoPic v3 插件 SDK 强类型数据模型与错误定义。

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const JSONRPC_VERSION: &str = "2.0";

pub const RPC_ERR_PARSE: i32 = -32700;
pub const RPC_ERR_INVALID_REQUEST: i32 = -32600;
pub const RPC_ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const RPC_ERR_INVALID_PARAMS: i32 = -32602;
pub const RPC_ERR_INTERNAL: i32 = -32603;
pub const RPC_ERR_PERMISSION_DENIED: i32 = -32003;
pub const RPC_ERR_READ_ONLY: i32 = -32004;
pub const RPC_ERR_CANCELLED: i32 = -32005;
pub const RPC_ERR_NOT_FOUND: i32 = -32006;
pub const RPC_ERR_IO: i32 = -32007;

/// SDK 错误（区分宿主 JSON-RPC 业务错误与本地编解码/逻辑错误）。
#[derive(Debug, Clone)]
pub struct SdkError {
    pub code: i32,
    pub message: String,
}

impl SdkError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn custom(message: impl Into<String>) -> Self {
        Self::new(-32000, message)
    }

    pub fn is_permission_denied(&self) -> bool {
        self.code == RPC_ERR_PERMISSION_DENIED
    }

    pub fn is_read_only(&self) -> bool {
        self.code == RPC_ERR_READ_ONLY
    }
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}) {}", self.code, self.message)
    }
}

impl std::error::Error for SdkError {}

impl From<String> for SdkError {
    fn from(s: String) -> Self {
        Self::custom(s)
    }
}

impl From<&str> for SdkError {
    fn from(s: &str) -> Self {
        Self::custom(s)
    }
}

impl From<serde_json::Error> for SdkError {
    fn from(e: serde_json::Error) -> Self {
        Self::new(RPC_ERR_PARSE, format!("JSON 解析失败: {e}"))
    }
}

/// `host.info` 返回的宿主与插件运行上下文摘要。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub app_version: String,
    pub api_version: String,
    pub plugin_id: String,
    pub plugin_dir: String,
    #[serde(default)]
    pub data_dir: Option<String>,
    pub read_only: bool,
    pub library_open: bool,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default)]
    pub color: Option<String>,
    pub asset_count: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderNode {
    pub id: String,
    pub name: String,
    pub asset_count: i64,
    pub total_count: i64,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub children: Vec<FolderNode>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderCreated {
    pub id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaletteSwatch {
    pub rank: i64,
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    pub ratio: f64,
}

/// 完整素材详情（由 `library.getAssetDetails` 返回）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetDetail {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    #[serde(default)]
    pub file_hash: String,
    pub file_size: i64,
    pub natural_width: i64,
    pub natural_height: i64,
    #[serde(default)]
    pub aspect_ratio: f64,
    #[serde(default)]
    pub color_mode: String,
    #[serde(default)]
    pub bit_depth: i64,
    #[serde(default)]
    pub icc_profile: Option<String>,
    #[serde(default)]
    pub hdr_type: String,
    #[serde(default)]
    pub rating: i64,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub imported_at: i64,
    #[serde(default)]
    pub mtime_ms: i64,
    #[serde(default)]
    pub root_name: String,
    pub abs_path: String,
    #[serde(default)]
    pub is_offline: bool,
    #[serde(default)]
    pub tags: Vec<TagRef>,
    #[serde(default)]
    pub folders: Vec<FolderRef>,
    #[serde(default)]
    pub palettes: Vec<PaletteSwatch>,
}

/// 列表检索返回的轻量素材卡片（由 `library.queryAssets` 返回）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetCard {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub natural_width: i64,
    pub natural_height: i64,
    pub aspect_ratio: f64,
    pub rating: i64,
    pub note: String,
    pub source_url: String,
    pub abs_path: String,
    pub is_offline: bool,
    pub hdr_type: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetQueryParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tag_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetQueryResult {
    pub total: i64,
    pub items: Vec<AssetCard>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetMetaPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub add_tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove_tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignMode {
    Add,
    Replace,
    Remove,
}

impl AssignMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Replace => "replace",
            Self::Remove => "remove",
        }
    }
}

/// 写入 `plugin_asset_meta` 的单条扩展元数据。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaEntry {
    pub meta_key: String,
    pub meta_value: String,
    pub num_value: Option<f64>,
}

impl MetaEntry {
    pub fn text(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            meta_key: key.into(),
            meta_value: value.into(),
            num_value: None,
        }
    }

    pub fn number(key: impl Into<String>, label: impl Into<String>, num: f64) -> Self {
        Self {
            meta_key: key.into(),
            meta_value: label.into(),
            num_value: num.is_finite().then_some(num),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetMetaItem {
    pub meta_key: String,
    pub meta_value: String,
    #[serde(default)]
    pub num_value: Option<f64>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KvEntry {
    pub key: String,
    pub value: Value,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagickStatus {
    pub available: bool,
    #[serde(default)]
    pub bin_path: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub config_dir: Option<String>,
    pub max_concurrency: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbeInfo {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub aspect_ratio: f64,
    pub file_size: u64,
    pub supports_alpha: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaExportParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub output_path: String,
    pub format: String,
    pub quality: u8,
    #[serde(default)]
    pub lossless: bool,
    pub max_edge: u32,
    pub hdr_to_sdr: bool,
    pub tone_map: String,
    pub exposure_ev: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_hex: Option<String>,
    #[serde(default)]
    pub overwrite_original: bool,
    #[serde(default)]
    pub overwrite_confirmed: bool,
}

impl MediaExportParams {
    /// 构造默认转码参数（按素材 ID，默认 WebP q=88、开启 HDR→SDR 自动色调映射）。
    pub fn for_asset(
        asset_id: impl Into<String>,
        output_path: impl Into<String>,
        format: impl Into<String>,
    ) -> Self {
        Self {
            asset_id: Some(asset_id.into()),
            source_path: None,
            output_path: output_path.into(),
            format: format.into(),
            quality: 88,
            lossless: false,
            max_edge: 0,
            hdr_to_sdr: true,
            tone_map: "auto".to_string(),
            exposure_ev: 0.0,
            background_hex: None,
            overwrite_original: false,
            overwrite_confirmed: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaExportResult {
    pub output_path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub hdr_converted: bool,
    #[serde(default)]
    pub source_hdr_kind: String,
    #[serde(default)]
    pub tone_map_used: Option<String>,
    #[serde(default)]
    pub overwritten: bool,
    #[serde(default)]
    pub removed_original_path: Option<String>,
}

/// 插件动作执行标准返回结果（带链式构建器）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionOutcome {
    pub ok: bool,
    pub summary: String,
    pub details: Value,
    pub refresh_inspector: bool,
    pub refresh_library: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toast_tone: Option<String>,
}

impl ActionOutcome {
    pub fn ok(summary: impl Into<String>) -> Self {
        Self {
            ok: true,
            summary: summary.into(),
            details: json!({}),
            refresh_inspector: false,
            refresh_library: false,
            toast_tone: None,
        }
    }

    pub fn info(summary: impl Into<String>) -> Self {
        Self::ok(summary).with_tone("info")
    }

    pub fn warn(summary: impl Into<String>) -> Self {
        Self::ok(summary).with_tone("warning")
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }

    pub fn refresh_inspector(mut self) -> Self {
        self.refresh_inspector = true;
        self
    }

    pub fn refresh_library(mut self) -> Self {
        self.refresh_library = true;
        self
    }

    pub fn with_tone(mut self, tone: impl Into<String>) -> Self {
        self.toast_tone = Some(tone.into());
        self
    }
}
