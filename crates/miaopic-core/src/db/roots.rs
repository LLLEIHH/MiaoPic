//! `library_roots`（素材库根目录 / 卷）CRUD 与离线卷探测。
//!
//! 离线卷不可达时只写 `is_offline = 1`，绝不删除元数据。

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 存储模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootMode {
    /// 托管库：文件被导入接管，库存相对路径，支持跨端同步
    Managed,
    /// 本地索引：监听原目录，不移动文件
    Indexed,
}

impl RootMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RootMode::Managed => "managed",
            RootMode::Indexed => "indexed",
        }
    }

    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "managed" => Ok(RootMode::Managed),
            "indexed" => Ok(RootMode::Indexed),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知存储模式 {other:?}，只允许 managed / indexed"
            ))),
        }
    }
}

/// 一条根目录记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRoot {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub volume_id: Option<String>,
    pub mode: RootMode,
    pub is_offline: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 新建根目录的参数。
#[derive(Debug, Clone)]
pub struct NewLibraryRoot<'a> {
    pub name: &'a str,
    pub root_path: &'a str,
    pub volume_id: Option<&'a str>,
    pub mode: RootMode,
}

/// 一次可达性探测的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfflineScan {
    pub online: usize,
    pub offline: usize,
    pub newly_offline: usize,
    pub recovered: usize,
    pub offline_roots: Vec<LibraryRoot>,
}

const SELECT_COLS: &str = "id,name,root_path,volume_id,mode,is_offline,created_at,updated_at";

fn row_to_root(r: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRoot> {
    let mode_str: String = r.get("mode")?;
    Ok(LibraryRoot {
        id: r.get("id")?,
        name: r.get("name")?,
        root_path: r.get("root_path")?,
        volume_id: r.get("volume_id")?,
        mode: if mode_str == "indexed" { RootMode::Indexed } else { RootMode::Managed },
        is_offline: r.get::<_, i64>("is_offline")? == 1,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

fn ensure_found(n: usize, id: &str) -> MiaoResult<()> {
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }
    Ok(())
}

fn set_root_and_assets_offline(
    conn: &Connection,
    id: &str,
    offline: bool,
    now: i64,
) -> MiaoResult<()> {
    let flag = i64::from(offline);
    conn.execute(
        "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, flag, now],
    )?;
    conn.execute(
        "UPDATE assets SET is_offline = ?2, updated_at = ?3 WHERE root_id = ?1",
        params![id, flag, now],
    )?;
    Ok(())
}

/// 新建根目录，返回完整记录。
pub fn create(conn: &Connection, new: NewLibraryRoot<'_>) -> MiaoResult<LibraryRoot> {
    if new.name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    if new.root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录路径不得为空".into()));
    }
    let id = super::ids::new_id();
    let now = now_ms();
    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6)",
        params![id, new.name, new.root_path, new.volume_id, new.mode.as_str(), now],
    )?;
    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建根目录后读取失败".into()))
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<LibraryRoot>> {
    Ok(conn
        .query_row(
            &format!("SELECT {SELECT_COLS} FROM library_roots WHERE id = ?1"),
            [id],
            row_to_root,
        )
        .optional()?)
}

/// 列出全部根目录（按创建时间升序）。
pub fn list(conn: &Connection) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt =
        conn.prepare(&format!("SELECT {SELECT_COLS} FROM library_roots ORDER BY created_at ASC"))?;
    let rows = stmt.query_map([], row_to_root)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 列出指定离线状态的根目录。
pub fn list_by_offline(conn: &Connection, offline: bool) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SELECT_COLS} FROM library_roots WHERE is_offline = ?1 ORDER BY created_at ASC"
    ))?;
    let rows = stmt.query_map([i64::from(offline)], row_to_root)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// 重命名。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    if new_name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    let n = conn.execute(
        "UPDATE library_roots SET name = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, new_name, now_ms()],
    )?;
    ensure_found(n, id)
}

/// 标记离线状态（绝不删除数据）。
pub fn set_offline(conn: &Connection, id: &str, offline: bool) -> MiaoResult<()> {
    let n = conn.execute(
        "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, i64::from(offline), now_ms()],
    )?;
    ensure_found(n, id)
}

