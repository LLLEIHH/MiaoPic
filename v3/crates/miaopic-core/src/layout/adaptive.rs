//! 确定性自适应行排（Justified / Adaptive Aspect-Ratio Rows）。
//!
//! 每张缩略图保持自身原始宽高比，按目标行高自适应凑行并等比缩放至铺满画布宽度；
//! 末行不足 72% 画布宽度时保持目标行高不强行拉伸，严守 20 Bytes/项二进制契约。

use crate::error::{MiaoError, MiaoResult};

use super::{pack, sanitize_aspect, LayoutConfig, LayoutResult, LAYOUT_STRIDE_WORDS};

const ADAPTIVE_MIN_ASPECT: f64 = 0.25;
const ADAPTIVE_MAX_ASPECT: f64 = 4.0;
const ADAPTIVE_MIN_ROW_HEIGHT: f64 = 96.0;
const ADAPTIVE_MAX_ROW_HEIGHT: f64 = 340.0;
const LAST_ROW_JUSTIFY_RATIO: f64 = 0.72;

#[inline]
fn adaptive_aspect(raw: f64) -> f64 {
    sanitize_aspect(raw).clamp(ADAPTIVE_MIN_ASPECT, ADAPTIVE_MAX_ASPECT)
}

/// 计算确定性自适应行排坐标（保原图比例、铺满画布宽度）。
pub fn compute_adaptive(config: &LayoutConfig, aspect_ratios: &[f64]) -> MiaoResult<LayoutResult> {
    config.validate()?;

    let total_u32 = u32::try_from(aspect_ratios.len())
        .map_err(|_| MiaoError::InvalidArgs("条目数超出 u32 上限".to_string()))?;

    let column_width = config.column_width();
    let target_row_h = column_width.clamp(ADAPTIVE_MIN_ROW_HEIGHT, ADAPTIVE_MAX_ROW_HEIGHT);
    let mut words = Vec::with_capacity(aspect_ratios.len() * LAYOUT_STRIDE_WORDS);

    let mut cursor_y = config.sub_folders_offset_y;
    let n = aspect_ratios.len();
    let mut i = 0usize;

    while i < n {
        let mut row_end = i;
        let mut sum_aspect = 0.0_f64;

        while row_end < n {
            let a = adaptive_aspect(aspect_ratios[row_end]);
            let next_count = (row_end - i) + 1;
            let next_sum = sum_aspect + a;
            let next_gaps = config.gap * (next_count.saturating_sub(1) as f64);
            let next_avail = (config.container_width - next_gaps).max(1.0);
            let next_h = next_avail / next_sum;

            if row_end > i && next_h < target_row_h {
                let prev_gaps = config.gap * ((row_end - i).saturating_sub(1) as f64);
                let prev_avail = (config.container_width - prev_gaps).max(1.0);
                let prev_h = prev_avail / sum_aspect;
                if (prev_h - target_row_h).abs() <= (next_h - target_row_h).abs()
                    && prev_h <= target_row_h * 1.65
                {
                    break;
                }
                sum_aspect = next_sum;
                row_end += 1;
                break;
            }

            sum_aspect = next_sum;
            row_end += 1;
        }

        let count = row_end - i;
        let gaps = config.gap * (count.saturating_sub(1) as f64);
        let avail = (config.container_width - gaps).max(1.0);
        let is_last_row = row_end == n;
        let ideal_width = sum_aspect * target_row_h + gaps;
        let justify = !is_last_row || ideal_width >= config.container_width * LAST_ROW_JUSTIFY_RATIO;

        let row_h = if justify {
            let h = avail / sum_aspect;
            if count == 1 {
                h.min(target_row_h * 2.2)
            } else {
                h
            }
        } else {
            target_row_h
        };

        let card_h = row_h + config.footer_height;
        let mut x = 0.0_f64;
        for (offset, raw) in aspect_ratios[i..row_end].iter().copied().enumerate() {
            let idx = i + offset;
            let a = adaptive_aspect(raw);
            let is_last_in_row = idx + 1 == row_end;
            let w = if justify && count > 1 && is_last_in_row {
                (config.container_width - x).max(1.0)
            } else {
                (a * row_h).min(config.container_width).max(1.0)
            };
            pack::push_card(&mut words, idx as u32, x, cursor_y, w, card_h);
            x += w + config.gap;
        }

        cursor_y += card_h + config.gap;
        i = row_end;
    }

    let logical_height = if n == 0 {
        config.sub_folders_offset_y
    } else {
        (cursor_y - config.gap).max(config.sub_folders_offset_y)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::pack::read_card;

    #[test]
    fn adaptive_fills_canvas_width_and_preserves_aspect_ratio() {
        let cfg = LayoutConfig {
            container_width: 1000.0,
            column_count: 5,
            gap: 12.0,
            footer_height: 44.0,
            sub_folders_offset_y: 0.0,
        };
        let ratios = [1.5, 0.75, 1.3333, 1.7778, 1.0, 0.6667, 1.5, 1.25];
        let res = compute_adaptive(&cfg, &ratios).unwrap();
        assert_eq!(res.total_count as usize, ratios.len());

        // 第一行必须铺满 1000px，且每张图保持原始宽高比
        let c0 = read_card(&res.words, 0).unwrap();
        let mut row0_end = 0usize;
        for (idx, expected_ratio) in ratios.iter().copied().enumerate() {
            let c = read_card(&res.words, idx).unwrap();
            if (c.y - c0.y).abs() < 0.5 {
                row0_end = idx;
                let img_h = f64::from(c.h) - cfg.footer_height;
                let actual_ratio = f64::from(c.w) / img_h;
                assert!(
                    (actual_ratio - expected_ratio).abs() < 0.02,
                    "idx={idx}: actual={actual_ratio}, expected={expected_ratio}",
                );
            }
        }
        let last_in_row0 = read_card(&res.words, row0_end).unwrap();
        let right_edge = f64::from(last_in_row0.x + last_in_row0.w);
        assert!(
            (right_edge - cfg.container_width).abs() < 1.0,
            "first row must fill canvas width: right_edge={right_edge}"
        );
    }
}
