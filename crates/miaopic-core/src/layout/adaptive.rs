//! 确定性自适应行排（Justified / Adaptive Aspect-Ratio Rows）。
//! 每张缩略图保持原图宽高比，凑行铺满画布宽度；末行不足 72% 宽时保持目标行高。

use crate::error::MiaoResult;

use super::{finish_result, pack, sanitize_aspect, validate_and_prep, LayoutConfig, LayoutResult};

const ADAPTIVE_MIN_ASPECT: f64 = 0.25;
const ADAPTIVE_MAX_ASPECT: f64 = 4.0;
const ADAPTIVE_MIN_ROW_HEIGHT: f64 = 96.0;
const ADAPTIVE_MAX_ROW_HEIGHT: f64 = 340.0;
const LAST_ROW_JUSTIFY_RATIO: f64 = 0.72;

#[inline]
fn adaptive_aspect(raw: f64) -> f64 {
    sanitize_aspect(raw).clamp(ADAPTIVE_MIN_ASPECT, ADAPTIVE_MAX_ASPECT)
}

#[inline]
fn row_gaps_and_height(config: &LayoutConfig, count: usize, sum_aspect: f64) -> (f64, f64) {
    let gaps = config.gap * (count.saturating_sub(1) as f64);
    let avail = (config.container_width - gaps).max(1.0);
    (gaps, avail / sum_aspect)
}

/// 计算确定性自适应行排坐标（保原图比例、铺满画布宽度）。
pub fn compute_adaptive(config: &LayoutConfig, aspect_ratios: &[f64]) -> MiaoResult<LayoutResult> {
    let (total_u32, column_width, mut words) = validate_and_prep(config, aspect_ratios.len())?;
    let target_row_h = column_width.clamp(ADAPTIVE_MIN_ROW_HEIGHT, ADAPTIVE_MAX_ROW_HEIGHT);

    let mut cursor_y = config.sub_folders_offset_y;
    let n = aspect_ratios.len();
    let mut i = 0usize;

    while i < n {
        let mut row_end = i;
        let mut sum_aspect = 0.0_f64;

        while row_end < n {
            let next_sum = sum_aspect + adaptive_aspect(aspect_ratios[row_end]);
            let (_, next_h) = row_gaps_and_height(config, (row_end - i) + 1, next_sum);
            if row_end > i && next_h < target_row_h {
                let (_, prev_h) = row_gaps_and_height(config, row_end - i, sum_aspect);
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
        let (gaps, justified_h) = row_gaps_and_height(config, count, sum_aspect);
        let justify = row_end < n
            || (sum_aspect * target_row_h + gaps) >= config.container_width * LAST_ROW_JUSTIFY_RATIO;
        let row_h = if !justify {
            target_row_h
        } else if count == 1 {
            justified_h.min(target_row_h * 2.2)
        } else {
            justified_h
        };

        let card_h = row_h + config.footer_height;
        let mut x = 0.0_f64;
        for (offset, raw) in aspect_ratios[i..row_end].iter().copied().enumerate() {
            let idx = i + offset;
            let w = if justify && count > 1 && idx + 1 == row_end {
                (config.container_width - x).max(1.0)
            } else {
                (adaptive_aspect(raw) * row_h).min(config.container_width).max(1.0)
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
    Ok(finish_result(config, total_u32, column_width, words, logical_height))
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
