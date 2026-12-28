//! `folders` / `asset_folders`：多级文件夹与一图多分组。
//!
//! - `folders.path` 为物化路径（如 `/f01/f08/`），子树查询用范围区间命中前缀索引；
//! - `asset_folders` 维护 N:M 归属，移动目录只改 `folders.path`，不触发素材写锁。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::fractional;
use super::migrate::now_ms;
use super::util::{in_placeholders, join_root_rel, prefix_upper_bound, with_savepoint, SQL_IN_CHUNK};

/// 一条文件夹记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    /// 物化路径，形如 `/f01/f08/`，根层为 `/`
    pub path: String,
    /// 分数索引用作同级排序
    pub sort_order: String,
    pub color: Option<String>,
    pub icon: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 解散文件夹预检结果（供二次确认弹窗展示影响范围）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderDissolvePlan {
    pub folder_id: String,
    pub folder_name: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub direct_child_folder_count: usize,
    pub direct_asset_count: usize,
    pub uncategorized_asset_count: usize,
}

/// 解散文件夹结果。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DissolveFolderResult {
    #[serde(rename = "id")]
    pub folder_id: String,
    pub parent_id: Option<String>,
    pub moved_children: usize,
    pub moved_assets: usize,
    pub uncategorized_assets: usize,
    #[serde(default)]
    pub preserved_unmanaged_files: usize,
}

/// 独占素材定位信息（用于移入系统回收站）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusiveAssetEntry {
    pub id: String,
    pub abs_path: String,
}

/// 「删除文件夹（删除素材）」预检结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderDeleteAssetsPlan {
    pub folder_id: String,
    pub folder_name: String,
    pub subfolder_count: usize,
    pub exclusive_assets: Vec<ExclusiveAssetEntry>,
    pub shared_asset_count: usize,
    pub shared_relocate_count: usize,
    pub default_relocate_target: String,
}

/// 「删除文件夹（删除素材）」执行结果。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteFolderWithAssetsResult {
    #[serde(rename = "id")]
    pub folder_id: String,
    #[serde(rename = "deletedExclusive")]
    pub deleted_exclusive_assets: usize,
    #[serde(rename = "preservedShared")]
    pub preserved_shared_assets: usize,
    /// 本事务内实际删除且在线的独占素材绝对路径（杜绝陈旧预检缓存误删共享原图）。
    pub deleted_exclusive_paths: Vec<String>,
    #[serde(default)]
    pub relocated_shared_assets: usize,
    #[serde(default)]
    pub preserved_unmanaged_files: usize,
    #[serde(default)]
    pub cleanup_dirs: Vec<String>,
}

const SELECT_COLS: &str = "id,parent_id,name,path,sort_order,color,icon,created_at,updated_at";

fn row_to_folder(r: &rusqlite::Row<'_>) -> rusqlite::Result<Folder> {
    Ok(Folder {
        id: r.get("id")?,
        parent_id: r.get("parent_id")?,
        name: r.get("name")?,
        path: r.get("path")?,
        sort_order: r.get("sort_order")?,
        color: r.get("color")?,
        icon: r.get("icon")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

fn validate_folder_name(raw: &str) -> MiaoResult<&str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("文件夹名称不得为空".into()));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(MiaoError::InvalidArgs("文件夹名称不得包含路径分隔符".into()));
    }
    Ok(name)
}

fn require_folder(conn: &Connection, id: &str) -> MiaoResult<Folder> {
    get(conn, id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))
}

fn ensure_found(n: usize, id: &str) -> MiaoResult<()> {
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")));
    }
    Ok(())
}

/// 由物化路径前缀算出可走索引的闭开区间 `[lower, upper)`（如 `"/f01/"` → `("/f01/", "/f010")`）。
pub(crate) fn path_range(prefix: &str) -> (String, String) {
    (prefix.to_string(), prefix_upper_bound(prefix))
}

