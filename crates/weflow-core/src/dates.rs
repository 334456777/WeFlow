//! 命令接受的 `YYYY-MM-DD` 日期（`--start`、`--end`），按本机的本地时区解读。

use std::ops::RangeInclusive;

use crate::error::{AppError, AppResult};

/// 日期和报告可以取的年份。
pub(crate) const YEARS: RangeInclusive<i32> = 1970..=2100;

/// 把 `YYYY-MM-DD` 解析成（年，月，日）并校验。
///
/// # Errors
/// 用法错误，写明 `s` 的哪一部分不对。报错在这里用各自的文字生成，以便核对它们在中文对照表中的译文（#1154）。
fn parse_date_parts(s: &str) -> AppResult<(i32, u32, u32)> {
    let parts: Vec<&str> = s.splitn(3, '-').collect();
    if parts.len() != 3 {
        return Err(AppError::usage(format!(
            "invalid date '{s}'; use YYYY-MM-DD"
        )));
    }
    let y: i32 = parts[0]
        .parse()
        .map_err(|_| AppError::usage(format!("invalid year in '{s}'")))?;
    let m: u32 = parts[1]
        .parse()
        .map_err(|_| AppError::usage(format!("invalid month in '{s}'")))?;
    let d: u32 = parts[2]
        .parse()
        .map_err(|_| AppError::usage(format!("invalid day in '{s}'")))?;
    if !YEARS.contains(&y) {
        return Err(AppError::usage(format!(
            "invalid year in '{s}'; use 1970-2100"
        )));
    }
    if !(1..=12).contains(&m) {
        return Err(AppError::usage(format!(
            "invalid month in '{s}'; use 01-12"
        )));
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match m {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=dim).contains(&d) {
        return Err(AppError::usage(format!(
            "invalid day in '{s}'; {y}-{m:02} has {dim} days"
        )));
    }
    Ok((y, m, d))
}

/// 本地时区跳过的日期的用法错误。
fn not_in_the_zone(s: &str) -> AppError {
    AppError::usage(format!("'{s}' does not exist in the local time zone"))
}

/// 这个日期在本机本地时区中 0 点的 Unix 时间（与 `chat dates` 和统计使用的时区相同）。
fn parse_date_local(s: &str) -> AppResult<i64> {
    let (y, m, d) = parse_date_parts(s)?;
    crate::message::time::local_midnight(y, m, d).ok_or_else(|| not_in_the_zone(s))
}

/// 这个日期的下一天 0 点的 Unix 时间（23 或 25 小时的一天按时区规则处理）。
fn parse_next_date_local(s: &str) -> AppResult<i64> {
    let (y, m, d) = parse_date_parts(s)?;
    crate::message::time::local_midnight_after(y, m, d).ok_or_else(|| not_in_the_zone(s))
}

/// 解析可选的 `--start` 和 `--end`（`end` 变成不含在内的下一天 0 点），并拒绝晚于结束日期的开始日期。
///
/// # Errors
/// 日期无效、在本地时区中不存在，或者 `--start` 晚于 `--end` 时，返回用法错误。
pub fn date_range_args(
    start: Option<&str>,
    end: Option<&str>,
) -> AppResult<(Option<i64>, Option<i64>)> {
    let b = start.map(parse_date_local).transpose()?;
    let e = end.map(parse_next_date_local).transpose()?;
    if let (Some(b), Some(e)) = (b, e) {
        if b >= e {
            return Err(AppError::usage(format!(
                "--start {} is after --end {}",
                start.unwrap_or(""),
                end.unwrap_or("")
            )));
        }
    }
    Ok((b, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_validated() {
        assert!(parse_date_local("2026-09-24").is_ok());
        assert!(parse_date_local("2024-02-29").is_ok());
        for bad in [
            "2026-13-40",
            "2026-02-29",
            "2026-04-31",
            "2026-00-10",
            "1969-01-01",
            "abc",
            "2026-09",
        ] {
            let err = parse_date_local(bad).unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{bad}");
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意年月日写成的文字，日历上有的都接受（本地时区跳过的除外），没有的都拒绝；
        /// 接受的范围从第一天的零点到最后一天的下一天的零点，开始晚于结束时拒绝，相邻两天的范围首尾相接。
        #[test]
        fn any_date_is_accepted_when_the_calendar_has_it(
            y in 1960..2110_i32, m in 0..14_u32, d in 0..33_u32, later in 0..400_u64,
        ) {
            use crate::message::time::{local_midnight, local_midnight_after};
            use chrono::Datelike;
            let text = format!("{y:04}-{m:02}-{d:02}");
            let calendar = chrono::NaiveDate::from_ymd_opt(y, m, d).filter(|_| YEARS.contains(&y));
            let (Some(day), Some(begin)) = (calendar, local_midnight(y, m, d)) else {
                proptest::prop_assert!(parse_date_local(&text).is_err(), "{}", text);
                return Ok(());
            };
            proptest::prop_assert_eq!(parse_date_local(&text).ok(), Some(begin), "{}", text);
            let last = day + chrono::Days::new(later);
            if !YEARS.contains(&last.year()) {
                return Ok(());
            }
            let end = last.to_string();
            let (b, e) = date_range_args(Some(&text), Some(&end)).unwrap();
            proptest::prop_assert_eq!(b, Some(begin));
            proptest::prop_assert_eq!(e, local_midnight_after(last.year(), last.month(), last.day()));
            if let Some(next) = last.succ_opt().filter(|n| YEARS.contains(&n.year())) {
                let (next_begin, _) = date_range_args(Some(&next.to_string()), None).unwrap();
                proptest::prop_assert_eq!(next_begin, e);
            }
            proptest::prop_assert_eq!(date_range_args(Some(&end), Some(&text)).is_ok(), later == 0);
        }
    }

    /// 日期的每个报错都有中文（#1154）。
    #[test]
    fn the_errors_of_a_date_are_in_chinese() {
        for (bad, zh) in [
            ("2024-02-30", "'2024-02-30' 中的日期无效；2024-02 有 29 天"),
            ("2026-13-01", "'2026-13-01' 中的月份无效；请使用 01-12"),
            ("1969-01-01", "'1969-01-01' 中的年份无效；请使用 1970-2100"),
            ("abc", "日期 'abc' 无效；请使用 YYYY-MM-DD"),
            ("x-01-01", "'x-01-01' 中的年份无效"),
            ("2026-x-01", "'2026-x-01' 中的月份无效"),
            ("2026-01-x", "'2026-01-x' 中的日期无效"),
        ] {
            let err = date_range_args(Some(bad), None).unwrap_err();
            assert_eq!(
                crate::messages_zh::translate(&err.message).as_deref(),
                Some(zh),
                "{}",
                err.message
            );
        }
        assert_eq!(
            crate::messages_zh::translate("'2026-03-08' does not exist in the local time zone")
                .as_deref(),
            Some("本地时区中不存在 '2026-03-08'")
        );
    }

    #[test]
    fn range_ends_are_the_next_local_midnight() {
        let (b, e) = date_range_args(Some("2026-09-30"), Some("2026-09-30")).unwrap();
        let day = e.unwrap() - b.unwrap();
        assert!(
            (23 * 3600..=25 * 3600).contains(&day),
            "one local day: {day}"
        );
        assert_eq!(date_range_args(None, None).unwrap(), (None, None));
    }

    #[test]
    fn ranges_must_be_ordered() {
        assert!(date_range_args(Some("2026-09-01"), Some("2026-09-30")).is_ok());
        assert!(
            date_range_args(Some("2026-09-30"), Some("2026-09-30")).is_ok(),
            "the end day is inclusive"
        );
        assert!(date_range_args(Some("2026-09-30"), Some("2026-09-01")).is_err());
        assert!(date_range_args(None, Some("2026-09-01")).is_ok());
    }
}
