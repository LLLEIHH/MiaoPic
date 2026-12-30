//! 索引素材库的文件夹 ↔ 真实磁盘目录映射与多分组文件操作。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use crate::error::{MiaoError, MiaoResult};

use super::folders;
use super::fts;
use super::migrate::now_ms;
use super::plugin_store;
use super::roots::{self, LibraryRoot, RootMode};
use super::util::{
    in_placeholders, join_root_rel_path, sanitize_fs_component, with_savepoint, SQL_IN_CHUNK,
};

/// 库级扩展元数据 `plugin_kv` 命名空间。
pub const LIB_KV_PLUGIN_ID: &str = "miaopic.library";
/// 显式持久化的库模式单一事实源（`managed` / `indexed` / `nas_shared`）。
pub const LIB_KV_LIBRARY_KIND: &str = "library_kind";
/// 显式绑定的主索引根目录 ID（用于本地索引库与 NAS 共享索引目录模式）。
pub const LIB_KV_PRIMARY_INDEXED_ROOT: &str = "primary_indexed_root_id";
/// NAS 共享索引库的跨设备稳定库 ID（来自 `<NAS目录>/.miaopic-sync/manifest.json`）。
pub const LIB_KV_NAS_LIBRARY_ID: &str = "nas_library_id";

/// 素材库模式单一事实源：每个素材库严格唯一归属以下三种之一。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LibraryKind {
    #[serde(rename = "managed")]
    Managed,
    #[serde(rename = "indexed")]
    LocalIndexed,
    #[serde(rename = "nas_shared")]
    NasShared,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LibraryKind::Managed => "managed",
            LibraryKind::LocalIndexed => "indexed",
            LibraryKind::NasShared => "nas_shared",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "managed" => Some(LibraryKind::Managed),
            "indexed" | "local_indexed" => Some(LibraryKind::LocalIndexed),
            "nas_shared" | "nasshared" | "nas" => Some(LibraryKind::NasShared),
            _ => None,
        }
    }

    /// 是否属于索引目录语义（本地索引库或 NAS 共享库，磁盘文件夹与库内文件夹双向映射）。
    pub fn is_indexed_like(self) -> bool {
        matches!(self, LibraryKind::LocalIndexed | LibraryKind::NasShared)
    }
}

/// 索引库多文件夹归类检测结果。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedAssignPlan {
    pub is_indexed_library: bool,
    pub needs_confirm: bool,
    pub can_move: bool,
    pub conflict_count: usize,
    pub uncategorized_count: usize,
    pub multi_folder_count: usize,
    pub sample_file_name: String,
    pub target_folder_names: Vec<String>,
}

/// 本地索引库忽略名单条目。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredPathEntry {
    pub root_id: String,
    pub rel_key: String,
    pub ignored_at: i64,
}

/// 引用文件夹候选目标。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateFolder {
    pub id: String,
    pub name: String,
}

/// 索引库删除/移除真实路径文件检测结果。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedDeletePlan {
    pub is_indexed_library: bool,
    pub needs_confirm: bool,
    pub affected_count: usize,
    pub sample_file_name: String,
    pub source_folder_id: String,
    pub source_folder_name: String,
    pub candidate_folders: Vec<CandidateFolder>,
}

/// 索引素材库导入前预检结果（待导入文件是否已在其他文件夹存在）。
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedImportDupPlan {
    pub needs_confirm: bool,
    pub duplicate_count: usize,
    pub sample_file_name: String,
    pub target_folder_name: String,
}

struct AssetLoc {
    file_name: String,
    abs_path: PathBuf,
    folders: Vec<CandidateFolder>,
}

pub use super::util::normalize_path_key;

fn file_name_or(path: &Path, fallback: &str) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| fallback.to_string())
}

fn same_parent_dir(file_path: &Path, dir: &Path) -> bool {
    file_path
        .parent()
        .is_some_and(|p| normalize_path_key(p) == normalize_path_key(dir))
}

fn run_tx_or_compensate(
    conn: &mut Connection,
    body: impl FnOnce(&Transaction<'_>) -> MiaoResult<()>,
    compensate: impl FnOnce(),
) -> MiaoResult<()> {
    let res: MiaoResult<()> = (|| {
        let tx = conn.transaction()?;
        body(&tx)?;
        tx.commit()?;
        Ok(())
    })();
    if res.is_err() {
        compensate();
    }
    res
}

fn read_kv_string(conn: &Connection, plugin_id: &str, key: &str) -> MiaoResult<Option<String>> {
    let Some(raw) = plugin_store::kv_get(conn, plugin_id, key)? else {
        return Ok(None);
    };
    let parsed = serde_json::from_str::<String>(&raw).unwrap_or(raw);
    let trimmed = parsed.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn has_plugin_kv_table(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'plugin_kv' LIMIT 1",
        [],
        |_| Ok(true),
    )
    .unwrap_or(false)
}

/// 读取已显式持久化的 `library_kind`（未持久化或 `plugin_kv` 尚未建表时返回 `Ok(None)`）。
pub fn read_persisted_library_kind(conn: &Connection) -> MiaoResult<Option<LibraryKind>> {
    if !has_plugin_kv_table(conn) {
        return Ok(None);
    }
    Ok(read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_LIBRARY_KIND)?
        .and_then(|s| LibraryKind::parse(&s)))
}

/// 持久化设置素材库模式（不覆盖主索引根 ID 的简写入口）。
pub fn set_library_kind(conn: &Connection, kind: LibraryKind) -> MiaoResult<()> {
    persist_library_kind(conn, kind, None)
}

/// 判定 `root_path` 是否为指向库目录外部的 Eagle `.library` 引用根。
pub fn is_external_eagle_root_path(root_path: &str, library_dir: Option<&Path>) -> bool {
    let trimmed = root_path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    let is_eagle_bundle = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("library"));
    if !is_eagle_bundle {
        return false;
    }
    match library_dir.filter(|d| !d.as_os_str().is_empty()) {
        Some(dir) => normalize_path_key(p) != normalize_path_key(dir),
        None => true,
    }
}

fn conn_library_dir(conn: &Connection) -> Option<PathBuf> {
    conn.path()
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != ":memory:")
        .and_then(|p| Path::new(p).parent())
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
}

/// 检测当前素材库的唯一模式（优先 NAS 绑定与显式 `library_kind`，兼容历史旧库推断并排除外部 Eagle `.library` 引用根）。
pub fn detect_library_kind(conn: &Connection) -> MiaoResult<LibraryKind> {
    if nas_shared_root(conn)?.is_some() {
        return Ok(LibraryKind::NasShared);
    }
    let db_dir = conn_library_dir(conn);
    if let Some(raw) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_LIBRARY_KIND)? {
        if let Some(kind) = LibraryKind::parse(&raw) {
            return Ok(kind);
        }
    }
    if let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? {
        if roots::get(conn, &root_id)?.is_some_and(|r| {
            r.mode == RootMode::Indexed && !is_external_eagle_root_path(&r.root_path, db_dir.as_deref())
        }) {
            return Ok(LibraryKind::LocalIndexed);
        }
    }
    let all = roots::list(conn)?;
    match all
        .iter()
        .find(|r| !is_external_eagle_root_path(&r.root_path, db_dir.as_deref()))
    {
        Some(first) if first.mode == RootMode::Indexed => Ok(LibraryKind::LocalIndexed),
        _ => Ok(LibraryKind::Managed),
    }
}

/// 持久化写入素材库模式单一事实源（可选同时写入主索引根目录 ID）。
pub fn persist_library_kind(
    conn: &Connection,
    kind: LibraryKind,
    primary_indexed_root_id: Option<&str>,
) -> MiaoResult<()> {
    plugin_store::kv_set(
        conn,
        LIB_KV_PLUGIN_ID,
        LIB_KV_LIBRARY_KIND,
        &serde_json::json!(kind.as_str()).to_string(),
    )?;
    if let Some(rid) = primary_indexed_root_id.filter(|s| !s.trim().is_empty()) {
        plugin_store::kv_set(
            conn,
            LIB_KV_PLUGIN_ID,
            LIB_KV_PRIMARY_INDEXED_ROOT,
            &serde_json::json!(rid).to_string(),
        )?;
    }
    Ok(())
}

/// 历史旧库首次读写打开时一次性回填 `library_kind`（以及本地索引库缺失的 `primary_indexed_root_id`）。
///
/// 若 `library_roots` 尚为空（刚创建尚未初始化根的新库），则跳过写入，避免抢先锁死模式。
pub fn backfill_library_kind_if_missing(
    conn: &Connection,
    db_path: &Path,
) -> MiaoResult<Option<LibraryKind>> {
    if !has_plugin_kv_table(conn) {
        return Ok(None);
    }
    let all = roots::list(conn)?;
    if all.is_empty() {
        return Ok(None);
    }

    let db_dir = db_path.parent().filter(|p| !p.as_os_str().is_empty());
    let existing_kind = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_LIBRARY_KIND)?
        .and_then(|s| LibraryKind::parse(&s));
    let mut detected = detect_library_kind(conn)?;
    let has_primary_idx =
        read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)?.is_some();

    let mut primary_to_write: Option<String> = None;
    if detected == LibraryKind::LocalIndexed && !has_primary_idx {
        let db_dir_key = db_dir.map(normalize_path_key);
        let candidate = all
            .iter()
            .find(|r| {
                r.mode == RootMode::Indexed
                    && !is_external_eagle_root_path(&r.root_path, db_dir)
                    && db_dir_key
                        .as_deref()
                        .is_some_and(|k| normalize_path_key(Path::new(&r.root_path)) == k)
            })
            .or_else(|| {
                all.iter().find(|r| {
                    r.mode == RootMode::Indexed && !is_external_eagle_root_path(&r.root_path, db_dir)
                })
            });
        if let Some(r) = candidate {
            primary_to_write = Some(r.id.clone());
        } else {
            // 仅含外部 Eagle `.library` 引用根时严禁回填为 LocalIndexed 主根
            detected = LibraryKind::Managed;
        }
    }

    if existing_kind != Some(detected) || primary_to_write.is_some() {
        persist_library_kind(conn, detected, primary_to_write.as_deref())?;
        return Ok(Some(detected));
    }
    Ok(None)
}

