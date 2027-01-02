//! 素材库 FFI JSON DTO 定义（核心结构体已在 `miaopic-core` 直接派生 `Serialize`，此处仅保留聚合与边界 DTO）。

use miaopic_core::board::BoardSummary;
use miaopic_core::db::lock::LockOwner;
use miaopic_core::db::query::{AssetCard, FolderNode, LibraryInfo};
use miaopic_core::db::roots::LibraryRoot;
use miaopic_core::db::subfolder_previews::SubfolderCard;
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
        Self { pid: o.pid, host: o.host.clone(), locked_at: o.locked_at, app_version: o.app_version.clone() }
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

fn default_true() -> bool {
    true
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotQueryReq {
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default = "default_true")]
    pub include_subfolders: bool,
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
    pub collapse_stacks: bool,
    #[serde(default)]
    pub expanded_stack_ids: Vec<String>,
    #[serde(default)]
    pub collapsed_stack_ids: Vec<String>,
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
            include_subfolders: default_true(),
            include_meta: default_true(),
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
            collapse_stacks: false,
            expanded_stack_ids: Vec::new(),
            collapsed_stack_ids: Vec::new(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_query_req_default_matches_empty_json() {
        let from_json: SnapshotQueryReq = serde_json::from_str("{}").unwrap();
        assert_eq!(SnapshotQueryReq::default(), from_json);
    }
}

#[derive(Serialize, Default)]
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
    pub library_info: Option<LibraryInfo>,
    pub roots: Vec<RootDto>,
    pub folder_tree: Vec<FolderNode>,
    pub subfolders: Vec<SubfolderCard>,
    pub tags: Vec<TagInfo>,
    pub smart_folders: Vec<SmartFolderDto>,
    pub boards: Vec<BoardSummaryDto>,
    pub counts: LibraryCountsDto,
    pub assets: Vec<AssetCard>,
    pub truncated: bool,
    pub matched_total: Option<i64>,
    pub search_total: Option<i64>,
    pub search_scope: Option<String>,
    pub search_scope_label: Option<String>,
    pub search_issues: Vec<String>,
    pub search_error: Option<String>,
    pub read_only: bool,
}

#[derive(Serialize, Default)]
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
