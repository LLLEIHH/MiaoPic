//! `value.rs` 测试：像素 / 文件大小 / 宽高比 / 日期 的解析与边界。

use super::*;

#[track_caller]
fn err_code(r: MiaoResult<impl std::fmt::Debug>) -> &'static str {
    match r {
        Ok(v) => panic!("期望失败，实际成功: {v:?}"),
        Err(e) => e.code(),
    }
}

// ---------- 像素 ----------

#[test]
fn pixels_parse_plain_numbers() {
    assert_eq!(parse_pixels("2000").unwrap(), 2000);
    assert_eq!(parse_pixels("0").unwrap(), 0);
}

#[test]
fn pixels_tolerate_thousand_separators() {
    assert_eq!(parse_pixels("2,000").unwrap(), 2000);
    assert_eq!(parse_pixels("1_920").unwrap(), 1920);
}

#[test]
fn pixels_round_decimals() {
    assert_eq!(parse_pixels("1999.6").unwrap(), 2000);
    assert_eq!(parse_pixels("1999.4").unwrap(), 1999);
}

#[test]
fn pixels_reject_garbage_with_query_syntax() {
    assert_eq!(err_code(parse_pixels("abc")), crate::error::ERR_QUERY_SYNTAX);
    assert_eq!(err_code(parse_pixels("-5")), crate::error::ERR_QUERY_SYNTAX);
    assert_eq!(err_code(parse_pixels("inf")), crate::error::ERR_QUERY_SYNTAX);
}

// ---------- 文件大小 ----------

#[test]
fn size_without_unit_is_bytes() {
    assert_eq!(parse_size("512").unwrap(), 512);
}

#[test]
fn size_units_are_binary_multipliers() {
    assert_eq!(parse_size("1K").unwrap(), 1024);
    assert_eq!(parse_size("5M").unwrap(), 5 * 1024 * 1024);
    assert_eq!(parse_size("1G").unwrap(), 1024 * 1024 * 1024);
}

#[test]
fn size_units_are_case_insensitive() {
    assert_eq!(parse_size("5m").unwrap(), parse_size("5M").unwrap());
    assert_eq!(parse_size("500k").unwrap(), parse_size("500K").unwrap());
}

#[test]
fn size_supports_fractional_megabytes() {
    // 1.5M 是用户会敲的形态
    assert_eq!(parse_size("1.5M").unwrap(), (1.5 * 1024.0 * 1024.0) as i64);
}

#[test]
fn size_rejects_unknown_unit() {
    let code = err_code(parse_size("5T"));
    assert_eq!(code, crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn size_rejects_empty_and_negative() {
    assert_eq!(err_code(parse_size("")), crate::error::ERR_QUERY_SYNTAX);
    assert_eq!(err_code(parse_size("-1M")), crate::error::ERR_QUERY_SYNTAX);
}

// ---------- 宽高比 ----------

#[test]
fn ratio_accepts_colon_form() {
    let r = parse_ratio("16:9").unwrap();
    assert!((r - 16.0 / 9.0).abs() < 1e-9);
}

#[test]
fn ratio_accepts_decimal_form() {
    assert!((parse_ratio("1.85").unwrap() - 1.85).abs() < 1e-9);
}

#[test]
fn ratio_one_means_square() {
    assert!((parse_ratio("1").unwrap() - 1.0).abs() < 1e-9);
}

#[test]
fn ratio_rejects_zero_denominator() {
    assert_eq!(err_code(parse_ratio("16:0")), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn ratio_rejects_garbage() {
    assert_eq!(err_code(parse_ratio("宽:高")), crate::error::ERR_QUERY_SYNTAX);
    assert_eq!(err_code(parse_ratio("")), crate::error::ERR_QUERY_SYNTAX);
}

// ---------- 日期 ----------

#[test]
fn date_relative_days() {
    assert_eq!(parse_date_value("7d").unwrap(), DateBasis::RelativeDays(7));
    assert_eq!(parse_date_value("0d").unwrap(), DateBasis::RelativeDays(0));
}

#[test]
fn date_relative_weeks_and_months() {
    assert_eq!(parse_date_value("2w").unwrap(), DateBasis::RelativeDays(14));
    assert_eq!(parse_date_value("1m").unwrap(), DateBasis::RelativeDays(30));
}

#[test]
fn date_relative_is_case_insensitive() {
    assert_eq!(parse_date_value("7D").unwrap(), DateBasis::RelativeDays(7));
}

#[test]
fn date_absolute_parses_yyyymmdd() {
    let v = parse_date_value("20260101").unwrap();
    match v {
        DateBasis::Absolute { at_ms } => {
            let offset = local_utc_offset_ms_for_ymd(2026, 1, 1);
            let expected = ymd_to_ms_with_offset(2026, 1, 1, offset);
            assert_eq!(at_ms, expected, "应严格匹配本机系统时区的当日 00:00:00");
            // 验证不同时区偏移换算数学精确性
            assert_eq!(
                ymd_to_ms_with_offset(2026, 1, 1, 0),
                1_767_225_600_000i64,
                "UTC+0 2026-01-01"
            );
            assert_eq!(
                ymd_to_ms_with_offset(2026, 1, 1, 8 * 3600 * 1000),
                1_767_196_800_000i64,
                "UTC+8 2026-01-01"
            );
            assert_eq!(
                ymd_to_ms_with_offset(2026, 1, 1, -5 * 3600 * 1000),
                1_767_243_600_000i64,
                "UTC-5 2026-01-01"
            );
        }
        other => panic!("期望绝对日期，实际 {other:?}"),
    }
}

#[test]
fn date_absolute_rejects_invalid_components() {
    assert_eq!(
        err_code(parse_date_value("20261301")),
        crate::error::ERR_QUERY_SYNTAX,
        "13 月应被拒绝"
    );
    assert_eq!(
        err_code(parse_date_value("20260132")),
        crate::error::ERR_QUERY_SYNTAX,
        "32 日应被拒绝"
    );
}

#[test]
fn date_rejects_unknown_shapes() {
    assert_eq!(err_code(parse_date_value("")), crate::error::ERR_QUERY_SYNTAX);
    assert_eq!(
        err_code(parse_date_value("2026-01-01")),
        crate::error::ERR_QUERY_SYNTAX,
        "带横线的日期不是本规范支持的形态"
    );
    assert_eq!(err_code(parse_date_value("3y")), crate::error::ERR_QUERY_SYNTAX);
}

#[test]
fn ymd_conversion_handles_leap_years() {
    // 2024-02-29 是合法闰日；2025-02-29 不存在（但算法仍给出确定值）
    let a = ymd_to_ms(2024, 2, 29);
    let b = ymd_to_ms(2024, 3, 1);
    assert_eq!(b - a, 86_400_000, "闰日到次日的间隔应恰好一天");
}

#[test]
fn ymd_epoch_is_zero_for_1970_in_local_offset() {
    let offset = local_utc_offset_ms_for_ymd(1970, 1, 1);
    assert_eq!(ymd_to_ms(1970, 1, 1), -offset);
    assert_eq!(ymd_to_ms_with_offset(1970, 1, 1, 0), 0);
    assert_eq!(
        ymd_to_ms_with_offset(1970, 1, 1, 8 * 3600 * 1000),
        -8 * 3600 * 1000
    );
}

#[test]
fn now_ms_is_recent() {
    let now = now_ms();
    let sys = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!((now - sys).abs() < 5_000, "now_ms 与系统时间偏差过大");
}
