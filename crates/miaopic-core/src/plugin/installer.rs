//! 插件导入、预检与卸载核心引擎（`.mplugin` / `.zip` / 本地文件夹 / `manifest.json`）。
//!
//! 安全与原子性保证：
//! 1. 先解析并校验 `manifest.json`，拦截非法 ID、未知权限与路径穿越；
//! 2. 禁止覆盖官方内置插件 ID；
//! 3. 所有解压/复制均先落盘至 `<user_plugins_dir>/.staging-<ulid>`，验证通过后再原子替换目标目录；
//! 4. 卸载严格校验目标位于 `user_plugins_dir` 直接子目录，杜绝路径逃逸误删。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MiaoError, MiaoResult};

use super::manifest::{is_valid_plugin_id, load_plugin_dir, PluginManifest};
use super::runtime::{is_runtime_available, PluginRuntime};
use super::zip_reader::{
    is_windows_reserved_name, SafeZipArchive, MAX_ZIP_ENTRIES, MAX_ZIP_PATH_DEPTH,
    MAX_ZIP_UNCOMPRESSED_BYTES,
};

/// 导入前对插件源（压缩包或文件夹）的预检预览信息。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPackagePreview {
    pub source_kind: String, // "archive" | "directory"
    pub source_path: String,
    pub manifest: PluginManifest,
    pub runtime: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub entry_exists_in_source: bool,
    pub runtime_available: bool,
    pub entry_warning: Option<String>,
    pub already_installed: bool,
    pub existing_version: Option<String>,
    pub conflicts_official: bool,
}

/// 插件导入完成报告。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInstallReport {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub previous_version: Option<String>,
    pub replaced: bool,
    pub runtime: String,
    pub install_dir: String,
    pub file_count: usize,
    pub entry_resolved: bool,
    pub entry_error: Option<String>,
}

enum ResolvedSource {
    Archive {
        path: PathBuf,
        strip_prefix: String,
        manifest: PluginManifest,
        file_count: usize,
        total_bytes: u64,
        entry_exists: bool,
    },
    Directory {
        dir: PathBuf,
        manifest: PluginManifest,
        file_count: usize,
        total_bytes: u64,
        entry_exists: bool,
    },
}

/// 预检插件源（`.mplugin` / `.zip` / `manifest.json` / 插件目录），供 UI 导入前展示权限与冲突状态。
pub fn inspect_plugin_source(
    source_path: &Path,
    user_plugins_dir: Option<&Path>,
    official_ids: &HashSet<String>,
    extra_bin_dirs: &[PathBuf],
) -> MiaoResult<PluginPackagePreview> {
    let resolved = resolve_source(source_path)?;
    let (source_kind, manifest, file_count, total_bytes, entry_exists, sample_dir) = match &resolved
    {
        ResolvedSource::Archive {
            manifest,
            file_count,
            total_bytes,
            entry_exists,
            ..
        } => ("archive", manifest.clone(), *file_count, *total_bytes, *entry_exists, None),
        ResolvedSource::Directory {
            dir,
            manifest,
            file_count,
            total_bytes,
            entry_exists,
        } => (
            "directory",
            manifest.clone(),
            *file_count,
            *total_bytes,
            *entry_exists,
            Some(dir.as_path()),
        ),
    };

    let rt = PluginRuntime::resolve(manifest.runtime, &manifest.main);
    let (runtime_available, entry_warning) = evaluate_source_readiness(
        &manifest,
        rt,
        entry_exists,
        sample_dir,
        extra_bin_dirs,
    );

    let existing_version = user_plugins_dir.and_then(|root| read_installed_version(root, &manifest.id));
    let already_installed = existing_version.is_some();
    let conflicts_official = official_ids.contains(&manifest.id);

    Ok(PluginPackagePreview {
        source_kind: source_kind.to_string(),
        source_path: source_path.to_string_lossy().into_owned(),
        manifest,
        runtime: rt.as_str().to_string(),
        file_count,
        total_bytes,
        entry_exists_in_source: entry_exists,
        runtime_available,
        entry_warning,
        already_installed,
        existing_version,
        conflicts_official,
    })
}