/// 子树 `path` 前缀批量替换（范围查询命中前缀索引，且 `SUBSTR` 按 Unicode 字符数计数）。
fn rewrite_subtree_paths(
    conn: &Connection,
    id: &str,
    old_prefix: &str,
    new_prefix: &str,
    now: i64,
) -> MiaoResult<()> {
    let (lower, upper) = path_range(old_prefix);
    conn.execute(
        "UPDATE folders
         SET path = ?2 || SUBSTR(path, ?3 + 1), updated_at = ?4
         WHERE id != ?1 AND path >= ?5 AND path < ?6",
        params![id, new_prefix, old_prefix.chars().count() as i64, now, lower, upper],
    )?;
    Ok(())
}

/// 新建文件夹在同级中的插入位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPosition<'a> {
    /// 追加到同级末尾（默认行为）。
    End,
    /// 插入到同级顶部（第一个位置，用于新建子文件夹）。
    Start,
    /// 插入到指定同级文件夹之后（用于新建同级文件夹；若参考项不存在则回退至末尾）。
    After(&'a str),
}

/// 新建文件夹。`parent_id = None` 时创建在根层（追加至同级末尾）。
pub fn create(conn: &Connection, parent_id: Option<&str>, name: &str) -> MiaoResult<Folder> {
    create_at(conn, parent_id, name, InsertPosition::End)
}

/// 按指定同级插入位置新建文件夹（默认分数索引 O(1) 分配；键空间耗尽或存在重复键时自动重排该层同级）。
pub fn create_at(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
    position: InsertPosition<'_>,
) -> MiaoResult<Folder> {
    let name = validate_folder_name(name)?;
    let parent_path = match parent_id {
        None => "/".to_string(),
        Some(pid) => get(conn, pid)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("父文件夹 {pid} 不存在")))?
            .path,
    };

    let id = super::ids::new_id();
    let path = format!("{parent_path}{id}/");
    let now = now_ms();

    with_savepoint(conn, "sp_folder_create", || {
        let sort_order = alloc_insert_sort_order(conn, parent_id, position, now)?;
        conn.execute(
            "INSERT INTO folders (id,parent_id,name,path,sort_order,color,icon,created_at,updated_at,hlc_ts)
             VALUES (?1,?2,?3,?4,?5,NULL,NULL,?6,?6,'')",
            params![id, parent_id, name, path, sort_order, now],
        )?;
        Ok(())
    })?;
    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建文件夹后读取失败".into()))
}

fn alloc_insert_sort_order(
    conn: &Connection,
    parent_id: Option<&str>,
    position: InsertPosition<'_>,
    now: i64,
) -> MiaoResult<String> {
    let siblings = list_sibling_orders(conn, parent_id)?;
    let insert_idx = match position {
        InsertPosition::End => siblings.len(),
        InsertPosition::Start => 0,
        InsertPosition::After(raw_after) => {
            let clean = raw_after.trim();
            if clean.is_empty() {
                siblings.len()
            } else {
                siblings
                    .iter()
                    .position(|(sid, _)| sid == clean)
                    .map(|idx| idx + 1)
                    .unwrap_or(siblings.len())
            }
        }
    };

    let prev = insert_idx.checked_sub(1).map(|i| siblings[i].1.as_str());
    let next = siblings.get(insert_idx).map(|(_, s)| s.as_str());
    if let Ok(key) = fractional::between(prev, next) {
        return Ok(key);
    }

    // 键空间耗尽或同级存在历史重复键：为已有同级 + 新建项统一重排等间距分数键
    let keys = fractional::renumber(siblings.len() + 1)
        .ok_or_else(|| MiaoError::InvalidArgs("同级文件夹数量超出排序重排上限".into()))?;
    let mut stmt =
        conn.prepare_cached("UPDATE folders SET sort_order = ?2, updated_at = ?3 WHERE id = ?1")?;
    for (idx, (sid, _)) in siblings.iter().enumerate() {
        let slot = if idx < insert_idx { idx } else { idx + 1 };
        stmt.execute(params![sid, &keys[slot], now])?;
    }
    Ok(keys[insert_idx].clone())
}