/// 判断当前库是否为“索引素材库”（显式 NAS 共享索引库，或主根为 `RootMode::Indexed` 且根路径即 `db_path` 所在目录）。
pub fn primary_indexed_root(conn: &Connection, db_path: &Path) -> MiaoResult<Option<LibraryRoot>> {
    let db_dir = db_path.parent().filter(|p| !p.as_os_str().is_empty());
    let is_nas = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_NAS_LIBRARY_ID)?.is_some();
    if let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? {
        if let Some(root) = roots::get(conn, &root_id)?.filter(|r| {
            r.mode == RootMode::Indexed
                && (is_nas || !is_external_eagle_root_path(&r.root_path, db_dir))
        }) {
            return Ok(Some(root));
        }
    }
    let Some(first) = roots::list(conn)?
        .into_iter()
        .find(|r| !is_external_eagle_root_path(&r.root_path, db_dir))
        .filter(|r| r.mode == RootMode::Indexed)
    else {
        return Ok(None);
    };
    let matches_db_dir =
        db_dir.is_some_and(|dir| normalize_path_key(Path::new(&first.root_path)) == normalize_path_key(dir));
    Ok(matches_db_dir.then_some(first))
}

fn require_indexed_root(conn: &Connection, db_path: &Path) -> MiaoResult<LibraryRoot> {
    primary_indexed_root(conn, db_path)?
        .ok_or_else(|| MiaoError::InvalidArgs("当前素材库不是索引素材库".into()))
}

/// 判断当前库是否为「NAS 共享索引库」，返回 `(Indexed 主根, 跨设备 nas_library_id)`。
pub fn nas_shared_root(conn: &Connection) -> MiaoResult<Option<(LibraryRoot, String)>> {
    let (Some(root_id), Some(nas_lib_id)) = (
        read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)?,
        read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_NAS_LIBRARY_ID)?,
    ) else {
        return Ok(None);
    };
    Ok(roots::get(conn, &root_id)?
        .filter(|r| r.mode == RootMode::Indexed)
        .map(|r| (r, nas_lib_id)))
}

fn has_ignored_paths_table(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'indexed_ignored_paths' LIMIT 1",
        [],
        |_| Ok(true),
    )
    .unwrap_or(false)
}

/// 将相对路径批量写入本地索引库忽略名单（幂等）。
pub fn ignore_rel_paths(
    conn: &Connection,
    root_id: &str,
    rel_paths: &[String],
) -> MiaoResult<usize> {
    if rel_paths.is_empty() || !has_ignored_paths_table(conn) {
        return Ok(0);
    }
    let now = now_ms();
    let mut stmt = conn.prepare_cached(
        "INSERT OR REPLACE INTO indexed_ignored_paths (root_id, rel_key, ignored_at)
         VALUES (?1, ?2, ?3)",
    )?;
    let mut inserted = 0usize;
    for rel in rel_paths {
        let key = crate::sync::disk_scan::normalize_rel_key(rel);
        if key.is_empty() {
            continue;
        }
        inserted += stmt.execute(params![root_id, key, now])?;
    }
    Ok(inserted)
}