/// 将插件包或插件目录原子安装/升级到 `user_plugins_dir/<plugin.id>`。
pub fn install_plugin(
    source_path: &Path,
    user_plugins_dir: &Path,
    official_ids: &HashSet<String>,
    extra_bin_dirs: &[PathBuf],
    overwrite: bool,
) -> MiaoResult<PluginInstallReport> {
    let resolved = resolve_source(source_path)?;
    let manifest = match &resolved {
        ResolvedSource::Archive { manifest, .. } | ResolvedSource::Directory { manifest, .. } => {
            manifest.clone()
        }
    };

    if official_ids.contains(&manifest.id) {
        return Err(MiaoError::InvalidArgs(format!(
            "插件 ID {:?} 与官方内置插件冲突，请更改插件 id 后再导入",
            manifest.id
        )));
    }

    fs::create_dir_all(user_plugins_dir)
        .map_err(|e| MiaoError::Unknown(format!("创建用户插件目录失败: {e}")))?;

    let target_dir = user_plugins_dir.join(&manifest.id);
    let previous_version = read_installed_version(user_plugins_dir, &manifest.id);
    let replaced = target_dir.exists();
    if replaced && !overwrite {
        let ver_hint = previous_version
            .as_deref()
            .map(|v| format!("（当前已安装 v{v}）"))
            .unwrap_or_default();
        return Err(MiaoError::InvalidArgs(format!(
            "插件 {} 已存在{ver_hint}，请确认覆盖更新",
            manifest.id
        )));
    }

    // 防止把目标目录自身或父目录拷贝进自身造成无限递归
    if let ResolvedSource::Directory { dir, .. } = &resolved {
        if paths_overlap(dir, &target_dir) {
            return Err(MiaoError::InvalidArgs(
                "不能从目标安装目录自身或其父目录导入插件".into(),
            ));
        }
    }

    let staging_dir = user_plugins_dir.join(format!(".staging-{}", crate::db::ids::new_id()));
    let install_res: MiaoResult<usize> = (|| {
        match &resolved {
            ResolvedSource::Archive {
                path, strip_prefix, ..
            } => {
                let archive = SafeZipArchive::open(path)?;
                let (count, _) = archive.extract_to(&staging_dir, strip_prefix)?;
                Ok(count)
            }
            ResolvedSource::Directory { dir, .. } => copy_plugin_dir(dir, &staging_dir, 0),
        }
    })();

    let file_count = match install_res {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }
    };

    // 在暂存目录内二次校验 manifest，确保安装产物 100% 合法
    if let Err(err) = load_plugin_dir(&staging_dir, extra_bin_dirs, false) {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    // 原子替换（先将旧版移至临时备份，替换失败自动回滚）
    let backup_dir = if replaced {
        let bk = user_plugins_dir.join(format!(".backup-{}", crate::db::ids::new_id()));
        if let Err(e) = fs::rename(&target_dir, &bk) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(MiaoError::Unknown(format!(
                "备份旧版插件目录失败（请确认无进程占用）: {e}"
            )));
        }
        Some(bk)
    } else {
        None
    };

    if let Err(e) = fs::rename(&staging_dir, &target_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        if let Some(bk) = backup_dir {
            let _ = fs::rename(&bk, &target_dir);
        }
        return Err(MiaoError::Unknown(format!("写入目标插件目录失败: {e}")));
    }

    if let Some(bk) = backup_dir {
        let _ = fs::remove_dir_all(&bk);
    }

    let installed = load_plugin_dir(&target_dir, extra_bin_dirs, false)?;
    Ok(PluginInstallReport {
        plugin_id: installed.manifest.id,
        name: installed.manifest.name,
        version: installed.manifest.version,
        previous_version,
        replaced,
        runtime: installed.runtime.as_str().to_string(),
        install_dir: target_dir.to_string_lossy().into_owned(),
        file_count,
        entry_resolved: installed.entry_exe.is_some(),
        entry_error: installed.entry_error,
    })
}

