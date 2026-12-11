//! AST → SQL：把检索条件追加到既有 `QuerySpec` 的 `conditions` 里。

use rusqlite::{Connection, ToSql};

use crate::db::query_spec::QuerySpec;
use crate::error::{MiaoError, MiaoResult};

use super::ast::{FilterNode, SearchAst};
use super::sql_ext::{apply_colors, apply_date, apply_star, apply_tag, split_list};
use super::token::{Field, Op};
use super::value;

/// 色彩检索的最大色差（CIE76 ΔE）——色名（「暖黄」「蓝」）用。
pub const COLOR_NAME_DELTA_E_MAX: f64 = 21.0;

/// 色彩检索的最大色差 —— hex 精确色用。
pub const COLOR_HEX_DELTA_E_MAX: f64 = 15.0;

/// 宽高比 `=` 的相对容差（0.5%）。
pub const RATIO_REL_TOLERANCE: f64 = 0.005;

/// 把一个 AST 的全部条件追加到 `spec`。
pub(crate) fn apply(spec: &mut QuerySpec, conn: &Connection, ast: &SearchAst) -> MiaoResult<()> {
    let is_board_scope = ast.parsed_scope() == super::token::Scope::Board;
    if is_board_scope {
        spec.push_condition("EXISTS (SELECT 1 FROM board_nodes bn WHERE bn.asset_id = a.id)");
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

/// 拆 `a~b` 区间并归一化为 `(min, max)`（用户输入反向区间时自动交换）。
pub(crate) fn parse_ordered_range<T: PartialOrd>(
    raw: &str,
    hint: &str,
    parse: impl Fn(&str) -> MiaoResult<T>,
) -> MiaoResult<(T, T)> {
    let (a, b) = raw
        .split_once('~')
        .ok_or_else(|| MiaoError::QuerySyntax(format!("{hint}，实际 {raw:?}")))?;
    let (lo, hi) = (parse(a)?, parse(b)?);
    Ok(if lo <= hi { (lo, hi) } else { (hi, lo) })
}

pub(crate) fn push_between<T: ToSql + 'static>(spec: &mut QuerySpec, col: &str, lo: T, hi: T) {
    let (a, b) = (spec.bind(Box::new(lo)), spec.bind(Box::new(hi)));
    spec.push_condition(format!("{col} BETWEEN ?{a} AND ?{b}"));
}

pub(crate) fn push_cmp<T: ToSql + 'static>(spec: &mut QuerySpec, col: &str, sql_op: &str, val: T) {
    let n = spec.bind(Box::new(val));
    spec.push_condition(format!("{col} {sql_op} ?{n}"));
}

fn apply_filter(spec: &mut QuerySpec, conn: &Connection, f: &FilterNode) -> MiaoResult<()> {
    let (Some(field), Some(op)) = (f.parsed_field(), f.parsed_op()) else {
        return Ok(());
    };
    match field {
        Field::Width => apply_numeric(spec, "a.natural_width", op, &f.value, value::parse_pixels),
        Field::Height => apply_numeric(spec, "a.natural_height", op, &f.value, value::parse_pixels),
        Field::Size => apply_numeric(spec, "a.file_size", op, &f.value, value::parse_size),
        Field::Ratio => apply_ratio(spec, op, &f.value),
        Field::Format => apply_format(spec, op, &f.value),
        Field::Tag => apply_tag(spec, conn, op, &f.value),
        Field::Star => apply_star(spec, op, &f.value),
        Field::Hdr => apply_hdr(spec, op, &f.value),
        Field::Color | Field::Date => Ok(()),
    }
}

fn apply_numeric(
    spec: &mut QuerySpec,
    col: &str,
    op: Op,
    raw: &str,
    parse: fn(&str) -> MiaoResult<i64>,
) -> MiaoResult<()> {
    if op == Op::Range {
        let (lo, hi) = parse_ordered_range(raw, "区间语法应为 W=1000~2000", parse)?;
        push_between(spec, col, lo, hi);
        return Ok(());
    }
    let sql_op = match op {
        Op::Eq => "=",
        Op::Gt => ">",
        Op::Lt => "<",
        Op::Neq => "!=",
        Op::Range => unreachable!(),
    };
    push_cmp(spec, col, sql_op, parse(raw)?);
    Ok(())
}

fn apply_ratio(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    if op == Op::Range {
        let (lo, hi) = parse_ordered_range(raw, "区间语法应为 R=1~2", value::parse_ratio)?;
        push_between(spec, "a.aspect_ratio", lo, hi);
        return Ok(());
    }
    let r = value::parse_ratio(raw)?;
    match op {
        Op::Eq => {
            let eps = (r * RATIO_REL_TOLERANCE).max(1e-6);
            push_between(spec, "a.aspect_ratio", r - eps, r + eps);
        }
        Op::Gt | Op::Lt | Op::Neq => {
            let sql_op = match op {
                Op::Gt => ">",
                Op::Lt => "<",
                _ => "!=",
            };
            push_cmp(spec, "a.aspect_ratio", sql_op, r);
        }
        Op::Range => unreachable!(),
    }
    Ok(())
}

/// 文件格式（`F`）：统一展开常见别名（`JPG`/`JPEG`/`JFIF`、`TIF`/`TIFF`、`HEIF`/`HEIC`、`PSD`/`PSB`、`RAW`、`HDR`）。
fn apply_format(spec: &mut QuerySpec, op: Op, raw: &str) -> MiaoResult<()> {
    if !matches!(op, Op::Eq | Op::Neq) {
        return Err(MiaoError::QuerySyntax(
            "F 只支持 = 与 !（格式没有大小顺序）".into(),
        ));
    }
    let exts = crate::db::query_spec::expand_format_aliases(&split_list(raw, true));
    if exts.is_empty() {
        return Err(MiaoError::QuerySyntax("F 后缺少格式名".into()));
    }
    let list = spec.bind_list(exts);
    let kw = if op == Op::Eq { "IN" } else { "NOT IN" };
    spec.push_condition(format!("a.ext {kw} ({list})"));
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
        let want_hdr = match items[0].as_str() {
            "1" | "true" | "yes" | "on" | "hdr" => Some(op == Op::Eq),
            "0" | "false" | "no" | "off" | "none" | "sdr" => Some(op != Op::Eq),
            _ => None,
        };
        if let Some(is_hdr) = want_hdr {
            spec.push_condition(if is_hdr { "a.hdr_type != 'none'" } else { "a.hdr_type = 'none'" });
            return Ok(());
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

    let list = spec.bind_list(kinds.into_iter().map(str::to_string));
    let kw = if op == Op::Eq { "IN" } else { "NOT IN" };
    spec.push_condition(format!("a.hdr_type {kw} ({list})"));
    Ok(())
}

#[cfg(test)]
#[path = "sql_tests.rs"]
mod tests;