fn list_sibling_orders(
    conn: &Connection,
    parent_id: Option<&str>,
) -> MiaoResult<Vec<(String, String)>> {
    fn map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String)> {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    }
    let cond = if parent_id.is_some() { "parent_id = ?1" } else { "parent_id IS NULL" };
    let mut stmt = conn.prepare(&format!(
        "SELECT id, sort_order FROM folders WHERE {cond} ORDER BY sort_order ASC, id ASC"
    ))?;
    let rows = match parent_id {
        None => stmt.query_map([], map_row)?,
        Some(pid) => stmt.query_map([pid], map_row)?,
    };
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn next_sort_order(conn: &Connection, parent_id: Option<&str>) -> MiaoResult<String> {
    let last: Option<String> = match parent_id {
        None => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id IS NULL ORDER BY sort_order DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?,
        Some(pid) => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id = ?1 ORDER BY sort_order DESC LIMIT 1",
                [pid],
                |r| r.get(0),
            )
            .optional()?,
    };
    fractional::between(last.as_deref(), None)
}

fn next_sort_order_or_renumber(
    tx: &Connection,
    parent_id: Option<&str>,
    now: i64,
) -> MiaoResult<String> {
    if let Ok(key) = next_sort_order(tx, parent_id) {
        return Ok(key);
    }
    let siblings = list_sibling_orders(tx, parent_id)?;
    let keys = fractional::renumber(siblings.len() + 1)
        .ok_or_else(|| MiaoError::InvalidArgs("同级文件夹数量超出排序重排上限".into()))?;
    let mut stmt =
        tx.prepare_cached("UPDATE folders SET sort_order = ?2, updated_at = ?3 WHERE id = ?1")?;
    for ((sid, _), key) in siblings.iter().zip(keys.iter()) {
        stmt.execute(params![sid, key, now])?;
    }
    Ok(keys.last().cloned().unwrap_or_default())
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<Folder>> {
    Ok(conn
        .query_row(&format!("SELECT {SELECT_COLS} FROM folders WHERE id = ?1"), [id], row_to_folder)
        .optional()?)
}

/// 列出某层子文件夹（`parent_id = None` 表示根层），按 `sort_order` 升序。
pub fn list_children(conn: &Connection, parent_id: Option<&str>) -> MiaoResult<Vec<Folder>> {
    let cond = if parent_id.is_some() { "parent_id = ?1" } else { "parent_id IS NULL" };
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM folders WHERE {cond} ORDER BY sort_order ASC, id ASC"
    ))?;
    let rows = match parent_id {
        None => stmt.query_map([], row_to_folder)?,
        Some(pid) => stmt.query_map([pid], row_to_folder)?,
    };
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 列出全部文件夹。
pub fn list_all(conn: &Connection) -> MiaoResult<Vec<Folder>> {
    let mut stmt = conn.prepare(&format!("SELECT {SELECT_COLS} FROM folders ORDER BY path ASC"))?;
    let rows = stmt.query_map([], row_to_folder)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 查询某文件夹及其所有子孙（含自身），采用 `[lower, upper)` 范围查询命中前缀索引。
pub fn descendants(conn: &Connection, id: &str) -> MiaoResult<Vec<Folder>> {
    let folder = require_folder(conn, id)?;
    let (lower, upper) = path_range(&folder.path);
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM folders WHERE path >= ?1 AND path < ?2 ORDER BY path ASC"
    ))?;
    let rows = stmt.query_map(params![lower, upper], row_to_folder)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 重命名（不改 `path`，`path` 基于 `id` 与层级结构）。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    let new_name = validate_folder_name(new_name)?;
    let n = conn.execute(
        "UPDATE folders SET name = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, new_name, now_ms()],
    )?;
    ensure_found(n, id)
}

/// 移动文件夹到新父节点：对整棵子树批量改写 `path` 前缀，追加至目标父级末尾，不改动 `asset_folders` / `assets`。
pub fn move_to(conn: &mut Connection, id: &str, new_parent_id: Option<&str>) -> MiaoResult<()> {
    let tx = conn.transaction()?;
    move_to_in_tx(&tx, id, new_parent_id)?;
    tx.commit()?;
    Ok(())
}