/// 安全卸载用户插件目录中的第三方插件（绝不允许删除官方插件或越界目录）。
pub fn uninstall_plugin(plugin_id: &str, user_plugins_dir: &Path) -> MiaoResult<bool> {
    if !is_valid_plugin_id(plugin_id) {
        return Err(MiaoError::InvalidArgs(format!("非法插件 ID: {plugin_id}")));
    }
    let target = user_plugins_dir.join(plugin_id);
    if !target.exists() {
        return Ok(false);
    }
    let canon_root = fs::canonicalize(user_plugins_dir)
        .map_err(|e| MiaoError::Unknown(format!("解析插件根目录失败: {e}")))?;
    let canon_target = fs::canonicalize(&target)
        .map_err(|e| MiaoError::Unknown(format!("解析目标插件目录失败: {e}")))?;
    if canon_target.parent() != Some(canon_root.as_path()) {
        return Err(MiaoError::InvalidArgs(
            "安全拦截：仅允许卸载用户插件目录下的直接子插件".into(),
        ));
    }
    fs::remove_dir_all(&canon_target)
        .map_err(|e| MiaoError::Unknown(format!("删除插件目录失败（请确认插件未在运行）: {e}")))?;
    Ok(true)
}

fn resolve_source(source_path: &Path) -> MiaoResult<ResolvedSource> {
    if !source_path.exists() {
        return Err(MiaoError::InvalidArgs(format!(
            "未找到所选路径：{}",
            source_path.display()
        )));
    }
    if source_path.is_dir() {
        return inspect_directory_source(source_path);
    }
    let file_name = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if file_name == "manifest.json" {
        let parent = source_path
            .parent()
            .ok_or_else(|| MiaoError::InvalidArgs("无法定位 manifest.json 所在目录".into()))?;
        return inspect_directory_source(parent);
    }
    if file_name.ends_with(".mplugin") || file_name.ends_with(".zip") {
        return inspect_archive_source(source_path);
    }
    Err(MiaoError::InvalidArgs(
        "不支持的插件源格式，请选择 .mplugin / .zip 压缩包、manifest.json 或插件目录".into(),
    ))
}

fn inspect_archive_source(path: &Path) -> MiaoResult<ResolvedSource> {
    let archive = SafeZipArchive::open(path)?;
    // 优先查找根目录 manifest.json，其次允许单层包装目录 `<folder>/manifest.json`
    let (strip_prefix, manifest_entry) = find_archive_manifest(&archive)?;
    let raw_bytes = archive.read_entry(&manifest_entry)?;
    let raw_str = String::from_utf8(raw_bytes)
        .map_err(|e| MiaoError::InvalidArgs(format!("manifest.json 不是有效 UTF-8: {e}")))?;
    let manifest: PluginManifest = serde_json::from_str(&raw_str)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析 manifest.json 失败: {e}")))?;
    manifest.validate()?;

    let main_norm = manifest.main.trim().trim_start_matches("./").replace('\\', "/");
    let main_exe_norm = format!("{main_norm}.exe");
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut entry_exists = false;

    for e in archive.entries() {
        if e.is_dir {
            continue;
        }
        let rel = if strip_prefix.is_empty() {
            e.rel_path.as_str()
        } else {
            match e.rel_path.strip_prefix(&strip_prefix) {
                Some(r) => r,
                None => continue,
            }
        };
        if rel.is_empty() {
            continue;
        }
        file_count += 1;
        total_bytes = total_bytes.saturating_add(e.uncompressed_size);
        if rel.eq_ignore_ascii_case(&main_norm) || rel.eq_ignore_ascii_case(&main_exe_norm) {
            entry_exists = true;
        }
    }

    Ok(ResolvedSource::Archive {
        path: path.to_path_buf(),
        strip_prefix,
        manifest,
        file_count,
        total_bytes,
        entry_exists,
    })
}

