//! [`super`] 20B / 项二进制打包的单元测试。
//!
//! 这里验证的是**跨层契约**，不是内部实现细节：
//! 前端的 `new Uint32Array(buffer)` / `new Float32Array(buffer)` 能否
//! 从同一块内存里读出正确坐标，完全取决于这些不变量。

use super::*;

#[test]
fn stride_constants_match_the_contract() {
    // docs/contracts.md「二」：20 Bytes / Item，5 words
    assert_eq!(LAYOUT_STRIDE_BYTES, 20);
    assert_eq!(LAYOUT_STRIDE_WORDS, 5);
    assert_eq!(LAYOUT_STRIDE_WORDS * size_of::<u32>(), LAYOUT_STRIDE_BYTES);
}

#[test]
fn pushed_card_round_trips_through_words() {
    let mut words = Vec::new();
    push_card(&mut words, 7, 12.5, 340.25, 300.0, 236.0);

    assert_eq!(words.len(), LAYOUT_STRIDE_WORDS);
    let c = read_card(&words, 0).expect("应能读回");
    assert_eq!(c.item_index, 7);
    assert!((c.x - 12.5).abs() < 1e-6);
    assert!((c.y - 340.25).abs() < 1e-6);
    assert!((c.w - 300.0).abs() < 1e-6);
    assert!((c.h - 236.0).abs() < 1e-6);
    // 底边 = y + h = 340.25 + 236
    assert!((c.image_bottom() - 576.25).abs() < 1e-6, "{}", c.image_bottom());
}

#[test]
fn item_index_occupies_word_zero_as_integer_not_float() {
    // 关键契约：index 是 u32（整数语义），坐标是 f32（位模式）共用一个 buffer。
    // 若误把 index 写成 f32 位模式，前端读到的 itemIndex 会是天文数字。
    let mut words = Vec::new();
    push_card(&mut words, 12345, 0.0, 0.0, 1.0, 1.0);
    assert_eq!(words[0], 12345);
    // 且用 f32 视图解读同一 word 不会得到 12345
    assert_ne!(f32::from_bits(words[0]), 12345.0);
}

#[test]
fn multiple_cards_are_contiguous_without_padding() {
    let mut words = Vec::new();
    for i in 0..5u32 {
        push_card(&mut words, i, i as f64 * 10.0, 0.0, 10.0, 10.0);
    }
    assert_eq!(words.len(), 5 * LAYOUT_STRIDE_WORDS);
    for i in 0..5usize {
        let c = read_card(&words, i).unwrap();
        assert_eq!(c.item_index, i as u32);
        assert!((f64::from(c.x) - i as f64 * 10.0).abs() < 1e-6);
    }
}

#[test]
fn read_card_returns_none_for_out_of_range() {
    let mut words = Vec::new();
    push_card(&mut words, 0, 0.0, 0.0, 1.0, 1.0);

    assert!(read_card(&words, 0).is_some());
    assert!(read_card(&words, 1).is_none(), "越界必须返回 None 而非 panic");
    assert!(read_card(&words, usize::MAX).is_none(), "溢出下标不得 panic");
    assert!(read_card(&[], 0).is_none());
}

#[test]
fn truncated_buffer_is_detected_by_length_assertion() {
    // 19 字节 / 21 字节都必须被判为非法 —— 长度偏差意味着协议误解
    assert!(assert_buffer_len(20, 1));
    assert!(assert_buffer_len(0, 0));
    assert!(!assert_buffer_len(19, 1));
    assert!(!assert_buffer_len(21, 1));
    assert!(!assert_buffer_len(20, 2));
    assert!(assert_buffer_len(2_000, 100));
    // 极端：溢出 usize 的乘积必须安全返回 false
    assert!(!assert_buffer_len(usize::MAX, usize::MAX));
}

#[test]
fn float_precision_loss_is_pinned_for_far_offsets() {
    // f32 只有 24 位尾数。逻辑高度达到千万像素级时，小数部分必然丢失。
    // 这不是 bug，而是协议选 f32 的既定代价；这里把它钉死成可核对的数字，
    // 避免将来有人误以为「坐标不对」而去改算法。
    let mut words = Vec::new();
    let y = 9_876_543.21_f64;
    push_card(&mut words, 0, 0.0, y, 10.0, 10.0);

    let c = read_card(&words, 0).unwrap();
    let error = (f64::from(c.y) - y).abs();
    // f32 在 1e7 量级的 ulp 是 1.0，误差必须 < 1px
    assert!(error < 1.0, "千万级 y 的 f32 误差过大: {error}");

    // 常规量级（数千像素）下误差可以忽略
    let mut near = Vec::new();
    push_card(&mut near, 0, 0.0, 12_345.67, 10.0, 10.0);
    let nc = read_card(&near, 0).unwrap();
    assert!(
        (f64::from(nc.y) - 12_345.67).abs() < 0.01,
        "{}",
        nc.y
    );
}

#[test]
fn negative_and_zero_coordinates_survive_bit_round_trip() {
    // 契约下坐标不可能为负，但打包层不应自作主张截断 ——
    // 校验属于 compute 的职责，打包层只做无损位搬运。
    let mut words = Vec::new();
    push_card(&mut words, 0, -1.5, 0.0, 0.0, 0.0);
    let c = read_card(&words, 0).unwrap();
    assert!((c.x + 1.5).abs() < 1e-6);
    assert_eq!(c.y, 0.0);
}
