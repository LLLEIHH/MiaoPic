//! 白板几何运算：局部↔世界坐标、跨小画板对齐/分布、PureRef 四种规格化。
//!
//! ## 设计原则（对齐 `miaopic_v1_3.md` §七.2.3 & §七.2.4）
//!
//! 1. **纯函数、零 IO**：所有算法均只操作内存中的 [`NodeGeo`] 切片，
//!    既供 Rust 侧单元测试验收，也与前端 TS 实现保持完全同构。
//! 2. **只存结果，不存约束**：对齐与规格化是一次性几何变换，返回新坐标 / 新尺寸，
//!    调用方将结果打包成单次 `BoardPatch` 与 Undo Command。
//! 3. **跨小画板透明换算**：混合选中根画布节点与不同 Frame 内的子节点对齐时，
//!    先统一投影到世界坐标系算目标位置，再各自转换回父节点局部坐标系。

use std::collections::{HashMap, HashSet};

use crate::error::{MiaoError, MiaoResult};

/// 几何运算所需的最小节点描述。
#[derive(Debug, Clone, PartialEq)]
pub struct NodeGeo {
    pub id: String,
    pub parent_id: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// 图片原始宽高（非图片或未知时为 `None`，规格化时回落到当前显示尺寸）
    pub natural_width: Option<f64>,
    pub natural_height: Option<f64>,
}

/// 对齐与等距分布操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignOp {
    Left,
    CenterX,
    Right,
    Top,
    CenterY,
    Bottom,
    DistributeH,
    DistributeV,
}

/// PureRef 四种非破坏性图片规格化模式（`miaopic_v1_3.md` §七.2.4）。
///
/// 目标值传 `None` 时自动按选中节点的均值推导目标基准。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NormalizeMode {
    /// 统一宽度：$w = W,\; h = W / r$
    SameWidth(Option<f64>),
    /// 统一高度：$h = H,\; w = H \times r$
    SameHeight(Option<f64>),
    /// 统一面积（视觉重量均衡）：$w = \sqrt{A \cdot r},\; h = \sqrt{A / r}$
    SameArea(Option<f64>),
    /// 统一缩放倍率：$w = \text{naturalW} \cdot s,\; h = \text{naturalH} \cdot s$
    SameScale(f64),
}

/// 计算节点在根画布（世界坐标系）下的左上角位置。
///
/// 带防环保护：即使脏数据出现父子环，也不会死循环，而是返回错误。
pub fn to_world(node_id: &str, nodes: &HashMap<&str, &NodeGeo>) -> MiaoResult<(f64, f64)> {
    let mut visited = HashSet::new();
    let mut cur = node_id;
    let mut wx = 0.0;
    let mut wy = 0.0;

    loop {
        if !visited.insert(cur) {
            return Err(MiaoError::InvalidArgs(format!(
                "白板节点父子关系存在循环引用: {cur}"
            )));
        }
        let n = nodes
            .get(cur)
            .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {cur} 不存在")))?;
        wx += n.x;
        wy += n.y;
        match n.parent_id.as_deref() {
            Some(pid) => cur = pid,
            None => return Ok((wx, wy)),
        }
    }
}

/// 将世界坐标 `(world_x, world_y)` 换算为某父节点下的局部坐标。
///
/// `parent_id == None` 表示根画布，直接返回世界坐标。
pub fn to_local(
    parent_id: Option<&str>,
    world_x: f64,
    world_y: f64,
    nodes: &HashMap<&str, &NodeGeo>,
) -> MiaoResult<(f64, f64)> {
    match parent_id {
        None => Ok((world_x, world_y)),
        Some(pid) => {
            let (px, py) = to_world(pid, nodes)?;
            Ok((world_x - px, world_y - py))
        }
    }
}

/// 将节点拖入 / 拖出小画板（或更换父小画板），保持视觉世界坐标不变。
///
/// 返回在新 `new_parent_id` 下的局部坐标 `(local_x, local_y)`。
/// 禁止将节点挂到自己或自己的后代下。
pub fn reparent_node(
    node_id: &str,
    new_parent_id: Option<&str>,
    nodes: &[NodeGeo],
) -> MiaoResult<(f64, f64)> {
    let map = index_nodes(nodes);
    if !map.contains_key(node_id) {
        return Err(MiaoError::AssetNotFound(format!("白板节点 {node_id} 不存在")));
    }

    if let Some(target_parent) = new_parent_id {
        if target_parent == node_id {
            return Err(MiaoError::InvalidArgs("不能将节点设为自身的父节点".into()));
        }
        // 沿 target_parent 向上走，确认 node_id 不是它的祖先
        let mut cur = Some(target_parent);
        let mut guard = HashSet::new();
        while let Some(id) = cur {
            if id == node_id {
                return Err(MiaoError::InvalidArgs("不能将父节点拖入其后代节点中".into()));
            }
            if !guard.insert(id) {
                return Err(MiaoError::InvalidArgs(format!(
                    "白板节点父子关系存在循环引用: {id}"
                )));
            }
            let n = map
                .get(id)
                .ok_or_else(|| MiaoError::AssetNotFound(format!("目标父节点 {id} 不存在")))?;
            cur = n.parent_id.as_deref();
        }
    }

    let (wx, wy) = to_world(node_id, &map)?;
    to_local(new_parent_id, wx, wy, &map)
}