fn find_archive_manifest(
    archive: &SafeZipArchive,
) -> MiaoResult<(String, super::zip_reader::ZipEntryInfo)> {
    if let Some(root_m) = archive
        .entries()
        .iter()
        .find(|e| !e.is_dir && e.rel_path.eq_ignore_ascii_case("manifest.json"))
    {
        return Ok((String::new(), root_m.clone()));
    }
    let nested: Vec<_> = archive
        .entries()
        .iter()
        .filter(|e| {
            !e.is_dir && {
                let parts: Vec<&str> = e.rel_path.split('/').collect();
                parts.len() == 2 && parts[1].eq_ignore_ascii_case("manifest.json")
            }
        })
        .collect();
    if nested.len() == 1 {
        let entry = nested[0].clone();
        let top = entry.rel_path.split('/').next().unwrap_or("");
        return Ok((format!("{top}/"), entry));
    }
    if nested.len() > 1 {
        return Err(MiaoError::InvalidArgs(
            "压缩包内存在多个 manifest.json，请确保每个插件包只包含一个插件".into(),
        ));
    }
    Err(MiaoError::InvalidArgs(
        "插件包中未找到 manifest.json（需位于压缩包根目录或唯一顶层子目录内）".into(),
    ))
}

fn inspect_directory_source(dir: &Path) -> MiaoResult<ResolvedSource> {
    let manifest_path = dir.join("manifest.json");
    if !manifest_path.is_file() {
        return Err(MiaoError::InvalidArgs(format!(
            "目录 {} 下未找到 manifest.json",
            dir.display()
        )));
    }
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| MiaoError::InvalidArgs(format!("读取 manifest.json 失败: {e}")))?;
    let manifest: PluginManifest = serde_json::from_str(&raw)
        .map_err(|e| MiaoError::InvalidArgs(format!("解析 manifest.json 失败: {e}")))?;
    manifest.validate()?;

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    count_dir_stats(dir, 0, &mut file_count, &mut total_bytes)?;

    let main_direct = dir.join(&manifest.main);
    let main_exe = dir.join(format!("{}.exe", manifest.main));
    let entry_exists = main_direct.is_file() || main_exe.is_file();

    Ok(ResolvedSource::Directory {
        dir: dir.to_path_buf(),
        manifest,
        file_count,
        total_bytes,
        entry_exists,
    })
}

fn should_skip_copy_entry(name: &str) -> bool {
    matches!(name, ".git" | "__pycache__" | ".DS_Store" | "Thumbs.db")
}

fn count_dir_stats(dir: &Path, depth: usize, files: &mut usize, bytes: &mut u64) -> MiaoResult<()> {
    if depth > MAX_ZIP_PATH_DEPTH {
        return Err(MiaoError::InvalidArgs(format!(
            "插件目录嵌套深度超过上限（{MAX_ZIP_PATH_DEPTH}）"
        )));
    }
    for entry in fs::read_dir(dir)
        .map_err(|e| MiaoError::InvalidArgs(format!("扫描插件目录失败: {e}")))?
    {
        let entry = entry.map_err(|e| MiaoError::InvalidArgs(e.to_string()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if should_skip_copy_entry(&name_str) {
            continue;
        }
        if name_str.ends_with('.') || name_str.ends_with(' ') || is_windows_reserved_name(&name_str) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件目录包含 Windows 保留名或非法文件名: {name_str}"
            )));
        }
        let ft = entry.file_type().map_err(|e| MiaoError::InvalidArgs(e.to_string()))?;
        if ft.is_symlink() {
            return Err(MiaoError::InvalidArgs("插件目录内禁止包含符号链接".into()));
        }
        if ft.is_dir() {
            count_dir_stats(&entry.path(), depth + 1, files, bytes)?;
        } else if ft.is_file() {
            *files += 1;
            if *files > MAX_ZIP_ENTRIES {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件目录文件数超过上限（{MAX_ZIP_ENTRIES}）"
                )));
            }
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            *bytes = bytes.saturating_add(len);
            if *bytes > MAX_ZIP_UNCOMPRESSED_BYTES {
                return Err(MiaoError::InvalidArgs("插件目录总体积超过 128 MB 上限".into()));
            }
        }
    }
    Ok(())
}

