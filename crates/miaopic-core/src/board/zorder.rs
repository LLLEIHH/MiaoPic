//! 白板图层顺序：基于 [`crate::db::fractional`] 的 $O(1)$ 分数索引。
//!
//! 常规置顶 / 置底 / 夹入两层之间**只改 1 行**；仅当极端高频重排导致
//! 键空间耗尽时自动触发 `Renumber`，把整张白板的节点重新等距编号。

use crate::db::fractional;
use crate::error::{MiaoError, MiaoResult};

/// 一次图层顺序调整的最小写入集。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZOrderChange {
    /// $O(1)$ 常规路径：只需更新目标节点的 `z_index`。
    Single { node_id: String, z_index: String },
    /// 键空间耗尽兜底：为所有节点重新生成均匀间距的 `z_index`。
    Renumber(Vec<(String, String)>),
}

/// 在现有最大键之上生成一个新键（新增节点默认置顶）。
pub fn next_top(existing_sorted: &[&str]) -> MiaoResult<String> {
    let last = existing_sorted.last().copied();
    fractional::between(last, None)
}

/// 在现有最小键之下生成一个新键。
pub fn next_bottom(existing_sorted: &[&str]) -> MiaoResult<String> {
    let first = existing_sorted.first().copied();
    fractional::between(None, first)
}

/// 将目标节点置顶（置于所有其它节点之后）。
///
/// `ordered` 必须按当前 `z_index` 升序排列，元素为 `(node_id, z_index)`。
pub fn bring_to_front(ordered: &[(String, String)], target_id: &str) -> MiaoResult<ZOrderChange> {
    let pos = find_pos(ordered, target_id)?;
    if pos + 1 == ordered.len() {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: ordered[pos].1.clone(),
        });
    }
    let last_key = ordered.last().map(|(_, z)| z.as_str());
    match fractional::between(last_key, None) {
        Ok(z_index) => Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index,
        }),
        Err(_) => {
            let mut ids: Vec<String> = ordered
                .iter()
                .filter(|(id, _)| id != target_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.push(target_id.to_string());
            renumber_ids(&ids)
        }
    }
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
    let first_key = ordered.first().map(|(_, z)| z.as_str());
    match fractional::between(None, first_key) {
        Ok(z_index) => Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index,
        }),
        Err(_) => {
            let mut ids = Vec::with_capacity(ordered.len());
            ids.push(target_id.to_string());
            for (id, _) in ordered {
                if id != target_id {
                    ids.push(id.clone());
                }
            }
            renumber_ids(&ids)
        }
    }
}

/// 将目标节点插入到 `insert_index` 位置（按移除目标节点后的索引计）。
///
/// - `insert_index == 0` 等价于置底；
/// - `insert_index >= others.len()` 等价于置顶；
/// - 否则严格夹在 `others[insert_index - 1]` 与 `others[insert_index]` 之间。
pub fn move_between(
    ordered: &[(String, String)],
    target_id: &str,
    insert_index: usize,
) -> MiaoResult<ZOrderChange> {
    let _ = find_pos(ordered, target_id)?;
    let others: Vec<&(String, String)> = ordered
        .iter()
        .filter(|(id, _)| id != target_id)
        .collect();

    if others.is_empty() {
        return Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index: fractional::between(None, None)?,
        });
    }

    let idx = insert_index.min(others.len());
    let prev = if idx > 0 {
        Some(others[idx - 1].1.as_str())
    } else {
        None
    };
    let next = if idx < others.len() {
        Some(others[idx].1.as_str())
    } else {
        None
    };

    match fractional::between(prev, next) {
        Ok(z_index) => Ok(ZOrderChange::Single {
            node_id: target_id.to_string(),
            z_index,
        }),
        Err(_) => {
            let mut ids: Vec<String> = others.iter().map(|(id, _)| id.clone()).collect();
            ids.insert(idx, target_id.to_string());
            renumber_ids(&ids)
        }
    }
}

fn find_pos(ordered: &[(String, String)], target_id: &str) -> MiaoResult<usize> {
    ordered
        .iter()
        .position(|(id, _)| id == target_id)
        .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {target_id} 不存在")))
}

fn renumber_ids(ids: &[String]) -> MiaoResult<ZOrderChange> {
    let keys = fractional::renumber(ids.len())
        .ok_or_else(|| MiaoError::InvalidArgs("白板节点数量超出分数索引重排上限".into()))?;
    Ok(ZOrderChange::Renumber(
        ids.iter().cloned().zip(keys).collect(),
    ))
}
