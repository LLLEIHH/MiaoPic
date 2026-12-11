//! 白板图层顺序：基于 [`crate::db::fractional`] 的 $O(1)$ 分数索引，键空间耗尽时自动重排。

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
