//! Step 1.6 白板纯内存几何与图层 FFI 运算（从 `board_ops.rs` 拆出，严守单文件 ≤ 400 行）。

use miaopic_core::board::{self, AlignOp, ArrangeMode, NodeGeo, NormalizeMode, ZOrderChange};
use serde::Deserialize;

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};
use crate::library::json_ok;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeGeoReqDto {
    id: String,
    #[serde(default)]
    parent_id: Option<String>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    #[serde(default)]
    rotation: f64,
    #[serde(default)]
    natural_width: Option<f64>,
    #[serde(default)]
    natural_height: Option<f64>,
    #[serde(default)]
    z_index: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeoOpReqDto {
    op: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    target_value: Option<f64>,
    #[serde(default)]
    target_id: String,
    #[serde(default)]
    new_parent_id: Option<String>,
    #[serde(default)]
    selected_ids: Vec<String>,
    #[serde(default)]
    nodes: Vec<NodeGeoReqDto>,
}

/// 纯内存同步执行白板几何与图层运算（对齐 / PureRef 规格化 / 跨小画板重挂 / Fractional Z-Order）。
pub(crate) fn board_geometry_op_sync(req_json: &str) -> MiaoFfiResult {
    let req: GeoOpReqDto = match serde_json::from_str(req_json) {
        Ok(v) => v,
        Err(e) => {
            return MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("geo_req 解析失败: {e}"));
        }
    };
    let geos: Vec<NodeGeo> = req
        .nodes
        .iter()
        .map(|n| NodeGeo {
            id: n.id.clone(),
            parent_id: n.parent_id.clone().filter(|s| !s.is_empty()),
            x: n.x,
            y: n.y,
            width: n.width,
            height: n.height,
            rotation: n.rotation,
            natural_width: n.natural_width,
            natural_height: n.natural_height,
        })
        .collect();

    match req.op.as_str() {
        "align" => {
            let aop = match req.mode.as_str() {
                "left" => AlignOp::Left,
                "centerX" => AlignOp::CenterX,
                "right" => AlignOp::Right,
                "top" => AlignOp::Top,
                "centerY" => AlignOp::CenterY,
                "bottom" => AlignOp::Bottom,
                "distributeH" => AlignOp::DistributeH,
                "distributeV" => AlignOp::DistributeV,
                other => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("未知对齐模式: {other}"),
                    );
                }
            };
            match board::align_nodes(&req.selected_ids, &geos, aop) {
                Ok(items) => {
                    let updates: Vec<_> = items
                        .into_iter()
                        .map(|(id, x, y)| serde_json::json!({ "id": id, "x": x, "y": y }))
                        .collect();
                    json_ok(&serde_json::json!({ "updates": updates }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "normalize" => {
            let nmode = match req.mode.as_str() {
                "same_width" => NormalizeMode::SameWidth(req.target_value),
                "same_height" => NormalizeMode::SameHeight(req.target_value),
                "same_area" => NormalizeMode::SameArea(req.target_value),
                "same_scale" => NormalizeMode::SameScale(req.target_value.unwrap_or(1.0)),
                other => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("未知规格化模式: {other}"),
                    );
                }
            };
            match board::normalize_nodes(&req.selected_ids, &geos, nmode) {
                Ok(items) => {
                    let updates: Vec<_> = items
                        .into_iter()
                        .map(|(id, w, h)| serde_json::json!({ "id": id, "width": w, "height": h }))
                        .collect();
                    json_ok(&serde_json::json!({ "updates": updates }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "arrange" => {
            let amode = match req.mode.as_str() {
                "compact" => ArrangeMode::Compact,
                "grid" => ArrangeMode::Grid,
                "row" => ArrangeMode::Row,
                "column" => ArrangeMode::Column,
                other => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("未知自动排列模式: {other}"),
                    );
                }
            };
            let gap = req.target_value.unwrap_or(14.0);
            match board::arrange_nodes(&req.selected_ids, &geos, amode, gap) {
                Ok(items) => {
                    let updates: Vec<_> = items
                        .into_iter()
                        .map(|(id, x, y)| serde_json::json!({ "id": id, "x": x, "y": y }))
                        .collect();
                    json_ok(&serde_json::json!({ "updates": updates }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "reparent" => {
            let np = req.new_parent_id.as_deref().filter(|s| !s.is_empty());
            match board::reparent_node(&req.target_id, np, &geos) {
                Ok((lx, ly)) => json_ok(&serde_json::json!({
                    "id": req.target_id,
                    "parentId": np,
                    "x": lx,
                    "y": ly,
                })),
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "zorder" => {
            let ordered: Vec<(String, String)> =
                req.nodes.iter().map(|n| (n.id.clone(), n.z_index.clone())).collect();
            let change = match req.mode.as_str() {
                "front" => board::bring_to_front(&ordered, &req.target_id),
                "back" => board::send_to_back(&ordered, &req.target_id),
                "up" => board::bring_forward(&ordered, &req.target_id),
                "down" => board::send_backward(&ordered, &req.target_id),
                "batch_front" => board::bring_batch_to_front(&ordered, &req.selected_ids),
                "batch_back" => board::send_batch_to_back(&ordered, &req.selected_ids),
                other => {
                    return MiaoFfiResult::err(
                        MiaoFfiErrorCode::InvalidArgs,
                        format!("未知图层操作: {other}"),
                    );
                }
            };
            match change {
                Ok(ZOrderChange::Single { node_id, z_index }) => {
                    json_ok(&serde_json::json!({ "updates": [{ "id": node_id, "zIndex": z_index }] }))
                }
                Ok(ZOrderChange::Renumber(pairs)) => {
                    let updates: Vec<_> = pairs
                        .into_iter()
                        .map(|(id, z)| serde_json::json!({ "id": id, "zIndex": z }))
                        .collect();
                    json_ok(&serde_json::json!({ "updates": updates }))
                }
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        "next_top_z" => {
            let after = req.mode.trim();
            let after_opt = if after.is_empty() { None } else { Some(after) };
            match miaopic_core::db::fractional::between(after_opt, None) {
                Ok(z) => json_ok(&serde_json::json!({ "zIndex": z })),
                Err(e) => MiaoFfiResult::from_core_error(&e),
            }
        }
        other => MiaoFfiResult::err(MiaoFfiErrorCode::InvalidArgs, format!("未知几何操作: {other}")),
    }
}
