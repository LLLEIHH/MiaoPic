//! `folders` / `asset_folders`：多级文件夹与一图多分组。
//!
//! 设计要点（对应用户文档 6.1 的修正）：
//! - `folders.path` 是物化路径（如 `/f01/f08/`），体积小，支持 B-Tree 前缀索引
//! - `asset_folders` 维护 N:M，**不在 assets 表冗余 folder_path**
//! - 移动含 5 万张图的父目录时只改 `folders` 里 1 行 path，不触发素材全量写锁
//! - 一图多分组：一张图可同时归属多个文件夹
//!
//! 子树查询用 `path LIKE ?||'%'`，走 `idx_folders_path` 前缀索引。

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::fractional;
use super::migrate::now_ms;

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

const SELECT_COLS: &str = "id,parent_id,name,path,sort_order,color,icon,created_at,updated_at";

/// 新建文件夹。
///
/// `parent_id = None` 时创建在根层，path 为 `/`。否则继承父路径。
pub fn create(
    conn: &Connection,
    parent_id: Option<&str>,
    name: &str,
) -> MiaoResult<Folder> {
    let name = name.trim();
    if name.is_empty() {
        return Err(MiaoError::InvalidArgs("文件夹名称不得为空".into()));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(MiaoError::InvalidArgs(
            "文件夹名称不得包含路径分隔符".into(),
        ));
    }

    let parent_path = match parent_id {
        None => "/".to_string(),
        Some(pid) => {
            let parent = get(conn, pid)?
                .ok_or_else(|| MiaoError::AssetNotFound(format!("父文件夹 {pid} 不存在")))?;
            parent.path
        }
    };

    let id = crate::db::ids::new_id();
    let path = format!("{parent_path}{id}/");
    let sort_order = next_sort_order(conn, parent_id)?;
    let now = now_ms();

    conn.execute(
        "INSERT INTO folders (id,parent_id,name,path,sort_order,color,icon,created_at,updated_at,hlc_ts)
         VALUES (?1,?2,?3,?4,?5,NULL,NULL,?6,?6,'')",
        params![id, parent_id, name, path, sort_order, now],
    )
    .map_err(map_err)?;

    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建文件夹后读取失败".into()))
}

