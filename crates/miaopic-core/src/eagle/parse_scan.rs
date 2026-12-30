//! Eagle 库磁盘扫描与目录校验（只读盘、不写库，单条损坏计入 `skipped` 不中断整体）。

use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::parse::{
    parse_folder_tree, parse_item_metadata, EagleFolder, EagleItem, EagleLibraryScan, EagleSkipped,
};

/// 校验一个目录是否为 Eagle 素材库。
pub fn validate_library_dir(path: &Path) -> MiaoResult<()> {
    if !path.is_dir() {
        return Err(MiaoError::AssetNotFound(format!("目录不存在: {}", path.display())));
    }
    if !path.join("metadata.json").is_file() {
        return Err(MiaoError::InvalidArgs(format!("{} 下没有 metadata.json，不是 Eagle 素材库", path.display())));
    }
    if !path.join("images").is_dir() {
        return Err(MiaoError::InvalidArgs(format!("{} 下没有 images 目录，不是 Eagle 素材库", path.display())));
    }
    Ok(())
}

/// 仅解析根目录 `metadata.json` 并列出全部排序后的 `*.info` 目录路径（毫秒级，用于先建完整目录树再流式并发入库）。
pub fn parse_root_and_list_info_dirs(
    library_dir: &Path,
) -> MiaoResult<(Vec<EagleFolder>, String, Vec<PathBuf>)> {
    validate_library_dir(library_dir)?;

    let meta_raw = std::fs::read_to_string(library_dir.join("metadata.json"))
        .map_err(|e| MiaoError::DecodeFailed(format!("读取 metadata.json 失败: {e}")))?;
    let meta_json: Value = serde_json::from_str(&meta_raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("metadata.json 不是合法 JSON: {e}")))?;

    let folders = parse_folder_tree(&meta_json)?;
    let app_version = meta_json
        .get("applicationVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let entries = std::fs::read_dir(library_dir.join("images"))
        .map_err(|e| MiaoError::AssetNotFound(format!("读取 images 目录失败: {e}")))?;
    let mut info_dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".info")))
        .collect();
    info_dirs.sort();
    Ok((folders, app_version, info_dirs))
}

/// 解析单个 Eagle `.info` 目录（线程安全，供并行扫描与流式导入复用）。
pub fn scan_single_info_dir(dir: &Path) -> Result<EagleItem, EagleSkipped> {
    let id = dir
        .file_name()
        .map(|n| n.to_string_lossy().trim_end_matches(".info").to_string())
        .unwrap_or_default();
    let Ok(raw) = std::fs::read_to_string(dir.join("metadata.json")) else {
        return Err(EagleSkipped { id, reason: "缺少 metadata.json（空目录）".into() });
    };
    let files: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|f| f != "metadata.json")
                .collect()
        })
        .unwrap_or_default();

    parse_item_metadata(&raw, dir, &files)
        .map_err(|e| EagleSkipped { id, reason: e.to_string() })
}

/// 扫描整个 Eagle 库（受限 Rayon 并发读盘并保持按 `.info` 目录名排序的确定性顺序）。
pub fn scan_library(library_dir: &Path) -> MiaoResult<EagleLibraryScan> {
    let (folders, app_version, info_dirs) = parse_root_and_list_info_dirs(library_dir)?;

    let results: Vec<Result<EagleItem, EagleSkipped>> =
        crate::import::run::import_thread_pool().install(|| {
            info_dirs
                .par_iter()
                .map(|dir| scan_single_info_dir(dir))
                .collect()
        });

    let mut scan = EagleLibraryScan {
        folders,
        items: Vec::with_capacity(results.len()),
        skipped: Vec::new(),
        library_dir: library_dir.to_path_buf(),
        app_version,
    };
    for res in results {
        match res {
            Ok(item) => scan.items.push(item),
            Err(skip) => scan.skipped.push(skip),
        }
    }

    Ok(scan)
}
