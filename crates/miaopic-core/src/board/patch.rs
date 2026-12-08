//! 白板单事务增量落库（`commit_patch`，从 `store.rs` 拆出，满足红线 8）。

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};

use super::fts::{delete_node_fts, extract_node_text, insert_new_node_fts, sync_node_fts_with_rowid};
use super::{BoardNodeType, BoardNodeUpsert, BoardPatch};

/// 单事务增量落库：更新视口 / 背景、删除节点、批量 upsert 脏节点并同步 `board_text_fts`。
pub fn commit_patch(conn: &mut Connection, board_id: &str, patch: &BoardPatch) -> MiaoResult<()> {
    let exists: i64 = conn
        .query_row("SELECT COUNT(*) FROM boards WHERE id = ?1", [board_id], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    if exists == 0 {
        return Err(MiaoError::AssetNotFound(format!("白板 {board_id} 不存在")));
    }

    let now = now_ms();
    let tx = conn.transaction().map_err(db_err)?;

    if let Some(vp) = patch.viewport {
        if !vp.x.is_finite() || !vp.y.is_finite() || !vp.zoom.is_finite() || vp.zoom <= 0.0 {
            return Err(MiaoError::InvalidArgs("白板视口参数非法".into()));
        }
        tx.execute(
            "UPDATE boards SET viewport_x = ?1, viewport_y = ?2, viewport_zoom = ?3, updated_at = ?4 WHERE id = ?5",
            params![vp.x, vp.y, vp.zoom, now, board_id],
        )
        .map_err(db_err)?;
    }
    if let Some(bg) = patch.bg_style {
        tx.execute(
            "UPDATE boards SET bg_style = ?1, updated_at = ?2 WHERE id = ?3",
            params![bg.as_str(), now, board_id],
        )
        .map_err(db_err)?;
    }
    if patch.viewport.is_none()
        && patch.bg_style.is_none()
        && (!patch.upserts.is_empty() || !patch.delete_ids.is_empty())
    {
        tx.execute(
            "UPDATE boards SET updated_at = ?1 WHERE id = ?2",
            params![now, board_id],
        )
        .map_err(db_err)?;
    }

    for del_id in &patch.delete_ids {
        delete_node_fts(&tx, del_id)?;
        tx.execute(
            "DELETE FROM board_nodes WHERE board_id = ?1 AND id = ?2",
            params![board_id, del_id],
        )
        .map_err(db_err)?;
    }

    // 父节点 / Frame 优先写入，确保同批次创建 Frame + 子节点不违反 FK
    let mut ordered: Vec<&BoardNodeUpsert> = patch.upserts.iter().collect();
    ordered.sort_by_key(|u| {
        let is_frame = matches!(u.node_type, Some(BoardNodeType::Frame));
        let has_parent = matches!(u.parent_id, Some(Some(_)));
        (!is_frame, has_parent)
    });

    for up in ordered {
        apply_upsert(&tx, board_id, up, now)?;
    }

    tx.commit().map_err(db_err)?;
    Ok(())
}

type ExistingNodeRow = (
    i64,
    Option<String>,
    String,
    Option<String>,
    f64,
    f64,
    f64,
    f64,
    f64,
    String,
    String,
);

fn apply_upsert(
    tx: &Connection,
    board_id: &str,
    up: &BoardNodeUpsert,
    now: i64,
) -> MiaoResult<()> {
    if up.id.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("白板节点 id 不得为空".into()));
    }
    if let Some(Some(pid)) = up.parent_id.as_ref() {
        validate_parent(tx, board_id, &up.id, pid)?;
    }

    let existing: Option<ExistingNodeRow> = tx
        .query_row(
            "SELECT rowid, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
             FROM board_nodes WHERE board_id = ?1 AND id = ?2",
            params![board_id, up.id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?;

    if let Some(ex) = existing {
        let ex_rowid = ex.0;
        let old_type = BoardNodeType::parse(&ex.2)?;
        let parent_id = match &up.parent_id {
            Some(v) => v.clone(),
            None => ex.1,
        };
        let node_type = up.node_type.unwrap_or(old_type);
        let asset_id = match &up.asset_id {
            Some(v) => v.clone(),
            None => ex.3,
        };
        let x = up.x.unwrap_or(ex.4);
        let y = up.y.unwrap_or(ex.5);
        let width = up.width.unwrap_or(ex.6);
        let height = up.height.unwrap_or(ex.7);
        let rotation = up.rotation.unwrap_or(ex.8);
        let z_index = up.z_index.clone().unwrap_or(ex.9);
        let props_changed = up.props_json.is_some();
        let type_changed = node_type != old_type;
        let old_props = ex.10;
        let props_json = up.props_json.clone().unwrap_or_else(|| old_props.clone());

        validate_dims(x, y, width, height, rotation)?;

        tx.execute(
            "UPDATE board_nodes
             SET parent_id = ?1, type = ?2, asset_id = ?3,
                 x = ?4, y = ?5, width = ?6, height = ?7, rotation = ?8,
                 z_index = ?9, props_json = ?10, updated_at = ?11
             WHERE board_id = ?12 AND id = ?13",
            params![
                parent_id,
                node_type.as_str(),
                asset_id,
                x,
                y,
                width,
                height,
                rotation,
                z_index,
                props_json,
                now,
                board_id,
                up.id
            ],
        )
        .map_err(db_err)?;

        // 仅当 props_json 或节点类型可能改变可检索文本内容时才解析并更新 FTS；
        // 纯拖拽/缩放/旋转/调层级等高频几何更新完全跳过 JSON 解析与 FTS 写入。
        if props_changed || type_changed {
            let old_text = extract_node_text(old_type, &old_props);
            let new_text = extract_node_text(node_type, &props_json);
            if old_text != new_text {
                sync_node_fts_with_rowid(tx, ex_rowid, board_id, &up.id, node_type, &props_json)?;
            }
        }
    } else {
        let node_type = up.node_type.ok_or_else(|| {
            MiaoError::InvalidArgs(format!("新建白板节点 {} 必须指定 type", up.id))
        })?;
        let parent_id = up.parent_id.clone().flatten();
        let asset_id = up.asset_id.clone().flatten();
        let x = up.x.unwrap_or(0.0);
        let y = up.y.unwrap_or(0.0);
        let width = up.width.unwrap_or(200.0);
        let height = up.height.unwrap_or(200.0);
        let rotation = up.rotation.unwrap_or(0.0);
        let z_index = match &up.z_index {
            Some(z) if !z.is_empty() => z.clone(),
            _ => next_board_top_z(tx, board_id)?,
        };
        let props_json = up.props_json.clone().unwrap_or_else(|| "{}".to_string());

        validate_dims(x, y, width, height, rotation)?;

        tx.execute(
            "INSERT INTO board_nodes
             (id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, '')",
            params![
                up.id,
                board_id,
                parent_id,
                node_type.as_str(),
                asset_id,
                x,
                y,
                width,
                height,
                rotation,
                z_index,
                props_json,
                now
            ],
        )
        .map_err(db_err)?;

        let node_rowid = tx.last_insert_rowid();
        insert_new_node_fts(tx, node_rowid, board_id, &up.id, node_type, &props_json)?;
    }

    Ok(())
}

fn validate_parent(tx: &Connection, board_id: &str, node_id: &str, parent_id: &str) -> MiaoResult<()> {
    if parent_id == node_id {
        return Err(MiaoError::InvalidArgs("不能将白板节点设为自身的父节点".into()));
    }
    let mut cur = Some(parent_id.to_string());
    let mut visited = HashSet::new();
    while let Some(pid) = cur {
        if pid == node_id {
            return Err(MiaoError::InvalidArgs("白板节点父子关系不能形成环".into()));
        }
        if !visited.insert(pid.clone()) {
            return Err(MiaoError::InvalidArgs("白板节点父子关系存在循环引用".into()));
        }
        let parent_row: Option<Option<String>> = tx
            .query_row(
                "SELECT parent_id FROM board_nodes WHERE board_id = ?1 AND id = ?2",
                params![board_id, pid],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        match parent_row {
            Some(next_parent) => cur = next_parent,
            None => {
                return Err(MiaoError::AssetNotFound(format!(
                    "目标父节点 {pid} 不存在于当前白板"
                )));
            }
        }
    }
    Ok(())
}

fn next_board_top_z(tx: &Connection, board_id: &str) -> MiaoResult<String> {
    let max_z: Option<String> = tx
        .query_row(
            "SELECT MAX(z_index) FROM board_nodes WHERE board_id = ?1",
            [board_id],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    crate::db::fractional::between(max_z.as_deref(), None)
}

fn validate_dims(x: f64, y: f64, w: f64, h: f64, rot: f64) -> MiaoResult<()> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || !rot.is_finite() {
        return Err(MiaoError::InvalidArgs("白板节点坐标或尺寸包含非法数值".into()));
    }
    if w <= 0.0 || h <= 0.0 {
        return Err(MiaoError::InvalidArgs("白板节点宽高必须为正数".into()));
    }
    Ok(())
}

fn db_err(e: rusqlite::Error) -> MiaoError {
    MiaoError::DbMigration(e.to_string())
}
