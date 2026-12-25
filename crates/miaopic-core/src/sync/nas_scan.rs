//! NAS 共享目录无锁两阶段增量扫盘与跨平台确定性 ID（复用统一 `disk_scan` 内核）。

use std::path::Path;

use rusqlite::Connection;

use crate::error::MiaoResult;
use crate::sync::disk_scan::{self, DiskScanOptions, DiskScanStats};

pub use crate::sync::disk_scan::{
    deterministic_id, normalize_rel_key, should_skip_dir_name, should_skip_file_name,
};
pub(crate) use crate::sync::disk_scan::stream_hash_and_probe_header;

/// NAS 增量扫盘统计。
#[derive(Debug, Clone, Default)]
pub struct NasDiskScanStats {
    pub folders_added: u32,
    pub folders_removed: u32,
    pub assets_added: u32,
    pub assets_updated: u32,
    pub assets_restored: u32,
    pub assets_relocated: u32,
    pub assets_marked_offline: u32,
}

impl From<DiskScanStats> for NasDiskScanStats {
    fn from(s: DiskScanStats) -> Self {
        Self {
            folders_added: s.folders_added,
            folders_removed: s.folders_removed,
            assets_added: s.assets_added,
            assets_updated: s.assets_updated,
            assets_restored: s.assets_restored,
            assets_relocated: s.assets_relocated,
            assets_marked_offline: s.assets_marked_offline,
        }
    }
}

/// 无锁两阶段 NAS 增量扫盘（生产同步入口：短 RO 快照 → 零锁 SMB 扫盘/探测 → 200 条短 RW 事务提交）。
pub fn scan_nas_disk_pooled(
    db_path: &Path,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    let mut opts = DiskScanOptions::nas_shared(nas_library_id);
    Ok(disk_scan::scan_disk_pooled(db_path, root_id, root_path, &mut opts)?.into())
}

/// 增量扫描 NAS 真实目录树（直接连接版本，供单测与工具复用）。
pub fn scan_nas_disk(
    conn: &mut Connection,
    root_id: &str,
    root_path: &Path,
    nas_library_id: &str,
) -> MiaoResult<NasDiskScanStats> {
    let mut opts = DiskScanOptions::nas_shared(nas_library_id);
    Ok(disk_scan::scan_disk(conn, root_id, root_path, &mut opts)?.into())
}