/// 计算同级的下一个 sort_order（追加到末尾）。
fn next_sort_order(conn: &Connection, parent_id: Option<&str>) -> MiaoResult<String> {
    let last: Option<String> = match parent_id {
        None => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id IS NULL ORDER BY sort_order DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional(),
        Some(pid) => conn
            .query_row(
                "SELECT sort_order FROM folders WHERE parent_id = ?1 ORDER BY sort_order DESC LIMIT 1",
                [pid],
                |r| r.get(0),
            )
            .optional(),
    }
    .map_err(map_err)?;

    fractional::between(last.as_deref(), None)
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<Folder>> {
    conn.query_row(
        &format!("SELECT {SELECT_COLS} FROM folders WHERE id = ?1"),
        [id],
        row_to_folder,
    )
    .optional()
    .map_err(map_err)
}

/// 列出某层子文件夹（`parent_id = None` 表示根层），按 sort_order 升序。
pub fn list_children(conn: &Connection, parent_id: Option<&str>) -> MiaoResult<Vec<Folder>> {
    let sql = format!(
        "SELECT {SELECT_COLS} FROM folders WHERE {} ORDER BY sort_order ASC",
        if parent_id.is_some() {
            "parent_id = ?1"
        } else {
            "parent_id IS NULL"
        }
    );
    let mut stmt = conn.prepare(&sql).map_err(map_err)?;

    let rows = match parent_id {
        None => stmt.query_map([], row_to_folder).map_err(map_err)?,
        Some(pid) => stmt.query_map([pid], row_to_folder).map_err(map_err)?,
    };

    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 列出全部文件夹。
pub fn list_all(conn: &Connection) -> MiaoResult<Vec<Folder>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SELECT_COLS} FROM folders ORDER BY path ASC"
        ))
        .map_err(map_err)?;
    let rows = stmt.query_map([], row_to_folder).map_err(map_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 查询某文件夹及其所有子孙（含自身）。
///
/// 采用 **范围查询** `path >= prefix AND path < prefix_upper`，而不是
/// `LIKE prefix || '%'`。原因：SQLite 对 `LIKE ?` 形式的绑定参数无法使用
/// 前缀索引（实测走 `SCAN`），而范围查询稳定命中 `idx_folders_path`。
///
/// 上界取法：把前缀最后一个字符 `'/'`(0x2F) 换成 `'0'`(0x30)，
/// 即比所有 `/xx/...` 都大的最小前缀，保证覆盖整个子树且不越界。
pub fn descendants(conn: &Connection, id: &str) -> MiaoResult<Vec<Folder>> {
    let folder = get(conn, id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;

    let (lower, upper) = path_range(&folder.path);

    let mut stmt = conn
        .prepare(&format!(
            "SELECT {SELECT_COLS} FROM folders
             WHERE path >= ?1 AND path < ?2
             ORDER BY path ASC"
        ))
        .map_err(map_err)?;
    let rows = stmt
        .query_map(params![lower, upper], row_to_folder)
        .map_err(map_err)?;

    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 由物化路径前缀算出可走索引的闭开区间 `[lower, upper)`。
///
/// `"/f01/"` → `("/f01/", "/f010")`
///
/// 原理：物化路径恒以 `/` 结尾。把末位 `'/'`（ASCII 0x2F）换成 `'0'`（0x30），
/// 得到比所有 `/xx/...` 都大的最小上界，从而精确覆盖整棵子树而不越界。
fn path_range(prefix: &str) -> (String, String) {
    let lower = prefix.to_string();

    let upper = if let Some(stem) = prefix.strip_suffix('/') {
        // "/f01/" -> "/f01" + '0' = "/f010"
        format!("{stem}0")
    } else {
        // 非预期形态（正常都以 '/' 结尾）：退化为追加最大字符保证覆盖
        format!("{prefix}\u{10FFFF}")
    };

    (lower, upper)
}

/// 重命名（不改 path，path 基于 id 与层级结构）。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err(MiaoError::InvalidArgs("文件夹名称不得为空".into()));
    }
    if new_name.contains('/') || new_name.contains('\\') {
        return Err(MiaoError::InvalidArgs(
            "文件夹名称不得包含路径分隔符".into(),
        ));
    }

    let n = conn
        .execute(
            "UPDATE folders SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, new_name, now_ms()],
        )
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")));
    }
    Ok(())
}

/// 移动文件夹到新父节点。
///
/// 关键性能点：对整棵子树**批量改写 path 前缀**（一条 UPDATE），
/// 而不是逐条素材更新。素材只通过 asset_folders 关联，无需任何改动。
pub fn move_to(conn: &mut Connection, id: &str, new_parent_id: Option<&str>) -> MiaoResult<()> {
    let folder =
        get(conn, id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;

    if new_parent_id == Some(id) {
        return Err(MiaoError::InvalidArgs("不能把文件夹移动到自身".into()));
    }

    // 禁止移动到自己的子孙中（会形成环）
    if let Some(pid) = new_parent_id {
        let parent = get(conn, pid)?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("目标父文件夹 {pid} 不存在")))?;
        if parent.path.starts_with(&folder.path) {
            return Err(MiaoError::InvalidArgs(
                "不能把文件夹移动到自己的子孙目录中".into(),
            ));
        }
    }

    let new_parent_path = match new_parent_id {
        None => "/".to_string(),
        Some(pid) => get(conn, pid)?.map(|p| p.path).unwrap_or_else(|| "/".into()),
    };

    let old_prefix = folder.path.clone();
    let new_prefix = format!("{new_parent_path}{id}/");

    if old_prefix == new_prefix {
        return Ok(());
    }

    let now = now_ms();
    let tx = conn.transaction().map_err(map_err)?;

    // 1) 改自身的 parent_id 与 path
    tx.execute(
        "UPDATE folders SET parent_id = ?2, path = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, new_parent_id, new_prefix, now],
    )
    .map_err(map_err)?;

    // 2) 子树 path 前缀批量替换（使用范围区间命中 idx_folders_path 索引，替代全表扫描 LIKE）
    let (old_lower, old_upper) = path_range(&old_prefix);
    tx.execute(
        "UPDATE folders
         SET path = ?2 || SUBSTR(path, ?3 + 1), updated_at = ?4
         WHERE id != ?1 AND path >= ?5 AND path < ?6",
        params![
            id,
            new_prefix,
            old_prefix.chars().count() as i64,
            now,
            old_lower,
            old_upper
        ],
    )
    .map_err(map_err)?;

    tx.commit().map_err(map_err)?;
    Ok(())
}