/// 一键重定位根目录：改写 `root_path` 并清除根与旗下素材的离线标记，返回受影响素材数。
pub fn relocate(conn: &mut Connection, id: &str, new_root_path: &str) -> MiaoResult<usize> {
    if new_root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("新根目录路径不得为空".into()));
    }
    let exists: i64 =
        conn.query_row("SELECT COUNT(*) FROM library_roots WHERE id = ?1", [id], |r| r.get(0))?;
    if exists == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }

    let tx = conn.transaction()?;
    let now = now_ms();
    tx.execute(
        "UPDATE library_roots SET root_path = ?2, is_offline = 0, updated_at = ?3 WHERE id = ?1",
        params![id, new_root_path, now],
    )?;
    let affected = tx.execute(
        "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE root_id = ?1",
        params![id, now],
    )?;
    tx.commit()?;
    Ok(affected)
}

/// 删除根目录（旗下仍有素材时拒绝删除）。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {
    let asset_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM assets WHERE root_id = ?1", [id], |r| r.get(0))?;
    if asset_count > 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "根目录 {id} 下仍有 {asset_count} 个素材，请先移除或迁移"
        )));
    }
    ensure_found(conn.execute("DELETE FROM library_roots WHERE id = ?1", [id])?, id)
}

fn is_reachable(root_path: &str) -> bool {
    !root_path.trim().is_empty() && Path::new(root_path).is_dir()
}

/// 纯文件系统可达性探测（不持有任何数据库连接或事务），返回扫描结果与发生变化的 `(root_id, is_offline)` 列表。
pub fn probe_roots_reachability(all: Vec<LibraryRoot>) -> (OfflineScan, Vec<(String, bool)>) {
    let mut scan = OfflineScan::default();
    let mut changes = Vec::new();

    for mut root in all {
        let reachable = is_reachable(&root.root_path);
        if reachable {
            if root.is_offline {
                scan.recovered += 1;
                changes.push((root.id.clone(), false));
            }
            scan.online += 1;
        } else {
            if !root.is_offline {
                scan.newly_offline += 1;
                changes.push((root.id.clone(), true));
            }
            scan.offline += 1;
            root.is_offline = true;
            scan.offline_roots.push(root);
        }
    }

    (scan, changes)
}

/// 仅当存在离线状态变更时开启短写事务批量落库。
pub fn apply_offline_changes(conn: &mut Connection, changes: &[(String, bool)]) -> MiaoResult<()> {
    if changes.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let now = now_ms();
    for (id, offline) in changes {
        set_root_and_assets_offline(&tx, id, *offline, now)?;
    }
    tx.commit()?;
    Ok(())
}

/// 探测全部根目录的可达性，并把结果写回 `is_offline`（绝不删除元数据）。
///
/// 先读取根目录列表（无活跃写事务），再在事务外执行磁盘/SMB 可达性探测，
/// 仅当任一根目录离线状态发生变化时才开启短事务写入。
pub fn refresh_offline(conn: &mut Connection) -> MiaoResult<OfflineScan> {
    let all = list(conn)?;
    let (scan, changes) = probe_roots_reachability(all);
    apply_offline_changes(conn, &changes)?;
    Ok(scan)
}

/// 连接池版本：短 RO 读取根列表 → 释放全部 DB 锁执行磁盘/SMB 探测 → 仅状态变化时短 RW 事务落库。
pub fn refresh_offline_pooled(db_path: &Path) -> MiaoResult<OfflineScan> {
    let all = super::pool::with_ro(db_path, |db| list(db.conn()))?;
    let (scan, changes) = probe_roots_reachability(all);
    if !changes.is_empty() {
        super::pool::with_rw(db_path, |db| apply_offline_changes(db.conn_mut(), &changes))?;
    }
    Ok(scan)
}

/// 探测单个根目录并更新其离线标记。
pub fn refresh_one(conn: &Connection, id: &str) -> MiaoResult<bool> {
    let root = get(conn, id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("根目录 {id} 不存在")))?;
    let reachable = is_reachable(&root.root_path);
    set_root_and_assets_offline(conn, id, !reachable, now_ms())?;
    Ok(reachable)
}

/// 判断某个根目录路径是否可达（预校验用，不写库）。
pub fn path_reachable(root_path: &str) -> bool {
    is_reachable(root_path)
}

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;
