//! AST → SQL：把检索条件**追加**到既有 `QuerySpec` 的 `conditions` 里。

use rusqlite::Connection;

use crate::error::{MiaoError, MiaoResult};

use crate::db::query_spec::QuerySpec;

use super::ast::{FilterNode, SearchAst};
use super::token::{Field, Op};
use super::value;

/// 色彩检索的最大色差（CIE76 ΔE）——**色名**（「暖黄」「蓝」）用。
pub const COLOR_NAME_DELTA_E_MAX: f64 = 21.0;

/// 色彩检索的最大色差 —— **hex 精确色**用。
pub const COLOR_HEX_DELTA_E_MAX: f64 = 15.0;

/// 宽高比 `=` 的相对容差（0.5%）。
pub const RATIO_REL_TOLERANCE: f64 = 0.005;

/// 把一个 AST 的全部条件追加到 `spec`。
pub(crate) fn apply(spec: &mut QuerySpec, conn: &Connection, ast: &SearchAst) -> MiaoResult<()> {
    let is_board_scope = ast.parsed_scope() == super::token::Scope::Board;
    if is_board_scope {
        spec.push_condition(
            "EXISTS (SELECT 1 FROM board_nodes bn WHERE bn.asset_id = a.id)".to_string(),
        );
    }

    for f in &ast.filters {
        apply_filter(spec, conn, f)?;
    }

    for date in &ast.dates {
        apply_date(spec, date)?;
    }

    if !ast.colors.is_empty() {
        apply_colors(spec, conn, &ast.colors)?;
    }

    for ef in &ast.ext_filters {
        super::ext_meta::apply_ext_filter(spec, ef)?;
    }

    if !ast.keywords.is_empty() {
        let expr = super::fts::build_match_expr(&ast.keywords)?;
        if is_board_scope {
            let n1 = spec.bind(Box::new(expr.clone()));
            let n2 = spec.bind(Box::new(expr));
            spec.push_condition(format!(
                "(a.rowid IN (SELECT rowid FROM assets_fts WHERE assets_fts MATCH ?{n1}) \
                 OR EXISTS (SELECT 1 FROM board_nodes bn \
                            WHERE bn.asset_id = a.id \
                              AND bn.board_id IN (SELECT board_id FROM board_text_fts WHERE board_text_fts MATCH ?{n2})))"
            ));
        } else {
            let n = spec.bind(Box::new(expr));
            spec.push_condition(format!(
                "a.rowid IN (SELECT rowid FROM assets_fts WHERE assets_fts MATCH ?{n})"
            ));
        }
    }

    Ok(())
}

/// 单条字段条件。
fn apply_filter(spec: &mut QuerySpec, conn: &Connection, f: &FilterNode) -> MiaoResult<()> {
    let Some(field) = f.parsed_field() else {
        return Ok(());
    };

    let op = match f.parsed_op() {
        Some(o) => o,
        None => return Ok(()),
    };

    match field {
        Field::Width => apply_numeric(spec, "a.natural_width", op, &f.value),
        Field::Height => apply_numeric(spec, "a.natural_height", op, &f.value),
        Field::Size => apply_numeric(spec, "a.file_size", op, &f.value),
        Field::Ratio => apply_ratio(spec, op, &f.value),
        Field::Format => apply_format(spec, op, &f.value),
        Field::Tag => apply_tag(spec, conn, op, &f.value),
        Field::Star => apply_star(spec, op, &f.value),
        Field::Hdr => apply_hdr(spec, op, &f.value),
        Field::Color | Field::Date => Ok(()),
    }
}

/// 数值字段（宽度 / 高度 / 文件大小）的通用比较。
fn apply_numeric(spec: &mut QuerySpec, column: &str, op: Op, raw: &str) -> MiaoResult<()> {
    let is_size = column == "a.file_size";
    if op == Op::Range {
        let (lo, hi) = split_range(raw, is_size)?;
        let a = spec.bind(Box::new(lo));
        let b = spec.bind(Box::new(hi));
        spec.push_condition(format!("{column} BETWEEN ?{a} AND ?{b}"));
        return Ok(());
    }

    let parsed = if is_size {
        value::parse_size(raw)?
    } else {
        value::parse_pixels(raw)?
    };
    let n = spec.bind(Box::new(parsed));
    let sql_op = match op {
        Op::Eq => "=",
        Op::Gt => ">",
        Op::Lt => "<",
        Op::Neq => "!=",
        Op::Range => unreachable!("区间在上面已处理"),
    };
    spec.push_condition(format!("{column} {sql_op} ?{n}"));
    Ok(())
}

fn split_range(raw: &str, is_size: bool) -> MiaoResult<(i64, i64)> {
    let (a, b) = raw.split_once('~').ok_or_else(|| {
        MiaoError::QuerySyntax(format!("区间语法应为 W=1000~2000，实际 {raw:?}"))
    })?;
    let parse_end = |s: &str| {
        if is_size {
            value::parse_size(s)
        } else {
            value::parse_pixels(s)
        }
    };
    let lo = parse_end(a)?;
    let hi = parse_end(b)?;
    Ok(if lo <= hi { (lo, hi) } else { (hi, lo) })
}

