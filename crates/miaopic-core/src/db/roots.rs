//! `library_roots`（素材库根目录 / 卷）CRUD。
//!
//! 承担三种职责：
//! - 托管库（managed）与本地索引库（indexed）的根目录登记
//! - 离线卷保护：卷不可达只标 `is_offline = 1`，**绝不删除元数据**
//! - 一键 Relocate Root：改动 root_path 并清空离线标记

use rusqlite::{params, Connection, OptionalExtension};

use std::path::Path;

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

fn row_to_root(r: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryRoot> {
    let mode_str: String = r.get("mode")?;
    let mode = match mode_str.as_str() {
        "indexed" => RootMode::Indexed,
        _ => RootMode::Managed,
    };
    Ok(LibraryRoot {
        id: r.get("id")?,
        name: r.get("name")?,
        root_path: r.get("root_path")?,
        volume_id: r.get("volume_id")?,
        mode,
        is_offline: r.get::<_, i64>("is_offline")? == 1,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
    })
}

/// 新建根目录，返回完整记录。
pub fn create(conn: &Connection, new: NewLibraryRoot<'_>) -> MiaoResult<LibraryRoot> {
    if new.name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    if new.root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录路径不得为空".into()));
    }

    let id = crate::db::ids::new_id();
    let now = now_ms();

    conn.execute(
        "INSERT INTO library_roots
         (id, name, root_path, volume_id, mode, is_offline, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?6)",
        params![
            id,
            new.name,
            new.root_path,
            new.volume_id,
            new.mode.as_str(),
            now
        ],
    )
    .map_err(map_err)?;

    get(conn, &id)?.ok_or_else(|| MiaoError::Unknown("新建根目录后读取失败".into()))
}

/// 按 ID 读取。
pub fn get(conn: &Connection, id: &str) -> MiaoResult<Option<LibraryRoot>> {
    conn.query_row(
        "SELECT id,name,root_path,volume_id,mode,is_offline,created_at,updated_at
         FROM library_roots WHERE id = ?1",
        [id],
        row_to_root,
    )
    .optional()
    .map_err(map_err)
}

/// 列出全部根目录（按创建时间升序）。
pub fn list(conn: &Connection) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt = conn
        .prepare(
            "SELECT id,name,root_path,volume_id,mode,is_offline,created_at,updated_at
             FROM library_roots ORDER BY created_at ASC",
        )
        .map_err(map_err)?;
    let rows = stmt.query_map([], row_to_root).map_err(map_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 列出指定离线状态的根目录。
pub fn list_by_offline(conn: &Connection, offline: bool) -> MiaoResult<Vec<LibraryRoot>> {
    let mut stmt = conn
        .prepare(
            "SELECT id,name,root_path,volume_id,mode,is_offline,created_at,updated_at
             FROM library_roots WHERE is_offline = ?1 ORDER BY created_at ASC",
        )
        .map_err(map_err)?;
    let rows = stmt
        .query_map([i64::from(offline)], row_to_root)
        .map_err(map_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(map_err)?);
    }
    Ok(out)
}

/// 重命名。
pub fn rename(conn: &Connection, id: &str, new_name: &str) -> MiaoResult<()> {
    if new_name.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("根目录名称不得为空".into()));
    }
    let n = conn
        .execute(
            "UPDATE library_roots SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, new_name, now_ms()],
        )
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }
    Ok(())
}

/// 标记离线状态。**离线时不删任何数据**。
pub fn set_offline(conn: &Connection, id: &str, offline: bool) -> MiaoResult<()> {
    let n = conn
        .execute(
            "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, i64::from(offline), now_ms()],
        )
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }
    Ok(())
}

/// 一键重定位根目录：改写 root_path 并清除离线标记。
///
/// 返回受影响的素材条数（用于前端提示"已重新绑定 N 个素材"）。
pub fn relocate(conn: &mut Connection, id: &str, new_root_path: &str) -> MiaoResult<usize> {
    if new_root_path.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("新根目录路径不得为空".into()));
    }

    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM library_roots WHERE id = ?1",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .map_err(map_err)?
        > 0;
    if !exists {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }

    let tx = conn.transaction().map_err(map_err)?;
    let now = now_ms();
    tx.execute(
        "UPDATE library_roots SET root_path = ?2, is_offline = 0, updated_at = ?3 WHERE id = ?1",
        params![id, new_root_path, now],
    )
    .map_err(map_err)?;

    // 该根下的素材也一并解除离线标记
    let affected = tx
        .execute(
            "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE root_id = ?1",
            params![id, now],
        )
        .map_err(map_err)?;

    tx.commit().map_err(map_err)?;
    Ok(affected)
}

