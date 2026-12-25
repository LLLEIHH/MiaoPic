//! 素材批量操作：文件夹归属与删除（Trash / Restore / IndexOnly / Permanent）。

use std::path::PathBuf;

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;
use super::util::{in_placeholders, join_root_rel, SQL_IN_CHUNK};

/// 文件夹归属操作的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignMode {
    Add,
    Replace,
    Remove,
}

impl AssignMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "add" => Ok(Self::Add),
            "replace" => Ok(Self::Replace),
            "remove" => Ok(Self::Remove),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知归属模式 {other:?}，只允许 add / replace / remove"
            ))),
        }
    }
}

/// 素材删除模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetRemoveMode {
    Trash,
    Restore,
    IndexOnly,
    Permanent,
}

impl AssetRemoveMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "trash" => Ok(Self::Trash),
            "restore" => Ok(Self::Restore),
            "index_only" => Ok(Self::IndexOnly),
            "permanent" => Ok(Self::Permanent),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知删除模式 {other:?}，只允许 trash / restore / index_only / permanent"
            ))),
        }
    }

    pub fn deletes_file(self) -> bool {
        matches!(self, Self::Permanent)
    }
}

/// 删除结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssetRemoveResult {
    pub affected: usize,
    pub referenced_boards: Vec<String>,
    pub file_errors: Vec<String>,
}

/// 批量修改文件夹归属，返回实际变化的关联行数。
pub fn assign_folders(
    conn: &mut Connection,
    asset_ids: &[String],
    folder_ids: &[String],
    mode: AssignMode,
) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    if folder_ids.is_empty() && mode != AssignMode::Replace {
        return Err(MiaoError::InvalidArgs(
            "folderIds 不得为空（replace 模式可用空数组表示全部移出）".into(),
        ));
    }

    for fid in folder_ids {
        let exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM folders WHERE id = ?1",
            [fid],
            |r| r.get(0),
        )?;
        if exists == 0 {
            return Err(MiaoError::AssetNotFound(format!("文件夹 {fid} 不存在")));
        }
    }

    let now = now_ms();
    let tx = conn.savepoint()?;
    let mut affected = 0usize;

    if mode == AssignMode::Replace {
        for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
            let ph = in_placeholders(1, chunk.len());
            let bind: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            affected += tx.execute(
                &format!("DELETE FROM asset_folders WHERE asset_id IN ({ph})"),
                bind.as_slice(),
            )?;
        }
    }

    match mode {
        AssignMode::Add | AssignMode::Replace => {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at) VALUES (?1, ?2, ?3)",
            )?;
            for aid in asset_ids {
                for fid in folder_ids {
                    affected += stmt.execute(params![aid, fid, now])?;
                }
            }
        }
        AssignMode::Remove => {
            let mut stmt = tx.prepare_cached(
                "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
            )?;
            for aid in asset_ids {
                for fid in folder_ids {
                    affected += stmt.execute(params![aid, fid])?;
                }
            }
        }
    }

    tx.commit()?;
    Ok(affected)
}

fn update_trash_state(
    conn: &mut Connection,
    asset_ids: &[String],
    to_trash: bool,
    now: i64,
) -> MiaoResult<usize> {
    let tx = conn.transaction()?;
    let mut affected = 0usize;
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let ts_idx = chunk.len() + 1;
        let mut bind: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        bind.push(&now);
        let sql = if to_trash {
            format!(
                "UPDATE assets SET is_trashed = 1, trashed_at = ?{ts_idx}, updated_at = ?{ts_idx}
                 WHERE id IN ({ph}) AND is_trashed = 0"
            )
        } else {
            format!(
                "UPDATE assets SET is_trashed = 0, trashed_at = NULL, updated_at = ?{ts_idx}
                 WHERE id IN ({ph}) AND is_trashed = 1"
            )
        };
        affected += tx.execute(&sql, bind.as_slice())?;
    }
    if affected > 0 {
        let affected_stacks = super::stacks::collect_stack_ids_for_assets(&tx, asset_ids)?;
        if to_trash {
            super::stacks::repair_stacks(&tx, &affected_stacks, now)?;
        } else {
            super::stacks::repair_stacks_if_cover_invalid(&tx, &affected_stacks, now)?;
        }
    }
    tx.commit()?;
    Ok(affected)
}

