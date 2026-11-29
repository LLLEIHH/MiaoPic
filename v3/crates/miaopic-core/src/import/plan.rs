//! 导入计划的构建：把用户给的路径摊平成一组"待导入文件"。
//!
//! ## 为什么先扫描再导入
//!
//! 前端要画**确定性**进度条（`done / total`），就必须在开始写入之前
//! 知道总数。扫描只做 `read_dir` 与 `stat`，不读文件内容，3700 个文件
//! 约 20ms —— 相对整批的解码 + 哈希完全可忽略。
//!
//! 反过来若边扫边导，进度条就得做成 indeterminate 态，
//! 用户看不到「还剩多少」，大目录导入会显得像卡死。
//!
//! ## 支持哪些路径
//!
//! - 单个文件
//! - 目录（**递归**扫描，跳过隐藏项与常见垃圾目录）
//!
//! 递归深度不设硬上限，但跳过符号链接目录（防止环）与 `.` 开头的目录
//! （`.git` / `.cache` 这类不该被导入）。

use std::path::{Path, PathBuf};

use crate::error::{MiaoError, MiaoResult};
use crate::media::format::{format_from_ext, is_tier2_ext};

pub use super::types::ImportMode;

/// 一个待导入的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// 绝对路径
    pub path: PathBuf,
    /// 小写无点扩展名
    pub ext: String,
    /// 文件大小（字节），用于进度展示与跳过空文件
    pub size: u64,
    /// 最后修改时间（Unix 毫秒）
    pub mtime_ms: i64,
    /// 从目录扫描时记录的相对文件夹层级（如 `["盔甲", "头盔"]`）；直接选文件导入时为空
    pub folder_segments: Vec<String>,
}

/// 扫描结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPlan {
    /// 待导入文件，已按路径排序（保证同一次导入的顺序可复现）
    pub files: Vec<PlannedFile>,
    /// 扫描过程中发现的所有目录层级链（供保留文件夹结构导入时一并创建空目录或中间父目录）
    pub discovered_dirs: Vec<Vec<String>>,
    /// 不支持的格式数（如 `.txt` / `.zip`）
    pub skipped_unsupported: usize,
    /// 空文件数（0 字节，读不出尺寸）
    pub skipped_empty: usize,
    /// 需要 Tier 2 插件的格式数（PSB/EXR/RAW 等）
    pub skipped_tier2: usize,
    /// 读不到的路径（权限/符号链接失效）
    pub skipped_unreadable: usize,
}

impl ImportPlan {
    /// 被忽略的文件总数。
    pub fn skipped_total(&self) -> usize {
        self.skipped_unsupported
            + self.skipped_empty
            + self.skipped_tier2
            + self.skipped_unreadable
    }
}

/// 单个输入路径允许展开的最大文件数。
///
/// 防止用户误选 `C:\` 导致扫描跑上一小时。100 万张是设计上限
/// （Step 0.4 的验收规模），超出后拒绝而不是静默截断 ——
/// 静默截断会让用户以为「都导进去了」。
pub const MAX_FILES_PER_PLAN: usize = 1_000_000;

/// 递归扫描的最大目录深度。真实素材目录极少超过 12 层。
const MAX_DEPTH: usize = 24;

