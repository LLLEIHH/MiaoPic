//! 素材批量操作：文件夹归属与删除（Step 1.3）。
//!
//! ## 为什么单独成模块
//!
//! `asset_detail.rs` 管**单条元信息**（星标/备注/标签），
//! 本模块管**跨表关系**（`asset_folders`）与**生命周期**（回收站）。
//! 前者是「改字段」，后者是「改归属 / 改存在性」——
//! 出错后果完全不同：前者最多显示错，后者可能让素材消失。
//!
//! ## 删除的四种模式
//!
//! | 模式 | 影响 | 可恢复 |
//! |---|---|---|
//! | `Trash` | `is_trashed = 1`，原文件保留 | ✅ Restore |
//! | `Restore` | `is_trashed = 0` | — |
//! | `IndexOnly` | 只删数据库记录，**不动原文件** | ❌ |
//! | `Permanent` | 删记录 + 删原文件 | ❌ |
//!
//! 默认必须是 `Trash`。直接删原文件是不可逆的高风险操作，
//! 必须由用户显式选择 —— 设计文档也把回收站列为必备视图。

use rusqlite::{params, Connection};

use crate::error::{MiaoError, MiaoResult};

use super::migrate::now_ms;

/// 文件夹归属操作的模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignMode {
    /// 加入给定文件夹，**保留**原有归属（一图多分组）
    Add,
    /// 把归属**替换**为给定文件夹（先清空再写入）
    Replace,
    /// 从给定文件夹**移除**（其它归属保留）
    Remove,
}

impl AssignMode {
    pub fn parse(s: &str) -> MiaoResult<Self> {
        match s {
            "add" => Ok(AssignMode::Add),
            "replace" => Ok(AssignMode::Replace),
            "remove" => Ok(AssignMode::Remove),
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
            "trash" => Ok(AssetRemoveMode::Trash),
            "restore" => Ok(AssetRemoveMode::Restore),
            "index_only" => Ok(AssetRemoveMode::IndexOnly),
            "permanent" => Ok(AssetRemoveMode::Permanent),
            other => Err(MiaoError::InvalidArgs(format!(
                "未知删除模式 {other:?}，只允许 trash / restore / index_only / permanent"
            ))),
        }
    }

    /// 是否会真正删除原文件（用于在 UI 上给红色警告）。
    pub fn deletes_file(self) -> bool {
        matches!(self, AssetRemoveMode::Permanent)
    }
}

/// 删除结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssetRemoveResult {
    /// 实际处理的素材数
    pub affected: usize,
    /// 引用这些素材的白板 ID（Step 1.6；当前恒为空）
    pub referenced_boards: Vec<String>,
    /// 删除原文件失败的条目（`Permanent` 模式）。
    ///
    /// **即使删文件失败，数据库记录也已经删了** —— 因为文件可能
    /// 只是被别的程序占用，稍后会自己消失；留着数据库记录反而
    /// 会让用户看到一张「打不开的图」。失败信息回传给调用方提示用户。
    pub file_errors: Vec<String>,
}

