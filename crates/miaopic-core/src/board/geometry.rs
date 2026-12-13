//! 白板几何运算：局部↔世界坐标、跨小画板对齐/分布、PureRef 四种规格化（纯函数、零 IO）。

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
    pub rotation: f64,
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

/// PureRef 四种非破坏性图片规格化模式（目标传 `None` 时自动按均值推导）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NormalizeMode {
    SameWidth(Option<f64>),
    SameHeight(Option<f64>),
    SameArea(Option<f64>),
    SameScale(f64),
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

#[derive(Clone, Copy)]
enum AlignKind {
    Start,
    Center,
    End,
    Distribute,
}

struct WorldItem<'a> {
    node: &'a NodeGeo,
    wx: f64,
    wy: f64,
    ax: f64,
    ay: f64,
    bw: f64,
    bh: f64,
}

impl Axis {
    fn pos(self, i: &WorldItem<'_>) -> f64 {
        match self { Self::X => i.ax, Self::Y => i.ay }
    }
    fn size(self, i: &WorldItem<'_>) -> f64 {
        match self { Self::X => i.bw, Self::Y => i.bh }
    }
    fn with_pos(self, i: &WorldItem<'_>, target_aabb_pos: f64) -> (f64, f64) {
        match self {
            Self::X => (target_aabb_pos + (i.bw - i.node.width) * 0.5, i.wy),
            Self::Y => (i.wx, target_aabb_pos + (i.bh - i.node.height) * 0.5),
        }
    }
}

/// 计算绕中心旋转 `rotation_deg`（角度制）后的精确轴对齐包围盒尺寸 `(bw, bh)`。
pub(crate) fn rotated_aabb_size(width: f64, height: f64, rotation_deg: f64) -> (f64, f64) {
    if !rotation_deg.is_finite() || rotation_deg.abs() <= 1e-6 {
        return (width, height);
    }
    let rad = rotation_deg.to_radians();
    let c = rad.cos().abs();
    let s = rad.sin().abs();
    (width * c + height * s, width * s + height * c)
}

/// 对 `selected_ids` 保序去重，并剔除祖先 Frame 同时被选中的后代节点（避免父子双重平移）。
pub(crate) fn filter_top_level_selected<'a>(
    selected_ids: &'a [String],
    map: &HashMap<&str, &NodeGeo>,
) -> MiaoResult<Vec<&'a str>> {
    let mut seen = HashSet::with_capacity(selected_ids.len());
    let mut unique = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        if !map.contains_key(id.as_str()) {
            return Err(MiaoError::AssetNotFound(format!("白板节点 {id} 不存在")));
        }
        if seen.insert(id.as_str()) {
            unique.push(id.as_str());
        }
    }

    let mut filtered = Vec::with_capacity(unique.len());
    for id in unique {
        let mut has_selected_ancestor = false;
        let mut cur = map[id].parent_id.as_deref();
        let mut visited = HashSet::new();
        while let Some(pid) = cur {
            if !visited.insert(pid) {
                return Err(MiaoError::InvalidArgs(format!("白板节点父子关系存在循环引用: {pid}")));
            }
            if seen.contains(pid) {
                has_selected_ancestor = true;
                break;
            }
            let parent = map
                .get(pid)
                .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {pid} 不存在")))?;
            cur = parent.parent_id.as_deref();
        }
        if !has_selected_ancestor {
            filtered.push(id);
        }
    }
    Ok(filtered)
}