/// 列出当前索引库主根下的全部忽略路径（按忽略时间倒序）。
pub fn list_ignored_paths(conn: &Connection, db_path: &Path) -> MiaoResult<Vec<IgnoredPathEntry>> {
    if !has_ignored_paths_table(conn) {
        return Ok(Vec::new());
    }
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare(
        "SELECT root_id, rel_key, ignored_at
         FROM indexed_ignored_paths
         WHERE root_id = ?1
         ORDER BY ignored_at DESC, rel_key ASC",
    )?;
    let rows = stmt
        .query_map([&root.id], |r| {
            Ok(IgnoredPathEntry {
                root_id: r.get(0)?,
                rel_key: r.get(1)?,
                ignored_at: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// 从忽略名单移除指定路径（空数组表示清空该主根下全部忽略项），使后续扫盘/监听重新收录。
pub fn restore_ignored_paths(
    conn: &Connection,
    db_path: &Path,
    rel_keys: &[String],
) -> MiaoResult<usize> {
    if !has_ignored_paths_table(conn) {
        return Ok(0);
    }
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(0);
    };
    if rel_keys.is_empty() {
        return Ok(conn.execute(
            "DELETE FROM indexed_ignored_paths WHERE root_id = ?1",
            [&root.id],
        )?);
    }
    let mut removed = 0usize;
    let mut stmt = conn.prepare_cached(
        "DELETE FROM indexed_ignored_paths WHERE root_id = ?1 AND rel_key = ?2",
    )?;
    for raw in rel_keys {
        let key = crate::sync::disk_scan::normalize_rel_key(raw);
        if !key.is_empty() {
            removed += stmt.execute(params![root.id, key])?;
        }
    }
    Ok(removed)
}

/// 检查某相对路径是否已被当前索引根忽略。
pub fn is_rel_path_ignored(conn: &Connection, root_id: &str, rel_path: &str) -> MiaoResult<bool> {
    if !has_ignored_paths_table(conn) {
        return Ok(false);
    }
    let key = crate::sync::disk_scan::normalize_rel_key(rel_path);
    if key.is_empty() {
        return Ok(false);
    }
    let found: i64 = conn.query_row(
        "SELECT COUNT(*) FROM indexed_ignored_paths WHERE root_id = ?1 AND rel_key = ?2",
        params![root_id, key],
        |r| r.get(0),
    )?;
    Ok(found > 0)
}

/// 清洗单个目录/文件名片段中的非法字符。
pub fn sanitize_name_component(raw: &str, fallback: &str) -> String {
    sanitize_fs_component(raw, fallback)
}

/// 将库内文件夹 ID 映射为相对索引根目录的目录路径片段（如 `["角色", "立绘"]`）。
pub fn folder_name_chain(conn: &Connection, folder_id: &str) -> MiaoResult<Vec<String>> {
    let mut chain = Vec::new();
    let mut cur = Some(folder_id.to_string());
    for _ in 0..64 {
        let Some(fid) = cur else { break };
        let Some(f) = folders::get(conn, &fid)? else { break };
        chain.push(sanitize_name_component(&f.name, &f.id));
        cur = f.parent_id;
    }
    chain.reverse();
    Ok(chain)
}

/// 解析库内文件夹对应的相对正斜杠路径（根目录返回空字符串）。
pub fn folder_rel_dir(conn: &Connection, folder_id: Option<&str>) -> MiaoResult<String> {
    match folder_id.filter(|s| !s.is_empty()) {
        None => Ok(String::new()),
        Some(fid) => Ok(folder_name_chain(conn, fid)?.join("/")),
    }
}

/// 解析库内文件夹对应的真实磁盘目录绝对路径。
pub fn folder_disk_dir(
    conn: &Connection,
    root_path: &Path,
    folder_id: Option<&str>,
) -> MiaoResult<PathBuf> {
    let mut out = root_path.to_path_buf();
    if let Some(fid) = folder_id.filter(|s| !s.is_empty()) {
        out.extend(folder_name_chain(conn, fid)?);
    }
    Ok(out)
}

/// 在目标目录下生成不重名的目标文件路径。
pub fn unique_dest_path(target_dir: &Path, preferred_name: &str) -> PathBuf {
    let safe = sanitize_name_component(preferred_name, "image");
    let direct = target_dir.join(&safe);
    if !direct.exists() {
        return direct;
    }
    let p = Path::new(&safe);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
    let ext = p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    for i in 1..10_000 {
        let cand = target_dir.join(format!("{stem} ({i}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    // 永不回退返回已存在的 `direct` 以防静默覆写原文件：改用 ULID 唯一后缀
    target_dir.join(format!("{stem}_{}{ext}", super::ids::new_id()))
}

/// 将文件复制到目标目录（保持原名，防重名覆盖），返回新文件路径。
pub fn copy_file_to_dir(src: &Path, target_dir: &Path, preferred_name: &str) -> MiaoResult<PathBuf> {
    crate::watcher::suppress_path(target_dir);
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    let dest = unique_dest_path(target_dir, preferred_name);
    crate::watcher::suppress_path(&dest);
    fs::copy(src, &dest)
        .map_err(|e| MiaoError::IoPermission(format!("复制文件到目标文件夹失败: {e}")))?;
    Ok(dest)
}

/// 单遍流式复制文件到目标目录：同步计算 BLAKE3 并截取前 `header_cap` 字节文件头，消除二次读盘。
pub(crate) fn copy_file_to_dir_single_pass(
    src: &Path,
    target_dir: &Path,
    preferred_name: &str,
    header_cap: usize,
) -> MiaoResult<(PathBuf, u64, String, Vec<u8>)> {
    static RENAME_LOCK: std::sync::OnceLock<parking_lot::Mutex<()>> = std::sync::OnceLock::new();
    crate::watcher::suppress_path(target_dir);
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    let tmp_name = format!(".miaopic_copy_{}_{}.part", std::process::id(), super::ids::new_id());
    let part = target_dir.join(tmp_name);
    crate::watcher::suppress_path(&part);
    let (len, hash, header) =
        crate::import::copy::stream_copy_hash_and_sniff_header(src, &part, header_cap)?;
    let _guard = RENAME_LOCK.get_or_init(|| parking_lot::Mutex::new(())).lock();
    for attempt in 0..8u32 {
        let dest = unique_dest_path(target_dir, preferred_name);
        crate::watcher::suppress_path(&dest);
        match fs::rename(&part, &dest) {
            Ok(()) => return Ok((dest, len, hash, header)),
            Err(e)
                if attempt < 7
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
                    ) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(2 * u64::from(attempt + 1)));
                continue;
            }
            Err(e) => {
                let _ = fs::remove_file(&part);
                return Err(MiaoError::IoPermission(format!("复制文件到目标文件夹失败: {e}")));
            }
        }
    }
    let _ = fs::remove_file(&part);
    Err(MiaoError::IoPermission("复制文件到目标文件夹失败：目标重命名并发冲突".into()))
}

/// 将文件移动到目标目录（优先 rename，跨卷回退 copy + remove）。
pub fn move_file_to_dir(src: &Path, target_dir: &Path, preferred_name: &str) -> MiaoResult<PathBuf> {
    crate::watcher::suppress_path(target_dir);
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    if same_parent_dir(src, target_dir) {
        return Ok(src.to_path_buf());
    }
    let dest = unique_dest_path(target_dir, preferred_name);
    crate::watcher::suppress_path(src);
    crate::watcher::suppress_path(&dest);
    if fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    fs::copy(src, &dest).map_err(|e| MiaoError::IoPermission(format!("迁移文件失败: {e}")))?;
    if let Err(e) = fs::remove_file(src) {
        if e.kind() != std::io::ErrorKind::NotFound {
            let _ = fs::remove_file(&dest);
            return Err(MiaoError::IoPermission(format!(
                "跨卷迁移后移除源文件 {} 失败（已回滚目标副本）: {e}",
                src.display()
            )));
        }
    }
    Ok(dest)
}

/// 计算 `target` 相对于 `root` 的正斜杠相对路径。
pub fn rel_path_from_root(root: &Path, target: &Path) -> String {
    if let Ok(rel) = target.strip_prefix(root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    let target_str = target.to_string_lossy().replace('\\', "/");
    let prefix = format!("{}/", normalize_path_key(root));
    if normalize_path_key(target).starts_with(&prefix) {
        return target_str[prefix.len()..].to_string();
    }
    target_str
}

/// 在索引素材库新建文件夹后同步创建对应的真实磁盘目录。
pub fn sync_folder_create_disk(conn: &Connection, db_path: &Path, folder_id: &str) -> MiaoResult<()> {
    if let Some(root) = primary_indexed_root(conn, db_path)? {
        let dir = folder_disk_dir(conn, Path::new(&root.root_path), Some(folder_id))?;
        crate::watcher::suppress_path(&dir);
        let _ = fs::create_dir_all(&dir);
    }
    Ok(())
}

/// 在索引/NAS 素材库中解析指定文件夹对应的真实磁盘目录（供撤销新建目录时在数据库删除后安全清理空目录）。
pub fn resolve_indexed_folder_disk_dir(
    conn: &Connection,
    db_path: &Path,
    folder_id: &str,
) -> MiaoResult<Option<PathBuf>> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(None);
    };
    let root_path = Path::new(&root.root_path);
    let dir = folder_disk_dir(conn, root_path, Some(folder_id))?;
    if normalize_path_key(&dir) == normalize_path_key(root_path) {
        return Ok(None);
    }
    Ok(Some(dir))
}

/// 按路径片段大小写不敏感匹配并替换前缀（UTF-8 安全，兼容 Windows 大小写不敏感路径）。
fn replace_rel_dir_prefix_ci(rel_path: &str, old_dir: &str, new_dir: &str) -> Option<String> {
    let norm = rel_path.replace('\\', "/");
    let old_segs: Vec<&str> = old_dir.split('/').filter(|s| !s.is_empty()).collect();
    if old_segs.is_empty() {
        return None;
    }
    let rel_segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    if rel_segs.len() <= old_segs.len() {
        return None;
    }
    let matches = old_segs
        .iter()
        .zip(rel_segs.iter())
        .all(|(a, b)| a.to_lowercase() == b.to_lowercase());
    if !matches {
        return None;
    }
    let rest = rel_segs[old_segs.len()..].join("/");
    let clean_new = new_dir.trim_matches('/');
    if clean_new.is_empty() {
        Some(rest)
    } else {
        Some(format!("{clean_new}/{rest}"))
    }
}

/// 批量改写指定根下受目录迁移影响的 `assets.rel_path` 与 `indexed_ignored_paths.rel_key`。
fn rewrite_subtree_rel_paths_in_tx(
    tx: &Connection,
    root_id: &str,
    old_rel_dir: &str,
    new_rel_dir: &str,
    ts: i64,
) -> MiaoResult<usize> {
    let to_update: Vec<(String, String)> = tx
        .prepare_cached("SELECT id, rel_path FROM assets WHERE root_id = ?1")?
        .query_map([root_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .flatten()
        .filter_map(|(aid, rel)| {
            replace_rel_dir_prefix_ci(&rel, old_rel_dir, new_rel_dir).map(|u| (aid, u))
        })
        .collect();
    if !to_update.is_empty() {
        let mut upd = tx.prepare_cached(
            "UPDATE assets SET rel_path = ?2, updated_at = ?3 WHERE id = ?1",
        )?;
        for (aid, updated) in &to_update {
            upd.execute(params![aid, updated, ts])?;
        }
    }
    if has_ignored_paths_table(tx) {
        let ignored_updates: Vec<(String, String)> = tx
            .prepare_cached("SELECT rel_key FROM indexed_ignored_paths WHERE root_id = ?1")?
            .query_map([root_id], |r| r.get::<_, String>(0))?
            .flatten()
            .filter_map(|old_key| {
                replace_rel_dir_prefix_ci(&old_key, old_rel_dir, new_rel_dir).map(|new_rel| {
                    (old_key, crate::sync::disk_scan::normalize_rel_key(&new_rel))
                })
            })
            .collect();
        if !ignored_updates.is_empty() {
            let mut del = tx.prepare_cached(
                "DELETE FROM indexed_ignored_paths WHERE root_id = ?1 AND rel_key = ?2",
            )?;
            let mut ins = tx.prepare_cached(
                "INSERT OR REPLACE INTO indexed_ignored_paths (root_id, rel_key, ignored_at)
                 VALUES (?1, ?2, ?3)",
            )?;
            for (old_k, new_k) in ignored_updates {
                del.execute(params![root_id, old_k])?;
                ins.execute(params![root_id, new_k, ts])?;
            }
        }
    }
    Ok(to_update.len())
}

fn rename_disk_dir_checked(root_path: &Path, old_rel_dir: &str, new_rel_dir: &str) -> MiaoResult<bool> {
    if old_rel_dir.is_empty() || new_rel_dir.is_empty() || old_rel_dir == new_rel_dir {
        return Ok(false);
    }
    let (old_disk, new_disk) = (root_path.join(old_rel_dir), root_path.join(new_rel_dir));
    if !old_disk.exists() {
        return Ok(false);
    }
    let case_only = old_rel_dir.eq_ignore_ascii_case(new_rel_dir);
    if !case_only && new_disk.exists() {
        return Err(MiaoError::IoPermission(format!(
            "目标位置已存在同名磁盘目录「{}」，请先重命名或清理冲突目录",
            new_disk.display()
        )));
    }
    if let Some(parent) = new_disk.parent() {
        crate::watcher::suppress_path(parent);
        fs::create_dir_all(parent)
            .map_err(|e| MiaoError::IoPermission(format!("创建目标上级目录失败: {e}")))?;
    }
    crate::watcher::suppress_tree(&old_disk);
    crate::watcher::suppress_tree(&new_disk);

    if case_only {
        let tmp = root_path.join(format!("{old_rel_dir}.__case_{}", super::ids::new_id()));
        crate::watcher::suppress_tree(&tmp);
        fs::rename(&old_disk, &tmp).map_err(|e| {
            MiaoError::IoPermission(format!("磁盘目录重命名失败（可能被其他程序占用）: {e}"))
        })?;
        if let Err(e) = fs::rename(&tmp, &new_disk) {
            let _ = fs::rename(&tmp, &old_disk);
            return Err(MiaoError::IoPermission(format!(
                "磁盘目录重命名失败（可能被其他程序占用）: {e}"
            )));
        }
    } else {
        fs::rename(&old_disk, &new_disk).map_err(|e| {
            MiaoError::IoPermission(format!("磁盘目录重命名/移动失败（可能被其他程序占用）: {e}"))
        })?;
    }
    Ok(true)
}

/// 在索引素材库重命名文件夹后尝试同步重命名真实磁盘目录并更新其下素材 `rel_path`（兼容既有调用点）。
pub fn sync_folder_rename_disk(
    conn: &Connection,
    db_path: &Path,
    folder_id: &str,
    old_rel_dir: &str,
) -> MiaoResult<()> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(());
    };
    let new_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    if !rename_disk_dir_checked(Path::new(&root.root_path), old_rel_dir, &new_rel_dir)? {
        return Ok(());
    }
    let ts = now_ms();
    with_savepoint(conn, "sp_indexed_rename_assets", || {
        rewrite_subtree_rel_paths_in_tx(conn, &root.id, old_rel_dir, &new_rel_dir, ts)?;
        Ok(())
    })
}

/// 强一致文件夹重命名：索引库模式下磁盘先改名（失败直接报错不改库），DB 事务失败自动回滚磁盘。
pub fn rename_folder_synced(
    conn: &mut Connection,
    db_path: &Path,
    folder_id: &str,
    new_name: &str,
) -> MiaoResult<()> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err(MiaoError::InvalidArgs("文件夹名称不得为空".into()));
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err(MiaoError::InvalidArgs("文件夹名称不得包含路径分隔符".into()));
    }
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return folders::rename(conn, folder_id, trimmed);
    };
    let folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
    let old_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    let parent_rel = folder_rel_dir(conn, folder.parent_id.as_deref())?;
    let new_seg = sanitize_name_component(trimmed, &folder.id);
    let new_rel_dir = if parent_rel.is_empty() {
        new_seg
    } else {
        format!("{parent_rel}/{new_seg}")
    };

    let root_path = PathBuf::from(&root.root_path);
    let disk_moved = rename_disk_dir_checked(&root_path, &old_rel_dir, &new_rel_dir)?;
    let ts = now_ms();
    run_tx_or_compensate(
        conn,
        |tx| {
            folders::rename(tx, folder_id, trimmed)?;
            if disk_moved {
                rewrite_subtree_rel_paths_in_tx(tx, &root.id, &old_rel_dir, &new_rel_dir, ts)?;
            }
            Ok(())
        },
        || {
            if disk_moved {
                let _ = rename_disk_dir_checked(&root_path, &new_rel_dir, &old_rel_dir);
            }
        },
    )
}

