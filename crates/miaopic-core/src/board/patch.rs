//! 白板单事务增量落库（`commit_patch`）。

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};

use crate::db::migrate::now_ms;
use crate::error::{MiaoError, MiaoResult};

use super::fts::{
    delete_node_fts_in_board, extract_node_text, insert_new_node_fts, sync_node_fts_with_rowid,
};
use super::{BoardNodeType, BoardNodeUpsert, BoardPatch};

/// 单事务增量落库：更新视口 / 背景、删除节点、批量 upsert 脏节点并同步 `board_text_fts`。
pub fn commit_patch(conn: &mut Connection, board_id: &str, patch: &BoardPatch) -> MiaoResult<()> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM boards WHERE id = ?1",
        [board_id],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Err(MiaoError::AssetNotFound(format!("白板 {board_id} 不存在")));
    }

    let now = now_ms();
    let tx = conn.transaction()?;

    if let Some(vp) = patch.viewport {
        if !vp.x.is_finite() || !vp.y.is_finite() || !vp.zoom.is_finite() || vp.zoom <= 0.0 {
            return Err(MiaoError::InvalidArgs("白板视口参数非法".into()));
        }
        tx.execute(
            "UPDATE boards SET viewport_x = ?1, viewport_y = ?2, viewport_zoom = ?3, updated_at = ?4 WHERE id = ?5",
            params![vp.x, vp.y, vp.zoom, now, board_id],
        )?;
    }
    if let Some(bg) = patch.bg_style {
        tx.execute(
            "UPDATE boards SET bg_style = ?1, updated_at = ?2 WHERE id = ?3",
            params![bg.as_str(), now, board_id],
        )?;
    } else if patch.viewport.is_none()
        && (!patch.upserts.is_empty() || !patch.delete_ids.is_empty())
    {
        tx.execute("UPDATE boards SET updated_at = ?1 WHERE id = ?2", params![now, board_id])?;
    }

    for del_id in &patch.delete_ids {
        delete_node_fts_in_board(&tx, board_id, del_id)?;
        tx.execute(
            "DELETE FROM board_nodes WHERE board_id = ?1 AND id = ?2",
            params![board_id, del_id],
        )?;
    }

    // 父节点 / Frame 优先写入，确保同批次创建 Frame + 子节点不违反 FK
    let mut ordered: Vec<&BoardNodeUpsert> = patch.upserts.iter().collect();
    ordered.sort_by_key(|u| (
        !matches!(u.node_type, Some(BoardNodeType::Frame)),
        matches!(u.parent_id, Some(Some(_))),
    ));

    for up in ordered {
        apply_upsert(&tx, board_id, up, now)?;
    }

    tx.commit()?;
    Ok(())
}

struct ExistingNode {
    rowid: i64,
    parent_id: Option<String>,
    node_type: BoardNodeType,
    asset_id: Option<String>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    rotation: f64,
    z_index: String,
    props_json: String,
}

