//! 将本地库当前状态一次性引导导出为规范 `OpEntry`（委托至统一 `tracker::collect_bootstrap_ops`）。

use rusqlite::Connection;

use crate::error::MiaoResult;
use crate::sync::hlc::HlcClock;
use crate::sync::oplog::OpEntry;
use crate::sync::tracker;

/// 将指定根库（`managed_root_id`）的文件夹、素材、非默认字段、标签、分组、批注、扩展元数据与白板导出为 `OpEntry`。
pub fn export_local_ops(
    conn: &Connection,
    managed_root_id: &str,
    clock: &mut HlcClock,
    device_id: &str,
) -> MiaoResult<Vec<OpEntry>> {
    tracker::collect_bootstrap_ops(conn, managed_root_id, clock, device_id)
}