/// 强一致文件夹移动：索引库模式下同步移动磁盘目录并更新子树资产 `rel_path`（失败回滚）。
pub fn move_folder_synced(
    conn: &mut Connection,
    db_path: &Path,
    folder_id: &str,
    new_parent_id: Option<&str>,
) -> MiaoResult<()> {
    let clean_parent = new_parent_id.map(str::trim).filter(|s| !s.is_empty());
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return folders::move_to(conn, folder_id, clean_parent);
    };
    let folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
    if clean_parent == Some(folder_id) {
        return Err(MiaoError::InvalidArgs("不能把文件夹移动到自身".into()));
    }
    if let Some(pid) = clean_parent {
        let parent = folders::get(conn, pid)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("目标父文件夹 {pid} 不存在")))?;
        if parent.path.starts_with(&folder.path) {
            return Err(MiaoError::InvalidArgs("不能把文件夹移动到自己的子孙目录中".into()));
        }
    }
    if folder.parent_id.as_deref() == clean_parent {
        return Ok(());
    }

    let old_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    let new_parent_rel = folder_rel_dir(conn, clean_parent)?;
    let self_seg = sanitize_name_component(&folder.name, &folder.id);
    let new_rel_dir = if new_parent_rel.is_empty() {
        self_seg
    } else {
        format!("{new_parent_rel}/{self_seg}")
    };

    let root_path = PathBuf::from(&root.root_path);
    let disk_moved = rename_disk_dir_checked(&root_path, &old_rel_dir, &new_rel_dir)?;
    let ts = now_ms();
    run_tx_or_compensate(
        conn,
        |tx| {
            folders::move_to_in_tx(tx, folder_id, clean_parent)?;
            if disk_moved {
                rewrite_subtree_rel_paths_in_tx(tx, &root.id, &old_rel_dir, &new_rel_dir, ts)?;
            }
            Ok(())
        },
        || {
            if disk_moved {
                let _ = rename_disk_dir_checked(&root_path, &new_rel_dir, &old_rel_dir);
            }
        },
    )
}

fn dir_entry_count(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().count())
        .unwrap_or(0)
}

fn remove_dir_if_empty_suppressed(dir: &Path) -> bool {
    if !dir.is_dir() {
        return true;
    }
    if dir_entry_count(dir) != 0 {
        return false;
    }
    crate::watcher::suppress_path(dir);
    fs::remove_dir(dir).is_ok()
}

fn is_sqlite_like_case_safe(s: &str) -> bool {
    s.chars().all(|c| !c.is_alphabetic() || c.is_ascii())
}

/// 索引库强一致解散文件夹：子目录与物理驻留的受管素材上移至父目录，仅当原目录彻底为空时删除（保留非受管私有文件）。
pub fn dissolve_folder_synced(
    conn: &mut Connection,
    db_path: &Path,
    folder_id: &str,
) -> MiaoResult<folders::DissolveFolderResult> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return folders::dissolve(conn, folder_id);
    };
    let folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
    let root_path = PathBuf::from(&root.root_path);
    let old_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    let parent_rel_dir = folder_rel_dir(conn, folder.parent_id.as_deref())?;
    let old_disk = folder_disk_dir(conn, &root_path, Some(folder_id))?;
    let parent_disk = folder_disk_dir(conn, &root_path, folder.parent_id.as_deref())?;

    // 1) 预检直接子目录上移冲突，确保不覆写父级既有同名目录
    let children = folders::list_children(conn, Some(folder_id))?;
    let mut child_dir_moves: Vec<(String, String, PathBuf, PathBuf)> = Vec::new();
    for child in &children {
        let child_seg = sanitize_name_component(&child.name, &child.id);
        let child_old_rel = if old_rel_dir.is_empty() {
            child_seg.clone()
        } else {
            format!("{old_rel_dir}/{child_seg}")
        };
        let child_new_rel = if parent_rel_dir.is_empty() {
            child_seg
        } else {
            format!("{parent_rel_dir}/{child_seg}")
        };
        let src = root_path.join(&child_old_rel);
        let dst = root_path.join(&child_new_rel);
        if src.exists() && normalize_path_key(&src) != normalize_path_key(&dst) {
            if dst.exists() && dir_entry_count(&dst) > 0 {
                return Err(MiaoError::IoPermission(format!(
                    "上级目录已存在非空同名目录「{}」，请先重命名后再解散",
                    child.name
                )));
            }
            child_dir_moves.push((child_old_rel, child_new_rel, src, dst));
        }
    }

    // 2) 查找物理文件直接位于待解散目录中的受管素材（先 SQL 前缀预筛 + 纯路径字符串比对，仅对命中候选执行 stat）
    let mut resident_assets: Vec<(String, String, PathBuf)> = Vec::new();
    {
        let mut collect_rows = |rows: Vec<(String, String, String)>| {
            for (aid, fname, rel) in rows {
                let abs = join_root_rel_path(&root.root_path, &rel);
                if same_parent_dir(&abs, &old_disk) && abs.is_file() {
                    resident_assets.push((aid, fname, abs));
                }
            }
        };
        if !old_rel_dir.is_empty() && is_sqlite_like_case_safe(&old_rel_dir) {
            let like_pat = format!("{}/%", super::util::escape_like(&old_rel_dir));
            let mut stmt = conn.prepare(
                "SELECT id, file_name, rel_path FROM assets
                 WHERE root_id = ?1 AND is_offline = 0 AND rel_path LIKE ?2 ESCAPE '\\'",
            )?;
            let mut batch = Vec::new();
            for row in stmt.query_map(params![&root.id, &like_pat], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })? {
                batch.push(row?);
            }
            collect_rows(batch);
        } else if old_rel_dir.is_empty() {
            let mut stmt = conn.prepare(
                "SELECT id, file_name, rel_path FROM assets
                 WHERE root_id = ?1 AND is_offline = 0 AND INSTR(rel_path, '/') = 0",
            )?;
            let mut batch = Vec::new();
            for row in stmt.query_map([&root.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })? {
                batch.push(row?);
            }
            collect_rows(batch);
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, file_name, rel_path FROM assets WHERE root_id = ?1 AND is_offline = 0",
            )?;
            let mut batch = Vec::new();
            for row in stmt.query_map([&root.id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
            })? {
                batch.push(row?);
            }
            collect_rows(batch);
        }
    }

    // 3) 先执行子目录上移与受管文件上移（任一步失败立即回滚已移动项）
    let mut moved_dirs_done: Vec<(String, String, PathBuf, PathBuf)> = Vec::new();
    for (old_r, new_r, src, dst) in child_dir_moves {
        if dst.exists() && dir_entry_count(&dst) == 0 {
            let _ = remove_dir_if_empty_suppressed(&dst);
        }
        crate::watcher::suppress_tree(&src);
        crate::watcher::suppress_tree(&dst);
        if let Err(e) = fs::rename(&src, &dst) {
            for (_, _, s, d) in moved_dirs_done.into_iter().rev() {
                let _ = fs::rename(&d, &s);
            }
            return Err(MiaoError::IoPermission(format!(
                "上移子目录 {} 失败: {e}",
                src.display()
            )));
        }
        moved_dirs_done.push((old_r, new_r, src, dst));
    }

    struct MovedFile {
        aid: String,
        old_abs: PathBuf,
        new_abs: PathBuf,
        new_rel: String,
        new_name: String,
    }
    let mut moved_files_done: Vec<MovedFile> = Vec::new();
    for (aid, fname, old_abs) in resident_assets {
        match move_file_to_dir(&old_abs, &parent_disk, &fname) {
            Ok(new_abs) => {
                let new_rel = rel_path_from_root(&root_path, &new_abs);
                let new_name = file_name_or(&new_abs, &fname);
                moved_files_done.push(MovedFile { aid, old_abs, new_abs, new_rel, new_name });
            }
            Err(e) => {
                for mf in moved_files_done.into_iter().rev() {
                    if mf.new_abs != mf.old_abs && mf.new_abs.exists() && !mf.old_abs.exists() {
                        let _ = fs::rename(&mf.new_abs, &mf.old_abs);
                    }
                }
                for (_, _, s, d) in moved_dirs_done.into_iter().rev() {
                    let _ = fs::rename(&d, &s);
                }
                return Err(e);
            }
        }
    }

    // 4) 单事务提交 DB 解散 + 路径改写，失败则回滚全部磁盘操作
    let ts = now_ms();
    let mut out_opt: Option<folders::DissolveFolderResult> = None;
    run_tx_or_compensate(
        conn,
        |tx| {
            let res = folders::dissolve_in_tx(tx, folder_id)?;
            for (old_r, new_r, _, _) in &moved_dirs_done {
                rewrite_subtree_rel_paths_in_tx(tx, &root.id, old_r, new_r, ts)?;
            }
            if !moved_files_done.is_empty() {
                let mut upd = tx.prepare_cached(
                    "UPDATE assets SET rel_path = ?2, file_name = ?3, updated_at = ?4 WHERE id = ?1",
                )?;
                let mut changed_ids = Vec::with_capacity(moved_files_done.len());
                for mf in &moved_files_done {
                    upd.execute(params![mf.aid, mf.new_rel, mf.new_name, ts])?;
                    changed_ids.push(mf.aid.clone());
                }
                fts::refresh_for_assets(tx, &changed_ids)?;
            }
            out_opt = Some(res);
            Ok(())
        },
        || {
            for mf in moved_files_done.iter().rev() {
                if mf.new_abs != mf.old_abs && mf.new_abs.exists() && !mf.old_abs.exists() {
                    let _ = fs::rename(&mf.new_abs, &mf.old_abs);
                }
            }
            for (_, _, s, d) in moved_dirs_done.iter().rev() {
                let _ = fs::rename(d, s);
            }
        },
    )?;

    let mut res = out_opt.expect("dissolve result set");
    // 5) 仅当原磁盘目录彻底为空时删除，绝不破坏用户残留的非受管私有文件
    if old_disk.is_dir()
        && normalize_path_key(&old_disk) != normalize_path_key(&root_path)
        && !remove_dir_if_empty_suppressed(&old_disk)
    {
        res.preserved_unmanaged_files = dir_entry_count(&old_disk);
    }
    Ok(res)
}

