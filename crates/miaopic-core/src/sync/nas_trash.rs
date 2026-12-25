//! NAS 共享目录安全回收隔离区（`<nas_root>/.miaopic-sync/.trash/<yyyyMMdd>/`）。
//!
//! SMB/NAS 挂载卷通常不支持操作系统回收站（`moveToTrash` 失败），
//! 本模块提供同卷原子移入隐藏隔离区、容量巡检与手动清空能力，避免误删或 DB/磁盘撕裂。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::db::indexed_fs::{sanitize_name_component, unique_dest_path};
use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};
use crate::sync::nas_manifest::NAS_SYNC_DIR_NAME;

pub const NAS_TRASH_DIR_NAME: &str = ".trash";

/// NAS 回收隔离区状态摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NasTrashSummary {
    pub file_count: usize,
    pub total_bytes: u64,
    pub trash_dir: String,
}

/// 清空 NAS 回收隔离区执行报告。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NasTrashEmptyReport {
    pub removed_files: usize,
    pub freed_bytes: u64,
    pub errors: Vec<String>,
}

/// Howard Hinnant 无依赖算法：将 Unix 毫秒时间戳转为 UTC `YYYYMMDD` 目录名。
fn yyyymmdd_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}{m:02}{d:02}")
}

/// 返回 `<nas_root>/.miaopic-sync/.trash` 路径。
pub fn nas_trash_dir(nas_root: &Path) -> PathBuf {
    nas_root.join(NAS_SYNC_DIR_NAME).join(NAS_TRASH_DIR_NAME)
}

/// 将 NAS 共享目录下的单个物理文件原子移入 `.miaopic-sync/.trash/<yyyyMMdd>/<asset_id>_<file_name>`。
///
/// 若文件已不存在（`NotFound`）则返回 `Ok(None)`；若移动失败则返回 `Err`，调用方绝不提前删库。
pub fn move_file_to_nas_trash(
    nas_root: &Path,
    asset_id: &str,
    abs_path: &Path,
) -> MiaoResult<Option<PathBuf>> {
    match fs::symlink_metadata(abs_path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(MiaoError::IoPermission(format!(
                "无法访问待隔离文件 {}: {e}",
                abs_path.display()
            )));
        }
    }

    let day_dir = nas_trash_dir(nas_root).join(yyyymmdd_utc(now_ms()));
    fs::create_dir_all(&day_dir).map_err(|e| {
        MiaoError::IoPermission(format!(
            "创建 NAS 回收隔离区目录 {} 失败: {e}",
            day_dir.display()
        ))
    })?;

    let raw_name = abs_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let safe_id = sanitize_name_component(asset_id, "asset");
    let safe_name = sanitize_name_component(&raw_name, "file");
    let preferred = format!("{safe_id}_{safe_name}");
    let dest = unique_dest_path(&day_dir, &preferred);

    if fs::rename(abs_path, &dest).is_ok() {
        return Ok(Some(dest));
    }

    // 跨挂载/权限限制时回退 copy + remove（仅在复制成功后移除源文件）
    fs::copy(abs_path, &dest).map_err(|e| {
        MiaoError::IoPermission(format!(
            "复制文件至 NAS 回收隔离区失败 ({} -> {}): {e}",
            abs_path.display(),
            dest.display()
        ))
    })?;
    if let Err(e) = fs::remove_file(abs_path) {
        let _ = fs::remove_file(&dest);
        return Err(MiaoError::IoPermission(format!(
            "移入 NAS 回收隔离区后移除源文件失败 {}: {e}",
            abs_path.display()
        )));
    }
    Ok(Some(dest))
}

fn walk_trash_stats(dir: &Path, depth: usize, files: &mut usize, bytes: &mut u64) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            walk_trash_stats(&path, depth + 1, files, bytes);
        } else if ft.is_file() {
            *files += 1;
            if let Ok(m) = entry.metadata() {
                *bytes = bytes.saturating_add(m.len());
            }
        }
    }
}

/// 统计 `<nas_root>/.miaopic-sync/.trash/` 内隔离文件数与总占用字节。
pub fn inspect_nas_trash(nas_root: &Path) -> MiaoResult<NasTrashSummary> {
    let dir = nas_trash_dir(nas_root);
    let mut summary = NasTrashSummary {
        file_count: 0,
        total_bytes: 0,
        trash_dir: dir.to_string_lossy().replace('\\', "/"),
    };
    if dir.is_dir() {
        walk_trash_stats(&dir, 0, &mut summary.file_count, &mut summary.total_bytes);
    }
    Ok(summary)
}

fn remove_dir_contents(dir: &Path, depth: usize, report: &mut NasTrashEmptyReport) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            remove_dir_contents(&path, depth + 1, report);
            let _ = fs::remove_dir(&path);
        } else if ft.is_file() {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.removed_files += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(size);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => report.errors.push(format!("{}: {e}", path.display())),
            }
        }
    }
}

/// 清空 `<nas_root>/.miaopic-sync/.trash/` 中的所有隔离文件与日期子目录。
pub fn empty_nas_trash(nas_root: &Path) -> MiaoResult<NasTrashEmptyReport> {
    let dir = nas_trash_dir(nas_root);
    let mut report = NasTrashEmptyReport::default();
    if !dir.is_dir() {
        return Ok(report);
    }
    remove_dir_contents(&dir, 0, &mut report);
    Ok(report)
}