/// 在调用方既有事务中执行文件夹移动。
pub(crate) fn move_to_in_tx(
    tx: &Connection,
    id: &str,
    new_parent_id: Option<&str>,
) -> MiaoResult<()> {
    let folder = require_folder(tx, id)?;
    if new_parent_id == Some(id) {
        return Err(MiaoError::InvalidArgs("不能把文件夹移动到自身".into()));
    }

    let new_parent_path = match new_parent_id {
        None => "/".to_string(),
        Some(pid) => {
            let parent = get(tx, pid)?
                .ok_or_else(|| MiaoError::AssetNotFound(format!("目标父文件夹 {pid} 不存在")))?;
            if parent.path.starts_with(&folder.path) {
                return Err(MiaoError::InvalidArgs("不能把文件夹移动到自己的子孙目录中".into()));
            }
            parent.path
        }
    };

    let new_prefix = format!("{new_parent_path}{id}/");
    if folder.path == new_prefix {
        return Ok(());
    }

    let now = now_ms();
    let sort_order = next_sort_order_or_renumber(tx, new_parent_id, now)?;
    tx.execute(
        "UPDATE folders SET parent_id = ?2, path = ?3, sort_order = ?4, updated_at = ?5 WHERE id = ?1",
        params![id, new_parent_id, new_prefix, sort_order, now],
    )?;
    rewrite_subtree_paths(tx, id, &folder.path, &new_prefix, now)?;
    Ok(())
}

/// 在同一父级下调整文件夹顺序：将 `id` 插入到 `before_id` 之前（`None` 表示移至同级末尾）。
///
/// 默认通过分数索引单行更新 $O(1)$ 完成；遇到键空间耗尽或历史重复键时自动对该层同级整体重排。
pub fn reorder(conn: &mut Connection, id: &str, before_id: Option<&str>) -> MiaoResult<String> {
    let clean_before = before_id.map(str::trim).filter(|s| !s.is_empty());
    let tx = conn.transaction()?;
    let new_key = reorder_in_tx(&tx, id, clean_before)?;
    tx.commit()?;
    Ok(new_key)
}

fn reorder_in_tx(tx: &Connection, id: &str, before_id: Option<&str>) -> MiaoResult<String> {
    let folder = require_folder(tx, id)?;
    if before_id == Some(id) {
        return Ok(folder.sort_order);
    }

    let siblings = list_sibling_orders(tx, folder.parent_id.as_deref())?;
    let old_idx = siblings
        .iter()
        .position(|(sid, _)| sid == id)
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;

    if let Some(bid) = before_id {
        if !siblings.iter().any(|(sid, _)| sid == bid) {
            return if get(tx, bid)?.is_some() {
                Err(MiaoError::InvalidArgs("仅支持在同一父级下拖动排序文件夹".into()))
            } else {
                Err(MiaoError::AssetNotFound(format!("目标参考文件夹 {bid} 不存在")))
            };
        }
    }

    let others: Vec<&(String, String)> = siblings.iter().filter(|(sid, _)| sid != id).collect();
    let insert_idx = match before_id {
        None => others.len(),
        Some(bid) => others
            .iter()
            .position(|(sid, _)| sid == bid)
            .ok_or_else(|| MiaoError::AssetNotFound(format!("目标参考文件夹 {bid} 不存在")))?,
    };

    let all_keys: Vec<String> = siblings.iter().map(|(_, s)| s.clone()).collect();
    if old_idx == insert_idx && fractional::is_strictly_sorted(&all_keys) {
        return Ok(folder.sort_order);
    }

    let prev = insert_idx.checked_sub(1).map(|i| others[i].1.as_str());
    let next = others.get(insert_idx).map(|(_, s)| s.as_str());
    let now = now_ms();

    if let Ok(new_key) = fractional::between(prev, next) {
        tx.execute(
            "UPDATE folders SET sort_order = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, new_key, now],
        )?;
        return Ok(new_key);
    }

    // 键空间耗尽或同级存在重复 sort_order：对该层全部同级重新分配均匀分数键
    let mut reordered_ids: Vec<String> = others.iter().map(|(sid, _)| sid.clone()).collect();
    reordered_ids.insert(insert_idx, id.to_string());
    let keys = fractional::renumber(reordered_ids.len())
        .ok_or_else(|| MiaoError::InvalidArgs("同级文件夹数量超出排序重排上限".into()))?;
    let mut stmt =
        tx.prepare_cached("UPDATE folders SET sort_order = ?2, updated_at = ?3 WHERE id = ?1")?;
    for (sid, key) in reordered_ids.iter().zip(keys.iter()) {
        stmt.execute(params![sid, key, now])?;
    }
    Ok(keys[insert_idx].clone())
}

