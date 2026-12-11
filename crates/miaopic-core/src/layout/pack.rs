//! 20 Bytes / 项小端序二进制打包（`Vec<u32>` 零拷贝直出给前端双视图）。

use super::{LAYOUT_STRIDE_BYTES, LAYOUT_STRIDE_WORDS};

/// 向 buffer 追加一张卡片（调用方已校验合法性）。
pub fn push_card(words: &mut Vec<u32>, index: u32, x: f64, y: f64, w: f64, h: f64) {
    debug_assert_eq!(size_of::<f32>(), 4, "f32 必须是 4 字节");
    words.extend_from_slice(&[
        index,
        (x as f32).to_bits(),
        (y as f32).to_bits(),
        (w as f32).to_bits(),
        (h as f32).to_bits(),
    ]);
}

/// 从打包 buffer 中读回第 `i` 张卡片（测试与诊断用）。
pub fn read_card(words: &[u32], i: usize) -> Option<Card> {
    let base = i.checked_mul(LAYOUT_STRIDE_WORDS)?;
    let s = words.get(base..base + LAYOUT_STRIDE_WORDS)?;
    Some(Card {
        item_index: s[0],
        x: f32::from_bits(s[1]),
        y: f32::from_bits(s[2]),
        w: f32::from_bits(s[3]),
        h: f32::from_bits(s[4]),
    })
}

/// 读回的单张卡片坐标。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    pub item_index: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Card {
    /// 底栏底边的 y 坐标。
    pub fn image_bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// 校验 buffer 字节长度是否严格等于 `total_count * 20`。
pub fn assert_buffer_len(byte_len: usize, total_count: usize) -> bool {
    total_count
        .checked_mul(LAYOUT_STRIDE_BYTES)
        .is_some_and(|expected| expected == byte_len)
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
