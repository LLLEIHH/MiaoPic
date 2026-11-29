//! [`super`] 瀑布流排版算法的单元测试。
//!
//! 覆盖重点（对应 AGENTS.md Step 0.4 验收 + 红线 5）：
//! - 空输入 / 单列 / 超高图 / 缺失宽高比
//! - 1 万张规模下的确定性与结构不变量
//! - 参数校验（非法输入必须显式报错，不静默兜底）
//!
//! 超大规模与精度相关的用例拆到 `layout_scale_tests.rs`（红线 8）。

use super::*;

/// 一个典型桌面窗口的内容宽度：1440 窗口 - 220 侧栏 - 左右内边距
fn desktop_config() -> LayoutConfig {
    LayoutConfig {
        container_width: 1180.0,
        column_count: 5,
        gap: 12.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    }
}

#[test]
fn empty_input_produces_zero_cards_and_offset_only_height() {
    let cfg = LayoutConfig {
        sub_folders_offset_y: 120.0,
        ..desktop_config()
    };
    let r = compute(&cfg, &[]).expect("空输入应成功");

    assert_eq!(r.total_count, 0);
    assert!(r.words.is_empty(), "空输入不应产生任何 word");
    assert_eq!(r.byte_len(), 0);
    // 没有卡片时，总高恰好等于顶部子文件夹区高度（不能是 0，否则容器塌陷）
    assert!((r.logical_height - 120.0).abs() < 1e-9, "实际 {}", r.logical_height);
}

#[test]
fn single_column_stacks_cards_vertically_at_x_zero() {
    let cfg = LayoutConfig {
        container_width: 400.0,
        column_count: 1,
        gap: 10.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };
    // 全部 1:1，单列宽 400 → 每张高 400 + 36
    let r = compute(&cfg, &[1.0, 1.0, 1.0]).unwrap();
    assert_eq!(r.total_count, 3);
    assert!((r.column_width - 400.0).abs() < 1e-9);

    for (i, expected_y) in [0.0_f64, 446.0, 892.0].iter().enumerate() {
        let card = pack::read_card(&r.words, i).unwrap();
        assert_eq!(card.item_index, i as u32);
        assert!(card.x.abs() < 1e-6, "单列 x 必须为 0，实际 {}", card.x);
        assert!(
            (f64::from(card.y) - expected_y).abs() < 1e-3,
            "第 {i} 张 y 应为 {expected_y}，实际 {}",
            card.y
        );
        assert!((f64::from(card.w) - 400.0).abs() < 1e-3);
        assert!((f64::from(card.h) - 436.0).abs() < 1e-3);
    }

    // 3 张卡 + 2 个间隙 = 3*436 + 2*10
    assert!(
        (r.logical_height - 1328.0).abs() < 1e-3,
        "实际 {}",
        r.logical_height
    );
}

#[test]
fn last_gap_is_not_included_in_logical_height() {
    // 若把最后一项之后的 gap 也算进总高，容器底部会多出一条空白，
    // 表现为「滚到底部还能继续往下拖」。
    let cfg = desktop_config();
    let r = compute(&cfg, &[1.0, 1.0, 1.0, 1.0, 1.0]).unwrap();

    // 5 列 5 张 = 每列刚好 1 张，总高应为单卡高（不含 gap）
    let card = pack::read_card(&r.words, 0).unwrap();
    assert!(
        (r.logical_height - f64::from(card.h)).abs() < 1e-3,
        "总高 {} 应等于单卡高 {}",
        r.logical_height,
        card.h
    );
}

#[test]
fn extra_tall_image_lands_in_shortest_column_and_does_not_overlap() {
    // 第 2 项是 1:32 的超长竖图：它应落在最矮列（即第 1 项之外的列），
    // 并且自身高度正确（列宽 100 / (1/32) = 3200）。
    let cfg = LayoutConfig {
        container_width: 212.0, // 2 列 × 100 + gap 12
        column_count: 2,
        gap: 12.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };
    let r = compute(&cfg, &[1.0, 1.0, 1.0 / 32.0]).unwrap();
    assert!((r.column_width - 100.0).abs() < 1e-9);

    let tall = pack::read_card(&r.words, 2).unwrap();
    assert!((f64::from(tall.h) - 3236.0).abs() < 1e-2, "实际 {}", tall.h);
    // 前两张都是 1:1（高 136），第 3 张落在 x=0 的列（更矮或平局取小下标）
    let first = pack::read_card(&r.words, 0).unwrap();
    assert!((tall.x - first.x).abs() < 1e-6, "应回落到 x 最小的列");
    // 148 = 首张高 136 + 行间 gap 12
    assert!(
        (f64::from(tall.y) - 148.0).abs() < 1e-3,
        "第 3 张应叠在第 1 张下方 148px 处，实际 {}",
        tall.y
    );

    // 逻辑总高由这一张决定
    assert!(
        (r.logical_height - (148.0 + 3236.0)).abs() < 1e-2,
        "实际 {}",
        r.logical_height
    );
}