/// 删除根目录。
///
/// `assets.root_id` 是 `ON DELETE RESTRICT`，仍有素材时拒绝删除并给出可读原因，
/// 避免误删带走整库元数据。
pub fn delete(conn: &Connection, id: &str) -> MiaoResult<()> {    let asset_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE root_id = ?1",
            [id],
            |r| r.get(0),
        )
        .map_err(map_err)?;
    if asset_count > 0 {
        return Err(MiaoError::InvalidArgs(format!(
            "根目录 {id} 下仍有 {asset_count} 个素材，请先移除或迁移"
        )));
    }

    let n = conn
        .execute("DELETE FROM library_roots WHERE id = ?1", [id])
        .map_err(map_err)?;
    if n == 0 {
        return Err(MiaoError::AssetNotFound(format!("根目录 {id} 不存在")));
    }
    Ok(())
}

fn map_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

// ===========================================================================
// 离线卷探测（Step 1.2：TODO-IMPORT-10 的调用方）
// ===========================================================================

/// 一次可达性探测的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfflineScan {
    /// 探测后仍处于在线的根目录数
    pub online: usize,
    /// 探测后处于离线的根目录数（含本来就是离线的）
    pub offline: usize,
    /// 本次由在线变为离线的根目录数
    pub newly_offline: usize,
    /// 本次由离线恢复为在线的根目录数
    pub recovered: usize,
    /// 离线根目录清单（前端据此画角标）
    pub offline_roots: Vec<LibraryRoot>,
}

/// 判断一个根目录路径当前是否可达。
///
/// 用 `is_dir()` 而不是 `exists()`：外接盘未插时 `exists()` 也返回 false，
/// 但路径被同名文件占用时 `exists()` 会返回 true —— 那种情况同样不可用。
fn is_reachable(root_path: &str) -> bool {
    !root_path.trim().is_empty() && Path::new(root_path).is_dir()
}

/// 探测全部根目录的可达性，并把结果写回 `is_offline`。
///
/// ## 为什么放在 `roots.rs` 而不是更高层
///
/// 它只读写 `library_roots` 与 `assets` 两张表，不涉及任何 IPC / UI 概念，
/// 属于纯粹的数据层职责。主进程只在「打开库」与「用户点重试」时调用一次。
///
/// ## 绝不删除
///
/// 不可达只写 `is_offline = 1`。AGENTS.md 四.1 明确要求「绝不在卷离线时
/// 删除元数据」——用户可能只是暂时拔掉移动硬盘。
pub fn refresh_offline(conn: &mut Connection) -> MiaoResult<OfflineScan> {
    let all = list(conn)?;
    let mut scan = OfflineScan::default();

    let tx = conn.transaction().map_err(map_err)?;
    let now = now_ms();

    for root in all {
        let reachable = is_reachable(&root.root_path);

        if reachable {
            if root.is_offline {
                scan.recovered += 1;
                tx.execute(
                    "UPDATE library_roots SET is_offline = 0, updated_at = ?2 WHERE id = ?1",
                    params![root.id, now],
                )
                .map_err(map_err)?;
                // 该根下的素材也一并解除离线标记：卷回来了，
                // 文件通常也都在（若个别确实缺失，下次打开时才暴露）
                tx.execute(
                    "UPDATE assets SET is_offline = 0, updated_at = ?2 WHERE root_id = ?1",
                    params![root.id, now],
                )
                .map_err(map_err)?;
            }
            scan.online += 1;
        } else {
            if !root.is_offline {
                scan.newly_offline += 1;
                tx.execute(
                    "UPDATE library_roots SET is_offline = 1, updated_at = ?2 WHERE id = ?1",
                    params![root.id, now],
                )
                .map_err(map_err)?;
                // 素材也标离线，让 `query:assets` 一次查询就能带上状态，
                // 前端不必为每张卡再查一次根目录。
                tx.execute(
                    "UPDATE assets SET is_offline = 1, updated_at = ?2 WHERE root_id = ?1",
                    params![root.id, now],
                )
                .map_err(map_err)?;
            }
            scan.offline += 1;
            let mut r = root;
            r.is_offline = true;
            scan.offline_roots.push(r);
        }
    }

    tx.commit().map_err(map_err)?;
    Ok(scan)
}

/// 探测单个根目录并更新其离线标记（Relocate 后立即校验用）。
pub fn refresh_one(conn: &Connection, id: &str) -> MiaoResult<bool> {
    let root = get(conn, id)?
        .ok_or_else(|| MiaoError::AssetNotFound(format!("根目录 {id} 不存在")))?;
    let reachable = is_reachable(&root.root_path);
    let now = now_ms();

    conn.execute(
        "UPDATE library_roots SET is_offline = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, i64::from(!reachable), now],
    )
    .map_err(map_err)?;
    conn.execute(
        "UPDATE assets SET is_offline = ?2, updated_at = ?3 WHERE root_id = ?1",
        params![id, i64::from(!reachable), now],
    )
    .map_err(map_err)?;

    Ok(reachable)
}

/// 判断某个根目录路径是否可达（供 Relocate 前预校验，不写库）。
pub fn path_reachable(root_path: &str) -> bool {
    is_reachable(root_path)
}

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;