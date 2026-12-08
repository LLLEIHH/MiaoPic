//! `search::sql` 的**后半部分**：标签 / 星级 / 日期 / 色彩条件。
//!
//! 从 `sql.rs` 拆出（红线 8）：前半部分（`sql.rs`）是「纯字段条件」，
//! 只需要拼 SQL；本文件是「需要额外上下文的条件」——
//! 标签要查 `tags` 表、色彩要比 Lab、日期要算时间戳。
//! 两类条件的测试与修改理由完全不同，混在一个文件里会互相干扰。

use rusqlite::Connection;

use crate::color::Lab;
use crate::error::{MiaoError, MiaoResult};

use crate::db::query_spec::QuerySpec;

use super::ast::{ColorFilter, DateFilter};
use super::token::Op;
use super::value;

use super::sql::{COLOR_HEX_DELTA_E_MAX, COLOR_NAME_DELTA_E_MAX};

/// 标签（`T`）：按**名称**匹配，逗号分隔表示 OR。
///
/// ## 为什么不复用 `AssetQuery.tag_ids`
///
/// 那条路径一次只能表达「一组 ID + 一个 AND/OR 模式」，
/// 而 AST 允许 `T=UI T!废稿`（一个包含 + 一个排除）这种组合 ——
/// 单靠 `tag_ids` + `tag_mode` 表达不了。因此这里用 EXISTS 子查询，
/// 与 `query_spec.rs` 的标签条件**形状一致**（同样的 JOIN 与索引列），
/// 只是能带否定。
///
/// 名称匹配走 `tags.name` 的 `UNIQUE COLLATE NOCASE`，因此
/// `T=ui` 与 `T=UI` 命中同一个标签（与 Step 1.3 的行为一致）。
pub(crate) fn apply_tag(
    spec: &mut QuerySpec,
    conn: &Connection,
    op: Op,
    raw: &str,
) -> MiaoResult<()> {
    // 先校验操作符，避免「T+不存在标签」因提前返回而漏报错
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

    // 逗号分隔是 OR：收集所有存在的标签 ID；不能遇到一个不存在就提前 1=0，
    // 否则 `T=UI,不存在` 会漏掉所有带 `UI` 的素材。
    let mut ids: Vec<String> = Vec::new();
    for name in &names {
        let id: Option<String> = conn
            .query_row("SELECT id FROM tags WHERE name = ?1", [name], |r| r.get(0))
            .ok();
        if let Some(id) = id {
            ids.push(id);
        }
    }

    if ids.is_empty() {
        // 列表里**全部**标签都不存在：
        // - `T=不存在` 恒为假（防数据泄漏）
        // - `T!不存在` 恒为真（没有素材带这些标签，不加条件）
        if op == Op::Eq {
            spec.push_condition("1 = 0");
        }
        return Ok(());
    }

    let placeholders: Vec<String> = ids
        .iter()
        .map(|id| format!("?{}", spec.bind(Box::new(id.clone()))))
        .collect();
    let list = placeholders.join(",");

    let exists = format!(
        "EXISTS (SELECT 1 FROM asset_tags at WHERE at.asset_id = a.id AND at.tag_id IN ({list}))"
    );

    match op {
        Op::Eq => spec.push_condition(exists),
        Op::Neq => spec.push_condition(format!("NOT {exists}")),
        _ => unreachable!("操作符已在入口校验"),
    }
    Ok(())
}

/// 星级（`*`）。
///
/// 语义按设计文档六.4「`*+4`（4星以上）」：
/// - `+` = **≥ N**（与 `W+2000` 的严格大于不同，这里是含 N 的「N 星以上」）
/// - `-` = **≤ N**
/// - `=` = 精确 N
/// - `!` = 不等于 N
/// - `~` = 区间（含边界）
///
/// 为什么 `+` 在这里不严格：星级是 0~5 的**离散档位**，用户说
/// 「4 星以上」一定包含 4 星。而 `W+2000` 说「宽大于 2000」时
/// 2000 只是一个参考刻度，严格大于更符合字面。设计文档对星级的
/// 括注就是「4星以上」，因此这里按含边界实现。
pub(crate) fn apply_star(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    let parse_star = |s: &str| -> MiaoResult<i64> {
        let v: i64 = s.trim().parse().map_err(|_| {
            MiaoError::QuerySyntax(format!("星级必须是 0~5 的整数，实际 {s:?}"))
        })?;
        if !(0..=5).contains(&v) {
            return Err(MiaoError::QuerySyntax(format!(
                "星级必须在 0~5 之间，实际 {v}"
            )));
        }
        Ok(v)
    };

    if op == Op::Range {
        let (a, b) = raw
            .split_once('~')
            .ok_or_else(|| MiaoError::QuerySyntax("星级区间应为 *=2~4".into()))?;
        let lo = parse_star(a)?;
        let hi = parse_star(b)?;
        let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let na = spec.bind(Box::new(lo));
        let nb = spec.bind(Box::new(hi));
        spec.push_condition(format!("a.rating BETWEEN ?{na} AND ?{nb}"));
        return Ok(());
    }

    let v = parse_star(raw)?;
    let n = spec.bind(Box::new(v));
    let sql_op = match op {
        Op::Eq => "=",
        Op::Gt => ">=",
        Op::Lt => "<=",
        Op::Neq => "!=",
        Op::Range => unreachable!(),
    };
    spec.push_condition(format!("a.rating {sql_op} ?{n}"));
    Ok(())
}