/// 索引库感知的「删除文件夹（删除素材）」预检：额外统计物理驻留在此目录树但被其他文件夹引用的共享素材。
pub fn plan_folder_delete_synced(
    conn: &Connection,
    db_path: &Path,
    folder_id: &str,
) -> MiaoResult<folders::FolderDeleteAssetsPlan> {
    let mut plan = folders::plan_delete_with_assets(conn, folder_id)?;
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(plan);
    };
    let folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
    let (lower, upper) = folders::path_range(&folder.path);
    let top_disk = folder_disk_dir(conn, Path::new(&root.root_path), Some(folder_id))?;
    let top_key = normalize_path_key(&top_disk);
    let top_prefix = format!("{top_key}/");

    let shared_rows: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT DISTINCT a.id, r.root_path, a.rel_path
             FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             JOIN assets a ON a.id = af.asset_id
             JOIN library_roots r ON r.id = a.root_id
             WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0 AND a.is_offline = 0
               AND EXISTS (
                   SELECT 1 FROM asset_folders af2
                   JOIN folders f2 ON f2.id = af2.folder_id
                   WHERE af2.asset_id = af.asset_id
                     AND NOT (f2.path >= ?1 AND f2.path < ?2)
               )",
        )?
        .query_map(params![lower, upper], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    for (aid, rp, rel) in shared_rows {
        let abs = join_root_rel_path(&rp, &rel);
        let key = normalize_path_key(&abs);
        if !key.starts_with(&top_prefix) {
            continue;
        }
        plan.shared_relocate_count += 1;
        if plan.default_relocate_target.is_empty() {
            if let Ok(target_name) = conn.query_row(
                "SELECT f2.name FROM asset_folders af2
                 JOIN folders f2 ON f2.id = af2.folder_id
                 WHERE af2.asset_id = ?1 AND NOT (f2.path >= ?2 AND f2.path < ?3)
                 ORDER BY af2.added_at ASC LIMIT 1",
                params![aid, lower, upper],
                |r| r.get::<_, String>(0),
            ) {
                plan.default_relocate_target = target_name;
            }
        }
    }
    Ok(plan)
}

/// 索引库感知的「删除文件夹（删除素材）」执行：
/// 1. 先将物理驻留在本目录树内但被其他文件夹引用的共享素材迁移至其外部引用文件夹；
/// 2. 执行独占素材与文件夹删库（NAS 独占原图原子移入 `.miaopic-sync/.trash/`）；
/// 3. 自底向上安全删除空磁盘目录（绝不误删非受管私有文件），并将仍待清理的空目录返回给 Qt 在 `moveToTrash` 后补删。
pub fn delete_folder_with_assets_synced(
    conn: &mut Connection,
    db_path: &Path,
    folder_id: &str,
) -> MiaoResult<folders::DeleteFolderWithAssetsResult> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return folders::delete_with_exclusive_assets(conn, folder_id);
    };
    let folder = folders::get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;
    let root_path = PathBuf::from(&root.root_path);
    let (lower, upper) = folders::path_range(&folder.path);

    // 收集子树所有磁盘目录（按路径深度降序，便于自底向上清理空目录）
    let mut subtree_dirs: Vec<PathBuf> = folders::descendants(conn, folder_id)?
        .into_iter()
        .filter_map(|f| folder_disk_dir(conn, &root_path, Some(&f.id)).ok())
        .collect();
    subtree_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));

    let top_rel_dir = folder_rel_dir(conn, Some(folder_id))?;
    let top_disk = folder_disk_dir(conn, &root_path, Some(folder_id))?;
    let top_key = normalize_path_key(&top_disk);
    let top_prefix = format!("{top_key}/");

    // 1) 找出物理驻留在待删子树内、且同时被外部文件夹引用的共享素材，先行物理迁移
    //    先做 SQL 前缀预筛 + 纯内存路径前缀比对，仅对命中的共享候选调用 abs.is_file()
    let mut shared_candidates: Vec<(String, String, PathBuf, String)> = Vec::new();
    {
        let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Option<(String, String, PathBuf, String)>> {
            let ext_fid: Option<String> = r.get(4)?;
            let (rp, rel): (String, String) = (r.get(2)?, r.get(3)?);
            Ok(ext_fid.map(|fid| {
                (
                    r.get::<_, String>(0).unwrap_or_default(),
                    r.get::<_, String>(1).unwrap_or_default(),
                    join_root_rel_path(&rp, &rel),
                    fid,
                )
            }))
        };
        if !top_rel_dir.is_empty() && is_sqlite_like_case_safe(&top_rel_dir) {
            let like_pat = format!("{}/%", super::util::escape_like(&top_rel_dir));
            let mut stmt = conn.prepare(
                "SELECT DISTINCT a.id, a.file_name, r.root_path, a.rel_path,
                        (SELECT f2.id FROM asset_folders af2
                         JOIN folders f2 ON f2.id = af2.folder_id
                         WHERE af2.asset_id = a.id AND NOT (f2.path >= ?1 AND f2.path < ?2)
                         ORDER BY af2.added_at ASC LIMIT 1) AS ext_fid
                 FROM asset_folders af
                 JOIN folders f ON f.id = af.folder_id
                 JOIN assets a ON a.id = af.asset_id
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0 AND a.is_offline = 0
                   AND (a.root_id != ?3 OR a.rel_path LIKE ?4 ESCAPE '\\')",
            )?;
            for row in stmt.query_map(params![lower, upper, &root.id, &like_pat], map_row)? {
                if let Some((aid, fname, abs, fid)) = row? {
                    if normalize_path_key(&abs).starts_with(&top_prefix) && abs.is_file() {
                        shared_candidates.push((aid, fname, abs, fid));
                    }
                }
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT a.id, a.file_name, r.root_path, a.rel_path,
                        (SELECT f2.id FROM asset_folders af2
                         JOIN folders f2 ON f2.id = af2.folder_id
                         WHERE af2.asset_id = a.id AND NOT (f2.path >= ?1 AND f2.path < ?2)
                         ORDER BY af2.added_at ASC LIMIT 1) AS ext_fid
                 FROM asset_folders af
                 JOIN folders f ON f.id = af.folder_id
                 JOIN assets a ON a.id = af.asset_id
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0 AND a.is_offline = 0",
            )?;
            for row in stmt.query_map(params![lower, upper], map_row)? {
                if let Some((aid, fname, abs, fid)) = row? {
                    if normalize_path_key(&abs).starts_with(&top_prefix) && abs.is_file() {
                        shared_candidates.push((aid, fname, abs, fid));
                    }
                }
            }
        }
    }

    struct RelocatedShared {
        aid: String,
        old_abs: PathBuf,
        new_abs: PathBuf,
        new_rel: String,
        new_name: String,
    }
    let mut relocated: Vec<RelocatedShared> = Vec::new();
    for (aid, fname, old_abs, dest_fid) in shared_candidates {
        let dest_dir = folder_disk_dir(conn, &root_path, Some(&dest_fid))?;
        match move_file_to_dir(&old_abs, &dest_dir, &fname) {
            Ok(new_abs) => {
                let new_rel = rel_path_from_root(&root_path, &new_abs);
                let new_name = file_name_or(&new_abs, &fname);
                relocated.push(RelocatedShared { aid, old_abs, new_abs, new_rel, new_name });
            }
            Err(e) => {
                for r in relocated.into_iter().rev() {
                    if r.new_abs != r.old_abs && r.new_abs.exists() && !r.old_abs.exists() {
                        let _ = fs::rename(&r.new_abs, &r.old_abs);
                    }
                }
                return Err(e);
            }
        }
    }
    if !relocated.is_empty() {
        let ts = now_ms();
        run_tx_or_compensate(
            conn,
            |tx| {
                let mut upd = tx.prepare_cached(
                    "UPDATE assets SET rel_path = ?2, file_name = ?3, updated_at = ?4 WHERE id = ?1",
                )?;
                let mut ids = Vec::with_capacity(relocated.len());
                for r in &relocated {
                    upd.execute(params![r.aid, r.new_rel, r.new_name, ts])?;
                    ids.push(r.aid.clone());
                }
                fts::refresh_for_assets(tx, &ids)
            },
            || {
                for r in relocated.iter().rev() {
                    if r.new_abs != r.old_abs && r.new_abs.exists() && !r.old_abs.exists() {
                        let _ = fs::rename(&r.new_abs, &r.old_abs);
                    }
                }
            },
        )?;
    }

    // 2) 长时抑制待删子树，覆盖后续 Qt `QFile::moveToTrash` 与空目录清理，避免回声事件
    crate::watcher::suppress_tree_for(&top_disk, std::time::Duration::from_secs(5));

    let mut out = folders::delete_with_exclusive_assets(conn, folder_id)?;
    out.relocated_shared_assets = relocated.len();

    // 3) 自底向上清理已空目录；若 Qt 仍需对本地独占文件执行 moveToTrash，则把目录列表交由 Qt 清理完原图后补删
    let mut remaining_dirs = Vec::new();
    for dir in subtree_dirs {
        if normalize_path_key(&dir) == normalize_path_key(&root_path) {
            continue;
        }
        if dir.is_dir() && !remove_dir_if_empty_suppressed(&dir) {
            remaining_dirs.push(dir.to_string_lossy().replace('\\', "/"));
        }
    }
    if out.deleted_exclusive_paths.is_empty() && top_disk.is_dir() {
        out.preserved_unmanaged_files = dir_entry_count(&top_disk);
    }
    out.cleanup_dirs = remaining_dirs;
    Ok(out)
}

/// 一次性将全库文件夹树解析为 `folder_id -> 规范化真实磁盘目录键` 缓存表，消除 `plan_indexed_*` 内递归 N+1 SQL。
fn build_folder_dir_key_map(conn: &Connection, root_path: &Path) -> MiaoResult<HashMap<String, String>> {
    let raw: HashMap<String, (Option<String>, String)> = conn
        .prepare_cached("SELECT id, parent_id, name FROM folders")?
        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?
        .collect::<Result<_, _>>()?;
    let mut keys = HashMap::with_capacity(raw.len());
    for fid in raw.keys() {
        let mut chain = Vec::new();
        let mut cur = Some(fid.as_str());
        for _ in 0..64 {
            let Some((id, (pid, name))) = cur.and_then(|id| raw.get(id).map(|v| (id, v))) else {
                break;
            };
            chain.push(sanitize_name_component(name, id));
            cur = pid.as_deref();
        }
        let mut dir = root_path.to_path_buf();
        dir.extend(chain.into_iter().rev());
        keys.insert(fid.clone(), normalize_path_key(&dir));
    }
    Ok(keys)
}

