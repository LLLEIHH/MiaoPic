//! 指令值解析：把 `2000` / `5M` / `16:9` / `7d` / `20260101` 换算为可比较的数值或时间戳。

use crate::error::{MiaoError, MiaoResult};

const DAY_MS: i64 = 86_400_000;

fn ensure_finite_nonneg(v: f64, msg: impl FnOnce() -> String) -> MiaoResult<f64> {
    if v.is_finite() && v >= 0.0 {
        Ok(v)
    } else {
        Err(MiaoError::QuerySyntax(msg()))
    }
}

/// 解析像素数值（`W` / `H`），允许千分位逗号/下划线与小数（四舍五入取整）。
pub fn parse_pixels(raw: &str) -> MiaoResult<i64> {
    let cleaned: String = raw.chars().filter(|c| *c != ',' && *c != '_').collect();
    let v: f64 = cleaned
        .parse()
        .map_err(|_| MiaoError::QuerySyntax(format!("无法识别的像素值 {raw:?}（应为数字，如 2000）")))?;
    ensure_finite_nonneg(v, || format!("像素值必须是有限非负数，实际 {raw:?}"))
        .map(|x| x.round() as i64)
}

/// 解析文件大小（`S` 字段）为字节数（1024 进制，支持 K / M / G，无单位按字节）。
pub fn parse_size(raw: &str) -> MiaoResult<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(MiaoError::QuerySyntax("文件大小不能为空".into()));
    }
    let (num_part, unit) = match s.chars().next_back() {
        Some(c) if c.is_alphabetic() => (&s[..s.len() - c.len_utf8()], Some(c)),
        _ => (s, None),
    };
    let n: f64 = num_part
        .trim()
        .parse()
        .map_err(|_| MiaoError::QuerySyntax(format!("无法识别的文件大小 {raw:?}（如 5M / 500K）")))?;
    ensure_finite_nonneg(n, || format!("文件大小必须是有限非负数，实际 {raw:?}"))?;

    let mult = match unit.map(|u| u.to_ascii_uppercase()) {
        None => 1.0,
        Some('K') => 1024.0,
        Some('M') => 1024.0 * 1024.0,
        Some('G') => 1024.0 * 1024.0 * 1024.0,
        Some(_) => {
            let u = unit.unwrap();
            return Err(MiaoError::QuerySyntax(format!(
                "未知的文件大小单位 {u:?}，只支持 K / M / G（实际 {raw:?}）"
            )));
        }
    };
    Ok((n * mult).round() as i64)
}

/// 解析宽高比（`R` 字段，支持 `16:9` 与小数，对应 `assets.aspect_ratio = width / height`）。
pub fn parse_ratio(raw: &str) -> MiaoResult<f64> {
    let s = raw.trim();
    let r = if let Some((w, h)) = s.split_once(':') {
        let parse_part = |p: &str| {
            p.trim()
                .parse::<f64>()
                .map_err(|_| MiaoError::QuerySyntax(format!("宽高比 {raw:?} 的比例项不是数字")))
        };
        let (w, h) = (parse_part(w)?, parse_part(h)?);
        if h == 0.0 {
            return Err(MiaoError::QuerySyntax(format!("宽高比 {raw:?} 的分母不能为 0")));
        }
        w / h
    } else {
        s.parse::<f64>()
            .map_err(|_| MiaoError::QuerySyntax(format!("无法识别的宽高比 {raw:?}（如 16:9 / 1.85）")))?
    };
    ensure_finite_nonneg(r, || format!("宽高比 {raw:?} 非法"))
}

/// 日期条件的比较基准。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateBasis {
    /// 相对天数：`D-7d` / `D+30d`
    RelativeDays(i64),
    /// 绝对日期：`D+20260101` / `D-20260101`（当地当日 00:00:00 的 Unix 毫秒）
    Absolute { at_ms: i64 },
}

