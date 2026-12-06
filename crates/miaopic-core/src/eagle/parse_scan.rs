//! Eagle 库扫描与校验。
//!
//! 从 `parse.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! `parse.rs` 负责纯 JSON 解析（可完全脱离文件系统测试），
//! 本文件负责**读盘**（读目录、读文件、错误降级）。
//!
//! 这条边界让 `parse.rs` 的测试不需要任何临时文件，
//! 而本文件的逻辑只需少量真实目录即可覆盖。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::{MiaoError, MiaoResult};

use super::parse::{parse_folder_tree, parse_item_metadata, EagleLibraryScan, EagleSkipped};

/// 校验一个目录看起来是不是 Eagle 库。
pub fn validate_library_dir(path: &Path) -> MiaoResult<()> {
    if !path.is_dir() {
        return Err(MiaoError::AssetNotFound(format!(
            "目录不存在: {}",
            path.display()
        )));
    }
    if !path.join("metadata.json").is_file() {
        return Err(MiaoError::InvalidArgs(format!(
            "{} 下没有 metadata.json，不是 Eagle 素材库",
            path.display()
        )));
    }
    if !path.join("images").is_dir() {
        return Err(MiaoError::InvalidArgs(format!(
            "{} 下没有 images 目录，不是 Eagle 素材库",
            path.display()
        )));
    }
    Ok(())
}

/// 扫描整个 Eagle 库（读盘，但**不写任何东西**）。
///
/// 单条素材失败不中断整体：记入 `skipped` 并继续。理由是一个 3700 条的库里
/// 只要有 1 个损坏文件就整体失败，对用户毫无意义 —— 他更希望「导入 3696 个，
/// 跳过 1 个坏的，并告诉我哪个坏了」。
pub fn scan_library(library_dir: &Path) -> MiaoResult<EagleLibraryScan> {
    validate_library_dir(library_dir)?;

    let meta_raw = std::fs::read_to_string(library_dir.join("metadata.json"))
        .map_err(|e| MiaoError::DecodeFailed(format!("读取 metadata.json 失败: {e}")))?;
    let meta_json: Value = serde_json::from_str(&meta_raw)
        .map_err(|e| MiaoError::DecodeFailed(format!("metadata.json 不是合法 JSON: {e}")))?;

    let mut scan = EagleLibraryScan {
        folders: parse_folder_tree(&meta_json)?,
        items: Vec::new(),
        skipped: Vec::new(),
        library_dir: library_dir.to_path_buf(),
        app_version: meta_json
            .get("applicationVersion")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };

    let images_dir = library_dir.join("images");
    let entries = std::fs::read_dir(&images_dir)
        .map_err(|e| MiaoError::AssetNotFound(format!("读取 images 目录失败: {e}")))?;

    // 按目录名排序，让导入顺序稳定（便于复现与对比）
    let mut info_dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().ends_with(".info"))
                .unwrap_or(false)
        })
        .collect();
    info_dirs.sort();

    for dir in info_dirs {
        let dir_name = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let id = dir_name.trim_end_matches(".info").to_string();

        let raw = match std::fs::read_to_string(dir.join("metadata.json")) {
            Ok(s) => s,
            Err(_) => {
                scan.skipped.push(EagleSkipped {
                    id,
                    reason: "缺少 metadata.json（空目录）".to_string(),
                });
                continue;
            }
        };

        // 目录内所有文件（排除 metadata.json）
        let files: Vec<String> = match std::fs::read_dir(&dir) {
            Ok(rd) => rd
                .filter_map(Result::ok)
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|f| f != "metadata.json")
                .collect(),
            Err(_) => Vec::new(),
        };

        match parse_item_metadata(&raw, &dir, &files) {
            Ok(item) => scan.items.push(item),
            Err(e) => scan.skipped.push(EagleSkipped {
                id,
                reason: e.to_string(),
            }),
        }
    }

    Ok(scan)
}