fn apply_upsert(tx: &Connection, board_id: &str, up: &BoardNodeUpsert, now: i64) -> MiaoResult<()> {
    if up.id.trim().is_empty() {
        return Err(MiaoError::InvalidArgs("白板节点 id 不得为空".into()));
    }
    if let Some(Some(pid)) = up.parent_id.as_ref() {
        validate_parent(tx, board_id, &up.id, pid)?;
    }

    let existing = tx
        .query_row(
            "SELECT rowid, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json
             FROM board_nodes WHERE board_id = ?1 AND id = ?2",
            params![board_id, up.id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, f64>(5)?,
                    r.get::<_, f64>(6)?,
                    r.get::<_, f64>(7)?,
                    r.get::<_, f64>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                ))
            },
        )
        .optional()?
        .map(|r| -> MiaoResult<ExistingNode> {
            Ok(ExistingNode {
                rowid: r.0,
                parent_id: r.1,
                node_type: BoardNodeType::parse(&r.2)?,
                asset_id: r.3,
                x: r.4,
                y: r.5,
                width: r.6,
                height: r.7,
                rotation: r.8,
                z_index: r.9,
                props_json: r.10,
            })
        })
        .transpose()?;

    if let Some(ex) = existing {
        let parent_id = up.parent_id.clone().unwrap_or(ex.parent_id);
        let node_type = up.node_type.unwrap_or(ex.node_type);
        let asset_id = up.asset_id.clone().unwrap_or(ex.asset_id);
        let x = up.x.unwrap_or(ex.x);
        let y = up.y.unwrap_or(ex.y);
        let width = up.width.unwrap_or(ex.width);
        let height = up.height.unwrap_or(ex.height);
        let rotation = up.rotation.unwrap_or(ex.rotation);
        let z_index = match &up.z_index {
            Some(z) => {
                crate::db::fractional::validate(z)?;
                z.clone()
            }
            None => ex.z_index,
        };
        let props_json = up.props_json.clone().unwrap_or_else(|| ex.props_json.clone());
        validate_dims(x, y, width, height, rotation)?;

        tx.execute(
            "UPDATE board_nodes
             SET parent_id = ?1, type = ?2, asset_id = ?3,
                 x = ?4, y = ?5, width = ?6, height = ?7, rotation = ?8,
                 z_index = ?9, props_json = ?10, updated_at = ?11
             WHERE board_id = ?12 AND id = ?13",
            params![
                parent_id, node_type.as_str(), asset_id, x, y, width, height, rotation,
                z_index, props_json, now, board_id, up.id
            ],
        )?;

        // 纯几何变更跳过 JSON 解析与 FTS 写入
        if (up.props_json.is_some() || node_type != ex.node_type)
            && extract_node_text(ex.node_type, &ex.props_json)
                != extract_node_text(node_type, &props_json)
        {
            sync_node_fts_with_rowid(tx, ex.rowid, board_id, &up.id, node_type, &props_json)?;
        }
    } else {
        let node_type = up.node_type.ok_or_else(|| {
            MiaoError::InvalidArgs(format!("新建白板节点 {} 必须指定 type", up.id))
        })?;
        let x = up.x.unwrap_or(0.0);
        let y = up.y.unwrap_or(0.0);
        let width = up.width.unwrap_or(200.0);
        let height = up.height.unwrap_or(200.0);
        let rotation = up.rotation.unwrap_or(0.0);
        let z_index = match &up.z_index {
            Some(z) if !z.is_empty() => {
                crate::db::fractional::validate(z)?;
                z.clone()
            }
            _ => {
                let max_z: Option<String> = tx.query_row(
                    "SELECT MAX(z_index) FROM board_nodes WHERE board_id = ?1",
                    [board_id],
                    |r| r.get(0),
                )?;
                crate::db::fractional::between(max_z.as_deref(), None)?
            }
        };
        let props_json = up.props_json.clone().unwrap_or_else(|| "{}".to_string());
        validate_dims(x, y, width, height, rotation)?;

        tx.execute(
            "INSERT INTO board_nodes
             (id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, '')",
            params![
                up.id, board_id, up.parent_id.clone().flatten(), node_type.as_str(),
                up.asset_id.clone().flatten(), x, y, width, height, rotation,
                z_index, props_json, now
            ],
        )?;
        insert_new_node_fts(tx, tx.last_insert_rowid(), board_id, &up.id, node_type, &props_json)?;
    }

    Ok(())
}

pub(crate) fn validate_parent(
    tx: &Connection,
    board_id: &str,
    node_id: &str,
    parent_id: &str,
) -> MiaoResult<()> {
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
        cur = tx
            .query_row(
                "SELECT parent_id FROM board_nodes WHERE board_id = ?1 AND id = ?2",
                params![board_id, pid],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .ok_or_else(|| MiaoError::AssetNotFound(format!("目标父节点 {pid} 不存在于当前白板")))?;
    }
    Ok(())
}

fn validate_dims(x: f64, y: f64, w: f64, h: f64, rot: f64) -> MiaoResult<()> {
    if ![x, y, w, h, rot].iter().all(|v| v.is_finite()) {
        return Err(MiaoError::InvalidArgs("白板节点坐标或尺寸包含非法数值".into()));
    }
    if w <= 0.0 || h <= 0.0 {
        return Err(MiaoError::InvalidArgs("白板节点宽高必须为正数".into()));
    }
    Ok(())
}
