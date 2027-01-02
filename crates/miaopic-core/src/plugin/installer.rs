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

use super::manifest::{
    is_valid_plugin_id, load_manifest_from_dir, load_plugin_dir, parse_and_validate_manifest,
    PluginManifest,
};
use super::runtime::{is_runtime_available, PluginRuntime};
use super::zip_reader::{
    is_invalid_win_segment, SafeZipArchive, ZipEntryInfo, MAX_ZIP_ENTRIES, MAX_ZIP_PATH_DEPTH,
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

enum SourceKind {
    /// 保留已预检的 `SafeZipArchive` 内存视图，避免 `install_plugin` 二次整包读盘（最高节省 128 MB IO/RAM 并消除 TOCTOU）
    Archive { archive: SafeZipArchive, strip_prefix: String },
    Directory(PathBuf),
}

struct ResolvedSource {
    kind: SourceKind,
    manifest: PluginManifest,
    file_count: usize,
    total_bytes: u64,
    entry_exists: bool,
}

/// 临时目录 RAII 清理守卫：任一错误路径返回时自动移除未提交的 staging 目录。
struct TempDirGuard(Option<PathBuf>);
impl TempDirGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// 预检插件源（`.mplugin` / `.zip` / `manifest.json` / 插件目录），供 UI 导入前展示权限与冲突状态。
pub fn inspect_plugin_source(
    source_path: &Path,
    user_plugins_dir: Option<&Path>,
    official_ids: &HashSet<String>,
    _extra_bin_dirs: &[PathBuf],
) -> MiaoResult<PluginPackagePreview> {
    let resolved = resolve_source(source_path)?;
    let source_kind = match &resolved.kind {
        SourceKind::Archive { .. } => "archive",
        SourceKind::Directory(_) => "directory",
    };
    let rt = PluginRuntime::resolve(resolved.manifest.runtime, &resolved.manifest.main);
    let (runtime_available, entry_warning) =
        evaluate_source_readiness(&resolved.manifest, rt, resolved.entry_exists);

    let existing_version =
        user_plugins_dir.and_then(|root| read_installed_version(root, &resolved.manifest.id));
    let conflicts_official = official_ids.contains(&resolved.manifest.id);

    Ok(PluginPackagePreview {
        source_kind: source_kind.to_string(),
        source_path: source_path.to_string_lossy().into_owned(),
        already_installed: existing_version.is_some(),
        existing_version,
        conflicts_official,
        manifest: resolved.manifest,
        runtime: rt.as_str().to_string(),
        file_count: resolved.file_count,
        total_bytes: resolved.total_bytes,
        entry_exists_in_source: resolved.entry_exists,
        runtime_available,
        entry_warning,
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
    let manifest = &resolved.manifest;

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

    if let SourceKind::Directory(dir) = &resolved.kind {
        if paths_overlap(dir, &target_dir) {
            return Err(MiaoError::InvalidArgs("不能从目标安装目录自身或其父目录导入插件".into()));
        }
    }

    let staging_dir = user_plugins_dir.join(format!(".staging-{}", crate::db::ids::new_id()));
    let mut staging_guard = TempDirGuard(Some(staging_dir.clone()));

    let file_count = match &resolved.kind {
        SourceKind::Archive { archive, strip_prefix } => {
            archive.extract_to(&staging_dir, strip_prefix)?.0
        }
        SourceKind::Directory(dir) => {
            let (mut files, mut bytes) = (0usize, 0u64);
            walk_plugin_dir(dir, Some(&staging_dir), 0, &mut files, &mut bytes)?;
            files
        }
    };

    // 在暂存目录内二次校验 manifest，确保安装产物 100% 合法且与预审清单的 ID/权限完全一致（防双条目/TOCTOU 篡改）
    let staged = load_plugin_dir(&staging_dir, extra_bin_dirs, false)?;
    if staged.manifest.id != manifest.id
        || official_ids.contains(&staged.manifest.id)
        || staged.manifest.permissions != manifest.permissions
    {
        return Err(MiaoError::InvalidArgs(
            "插件包解压后 manifest 的 ID 或权限与预审结果不一致，已中止安装".into(),
        ));
    }

    // 原子替换（先将旧版移至临时备份，替换失败自动回滚）
    let backup_dir = if replaced {
        let bk = user_plugins_dir.join(format!(".backup-{}", crate::db::ids::new_id()));
        fs::rename(&target_dir, &bk)
            .map_err(|e| MiaoError::Unknown(format!("备份旧版插件目录失败（请确认无进程占用）: {e}")))?;
        Some(bk)
    } else {
        None
    };

    if let Err(e) = fs::rename(&staging_dir, &target_dir) {
        if let Some(bk) = backup_dir {
            let _ = fs::rename(&bk, &target_dir);
        }
        return Err(MiaoError::Unknown(format!("写入目标插件目录失败: {e}")));
    }
    staging_guard.disarm();
    if let Some(bk) = backup_dir {
        let _ = fs::remove_dir_all(&bk);
    }

    let installed = load_plugin_dir(&target_dir, extra_bin_dirs, false)?;
    let entry_resolved = installed.is_entry_resolved();
    Ok(PluginInstallReport {
        plugin_id: installed.manifest.id,
        name: installed.manifest.name,
        version: installed.manifest.version,
        previous_version,
        replaced,
        runtime: installed.runtime.as_str().to_string(),
        install_dir: target_dir.to_string_lossy().into_owned(),
        file_count,
        entry_resolved,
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
        return Err(MiaoError::InvalidArgs("安全拦截：仅允许卸载用户插件目录下的直接子插件".into()));
    }
    fs::remove_dir_all(&canon_target)
        .map_err(|e| MiaoError::Unknown(format!("删除插件目录失败（请确认插件未在运行）: {e}")))?;
    Ok(true)
}

fn resolve_source(source_path: &Path) -> MiaoResult<ResolvedSource> {
    if !source_path.exists() {
        return Err(MiaoError::InvalidArgs(format!("未找到所选路径：{}", source_path.display())));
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
    let (strip_prefix, manifest_entry) = find_archive_manifest(&archive)?;
    let raw_str = String::from_utf8(archive.read_entry(&manifest_entry)?)
        .map_err(|e| MiaoError::InvalidArgs(format!("manifest.json 不是有效 UTF-8: {e}")))?;
    let manifest = parse_and_validate_manifest(&raw_str, "manifest.json")?;

    let main_norm = manifest.main.trim().trim_start_matches("./").replace('\\', "/");
    let main_exe_norm = format!("{main_norm}.exe");
    let (mut file_count, mut total_bytes, mut entry_exists) = (0usize, 0u64, false);

    for e in archive.entries().iter().filter(|e| !e.is_dir) {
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

    Ok(ResolvedSource {
        kind: SourceKind::Archive {
            archive,
            strip_prefix,
        },
        manifest,
        file_count,
        total_bytes,
        entry_exists,
    })
}

fn find_archive_manifest(archive: &SafeZipArchive) -> MiaoResult<(String, ZipEntryInfo)> {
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
            !e.is_dir
                && e.rel_path
                    .split_once('/')
                    .is_some_and(|(_, rest)| !rest.contains('/') && rest.eq_ignore_ascii_case("manifest.json"))
        })
        .collect();
    match nested.as_slice() {
        [only] => {
            let top = only.rel_path.split('/').next().unwrap_or("");
            Ok((format!("{top}/"), (*only).clone()))
        }
        [] => Err(MiaoError::InvalidArgs(
            "插件包中未找到 manifest.json（需位于压缩包根目录或唯一顶层子目录内）".into(),
        )),
        _ => Err(MiaoError::InvalidArgs(
            "压缩包内存在多个 manifest.json，请确保每个插件包只包含一个插件".into(),
        )),
    }
}

fn inspect_directory_source(dir: &Path) -> MiaoResult<ResolvedSource> {
    if !dir.join("manifest.json").is_file() {
        return Err(MiaoError::InvalidArgs(format!("目录 {} 下未找到 manifest.json", dir.display())));
    }
    let manifest = load_manifest_from_dir(dir)?;
    let (mut file_count, mut total_bytes) = (0usize, 0u64);
    walk_plugin_dir(dir, None, 0, &mut file_count, &mut total_bytes)?;
    let entry_exists =
        dir.join(&manifest.main).is_file() || dir.join(format!("{}.exe", manifest.main)).is_file();

    Ok(ResolvedSource {
        kind: SourceKind::Directory(dir.to_path_buf()),
        manifest,
        file_count,
        total_bytes,
        entry_exists,
    })
}

/// 统一的插件目录安全遍历器：`dst = None` 仅统计/校验；`dst = Some(...)` 同步复制到暂存目录。
fn walk_plugin_dir(
    src: &Path,
    dst: Option<&Path>,
    depth: usize,
    files: &mut usize,
    bytes: &mut u64,
) -> MiaoResult<()> {
    if depth > MAX_ZIP_PATH_DEPTH {
        return Err(MiaoError::InvalidArgs(format!("插件目录嵌套深度超过上限（{MAX_ZIP_PATH_DEPTH}）")));
    }
    if let Some(d) = dst {
        fs::create_dir_all(d).map_err(|e| MiaoError::Unknown(format!("创建目标目录失败: {e}")))?;
    }
    for entry in fs::read_dir(src).map_err(|e| MiaoError::InvalidArgs(format!("扫描插件目录失败: {e}")))? {
        let entry = entry.map_err(|e| MiaoError::InvalidArgs(e.to_string()))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".git" | "__pycache__" | ".DS_Store" | "Thumbs.db") {
            continue;
        }
        if is_invalid_win_segment(&name_str) {
            return Err(MiaoError::InvalidArgs(format!(
                "插件目录包含 Windows 保留名或非法文件名: {name_str}"
            )));
        }
        let ft = entry.file_type().map_err(|e| MiaoError::InvalidArgs(e.to_string()))?;
        if ft.is_symlink() {
            return Err(MiaoError::InvalidArgs("插件目录内禁止包含符号链接".into()));
        }
        if ft.is_dir() {
            let sub_dst = dst.map(|d| d.join(&name));
            walk_plugin_dir(&entry.path(), sub_dst.as_deref(), depth + 1, files, bytes)?;
        } else if ft.is_file() {
            *files += 1;
            if *files > MAX_ZIP_ENTRIES {
                return Err(MiaoError::InvalidArgs(format!("插件目录文件数超过上限（{MAX_ZIP_ENTRIES}）")));
            }
            *bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            if *bytes > MAX_ZIP_UNCOMPRESSED_BYTES {
                return Err(MiaoError::InvalidArgs(format!(
                    "插件目录总体积超过 {} MB 上限",
                    MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
                )));
            }
            if let Some(d) = dst {
                fs::copy(entry.path(), d.join(&name))
                    .map_err(|e| MiaoError::Unknown(format!("复制插件文件失败: {e}")))?;
            }
        }
    }
    Ok(())
}

fn read_installed_version(user_plugins_dir: &Path, plugin_id: &str) -> Option<String> {
    let raw = fs::read_to_string(user_plugins_dir.join(plugin_id).join("manifest.json")).ok()?;
    serde_json::from_str::<PluginManifest>(&raw).ok().map(|m| m.version)
}

fn paths_overlap(src: &Path, dst: &Path) -> bool {
    let Ok(csrc) = fs::canonicalize(src) else {
        return false;
    };
    if let Ok(cdst) = fs::canonicalize(dst) {
        return cdst.starts_with(&csrc) || csrc.starts_with(&cdst);
    }
    dst.parent()
        .and_then(|p| fs::canonicalize(p).ok())
        .is_some_and(|cp| cp.starts_with(&csrc))
}

fn evaluate_source_readiness(
    manifest: &PluginManifest,
    rt: PluginRuntime,
    entry_exists_in_source: bool,
) -> (bool, Option<String>) {
    // 第三方导入插件严禁借助 extra_bin_dirs 回退到宿主可执行目录
    if !entry_exists_in_source {
        return (false, Some(format!("插件源内未找到 manifest.main 指定的入口文件：{}", manifest.main)));
    }
    if matches!(rt, PluginRuntime::Native | PluginRuntime::NativeLibrary)
        || is_runtime_available(rt)
    {
        return (true, None);
    }
    (
        false,
        Some(format!("本机 PATH 中未检测到 {} 运行时，导入后需安装后方可运行", rt.display_label())),
    )
}