/// 删除文件夹（`ON DELETE CASCADE` 级联删除子文件夹与关联，素材本身保留）。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    ensure_found(conn.execute("DELETE FROM folders WHERE id = ?1", [id])?, id)
}

/// 把素材加入文件夹（幂等，整批包裹在单 `SAVEPOINT` 事务内）。
pub fn assign_assets(conn: &Connection, folder_id: &str, asset_ids: &[String]) -> MiaoResult<usize> {
    require_folder(conn, folder_id)?;
    if asset_ids.is_empty() {
        return Ok(0);
    }
    let now = now_ms();
    with_savepoint(conn, "sp_folder_assign", || {
        let mut stmt = conn.prepare_cached(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
        )?;
        let mut inserted = 0usize;
        for aid in asset_ids {
            inserted += stmt.execute(params![aid, folder_id, now])?;
        }
        Ok(inserted)
    })
}

/// 从文件夹批量移除素材（单 `SAVEPOINT` 事务内分片删除）。
pub fn unassign_assets(conn: &Connection, folder_id: &str, asset_ids: &[String]) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    with_savepoint(conn, "sp_folder_unassign", || {
        let mut removed = 0usize;
        for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(2, chunk.len());
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            binds.push(&folder_id);
            binds.extend(chunk.iter().map(|id| id as &dyn rusqlite::ToSql));
            removed += conn.execute(
                &format!("DELETE FROM asset_folders WHERE folder_id = ?1 AND asset_id IN ({ph})"),
                binds.as_slice(),
            )?;
        }
        Ok(removed)
    })
}

/// 查询素材所属的全部文件夹 ID。
pub fn folders_of_asset(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT af.folder_id FROM asset_folders af
         JOIN folders f ON f.id = af.folder_id
         WHERE af.asset_id = ?1 ORDER BY f.path ASC",
    )?;
    let rows = stmt.query_map([asset_id], |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 统计文件夹内直接关联的未进回收站素材数（不含子文件夹）。
pub fn asset_count(conn: &Connection, folder_id: &str) -> MiaoResult<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM asset_folders af
         JOIN assets a ON a.id = af.asset_id
         WHERE af.folder_id = ?1 AND a.is_trashed = 0",
        [folder_id],
        |r| r.get(0),
    )?)
}

/// 统计文件夹及其所有子孙的未进回收站素材数（去重）。
pub fn asset_count_recursive(conn: &Connection, folder_id: &str) -> MiaoResult<i64> {
    let folder = require_folder(conn, folder_id)?;
    let (lower, upper) = path_range(&folder.path);
    Ok(conn.query_row(
        "SELECT COUNT(DISTINCT af.asset_id)
         FROM folders f
         JOIN asset_folders af ON af.folder_id = f.id
         JOIN assets a ON a.id = af.asset_id
         WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0",
        params![lower, upper],
        |r| r.get(0),
    )?)
}