fn copy_plugin_dir(src: &Path, dst: &Path, depth: usize) -> MiaoResult<usize> {
    if depth > MAX_ZIP_PATH_DEPTH {
        return Err(MiaoError::InvalidArgs(format!(
            "插件目录嵌套深度超过上限（{MAX_ZIP_PATH_DEPTH}）"
        )));
    }
    fs::create_dir_all(dst).map_err(|e| MiaoError::Unknown(format!("创建目标目录失败: {e}")))?;
    let mut copied = 0usize;
    for entry in fs::read_dir(src).map_err(|e| MiaoError::Unknown(e.to_string()))? {
        let entry = entry.map_err(|e| MiaoError::Unknown(e.to_string()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if should_skip_copy_entry(&name_str) {
            continue;
        }
        if name_str.ends_with('.') || name_str.ends_with(' ') || is_windows_reserved_name(&name_str) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件目录包含 Windows 保留名或非法文件名: {name_str}"
            )));
        }
        let ft = entry.file_type().map_err(|e| MiaoError::Unknown(e.to_string()))?;
        if ft.is_symlink() {
            return Err(MiaoError::InvalidArgs("插件目录内禁止包含符号链接".into()));
        }
        let target = dst.join(&name);
        if ft.is_dir() {
            copied += copy_plugin_dir(&entry.path(), &target, depth + 1)?;
        } else if ft.is_file() {
            fs::copy(entry.path(), &target)
                .map_err(|e| MiaoError::Unknown(format!("复制插件文件失败: {e}")))?;
            copied += 1;
        }
    }
    Ok(copied)
}

fn read_installed_version(user_plugins_dir: &Path, plugin_id: &str) -> Option<String> {
    let mp = user_plugins_dir.join(plugin_id).join("manifest.json");
    let raw = fs::read_to_string(mp).ok()?;
    let m: PluginManifest = serde_json::from_str(&raw).ok()?;
    Some(m.version)
}

fn paths_overlap(src: &Path, dst: &Path) -> bool {
    let Ok(csrc) = fs::canonicalize(src) else {
        return false;
    };
    if let Ok(cdst) = fs::canonicalize(dst) {
        return cdst.starts_with(&csrc) || csrc.starts_with(&cdst);
    }
    if let Some(parent) = dst.parent() {
        if let Ok(cp) = fs::canonicalize(parent) {
            return cp.starts_with(&csrc);
        }
    }
    false
}

fn evaluate_source_readiness(
    manifest: &PluginManifest,
    rt: PluginRuntime,
    entry_exists_in_source: bool,
    _sample_dir: Option<&Path>,
    _extra_bin_dirs: &[PathBuf],
) -> (bool, Option<String>) {
    // 第三方导入插件严禁借助 extra_bin_dirs 回退到宿主可执行目录
    if !entry_exists_in_source {
        return (
            false,
            Some(format!("插件源内未找到 manifest.main 指定的入口文件：{}", manifest.main)),
        );
    }
    if rt == PluginRuntime::Native {
        return (true, None);
    }
    // 对脚本运行时探测系统解释器是否就绪
    let rt_ok = is_runtime_available(rt);
    let warn = if rt_ok {
        None
    } else {
        Some(format!(
            "本机 PATH 中未检测到 {} 运行时，导入后需安装后方可运行",
            rt.display_label()
        ))
    };
    (rt_ok, warn)
}
