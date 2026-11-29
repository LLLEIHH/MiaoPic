//! 指令值解析：把 `2000` / `5M` / `16:9` / `7d` / `#FF5500` 变成可比较的量。
//!
//! ## 为什么单独成文件
//!
//! 词法层（[`super::token`]）只负责「字段 + 操作符 + 原始值字符串」，
//! 不判断值是否合法 —— 因为 `F=PNG,AI` 这种 OR 列表的合法性
//! 要到 SQL 层才知道（甚至 `F=` 根本不校验，任何后缀都允许）。
//!
//! 把「值 → 数值」的换算集中在这里，好处是：
//! - SQL 层的每个条件分支只做「比较」，不做字符串处理
//! - 单个换算规则可以被独立测试（`value_tests.rs`）
//!
//! ## 单位约定（设计文档六.4）
//!
//! | 字段 | 单位 | 例子 |
//! |---|---|---|
//! | `W` / `H` | 像素 | `2000` |
//! | `S` | 字节（支持 K/M/G，1024 进制） | `5M` / `500K` |
//! | `R` | 宽高比（支持 `16:9` 与小数） | `1.85` |
//! | `D` | 相对天数（`d`/`w`/`m`）或 `YYYYMMDD` | `7d` / `20260101` |

use crate::error::{MiaoError, MiaoResult};

/// 解析像素数值（`W` / `H`）。
///
/// 允许千分位逗号与小数（小数按四舍五入取整 —— 像素没有半格）。
pub fn parse_pixels(raw: &str) -> MiaoResult<i64> {
    let cleaned: String = raw.chars().filter(|c| *c != ',' && *c != '_').collect();
    let v: f64 = cleaned.parse().map_err(|_| {
        MiaoError::QuerySyntax(format!("无法识别的像素值 {raw:?}（应为数字，如 2000）"))
    })?;
    if !v.is_finite() || v < 0.0 {
        return Err(MiaoError::QuerySyntax(format!(
            "像素值必须是有限非负数，实际 {raw:?}"
        )));
    }
    Ok(v.round() as i64)
}

/// 字节单位倍数（幂等，1024 进制）。
fn size_multiplier(unit: char) -> Option<f64> {
    match unit.to_ascii_uppercase() {
        'K' => Some(1024.0),
        'M' => Some(1024.0 * 1024.0),
        'G' => Some(1024.0 * 1024.0 * 1024.0),
        _ => None,
    }
}

/// 解析文件大小（`S` 字段）为字节数。
///
/// 设计文档：支持 `K` / `M` / `G`。无单位按字节处理。
/// **1024 进制**而非 1000：与 `ls -h` / Windows 资源管理器的
/// 「KB/MB」一致，用户不会去思考 SI 与二进制前缀的区别。
pub fn parse_size(raw: &str) -> MiaoResult<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(MiaoError::QuerySyntax("文件大小不能为空".into()));
    }

    // 末尾可能是单位，也可能是空白后的单位（`5 M`）
    let (num_part, unit) = match s.chars().last() {
        Some(c) if c.is_alphabetic() => (&s[..s.len() - c.len_utf8()], Some(c)),
        _ => (s, None),
    };

    let num_part = num_part.trim();
    let n: f64 = num_part
        .parse()
        .map_err(|_| MiaoError::QuerySyntax(format!("无法识别的文件大小 {raw:?}（如 5M / 500K）")))?;
    if !n.is_finite() || n < 0.0 {
        return Err(MiaoError::QuerySyntax(format!(
            "文件大小必须是有限非负数，实际 {raw:?}"
        )));
    }

    let mult = match unit {
        None => 1.0,
        Some(u) => size_multiplier(u).ok_or_else(|| {
            MiaoError::QuerySyntax(format!(
                "未知的文件大小单位 {u:?}，只支持 K / M / G（实际 {raw:?}）"
            ))
        })?,
    };

    Ok((n * mult).round() as i64)
}

/// 解析宽高比（`R` 字段）。
///
/// 支持两种写法：
/// - `16:9`（比例）→ 相除得小数
/// - `1.85`（小数）
///
/// 设计文档的语义：`R+1` 横图 / `R-1` 竖图 / `R=1` 方图 ——
/// 也就是说 `R` 比较的是 **width / height**，与 `assets.aspect_ratio`
/// 列完全一致，可以直接索引命中。
pub fn parse_ratio(raw: &str) -> MiaoResult<f64> {
    let s = raw.trim();
    if let Some((w, h)) = s.split_once(':') {
        let w: f64 = w.trim().parse().map_err(|_| {
            MiaoError::QuerySyntax(format!("宽高比 {raw:?} 的比例项不是数字"))
        })?;
        let h: f64 = h.trim().parse().map_err(|_| {
            MiaoError::QuerySyntax(format!("宽高比 {raw:?} 的比例项不是数字"))
        })?;
        if h == 0.0 {
            return Err(MiaoError::QuerySyntax(format!(
                "宽高比 {raw:?} 的分母不能为 0"
            )));
        }
        let r = w / h;
        if !r.is_finite() || r < 0.0 {
            return Err(MiaoError::QuerySyntax(format!("宽高比 {raw:?} 非法")));
        }
        return Ok(r);
    }

    let r: f64 = s
        .parse()
        .map_err(|_| MiaoError::QuerySyntax(format!("无法识别的宽高比 {raw:?}（如 16:9 / 1.85）")))?;
    if !r.is_finite() || r < 0.0 {
        return Err(MiaoError::QuerySyntax(format!("宽高比 {raw:?} 非法")));
    }
    Ok(r)
}