/// 解析日期值（相对 `7d`/`2w`/`1m` 或绝对 `YYYYMMDD`）。
pub fn parse_date_value(raw: &str) -> MiaoResult<DateBasis> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(MiaoError::QuerySyntax("日期不能为空".into()));
    }

    if let Some(last) = s.chars().next_back().filter(char::is_ascii_alphabetic) {
        let n: i64 = s[..s.len() - last.len_utf8()].trim().parse().map_err(|_| {
            MiaoError::QuerySyntax(format!("无法识别的相对日期 {raw:?}（如 7d / 2w / 1m）"))
        })?;
        let days = match last.to_ascii_lowercase() {
            'd' => n,
            'w' => n.saturating_mul(7),
            'm' => n.saturating_mul(30),
            other => {
                return Err(MiaoError::QuerySyntax(format!(
                    "未知的日期单位 {other:?}，只支持 d（天）/ w（周）/ m（月）"
                )));
            }
        };
        return Ok(DateBasis::RelativeDays(days));
    }

    if s.len() == 8 && s.chars().all(|c| c.is_ascii_digit()) {
        let y: i64 = s[0..4].parse().unwrap_or(0);
        let mo: i64 = s[4..6].parse().unwrap_or(0);
        let d: i64 = s[6..8].parse().unwrap_or(0);
        let max_d = days_in_month(y, mo);
        if !(1970..=9999).contains(&y) || max_d == 0 || !(1..=max_d).contains(&d) {
            return Err(MiaoError::QuerySyntax(format!("日期 {raw:?} 不是合法的 YYYYMMDD")));
        }
        return Ok(DateBasis::Absolute { at_ms: ymd_to_ms(y, mo, d) });
    }

    Err(MiaoError::QuerySyntax(format!(
        "无法识别的日期 {raw:?}（支持 7d / 2w / 1m 或 20260101）"
    )))
}

fn days_in_month(y: i64, m: i64) -> i64 {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if leap { 29 } else { 28 },
        _ => 0,
    }
}

/// 将公历 `(y, m, d)` 按 UTC 00:00:00 转换为相对 `1970-01-01` 的天数（Howard Hinnant `days_from_civil`）。
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 按指定相对 UTC 的时区偏移（毫秒，如 UTC+8 为 `+28_800_000`）计算当地日历日 00:00:00 的 Unix 毫秒。
pub fn ymd_to_ms_with_offset(y: i64, m: i64, d: i64, utc_offset_ms: i64) -> i64 {
    days_from_civil(y, m, d)
        .saturating_mul(DAY_MS)
        .saturating_sub(utc_offset_ms)
}

/// 查询操作系统本地时区（含该日期 DST 规则）在指定日历日 00:00:00 的 UTC 偏移毫秒数。
pub fn local_utc_offset_ms_for_ymd(y: i64, m: i64, d: i64) -> i64 {
    let utc_midnight_ms = days_from_civil(y, m, d).saturating_mul(DAY_MS);
    let local_midnight_as_utc_ms = local_midnight_to_utc_ms(y, m, d).unwrap_or(utc_midnight_ms);
    utc_midnight_ms.saturating_sub(local_midnight_as_utc_ms)
}

#[cfg(windows)]
fn local_midnight_to_utc_ms(y: i64, m: i64, d: i64) -> Option<i64> {
    #[repr(C)]
    #[derive(Default)]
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
        w_day: d as u16,
        ..Default::default()
    };
    let mut utc = SystemTime::default();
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
    let secs_in_day =
        i64::from(utc.w_hour) * 3600 + i64::from(utc.w_minute) * 60 + i64::from(utc.w_second);
    Some(
        utc_days
            .saturating_mul(DAY_MS)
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
    Some(days_from_civil(y, m, d).saturating_mul(DAY_MS))
}

/// `YYYYMMDD` → 当前系统本地时区当日 00:00:00 对应的 Unix 毫秒时间戳。
pub fn ymd_to_ms(y: i64, m: i64, d: i64) -> i64 {
    local_midnight_to_utc_ms(y, m, d)
        .unwrap_or_else(|| days_from_civil(y, m, d).saturating_mul(DAY_MS))
}

/// 当前 Unix 毫秒时间戳（与 `db::migrate::now_ms` 同源）。
pub fn now_ms() -> i64 {
    crate::db::migrate::now_ms()
}

#[cfg(test)]
#[path = "value_tests.rs"]
mod tests;