/// 批量加载一组素材的定位信息及归属文件夹（分块 `IN`，把 2*N 次 N+1 查询压缩为常数次往返）。
fn batch_load_asset_locations_and_folders(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<HashMap<String, AssetLoc>> {
    let mut out = HashMap::with_capacity(asset_ids.len());
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();

        let mut astmt = conn.prepare(&format!(
            "SELECT a.id, a.file_name, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id IN ({ph})"
        ))?;
        for row in astmt.query_map(binds.as_slice(), |r| {
            let (rp, rel): (String, String) = (r.get(2)?, r.get(3)?);
            Ok((
                r.get::<_, String>(0)?,
                AssetLoc {
                    file_name: r.get(1)?,
                    abs_path: join_root_rel_path(&rp, &rel),
                    folders: Vec::new(),
                },
            ))
        })? {
            let (aid, loc) = row?;
            out.insert(aid, loc);
        }

        let mut fstmt = conn.prepare(&format!(
            "SELECT af.asset_id, f.id, f.name
             FROM asset_folders af JOIN folders f ON f.id = af.folder_id
             WHERE af.asset_id IN ({ph}) ORDER BY af.asset_id ASC, af.added_at ASC"
        ))?;
        for row in fstmt.query_map(binds.as_slice(), |r| {
            Ok((r.get::<_, String>(0)?, CandidateFolder { id: r.get(1)?, name: r.get(2)? }))
        })? {
            let (aid, cf) = row?;
            if let Some(loc) = out.get_mut(&aid) {
                loc.folders.push(cf);
            }
        }
    }
    Ok(out)
}

fn physical_folder<'a>(
    abs_path: &Path,
    assigned: &'a [CandidateFolder],
    folder_dir_keys: &HashMap<String, String>,
) -> Option<&'a CandidateFolder> {
    let parent_key = normalize_path_key(abs_path.parent()?);
    assigned
        .iter()
        .find(|f| folder_dir_keys.get(&f.id).is_some_and(|k| k == &parent_key))
}

/// 预检索引素材库「添加到文件夹」是否需要询问（覆盖从「未分类」或单/多文件夹归入的 3 选 1 策略）。
pub fn plan_indexed_assign(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<IndexedAssignPlan> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedAssignPlan::default());
    };
    let mut plan = IndexedAssignPlan {
        is_indexed_library: true,
        can_move: target_folder_ids.len() == 1,
        ..Default::default()
    };
    if asset_ids.is_empty() || target_folder_ids.is_empty() {
        return Ok(plan);
    }

    let root_path = Path::new(&root.root_path);
    let target_set: HashSet<&str> = target_folder_ids.iter().map(String::as_str).collect();
    let mut single_target_dir_key: Option<String> = None;
    for fid in target_folder_ids {
        if let Some(f) = folders::get(conn, fid)? {
            plan.target_folder_names.push(f.name);
        }
    }
    if target_folder_ids.len() == 1 {
        if let Ok(dir) = folder_disk_dir(conn, root_path, Some(&target_folder_ids[0])) {
            single_target_dir_key = Some(normalize_path_key(&dir));
        }
    }

    let loaded = batch_load_asset_locations_and_folders(conn, asset_ids)?;
    for aid in asset_ids {
        let Some(loc) = loaded.get(aid) else { continue };
        let has_new_target =
            target_folder_ids.iter().any(|tf| !loc.folders.iter().any(|f| &f.id == tf));
        if !has_new_target {
            continue;
        }
        let already_in_target_dir = single_target_dir_key.as_deref().is_some_and(|tk| {
            loc.abs_path
                .parent()
                .is_some_and(|p| normalize_path_key(p) == tk)
        });
        if already_in_target_dir && target_folder_ids.len() == 1 {
            continue;
        }
        let has_other = loc.folders.iter().any(|f| !target_set.contains(f.id.as_str()));
        let is_uncategorized = loc.folders.is_empty();
        if has_other || target_folder_ids.len() > 1 || is_uncategorized {
            plan.conflict_count += 1;
            if is_uncategorized {
                plan.uncategorized_count += 1;
            } else {
                plan.multi_folder_count += 1;
            }
            if plan.sample_file_name.is_empty() {
                plan.sample_file_name = loc.file_name.clone();
            }
        }
    }
    plan.needs_confirm = plan.conflict_count > 0;
    Ok(plan)
}

/// 在索引素材库中实现「每个文件夹都保存一份」：将图片复制到各目标实际磁盘文件夹并生成独立素材记录。
pub fn copy_assets_to_folders(
    conn: &mut Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<usize> {
    let root = require_indexed_root(conn, db_path)?;
    let root_path = Path::new(&root.root_path);
    let now = now_ms();
    let mut created = 0usize;

    for aid in asset_ids {
        let Some((file_name, src_abs)) = conn
            .prepare_cached(
                "SELECT a.file_name, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id = ?1 AND a.is_trashed = 0",
            )?
            .query_row([aid], |r| {
                let (rp, rel): (String, String) = (r.get(1)?, r.get(2)?);
                Ok((r.get::<_, String>(0)?, join_root_rel_path(&rp, &rel)))
            })
            .optional()?
        else {
            continue;
        };
        if !src_abs.is_file() {
            continue;
        }

        for fid in target_folder_ids {
            let target_dir = folder_disk_dir(conn, root_path, Some(fid))?;
            if same_parent_dir(&src_abs, &target_dir) {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![aid, fid, now],
                );
                continue;
            }

            let dest_path = copy_file_to_dir(&src_abs, &target_dir, &file_name)?;
            let dest_rel = rel_path_from_root(root_path, &dest_path);
            let dest_name = file_name_or(&dest_path, &file_name);
            let new_id = super::ids::new_id();

            run_tx_or_compensate(
                conn,
                |tx| {
                    // 直接在 SQL 侧克隆原素材元数据、色卡与标签，省去 17 字段手工搬运与中间 Vec
                    tx.execute(
                        "INSERT INTO assets
                         (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
                          natural_width, natural_height, aspect_ratio,
                          color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                          is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                         SELECT ?1, ?2, ?3, ?4, ext, file_size, file_hash, phash,
                                natural_width, natural_height, aspect_ratio,
                                color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                                0, 0, mtime_ms, ?5, ?5, ''
                         FROM assets WHERE id = ?6",
                        params![new_id, root.id, dest_rel, dest_name, now, aid],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                        params![new_id, fid, now],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                         SELECT ?1, rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?2",
                        params![new_id, aid],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                         SELECT ?1, tag_id, ?2 FROM asset_tags WHERE asset_id = ?3",
                        params![new_id, now, aid],
                    )?;
                    fts::refresh_for_assets(tx, std::slice::from_ref(&new_id))
                },
                || {
                    let _ = fs::remove_file(&dest_path);
                },
            )?;
            created += 1;
        }
    }
    if created > 0 {
        crate::color::index::invalidate_conn(conn);
    }
    Ok(created)
}

/// 连接池版本：短 RO 读取源路径与目标目录 → 锁外执行全部磁盘复制 → 单次短 RW 事务批量落库（失败自动清理新副本）。
pub fn copy_assets_to_folders_pooled(
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<usize> {
    if asset_ids.is_empty() || target_folder_ids.is_empty() {
        return Ok(0);
    }

    let (root, target_dirs, sources) = super::pool::with_ro(db_path, |db| {
        let conn = db.conn();
        let root = require_indexed_root(conn, db_path)?;
        let root_path = Path::new(&root.root_path);
        let mut dirs = Vec::with_capacity(target_folder_ids.len());
        for fid in target_folder_ids {
            dirs.push((fid.clone(), folder_disk_dir(conn, root_path, Some(fid))?));
        }

        let mut src_map: HashMap<String, (String, PathBuf)> = HashMap::with_capacity(asset_ids.len());
        for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(1, chunk.len());
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            let mut stmt = conn.prepare(&format!(
                "SELECT a.id, a.file_name, r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.is_trashed = 0 AND a.id IN ({ph})"
            ))?;
            for row in stmt.query_map(binds.as_slice(), |r| {
                let (rp, rel): (String, String) = (r.get(2)?, r.get(3)?);
                Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, join_root_rel_path(&rp, &rel))))
            })? {
                let (aid, val) = row?;
                src_map.insert(aid, val);
            }
        }
        let ordered: Vec<(String, String, PathBuf)> = asset_ids
            .iter()
            .filter_map(|aid| src_map.remove(aid).map(|(name, abs)| (aid.clone(), name, abs)))
            .collect();
        Ok((root, dirs, ordered))
    })?;

    struct CopiedAsset {
        src_id: String,
        folder_id: String,
        new_id: String,
        dest_path: PathBuf,
        dest_rel: String,
        dest_name: String,
    }

    let root_path = Path::new(&root.root_path);
    let mut same_dir_links: Vec<(String, String)> = Vec::new();
    let mut copied: Vec<CopiedAsset> = Vec::new();

    for (aid, file_name, src_abs) in sources {
        if !src_abs.is_file() {
            continue;
        }
        for (fid, target_dir) in &target_dirs {
            if same_parent_dir(&src_abs, target_dir) {
                same_dir_links.push((aid.clone(), fid.clone()));
                continue;
            }
            match copy_file_to_dir(&src_abs, target_dir, &file_name) {
                Ok(dest_path) => {
                    let dest_rel = rel_path_from_root(root_path, &dest_path);
                    let dest_name = file_name_or(&dest_path, &file_name);
                    copied.push(CopiedAsset {
                        src_id: aid.clone(),
                        folder_id: fid.clone(),
                        new_id: super::ids::new_id(),
                        dest_path,
                        dest_rel,
                        dest_name,
                    });
                }
                Err(e) => {
                    for c in &copied {
                        let _ = fs::remove_file(&c.dest_path);
                    }
                    return Err(e);
                }
            }
        }
    }

    if same_dir_links.is_empty() && copied.is_empty() {
        return Ok(0);
    }

    let now = now_ms();
    let commit_res = super::pool::with_rw(db_path, |db| {
        let tx = db.conn_mut().transaction()?;
        for (aid, fid) in &same_dir_links {
            let _ = tx.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                params![aid, fid, now],
            );
        }
        for c in &copied {
            tx.execute(
                "INSERT INTO assets
                 (id, root_id, rel_path, file_name, ext, file_size, file_hash, phash,
                  natural_width, natural_height, aspect_ratio,
                  color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                  is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
                 SELECT ?1, ?2, ?3, ?4, ext, file_size, file_hash, phash,
                        natural_width, natural_height, aspect_ratio,
                        color_mode, bit_depth, icc_profile, hdr_type, rating, note, source_url,
                        0, 0, mtime_ms, ?5, ?5, ''
                 FROM assets WHERE id = ?6",
                params![c.new_id, root.id, c.dest_rel, c.dest_name, now, c.src_id],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                params![c.new_id, c.folder_id, now],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
                 SELECT ?1, rank, hex, lab_l, lab_a, lab_b, ratio FROM asset_colors WHERE asset_id = ?2",
                params![c.new_id, c.src_id],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id, added_at)
                 SELECT ?1, tag_id, ?2 FROM asset_tags WHERE asset_id = ?3",
                params![c.new_id, now, c.src_id],
            )?;
            fts::refresh_for_assets(&tx, std::slice::from_ref(&c.new_id))?;
        }
        tx.commit()?;
        if !copied.is_empty() {
            crate::color::index::invalidate_conn(db.conn());
        }
        Ok(copied.len())
    });

    if commit_res.is_err() {
        for c in &copied {
            let _ = fs::remove_file(&c.dest_path);
        }
    }
    commit_res
}