#[test]
fn missing_aspect_falls_back_to_square() {
    // NaN / 0 / 负数 / 非有限值 / 越界值一律按 1:1 锁死（红线 5）
    let cfg = LayoutConfig {
        container_width: 100.0,
        column_count: 1,
        gap: 0.0,
        footer_height: 0.0,
        sub_folders_offset_y: 0.0,
    };
    let cases = [
        f64::NAN,
        0.0,
        -1.5,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1e-9, // 低于 MIN_VALID_ASPECT
        1e9,  // 高于 MAX_VALID_ASPECT
    ];

    for raw in cases {
        let r = compute(&cfg, &[raw]).unwrap();
        let card = pack::read_card(&r.words, 0).unwrap();
        assert!(
            card.h.is_finite(),
            "aspect={raw} 产生了非有限高度 {}",
            card.h
        );
        assert!(
            (f64::from(card.h) - 100.0).abs() < 1e-3,
            "aspect={raw} 应回退到 1:1（高 100），实际 {}",
            card.h
        );
    }
}

#[test]
fn sanitize_aspect_is_exact_at_boundaries() {
    // 边界值本身必须保留，不能误伤
    assert!((sanitize_aspect(MIN_VALID_ASPECT) - MIN_VALID_ASPECT).abs() < 1e-12);
    assert!((sanitize_aspect(MAX_VALID_ASPECT) - MAX_VALID_ASPECT).abs() < 1e-12);
    assert!((sanitize_aspect(1.0) - 1.0).abs() < 1e-12);
    // 越界一律回退
    assert!((sanitize_aspect(MIN_VALID_ASPECT * 0.5) - FALLBACK_ASPECT).abs() < 1e-12);
    assert!((sanitize_aspect(MAX_VALID_ASPECT * 2.0) - FALLBACK_ASPECT).abs() < 1e-12);
    assert!((sanitize_aspect(f64::NAN) - FALLBACK_ASPECT).abs() < 1e-12);
}

#[test]
fn sub_folder_offset_shifts_every_card_uniformly() {
    let base = desktop_config();
    let shifted = LayoutConfig {
        sub_folders_offset_y: 88.0,
        ..base
    };
    let ratios: Vec<f64> = (0..40).map(|i| 0.6 + f64::from(i) * 0.03).collect();

    let a = compute(&base, &ratios).unwrap();
    let b = compute(&shifted, &ratios).unwrap();

    for i in 0..40 {
        let ca = pack::read_card(&a.words, i).unwrap();
        let cb = pack::read_card(&b.words, i).unwrap();
        // x / w / h 完全不变，只有 y 整体平移
        assert!((ca.x - cb.x).abs() < 1e-6);
        assert!((ca.w - cb.w).abs() < 1e-6);
        assert!((ca.h - cb.h).abs() < 1e-6);
        assert!(
            (f64::from(cb.y) - (f64::from(ca.y) + 88.0)).abs() < 1e-3,
            "第 {i} 张 y 未正确平移"
        );
    }
    assert!(
        (b.logical_height - (a.logical_height + 88.0)).abs() < 1e-3,
        "总高也应整体平移"
    );
}

#[test]
fn ten_thousand_cards_have_expected_structure() {
    let cfg = desktop_config();
    let ratios = mock::generate_aspect_ratios(mock::DEFAULT_MOCK_COUNT, 0x5EED);
    let r = compute(&cfg, &ratios).expect("1 万张应成功");

    assert_eq!(r.total_count, 10_000);
    // 契约硬约束：byteLength === totalCount * 20
    assert_eq!(r.byte_len(), 10_000 * LAYOUT_STRIDE_BYTES);
    assert!(pack::assert_buffer_len(r.byte_len(), r.total_count as usize));
    assert_eq!(r.words.len(), 10_000 * LAYOUT_STRIDE_WORDS);

    // 每张卡片都必须落在容器内且高度为正
    let mut max_bottom = 0.0_f64;
    for i in 0..10_000usize {
        let c = pack::read_card(&r.words, i).unwrap();
        assert_eq!(c.item_index, i as u32, "itemIndex 必须等于下标");
        assert!(c.x >= -1e-6, "第 {i} 张 x 为负: {}", c.x);
        assert!(c.w > 0.0, "第 {i} 张宽度非正: {}", c.w);
        assert!(c.h > 0.0, "第 {i} 张高度非正: {}", c.h);
        assert!(c.y >= -1e-6, "第 {i} 张 y 为负: {}", c.y);
        // x + w 不得越过容器右边界
        assert!(
            f64::from(c.x) + f64::from(c.w) <= cfg.container_width + 0.05,
            "第 {i} 张越过右边界: {} + {} > {}",
            c.x,
            c.w,
            cfg.container_width
        );
        max_bottom = max_bottom.max(f64::from(c.y) + f64::from(c.h));
    }
    // logicalHeight 必须覆盖所有卡片底边
    assert!(
        r.logical_height + 1e-2 >= max_bottom,
        "总高 {} 未覆盖最低卡片底边 {max_bottom}",
        r.logical_height
    );
}

