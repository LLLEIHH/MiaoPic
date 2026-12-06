//! 白板几何运算与分数索引单元测试（Step 1.6）。

use super::geometry::{
    align_nodes, normalize_nodes, reparent_node, to_local, to_world, AlignOp, NodeGeo,
    NormalizeMode,
};
use super::zorder::{bring_to_front, move_between, next_bottom, next_top, send_to_back, ZOrderChange};
use std::collections::HashMap;

fn approx(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "expected {b}, got {a}");
}

fn geo(id: &str, parent: Option<&str>, x: f64, y: f64, w: f64, h: f64) -> NodeGeo {
    NodeGeo {
        id: id.into(),
        parent_id: parent.map(str::to_string),
        x,
        y,
        width: w,
        height: h,
        natural_width: None,
        natural_height: None,
    }
}

fn img_geo(id: &str, w: f64, h: f64, nw: f64, nh: f64) -> NodeGeo {
    NodeGeo {
        id: id.into(),
        parent_id: None,
        x: 0.0,
        y: 0.0,
        width: w,
        height: h,
        natural_width: Some(nw),
        natural_height: Some(nh),
    }
}

#[test]
fn world_and_local_round_trip_matches_design_doc_example() {
    // 对齐 miaopic_v1_3.md §七.4.2 示例
    let nodes = vec![
        geo("frame_1", None, 120.0, 80.0, 600.0, 420.0),
        geo("img_in_frame", Some("frame_1"), 24.0, 56.0, 200.0, 150.0),
        geo("img_root", None, 800.0, 120.0, 200.0, 150.0),
    ];
    let map: HashMap<&str, &NodeGeo> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    let (wx, wy) = to_world("img_in_frame", &map).unwrap();
    approx(wx, 144.0);
    approx(wy, 136.0);

    let (lx, ly) = to_local(Some("frame_1"), wx, wy, &map).unwrap();
    approx(lx, 24.0);
    approx(ly, 56.0);

    // 拖入小画板：视觉世界坐标 (800, 120) -> 相对 frame_1 (120, 80) 的局部 (680, 40)
    let (in_x, in_y) = reparent_node("img_root", Some("frame_1"), &nodes).unwrap();
    approx(in_x, 680.0);
    approx(in_y, 40.0);

    // 拖出小画板：相对 frame_1 的 (24, 56) -> 根画布 (144, 136)
    let (out_x, out_y) = reparent_node("img_in_frame", None, &nodes).unwrap();
    approx(out_x, 144.0);
    approx(out_y, 136.0);
}

#[test]
fn reparent_rejects_self_and_descendant_cycle() {
    let nodes = vec![
        geo("f1", None, 0.0, 0.0, 400.0, 400.0),
        geo("f2", Some("f1"), 20.0, 20.0, 200.0, 200.0),
    ];
    assert!(reparent_node("f1", Some("f1"), &nodes).is_err());
    assert!(reparent_node("f1", Some("f2"), &nodes).is_err());
}

#[test]
fn cross_frame_align_converts_via_world_coords_and_back_to_local() {
    // frame_a 在 (100, 50)，子图 a1 局部 (30, 40) => 世界 (130, 90), 宽 100
    // frame_b 在 (400, 200)，子图 b1 局部 (20, 10) => 世界 (420, 210), 宽 80
    // 根图 r1 在世界 (250, 300), 宽 120
    let nodes = vec![
        geo("frame_a", None, 100.0, 50.0, 300.0, 300.0),
        geo("a1", Some("frame_a"), 30.0, 40.0, 100.0, 60.0),
        geo("frame_b", None, 400.0, 200.0, 300.0, 300.0),
        geo("b1", Some("frame_b"), 20.0, 10.0, 80.0, 60.0),
        geo("r1", None, 250.0, 300.0, 120.0, 60.0),
    ];
    let sel = vec!["a1".into(), "b1".into(), "r1".into()];

    // 左对齐：最小世界 x = 130
    let left = align_nodes(&sel, &nodes, AlignOp::Left).unwrap();
    let left_map: HashMap<&str, (f64, f64)> =
        left.iter().map(|(id, x, y)| (id.as_str(), (*x, *y))).collect();
    // a1 局部 x = 130 - 100 = 30
    approx(left_map["a1"].0, 30.0);
    // b1 局部 x = 130 - 400 = -270 (世界 = 400 + (-270) = 130)
    approx(left_map["b1"].0, -270.0);
    // r1 局部 x = 130
    approx(left_map["r1"].0, 130.0);

    // 水平等距分布：
    // 排序后 a1(wx=130, w=100) / r1(wx=250, w=120) / b1(wx=420, w=80)
    // 总跨度 = (420 + 80) - 130 = 370；总宽 = 300；gap = (370 - 300)/2 = 35
    // 新世界 x：a1=130, r1=130+100+35=265, b1=265+120+35=420
    let dist = align_nodes(&sel, &nodes, AlignOp::DistributeH).unwrap();
    let dist_map: HashMap<&str, (f64, f64)> =
        dist.iter().map(|(id, x, y)| (id.as_str(), (*x, *y))).collect();
    approx(dist_map["a1"].0, 30.0);
    approx(dist_map["r1"].0, 265.0);
    approx(dist_map["b1"].0, 20.0);
}

