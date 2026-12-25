//! NAS 共享索引素材库协同入口（按职责已拆分至 `nas_manifest.rs`、`nas_scan.rs` 与统一引擎 `engine.rs`）。
//!
//! 保留既有公开符号 re-export，保证上层 FFI 与测试零破坏升级。

use std::path::Path;

use crate::db::pool;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::backend::SyncBackend;
use crate::sync::engine::{run_incremental_sync, SyncMode};
use crate::sync::{SyncRunReport, SyncScanPolicy};

pub use crate::sync::nas_manifest::{
    ensure_nas_manifest, init_nas_shared_library, verify_nas_manifest, NasManifest,
    NasSharedInitResult, NAS_MANIFEST_NAME, NAS_SYNC_DIR_NAME,
};
pub use crate::sync::nas_scan::{
    deterministic_id, normalize_rel_key, scan_nas_disk, NasDiskScanStats,
};

/// 执行一次完整的 NAS 共享索引库协同同步（委托至统一增量同步引擎）。
pub fn sync_nas_indexed_now(
    db_path: &Path,
    cache_root: &Path,
    backend: &dyn SyncBackend,
    device_id: &str,
) -> MiaoResult<SyncRunReport> {
    let dev = device_id.trim();
    if dev.is_empty() {
        return Err(MiaoError::InvalidArgs("device_id 不得为空".into()));
    }
    let (nas_root, nas_library_id) = pool::with_ro(db_path, |db| {
        crate::db::indexed_fs::nas_shared_root(db.conn())?
            .ok_or_else(|| MiaoError::InvalidArgs("当前库未绑定 NAS 共享索引根目录".into()))
    })?;

    run_incremental_sync(
        db_path,
        cache_root,
        backend,
        dev,
        SyncMode::NasIndexed {
            root_id: nas_root.id,
            root_path: nas_root.root_path,
            nas_library_id,
        },
        SyncScanPolicy::WithDiskScan,
    )
}

#[cfg(test)]
#[path = "nas_indexed_tests.rs"]
mod tests;