/// 批量修改文件夹归属。
///
/// 返回实际变化的关联行数（`INSERT OR IGNORE` / `DELETE` 的影响行数之和）。
pub fn assign_folders(
    conn: &mut Connection,
    asset_ids: &[String],
    folder_ids: &[String],
    mode: AssignMode,
) -> MiaoResult<usize> {
    if asset_ids.is_empty() {
        return Ok(0);
    }
    // add / remove 需要至少一个文件夹；replace 允许空（= 全部移出）
    if folder_ids.is_empty() && mode != AssignMode::Replace {
        return Err(MiaoError::InvalidArgs(
            "folderIds 不得为空（replace 模式可用空数组表示全部移出）".into(),
        ));
    }

    // 先校验所有文件夹存在，避免写一半失败
    for fid in folder_ids {
        let exists: i64 = conn
            .query_row("SELECT COUNT(*) FROM folders WHERE id = ?1", [fid], |r| {
                r.get(0)
            })
            .map_err(db_err)?;
        if exists == 0 {
            return Err(MiaoError::AssetNotFound(format!("文件夹 {fid} 不存在")));
        }
    }

    let now = now_ms();
    let tx = conn.transaction().map_err(db_err)?;
    let mut affected = 0usize;

    // ---- replace：先清空这些素材的全部归属（按 400 分片，避开 SQLITE_MAX_VARIABLE_NUMBER）----
    if mode == AssignMode::Replace {
        for chunk in asset_ids.chunks(400) {
            let ph = placeholders(chunk.len(), 1);
            let bind: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            affected += tx
                .execute(
                    &format!("DELETE FROM asset_folders WHERE asset_id IN ({ph})"),
                    bind.as_slice(),
                )
                .map_err(db_err)?;
        }
    }

    match mode {
        AssignMode::Add | AssignMode::Replace => {
            for aid in asset_ids {
                for fid in folder_ids {
                    affected += tx
                        .execute(
                            "INSERT OR IGNORE INTO asset_folders (asset_id, folder_id, added_at)
                             VALUES (?1, ?2, ?3)",
                            params![aid, fid, now],
                        )
                        .map_err(db_err)?;
                }
            }
        }
        AssignMode::Remove => {
            for aid in asset_ids {
                for fid in folder_ids {
                    affected += tx
                        .execute(
                            "DELETE FROM asset_folders WHERE asset_id = ?1 AND folder_id = ?2",
                            params![aid, fid],
                        )
                        .map_err(db_err)?;
                }
            }
        }
    }

    tx.commit().map_err(db_err)?;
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

    // 删除类操作先收集白板反向引用，供前端提示「以下白板引用了该素材」
    if matches!(
        mode,
        AssetRemoveMode::Trash | AssetRemoveMode::IndexOnly | AssetRemoveMode::Permanent
    ) {
        result.referenced_boards = crate::board::referenced_boards_for_assets(conn, asset_ids)?;
    }

    match mode {
        AssetRemoveMode::Trash => {
            let tx = conn.transaction().map_err(db_err)?;
            for chunk in asset_ids.chunks(400) {
                let ph = placeholders(chunk.len(), 1);
                let mut bind: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                bind.push(&now);
                result.affected += tx
                    .execute(
                        &format!(
                            "UPDATE assets SET is_trashed = 1, trashed_at = ?{}, updated_at = ?{}
                             WHERE id IN ({ph}) AND is_trashed = 0",
                            chunk.len() + 1,
                            chunk.len() + 1
                        ),
                        bind.as_slice(),
                    )
                    .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
        }
        AssetRemoveMode::Restore => {
            let tx = conn.transaction().map_err(db_err)?;
            for chunk in asset_ids.chunks(400) {
                let ph = placeholders(chunk.len(), 1);
                let mut bind: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                bind.push(&now);
                result.affected += tx
                    .execute(
                        &format!(
                            "UPDATE assets SET is_trashed = 0, trashed_at = NULL, updated_at = ?{}
                             WHERE id IN ({ph}) AND is_trashed = 1",
                            chunk.len() + 1
                        ),
                        bind.as_slice(),
                    )
                    .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
        }
        AssetRemoveMode::IndexOnly | AssetRemoveMode::Permanent => {
            // 收集待删路径（Permanent 模式删完记录后要删文件）
            let mut paths: Vec<std::path::PathBuf> = Vec::new();
            if mode == AssetRemoveMode::Permanent {
                paths = collect_abs_paths(conn, asset_ids)?;
            }

            let tx = conn.transaction().map_err(db_err)?;

            // `asset_folders` / `asset_colors` / `asset_tags` 有 ON DELETE CASCADE，
            // 但 `assets_fts` 是虚拟表没有外键，必须手动清理。按 400 分片防止超 SQLITE_MAX_VARIABLE_NUMBER。
            for chunk in asset_ids.chunks(400) {
                let ph = placeholders(chunk.len(), 1);
                let binds: Vec<&dyn rusqlite::ToSql> =
                    chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
                tx.execute(
                    &format!("DELETE FROM assets_fts WHERE asset_id IN ({ph})"),
                    binds.as_slice(),
                )
                .map_err(db_err)?;

                result.affected += tx
                    .execute(
                        &format!("DELETE FROM assets WHERE id IN ({ph})"),
                        binds.as_slice(),
                    )
                    .map_err(db_err)?;
            }

            tx.commit().map_err(db_err)?;

            // ---- 删原文件（在事务外：文件 IO 不该占着数据库锁）----
            if mode == AssetRemoveMode::Permanent {
                for p in paths {
                    if let Err(e) = std::fs::remove_file(&p) {
                        // 文件不存在不算失败（可能已被外部删除）
                        if e.kind() != std::io::ErrorKind::NotFound {
                            result.file_errors.push(format!("{}: {e}", p.display()));
                        }
                    }
                }
            }
        }
    }

    Ok(result)
}

/// 收集素材的绝对路径（用于 Permanent 删除，按 400 分片避免超出参数上限）。
fn collect_abs_paths(
    conn: &Connection,
    asset_ids: &[String],
) -> MiaoResult<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    for chunk in asset_ids.chunks(400) {
        let ph = placeholders(chunk.len(), 1);
        let binds: Vec<&dyn rusqlite::ToSql> =
            chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT r.root_path, a.rel_path
                 FROM assets a JOIN library_roots r ON r.id = a.root_id
                 WHERE a.id IN ({ph})"
            ))
            .map_err(db_err)?;

        let rows = stmt
            .query_map(binds.as_slice(), |r| {
                let root: String = r.get(0)?;
                let rel: String = r.get(1)?;
                Ok(if rel.is_empty() {
                    root
                } else {
                    format!("{}/{}", root.trim_end_matches(['/', '\\']), rel)
                })
            })
            .map_err(db_err)?;

        for row in rows {
            out.push(std::path::PathBuf::from(row.map_err(db_err)?));
        }
    }
    Ok(out)
}

/// 生成 `?start,?start+1,...` 占位符串。
fn placeholders(count: usize, start: usize) -> String {
    (start..start + count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}

#[cfg(test)]
#[path = "asset_ops_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "asset_remove_tests.rs"]
mod remove_tests;
