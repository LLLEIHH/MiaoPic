//! 确定性瀑布流排版（Step 0.4）。
//!
//! ## 为什么排版必须在 Rust 侧算死
//!
//! 前端一次滚动要定位几十张卡片。如果坐标来自「渲染后回测 DOM 高度」，
//! 任何一张图异步撑开容器都会让整列下移，滚动条随之跳动 —— 这正是
//! AGENTS.md 红线 5 要杜绝的「滚动位置错乱」。
//!
//! 因此本模块输入**只有宽高比**，输出**只有相对容器左上角的整数像素坐标**，
//! 全程不依赖任何 DOM 测量，同一组输入永远得到同一块二进制。
//!
//! ## 输出格式
//!
//! 严格遵循 `docs/contracts.md`「二」：每张卡片 20 Bytes = 5 个 32-bit word，
//! 小端序：
//!
//! | word | 类型 | 含义 |
//! |---|---|---|
//! | 0 | `u32` | `itemIndex` |
//! | 1 | `f32` | `x` |
//! | 2 | `f32` | `y` |
//! | 3 | `f32` | `w` |
//! | 4 | `f32` | `h`（含固定底栏） |
//!
//! ## 精度策略
//!
//! 累加过程全部用 `f64`，只在打包成 word 时降为 `f32`。
//! 若用 `f32` 累加，1 万张图（每列约 2000 张）在总高 50 万像素处的
//! ulp 已达 0.03px，逐次累加的舍入误差会累积成可见的列长度不一致。
//!
//! ## 模块划分
//!
//! - 本文件：配置校验与最矮列优先（masonry）算法
//! - [`pack`]：20 Bytes / 项的二进制打包与读取
//! - [`mock`]：**仅用于 PoC** 的确定性模拟数据生成

pub mod adaptive;
pub mod mock;
pub mod pack;

pub use adaptive::compute_adaptive;

use crate::error::{MiaoError, MiaoResult};

/// 每项字节数，对齐 `docs/contracts.md` 与 `@miaopic/shared-types`。
pub const LAYOUT_STRIDE_BYTES: usize = 20;

/// 每项 word 数（20 / 4）。
pub const LAYOUT_STRIDE_WORDS: usize = 5;

/// 宽高比的合法下界。低于此值视为「缺失 / 数据损坏」，回退 1:1。
///
/// 取 1e-3 而不是 0：`column_width / aspect` 在 aspect 极小时会溢出 `f32`，
/// 得到 `inf` 坐标后整块 buffer 全部作废，且前端无法察觉。
pub const MIN_VALID_ASPECT: f64 = 1e-3;

/// 宽高比的合法上界，理由同 [`MIN_VALID_ASPECT`]。
pub const MAX_VALID_ASPECT: f64 = 1e3;

/// 宽高比缺失（或非法）时锁死的占位比例（红线 5：缺失按 1:1 锁死）。
pub const FALLBACK_ASPECT: f64 = 1.0;

/// 排版输入参数。字段与 `query:layout` IPC 参数一一对应。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    /// 滚动容器内容宽度（px，已扣除左右内边距）
    pub container_width: f64,
    /// 列数，至少 1
    pub column_count: u32,
    /// 列间距与行间距（px）
    pub gap: f64,
    /// 卡片底栏固定高度（px）。红线 5：必须锁死固定像素，不做弹性
    pub footer_height: f64,
    /// 顶部子文件夹区总高度（px），会整体平移所有卡片的 y
    pub sub_folders_offset_y: f64,
}

impl LayoutConfig {
    /// 单列宽度。调用前必须已通过 [`Self::validate`]。
    pub fn column_width(&self) -> f64 {
        let columns = f64::from(self.column_count);
        (self.container_width - self.gap * (columns - 1.0)) / columns
    }

