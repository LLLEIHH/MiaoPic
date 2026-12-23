//! `.miaopack` 便携素材包（标准 ZIP/ZIP64 容器：`manifest.json` Deflate + `blobs/<blake3>.<ext>` Store）。
//!
//! 特点：
//! - 100% 兼容标准 ZIP/ZIP64（改后缀 `.zip` 可直接解包兜底恢复，支持 >4 GiB / >65535 文件）；
//! - 媒体原图按内容哈希去重直存（Method 0 Store，流式读写零二次压缩开销与低内存占用）；
//! - 完整保留文件夹层级树、排序/色彩/图标、空目录、标签（含分组与颜色）、星级、备注、来源 URL、
//!   CIELAB 主色调与空间图钉批注；
//! - 支持全库导出与单文件夹（含子文件夹）导出，导入时按包名在目标目录（根目录或指定父目录）创建独立容器文件夹。

pub mod export;
pub mod import;
pub mod zip_io;

use serde::{Deserialize, Serialize};

pub use export::{export_pack, export_pack_pooled, ExportPackResult, PackExportScope};
pub use import::{import_pack, import_pack_pooled, ImportPackResult};

/// 当前 `.miaopack` 清单主格式版本号。
pub const PACK_FORMAT_VERSION: u32 = 1;

/// 清单在 ZIP 内的固定入口名。
pub const MANIFEST_ENTRY_NAME: &str = "manifest.json";

/// 素材包导出范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManifestScope {
    Library,
    Folder,
}

/// `.miaopack` 内嵌 `manifest.json` 结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackManifest {
    pub format_version: u32,
    pub scope: ManifestScope,
    pub pack_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_icon: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub folders: Vec<PackFolderEntry>,
    #[serde(default)]
    pub tags: Vec<PackTagEntry>,
    #[serde(default)]
    pub assets: Vec<PackAssetEntry>,
}

/// 打包记录的文件夹节点（按父先于子拓扑顺序 + 同级目录树排序排列）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackFolderEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// 打包记录的标签定义。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackTagEntry {
    pub name: String,
    #[serde(default)]
    pub group_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// 打包记录的素材 CIELAB 主色调。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackColorEntry {
    pub hex: String,
    pub lab_l: f64,
    pub lab_a: f64,
    pub lab_b: f64,
    pub ratio: f64,
}

/// 打包记录的图像空间图钉批注。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackAnnotationEntry {
    pub x_norm: f64,
    pub y_norm: f64,
    pub content: String,
    pub color: String,
}

/// 打包记录的单条素材及元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackAssetEntry {
    pub blob_path: String,
    pub file_name: String,
    pub ext: String,
    pub file_size: i64,
    pub file_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phash: Option<i64>,
    #[serde(default)]
    pub natural_width: i64,
    #[serde(default)]
    pub natural_height: i64,
    #[serde(default = "default_color_mode")]
    pub color_mode: String,
    #[serde(default = "default_bit_depth")]
    pub bit_depth: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icc_profile: Option<String>,
    #[serde(default = "default_hdr_type")]
    pub hdr_type: String,
    #[serde(default)]
    pub rating: i64,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub source_url: String,
    #[serde(default)]
    pub mtime_ms: i64,
    /// `true` 表示素材归属到素材包根容器文件夹（如库导出时的未分类素材，或文件夹导出时的直属素材）。
    #[serde(default)]
    pub in_pack_root: bool,
    /// 相对包内子文件夹 ID 列表（引用 `PackManifest.folders[].id`）。
    #[serde(default)]
    pub folder_ids: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub colors: Vec<PackColorEntry>,
    #[serde(default)]
    pub annotations: Vec<PackAnnotationEntry>,
}

fn default_color_mode() -> String {
    "RGB".to_string()
}

fn default_bit_depth() -> i64 {
    8
}

fn default_hdr_type() -> String {
    "none".to_string()
}

#[cfg(test)]
mod tests;
