//! 白板单事务增量落库（`commit_patch`）。

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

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
    let tx = conn.savepoint()?;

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

    lift_orphaned_children_before_delete(&tx, board_id, &patch.delete_ids, &patch.upserts, now)?;

    for del_id in &patch.delete_ids {
        delete_node_fts_in_board(&tx, board_id, del_id)?;
        tx.execute(
            "DELETE FROM board_nodes WHERE board_id = ?1 AND id = ?2",
            params![board_id, del_id],
        )?;
    }

    // 完整拓扑排序：任意深度的嵌套 Frame（含省略 node_type 的部分更新）均严格先父后子落库
    let ordered = topo_sort_upserts(&patch.upserts);

    for up in ordered {
        apply_upsert(&tx, board_id, up, now)?;
    }

    tx.commit()?;
    Ok(())
}

/// 删除 Frame 前，将未被同批删除且未被 `upserts` 重新挂靠的存活子节点提升为世界坐标，
/// 防止外键 `ON DELETE SET NULL` 将其局部坐标误当作世界坐标瞬移至 `(0, 0)` 附近。
fn lift_orphaned_children_before_delete(
    tx: &Connection,
    board_id: &str,
    delete_ids: &[String],
    upserts: &[BoardNodeUpsert],
    now: i64,
) -> MiaoResult<()> {
    if delete_ids.is_empty() {
        return Ok(());
    }
    let delete_set: HashSet<&str> = delete_ids.iter().map(String::as_str).collect();
    let reparented_set: HashSet<&str> = upserts
        .iter()
        .filter(|u| u.parent_id.is_some())
        .map(|u| u.id.as_str())
        .collect();

    let all_nodes: HashMap<String, (Option<String>, f64, f64)> = {
        let mut stmt = tx.prepare_cached(
            "SELECT id, parent_id, x, y FROM board_nodes WHERE board_id = ?1",
        )?;
        let rows = stmt.query_map([board_id], |r| {
            Ok((r.get::<_, String>(0)?, (r.get::<_, Option<String>>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?)))
        })?
        .collect::<Result<_, _>>()?;
        rows
    };

    let mut to_lift: Vec<(&str, f64, f64)> = Vec::new();
    for (id, (parent_id, _, _)) in &all_nodes {
        if delete_set.contains(id.as_str()) || reparented_set.contains(id.as_str()) {
            continue;
        }
        let Some(pid) = parent_id.as_deref() else {
            continue;
        };
        if !delete_set.contains(pid) {
            continue;
        }
        // 沿父链累加至根画布，得到精准世界坐标（支持多层嵌套 Frame 被删）
        let (mut wx, mut wy) = (0.0, 0.0);
        let mut cur = Some(id.as_str());
        let mut visited = HashSet::new();
        while let Some(cid) = cur {
            if !visited.insert(cid) {
                break;
            }
            let Some((next_p, x, y)) = all_nodes.get(cid) else {
                break;
            };
            wx += x;
            wy += y;
            cur = next_p.as_deref();
        }
        to_lift.push((id.as_str(), wx, wy));
    }

    if !to_lift.is_empty() {
        let mut upd = tx.prepare_cached(
            "UPDATE board_nodes SET parent_id = NULL, x = ?1, y = ?2, updated_at = ?3
             WHERE board_id = ?4 AND id = ?5",
        )?;
        for (id, wx, wy) in to_lift {
            upd.execute(params![wx, wy, now, board_id, id])?;
        }
    }
    Ok(())
}

/// 按 `parent_id` 依赖对同批 `upserts` 执行稳定 Kahn 拓扑排序（最小堆保持无约束项的原序）。
fn topo_sort_upserts(upserts: &[BoardNodeUpsert]) -> Vec<&BoardNodeUpsert> {
    let n = upserts.len();
    if n <= 1 {
        return upserts.iter().collect();
    }

    let mut positions_by_id: HashMap<&str, Vec<usize>> = HashMap::with_capacity(n);
    for (i, up) in upserts.iter().enumerate() {
        positions_by_id.entry(up.id.as_str()).or_default().push(i);
    }

    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut in_deg: Vec<usize> = vec![0; n];

    // 同一节点在单批出现多次时保持输入先后顺序
    for indices in positions_by_id.values() {
        for pair in indices.windows(2) {
            adj[pair[0]].push(pair[1]);
            in_deg[pair[1]] += 1;
        }
    }

    // 父节点更新必须先于子节点写入
    for (i, up) in upserts.iter().enumerate() {
        if let Some(Some(pid)) = up.parent_id.as_ref() {
            if pid.as_str() != up.id.as_str() {
                if let Some(parent_indices) = positions_by_id.get(pid.as_str()) {
                    for &p_idx in parent_indices {
                        adj[p_idx].push(i);
                        in_deg[i] += 1;
                    }
                }
            }
        }
    }

    let mut ready = BinaryHeap::new();
    for (i, &deg) in in_deg.iter().enumerate() {
        if deg == 0 {
            ready.push(Reverse(i));
        }
    }

    let mut ordered = Vec::with_capacity(n);
    let mut emitted = vec![false; n];
    while let Some(Reverse(u)) = ready.pop() {
        emitted[u] = true;
        ordered.push(&upserts[u]);
        for &v in &adj[u] {
            in_deg[v] -= 1;
            if in_deg[v] == 0 {
                ready.push(Reverse(v));
            }
        }
    }

    // 若批内存在循环 parent_id，按原序补齐交由 validate_parent 报错并回滚事务
    if ordered.len() < n {
        for (i, up) in upserts.iter().enumerate() {
            if !emitted[i] {
                ordered.push(up);
            }
        }
    }
    ordered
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
        let asset_id = resolve_existing_asset_id(tx, up.asset_id.clone().unwrap_or(ex.asset_id))?;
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
        let asset_id = resolve_existing_asset_id(tx, up.asset_id.clone().flatten())?;

        tx.execute(
            "INSERT INTO board_nodes
             (id, board_id, parent_id, type, asset_id, x, y, width, height, rotation, z_index, props_json, updated_at, hlc_ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, '')",
            params![
                up.id, board_id, up.parent_id.clone().flatten(), node_type.as_str(),
                asset_id, x, y, width, height, rotation,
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

fn resolve_existing_asset_id(
    tx: &Connection,
    asset_id: Option<String>,
) -> MiaoResult<Option<String>> {
    let Some(aid) = asset_id.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let exists = tx
        .query_row("SELECT 1 FROM assets WHERE id = ?1 LIMIT 1", [&aid], |_| Ok(true))
        .optional()?
        .is_some();
    Ok(exists.then_some(aid))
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