/// 预检索引素材库删除/移除操作：是否删到了真实路径所在的那一张、且其他文件夹仍有引用。
pub fn plan_indexed_delete(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    context_folder_id: Option<&str>,
) -> MiaoResult<IndexedDeletePlan> {
    let ctx_slice: Vec<String> = context_folder_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_string()])
        .unwrap_or_default();
    plan_indexed_delete_multi(conn, db_path, asset_ids, &ctx_slice)
}

/// 多文件夹上下文版删除/移出预检（支持 `remove` 同时传入多个 `folderIds`，杜绝单文件夹绕过漏洞）。
pub fn plan_indexed_delete_multi(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    context_folder_ids: &[String],
) -> MiaoResult<IndexedDeletePlan> {
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedDeletePlan::default());
    };
    let mut plan = IndexedDeletePlan { is_indexed_library: true, ..Default::default() };
    if asset_ids.is_empty() {
        return Ok(plan);
    }

    let ctx_set: HashSet<&str> = context_folder_ids
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let folder_dir_keys = build_folder_dir_key_map(conn, Path::new(&root.root_path))?;
    let loaded = batch_load_asset_locations_and_folders(conn, asset_ids)?;
    let mut seen_candidates = HashSet::new();

    for aid in asset_ids {
        let Some(loc) = loaded.get(aid).filter(|l| l.folders.len() >= 2) else {
            continue;
        };
        let Some(real_folder) = physical_folder(&loc.abs_path, &loc.folders, &folder_dir_keys) else {
            continue;
        };
        // 仅当删除/移出目标命中真实路径所在文件夹时才需询问迁移；普通引用文件夹直接解除引用即可
        if !ctx_set.is_empty() && !ctx_set.contains(real_folder.id.as_str()) {
            continue;
        }
        let others: Vec<&CandidateFolder> = loc
            .folders
            .iter()
            .filter(|f| f.id != real_folder.id && !ctx_set.contains(f.id.as_str()))
            .collect();
        if others.is_empty() {
            continue;
        }

        plan.affected_count += 1;
        if plan.sample_file_name.is_empty() {
            plan.sample_file_name = loc.file_name.clone();
            plan.source_folder_id = real_folder.id.clone();
            plan.source_folder_name = real_folder.name.clone();
        }
        for o in others {
            if seen_candidates.insert(o.id.clone()) {
                plan.candidate_folders.push(o.clone());
            }
        }
    }

    plan.needs_confirm = plan.affected_count > 0 && !plan.candidate_folders.is_empty();
    Ok(plan)
}

/// 将素材的真实文件迁移至指定的其他引用文件夹，更新 `assets.rel_path`，并从原文件夹解除关联。
pub fn relocate_and_detach_assets(
    conn: &mut Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_id: &str,
    detach_folder_id: Option<&str>,
) -> MiaoResult<usize> {
    let root = require_indexed_root(conn, db_path)?;
    let root_path = Path::new(&root.root_path);
    let target_dir = folder_disk_dir(conn, root_path, Some(target_folder_id))?;
    let folder_dir_keys = build_folder_dir_key_map(conn, root_path)?;
    let mut loaded = batch_load_asset_locations_and_folders(conn, asset_ids)?;
    let explicit_detach = detach_folder_id.filter(|s| !s.is_empty());
    let now = now_ms();
    let mut moved = 0usize;

    for aid in asset_ids {
        let Some(loc) = loaded.remove(aid).filter(|l| l.abs_path.is_file()) else {
            continue;
        };
        let effective_detach = explicit_detach
            .map(str::to_string)
            .or_else(|| physical_folder(&loc.abs_path, &loc.folders, &folder_dir_keys).map(|f| f.id.clone()));

        let new_abs = move_file_to_dir(&loc.abs_path, &target_dir, &loc.file_name)?;
        let new_rel = rel_path_from_root(root_path, &new_abs);
        let new_name = file_name_or(&new_abs, &loc.file_name);

        run_tx_or_compensate(
            conn,
            |tx| {
                tx.execute(
                    "UPDATE assets SET root_id = ?2, rel_path = ?3, file_name = ?4, updated_at = ?5 WHERE id = ?1",
                    params![aid, root.id, new_rel, new_name, now],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![aid, target_folder_id, now],
                )?;
                if let Some(df) = effective_detach.as_deref().filter(|&df| df != target_folder_id) {
                    tx.execute(
                        "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                        params![aid, df],
                    )?;
                }
                fts::refresh_for_assets(tx, std::slice::from_ref(aid))
            },
            || {
                if new_abs != loc.abs_path && new_abs.exists() && !loc.abs_path.exists() {
                    let _ = fs::rename(&new_abs, &loc.abs_path);
                }
            },
        )?;
        moved += 1;
    }
    Ok(moved)
}

/// 连接池版本：短 RO 读取定位与文件夹映射 → 锁外执行文件迁移（含跨卷复制）→ 单次短 RW 事务更新路径与 FTS。
pub fn relocate_and_detach_assets_pooled(
    db_path: &Path,
    asset_ids: &[String],
    target_folder_id: &str,
    detach_folder_id: Option<&str>,
) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }

    let (root, target_dir, folder_dir_keys, mut loaded) = super::pool::with_ro(db_path, |db| {
        let conn = db.conn();
        let root = require_indexed_root(conn, db_path)?;
        let root_path = Path::new(&root.root_path);
        let target_dir = folder_disk_dir(conn, root_path, Some(target_folder_id))?;
        let folder_dir_keys = build_folder_dir_key_map(conn, root_path)?;
        let loaded = batch_load_asset_locations_and_folders(conn, asset_ids)?;
        Ok((root, target_dir, folder_dir_keys, loaded))
    })?;

    struct MovedAsset {
        aid: String,
        old_abs: PathBuf,
        new_abs: PathBuf,
        new_rel: String,
        new_name: String,
        effective_detach: Option<String>,
    }

    let root_path = Path::new(&root.root_path);
    let explicit_detach = detach_folder_id.filter(|s| !s.is_empty());
    let mut moved_items: Vec<MovedAsset> = Vec::new();
    let mut move_err: Option<MiaoError> = None;

    for aid in asset_ids {
        let Some(loc) = loaded.remove(aid).filter(|l| l.abs_path.is_file()) else {
            continue;
        };
        let effective_detach = explicit_detach
            .map(str::to_string)
            .or_else(|| physical_folder(&loc.abs_path, &loc.folders, &folder_dir_keys).map(|f| f.id.clone()));

        match move_file_to_dir(&loc.abs_path, &target_dir, &loc.file_name) {
            Ok(new_abs) => {
                let new_rel = rel_path_from_root(root_path, &new_abs);
                let new_name = file_name_or(&new_abs, &loc.file_name);
                moved_items.push(MovedAsset {
                    aid: aid.clone(),
                    old_abs: loc.abs_path,
                    new_abs,
                    new_rel,
                    new_name,
                    effective_detach,
                });
            }
            Err(e) => {
                move_err = Some(e);
                break;
            }
        }
    }

    if !moved_items.is_empty() {
        let now = now_ms();
        let commit_res = super::pool::with_rw(db_path, |db| {
            let tx = db.conn_mut().transaction()?;
            for m in &moved_items {
                tx.execute(
                    "UPDATE assets SET root_id = ?2, rel_path = ?3, file_name = ?4, updated_at = ?5 WHERE id = ?1",
                    params![m.aid, root.id, m.new_rel, m.new_name, now],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
                    params![m.aid, target_folder_id, now],
                )?;
                if let Some(df) = m.effective_detach.as_deref().filter(|&df| df != target_folder_id) {
                    tx.execute(
                        "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                        params![m.aid, df],
                    )?;
                }
                fts::refresh_for_assets(&tx, std::slice::from_ref(&m.aid))?;
            }
            tx.commit()?;
            Ok(())
        });

        if let Err(e) = commit_res {
            for m in &moved_items {
                if m.new_abs != m.old_abs && m.new_abs.exists() && !m.old_abs.exists() {
                    let _ = fs::rename(&m.new_abs, &m.old_abs);
                }
            }
            return Err(e);
        }
    }

    if let Some(err) = move_err {
        return Err(err);
    }
    Ok(moved_items.len())
}

struct CachedImportPrecheck {
    created_at: std::time::Instant,
    plan: crate::import::ImportPlan,
    hashes_by_path_key: HashMap<String, String>,
}

const PRECHECK_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);
const PRECHECK_CACHE_MAX_ENTRIES: usize = 4;

fn precheck_cache_key(db_path: &Path, paths: &[String]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(normalize_path_key(db_path).as_bytes());
    h.update(b"\0");
    for p in paths {
        h.update(normalize_path_key(Path::new(p)).as_bytes());
        h.update(b"\x1f");
    }
    h.finalize().to_hex().to_string()
}

fn precheck_plan_cache() -> &'static parking_lot::Mutex<HashMap<String, CachedImportPrecheck>> {
    static CACHE: std::sync::OnceLock<
        parking_lot::Mutex<HashMap<String, CachedImportPrecheck>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| parking_lot::Mutex::new(HashMap::new()))
}

fn store_cached_import_precheck(
    db_path: &Path,
    paths: &[String],
    plan: crate::import::ImportPlan,
    hashes_by_path_key: HashMap<String, String>,
) {
    let key = precheck_cache_key(db_path, paths);
    let now = std::time::Instant::now();
    let mut map = precheck_plan_cache().lock();
    map.retain(|_, v| now.duration_since(v.created_at) < PRECHECK_CACHE_TTL);
    if map.len() >= PRECHECK_CACHE_MAX_ENTRIES {
        if let Some(oldest_k) = map
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_k);
        }
    }
    map.insert(
        key,
        CachedImportPrecheck { created_at: now, plan, hashes_by_path_key },
    );
}

