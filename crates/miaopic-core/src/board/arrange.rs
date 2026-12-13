//! 白板自动排列运算（PureRef 紧凑拼贴 / 网格 / 单行横排 / 单列竖排），支持跨小画板世界↔局部坐标换算。

use std::collections::HashMap;

use crate::error::MiaoResult;

use super::geometry::{
    filter_top_level_selected, rotated_aabb_size, to_local, to_world, NodeGeo,
};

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
    ax: f64,
    ay: f64,
    bw: f64,
    bh: f64,
}

impl WorldNode<'_> {
    fn to_world_origin(&self, target_ax: f64, target_ay: f64) -> (f64, f64) {
        (
            target_ax + (self.bw - self.node.width) * 0.5,
            target_ay + (self.bh - self.node.height) * 0.5,
        )
    }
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
    let effective_ids = filter_top_level_selected(selected_ids, &map)?;
    if effective_ids.len() < 2 {
        return Ok(Vec::new());
    }

    let mut items = Vec::with_capacity(effective_ids.len());
    for id in effective_ids {
        let node = map[id];
        let (wx, wy) = to_world(id, &map)?;
        let (bw, bh) = rotated_aabb_size(node.width, node.height, node.rotation);
        let ax = wx + (node.width - bw) * 0.5;
        let ay = wy + (node.height - bh) * 0.5;
        items.push(WorldNode { node, ax, ay, bw, bh });
    }

    let min_x = items.iter().map(|i| i.ax).fold(f64::INFINITY, f64::min);
    let min_y = items.iter().map(|i| i.ay).fold(f64::INFINITY, f64::min);
    let max_x = items.iter().map(|i| i.ax + i.bw).fold(f64::NEG_INFINITY, f64::max);
    let max_y = items.iter().map(|i| i.ay + i.bh).fold(f64::NEG_INFINITY, f64::max);

    let targets: Vec<(&NodeGeo, f64, f64)> = match mode {
        ArrangeMode::Row => {
            items.sort_by(|a, b| {
                a.ax.total_cmp(&b.ax).then_with(|| a.ay.total_cmp(&b.ay)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let mid_y = (min_y + max_y) * 0.5;
            let mut cursor_x = min_x;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                let (twx, twy) = it.to_world_origin(cursor_x, mid_y - it.bh * 0.5);
                out.push((it.node, twx, twy));
                cursor_x += it.bw + eff_gap;
            }
            out
        }
        ArrangeMode::Column => {
            items.sort_by(|a, b| {
                a.ay.total_cmp(&b.ay).then_with(|| a.ax.total_cmp(&b.ax)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let mid_x = (min_x + max_x) * 0.5;
            let mut cursor_y = min_y;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                let (twx, twy) = it.to_world_origin(mid_x - it.bw * 0.5, cursor_y);
                out.push((it.node, twx, twy));
                cursor_y += it.bh + eff_gap;
            }
            out
        }
        ArrangeMode::Grid => {
            items.sort_by(|a, b| {
                a.ay.total_cmp(&b.ay).then_with(|| a.ax.total_cmp(&b.ax)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let cols = (items.len() as f64).sqrt().ceil().max(1.0) as usize;
            let cell_w = items.iter().map(|i| i.bw).fold(0.0_f64, f64::max);
            let cell_h = items.iter().map(|i| i.bh).fold(0.0_f64, f64::max);
            let mut out = Vec::with_capacity(items.len());
            for (idx, it) in items.iter().enumerate() {
                let col = (idx % cols) as f64;
                let row = (idx / cols) as f64;
                let tax = min_x + col * (cell_w + eff_gap) + (cell_w - it.bw) * 0.5;
                let tay = min_y + row * (cell_h + eff_gap) + (cell_h - it.bh) * 0.5;
                let (twx, twy) = it.to_world_origin(tax, tay);
                out.push((it.node, twx, twy));
            }
            out
        }
        ArrangeMode::Compact => {
            // PureRef 风格紧凑货架拼贴：按旋转后包围盒高度降序排入目标宽高比 ~1.45 的自适应行架
            items.sort_by(|a, b| {
                b.bh.total_cmp(&a.bh)
                    .then_with(|| b.bw.total_cmp(&a.bw))
                    .then_with(|| a.node.id.cmp(&b.node.id))
            });
            let total_area: f64 =
                items.iter().map(|i| (i.bw + eff_gap) * (i.bh + eff_gap)).sum();
            let max_w = items.iter().map(|i| i.bw).fold(0.0_f64, f64::max);
            let target_w = (total_area * 1.45).sqrt().max(max_w);

            let mut cursor_x = 0.0;
            let mut cursor_y = 0.0;
            let mut shelf_h = 0.0_f64;
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                if cursor_x > 0.0 && cursor_x + it.bw > target_w {
                    cursor_x = 0.0;
                    cursor_y += shelf_h + eff_gap;
                    shelf_h = 0.0;
                }
                let (twx, twy) = it.to_world_origin(min_x + cursor_x, min_y + cursor_y);
                out.push((it.node, twx, twy));
                cursor_x += it.bw + eff_gap;
                shelf_h = shelf_h.max(it.bh);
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
