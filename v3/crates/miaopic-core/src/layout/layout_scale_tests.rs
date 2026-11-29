//! 瀑布流排版在**大规模 / 极端精度**下的测试。
//!
//! 从 `layout_tests.rs` 拆出（红线 8：单文件 ≤ 400 行）。
//! 这里的用例运行时间与内存明显高于常规用例，但仍是确定性的纯计算。

use super::*;

#[test]
fn mock_covers_all_aspect_buckets() {
    // 分布设计必须真的生效，否则「超高图」这条测试前提就不成立
    let ratios = mock::generate_aspect_ratios(10_000, 99);
    let finite = ratios.iter().copied().filter(|v| v.is_finite());
    let mut has_wide = false;
    let mut has_tall = false;
    let mut has_portrait = false;
    let mut has_landscape = false;
    for v in finite {
        if v > 21.0 / 9.0 {
            has_wide = true;
        }
        if v < 1.0 / 8.0 {
            has_tall = true;
        }
        if (0.6..0.8).contains(&v) {
            has_portrait = true;
        }
        if (1.3..1.8).contains(&v) {
            has_landscape = true;
        }
    }
    assert!(has_wide, "缺少超宽全景样本");
    assert!(has_tall, "缺少超长竖图样本");
    assert!(has_portrait, "缺少竖图样本");
    assert!(has_landscape, "缺少横图样本");
}

#[test]
fn rejects_invalid_config_explicitly() {
    let ok = LayoutConfig {
        container_width: 1180.0,
        column_count: 5,
        gap: 12.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };

    let bad = [
        (
            LayoutConfig {
                container_width: 0.0,
                ..ok
            },
            "containerWidth = 0",
        ),
        (
            LayoutConfig {
                container_width: f64::NAN,
                ..ok
            },
            "containerWidth = NaN",
        ),
        (
            LayoutConfig {
                column_count: 0,
                ..ok
            },
            "columnCount = 0",
        ),
        (
            LayoutConfig {
                gap: -1.0,
                ..ok
            },
            "gap 为负",
        ),
        (
            LayoutConfig {
                gap: f64::INFINITY,
                ..ok
            },
            "gap 为无穷",
        ),
        (
            LayoutConfig {
                footer_height: -1.0,
                ..ok
            },
            "footerHeight 为负",
        ),
        (
            LayoutConfig {
                sub_folders_offset_y: -1.0,
                ..ok
            },
            "subFoldersOffsetY 为负",
        ),
        (
            // 5 列 × 30 gap 把宽度吃光，列宽变负
            LayoutConfig {
                container_width: 100.0,
                gap: 30.0,
                ..ok
            },
            "列宽为负",
        ),
    ];

    for (cfg, label) in bad {
        let err = compute(&cfg, &[1.0]).expect_err(label);
        assert_eq!(
            err.code(),
            crate::error::ERR_INVALID_ARGS,
            "{label} 应返回 ERR_INVALID_ARGS"
        );
    }
}

#[test]
fn large_column_count_still_places_every_card() {
    // 1000 张 × 40 列：验证 O(n·k) 扫描不会漏项或重复分配
    let cfg = LayoutConfig {
        container_width: 4000.0,
        column_count: 40,
        gap: 8.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };
    let ratios = vec![1.0; 1_000];
    let r = compute(&cfg, &ratios).unwrap();
    assert_eq!(r.words.len(), 1_000 * LAYOUT_STRIDE_WORDS);

    // 1000 / 40 = 25 张每列，完全均匀 → 所有列高度一致
    let expected_height = 25.0 * (r.column_width + 36.0) + 24.0 * 8.0;
    assert!(
        (r.logical_height - expected_height).abs() < 0.5,
        "实际 {} 期望 {expected_height}",
        r.logical_height
    );
}

#[test]
fn logical_height_stays_precise_at_million_pixel_scale() {
    // f32 累加在千万像素量级会丢精度；这里验证 f64 累加 + 一次性降位仍然可控。
    // 20 万张 / 2 列 ≈ 10 万张每列，总高约 880 万像素。
    let cfg = LayoutConfig {
        container_width: 102.0,
        column_count: 2,
        gap: 2.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };
    let ratios = vec![1.0; 200_000];
    let r = compute(&cfg, &ratios).unwrap();

    // 每列 10 万张，单张高 50 + 36 = 86，加间隙 2
    let per_column = 100_000.0;
    let expected = per_column * 86.0 + (per_column - 1.0) * 2.0;
    assert!(
        (r.logical_height - expected).abs() / expected < 1e-9,
        "相对误差过大: 实际 {} 期望 {expected}",
        r.logical_height
    );
    // 最后一列的卡片 y 必须仍是有限值且非负
    let last = pack::read_card(&r.words, 199_999).unwrap();
    assert!(last.y.is_finite() && last.y >= 0.0, "{}", last.y);
}

#[test]
fn all_columns_stay_within_one_card_height_of_each_other() {
    // 瀑布流的视觉质量取决于「列高度均衡」。最矮列优先算法应让
    // 各列总高差距不超过最高单卡高度 —— 否则会看到明显的长短腿。
    let cfg = LayoutConfig {
        container_width: 1180.0,
        column_count: 5,
        gap: 12.0,
        footer_height: 36.0,
        sub_folders_offset_y: 0.0,
    };
    let ratios = mock::generate_aspect_ratios(10_000, 0xABCD);
    let r = compute(&cfg, &ratios).unwrap();

    let mut column_bottom: std::collections::BTreeMap<u32, f64> = Default::default();
    let mut max_card_h = 0.0_f64;

    for i in 0..10_000usize {
        let c = pack::read_card(&r.words, i).unwrap();
        let bottom = f64::from(c.y) + f64::from(c.h);
        let x = c.x.to_bits();
        let e = column_bottom.entry(x).or_insert(0.0);
        if bottom > *e {
            *e = bottom;
        }
        max_card_h = max_card_h.max(f64::from(c.h));
    }

    let min_bottom = column_bottom.values().copied().fold(f64::MAX, f64::min);
    let max_bottom = column_bottom.values().copied().fold(0.0_f64, f64::max);
    assert!(
        max_bottom - min_bottom <= max_card_h,
        "列高差距 {} 超过最高单卡 {}",
        max_bottom - min_bottom,
        max_card_h
    );
}