#[test]
fn no_vertical_overlap_within_the_same_column() {
    // 这是「零漂移」的几何前提：同列卡片绝不能互相压盖，
    // 否则滚动时会出现卡片互相穿插的视觉跳变。
    let cfg = desktop_config();
    let ratios = mock::generate_aspect_ratios(2_000, 7);
    let r = compute(&cfg, &ratios).unwrap();

    // 按 x 分列收集 (y, y+h)
    let mut columns: std::collections::BTreeMap<u32, Vec<(f64, f64)>> = Default::default();
    for i in 0..2_000usize {
        let c = pack::read_card(&r.words, i).unwrap();
        columns
            .entry(c.x.to_bits())
            .or_default()
            .push((f64::from(c.y), f64::from(c.y) + f64::from(c.h)));
    }
    assert_eq!(columns.len(), 5, "应恰好用到 5 列");

    for (key, mut spans) in columns {
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in spans.windows(2) {
            let (_, prev_bottom) = pair[0];
            let (next_top, _) = pair[1];
            assert!(
                next_top >= prev_bottom - 1e-2,
                "列 {key:#x} 出现重叠: 上一张底边 {prev_bottom} > 下一张顶边 {next_top}"
            );
        }
    }
}

#[test]
fn layout_is_bit_identical_across_runs() {
    // 「确定性」是可验收的性质，不是口号：同一输入必须得到逐字节相同的 buffer。
    let cfg = desktop_config();
    let ratios = mock::generate_aspect_ratios(mock::DEFAULT_MOCK_COUNT, 42);
    let a = compute(&cfg, &ratios).unwrap();
    let b = compute(&cfg, &ratios).unwrap();

    assert_eq!(a.words, b.words, "两次排版产生了不同的 buffer");
    assert_eq!(a.logical_height.to_bits(), b.logical_height.to_bits());
}

#[test]
fn mock_generator_is_deterministic_per_seed_and_varies_across_seeds() {
    let a = mock::generate_aspect_ratios(500, 1);
    let b = mock::generate_aspect_ratios(500, 1);
    let c = mock::generate_aspect_ratios(500, 2);
    // 序列里含 NaN，只能按位比较（见 testutil::same_bits 的说明）
    assert!(testutil::same_bits(&a, &b), "同 seed 必须逐位相同");
    assert!(!testutil::same_bits(&a, &c), "不同 seed 应产生不同序列");

    // 注入的「缺失宽高比」位置必须精确命中
    let every = mock::MISSING_ASPECT_EVERY as usize;
    for (i, v) in a.iter().enumerate() {
        if (i + 1) % every == 0 {
            assert!(v.is_nan(), "第 {i} 项应注入 NaN");
        } else {
            assert!(v.is_finite() && *v > 0.0, "第 {i} 项应为正有限值，实际 {v}");
        }
    }
}

#[test]
fn compute_grid_aligns_rows_uniformly_with_square_media_cells() {
    let cfg = LayoutConfig {
        container_width: 624.0, // 3 列 × 200 + 2 × 12
        column_count: 3,
        gap: 12.0,
        footer_height: 44.0,
        sub_folders_offset_y: 20.0,
    };
    let r = compute_grid(&cfg, 7).expect("网格布局应成功");
    assert_eq!(r.total_count, 7);
    assert_eq!(r.byte_len(), 7 * LAYOUT_STRIDE_BYTES);
    assert!((r.column_width - 200.0).abs() < 1e-9);

    let cell_h = 244.0_f64;
    let row_step = cell_h + 12.0;
    for i in 0..7usize {
        let c = pack::read_card(&r.words, i).unwrap();
        let expected_x = (i % 3) as f64 * 212.0;
        let expected_y = 20.0 + (i / 3) as f64 * row_step;
        assert_eq!(c.item_index, i as u32);
        assert!((f64::from(c.x) - expected_x).abs() < 1e-3);
        assert!((f64::from(c.y) - expected_y).abs() < 1e-3);
        assert!((f64::from(c.w) - 200.0).abs() < 1e-3);
        assert!((f64::from(c.h) - cell_h).abs() < 1e-3);
    }

    // 3 行（7 张 / 3 列），不含末行之后的 gap
    let expected_total_h = 20.0 + 3.0 * cell_h + 2.0 * 12.0;
    assert!((r.logical_height - expected_total_h).abs() < 1e-3);

    // 空网格仅保留 sub_folders_offset_y
    let empty = compute_grid(&cfg, 0).expect("空网格应成功");
    assert_eq!(empty.total_count, 0);
    assert!((empty.logical_height - 20.0).abs() < 1e-9);
}