/// 宽高比。
fn apply_ratio(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    if op == Op::Range {
        let (a, b) = raw.split_once('~').ok_or_else(|| {
            MiaoError::QuerySyntax(format!("区间语法应为 R=1~2，实际 {raw:?}"))
        })?;
        let lo = value::parse_ratio(a)?;
        let hi = value::parse_ratio(b)?;
        let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        let na = spec.bind(Box::new(lo));
        let nb = spec.bind(Box::new(hi));
        spec.push_condition(format!("a.aspect_ratio BETWEEN ?{na} AND ?{nb}"));
        return Ok(());
    }

    let r = value::parse_ratio(raw)?;
    match op {
        Op::Eq => {
            let eps = (r * RATIO_REL_TOLERANCE).max(1e-6);
            let na = spec.bind(Box::new(r - eps));
            let nb = spec.bind(Box::new(r + eps));
            spec.push_condition(format!("a.aspect_ratio BETWEEN ?{na} AND ?{nb}"));
        }
        Op::Gt | Op::Lt | Op::Neq => {
            let n = spec.bind(Box::new(r));
            let sql_op = match op {
                Op::Gt => ">",
                Op::Lt => "<",
                _ => "!=",
            };
            spec.push_condition(format!("a.aspect_ratio {sql_op} ?{n}"));
        }
        Op::Range => unreachable!("区间在上面已处理"),
    }
    Ok(())
}

/// 文件格式（`F`）：统一展开常见别名（`JPG`/`JPEG`/`JFIF`、`TIF`/`TIFF`、`HEIF`/`HEIC`、`PSD`/`PSB`、`RAW`、`HDR`）。
fn apply_format(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    let raw_exts = split_list(raw, true);
    if raw_exts.is_empty() {
        return Err(MiaoError::QuerySyntax("F 后缺少格式名".into()));
    }
    let exts = crate::db::query_spec::expand_format_aliases(&raw_exts);
    if exts.is_empty() {
        return Err(MiaoError::QuerySyntax("F 后缺少格式名".into()));
    }

    let placeholders: Vec<String> = exts
        .iter()
        .map(|e| format!("?{}", spec.bind(Box::new(e.clone()))))
        .collect();
    let list = placeholders.join(",");

    match op {
        Op::Eq => spec.push_condition(format!("a.ext IN ({list})")),
        Op::Neq => spec.push_condition(format!("a.ext NOT IN ({list})")),
        Op::Gt | Op::Lt | Op::Range => {
            return Err(MiaoError::QuerySyntax(
                "F 只支持 = 与 !（格式没有大小顺序）".into(),
            ))
        }
    }
    Ok(())
}

/// HDR 动态范围筛选（`HDR=1` / `HDR=0` / `HDR=PQ,HLG` / `HDR=LINEAR` / `HDR=GAINMAP` / `HDR!0`）。
fn apply_hdr(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    if !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(
            "HDR 只支持 = 与 !（如 HDR=1、HDR=PQ、HDR!0）".into(),
        ));
    }
    let items = split_list(raw, false);
    if items.is_empty() {
        return Err(MiaoError::QuerySyntax(
            "HDR 后缺少值（支持 1 / 0 / PQ / HLG / LINEAR / GAINMAP）".into(),
        ));
    }

    if items.len() == 1 {
        match items[0].as_str() {
            "1" | "true" | "yes" | "on" | "hdr" => {
                let cond = if op == Op::Eq {
                    "a.hdr_type != 'none'"
                } else {
                    "a.hdr_type = 'none'"
                };
                spec.push_condition(cond);
                return Ok(());
            }
            "0" | "false" | "no" | "off" | "none" | "sdr" => {
                let cond = if op == Op::Eq {
                    "a.hdr_type = 'none'"
                } else {
                    "a.hdr_type != 'none'"
                };
                spec.push_condition(cond);
                return Ok(());
            }
            _ => {}
        }
    }

    let mut kinds: Vec<&'static str> = Vec::new();
    for item in &items {
        let mapped = match item.as_str() {
            "pq" | "st2084" => "pq",
            "hlg" | "b67" => "hlg",
            "linear" | "scene_linear" | "exr" | "raw" => "scene_linear",
            "gainmap" | "gain_map" | "ultrahdr" => "gain_map",
            "none" | "sdr" | "0" => "none",
            other => {
                return Err(MiaoError::QuerySyntax(format!(
                    "无法识别的 HDR 类型 {other:?}（支持 1 / 0 / PQ / HLG / LINEAR / GAINMAP）"
                )));
            }
        };
        if !kinds.contains(&mapped) {
            kinds.push(mapped);
        }
    }

    let placeholders: Vec<String> = kinds
        .iter()
        .map(|k| format!("?{}", spec.bind(Box::new((*k).to_string()))))
        .collect();
    let list = placeholders.join(",");
    if op == Op::Eq {
        spec.push_condition(format!("a.hdr_type IN ({list})"));
    } else {
        spec.push_condition(format!("a.hdr_type NOT IN ({list})"));
    }
    Ok(())
}

use super::sql_ext::{apply_colors, apply_date, apply_star, apply_tag, split_list};

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