/// 删除文件夹。因 `ON DELETE CASCADE`，其子文件夹与关联关系会一并删除；
/// **素材本身不受影响**（asset_folders 级联删除关联行，assets 保留）。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    let n = conn
        .execute("DELETE FROM folders WHERE id = ?1", [id])
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")));
    }
    Ok(())
}

/// 把素材加入文件夹（N:M，一图可多分组）。重复加入是幂等的；整批包裹在单 `SAVEPOINT` 事务内执行。
pub fn assign_assets(conn: &Connection, folder_id: &str, asset_ids: &[String]) -> MiaoResult<usize> {
    if get(conn, folder_id)?.is_none() {
        return Err(MiaoError::AssetNotFound(format!(
            "文件夹 {folder_id} 不存在"
        )));
    }
    if asset_ids.is_empty() {
        return Ok(0);
    }

    let now = now_ms();
    conn.execute_batch("SAVEPOINT sp_folder_assign")
        .map_err(map_err)?;
    let res = (|| -> MiaoResult<usize> {
        let mut inserted = 0usize;
        let mut stmt = conn
            .prepare_cached(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
            )
            .map_err(map_err)?;

        for aid in asset_ids {
            inserted += stmt
                .execute(params![aid, folder_id, now])
                .map_err(map_err)?;
        }
        Ok(inserted)
    })();

    match res {
        Ok(n) => {
            conn.execute_batch("RELEASE SAVEPOINT sp_folder_assign")
                .map_err(map_err)?;
            Ok(n)
        }
        Err(e) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT sp_folder_assign; RELEASE SAVEPOINT sp_folder_assign",
            );
            Err(e)
        }
    }
}

/// 从文件夹批量移除素材（包裹在单 `SAVEPOINT` 事务内按 400 分片删除）。
pub fn unassign_assets(
    conn: &Connection,
    folder_id: &str,
    asset_ids: &[String],
) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    conn.execute_batch("SAVEPOINT sp_folder_unassign")
        .map_err(map_err)?;
    let res = (|| -> MiaoResult<usize> {
        let mut removed = 0usize;
        for chunk in asset_ids.chunks(400) {
            let ph = (2..=(chunk.len() + 1))
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "DELETE FROM asset_folders WHERE folder_id = ?1 AND asset_id IN ({ph})"
            );
            let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 1);
            binds.push(&folder_id);
            for aid in chunk {
                binds.push(aid);
            }
            removed += conn.execute(&sql, binds.as_slice()).map_err(map_err)?;
        }
        Ok(removed)
    })();

    match res {
        Ok(n) => {
            conn.execute_batch("RELEASE SAVEPOINT sp_folder_unassign")
                .map_err(map_err)?;
            Ok(n)
        }
        Err(e) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO SAVEPOINT sp_folder_unassign; RELEASE SAVEPOINT sp_folder_unassign",
            );
            Err(e)
        }
    }
}

