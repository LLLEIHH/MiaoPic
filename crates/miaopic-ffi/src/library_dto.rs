//! 素材库 FFI JSON DTO 定义（从 `library.rs` 拆出，严守单文件 ≤ 400 行）。

use miaopic_core::board::BoardSummary;
use miaopic_core::db::lock::LockOwner;
use miaopic_core::db::query::{AssetCard, FolderNode, LibraryInfo};
use miaopic_core::db::roots::LibraryRoot;
use miaopic_core::db::subfolder_previews::{FolderSampleAsset, SubfolderCard};
use miaopic_core::db::sync_safety::WalCheckpointStats;
use miaopic_core::db::tags::TagInfo;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LockOwnerDto {
    pub pid: u32,
    pub host: String,
    pub locked_at: i64,
    pub app_version: String,
}

impl From<&LockOwner> for LockOwnerDto {
    fn from(o: &LockOwner) -> Self {
        Self {
            pid: o.pid,
            host: o.host.clone(),
            locked_at: o.locked_at,
            app_version: o.app_version.clone(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenLibraryDto {
    pub db_path: String,
    pub read_only: bool,
    pub migrated_versions: Vec<i64>,
    pub rebound_managed_roots: usize,
    pub lock_owner: Option<LockOwnerDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CheckpointDto {
    pub busy: i64,
    pub log_pages: i64,
    pub checkpointed_pages: i64,
    pub wal_size_bytes: u64,
    pub skipped_read_only: bool,
}

impl CheckpointDto {
    pub(crate) fn from_stats(s: WalCheckpointStats, skipped_read_only: bool) -> Self {
        Self {
            busy: s.busy,
            log_pages: s.log_pages,
            checkpointed_pages: s.checkpointed_pages,
            wal_size_bytes: s.wal_size_bytes,
            skipped_read_only,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RootDto {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub is_offline: bool,
}

impl From<&LibraryRoot> for RootDto {
    fn from(r: &LibraryRoot) -> Self {
        Self {
            id: r.id.clone(),
            name: r.name.clone(),
            root_path: r.root_path.clone(),
            mode: r.mode.as_str().to_string(),
            is_offline: r.is_offline,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryInfoDto {
    pub root_id: String,
    pub name: String,
    pub root_path: String,
    pub mode: String,
    pub asset_count: i64,
}

impl From<LibraryInfo> for LibraryInfoDto {
    fn from(v: LibraryInfo) -> Self {
        Self {
            root_id: v.root_id,
            name: v.name,
            root_path: v.root_path,
            mode: v.mode,
            asset_count: v.asset_count,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderNodeDto {
    pub id: String,
    pub name: String,
    pub asset_count: i64,
    pub total_count: i64,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub children: Vec<FolderNodeDto>,
}

impl From<FolderNode> for FolderNodeDto {
    fn from(n: FolderNode) -> Self {
        Self {
            id: n.id,
            name: n.name,
            asset_count: n.asset_count,
            total_count: n.total_count,
            color: n.color,
            icon: n.icon,
            children: n.children.into_iter().map(FolderNodeDto::from).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AssetCardDto {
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
    pub top_colors: Vec<String>,
}

impl From<AssetCard> for AssetCardDto {
    fn from(c: AssetCard) -> Self {
        Self {
            id: c.id,
            file_name: c.file_name,
            ext: c.ext,
            file_hash: c.file_hash,
            natural_width: c.natural_width,
            natural_height: c.natural_height,
            aspect_ratio: c.aspect_ratio,
            rating: c.rating,
            note: c.note,
            source_url: c.source_url,
            abs_path: c.abs_path,
            is_offline: c.is_offline,
            hdr_type: c.hdr_type,
            top_colors: Vec::new(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TagInfoDto {
    pub id: String,
    pub name: String,
    pub group_name: String,
    pub color: Option<String>,
    pub asset_count: i64,
}

impl From<TagInfo> for TagInfoDto {
    fn from(t: TagInfo) -> Self {
        Self {
            id: t.id,
            name: t.name,
            group_name: t.group_name,
            color: t.color,
            asset_count: t.asset_count,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BoardSummaryDto {
    pub id: String,
    pub name: String,
    pub folder_id: Option<String>,
    pub bg_style: String,
    pub node_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<BoardSummary> for BoardSummaryDto {
    fn from(b: BoardSummary) -> Self {
        Self {
            id: b.id,
            name: b.name,
            folder_id: b.folder_id,
            bg_style: b.bg_style.as_str().to_string(),
            node_count: b.node_count,
            created_at: b.created_at,
            updated_at: b.updated_at,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SmartFolderDto {
    pub id: String,
    pub name: String,
    pub query_text: String,
    pub asset_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FolderSampleAssetDto {
    pub id: String,
    pub file_name: String,
    pub ext: String,
    pub file_hash: String,
    pub abs_path: String,
    pub is_offline: bool,
}

impl From<FolderSampleAsset> for FolderSampleAssetDto {
    fn from(s: FolderSampleAsset) -> Self {
        Self {
            id: s.id,
            file_name: s.file_name,
            ext: s.ext,
            file_hash: s.file_hash,
            abs_path: s.abs_path,
            is_offline: s.is_offline,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubfolderCardDto {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub asset_count: i64,
    pub total_count: i64,
    pub child_folder_count: i64,
    pub samples: Vec<FolderSampleAssetDto>,
}

impl From<SubfolderCard> for SubfolderCardDto {
    fn from(c: SubfolderCard) -> Self {
        Self {
            id: c.id,
            name: c.name,
            color: c.color,
            asset_count: c.asset_count,
            total_count: c.total_count,
            child_folder_count: c.child_folder_count,
            samples: c.samples.into_iter().map(FolderSampleAssetDto::from).collect(),
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotQueryReq {
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default = "default_true")]
    pub include_subfolders: bool,
    /// 为 `false` 时跳过左侧栏全局元数据（文件夹树、标签、智能集合计数、白板、全库计数），用于高速切换目录/筛选。
    #[serde(default = "default_true")]
    pub include_meta: bool,
    #[serde(default)]
    pub only_orphans: bool,
    #[serde(default)]
    pub tag_ids: Vec<String>,
    #[serde(default)]
    pub tag_mode: String,
    #[serde(default)]
    pub untagged: bool,
    #[serde(default)]
    pub only_trashed: bool,
    #[serde(default)]
    pub min_rating: i64,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    #[serde(default)]
    pub min_width: Option<i64>,
    #[serde(default)]
    pub only_hdr: bool,
    #[serde(default)]
    pub color_mode: Option<String>,
    #[serde(default)]
    pub sort_field: String,
    #[serde(default)]
    pub sort_order: String,
    #[serde(default)]
    pub random_seed: u64,
    #[serde(default)]
    pub search_query: Option<String>,
    #[serde(default)]
    pub smart_folder_id: Option<String>,
    #[serde(default)]
    pub asset_ids: Vec<String>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

impl Default for SnapshotQueryReq {
    fn default() -> Self {
        Self {
            folder_id: None,
            include_subfolders: true,
            include_meta: true,
            only_orphans: false,
            tag_ids: Vec::new(),
            tag_mode: String::new(),
            untagged: false,
            only_trashed: false,
            min_rating: 0,
            extensions: Vec::new(),
            orientation: None,
            min_width: None,
            only_hdr: false,
            color_mode: None,
            sort_field: String::new(),
            sort_order: String::new(),
            random_seed: 0,
            search_query: None,
            smart_folder_id: None,
            asset_ids: Vec::new(),
            limit: None,
            offset: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibraryCountsDto {
    pub all: i64,
    pub orphans: i64,
    pub untagged: i64,
    pub trashed: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LibrarySnapshotDto {
    pub meta_included: bool,
    pub library_info: Option<LibraryInfoDto>,
    pub roots: Vec<RootDto>,
    pub folder_tree: Vec<FolderNodeDto>,
    pub subfolders: Vec<SubfolderCardDto>,
    pub tags: Vec<TagInfoDto>,
    pub smart_folders: Vec<SmartFolderDto>,
    pub boards: Vec<BoardSummaryDto>,
    pub counts: LibraryCountsDto,
    pub assets: Vec<AssetCardDto>,
    pub search_total: Option<i64>,
    pub search_scope: Option<String>,
    pub search_scope_label: Option<String>,
    pub search_issues: Vec<String>,
    pub search_error: Option<String>,
    pub read_only: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OfflineScanDto {
    pub online: usize,
    pub offline: usize,
    pub newly_offline: usize,
    pub recovered: usize,
    pub offline_roots: Vec<RootDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RelocateDto {
    pub root_id: String,
    pub new_root_path: String,
    pub affected_assets: usize,
    pub reachable: bool,
}