/// 日期（`D`）。
///
/// ## 相对天数与绝对日期的方向语义**不同**
///
/// 设计文档六.4 专门用一段话解释：
///
/// | 输入 | 含义 | SQL |
/// |---|---|---|
/// | `D-7d` | 距今小于 7 天（最近 7 天内） | `imported_at >= now - 7d` |
/// | `D+30d` | 超过 30 天前 | `imported_at <= now - 30d` |
/// | `D+20260101` | 晚于该日期 | `imported_at > date` |
/// | `D-20260101` | 早于该日期 | `imported_at < date` |
///
/// 相对天数的 `-` 是「**不到** N 天前」（越近），绝对日期的 `-`
/// 是「**早于**该日」。同一个符号，一个是「新」，一个是「旧」——
/// 这不是笔误，而是两种心智模型：相对时间想的是「距今多久」，
/// 绝对日期想的是「时间轴位置」。
pub(crate) fn apply_date(spec: &mut QuerySpec, date: &DateFilter) -> MiaoResult<()> {
    let op = date
        .op
        .chars()
        .next()
        .and_then(Op::from_char)
        .ok_or_else(|| MiaoError::QuerySyntax(format!("未知的日期操作符 {:?}", date.op)))?;

    let now = value::now_ms();

    if let Some(days) = date.days {
        // 相对天数
        let span = days.saturating_mul(86_400_000);
        match op {
            // 最近 N 天内
            Op::Lt => {
                let n = spec.bind(Box::new(now - span));
                spec.push_condition(format!("a.imported_at >= ?{n}"));
            }
            // N 天前及更早
            Op::Gt => {
                let n = spec.bind(Box::new(now - span));
                spec.push_condition(format!("a.imported_at <= ?{n}"));
            }
            // `D=7d`：恰好 N 天前那一天
            Op::Eq => {
                let lo = spec.bind(Box::new(now - span - 86_400_000));
                let hi = spec.bind(Box::new(now - span));
                spec.push_condition(format!("a.imported_at BETWEEN ?{lo} AND ?{hi}"));
            }
            // `D!7d`：排除最近 N 天（与 `D-7d` 的 `>= now - span` 互补）
            Op::Neq => {
                let n = spec.bind(Box::new(now - span));
                spec.push_condition(format!("a.imported_at < ?{n}"));
            }
            Op::Range => {
                let end_days = date.days_end.ok_or_else(|| {
                    MiaoError::QuerySyntax("相对日期区间缺少结束值，应为 D=7d~30d".into())
                })?;
                let (min_d, max_d) = if days <= end_days {
                    (days, end_days)
                } else {
                    (end_days, days)
                };
                // 7d~30d 表示「距今 7 天到 30 天之间」（较老边界 now-30d，较新边界 now-7d）
                let lo = spec.bind(Box::new(now - max_d.saturating_mul(86_400_000)));
                let hi = spec.bind(Box::new(now - min_d.saturating_mul(86_400_000)));
                spec.push_condition(format!("a.imported_at BETWEEN ?{lo} AND ?{hi}"));
            }
        }
        return Ok(());
    }

    if let Some(at_ms) = date.at_ms {
        // 绝对日期：按**整自然日**（`[00:00:00, 次日 00:00:00)`）比较，
        // 避免 `D=20260101` 按精确毫秒相等几乎永不命中。
        const DAY_MS: i64 = 86_400_000;
        let next_day_ms = at_ms.saturating_add(DAY_MS);
        match op {
            // 晚于该日（不含该日）
            Op::Gt => {
                let n = spec.bind(Box::new(next_day_ms));
                spec.push_condition(format!("a.imported_at >= ?{n}"));
            }
            // 早于该日（不含该日）
            Op::Lt => {
                let n = spec.bind(Box::new(at_ms));
                spec.push_condition(format!("a.imported_at < ?{n}"));
            }
            // 恰好该日整天
            Op::Eq => {
                let lo = spec.bind(Box::new(at_ms));
                let hi = spec.bind(Box::new(next_day_ms));
                spec.push_condition(format!("(a.imported_at >= ?{lo} AND a.imported_at < ?{hi})"));
            }
            // 排除该日整天
            Op::Neq => {
                let lo = spec.bind(Box::new(at_ms));
                let hi = spec.bind(Box::new(next_day_ms));
                spec.push_condition(format!(
                    "NOT (a.imported_at >= ?{lo} AND a.imported_at < ?{hi})"
                ));
            }
            Op::Range => {
                let end_ms = date.at_ms_end.ok_or_else(|| {
                    MiaoError::QuerySyntax("日期区间缺少结束日期，应为 D=20260101~20260201".into())
                })?;
                let (lo_day, hi_day) = if at_ms <= end_ms {
                    (at_ms, end_ms)
                } else {
                    (end_ms, at_ms)
                };
                // 含起止两个完整自然日：[start 00:00:00, end+1 00:00:00)
                let lo = spec.bind(Box::new(lo_day));
                let hi = spec.bind(Box::new(hi_day.saturating_add(DAY_MS)));
                spec.push_condition(format!("(a.imported_at >= ?{lo} AND a.imported_at < ?{hi})"));
            }
        }
        return Ok(());
    }

    Err(MiaoError::QuerySyntax(format!(
        "日期条件 {:?} 缺少可比较的基准",
        date.raw
    )))
}