    /// 校验参数。非法输入必须显式报错，绝不做静默兜底 ——
    /// 静默兜底会让上层拿到「看起来正常但完全错位」的布局。
    pub fn validate(&self) -> MiaoResult<()> {
        if !self.container_width.is_finite() || self.container_width <= 0.0 {
            return Err(MiaoError::InvalidArgs(format!(
                "containerWidth 必须是有限正数，实际 {}",
                self.container_width
            )));
        }
        if self.column_count == 0 {
            return Err(MiaoError::InvalidArgs(
                "columnCount 至少为 1".to_string(),
            ));
        }
        if !self.gap.is_finite() || self.gap < 0.0 {
            return Err(MiaoError::InvalidArgs(format!(
                "gap 必须是有限非负数，实际 {}",
                self.gap
            )));
        }
        if !self.footer_height.is_finite() || self.footer_height < 0.0 {
            return Err(MiaoError::InvalidArgs(format!(
                "footerHeight 必须是有限非负数，实际 {}",
                self.footer_height
            )));
        }
        if !self.sub_folders_offset_y.is_finite() || self.sub_folders_offset_y < 0.0 {
            return Err(MiaoError::InvalidArgs(format!(
                "subFoldersOffsetY 必须是有限非负数，实际 {}",
                self.sub_folders_offset_y
            )));
        }

        // 列宽必须为正，否则卡片宽度为 0 或负数，前端会渲染出不可见的洞
        let width = self.column_width();
        if !width.is_finite() || width <= 0.0 {
            return Err(MiaoError::InvalidArgs(format!(
                "列宽非法（{width:.3}px）：containerWidth={} 无法容纳 {} 列 × gap={}",
                self.container_width, self.column_count, self.gap
            )));
        }
        Ok(())
    }
}

/// 一次排版的完整结果。
///
/// `words` 长度恒等于 `total_count * LAYOUT_STRIDE_WORDS`，
/// 可直接交给 NAPI 作为 `Uint32Array` 下发。
#[derive(Debug, Clone)]
pub struct LayoutResult {
    /// 打包好的 20 Bytes / 项二进制
    pub words: Vec<u32>,
    pub total_count: u32,
    /// 真实逻辑总高度（含 subFoldersOffsetY，已扣除最后一项之后的 gap）
    pub logical_height: f64,
    pub sub_folders_offset_y: f64,
    pub column_width: f64,
    pub column_count: u32,
    pub footer_height: f64,
}

impl LayoutResult {
    /// buffer 的字节长度。契约要求恒等于 `totalCount * 20`。
    pub fn byte_len(&self) -> usize {
        self.words.len() * 4
    }
}

/// 把任意输入的宽高比净化成可用值。
///
/// 判定顺序很重要：`NaN` 与所有比较都为 false，所以必须先做 `is_finite`，
/// 否则 `NaN` 会一路穿到 `column_width / aspect` 得到 `NaN` 坐标。
pub fn sanitize_aspect(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return FALLBACK_ASPECT;
    }
    if !(MIN_VALID_ASPECT..=MAX_VALID_ASPECT).contains(&raw) {
        return FALLBACK_ASPECT;
    }
    raw
}