/// 查询素材所属的全部文件夹 ID（用于"一图多分组"展示）。
pub fn folders_of_asset(conn: &Connection, asset_id: &str) -> MiaoResult<Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT af.folder_id FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             WHERE af.asset_id = ?1 ORDER BY f.path ASC",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([asset_id], |r| r.get::<_, String>(0))
        .map_err(map_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 统计文件夹内直接关联的未进回收站素材数（不含子文件夹）。
pub fn asset_count(conn: &Connection, folder_id: &str) -> MiaoResult<i64> {
    conn.query_row(
        "SELECT COUNT(*)
         FROM asset_folders af
         JOIN assets a ON a.id = af.asset_id
         WHERE af.folder_id = ?1 AND a.is_trashed = 0",
        [folder_id],
        |r| r.get(0),
    )
    .map_err(map_err)
}

/// 统计文件夹及其所有子孙的未进回收站素材数（去重）。
///
/// 与 [`descendants`] 一致，用范围查询命中 `idx_folders_path`。
pub fn asset_count_recursive(conn: &Connection, folder_id: &str) -> MiaoResult<i64> {
    let folder = get(conn, folder_id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {folder_id} 不存在")))?;

    let (lower, upper) = path_range(&folder.path);

    conn.query_row(
        "SELECT COUNT(DISTINCT af.asset_id)
         FROM folders f
         JOIN asset_folders af ON af.folder_id = f.id
         JOIN assets a ON a.id = af.asset_id
         WHERE f.path >= ?1 AND f.path < ?2 AND a.is_trashed = 0",
        params![lower, upper],
        |r| r.get(0),
    )
    .map_err(map_err)
}

/// 解散文件夹预检结果（供二次确认弹窗展示影响范围）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderDissolvePlan {
    pub folder_id: String,
    pub folder_name: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub direct_child_folder_count: usize,
    pub direct_asset_count: usize,
    pub uncategorized_asset_count: usize,
}

/// 预检解散文件夹的影响范围（只读，不改动任何数据）。
pub fn plan_dissolve(conn: &Connection, id: &str) -> MiaoResult<FolderDissolvePlan> {
    let folder =
        get(conn, id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;
    let parent_name = match folder.parent_id.as_deref() {
        None => None,
        Some(pid) => get(conn, pid)?.map(|p| p.name),
    };

    let direct_child_folder_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM folders WHERE parent_id = ?1",
            [id],
            |r| r.get(0),
        )
        .map_err(map_err)?;

    let direct_asset_count: i64 = conn
        .query_row(
            "SELECT COUNT(*)
             FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE af.folder_id = ?1 AND a.is_trashed = 0",
            [id],
            |r| r.get(0),
        )
        .map_err(map_err)?;

    let uncategorized_asset_count: i64 = if folder.parent_id.is_none() {
        conn.query_row(
            "SELECT COUNT(*)
             FROM asset_folders af
             JOIN assets a ON a.id = af.asset_id
             WHERE af.folder_id = ?1 AND a.is_trashed = 0
               AND NOT EXISTS (
                   SELECT 1 FROM asset_folders af2
                   WHERE af2.asset_id = af.asset_id AND af2.folder_id != ?1
               )",
            [id],
            |r| r.get(0),
        )
        .map_err(map_err)?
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

/// 解散文件夹结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DissolveFolderResult {
    pub folder_id: String,
    pub parent_id: Option<String>,
    /// 上移到父级（或根级）的直接子文件夹数量
    pub moved_children: usize,
    /// 移入上一级文件夹的素材数量（若在根目录解散则为 0）
    pub moved_assets: usize,
    /// 解散后不再属于任何文件夹、自动进入「未分类」的素材数量
    pub uncategorized_assets: usize,
}

/// 解散文件夹：把该文件夹的直接子文件夹与直接素材移到上一级文件夹，随后删除该文件夹本身；
/// 若当前文件夹位于根目录，则子文件夹上移至根目录，且解散后不再归属任何文件夹的素材自动进入「未分类」。
pub fn dissolve(conn: &mut Connection, id: &str) -> MiaoResult<DissolveFolderResult> {
    let folder =
        get(conn, id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;
    let parent_id = folder.parent_id.clone();
    let parent_path = match parent_id.as_deref() {
        None => "/".to_string(),
        Some(pid) => get(conn, pid)?.map(|p| p.path).unwrap_or_else(|| "/".into()),
    };

    let (lower, upper) = path_range(&folder.path);
    let now = now_ms();
    let tx = conn.transaction().map_err(map_err)?;

    let direct_asset_ids: Vec<String> = {
        let mut stmt = tx
            .prepare("SELECT asset_id FROM asset_folders WHERE folder_id = ?1")
            .map_err(map_err)?;
        let rows = stmt
            .query_map([id], |r| r.get::<_, String>(0))
            .map_err(map_err)?;
        let mut ids = Vec::new();
        for r in rows {
            ids.push(r.map_err(map_err)?);
        }
        ids
    };

    let moved_children = tx
        .execute(
            "UPDATE folders SET parent_id = ?2, updated_at = ?3 WHERE parent_id = ?1",
            params![id, parent_id, now],
        )
        .map_err(map_err)?;

    tx.execute(
        "UPDATE folders
         SET path = ?1 || SUBSTR(path, ?2 + 1), updated_at = ?3
         WHERE id != ?4 AND path >= ?5 AND path < ?6",
        params![
            parent_path,
            folder.path.len() as i64,
            now,
            id,
            lower,
            upper
        ],
    )
    .map_err(map_err)?;

    let mut moved_assets = 0usize;
    if let Some(pid) = parent_id.as_deref() {
        moved_assets = tx
            .execute(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                 SELECT asset_id, ?2, ?3 FROM asset_folders WHERE folder_id = ?1",
                params![id, pid, now],
            )
            .map_err(map_err)?;
    }

    tx.execute("DELETE FROM folders WHERE id = ?1", [id])
        .map_err(map_err)?;

    let mut uncategorized_assets = 0usize;
    if parent_id.is_none() && !direct_asset_ids.is_empty() {
        for chunk in direct_asset_ids.chunks(400) {
            let ph = (1..=chunk.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");
            let binds: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|aid| aid as &dyn rusqlite::ToSql).collect();
            let cnt: i64 = tx
                .query_row(
                    &format!(
                        "SELECT COUNT(*)
                         FROM assets a
                         WHERE a.is_trashed = 0
                           AND a.id IN ({ph})
                           AND NOT EXISTS (
                               SELECT 1 FROM asset_folders af WHERE af.asset_id = a.id
                           )"
                    ),
                    binds.as_slice(),
                    |r| r.get(0),
                )
                .map_err(map_err)?;
            uncategorized_assets += cnt.max(0) as usize;
        }
    }

    tx.commit().map_err(map_err)?;

    Ok(DissolveFolderResult {
        folder_id: id.to_string(),
        parent_id,
        moved_children,
        moved_assets,
        uncategorized_assets,
    })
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
}

/// 预检「删除文件夹（删除素材）」的影响范围：区分仅属于该文件夹（及子树）的独占素材与同时属于其他文件夹的共享素材。
pub fn plan_delete_with_assets(conn: &Connection, id: &str) -> MiaoResult<FolderDeleteAssetsPlan> {
    let folder =
        get(conn, id)?.ok_or_else(|| MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")))?;
    let (lower, upper) = path_range(&folder.path);

    let subtree_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM folders WHERE path >= ?1 AND path < ?2",
            params![lower, upper],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    let subfolder_count = subtree_count.saturating_sub(1) as usize;

    let mut exclusive_assets = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT a.id, r.root_path, a.rel_path
                 FROM asset_folders af
                 JOIN folders f ON f.id = af.folder_id
                 JOIN assets a ON a.id = af.asset_id
                 JOIN library_roots r ON r.id = a.root_id
                 WHERE f.path >= ?1 AND f.path < ?2
                   AND a.is_trashed = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM asset_folders af2
                       JOIN folders f2 ON f2.id = af2.folder_id
                       WHERE af2.asset_id = af.asset_id
                         AND NOT (f2.path >= ?1 AND f2.path < ?2)
                   )",
            )
            .map_err(map_err)?;
        let rows = stmt
            .query_map(params![lower, upper], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(map_err)?;
        for row in rows {
            let (aid, root_path, rel_path) = row.map_err(map_err)?;
            let abs_path = if rel_path.is_empty() {
                root_path
            } else {
                format!("{}/{}", root_path.trim_end_matches(['/', '\\']), rel_path)
            };
            exclusive_assets.push(ExclusiveAssetEntry { id: aid, abs_path });
        }
    }

    let shared_asset_count: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT af.asset_id)
             FROM asset_folders af
             JOIN folders f ON f.id = af.folder_id
             JOIN assets a ON a.id = af.asset_id
             WHERE f.path >= ?1 AND f.path < ?2
               AND a.is_trashed = 0
               AND EXISTS (
                   SELECT 1 FROM asset_folders af2
                   JOIN folders f2 ON f2.id = af2.folder_id
                   WHERE af2.asset_id = af.asset_id
                     AND NOT (f2.path >= ?1 AND f2.path < ?2)
               )",
            params![lower, upper],
            |r| r.get(0),
        )
        .map_err(map_err)?;

    Ok(FolderDeleteAssetsPlan {
        folder_id: folder.id,
        folder_name: folder.name,
        subfolder_count,
        exclusive_assets,
        shared_asset_count: shared_asset_count.max(0) as usize,
    })
}