/// 预检解散文件夹的影响范围（只读）。
pub fn plan_dissolve(conn: &Connection, id: &str) -> MiaoResult<FolderDissolvePlan> {
    let folder = require_folder(conn, id)?;
    let parent_name = match folder.parent_id.as_deref() {
        None => None,
        Some(pid) => get(conn, pid)?.map(|p| p.name),
    };
    let direct_child_folder_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM folders WHERE parent_id = ?1", [id], |r| r.get(0))?;
    let direct_asset_count = asset_count(conn, id)?;
    let uncategorized_asset_count: i64 = if folder.parent_id.is_none() {
        conn.query_row(
            "SELECT COUNT(*) FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE af.folder_id = ?1 AND a.is_trashed = 0
               AND NOT EXISTS (
                   SELECT 1 FROM asset_folders af2
                   WHERE af2.asset_id = af.asset_id AND af2.folder_id != ?1
               )",
            [id],
            |r| r.get(0),
        )?
    } else {
        0
    };

    Ok(FolderDissolvePlan {
        folder_id: folder.id,
        folder_name: folder.name,
        parent_id: folder.parent_id,
        parent_name,
        direct_child_folder_count: direct_child_folder_count.max(0) as usize,
        direct_asset_count: direct_asset_count.max(0) as usize,
        uncategorized_asset_count: uncategorized_asset_count.max(0) as usize,
    })
}

/// 解散文件夹：直接子文件夹与直接素材移入父级（根级解散时孤立素材进入未分类），随后删除该文件夹。
pub fn dissolve(conn: &mut Connection, id: &str) -> MiaoResult<DissolveFolderResult> {
    let tx = conn.transaction()?;
    let res = dissolve_in_tx(&tx, id)?;
    tx.commit()?;
    Ok(res)
}

/// 在调用方既有事务中执行文件夹解散。
pub(crate) fn dissolve_in_tx(tx: &Connection, id: &str) -> MiaoResult<DissolveFolderResult> {
    let now = now_ms();
    let folder = require_folder(tx, id)?;
    let parent_id = folder.parent_id.clone();
    let parent_path = match parent_id.as_deref() {
        None => "/".to_string(),
        Some(pid) => get(tx, pid)?.map(|p| p.path).unwrap_or_else(|| "/".into()),
    };

    let direct_asset_ids: Vec<String> = tx
        .prepare("SELECT asset_id FROM asset_folders WHERE folder_id = ?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let moved_children = tx.execute(
        "UPDATE folders SET parent_id = ?2, updated_at = ?3 WHERE parent_id = ?1",
        params![id, parent_id, now],
    )?;
    rewrite_subtree_paths(tx, id, &folder.path, &parent_path, now)?;

    // 同步将挂在本文件夹下的画板迁移至父级，避免删除目录后画板孤立
    tx.execute(
        "UPDATE boards SET folder_id = ?2, updated_at = ?3 WHERE folder_id = ?1",
        params![id, parent_id, now],
    )?;

    let moved_assets = if let Some(pid) = parent_id.as_deref() {
        tx.execute(
            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
             SELECT asset_id, ?2, ?3 FROM asset_folders WHERE folder_id = ?1",
            params![id, pid, now],
        )?
    } else {
        0
    };

    tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;

    let mut uncategorized_assets = 0usize;
    if parent_id.is_none() && !direct_asset_ids.is_empty() {
        for chunk in direct_asset_ids.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(1, chunk.len());
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|aid| aid as &dyn rusqlite::ToSql).collect();
            let cnt: i64 = tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM assets a
                     WHERE a.is_trashed = 0 AND a.id IN ({ph})
                       AND NOT EXISTS (SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id)"
                ),
                binds.as_slice(),
                |r| r.get(0),
            )?;
            uncategorized_assets += cnt.max(0) as usize;
        }
    }

    Ok(DissolveFolderResult {
        folder_id: id.to_string(),
        parent_id,
        moved_children,
        moved_assets,
        uncategorized_assets,
        preserved_unmanaged_files: 0,
    })
}

