//! `search::sql` 的后半部分：标签 / 星级 / 日期 / 色彩条件。

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use rusqlite::Connection;

use crate::color::index::{load_dominant_for_conn, ColorSearchScope};
use crate::color::Lab;
use crate::db::query_spec::QuerySpec;
use crate::error::{MiaoError, MiaoResult};

use super::ast::{ColorFilter, DateFilter};
use super::sql::{
    parse_ordered_range, push_between, push_cmp, COLOR_HEX_DELTA_E_MAX, COLOR_NAME_DELTA_E_MAX,
};
use super::token::Op;
use super::value;

const DAY_MS: i64 = 86_400_000;

/// 标签（`T`）：按名称匹配（`UNIQUE COLLATE NOCASE`），逗号分隔为 OR，支持 `=` 与 `!`。
pub(crate) fn apply_tag(
    spec: &mut QuerySpec,
    conn: &Connection,
    op: Op,
    raw: &str,
) -> MiaoResult<()> {
    if !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(
            "T 只支持 = 与 !（标签没有大小顺序）".into(),
        ));
    }
    // 标签名保留前导点（如 `.NET`），不要按文件扩展名剥点
    let names = split_list(raw, false);
    if names.is_empty() {
        return Err(MiaoError::QuerySyntax("T 后缺少标签名".into()));
    }

    let ids: Vec<String> = names
        .iter()
        .filter_map(|name| {
            conn.query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
                .ok()
        })
        .collect();

    if ids.is_empty() {
        // 全部不存在：`T=不存在` 恒假防泄漏，`T!不存在` 恒真不加条件
        if op == Op::Eq {
            spec.push_condition("1 = 0");
        }
        return Ok(());
    }

    let list = spec.bind_list(ids);
    if op == Op::Eq {
        spec.push_condition(format!(
            "a.id IN (SELECT at.asset_id FROM asset_tags at WHERE at.tag_id IN ({list}))"
        ));
    } else {
        spec.push_condition(format!(
            "NOT EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id AND at.tag_id IN ({list}))"
        ));
    }
    Ok(())
}

/// 星级（`*`）：`+`/`-` 含边界（`>=` / `<=`），`=` 精确，`!` 排除，`~` 闭区间。
pub(crate) fn apply_star(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    let parse_star = |s: &str| -> MiaoResult<i64> {
        let v: i64 = s
            .trim()
            .parse()
            .map_err(|_| MiaoError::QuerySyntax(format!("星级必须是 0~5 的整数，实际 {s:?}")))?;
        if !(0..=5).contains(&v) {
            return Err(MiaoError::QuerySyntax(format!("星级必须在 0~5 之间，实际 {v}")));
        }
        Ok(v)
    };

    if op == Op::Range {
        let (lo, hi) = parse_ordered_range(raw, "星级区间应为 *=2~4", parse_star)?;
        push_between(spec, "a.rating", lo, hi);
        return Ok(());
    }

    let sql_op = match op {
        Op::Eq => "=",
        Op::Gt => ">=",
        Op::Lt => "<=",
        Op::Neq => "!=",
        Op::Range => unreachable!(),
    };
    push_cmp(spec, "a.rating", sql_op, parse_star(raw)?);
    Ok(())
}

fn push_day_window(spec: &mut QuerySpec, lo: i64, hi: i64, negated: bool) {
    let (a, b) = (spec.bind(Box::new(lo)), spec.bind(Box::new(hi)));
    let prefix = if negated { "NOT " } else { "" };
    spec.push_condition(format!("{prefix}(a.imported_at >= ?{a} AND a.imported_at < ?{b})"));
}

/// 日期（`D`）：相对天数 `-` 表示最近 N 天内、`+` 表示超过 N 天前；绝对日期按整自然日比较。
pub(crate) fn apply_date(spec: &mut QuerySpec, date: &DateFilter) -> MiaoResult<()> {
    let op = date
        .op
        .chars()
        .next()
        .and_then(Op::from_char)
        .ok_or_else(|| MiaoError::QuerySyntax(format!("未知的日期操作符 {:?}", date.op)))?;
    let now = value::now_ms();

    if let Some(days) = date.days {
        // 全路径 saturating_* 杜绝极端负数（如 D+-999999999999d）溢出 panic
        let span = days.saturating_mul(DAY_MS);
        let cutoff = now.saturating_sub(span);
        match op {
            Op::Lt => push_cmp(spec, "a.imported_at", ">=", cutoff),
            Op::Gt => push_cmp(spec, "a.imported_at", "<=", cutoff),
            Op::Neq => push_cmp(spec, "a.imported_at", "<", cutoff),
            Op::Eq => push_between(spec, "a.imported_at", cutoff.saturating_sub(DAY_MS), cutoff),
            Op::Range => {
                let end_days = date.days_end.ok_or_else(|| {
                    MiaoError::QuerySyntax("相对日期区间缺少结束值，应为 D=7d~30d".into())
                })?;
                let (min_d, max_d) = (days.min(end_days), days.max(end_days));
                push_between(
                    spec,
                    "a.imported_at",
                    now.saturating_sub(max_d.saturating_mul(DAY_MS)),
                    now.saturating_sub(min_d.saturating_mul(DAY_MS)),
                );
            }
        }
        return Ok(());
    }

    if let Some(at_ms) = date.at_ms {
        let next_day_ms = at_ms.saturating_add(DAY_MS);
        match op {
            Op::Gt => push_cmp(spec, "a.imported_at", ">=", next_day_ms),
            Op::Lt => push_cmp(spec, "a.imported_at", "<", at_ms),
            Op::Eq => push_day_window(spec, at_ms, next_day_ms, false),
            Op::Neq => push_day_window(spec, at_ms, next_day_ms, true),
            Op::Range => {
                let end_ms = date.at_ms_end.ok_or_else(|| {
                    MiaoError::QuerySyntax("日期区间缺少结束日期，应为 D=20260101~20260201".into())
                })?;
                push_day_window(
                    spec,
                    at_ms.min(end_ms),
                    at_ms.max(end_ms).saturating_add(DAY_MS),
                    false,
                );
            }
        }
        return Ok(());
    }

    Err(MiaoError::QuerySyntax(format!("日期条件 {:?} 缺少可比较的基准", date.raw)))
}