/// 「删除文件夹（删除素材）」执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteFolderWithAssetsResult {
    pub folder_id: String,
    pub deleted_exclusive_assets: usize,
    pub preserved_shared_assets: usize,
}

/// 执行「删除文件夹（删除素材）」数据库事务：删除独占素材记录并移除目标文件夹，共享素材在其他文件夹中保留不动。
pub fn delete_with_exclusive_assets(
    conn: &mut Connection,
    id: &str,
) -> MiaoResult<DeleteFolderWithAssetsResult> {
    let plan = plan_delete_with_assets(conn, id)?;
    let tx = conn.transaction().map_err(map_err)?;

    let mut deleted_exclusive = 0usize;
    if !plan.exclusive_assets.is_empty() {
        let exclusive_ids: Vec<String> = plan.exclusive_assets.iter().map(|e| e.id.clone()).collect();
        super::fts::delete_rows(&tx, &exclusive_ids)?;
        let mut del_stmt = tx
            .prepare("DELETE FROM assets WHERE id = ?1")
            .map_err(map_err)?;
        for entry in &plan.exclusive_assets {
            deleted_exclusive += del_stmt.execute([&entry.id]).map_err(map_err)?;
        }
    }

    tx.execute("DELETE FROM folders WHERE id = ?1", [id])
        .map_err(map_err)?;

    tx.commit().map_err(map_err)?;

    Ok(DeleteFolderWithAssetsResult {
        folder_id: id.to_string(),
        deleted_exclusive_assets: deleted_exclusive,
        preserved_shared_assets: plan.shared_asset_count,
    })
}