/// 扫描一组路径，产出导入计划。
///
/// 不读文件内容，只看目录项与 `metadata()`。
pub fn plan_import(paths: &[String]) -> MiaoResult<ImportPlan> {
    if paths.is_empty() {
        return Err(MiaoError::InvalidArgs("paths 不能为空".into()));
    }

    let mut plan = ImportPlan::default();
    let mut stack: Vec<(PathBuf, Vec<String>)> = Vec::new();

    for raw in paths {
        let p = PathBuf::from(raw);
        if !p.exists() {
            plan.skipped_unreadable += 1;
            continue;
        }
        if p.is_dir() {
            let root_name = p
                .file_name()
                .map(|n| n.to_string_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "导入文件夹".to_string());
            let segs = vec![root_name];
            plan.discovered_dirs.push(segs.clone());
            stack.push((p, segs));
        } else if p.is_file() {
            // 直接给出的文件：即使扩展名不认识也尝试（魔数可能识别出来）
            push_file(&mut plan, &p, /* from_dir_scan */ false, Vec::new());
        } else {
            plan.skipped_unreadable += 1;
        }
    }

    // 深度优先遍历所有目录
    let mut depth_guard = 0usize;
    while let Some((dir, dir_segs)) = stack.pop() {
        depth_guard += 1;
        // 防御性上限：即使路径里塞了海量目录也不会无限跑
        if depth_guard > MAX_FILES_PER_PLAN {
            return Err(MiaoError::InvalidArgs(format!(
                "扫描目录数超过上限 {}，请选择更具体的目录",
                MAX_FILES_PER_PLAN
            )));
        }
        if plan.files.len() >= MAX_FILES_PER_PLAN {
            return Err(MiaoError::InvalidArgs(format!(
                "待导入文件数超过上限 {}，请分批导入",
                MAX_FILES_PER_PLAN
            )));
        }

        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => {
                plan.skipped_unreadable += 1;
                continue;
            }
        };

        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            // metadata() 会跟随符号链接；用 symlink_metadata 避免环
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => {
                    plan.skipped_unreadable += 1;
                    continue;
                }
            };

            if meta.file_type().is_symlink() {
                // 符号链接可能指向自身祖先，递归会打转；直接跳过
                plan.skipped_unreadable += 1;
                continue;
            }

            if meta.is_dir() {
                if is_hidden_or_junk(&path) {
                    continue;
                }
                // span 太深就放弃（用组件数近似层级）
                if path.components().count() > MAX_DEPTH + dir.components().count() {
                    continue;
                }
                let child_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().trim().to_string())
                    .filter(|s| !s.is_empty());
                if let Some(name) = child_name {
                    let mut child_segs = dir_segs.clone();
                    child_segs.push(name);
                    plan.discovered_dirs.push(child_segs.clone());
                    stack.push((path, child_segs));
                }
            } else if meta.is_file() {
                push_file(&mut plan, &path, /* from_dir_scan */ true, dir_segs.clone());
            }
        }
    }

    // 稳定排序：同一批输入永远得到同一顺序，便于复现与对比
    plan.files.sort_by(|a, b| a.path.cmp(&b.path));
    plan.discovered_dirs.sort();
    plan.discovered_dirs.dedup();

    Ok(plan)
}

/// 判断目录名是否该跳过（隐藏项、_ 开头、常见构建产物）。
///
/// `_` 开头的目录在素材目录里通常是 macOS 的 `__MACOSX`，
/// 里面全是 `._xxx.jpg` 资源分叉文件，导入进来只会是一堆坏图。
fn is_hidden_or_junk(p: &Path) -> bool {
    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    if name.starts_with('.') || name.starts_with("__MACOSX") {
        return true;
    }
    matches!(
        name,
        "node_modules" | "target" | "$RECYCLE.BIN" | "System Volume Information"
    )
}

/// 把单个文件加入计划，或计入跳过统计。
///
/// `from_dir_scan = true` 时扩展名不认识就跳过（目录里通常混着
/// README、字幕、`.psd~` 备份等噪声）；直接指定的文件则一律尝试 ——
/// 用户明确选中的文件值得多走一步魔数判定。
fn push_file(
    plan: &mut ImportPlan,
    path: &Path,
    from_dir_scan: bool,
    folder_segments: Vec<String>,
) {
    // 文件名以 ~ 结尾通常是编辑器备份（`a.psd~`）
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with('~'))
    {
        plan.skipped_unsupported += 1;
        return;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if is_tier2_ext(&ext) {
        plan.skipped_tier2 += 1;
        return;
    }

    // Tier 1 认识 → 一定收；否则看是否目录扫描（是则跳过）
    let known = format_from_ext(&ext).is_some() || ext == "psb";
    if !known && from_dir_scan {
        plan.skipped_unsupported += 1;
        return;
    }
    if ext.is_empty() && from_dir_scan {
        plan.skipped_unsupported += 1;
        return;
    }

    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => {
            plan.skipped_unreadable += 1;
            return;
        }
    };

    if meta.len() == 0 {
        plan.skipped_empty += 1;
        return;
    }

    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    plan.files.push(PlannedFile {
        path: path.to_path_buf(),
        ext,
        size: meta.len(),
        mtime_ms,
        folder_segments,
    });
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
