//! 导入计划构建：纯 `read_dir` + `stat` 摊平待导入文件（跳过符号链接/隐藏目录，深度与总数受限）。

use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};
use crate::media::format::format_from_ext;

use super::bundle::file_mtime_ms;
pub use super::types::ImportMode;

/// 一个待导入的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub ext: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub folder_segments: Vec<String>,
}

/// 扫描结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    pub files: Vec<PlannedFile>,
    pub discovered_dirs: Vec<Vec<String>>,
    pub skipped_unsupported: usize,
    pub skipped_empty: usize,
    pub skipped_unreadable: usize,
}

impl ImportPlan {
    pub fn skipped_total(&self) -> usize {
        self.skipped_unsupported + self.skipped_empty + self.skipped_unreadable
    }
}

/// 单个输入路径允许展开的最大文件数（100 万）。
pub const MAX_FILES_PER_PLAN: usize = 1_000_000;
const MAX_DEPTH: usize = 24;

/// 扫描一组路径产出确定性导入计划（不读文件内容）。
pub fn plan_import(paths: &[String]) -> MiaoResult<ImportPlan> {
    if paths.is_empty() {
        return Err(MiaoError::InvalidArgs("paths 不能为空".into()));
    }

    let mut plan = ImportPlan::default();
    let mut stack: Vec<(PathBuf, Vec<String>)> = Vec::new();

    for raw in paths {
        let p = PathBuf::from(raw);
        let Ok(meta) = std::fs::metadata(&p) else {
            plan.skipped_unreadable += 1;
            continue;
        };
        if meta.is_dir() {
            let root_name = p
                .file_name()
                .map(|n| n.to_string_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "导入文件夹".to_string());
            let segs = vec![root_name];
            plan.discovered_dirs.push(segs.clone());
            stack.push((p, segs));
        } else if meta.is_file() {
            push_file(&mut plan, &p, false, Vec::new(), Some(meta));
        } else {
            plan.skipped_unreadable += 1;
        }
    }

    let mut depth_guard = 0usize;
    while let Some((dir, dir_segs)) = stack.pop() {
        depth_guard += 1;
        if depth_guard > MAX_FILES_PER_PLAN {
            return Err(MiaoError::InvalidArgs(format!(
                "扫描目录数超过上限 {MAX_FILES_PER_PLAN}，请选择更具体的目录"
            )));
        }
        if plan.files.len() >= MAX_FILES_PER_PLAN {
            return Err(MiaoError::InvalidArgs(format!(
                "待导入文件数超过上限 {MAX_FILES_PER_PLAN}，请分批导入"
            )));
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            plan.skipped_unreadable += 1;
            continue;
        };

        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                plan.skipped_unreadable += 1;
                continue;
            };
            if meta.file_type().is_symlink() {
                plan.skipped_unreadable += 1;
                continue;
            }
            if meta.is_dir() {
                if is_hidden_or_junk(&path) || dir_segs.len() >= MAX_DEPTH {
                    continue;
                }
                if let Some(name) = path
                    .file_name()
                    .map(|n| n.to_string_lossy().trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    let mut child_segs = dir_segs.clone();
                    child_segs.push(name);
                    plan.discovered_dirs.push(child_segs.clone());
                    stack.push((path, child_segs));
                }
            } else if meta.is_file() {
                push_file(&mut plan, &path, true, dir_segs.clone(), Some(meta));
            }
        }
    }

    plan.files.sort_by(|a, b| a.path.cmp(&b.path));
    plan.discovered_dirs.sort();
    plan.discovered_dirs.dedup();
    Ok(plan)
}

fn is_hidden_or_junk(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    name.starts_with('.')
        || name.starts_with("__MACOSX")
        || matches!(name, "node_modules" | "target" | "$RECYCLE.BIN" | "System Volume Information")
}

fn push_file(
    plan: &mut ImportPlan,
    path: &Path,
    from_dir_scan: bool,
    folder_segments: Vec<String>,
    known_meta: Option<std::fs::Metadata>,
) {
    if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with('~')) {
        plan.skipped_unsupported += 1;
        return;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let known = format_from_ext(&ext).is_some() || ext == "psb";
    if from_dir_scan && (!known || ext.is_empty()) {
        plan.skipped_unsupported += 1;
        return;
    }
    let meta = match known_meta {
        Some(m) => m,
        None => match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => {
                plan.skipped_unreadable += 1;
                return;
            }
        },
    };
    if meta.len() == 0 {
        plan.skipped_empty += 1;
        return;
    }

    plan.files.push(PlannedFile {
        path: path.to_path_buf(),
        ext,
        size: meta.len(),
        mtime_ms: file_mtime_ms(&meta),
        folder_segments,
    });
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
