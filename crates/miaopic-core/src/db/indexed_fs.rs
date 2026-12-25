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
    pub conflict_count: usize,
    pub sample_file_name: String,
    pub target_folder_names: Vec<String>,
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

/// 检测当前素材库的唯一模式（优先 NAS 绑定与显式 `library_kind`，兼容历史旧库推断）。
pub fn detect_library_kind(conn: &Connection) -> MiaoResult<LibraryKind> {
    if nas_shared_root(conn)?.is_some() {
        return Ok(LibraryKind::NasShared);
    }
    if let Some(raw) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_LIBRARY_KIND)? {
        if let Some(kind) = LibraryKind::parse(&raw) {
            return Ok(kind);
        }
    }
    if let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? {
        if roots::get(conn, &root_id)?.is_some_and(|r| r.mode == RootMode::Indexed) {
            return Ok(LibraryKind::LocalIndexed);
        }
    }
    let all = roots::list(conn)?;
    match all.first() {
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
    let has_kv = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'plugin_kv' LIMIT 1",
            [],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if !has_kv {
        return Ok(None);
    }
    let all = roots::list(conn)?;
    if all.is_empty() {
        return Ok(None);
    }

    let existing_kind = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_LIBRARY_KIND)?
        .and_then(|s| LibraryKind::parse(&s));
    let detected = detect_library_kind(conn)?;
    let has_primary_idx =
        read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)?.is_some();

    let mut primary_to_write: Option<String> = None;
    if detected == LibraryKind::LocalIndexed && !has_primary_idx {
        let db_dir_key = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(normalize_path_key);
        let candidate = all
            .iter()
            .find(|r| {
                r.mode == RootMode::Indexed
                    && db_dir_key
                        .as_deref()
                        .is_some_and(|k| normalize_path_key(Path::new(&r.root_path)) == k)
            })
            .or_else(|| all.iter().find(|r| r.mode == RootMode::Indexed));
        if let Some(r) = candidate {
            primary_to_write = Some(r.id.clone());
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
    if let Some(root_id) = read_kv_string(conn, LIB_KV_PLUGIN_ID, LIB_KV_PRIMARY_INDEXED_ROOT)? {
        if let Some(root) = roots::get(conn, &root_id)?.filter(|r| r.mode == RootMode::Indexed) {
            return Ok(Some(root));
        }
    }
    let Some(first) = roots::list(conn)?.into_iter().next().filter(|r| r.mode == RootMode::Indexed) else {
        return Ok(None);
    };
    let matches_db_dir = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .is_some_and(|dir| normalize_path_key(Path::new(&first.root_path)) == normalize_path_key(dir));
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
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    let dest = unique_dest_path(target_dir, preferred_name);
    fs::copy(src, &dest)
        .map_err(|e| MiaoError::IoPermission(format!("复制文件到目标文件夹失败: {e}")))?;
    Ok(dest)
}

/// 将文件移动到目标目录（优先 rename，跨卷回退 copy + remove）。
pub fn move_file_to_dir(src: &Path, target_dir: &Path, preferred_name: &str) -> MiaoResult<PathBuf> {
    fs::create_dir_all(target_dir)
        .map_err(|e| MiaoError::IoPermission(format!("创建目标目录失败: {e}")))?;
    if same_parent_dir(src, target_dir) {
        return Ok(src.to_path_buf());
    }
    let dest = unique_dest_path(target_dir, preferred_name);
    if fs::rename(src, &dest).is_ok() {
        return Ok(dest);
    }
    fs::copy(src, &dest).map_err(|e| MiaoError::IoPermission(format!("迁移文件失败: {e}")))?;
    let _ = fs::remove_file(src);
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
        let _ = fs::create_dir_all(folder_disk_dir(conn, Path::new(&root.root_path), Some(folder_id))?);
    }
    Ok(())
}

