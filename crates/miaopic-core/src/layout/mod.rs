//! 确定性瀑布流 / 网格 / 自适应行排（20 Bytes = 5 × 32-bit LE word/项）。
//! 累加全程使用 `f64`，仅打包时降为 `f32` 以避免万级卡片的 ULP 漂移。

pub mod adaptive;
pub mod mock;
pub mod pack;

pub use adaptive::compute_adaptive;

use crate::error::{MiaoError, MiaoResult};

/// 每项字节数，对齐 `docs/contracts.md` 与 `@miaopic/shared-types`。
pub const LAYOUT_STRIDE_BYTES: usize = 20;
/// 每项 word 数（20 / 4）。
pub const LAYOUT_STRIDE_WORDS: usize = 5;
/// 宽高比合法区间；越界或非有限值统一按 1:1 锁死，避免 `column_width / aspect` 溢出 `f32`。
pub const MIN_VALID_ASPECT: f64 = 1e-3;
pub const MAX_VALID_ASPECT: f64 = 1e3;
pub const FALLBACK_ASPECT: f64 = 1.0;

/// 排版输入参数。字段与 `query:layout` IPC 参数一一对应。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    pub container_width: f64,
    pub column_count: u32,
    pub gap: f64,
    pub footer_height: f64,
    pub sub_folders_offset_y: f64,
}

fn check_finite(val: f64, name: &str, positive: bool) -> MiaoResult<()> {
    let ok = val.is_finite() && if positive { val > 0.0 } else { val >= 0.0 };
    if ok {
        return Ok(());
    }
    let kind = if positive { "正数" } else { "非负数" };
    Err(MiaoError::InvalidArgs(format!("{name} 必须是有限{kind}，实际 {val}")))
}

impl LayoutConfig {
    /// 单列宽度。调用前必须已通过 [`Self::validate`]。
    pub fn column_width(&self) -> f64 {
        let cols = f64::from(self.column_count);
        (self.container_width - self.gap * (cols - 1.0)) / cols
    }

    /// 校验参数，非法输入显式返回 `ERR_INVALID_ARGS`。
    pub fn validate(&self) -> MiaoResult<()> {
        check_finite(self.container_width, "containerWidth", true)?;
        if self.column_count == 0 {
            return Err(MiaoError::InvalidArgs("columnCount 至少为 1".into()));
        }
        check_finite(self.gap, "gap", false)?;
        check_finite(self.footer_height, "footerHeight", false)?;
        check_finite(self.sub_folders_offset_y, "subFoldersOffsetY", false)?;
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

/// 一次排版的完整结果（`words.len() == total_count * LAYOUT_STRIDE_WORDS`）。
#[derive(Debug, Clone)]
pub struct LayoutResult {
    pub words: Vec<u32>,
    pub total_count: u32,
    pub logical_height: f64,
    pub sub_folders_offset_y: f64,
    pub column_width: f64,
    pub column_count: u32,
    pub footer_height: f64,
}

impl LayoutResult {
    /// buffer 字节长度，恒等于 `total_count * 20`。
    pub fn byte_len(&self) -> usize {
        self.words.len() * 4
    }
}

/// 净化宽高比：非有限、<= 0 或越界一律回退 1:1。
pub fn sanitize_aspect(raw: f64) -> f64 {
    if raw.is_finite() && (MIN_VALID_ASPECT..=MAX_VALID_ASPECT).contains(&raw) {
        raw
    } else {
        FALLBACK_ASPECT
    }
}

/// 校验配置、检查条目数上限并预分配输出 buffer。
pub(crate) fn validate_and_prep(
    config: &LayoutConfig,
    count: usize,
) -> MiaoResult<(u32, f64, Vec<u32>)> {
    config.validate()?;
    let total_u32 = u32::try_from(count)
        .map_err(|_| MiaoError::InvalidArgs(format!("单次排版条目数超出 u32 上限: {count}")))?;
    let cap = count
        .checked_mul(LAYOUT_STRIDE_WORDS)
        .ok_or_else(|| MiaoError::InvalidArgs(format!("排版 buffer 大小溢出: {count}")))?;
    Ok((total_u32, config.column_width(), Vec::with_capacity(cap)))
}

/// 统一装配 `LayoutResult`。
pub(crate) fn finish_result(
    config: &LayoutConfig,
    total_count: u32,
    column_width: f64,
    words: Vec<u32>,
    logical_height: f64,
) -> LayoutResult {
    LayoutResult {
        words,
        total_count,
        logical_height,
        sub_folders_offset_y: config.sub_folders_offset_y,
        column_width,
        column_count: config.column_count,
        footer_height: config.footer_height,
    }
}

/// 计算确定性瀑布流坐标（最矮列优先，平局取更小列下标，复杂度 `O(n · k)`）。
pub fn compute(config: &LayoutConfig, aspect_ratios: &[f64]) -> MiaoResult<LayoutResult> {
    let (total_u32, column_width, mut words) = validate_and_prep(config, aspect_ratios.len())?;
    let mut column_heights = vec![0.0_f64; config.column_count as usize];
    let col_step = column_width + config.gap;

    for (index, raw) in aspect_ratios.iter().copied().enumerate() {
        let col = shortest_column(&column_heights);
        let x = col as f64 * col_step;
        let y = config.sub_folders_offset_y + column_heights[col];
        let height = column_width / sanitize_aspect(raw) + config.footer_height;
        pack::push_card(&mut words, index as u32, x, y, column_width, height);
        column_heights[col] += height + config.gap;
    }

    let logical_height = if aspect_ratios.is_empty() {
        config.sub_folders_offset_y
    } else {
        let tallest = column_heights.iter().copied().fold(0.0_f64, f64::max);
        config.sub_folders_offset_y + (tallest - config.gap)
    };
    Ok(finish_result(config, total_u32, column_width, words, logical_height))
}

/// 计算确定性等宽等高网格（1:1 图区 + 固定底栏，按行主序排布）。
pub fn compute_grid(config: &LayoutConfig, total_count: usize) -> MiaoResult<LayoutResult> {
    let (total_u32, column_width, mut words) = validate_and_prep(config, total_count)?;
    let columns = config.column_count as usize;
    let cell_height = column_width + config.footer_height;
    let col_step = column_width + config.gap;
    let row_step = cell_height + config.gap;

    for index in 0..total_count {
        let x = (index % columns) as f64 * col_step;
        let y = config.sub_folders_offset_y + (index / columns) as f64 * row_step;
        pack::push_card(&mut words, index as u32, x, y, column_width, cell_height);
    }

    let logical_height = if total_count == 0 {
        config.sub_folders_offset_y
    } else {
        config.sub_folders_offset_y + (total_count.div_ceil(columns) as f64 * row_step - config.gap)
    };
    Ok(finish_result(config, total_u32, column_width, words, logical_height))
}

/// 返回高度最小的列下标；严格 `<` 保证平局保留更小下标。
fn shortest_column(heights: &[f64]) -> usize {
    let mut best = 0;
    for (i, &h) in heights.iter().enumerate() {
        if h < heights[best] {
            best = i;
        }
    }
    best
}

#[cfg(test)]
pub(crate) mod testutil {
    /// 逐位比较两个 `f64` 序列（用于含 `NaN` 的确定性断言）。
    pub fn same_bits(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "layout_scale_tests.rs"]
mod scale_tests;