/// 日期条件的比较基准。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateBasis {
    /// 相对天数：`D-7d` / `D+30d`
    RelativeDays(i64),
    /// 绝对日期：`D+20260101` / `D-20260101`
    Absolute {
        /// Unix 毫秒（当天 00:00:00 UTC+8 对应的时刻）
        at_ms: i64,
    },
}

/// 解析日期值（`D` 字段的值部分，不含操作符）。
///
/// 支持两种形态（设计文档六.4）：
/// - **相对**：`7d` / `2w` / `1m`（d=天, w=周, m=月≈30天）
/// - **绝对**：`20260101`（`YYYYMMDD`）
///
/// 注意：这里的 `d/w/m` 是**单位后缀**，不是操作符 —— 操作符已经在
/// 词法层被吃掉（`D-7d` 的 `-` 是「小于」，`7d` 是「7 天」）。
pub fn parse_date_value(raw: &str) -> MiaoResult<DateBasis> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(MiaoError::QuerySyntax("日期不能为空".into()));
    }

    // ---- 相对天数：数字 + d/w/m ----
    if let Some(last) = s.chars().last() {
        if last.is_ascii_alphabetic() {
            let num = &s[..s.len() - last.len_utf8()];
            let n: i64 = num.trim().parse().map_err(|_| {
                MiaoError::QuerySyntax(format!(
                    "无法识别的相对日期 {raw:?}（如 7d / 2w / 1m）"
                ))
            })?;
            let days = match last.to_ascii_lowercase() {
                'd' => n,
                'w' => n.saturating_mul(7),
                'm' => n.saturating_mul(30),
                other => {
                    return Err(MiaoError::QuerySyntax(format!(
                        "未知的日期单位 {other:?}，只支持 d（天）/ w（周）/ m（月）"
                    )))
                }
            };
            return Ok(DateBasis::RelativeDays(days));
        }
    }

    // ---- 绝对日期：YYYYMMDD ----
    if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        let y: i64 = s[0..4].parse().unwrap_or(0);
        let mo: i64 = s[4..6].parse().unwrap_or(0);
        let d: i64 = s[6..8].parse().unwrap_or(0);
        let max_d = days_in_month(y, mo);
        if !(1970..=9999).contains(&y) || max_d == 0 || !(1..=max_d).contains(&d) {
            return Err(MiaoError::QuerySyntax(format!(
                "日期 {raw:?} 不是合法的 YYYYMMDD"
            )));
        }
        return Ok(DateBasis::Absolute {
            at_ms: ymd_to_ms(y, mo, d),
        });
    }

    Err(MiaoError::QuerySyntax(format!(
        "无法识别的日期 {raw:?}（支持 7d / 2w / 1m 或 20260101）"
    )))
}

/// 某年某月的实际天数（非法月份返回 0；正确处理公历闰年）。
fn days_in_month(y: i64, m: i64) -> i64 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap { 29 } else { 28 },
        _ => 0,
    }
}

/// `YYYYMMDD` → Unix 毫秒。
///
/// 用「公历日期 → 儒略日天数」的标准算法，避免引入 `chrono` 依赖
/// （本项目的日期逻辑仅此一处，一个 20 行的纯函数比一个新依赖划算）。
///
/// **时区**：按本地日历日的 00:00:00 解释 —— 用户说「7 天前」指的是
/// 本地时间，不是 UTC。这里用固定 +8 偏移（应用面向中文用户，
/// 且不引入 tzdata）；若将来要支持多时区，把偏移量参数化即可。
pub fn ymd_to_ms(y: i64, m: i64, d: i64) -> i64 {
    // Howard Hinnant 的 days_from_civil
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    let days = era * 146_097 + doe - 719_468; // 相对 1970-01-01 的天数

    const LOCAL_OFFSET_MS: i64 = 8 * 3600 * 1000;
    days * 86_400_000 - LOCAL_OFFSET_MS
}

/// 当前 Unix 毫秒时间戳（与 `db::migrate::now_ms` 同源）。
pub fn now_ms() -> i64 {
    crate::db::migrate::now_ms()
}

#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
