//! [`super`] 模拟数据生成器的单元测试。

use super::*;

#[test]
fn default_count_is_ten_thousand() {
    // Step 0.4 的验收指标就是 1 万张，常量必须与文档一致
    assert_eq!(DEFAULT_MOCK_COUNT, 10_000);
}

#[test]
fn generates_exact_requested_count() {
    for n in [0u32, 1, 2, 97, 1_000, DEFAULT_MOCK_COUNT] {
        let v = generate_aspect_ratios(n, 12345);
        assert_eq!(v.len(), n as usize, "count={n} 长度不符");
    }
}

#[test]
fn respects_max_mock_count_bound() {
    // 常量本身是内存上限，引用它才不会在别处被悄悄改大
    let v = generate_aspect_ratios(MAX_MOCK_COUNT.min(1_000), 1);
    assert_eq!(v.len(), 1_000);
    // 1,000,000 × 20B = 20MB，是刻意选定的可接受上限
    assert_eq!(MAX_MOCK_COUNT as usize * super::super::LAYOUT_STRIDE_BYTES, 20_000_000);
}

#[test]
fn splitmix64_state_advances_without_repetition() {
    // 注意：这里**没有**锚定标准 splitmix64 的公开输出向量，
    // 只验证「同输入同输出」与「状态确实在推进」。
    // 若将来需要跨实现比对，再补首值常量并改名为 *_matches_known_values。
    let mut r = SplitMix64::new(0);
    let first = r.next_u64();
    let mut r2 = SplitMix64::new(0);
    assert_eq!(first, r2.next_u64(), "同 seed 首值必须一致");
    assert_ne!(first, 0, "首值不应为 0");
    // 连续 8 个值必须互不相同（若状态更新写错成线性同余会出现重复）
    let mut seen = std::collections::HashSet::new();
    let mut r3 = SplitMix64::new(0);
    for _ in 0..8 {
        assert!(seen.insert(r3.next_u64()), "出现重复输出，状态更新可能有误");
    }
}

#[test]
fn next_f64_stays_in_unit_interval() {
    let mut r = SplitMix64::new(0xDEAD_BEEF);
    for _ in 0..10_000 {
        let v = r.next_f64();
        assert!((0.0..1.0).contains(&v), "越界: {v}");
    }
}

#[test]
fn range_respects_bounds_and_never_exceeds() {
    let mut r = SplitMix64::new(7);
    for _ in 0..10_000 {
        let v = r.range(2.5, 9.5);
        assert!((2.5..9.5).contains(&v), "越界: {v}");
    }
}

#[test]
fn missing_aspect_is_injected_at_deterministic_positions() {
    let v = generate_aspect_ratios(500, 3);
    let every = MISSING_ASPECT_EVERY as usize;
    let injected = v.iter().filter(|x| x.is_nan()).count();
    assert_eq!(injected, 500 / every, "注入数量不符");
    // 位置必须精确：每隔 every 个出现一次
    for (i, x) in v.iter().enumerate() {
        let expected = (i + 1) % every == 0;
        assert_eq!(x.is_nan(), expected, "第 {i} 项的 NaN 状态不符");
    }
}

#[test]
fn all_non_injected_values_are_valid_aspects() {
    let v = generate_aspect_ratios(2_000, 11);
    for (i, x) in v.iter().enumerate() {
        if x.is_nan() {
            continue;
        }
        assert!(x.is_finite(), "第 {i} 项非有限: {x}");
        assert!(*x > 0.0, "第 {i} 项非正: {x}");
        // 必须落在 sanitize 的合法区间内，否则 mock 数据本身就在诱发兜底
        assert!(
            (*x >= super::super::MIN_VALID_ASPECT) && (*x <= super::super::MAX_VALID_ASPECT),
            "第 {i} 项 {} 超出合法区间",
            x
        );
    }
}

#[test]
fn different_seeds_produce_different_layouts() {
    // 若两个 seed 产生同一批宽高比，说明 seed 没有正确进入状态
    let a = generate_aspect_ratios(200, 1);
    let b = generate_aspect_ratios(200, 2);
    assert_ne!(a, b);
}

#[test]
fn generation_is_reproducible_across_calls() {
    for seed in [0u64, 1, u64::MAX / 3, u64::MAX] {
        let a = generate_aspect_ratios(1_000, seed);
        let b = generate_aspect_ratios(1_000, seed);
        assert!(
            super::super::testutil::same_bits(&a, &b),
            "seed={seed} 不可复现"
        );
    }
}