/// 跨小画板对齐 / 等距分布。
///
/// 返回每个受影响节点的 `(node_id, new_local_x, new_local_y)`。
///
/// - 对齐操作需要 ≥ 2 个选中节点；等距分布需要 ≥ 3 个选中节点。
/// - 若选中集中同时包含某 Frame 及其子节点，先跳过已随父节点移动的子节点不参与世界对齐？
///   不：这里把所有显式选中的节点按当前世界坐标计算，再各自折回父局部坐标；
///   调用方通常在框选时或操作前避免同时改父子坐标（单层或跨不同 Frame）。
pub fn align_nodes(
    selected_ids: &[String],
    all_nodes: &[NodeGeo],
    op: AlignOp,
) -> MiaoResult<Vec<(String, f64, f64)>> {
    let min_count = match op {
        AlignOp::DistributeH | AlignOp::DistributeV => 3,
        _ => 2,
    };
    if selected_ids.len() < min_count {
        return Ok(Vec::new());
    }

    let map = index_nodes(all_nodes);
    struct WorldItem<'a> {
        node: &'a NodeGeo,
        wx: f64,
        wy: f64,
    }

    let mut items = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        let node = *map
            .get(id.as_str())
            .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {id} 不存在")))?;
        let (wx, wy) = to_world(id, &map)?;
        items.push(WorldItem { node, wx, wy });
    }

    // 计算每个节点的新世界坐标
    let target_worlds: Vec<(&NodeGeo, f64, f64)> = match op {
        AlignOp::Left => {
            let min_x = items.iter().map(|i| i.wx).fold(f64::INFINITY, f64::min);
            items.iter().map(|i| (i.node, min_x, i.wy)).collect()
        }
        AlignOp::Right => {
            let max_r = items
                .iter()
                .map(|i| i.wx + i.node.width)
                .fold(f64::NEG_INFINITY, f64::max);
            items
                .iter()
                .map(|i| (i.node, max_r - i.node.width, i.wy))
                .collect()
        }
        AlignOp::CenterX => {
            let min_x = items.iter().map(|i| i.wx).fold(f64::INFINITY, f64::min);
            let max_r = items
                .iter()
                .map(|i| i.wx + i.node.width)
                .fold(f64::NEG_INFINITY, f64::max);
            let cx = (min_x + max_r) * 0.5;
            items
                .iter()
                .map(|i| (i.node, cx - i.node.width * 0.5, i.wy))
                .collect()
        }
        AlignOp::Top => {
            let min_y = items.iter().map(|i| i.wy).fold(f64::INFINITY, f64::min);
            items.iter().map(|i| (i.node, i.wx, min_y)).collect()
        }
        AlignOp::Bottom => {
            let max_b = items
                .iter()
                .map(|i| i.wy + i.node.height)
                .fold(f64::NEG_INFINITY, f64::max);
            items
                .iter()
                .map(|i| (i.node, i.wx, max_b - i.node.height))
                .collect()
        }
        AlignOp::CenterY => {
            let min_y = items.iter().map(|i| i.wy).fold(f64::INFINITY, f64::min);
            let max_b = items
                .iter()
                .map(|i| i.wy + i.node.height)
                .fold(f64::NEG_INFINITY, f64::max);
            let cy = (min_y + max_b) * 0.5;
            items
                .iter()
                .map(|i| (i.node, i.wx, cy - i.node.height * 0.5))
                .collect()
        }
        AlignOp::DistributeH => {
            items.sort_by(|a, b| a.wx.total_cmp(&b.wx).then_with(|| a.node.id.cmp(&b.node.id)));
            let first = &items[0];
            let last = &items[items.len() - 1];
            let total_span = (last.wx + last.node.width) - first.wx;
            let sum_widths: f64 = items.iter().map(|i| i.node.width).sum();
            let gap = (total_span - sum_widths) / ((items.len() - 1) as f64);

            let mut cursor = first.wx;
            let mut out = Vec::with_capacity(items.len());
            for item in &items {
                out.push((item.node, cursor, item.wy));
                cursor += item.node.width + gap;
            }
            out
        }
        AlignOp::DistributeV => {
            items.sort_by(|a, b| a.wy.total_cmp(&b.wy).then_with(|| a.node.id.cmp(&b.node.id)));
            let first = &items[0];
            let last = &items[items.len() - 1];
            let total_span = (last.wy + last.node.height) - first.wy;
            let sum_heights: f64 = items.iter().map(|i| i.node.height).sum();
            let gap = (total_span - sum_heights) / ((items.len() - 1) as f64);

            let mut cursor = first.wy;
            let mut out = Vec::with_capacity(items.len());
            for item in &items {
                out.push((item.node, item.wx, cursor));
                cursor += item.node.height + gap;
            }
            out
        }
    };

    // 转换回各自父节点的局部坐标系
    let mut results = Vec::with_capacity(target_worlds.len());
    for (node, twx, twy) in target_worlds {
        let (lx, ly) = to_local(node.parent_id.as_deref(), twx, twy, &map)?;
        results.push((node.id.clone(), lx, ly));
    }
    Ok(results)
}

