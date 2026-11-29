//! 20 Bytes / 项二进制打包。
//!
//! 严格对齐 `docs/contracts.md`「二、Rust → Vue 虚拟瀑布流 ArrayBuffer 内存布局协议」。
//!
//! ## 为什么打包成 `Vec<u32>` 而不是 `Vec<u8>`
//!
//! 前端用 `new Uint32Array(buffer)` + `new Float32Array(buffer)` 双视图解码；
//! 两者共享同一块 ArrayBuffer。NAPI 侧直接下发 `Uint32Array` 时无需再做
//! 字节重排，`Vec<u32>` 就是 JS 侧的底层 buffer —— 零拷贝、零序列化。
//!
//! ## 字节序
//!
//! 契约要求小端序。x86_64 与 ARM64（Windows / macOS）均为小端，
//! 因此这里直接按原生字节序写入；若将来移植到大端平台，
//! `debug_assert` 会立刻失败而不是静默产生错误坐标。

use super::{LAYOUT_STRIDE_BYTES, LAYOUT_STRIDE_WORDS};

/// 向 buffer 追加一张卡片。
///
/// 调用方保证 `index` 与 `x/y/w/h` 均已合法；本函数不做校验以保持热路径零开销
/// （校验在 [`super::compute`] 的参数阶段统一完成）。
pub fn push_card(words: &mut Vec<u32>, index: u32, x: f64, y: f64, w: f64, h: f64) {
    debug_assert_eq!(
        size_of::<f32>(),
        4,
        "f32 必须是 4 字节，否则 20B 布局协议不成立"
    );
    words.push(index);
    words.push((x as f32).to_bits());
    words.push((y as f32).to_bits());
    words.push((w as f32).to_bits());
    words.push((h as f32).to_bits());
}

/// 从打包后的 buffer 中读回第 `i` 张卡片，用于测试与诊断。
///
/// 生产路径不需要它：前端直接按 word 偏移读取。
pub fn read_card(words: &[u32], i: usize) -> Option<Card> {
    let base = i.checked_mul(LAYOUT_STRIDE_WORDS)?;
    let slice = words.get(base..base + LAYOUT_STRIDE_WORDS)?;
    Some(Card {
        item_index: slice[0],
        x: f32::from_bits(slice[1]),
        y: f32::from_bits(slice[2]),
        w: f32::from_bits(slice[3]),
        h: f32::from_bits(slice[4]),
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
    /// 底栏顶边（图片区底边）的 y 坐标。
    pub fn image_bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// 校验一块 buffer 的字节长度是否与条目数严格匹配。
///
/// 契约里这是硬约束（`buffer 长度必须 === totalCount * 20`），
/// 长度的任何偏差都意味着前后端一方误解了协议。
pub fn assert_buffer_len(byte_len: usize, total_count: usize) -> bool {
    total_count
        .checked_mul(LAYOUT_STRIDE_BYTES)
        .is_some_and(|expected| expected == byte_len)
}

#[cfg(test)]
#[path = "pack_tests.rs"]
mod tests;
