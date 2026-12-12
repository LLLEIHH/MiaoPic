//! 白板图层顺序：基于 [`crate::db::fractional`] 的 $O(1)$ 分数索引，键空间耗尽时自动重排。

use std::collections::HashSet;

use crate::db::fractional;
use crate::error::{MiaoError, MiaoResult};

/// 一次图层顺序调整的最小写入集。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZOrderChange {
    Single { node_id: String, z_index: String },
    Renumber(Vec<(String, String)>),
}

pub fn next_top(existing_sorted: &[&str]) -> MiaoResult<String> {
    fractional::between(existing_sorted.last().copied(), None)
}

pub fn next_bottom(existing_sorted: &[&str]) -> MiaoResult<String> {
    fractional::between(None, existing_sorted.first().copied())
}

/// 将目标节点置顶（置于所有其它节点之后）。
pub fn bring_to_front(ordered: &[(String, String)], target_id: &str) -> MiaoResult<ZOrderChange> {
    let pos = find_pos(ordered, target_id)?;
    if pos + 1 == ordered.len() {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: ordered[pos].1.clone(),
        });
    }
    move_between(ordered, target_id, ordered.len())
}

/// 将目标节点上移一层。
pub fn bring_forward(ordered: &[(String, String)], target_id: &str) -> MiaoResult<ZOrderChange> {
    let pos = find_pos(ordered, target_id)?;
    if pos + 1 >= ordered.len() {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: ordered[pos].1.clone(),
        });
    }
    move_between(ordered, target_id, pos + 1)
}

/// 将目标节点下移一层。
pub fn send_backward(ordered: &[(String, String)], target_id: &str) -> MiaoResult<ZOrderChange> {
    let pos = find_pos(ordered, target_id)?;
    if pos == 0 {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: ordered[0].1.clone(),
        });
    }
    move_between(ordered, target_id, pos - 1)
}

/// 将目标节点置底（置于所有其它节点之前）。
pub fn send_to_back(ordered: &[(String, String)], target_id: &str) -> MiaoResult<ZOrderChange> {
    let pos = find_pos(ordered, target_id)?;
    if pos == 0 {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: ordered[0].1.clone(),
        });
    }
    move_between(ordered, target_id, 0)
}

/// 多选整体置顶：保持选中节点之间的相对顺序不变，整体置于所有未选节点之上。
pub fn bring_batch_to_front(
    ordered: &[(String, String)],
    selected_ids: &[String],
) -> MiaoResult<ZOrderChange> {
    move_batch_edge(ordered, selected_ids, true)
}

/// 多选整体置底：保持选中节点之间的相对顺序不变，整体置于所有未选节点之下。
pub fn send_batch_to_back(
    ordered: &[(String, String)],
    selected_ids: &[String],
) -> MiaoResult<ZOrderChange> {
    move_batch_edge(ordered, selected_ids, false)
}

fn move_batch_edge(
    ordered: &[(String, String)],
    selected_ids: &[String],
    to_front: bool,
) -> MiaoResult<ZOrderChange> {
    let sel_set: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
    let sel_ordered: Vec<&(String, String)> =
        ordered.iter().filter(|(id, _)| sel_set.contains(id.as_str())).collect();
    if sel_ordered.is_empty() {
        return Ok(ZOrderChange::Renumber(Vec::new()));
    }
    if sel_ordered.len() == 1 {
        let id = &sel_ordered[0].0;
        return if to_front { bring_to_front(ordered, id) } else { send_to_back(ordered, id) };
    }
    let others: Vec<&(String, String)> =
        ordered.iter().filter(|(id, _)| !sel_set.contains(id.as_str())).collect();
    if others.is_empty() {
        return Ok(ZOrderChange::Renumber(Vec::new()));
    }

    let mut updates = Vec::with_capacity(sel_ordered.len());
    let mut ok = true;
    if to_front {
        let mut prev = others.last().map(|(_, z)| z.clone());
        for (id, _) in &sel_ordered {
            match fractional::between(prev.as_deref(), None) {
                Ok(nz) => {
                    prev = Some(nz.clone());
                    updates.push((id.clone(), nz));
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
    } else {
        let mut next = others.first().map(|(_, z)| z.clone());
        for (id, _) in sel_ordered.iter().rev() {
            match fractional::between(None, next.as_deref()) {
                Ok(nz) => {
                    next = Some(nz.clone());
                    updates.push((id.clone(), nz));
                }
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        updates.reverse();
    }

    if ok {
        return Ok(ZOrderChange::Renumber(updates));
    }

    let mut all_ids: Vec<String> = Vec::with_capacity(ordered.len());
    if to_front {
        all_ids.extend(others.iter().map(|(id, _)| id.clone()));
        all_ids.extend(sel_ordered.iter().map(|(id, _)| id.clone()));
    } else {
        all_ids.extend(sel_ordered.iter().map(|(id, _)| id.clone()));
        all_ids.extend(others.iter().map(|(id, _)| id.clone()));
    }
    let keys = fractional::renumber(all_ids.len())
        .ok_or_else(|| MiaoError::InvalidArgs("白板节点数量超出分数索引重排上限".into()))?;
    Ok(ZOrderChange::Renumber(all_ids.into_iter().zip(keys).collect()))
}

/// 将目标节点插入到 `insert_index` 位置（按移除目标节点后的索引计）。
pub fn move_between(
    ordered: &[(String, String)],
    target_id: &str,
    insert_index: usize,
) -> MiaoResult<ZOrderChange> {
    let _ = find_pos(ordered, target_id)?;
    let others: Vec<&(String, String)> = ordered.iter().filter(|(id, _)| id != target_id).collect();
    let idx = insert_index.min(others.len());
    let prev = idx.checked_sub(1).map(|i| others[i].1.as_str());
    let next = others.get(idx).map(|(_, z)| z.as_str());

    match fractional::between(prev, next) {
        Ok(z_index) => Ok(ZOrderChange::Single { node_id: target_id.to_string(), z_index }),
        Err(_) => {
            let mut ids: Vec<String> = others.iter().map(|(id, _)| id.clone()).collect();
            ids.insert(idx, target_id.to_string());
            let keys = fractional::renumber(ids.len())
                .ok_or_else(|| MiaoError::InvalidArgs("白板节点数量超出分数索引重排上限".into()))?;
            Ok(ZOrderChange::Renumber(ids.into_iter().zip(keys).collect()))
        }
    }
}

fn find_pos(ordered: &[(String, String)], target_id: &str) -> MiaoResult<usize> {
    ordered
        .iter()
        .position(|(id, _)| id == target_id)
        .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {target_id} 不存在")))
}