#[test]
fn pureref_four_normalization_modes_preserve_aspect_and_formulas() {
    // 图 1：1600×800 (r = 2.0)，当前显示 300×150
    // 图 2：600×1200 (r = 0.5)，当前显示 100×200
    let nodes = vec![
        img_geo("wide", 300.0, 150.0, 1600.0, 800.0),
        img_geo("tall", 100.0, 200.0, 600.0, 1200.0),
    ];
    let sel = vec!["wide".into(), "tall".into()];

    // 1. 统一宽度 W=400
    let sw = normalize_nodes(&sel, &nodes, NormalizeMode::SameWidth(Some(400.0))).unwrap();
    approx(sw[0].1, 400.0);
    approx(sw[0].2, 200.0);
    approx(sw[1].1, 400.0);
    approx(sw[1].2, 800.0);

    // 2. 统一高度 H=300
    let sh = normalize_nodes(&sel, &nodes, NormalizeMode::SameHeight(Some(300.0))).unwrap();
    approx(sh[0].1, 600.0);
    approx(sh[0].2, 300.0);
    approx(sh[1].1, 150.0);
    approx(sh[1].2, 300.0);

    // 3. 统一面积 A=40000（视觉重量完全相等）
    let sa = normalize_nodes(&sel, &nodes, NormalizeMode::SameArea(Some(40_000.0))).unwrap();
    approx(sa[0].1 * sa[0].2, 40_000.0);
    approx(sa[1].1 * sa[1].2, 40_000.0);
    approx(sa[0].1 / sa[0].2, 2.0);
    approx(sa[1].1 / sa[1].2, 0.5);

    // 4. 统一缩放 s=0.25（基于 natural 尺寸）
    let ss = normalize_nodes(&sel, &nodes, NormalizeMode::SameScale(0.25)).unwrap();
    approx(ss[0].1, 400.0);
    approx(ss[0].2, 200.0);
    approx(ss[1].1, 150.0);
    approx(ss[1].2, 300.0);
}

#[test]
fn zorder_fractional_indexing_updates_single_row_and_maintains_order() {
    let z1 = next_top(&[]).unwrap();
    let z2 = next_top(&[&z1]).unwrap();
    let z3 = next_top(&[&z1, &z2]).unwrap();
    assert!(z1 < z2 && z2 < z3);

    let z0 = next_bottom(&[&z1, &z2, &z3]).unwrap();
    assert!(z0 < z1);

    let ordered = vec![
        ("a".into(), z1.clone()),
        ("b".into(), z2.clone()),
        ("c".into(), z3.clone()),
    ];

    // 置顶 a：单行更新且严格大于 c
    let ZOrderChange::Single { node_id, z_index } = bring_to_front(&ordered, "a").unwrap() else {
        panic!("expected single update");
    };
    assert_eq!(node_id, "a");
    assert!(z_index > z3);

    // 置底 c：单行更新且严格小于 a
    let ZOrderChange::Single { node_id, z_index } = send_to_back(&ordered, "c").unwrap() else {
        panic!("expected single update");
    };
    assert_eq!(node_id, "c");
    assert!(z_index < z1);

    // 把 c 夹在 a 与 b 之间（insert_index = 1）
    let ZOrderChange::Single { node_id, z_index } = move_between(&ordered, "c", 1).unwrap() else {
        panic!("expected single update");
    };
    assert_eq!(node_id, "c");
    assert!(z_index > z1 && z_index < z2);
}
