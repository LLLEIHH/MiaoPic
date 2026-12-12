//! 白板自动排列运算（PureRef 紧凑拼贴 / 网格 / 单行横排 / 单列竖排），支持跨小画板世界↔局部坐标换算。

use std::collections::HashMap;

use crate::error::{MiaoError, MiaoResult};

use super::geometry::{to_local, to_world, NodeGeo};

/// 自动排列模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrangeMode {
    Compact,
    Grid,
    Row,
    Column,
}

struct WorldNode<'a> {
    node: &'a NodeGeo,
    wx: f64,
    wy: f64,
}

/// 按指定模式自动排列选中节点，返回 `(node_id, new_local_x, new_local_y)`。
pub fn arrange_nodes(
    selected_ids: &[String],
    all_nodes: &[NodeGeo],
    mode: ArrangeMode,
    gap: f64,
) -> MiaoResult<Vec<(String, f64, f64)>> {
    if selected_ids.len() < 2 {
        return Ok(Vec::new());
    }
    let eff_gap = if gap.is_finite() && gap >= 0.0 { gap } else { 14.0 };
    let map: HashMap<&str, &NodeGeo> = all_nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    let mut items = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        let node = *map
            .get(id.as_str())
            .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {id} 不存在")))?;
        let (wx, wy) = to_world(id, &map)?;
        items.push(WorldNode { node, wx, wy });
    }

    let min_x = items.iter().map(|i| i.wx).fold(f64::INFINITY, f64::min);
    let min_y = items.iter().map(|i| i.wy).fold(f64::INFINITY, f64::min);
    let max_x = items.iter().map(|i| i.wx + i.node.width).fold(f64::NEG_INFINITY, f64::max);
    let max_y = items.iter().map(|i| i.wy + i.node.height).fold(f64::NEG_INFINITY, f64::max);

    let targets: Vec<(&NodeGeo, f64, f64)> = match mode {
        ArrangeMode::Row => {
            items.sort_by(|a, b| {
                a.wx.total_cmp(&b.wx).then_with(|| a.wy.total_cmp(&b.wy)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let mid_y = (min_y + max_y) * 0.5;
            let mut cursor_x = min_x;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                out.push((it.node, cursor_x, mid_y - it.node.height * 0.5));
                cursor_x += it.node.width + eff_gap;
            }
            out
        }
        ArrangeMode::Column => {
            items.sort_by(|a, b| {
                a.wy.total_cmp(&b.wy).then_with(|| a.wx.total_cmp(&b.wx)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let mid_x = (min_x + max_x) * 0.5;
            let mut cursor_y = min_y;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                out.push((it.node, mid_x - it.node.width * 0.5, cursor_y));
                cursor_y += it.node.height + eff_gap;
            }
            out
        }
        ArrangeMode::Grid => {
            items.sort_by(|a, b| {
                a.wy.total_cmp(&b.wy).then_with(|| a.wx.total_cmp(&b.wx)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let cols = (items.len() as f64).sqrt().ceil().max(1.0) as usize;
            let cell_w = items.iter().map(|i| i.node.width).fold(0.0_f64, f64::max);
            let cell_h = items.iter().map(|i| i.node.height).fold(0.0_f64, f64::max);
            let mut out = Vec::with_capacity(items.len());
            for (idx, it) in items.iter().enumerate() {
                let col = (idx % cols) as f64;
                let row = (idx / cols) as f64;
                let cx = min_x + col * (cell_w + eff_gap) + (cell_w - it.node.width) * 0.5;
                let cy = min_y + row * (cell_h + eff_gap) + (cell_h - it.node.height) * 0.5;
                out.push((it.node, cx, cy));
            }
            out
        }
        ArrangeMode::Compact => {
            // PureRef 风格紧凑货架拼贴：按高度降序排入目标宽高比 ~1.45 的自适应行架
            items.sort_by(|a, b| {
                b.node
                    .height
                    .total_cmp(&a.node.height)
                    .then_with(|| b.node.width.total_cmp(&a.node.width))
                    .then_with(|| a.node.id.cmp(&b.node.id))
            });
            let total_area: f64 =
                items.iter().map(|i| (i.node.width + eff_gap) * (i.node.height + eff_gap)).sum();
            let max_w = items.iter().map(|i| i.node.width).fold(0.0_f64, f64::max);
            let target_w = (total_area * 1.45).sqrt().max(max_w);

            let mut cursor_x = 0.0;
            let mut cursor_y = 0.0;
            let mut shelf_h = 0.0_f64;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                if cursor_x > 0.0 && cursor_x + it.node.width > target_w {
                    cursor_x = 0.0;
                    cursor_y += shelf_h + eff_gap;
                    shelf_h = 0.0;
                }
                out.push((it.node, min_x + cursor_x, min_y + cursor_y));
                cursor_x += it.node.width + eff_gap;
                shelf_h = shelf_h.max(it.node.height);
            }
            out
        }
    };

    let mut results = Vec::with_capacity(targets.len());
    for (node, twx, twy) in targets {
        let (lx, ly) = to_local(node.parent_id.as_deref(), twx, twy, &map)?;
        results.push((node.id.clone(), lx, ly));
    }
    Ok(results)
}