/// 色彩（`C=` / `C!`）：走按库缓存的内存 CIELAB 向量表（`color::index`），彻底消除 SQL 关联扫描并按 ΔE 升序排序。
pub(crate) fn apply_colors(
    spec: &mut QuerySpec,
    conn: &Connection,
    colors: &[ColorFilter],
) -> MiaoResult<()> {
    use std::collections::{HashMap, HashSet};
    use crate::color::index::{load_for_conn, ColorSearchScope};

    // 先校验全部色彩条件，保证无效操作符或非法色名立即报 ERR_QUERY_SYNTAX
    let mut parsed: Vec<(Lab, f64, bool)> = Vec::with_capacity(colors.len());
    for c in colors {
        if let Some(op_str) = &c.op {
            if op_str != "=" && op_str != "!" {
                return Err(MiaoError::QuerySyntax(
                    "C 只支持 = 与 !（主色调没有大小顺序）".into(),
                ));
            }
        }
        let lab: Lab = match c.lab {
            Some(dto) => dto.to_lab(),
            None => {
                return Err(MiaoError::QuerySyntax(format!(
                    "无法识别的颜色 {:?}（支持 #RRGGBB 或中英文色名，如 暖黄 / red）",
                    c.value
                )));
            }
        };
        let is_hex = crate::color::parse_hex(&c.value).is_some();
        let limit = if is_hex {
            COLOR_HEX_DELTA_E_MAX
        } else {
            COLOR_NAME_DELTA_E_MAX
        };
        parsed.push((lab, limit, c.negated));
    }

    let index = load_for_conn(conn)?;
    let mut positive_scores: Option<HashMap<i64, f32>> = None;
    let mut excluded: HashSet<i64> = HashSet::new();

    for (lab, limit, negated) in parsed {
        let hits = index.search(lab, limit, ColorSearchScope::DominantOnly);
        if negated {
            for h in hits {
                excluded.insert(h.asset_rowid);
            }
        } else {
            match positive_scores {
                None => {
                    let mut map = HashMap::with_capacity(hits.len());
                    for h in hits {
                        map.insert(h.asset_rowid, h.sort_score);
                    }
                    positive_scores = Some(map);
                }
                Some(ref mut prev) => {
                    let mut next = HashMap::with_capacity(hits.len().min(prev.len()));
                    for h in hits {
                        if let Some(&prev_score) = prev.get(&h.asset_rowid) {
                            next.insert(h.asset_rowid, prev_score + h.sort_score);
                        }
                    }
                    *prev = next;
                }
            }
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

        let json_ids = encode_rowids_json(ranked.iter().map(|(id, _)| *id));
        let n = spec.bind(Box::new(json_ids));
        // `json_each` 对 JSON 数组输出 `(key = 0,1,2..., value = rowid)`，既直接按主键回表又天然保持 ΔE 升序
        spec.push_join(format!("\n  JOIN json_each(?{n}) AS _cm ON _cm.value = a.rowid"));
        spec.set_order_override("_cm.key ASC, a.id ASC");
        return Ok(());
    }

    if !excluded.is_empty() {
        let mut excl_vec: Vec<i64> = excluded.into_iter().collect();
        excl_vec.sort_unstable();
        let json_ids = encode_rowids_json(excl_vec.into_iter());
        let n = spec.bind(Box::new(json_ids));
        spec.push_condition(format!(
            "a.rowid NOT IN (SELECT value FROM json_each(?{n}))"
        ));
    }
    Ok(())
}

fn encode_rowids_json(iter: impl Iterator<Item = i64>) -> String {
    use std::fmt::Write;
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
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        let cleaned = if strip_leading_dot {
            trimmed.trim_start_matches('.')
        } else {
            trimmed
        };
        let v = cleaned.to_lowercase();
        if v.is_empty() {
            continue;
        }
        if !out.contains(&v) {
            out.push(v);
        }
    }
    out
}