/// 在索引素材库重命名文件夹后尝试同步重命名真实磁盘目录并更新其下素材 `rel_path`。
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
    if old_rel_dir.is_empty() || new_rel_dir.is_empty() || old_rel_dir == new_rel_dir {
        return Ok(());
    }
    let root_path = Path::new(&root.root_path);
    let (old_disk, new_disk) = (root_path.join(old_rel_dir), root_path.join(&new_rel_dir));
    let renamed_ok = if old_rel_dir.eq_ignore_ascii_case(&new_rel_dir) && old_disk.exists() {
        // Windows 大小写不敏感文件系统：两步经临时兄弟目录重命名
        let tmp = root_path.join(format!("{old_rel_dir}.__case_{}", super::ids::new_id()));
        fs::rename(&old_disk, &tmp).is_ok()
            && (fs::rename(&tmp, &new_disk).is_ok() || {
                let _ = fs::rename(&tmp, &old_disk);
                false
            })
    } else {
        old_disk.exists() && !new_disk.exists() && fs::rename(&old_disk, &new_disk).is_ok()
    };
    if !renamed_ok {
        return Ok(());
    }

    let (old_prefix, new_prefix) = (format!("{old_rel_dir}/"), format!("{new_rel_dir}/"));
    let to_update: Vec<(String, String)> = conn
        .prepare_cached("SELECT id, rel_path FROM assets WHERE root_id = ?1")?
        .query_map([&root.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .flatten()
        .filter_map(|(aid, rel)| {
            rel.replace('\\', "/")
                .strip_prefix(&old_prefix)
                .map(|rest| (aid, format!("{new_prefix}{rest}")))
        })
        .collect();
    if !to_update.is_empty() {
        let ts = now_ms();
        with_savepoint(conn, "sp_indexed_rename_assets", || {
            let mut upd = conn.prepare_cached(
                "UPDATE assets SET rel_path = ?2, updated_at = ?3 WHERE id = ?1",
            )?;
            for (aid, updated) in &to_update {
                upd.execute(params![aid, updated, ts])?;
            }
            Ok(())
        })?;
    }
    Ok(())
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

/// 预检索引素材库「添加到文件夹」是否会形成一图多文件夹（需要弹窗询问）。
pub fn plan_indexed_assign(
    conn: &Connection,
    db_path: &Path,
    asset_ids: &[String],
    target_folder_ids: &[String],
) -> MiaoResult<IndexedAssignPlan> {
    if primary_indexed_root(conn, db_path)?.is_none() {
        return Ok(IndexedAssignPlan::default());
    }
    let mut plan = IndexedAssignPlan { is_indexed_library: true, ..Default::default() };
    if asset_ids.is_empty() || target_folder_ids.is_empty() {
        return Ok(plan);
    }

    let target_set: HashSet<&str> = target_folder_ids.iter().map(String::as_str).collect();
    for fid in target_folder_ids {
        if let Some(f) = folders::get(conn, fid)? {
            plan.target_folder_names.push(f.name);
        }
    }

    let loaded = batch_load_asset_locations_and_folders(conn, asset_ids)?;
    for aid in asset_ids {
        let Some(loc) = loaded.get(aid) else { continue };
        let has_new_target = target_folder_ids.iter().any(|tf| !loc.folders.iter().any(|f| &f.id == tf));
        if !has_new_target {
            continue;
        }
        // 已归属其他文件夹，或者目标本身包含 >= 2 个文件夹，则将形成一图多文件夹
        let has_other = loc.folders.iter().any(|f| !target_set.contains(f.id.as_str()));
        if has_other || target_folder_ids.len() > 1 {
            plan.conflict_count += 1;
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
    let Some(root) = primary_indexed_root(conn, db_path)? else {
        return Ok(IndexedDeletePlan::default());
    };
    let mut plan = IndexedDeletePlan { is_indexed_library: true, ..Default::default() };
    if asset_ids.is_empty() {
        return Ok(plan);
    }

    let ctx_fid = context_folder_id.filter(|s| !s.is_empty());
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
        // 仅当删除的是真实路径所在的文件夹时才需询问迁移；普通引用文件夹直接解除引用即可
        if ctx_fid.is_some_and(|cf| cf != real_folder.id) {
            continue;
        }
        let others: Vec<&CandidateFolder> =
            loc.folders.iter().filter(|f| f.id != real_folder.id).collect();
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

/// 连接池版本：短 RO 检查索引根与目标文件夹 → 彻底释放池锁执行目录扫描与 64 KB 流式哈希 → 短 RO 批量核对重复。
pub fn check_indexed_import_dups_pooled(
    db_path: &Path,
    paths: &[String],
    target_folder_id: Option<&str>,
) -> MiaoResult<IndexedImportDupPlan> {
    let Some(target_fid) = target_folder_id.filter(|s| !s.is_empty()) else {
        return Ok(IndexedImportDupPlan::default());
    };
    let Some((root_id, target_name)) = super::pool::with_ro(db_path, |db| {
        let Some(idx_root) = primary_indexed_root(db.conn(), db_path)? else {
            return Ok(None);
        };
        let target_name = folders::get(db.conn(), target_fid)?
            .map(|f| f.name)
            .unwrap_or_else(|| idx_root.name.clone());
        Ok(Some((idx_root.id, target_name)))
    })?
    else {
        return Ok(IndexedImportDupPlan::default());
    };

    // 锁外遍历待导入目录并以 64 KB 缓冲流式计算 BLAKE3（零整文件读入、零 DB 锁占用）
    let Ok(plan) = crate::import::plan_import(paths) else {
        return Ok(IndexedImportDupPlan::default());
    };
    let mut hashed_files: Vec<(String, String)> = Vec::new();
    for f in plan.files.iter().take(200) {
        let Ok((hash, file_size, _)) = crate::media::cache::content_hash_file(&f.path, 0) else {
            continue;
        };
        if file_size > 0 {
            hashed_files.push((file_name_or(&f.path, ""), hash));
        }
    }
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
            let already_in_target: bool = conn
                .prepare_cached(
                    "SELECT COUNT(*) FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                )?
                .query_row(params![aid, target_fid], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
                > 0;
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