/// PureRef 四种非破坏性图片规格化。
///
/// 返回每个选中节点的 `(node_id, new_width, new_height)`。
pub fn normalize_nodes(
    selected_ids: &[String],
    all_nodes: &[NodeGeo],
    mode: NormalizeMode,
) -> MiaoResult<Vec<(String, f64, f64)>> {
    if selected_ids.is_empty() {
        return Ok(Vec::new());
    }

    let map = index_nodes(all_nodes);
    let mut selected = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        let n = *map
            .get(id.as_str())
            .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {id} 不存在")))?;
        selected.push(n);
    }

    let count = selected.len() as f64;
    let out = match mode {
        NormalizeMode::SameWidth(explicit) => {
            let target_w = resolve_positive(
                explicit,
                selected.iter().map(|n| n.width.max(1.0)).sum::<f64>() / count,
                "目标宽度",
            )?;
            selected
                .iter()
                .map(|n| {
                    let r = aspect_ratio(n);
                    (n.id.clone(), target_w, target_w / r)
                })
                .collect()
        }
        NormalizeMode::SameHeight(explicit) => {
            let target_h = resolve_positive(
                explicit,
                selected.iter().map(|n| n.height.max(1.0)).sum::<f64>() / count,
                "目标高度",
            )?;
            selected
                .iter()
                .map(|n| {
                    let r = aspect_ratio(n);
                    (n.id.clone(), target_h * r, target_h)
                })
                .collect()
        }
        NormalizeMode::SameArea(explicit) => {
            let avg_area = selected
                .iter()
                .map(|n| (n.width * n.height).max(1.0))
                .sum::<f64>()
                / count;
            let target_area = resolve_positive(explicit, avg_area, "目标面积")?;
            selected
                .iter()
                .map(|n| {
                    let r = aspect_ratio(n);
                    (
                        n.id.clone(),
                        (target_area * r).sqrt(),
                        (target_area / r).sqrt(),
                    )
                })
                .collect()
        }
        NormalizeMode::SameScale(scale) => {
            if !scale.is_finite() || scale <= 0.0 {
                return Err(MiaoError::InvalidArgs(format!(
                    "统一缩放倍率必须为正数，实际: {scale}"
                )));
            }
            selected
                .iter()
                .map(|n| {
                    let nw = n.natural_width.filter(|v| *v > 0.0).unwrap_or(n.width.max(1.0));
                    let nh = n
                        .natural_height
                        .filter(|v| *v > 0.0)
                        .unwrap_or(n.height.max(1.0));
                    (n.id.clone(), nw * scale, nh * scale)
                })
                .collect()
        }
    };

    Ok(out)
}

fn index_nodes(nodes: &[NodeGeo]) -> HashMap<&str, &NodeGeo> {
    nodes.iter().map(|n| (n.id.as_str(), n)).collect()
}

/// 原始宽高比 $r = \text{naturalW} / \text{naturalH}$；缺失时退回显示宽高比或 `1.0`。
fn aspect_ratio(n: &NodeGeo) -> f64 {
    if let (Some(nw), Some(nh)) = (n.natural_width, n.natural_height) {
        if nw > 0.0 && nh > 0.0 {
            return nw / nh;
        }
    }
    if n.width > 0.0 && n.height > 0.0 {
        return n.width / n.height;
    }
    1.0
}

fn resolve_positive(explicit: Option<f64>, fallback: f64, label: &str) -> MiaoResult<f64> {
    match explicit {
        Some(v) => {
            if !v.is_finite() || v <= 0.0 {
                return Err(MiaoError::InvalidArgs(format!("{label}必须为正数，实际: {v}")));
            }
            Ok(v)
        }
        None => Ok(fallback.max(1.0)),
    }
}