/// 计算节点在根画布（世界坐标系）下的左上角位置（带防环保护）。
pub fn to_world(node_id: &str, nodes: &HashMap<&str, &NodeGeo>) -> MiaoResult<(f64, f64)> {
    let mut visited = HashSet::new();
    let mut cur = node_id;
    let (mut wx, mut wy) = (0.0, 0.0);
    loop {
        if !visited.insert(cur) {
            return Err(MiaoError::InvalidArgs(format!("白板节点父子关系存在循环引用: {cur}")));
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

/// 将世界坐标换算为父节点下的局部坐标（`parent_id == None` 直接返回世界坐标）。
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

/// 节点拖入 / 拖出小画板，保持视觉世界坐标不变，并禁止挂到自己或后代下。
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
        let mut cur = Some(target_parent);
        let mut guard = HashSet::new();
        while let Some(id) = cur {
            if id == node_id {
                return Err(MiaoError::InvalidArgs("不能将父节点拖入其后代节点中".into()));
            }
            if !guard.insert(id) {
                return Err(MiaoError::InvalidArgs(format!("白板节点父子关系存在循环引用: {id}")));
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

/// 跨小画板对齐 / 等距分布，返回 `(node_id, new_local_x, new_local_y)`。
pub fn align_nodes(
    selected_ids: &[String],
    all_nodes: &[NodeGeo],
    op: AlignOp,
) -> MiaoResult<Vec<(String, f64, f64)>> {
    let (axis, kind) = match op {
        AlignOp::Left => (Axis::X, AlignKind::Start),
        AlignOp::CenterX => (Axis::X, AlignKind::Center),
        AlignOp::Right => (Axis::X, AlignKind::End),
        AlignOp::DistributeH => (Axis::X, AlignKind::Distribute),
        AlignOp::Top => (Axis::Y, AlignKind::Start),
        AlignOp::CenterY => (Axis::Y, AlignKind::Center),
        AlignOp::Bottom => (Axis::Y, AlignKind::End),
        AlignOp::DistributeV => (Axis::Y, AlignKind::Distribute),
    };
    let min_count = if matches!(kind, AlignKind::Distribute) { 3 } else { 2 };
    if selected_ids.len() < min_count {
        return Ok(Vec::new());
    }

    let map = index_nodes(all_nodes);
    let effective_ids = filter_top_level_selected(selected_ids, &map)?;
    if effective_ids.len() < min_count {
        return Ok(Vec::new());
    }
    let mut items = Vec::with_capacity(effective_ids.len());
    for id in effective_ids {
        let node = map[id];
        let (wx, wy) = to_world(id, &map)?;
        let (bw, bh) = rotated_aabb_size(node.width, node.height, node.rotation);
        let ax = wx + (node.width - bw) * 0.5;
        let ay = wy + (node.height - bh) * 0.5;
        items.push(WorldItem { node, wx, wy, ax, ay, bw, bh });
    }

    let target_worlds: Vec<(&NodeGeo, f64, f64)> = match kind {
        AlignKind::Start => {
            let min_p = items.iter().map(|i| axis.pos(i)).fold(f64::INFINITY, f64::min);
            items.iter().map(|i| { let (x, y) = axis.with_pos(i, min_p); (i.node, x, y) }).collect()
        }
        AlignKind::End => {
            let max_e = items
                .iter()
                .map(|i| axis.pos(i) + axis.size(i))
                .fold(f64::NEG_INFINITY, f64::max);
            items.iter().map(|i| {
                let (x, y) = axis.with_pos(i, max_e - axis.size(i));
                (i.node, x, y)
            }).collect()
        }
        AlignKind::Center => {
            let min_p = items.iter().map(|i| axis.pos(i)).fold(f64::INFINITY, f64::min);
            let max_e = items
                .iter()
                .map(|i| axis.pos(i) + axis.size(i))
                .fold(f64::NEG_INFINITY, f64::max);
            let mid = (min_p + max_e) * 0.5;
            items.iter().map(|i| {
                let (x, y) = axis.with_pos(i, mid - axis.size(i) * 0.5);
                (i.node, x, y)
            }).collect()
        }
        AlignKind::Distribute => {
            items.sort_by(|a, b| {
                axis.pos(a).total_cmp(&axis.pos(b)).then_with(|| a.node.id.cmp(&b.node.id))
            });
            let first = &items[0];
            let last = &items[items.len() - 1];
            let total_span = (axis.pos(last) + axis.size(last)) - axis.pos(first);
            let sum_sizes: f64 = items.iter().map(|i| axis.size(i)).sum();
            let gap = (total_span - sum_sizes) / ((items.len() - 1) as f64);

            let mut cursor = axis.pos(first);
            let mut out = Vec::with_capacity(items.len());
            for i in &items {
                let (x, y) = axis.with_pos(i, cursor);
                out.push((i.node, x, y));
                cursor += axis.size(i) + gap;
            }
            out
        }
    };

    let mut results = Vec::with_capacity(target_worlds.len());
    for (node, twx, twy) in target_worlds {
        let (lx, ly) = to_local(node.parent_id.as_deref(), twx, twy, &map)?;
        results.push((node.id.clone(), lx, ly));
    }
    Ok(results)
}

/// PureRef 四种非破坏性图片规格化，返回 `(node_id, new_width, new_height)`。
pub fn normalize_nodes(
    selected_ids: &[String],
    all_nodes: &[NodeGeo],
    mode: NormalizeMode,
) -> MiaoResult<Vec<(String, f64, f64)>> {
    if selected_ids.is_empty() {
        return Ok(Vec::new());
    }
    let map = index_nodes(all_nodes);
    let mut seen = HashSet::with_capacity(selected_ids.len());
    let mut selected = Vec::with_capacity(selected_ids.len());
    for id in selected_ids {
        let node = *map
            .get(id.as_str())
            .ok_or_else(|| MiaoError::AssetNotFound(format!("白板节点 {id} 不存在")))?;
        if seen.insert(id.as_str()) {
            selected.push(node);
        }
    }
    let count = selected.len() as f64;

    let out = match mode {
        NormalizeMode::SameWidth(explicit) => {
            let avg = selected.iter().map(|n| n.width.max(1.0)).sum::<f64>() / count;
            let w = resolve_positive(explicit, avg, "目标宽度")?;
            selected.iter().map(|n| (n.id.clone(), w, w / aspect_ratio(n))).collect()
        }
        NormalizeMode::SameHeight(explicit) => {
            let avg = selected.iter().map(|n| n.height.max(1.0)).sum::<f64>() / count;
            let h = resolve_positive(explicit, avg, "目标高度")?;
            selected.iter().map(|n| (n.id.clone(), h * aspect_ratio(n), h)).collect()
        }
        NormalizeMode::SameArea(explicit) => {
            let avg = selected.iter().map(|n| (n.width * n.height).max(1.0)).sum::<f64>() / count;
            let a = resolve_positive(explicit, avg, "目标面积")?;
            selected
                .iter()
                .map(|n| {
                    let r = aspect_ratio(n);
                    (n.id.clone(), (a * r).sqrt(), (a / r).sqrt())
                })
                .collect()
        }
        NormalizeMode::SameScale(scale) => {
            let s = resolve_positive(Some(scale), 1.0, "统一缩放倍率")?;
            selected
                .iter()
                .map(|n| {
                    let nw = n.natural_width.filter(|v| *v > 0.0).unwrap_or(n.width.max(1.0));
                    let nh = n.natural_height.filter(|v| *v > 0.0).unwrap_or(n.height.max(1.0));
                    (n.id.clone(), nw * s, nh * s)
                })
                .collect()
        }
    };
    Ok(out)
}

fn index_nodes(nodes: &[NodeGeo]) -> HashMap<&str, &NodeGeo> {
    nodes.iter().map(|n| (n.id.as_str(), n)).collect()
}

fn aspect_ratio(n: &NodeGeo) -> f64 {
    if let (Some(nw), Some(nh)) = (n.natural_width, n.natural_height) {
        if nw > 0.0 && nh > 0.0 {
            return nw / nh;
        }
    }
    if n.width > 0.0 && n.height > 0.0 { n.width / n.height } else { 1.0 }
}

fn resolve_positive(explicit: Option<f64>, fallback: f64, label: &str) -> MiaoResult<f64> {
    match explicit {
        Some(v) if v.is_finite() && v > 0.0 => Ok(v),
        Some(v) => Err(MiaoError::InvalidArgs(format!("{label}必须为正数，实际: {v}"))),
        None => Ok(fallback.max(1.0)),
    }
}
