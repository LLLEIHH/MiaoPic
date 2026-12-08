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

/// 将公历年月日 `(y, m, d)` 按**UTC 00:00:00**转换为相对 `1970-01-01` 的天数（Howard Hinnant `days_from_civil`）。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (m + 9) % 12; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// 按指定相对 UTC 的时区偏移（毫秒，如 UTC+8 为 `+28_800_000`，UTC-5 为 `-18_000_000`）
/// 计算当地日历日 `YYYY-MM-DD 00:00:00` 对应的 Unix 毫秒时间戳。
pub fn ymd_to_ms_with_offset(y: i64, m: i64, d: i64, utc_offset_ms: i64) -> i64 {
    days_from_civil(y, m, d)
        .saturating_mul(86_400_000)
        .saturating_sub(utc_offset_ms)
}

/// 查询操作系统本地时区（含该日期对应的夏令时规则）在指定日历日 00:00:00 的 UTC 偏移毫秒数。
/// 例如北京时间返回 `+28_800_000`（UTC+8），纽约冬令时返回 `-18_000_000`（UTC-5）。
pub fn local_utc_offset_ms_for_ymd(y: i64, m: i64, d: i64) -> i64 {
    let utc_midnight_ms = days_from_civil(y, m, d).saturating_mul(86_400_000);
    let local_midnight_as_utc_ms = local_midnight_to_utc_ms(y, m, d).unwrap_or(utc_midnight_ms);
    utc_midnight_ms.saturating_sub(local_midnight_as_utc_ms)
}

#[cfg(windows)]
fn local_midnight_to_utc_ms(y: i64, m: i64, d: i64) -> Option<i64> {
    #[repr(C)]
    struct SystemTime {
        w_year: u16,
        w_month: u16,
        w_day_of_week: u16,
        w_day: u16,
        w_hour: u16,
        w_minute: u16,
        w_second: u16,
        w_milliseconds: u16,
    }

    extern "system" {
        fn TzSpecificLocalTimeToSystemTime(
            lp_time_zone_information: *const std::ffi::c_void,
            lp_local_time: *const SystemTime,
            lp_universal_time: *mut SystemTime,
        ) -> i32;
    }

    if !(1601..=30827).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let local = SystemTime {
        w_year: y as u16,
        w_month: m as u16,
        w_day_of_week: 0,
        w_day: d as u16,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    let mut utc = SystemTime {
        w_year: 0,
        w_month: 0,
        w_day_of_week: 0,
        w_day: 0,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    // SAFETY: `local` 与 `utc` 均为栈上有效 POD 结构体，传 NULL 表示采用当前系统时区与对应年份 DST 规则。
    let ok = unsafe {
        TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local as *const _, &mut utc as *mut _)
    };
    if ok == 0 {
        return None;
    }
    let utc_days = days_from_civil(
        i64::from(utc.w_year),
        i64::from(utc.w_month),
        i64::from(utc.w_day),
    );
    let secs_in_day = i64::from(utc.w_hour) * 3600
        + i64::from(utc.w_minute) * 60
        + i64::from(utc.w_second);
    Some(
        utc_days
            .saturating_mul(86_400_000)
            .saturating_add(secs_in_day.saturating_mul(1000))
            .saturating_add(i64::from(utc.w_milliseconds)),
    )
}

#[cfg(unix)]
fn local_midnight_to_utc_ms(y: i64, m: i64, d: i64) -> Option<i64> {
    #[repr(C)]
    struct Tm {
        tm_sec: i32,
        tm_min: i32,
        tm_hour: i32,
        tm_mday: i32,
        tm_mon: i32,
        tm_year: i32,
        tm_wday: i32,
        tm_yday: i32,
        tm_isdst: i32,
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
        tm_gmtoff: isize,
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
        tm_zone: *const std::ffi::c_char,
    }

    extern "C" {
        fn mktime(tm: *mut Tm) -> i64;
    }

    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: d as i32,
        tm_mon: (m - 1) as i32,
        tm_year: (y - 1900) as i32,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: -1,
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
        tm_gmtoff: 0,
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "freebsd"))]
        tm_zone: std::ptr::null(),
    };
    // SAFETY: `tm` 为有效栈结构体，`mktime` 按当前进程时区与夏令时规则求本地午夜的 Unix 秒数。
    let secs = unsafe { mktime(&mut tm as *mut _) };
    if secs == -1 && (y != 1969 || m != 12 || d != 31) {
        return None;
    }
    Some(secs.saturating_mul(1000))
}

#[cfg(not(any(windows, unix)))]
fn local_midnight_to_utc_ms(y: i64, m: i64, d: i64) -> Option<i64> {
    Some(days_from_civil(y, m, d).saturating_mul(86_400_000))
}

/// `YYYYMMDD` → 当前系统本地时区当日 00:00:00 对应的 Unix 毫秒时间戳（自动适配本地时区与夏令时，不再硬编码 UTC+8）。
pub fn ymd_to_ms(y: i64, m: i64, d: i64) -> i64 {
    local_midnight_to_utc_ms(y, m, d)
        .unwrap_or_else(|| days_from_civil(y, m, d).saturating_mul(86_400_000))
}

/// 当前 Unix 毫秒时间戳（与 `db::migrate::now_ms` 同源）。
pub fn now_ms() -> i64 {
    crate::db::migrate::now_ms()
}

#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