/// 校验并规范化十六进制颜色字符串（支持 `#RGB` / `#RRGGBB`，统一转为大写 `#RRGGBB`）。
fn normalize_hex_color(raw: &str) -> MiaoResult<String> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let expanded = match hex.len() {
        3 if hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            let mut out = String::with_capacity(6);
            for ch in hex.chars() {
                out.push(ch);
                out.push(ch);
            }
            out
        }
        6 if hex.bytes().all(|b| b.is_ascii_hexdigit()) => hex.to_string(),
        _ => {
            return Err(MiaoError::InvalidArgs(format!(
                "无效的文件夹颜色格式：{trimmed}（需为 #RRGGBB）"
            )));
        }
    };
    Ok(format!("#{}", expanded.to_ascii_uppercase()))
}

/// 设置或清除文件夹图标颜色（`None` 或空串表示恢复默认无色）。
pub fn set_color(
    conn: &Connection,
    id: &str,
    color: Option<&str>,
) -> MiaoResult<Option<String>> {
    let normalized = match color.map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => Some(normalize_hex_color(raw)?),
    };
    let n = conn
        .execute(
            "UPDATE folders SET color = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, normalized.as_deref(), now_ms()],
        )
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("文件夹 {id} 不存在")));
    }
    Ok(normalized)
}

fn map_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "folders_tests.rs"]
mod tests;