/// 取出并消费 60 秒内由 `check_indexed_import_dups_pooled` 产出的目录规划与已算哈希，避免导入阶段二次扫盘与二次哈希。
pub fn take_cached_import_precheck(
    db_path: &Path,
    paths: &[String],
) -> Option<(crate::import::ImportPlan, HashMap<String, String>)> {
    let key = precheck_cache_key(db_path, paths);
    let now = std::time::Instant::now();
    let mut map = precheck_plan_cache().lock();
    map.retain(|_, v| now.duration_since(v.created_at) < PRECHECK_CACHE_TTL);
    map.remove(&key).map(|entry| (entry.plan, entry.hashes_by_path_key))
}

/// 连接池版本：短 RO 拉取已有 `file_size` 候选集 → 锁外受限 Rayon 并发流式哈希（并缓存规划与哈希供后续导入直接复用）→ 短 RO 批量核对重复。
pub fn check_indexed_import_dups_pooled(
    db_path: &Path,
    paths: &[String],
    target_folder_id: Option<&str>,
) -> MiaoResult<IndexedImportDupPlan> {
    use rayon::prelude::*;

    let target_fid = target_folder_id.map(str::trim).filter(|s| !s.is_empty());
    let Some((root_id, root_path, target_dir, target_name, known_sizes)) =
        super::pool::with_ro(db_path, |db| {
            let conn = db.conn();
            let Some(idx_root) = primary_indexed_root(conn, db_path)? else {
                return Ok(None);
            };
            let rp = PathBuf::from(&idx_root.root_path);
            let tdir = folder_disk_dir(conn, &rp, target_fid)?;
            let target_name = target_fid
                .and_then(|fid| folders::get(conn, fid).ok().flatten())
                .map(|f| f.name)
                .unwrap_or_else(|| idx_root.name.clone());
            let mut sizes = HashSet::new();
            let mut stmt = conn.prepare(
                "SELECT DISTINCT file_size FROM assets
                 WHERE root_id = ?1 AND is_trashed = 0 AND file_size > 0",
            )?;
            for sz in stmt.query_map([&idx_root.id], |r| r.get::<_, i64>(0))?.flatten() {
                if sz > 0 {
                    sizes.insert(sz as u64);
                }
            }
            Ok(Some((idx_root.id, rp, tdir, target_name, sizes)))
        })?
    else {
        return Ok(IndexedImportDupPlan::default());
    };

    if known_sizes.is_empty() {
        return Ok(IndexedImportDupPlan {
            needs_confirm: false,
            duplicate_count: 0,
            sample_file_name: String::new(),
            target_folder_name: target_name,
        });
    }

    // 锁外遍历全部待导入文件：先用 O(1) 体积预筛，再对体积命中的候选受限 Rayon 并发流式 BLAKE3
    let Ok(plan) = crate::import::plan_import(paths) else {
        return Ok(IndexedImportDupPlan::default());
    };
    let root_key = normalize_path_key(&root_path);
    let root_prefix = format!("{root_key}/");
    let candidates: Vec<(String, String, PathBuf)> = plan
        .files
        .iter()
        .filter_map(|f| {
            if f.size == 0 || !known_sizes.contains(&f.size) {
                return None;
            }
            // 已位于本索引库根目录内的文件且未指定外部复制到其他目标目录时走原位索引，不视作跨目录重复
            let f_key = normalize_path_key(&f.path);
            if f_key.starts_with(&root_prefix)
                && (target_fid.is_none() || same_parent_dir(&f.path, &target_dir))
            {
                return None;
            }
            Some((f_key, file_name_or(&f.path, ""), f.path.clone()))
        })
        .collect();

    let hashed_entries: Vec<(String, String, String)> = if candidates.is_empty() {
        Vec::new()
    } else {
        crate::import::run::import_thread_pool().install(|| {
            candidates
                .par_iter()
                .filter_map(|(f_key, fname, path)| {
                    let (hash, file_size, _) = crate::media::cache::content_hash_file(path, 0).ok()?;
                    (file_size > 0).then(|| (f_key.clone(), fname.clone(), hash))
                })
                .collect()
        })
    };

    let mut hashes_by_path_key = HashMap::with_capacity(hashed_entries.len());
    let mut hashed_files: Vec<(String, String)> = Vec::with_capacity(hashed_entries.len());
    for (path_key, fname, hash) in hashed_entries {
        hashes_by_path_key.insert(path_key, hash.clone());
        hashed_files.push((fname, hash));
    }
    store_cached_import_precheck(db_path, paths, plan, hashes_by_path_key);

    if hashed_files.is_empty() {
        return Ok(IndexedImportDupPlan {
            needs_confirm: false,
            duplicate_count: 0,
            sample_file_name: String::new(),
            target_folder_name: target_name,
        });
    }

    super::pool::with_ro(db_path, |db| {
        let conn = db.conn();
        let mut dup_count = 0usize;
        let mut sample_name = String::new();
        for (fname, hash) in &hashed_files {
            let Some(aid): Option<String> = conn
                .prepare_cached(
                    "SELECT id FROM assets WHERE root_id = ?1 AND file_hash = ?2 AND is_trashed = 0 LIMIT 1",
                )?
                .query_row(params![root_id, hash], |r| r.get(0))
                .ok()
            else {
                continue;
            };
            let already_in_target: bool = match target_fid {
                Some(tf) => {
                    conn.prepare_cached(
                        "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                    )?
                    .query_row(params![aid, tf], |r| r.get::<_, i64>(0))
                    .unwrap_or(0)
                        > 0
                }
                None => false,
            };
            if !already_in_target {
                dup_count += 1;
                if sample_name.is_empty() {
                    sample_name = fname.clone();
                }
            }
        }
        Ok(IndexedImportDupPlan {
            needs_confirm: dup_count > 0,
            duplicate_count: dup_count,
            sample_file_name: sample_name,
            target_folder_name: target_name,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::asset_ops::{self, AssignMode};
    use crate::db::{LibrarySession, OpenOptions};
    use crate::import::{plan_import, run_import, DuplicatePolicy, ImportMode, ImportOptions, NoopSink};
    use tempfile::TempDir;

    fn write_tiny_png(path: &Path) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let img = image::RgbaImage::from_pixel(12, 12, image::Rgba([220, 80, 30, 255]));
        img.save(path).unwrap();
    }

    #[test]
    fn indexed_library_import_copy_and_relocate_workflow() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("我的参考库");
        fs::create_dir_all(&lib_dir).unwrap();
        let mut session = LibrarySession::open(OpenOptions {
            library_dir: &lib_dir,
            db_file_name: "library.db",
            read_only: false,
            force_takeover: false,
        })
        .unwrap();
        let db_path = session.db_path().to_path_buf();

        let root = roots::create(
            session.db().conn(),
            roots::NewLibraryRoot {
                name: "我的参考库",
                root_path: &lib_dir.to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Indexed,
            },
        )
        .unwrap();

        let f_role = folders::create(session.db().conn(), None, "角色").unwrap();
        let f_idea = folders::create(session.db().conn(), None, "灵感").unwrap();
        sync_folder_create_disk(session.db().conn(), &db_path, &f_role.id).unwrap();
        sync_folder_create_disk(session.db().conn(), &db_path, &f_idea.id).unwrap();
        assert!(lib_dir.join("角色").is_dir());
        assert!(lib_dir.join("灵感").is_dir());

        // 1. 从外部目录导入到索引库的「角色」文件夹 -> 自动复制到「我的参考库/角色/hero.png」
        let ext_src = tmp.path().join("external/hero.png");
        write_tiny_png(&ext_src);
        let plan = plan_import(&[ext_src.to_string_lossy().to_string()]).unwrap();
        let opts = ImportOptions {
            root_path: lib_dir.clone(),
            root_id: root.id.clone(),
            mode: ImportMode::Indexed,
            duplicate_policy: DuplicatePolicy::Skip,
            target_folder_id: Some(f_role.id.clone()),
            preserve_folder_structure: false,
            copy_to_target_folder: true,
        };
        let out = run_import(session.db_mut().conn_mut(), &plan, &opts, None, &NoopSink, "t1").unwrap();
        assert_eq!(out.created, 1);
        let asset_id = out.asset_ids[0].clone();
        assert!(lib_dir.join("角色/hero.png").is_file());

        // 2. 再把该图添加到「灵感」：预检必须触发多文件夹询问
        let assign_plan = plan_indexed_assign(
            session.db().conn(),
            &db_path,
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_idea.id),
        )
        .unwrap();
        assert!(assign_plan.needs_confirm);
        assert_eq!(assign_plan.conflict_count, 1);

        // 2a. 选择「只保存一份，其他文件夹引用」
        asset_ops::assign_folders(
            session.db_mut().conn_mut(),
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_idea.id),
            AssignMode::Add,
        )
        .unwrap();
        assert!(!lib_dir.join("灵感/hero.png").exists());

        // 3. 删除/移除真实路径所在文件夹「角色」中的这张图 -> 预检触发迁移询问，候选包含「灵感」
        let del_plan = plan_indexed_delete(
            session.db().conn(),
            &db_path,
            std::slice::from_ref(&asset_id),
            Some(&f_role.id),
        )
        .unwrap();
        assert!(del_plan.needs_confirm);
        assert_eq!(del_plan.source_folder_id, f_role.id);
        assert_eq!(del_plan.candidate_folders.len(), 1);
        assert_eq!(del_plan.candidate_folders[0].id, f_idea.id);

        // 3a. 执行迁移到「灵感」并从「角色」解除关联
        let moved = relocate_and_detach_assets(
            session.db_mut().conn_mut(),
            &db_path,
            std::slice::from_ref(&asset_id),
            &f_idea.id,
            Some(&f_role.id),
        )
        .unwrap();
        assert_eq!(moved, 1);
        assert!(!lib_dir.join("角色/hero.png").exists());
        assert!(lib_dir.join("灵感/hero.png").is_file());

        // 4. 测试「每个文件夹都保存一份」
        let created = copy_assets_to_folders(
            session.db_mut().conn_mut(),
            &db_path,
            std::slice::from_ref(&asset_id),
            std::slice::from_ref(&f_role.id),
        )
        .unwrap();
        assert_eq!(created, 1);
        assert!(lib_dir.join("角色/hero.png").is_file());
        assert!(lib_dir.join("灵感/hero.png").is_file());

        session.close().unwrap();
    }
}

#[cfg(test)]
#[path = "indexed_phase2_tests.rs"]
mod phase2_tests;