/// 计算确定性瀑布流坐标。
///
/// 算法：最矮列优先（shortest-column-first）。逐项扫描所有列取当前高度最小者，
/// 相同高度时取**列下标更小**的，保证结果与遍历顺序无关、可复现。
///
/// `aspect_ratios[i]` 为第 i 项的 `宽 / 高`；`NaN`、`0`、负数、非有限值
/// 与越界值一律按 1:1 占位（红线 5）。
///
/// 复杂度 `O(n · k)`，k 为列数。1 万张 × 5 列 = 5 万次比较，实测 < 1ms。
pub fn compute(config: &LayoutConfig, aspect_ratios: &[f64]) -> MiaoResult<LayoutResult> {
    config.validate()?;

    let columns = config.column_count as usize;
    let column_width = config.column_width();
    let mut column_heights = vec![0.0_f64; columns];
    let mut words = Vec::with_capacity(aspect_ratios.len() * LAYOUT_STRIDE_WORDS);

    for (index, raw) in aspect_ratios.iter().copied().enumerate() {
        let aspect = sanitize_aspect(raw);
        let column = shortest_column(&column_heights);

        let x = column as f64 * (column_width + config.gap);
        let y = config.sub_folders_offset_y + column_heights[column];
        // 图片区高度按宽高比等比缩放，再叠加固定底栏 —— 两者相加才是卡片总高
        let image_height = column_width / aspect;
        let height = image_height + config.footer_height;

        // index 来自 slice 下标；napi 的 u32 上限远大于单次排版的素材量
        let item_index = u32::try_from(index).map_err(|_| {
            MiaoError::InvalidArgs(format!("单次排版条目数超出 u32 上限: {index}"))
        })?;
        pack::push_card(&mut words, item_index, x, y, column_width, height);

        // 只在这里累加 gap：最后一项之后的 gap 会在收尾时统一扣除
        column_heights[column] = y - config.sub_folders_offset_y + height + config.gap;
    }

    let logical_height = if aspect_ratios.is_empty() {
        config.sub_folders_offset_y
    } else {
        let tallest = column_heights.iter().copied().fold(0.0_f64, f64::max);
        config.sub_folders_offset_y + (tallest - config.gap)
    };

    Ok(LayoutResult {
        total_count: u32::try_from(aspect_ratios.len())
            .map_err(|_| MiaoError::InvalidArgs("条目数超出 u32 上限".to_string()))?,
        words,
        logical_height,
        sub_folders_offset_y: config.sub_folders_offset_y,
        column_width,
        column_count: config.column_count,
        footer_height: config.footer_height,
    })
}

/// 计算确定性等宽等高网格（1:1 方形图区 + 固定底栏）坐标。
///
/// 严格遵循 20 Bytes / 项二进制契约：每张卡片宽为 `column_width`，高为
/// `column_width + footer_height`，按行主序（`col = i % k, row = i / k`）排布，
/// 复杂度 `O(n)` 且与 `LayoutIndex` 完全兼容。
pub fn compute_grid(config: &LayoutConfig, total_count: usize) -> MiaoResult<LayoutResult> {
    config.validate()?;

    let total_u32 = u32::try_from(total_count)
        .map_err(|_| MiaoError::InvalidArgs(format!("单次排版条目数超出 u32 上限: {total_count}")))?;

    let columns = config.column_count as usize;
    let column_width = config.column_width();
    let cell_height = column_width + config.footer_height;
    let col_step = column_width + config.gap;
    let row_step = cell_height + config.gap;

    let mut words = Vec::with_capacity(total_count * LAYOUT_STRIDE_WORDS);
    for index in 0..total_count {
        let col = index % columns;
        let row = index / columns;
        let x = col as f64 * col_step;
        let y = config.sub_folders_offset_y + row as f64 * row_step;
        pack::push_card(&mut words, index as u32, x, y, column_width, cell_height);
    }

    let logical_height = if total_count == 0 {
        config.sub_folders_offset_y
    } else {
        let rows = total_count.div_ceil(columns);
        config.sub_folders_offset_y + (rows as f64 * row_step - config.gap)
    };

    Ok(LayoutResult {
        total_count: total_u32,
        words,
        logical_height,
        sub_folders_offset_y: config.sub_folders_offset_y,
        column_width,
        column_count: config.column_count,
        footer_height: config.footer_height,
    })
}

/// 返回当前高度最小的列下标，平局取下标更小者（确定性要求）。
fn shortest_column(heights: &[f64]) -> usize {
    let mut best = 0;
    for (i, h) in heights.iter().enumerate() {
        // 严格小于：保证平局保留更小的下标
        if *h < heights[best] {
            best = i;
        }
    }
    best
}

#[cfg(test)]
pub(crate) mod testutil {
    /// 逐位比较两个 `f64` 序列。
    ///
    /// 为什么不能直接 `assert_eq!`：mock 数据里刻意注入了 `NaN`（模拟宽高比缺失），
    /// 而 `NaN != NaN`，标准相等断言永远失败。但「确定性」要验证的恰恰是
    /// **位级完全相同**，所以必须比 `to_bits()` 而不是比 `==`。
    pub fn same_bits(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b.iter())
                .all(|(x, y)| x.to_bits() == y.to_bits())
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "layout_scale_tests.rs"]
mod scale_tests;