/// 色彩（`C=` / `C!`）：走按库缓存的内存 CIELAB 向量表（`color::index`），并按 ΔE 升序排序。
pub(crate) fn apply_colors(
    spec: &mut QuerySpec,
    conn: &Connection,
    colors: &[ColorFilter],
) -> MiaoResult<()> {
    let mut parsed: Vec<(Lab, f64, bool)> = Vec::with_capacity(colors.len());
    for c in colors {
        if matches!(c.op.as_deref(), Some(o) if o != "=" && o != "!") {
            return Err(MiaoError::QuerySyntax(
                "C 只支持 = 与 !（主色调没有大小顺序）".into(),
            ));
        }
        let lab = c.lab.map(|dto| dto.to_lab()).ok_or_else(|| {
            MiaoError::QuerySyntax(format!(
                "无法识别的颜色 {:?}（支持 #RRGGBB 或中英文色名，如 暖黄 / red）",
                c.value
            ))
        })?;
        let limit = if crate::color::parse_hex(&c.value).is_some() {
            COLOR_HEX_DELTA_E_MAX
        } else {
            COLOR_NAME_DELTA_E_MAX
        };
        parsed.push((lab, limit, c.negated));
    }

    let index = load_dominant_for_conn(conn)?;
    let mut positive_scores: Option<HashMap<i64, f32>> = None;
    let mut excluded: HashSet<i64> = HashSet::new();

    for (lab, limit, negated) in parsed {
        let hits = index.search(lab, limit, ColorSearchScope::DominantOnly);
        if negated {
            excluded.extend(hits.into_iter().map(|h| h.asset_rowid));
        } else {
            positive_scores = Some(match positive_scores {
                None => hits.into_iter().map(|h| (h.asset_rowid, h.sort_score)).collect(),
                Some(prev) => hits
                    .into_iter()
                    .filter_map(|h| {
                        prev.get(&h.asset_rowid).map(|&p| (h.asset_rowid, p + h.sort_score))
                    })
                    .collect(),
            });
        }
    }

    if let Some(mut pos_map) = positive_scores {
        if !excluded.is_empty() {
            pos_map.retain(|rowid, _| !excluded.contains(rowid));
        }
        if pos_map.is_empty() {
            spec.push_condition("1 = 0");
            return Ok(());
        }
        let mut ranked: Vec<(i64, f32)> = pos_map.into_iter().collect();
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let n = spec.bind(Box::new(encode_rowids_json(ranked.iter().map(|(id, _)| *id))));
        // `json_each` 输出 `(key = 0,1,2..., value = rowid)`，既按主键回表又天然保持 ΔE 升序
        spec.push_join(format!("\n  JOIN json_each(?{n}) AS _cm ON _cm.value = a.rowid"));
        spec.set_order_override("_cm.key ASC, a.id ASC");
        return Ok(());
    }

    if !excluded.is_empty() {
        let mut excl_vec: Vec<i64> = excluded.into_iter().collect();
        excl_vec.sort_unstable();
        let n = spec.bind(Box::new(encode_rowids_json(excl_vec.into_iter())));
        spec.push_condition(format!("a.rowid NOT IN (SELECT value FROM json_each(?{n}))"));
    }
    Ok(())
}

fn encode_rowids_json(iter: impl Iterator<Item = i64>) -> String {
    let mut s = String::from("[");
    for (idx, id) in iter.enumerate() {
        if idx > 0 {
            s.push(',');
        }
        let _ = write!(&mut s, "{id}");
    }
    s.push(']');
    s
}

/// 拆逗号列表并归一化（去空白、可选去前导点、转小写、去重保序）。
pub(crate) fn split_list(raw: &str, strip_leading_dot: bool) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        let v = if strip_leading_dot {
            trimmed.trim_start_matches('.')
        } else {
            trimmed
        }
        .to_lowercase();
        if !v.is_empty() && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}