/// 批量删除 / 恢复素材。
pub fn remove_assets(
    conn: &mut Connection,
    asset_ids: &[String],
    mode: AssetRemoveMode,
) -> MiaoResult<AssetRemoveResult> {
    if asset_ids.is_empty() {
        return Ok(AssetRemoveResult::default());
    }

    let mut result = AssetRemoveResult::default();
    let now = now_ms();

    if mode != AssetRemoveMode::Restore {
        result.referenced_boards = crate::board::referenced_boards_for_assets(conn, asset_ids)?;
    }

    match mode {
        AssetRemoveMode::Trash => {
            result.affected = update_trash_state(conn, asset_ids, true, now)?;
            if result.affected > 0 {
                crate::color::index::invalidate_conn(conn);
                crate::vector::index::invalidate_conn(conn);
            }
        }
        AssetRemoveMode::Restore => {
            result.affected = update_trash_state(conn, asset_ids, false, now)?;
            if result.affected > 0 {
                crate::color::index::invalidate_conn(conn);
                crate::vector::index::invalidate_conn(conn);
            }
        }
        AssetRemoveMode::IndexOnly | AssetRemoveMode::Permanent => {
            let mut failed_ids = std::collections::HashSet::new();

            if mode == AssetRemoveMode::Permanent {
                // 先在 DB 锁外完成物理文件删除/NAS 隔离区迁移：文件操作失败的资产绝不提前删库，避免 DB/磁盘撕裂
                let nas_root = super::indexed_fs::nas_shared_root(conn)?.map(|(r, _)| r);
                let online_targets = collect_online_targets(conn, asset_ids)?;
                for (aid, root_id, abs_path) in online_targets {
                    crate::watcher::suppress_path(&abs_path);
                    let is_nas_asset = nas_root.as_ref().is_some_and(|r| r.id == root_id);
                    if is_nas_asset {
                        let nas_dir = std::path::Path::new(&nas_root.as_ref().unwrap().root_path);
                        if let Err(e) = crate::sync::nas_trash::move_file_to_nas_trash(
                            nas_dir, &aid, &abs_path,
                        ) {
                            result.file_errors.push(e.to_string());
                            failed_ids.insert(aid);
                        }
                    } else if let Err(e) = std::fs::remove_file(&abs_path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            result.file_errors.push(format!("{}: {e}", abs_path.display()));
                            failed_ids.insert(aid);
                        }
                    }
                }
            }

            let deletable_ids: Vec<String> = asset_ids
                .iter()
                .filter(|id| !failed_ids.contains(id.as_str()))
                .cloned()
                .collect();

            if !deletable_ids.is_empty() {
                let record_ignore = mode == AssetRemoveMode::IndexOnly
                    && super::indexed_fs::detect_library_kind(conn)?
                        == super::indexed_fs::LibraryKind::LocalIndexed;
                let tx = conn.transaction()?;
                // 本地索引库执行「仅移除索引」时写入忽略名单，避免扫盘与监听重复收录
                if record_ignore {
                    let mut to_ignore: Vec<(String, String)> = Vec::new();
                    for chunk in deletable_ids.chunks(SQL_IN_CHUNK) {
                        let ph = in_placeholders(1, chunk.len());
                        let binds: Vec<&dyn rusqlite::ToSql> =
                            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                        let mut stmt = tx.prepare(&format!(
                            "SELECT root_id, rel_path FROM assets WHERE id IN ({ph})"
                        ))?;
                        for row in stmt.query_map(binds.as_slice(), |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })? {
                            to_ignore.push(row?);
                        }
                    }
                    let mut by_root: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    for (rid, rel) in to_ignore {
                        by_root.entry(rid).or_default().push(rel);
                    }
                    for (rid, rels) in by_root {
                        super::indexed_fs::ignore_rel_paths(&tx, &rid, &rels)?;
                    }
                }
                // 在删 assets 之前先收集所属素材叠（防止 ON DELETE CASCADE 级联删空后丢失 stack_id）
                let affected_stacks =
                    super::stacks::collect_stack_ids_for_assets(&tx, &deletable_ids)?;
                // 必须在删 assets 之前按 rowid 精准清理虚拟表 assets_fts（O(log N)）
                for chunk in deletable_ids.chunks(SQL_IN_CHUNK) {
                    super::fts::delete_rows(&tx, chunk)?;
                    let ph = in_placeholders(1, chunk.len());
                    let binds: Vec<&dyn rusqlite::ToSql> =
                        chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                    result.affected += tx.execute(
                        &format!("DELETE FROM assets WHERE id IN ({ph})"),
                        binds.as_slice(),
                    )?;
                }
                super::stacks::repair_stacks(&tx, &affected_stacks, now)?;
                tx.commit()?;
                if result.affected > 0 {
                    crate::color::index::invalidate_conn(conn);
                    crate::vector::index::invalidate_conn(conn);
                }
            }
        }
    }

    Ok(result)
}

fn collect_online_targets(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<Vec<(String, String, PathBuf)>> {
    let mut out = Vec::new();
    for chunk in asset_ids.chunks(SQL_IN_CHUNK) {
        let ph = in_placeholders(1, chunk.len());
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn.prepare(&format!(
            "SELECT a.id, a.root_id, r.root_path, a.rel_path
             FROM assets a JOIN library_roots r ON r.id = a.root_id
             WHERE a.id IN ({ph}) AND a.is_offline = 0 AND r.is_offline = 0"
        ))?;
        for row in stmt.query_map(binds.as_slice(), |r| {
            let (aid, rid, root, rel): (String, String, String, String) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            Ok((aid, rid, PathBuf::from(join_root_rel(&root, &rel))))
        })? {
            out.push(row?);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "asset_ops_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "asset_remove_tests.rs"]
mod remove_tests;