/// 预检「删除文件夹（删除素材）」：区分仅属于该子树内的独占素材与同时属于其他文件夹的共享素材。
pub fn plan_delete_with_assets(conn: &Connection, id: &str) -> MiaoResult<FolderDeleteAssetsPlan> {
    let folder = require_folder(conn, id)?;
    let (lower, upper) = path_range(&folder.path);

    let subtree_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM folders WHERE path >= ?1 AND path < ?2",
        params![lower, upper],
        |r| r.get(0),
    )?;
    let subfolder_count = subtree_count.saturating_sub(1) as usize;

    let exclusive_assets: Vec<ExclusiveAssetEntry> = conn
        .prepare(
            "SELECT DISTINCT a.id, r.root_path, a.rel_path
             FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             JOIN assets a ON a.id = af.asset_id
             JOIN library_roots r ON r.id = a.root_id
             WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0
               AND NOT EXISTS (
                   SELECT 1 FROM asset_folders af2
                   JOIN folders f2 ON f2.id = af2.folder_id
                   WHERE af2.asset_id = af.asset_id
                     AND NOT (f2.path >= ?1 AND f2.path < ?2)
               )",
        )?
        .query_map(params![lower, upper], |r| {
            let (aid, rp, rel): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
            Ok(ExclusiveAssetEntry {
                id: aid,
                abs_path: join_root_rel(&rp, &rel),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let shared_asset_count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT af.asset_id)
         FROM asset_folders af
         JOIN folders f ON f.id = af.folder_id
         JOIN assets a ON a.id = af.asset_id
         WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0
           AND EXISTS (
               SELECT 1 FROM asset_folders af2
               JOIN folders f2 ON f2.id = af2.folder_id
               WHERE af2.asset_id = af.asset_id
                 AND NOT (f2.path >= ?1 AND f2.path < ?2)
           )",
        params![lower, upper],
        |r| r.get(0),
    )?;

    Ok(FolderDeleteAssetsPlan {
        folder_id: folder.id,
        folder_name: folder.name,
        subfolder_count,
        exclusive_assets,
        shared_asset_count: shared_asset_count.max(0) as usize,
        shared_relocate_count: 0,
        default_relocate_target: String::new(),
    })
}

fn rollback_nas_trash_moves(moved: &[(std::path::PathBuf, std::path::PathBuf)]) {
    for (orig, trashed) in moved.iter().rev() {
        crate::watcher::suppress_path(orig);
        if trashed.exists()
            && !orig.exists()
            && std::fs::rename(trashed, orig).is_err()
            && std::fs::copy(trashed, orig).is_ok()
        {
            let _ = std::fs::remove_file(trashed);
        }
    }
}

/// 执行「删除文件夹（删除素材）」事务：在事务内实时重算独占素材并删除，返回在线独占路径列表。
///
/// 若当前为 NAS 共享库，先将位于 NAS 共享根下的独占原图原子移入 `.miaopic-sync/.trash/`，
/// 移入成功后再提交删库事务；若任意文件移入或 DB 事务失败，自动将已移入隔离区的文件补偿回滚至原路径。
pub fn delete_with_exclusive_assets(
    conn: &mut Connection,
    id: &str,
) -> MiaoResult<DeleteFolderWithAssetsResult> {
    let nas_root = super::indexed_fs::nas_shared_root(conn)?.map(|(r, _)| r);
    let pre_plan = plan_delete_with_assets(conn, id)?;
    let mut nas_trashed_ids = std::collections::HashSet::new();
    let mut nas_moved: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();

    if let Some(ref nr) = nas_root {
        let nas_dir = std::path::Path::new(&nr.root_path);
        for excl in &pre_plan.exclusive_assets {
            let row_root: Option<(String, i64, i64)> = match conn
                .query_row(
                    "SELECT a.root_id, a.is_offline, r.is_offline
                     FROM assets a JOIN library_roots r ON r.id = a.root_id WHERE a.id = ?1",
                    [&excl.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
            {
                Ok(v) => v,
                Err(e) => {
                    rollback_nas_trash_moves(&nas_moved);
                    return Err(e.into());
                }
            };
            if let Some((rid, a_off, r_off)) = row_root {
                if rid == nr.id && a_off == 0 && r_off == 0 {
                    let abs = std::path::PathBuf::from(&excl.abs_path);
                    crate::watcher::suppress_path(&abs);
                    match crate::sync::nas_trash::move_file_to_nas_trash(nas_dir, &excl.id, &abs) {
                        Ok(Some(dest)) => {
                            nas_moved.push((abs, dest));
                            nas_trashed_ids.insert(excl.id.clone());
                        }
                        Ok(None) => {
                            nas_trashed_ids.insert(excl.id.clone());
                        }
                        Err(e) => {
                            rollback_nas_trash_moves(&nas_moved);
                            return Err(e);
                        }
                    }
                }
            }
        }
    }

    let db_res: MiaoResult<(usize, usize, Vec<String>)> = (|| {
        let tx = conn.transaction()?;
        let plan = plan_delete_with_assets(&tx, id)?;

        let mut deleted_exclusive = 0usize;
        let mut deleted_exclusive_paths = Vec::new();
        if !plan.exclusive_assets.is_empty() {
            let exclusive_ids: Vec<String> =
                plan.exclusive_assets.iter().map(|e| e.id.clone()).collect();
            for chunk in exclusive_ids.chunks(SQL_IN_CHUNK) {
                let ph = in_placeholders(1, chunk.len());
                let binds: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|eid| eid as &dyn rusqlite::ToSql).collect();
                let mut stmt = tx.prepare(&format!(
                    "SELECT a.id, r.root_path, a.rel_path
                     FROM assets a JOIN library_roots r ON r.id = a.root_id
                     WHERE a.id IN ({ph}) AND a.is_offline = 0 AND r.is_offline = 0"
                ))?;
                for row in stmt.query_map(binds.as_slice(), |r| {
                    let (aid, rp, rel): (String, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
                    Ok((aid, join_root_rel(&rp, &rel)))
                })? {
                    let (aid, path_str) = row?;
                    if !nas_trashed_ids.contains(&aid) {
                        deleted_exclusive_paths.push(path_str);
                    }
                }
            }

            let affected_stacks =
                super::stacks::collect_stack_ids_for_assets(&tx, &exclusive_ids)?;
            super::fts::delete_rows(&tx, &exclusive_ids)?;
            let mut del_stmt = tx.prepare("DELETE FROM assets WHERE id = ?1")?;
            for eid in &exclusive_ids {
                deleted_exclusive += del_stmt.execute([eid])?;
            }
            super::stacks::repair_stacks(&tx, &affected_stacks, now_ms())?;
        }

        tx.execute("DELETE FROM folders WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok((deleted_exclusive, plan.shared_asset_count, deleted_exclusive_paths))
    })();

    let (deleted_exclusive, preserved_shared_assets, deleted_exclusive_paths) = match db_res {
        Ok(v) => v,
        Err(e) => {
            rollback_nas_trash_moves(&nas_moved);
            return Err(e);
        }
    };

    if deleted_exclusive > 0 {
        crate::color::index::invalidate_conn(conn);
        crate::vector::index::invalidate_conn(conn);
    }

    Ok(DeleteFolderWithAssetsResult {
        folder_id: id.to_string(),
        deleted_exclusive_assets: deleted_exclusive,
        preserved_shared_assets,
        deleted_exclusive_paths,
        relocated_shared_assets: 0,
        preserved_unmanaged_files: 0,
        cleanup_dirs: Vec::new(),
    })
}

fn normalize_hex_color(raw: &str) -> MiaoResult<String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let valid = hex.bytes().all(|b| b.is_ascii_hexdigit());
    let expanded = match hex.len() {
        3 if valid => hex.chars().flat_map(|c| [c, c]).collect::<String>(),
        6 if valid => hex.to_string(),
        _ => {
            return Err(MiaoError::InvalidArgs(format!(
                "无效的文件夹颜色格式：{trimmed}（需为 #RRGGBB）"
            )));
        }
    };
    Ok(format!("#{}", expanded.to_ascii_uppercase()))
}

/// 设置或清除文件夹图标颜色（`None` 或空串表示恢复默认无色）。
pub fn set_color(conn: &Connection, id: &str, color: Option<&str>) -> MiaoResult<Option<String>> {
    let normalized = color
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_hex_color)
        .transpose()?;
    let n = conn.execute(
        "UPDATE folders SET color = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, normalized.as_deref(), now_ms()],
    )?;
    ensure_found(n, id)?;
    Ok(normalized)
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;
