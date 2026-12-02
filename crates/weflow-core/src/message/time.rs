//! 时间：本地的零点和时间戳的格式。

use super::xml::rx;
use chrono::{Local, TimeZone};

/// 本机时区中某个日期 00:00 的 Unix 时间。零点不存在的日期（夏令时在 00:00 跳过）从当天第一个存在的时刻算起；
/// 日期无效时为 `None`。
pub fn local_midnight(year: i32, month: u32, day: u32) -> Option<i64> {
    let midnight = chrono::NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(0, 0, 0)?;
    (0..=3 * 60)
        .find_map(|minutes| {
            Local
                .from_local_datetime(&(midnight + chrono::Duration::minutes(minutes)))
                .earliest()
        })
        .map(|t| t.timestamp())
}

/// 本机时区中某个日期的下一天 00:00 的 Unix 时间，算法同 [`local_midnight`]。
pub fn local_midnight_after(year: i32, month: u32, day: u32) -> Option<i64> {
    let next = chrono::NaiveDate::from_ymd_opt(year, month, day)?.succ_opt()?;
    local_midnight(
        chrono::Datelike::year(&next),
        chrono::Datelike::month(&next),
        chrono::Datelike::day(&next),
    )
}

/// Unix 秒 `ts` 在本机时区的 `YYYY-MM-DD HH:MM:SS`，与桌面版相同；无法表示的时间为空字符串。
pub fn format_timestamp(ts: i64) -> String {
    match Local.timestamp_opt(ts, 0).single() {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => String::new(),
    }
}

/// Unix 秒 `ts` 的 ISO 8601 UTC 写法，带毫秒，如 `2026-09-30T07:04:05.000Z`；无法表示的时间为空字符串。
pub fn format_iso_timestamp(ts: i64) -> String {
    match chrono::DateTime::<chrono::Utc>::from_timestamp(ts, 0) {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        None => String::new(),
    }
}

/// 以秒、毫秒或更细的单位表示的时间换算成 Unix 秒：取整后反复除以 1000，直到不超过 10^10；不是正数时为 0。
pub fn normalize_timestamp_seconds(value: f64) -> i64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    let mut n = crate::num::saturating_i64(value.floor());
    while n > 10_000_000_000 {
        n /= 1000;
    }
    n
}

/// 本机时区的紧凑日期 `YYYYMMDD`、`YYYYMMDDhhmm` 或 `YYYYMMDDhhmmss` 的 Unix 秒；格式不对、年份不在 1990～2200
/// 之间或日期时间无效时为 0。
pub(super) fn parse_compact_datetime(raw: &str) -> i64 {
    let raw = raw.trim();
    if !rx(r"^\d{8}(?:\d{4}(?:\d{2})?)?$").is_match(raw) {
        return 0;
    }
    let num = |a: usize, b: usize| raw[a..b].parse::<u32>().unwrap_or(0);
    let year = num(0, 4).cast_signed();
    let month = num(4, 6);
    let day = num(6, 8);
    let hour = if raw.len() >= 12 { num(8, 10) } else { 0 };
    let minute = if raw.len() >= 12 { num(10, 12) } else { 0 };
    let second = if raw.len() >= 14 { num(12, 14) } else { 0 };
    if !(1990..=2200).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return 0;
    }
    match Local
        .with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()
    {
        Some(dt) => dt.timestamp().max(0),
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_midnights_round_trip_through_the_local_formatter() {
        for (y, m, d) in [(2026, 9, 24), (2024, 2, 29), (2026, 12, 31), (2026, 1, 1)] {
            let start = local_midnight(y, m, d).unwrap();
            assert_eq!(
                format_timestamp(start),
                format!("{y}-{m:02}-{d:02} 00:00:00")
            );
            let next = local_midnight_after(y, m, d).unwrap();
            assert!(
                (23 * 3600..=25 * 3600).contains(&(next - start)),
                "a day is 23 to 25 hours long: {}",
                next - start
            );
            assert!(format_timestamp(next).ends_with("00:00:00"));
        }
        assert!(local_midnight(2026, 2, 30).is_none());
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意时刻都在它的本地日期的零点和下一天的零点之间，两个零点显示的日期就是这两天；
        /// 所以一天一天的范围首尾相接，每个时刻恰好属于一天。
        #[test]
        fn any_moment_is_in_its_local_day(ts in 0..7_000_000_000_i64) {
            use chrono::Datelike;
            let day = Local.timestamp_opt(ts, 0).unwrap().date_naive();
            let start = local_midnight(day.year(), day.month(), day.day()).unwrap();
            let next = local_midnight_after(day.year(), day.month(), day.day()).unwrap();
            proptest::prop_assert!(start <= ts && ts < next, "{} <= {} < {}", start, ts, next);
            // 零点是这一天的第一秒：前一秒属于前一天
            for (first, day) in [(start, day), (next, day.succ_opt().unwrap())] {
                proptest::prop_assert_eq!(&format_timestamp(first)[..10], day.to_string());
                proptest::prop_assert_eq!(&format_timestamp(first - 1)[..10], day.pred_opt().unwrap().to_string());
            }
        }

        /// 任意时刻写成的紧凑日期读回的就是它；本地时钟拨回时两次经过的时刻说不清是哪一次，读作 0。
        #[test]
        fn any_compact_date_reads_back(ts in 631_152_000..7_000_000_000_i64, parts in 0..3_usize) {
            let digits: String = format_timestamp(ts).chars().filter(char::is_ascii_digit).collect();
            let digits = &digits[..[8, 12, 14][parts]];
            let whole = chrono::NaiveDateTime::parse_from_str(&format!("{digits:0<14}"), "%Y%m%d%H%M%S").unwrap();
            let want = Local
                .from_local_datetime(&whole)
                .single()
                .map_or(0, |t| t.timestamp());
            proptest::prop_assert_eq!(parse_compact_datetime(digits), want);
            if parts == 2 && want != 0 {
                proptest::prop_assert_eq!(want, ts);
            }
        }

        /// 任意秒数以秒、毫秒、微秒或纳秒表示，换算出的都是这一秒；换算过的再换算不变。
        #[test]
        fn any_unit_gives_the_same_second(ts in 10_000_001..9_000_000_000_i64, rest in 0.1..0.9_f64, unit in 0..4) {
            let value = (crate::num::i64_f64(ts) + rest) * 1000_f64.powi(unit);
            proptest::prop_assert_eq!(normalize_timestamp_seconds(value), ts);
            proptest::prop_assert_eq!(normalize_timestamp_seconds(crate::num::i64_f64(ts)), ts);
            proptest::prop_assert_eq!(normalize_timestamp_seconds(-value), 0);
        }

        /// 任意 Unix 秒的 ISO 写法读回的是同一秒。
        #[test]
        fn any_iso_time_reads_back(ts in -62_000_000_000..250_000_000_000_i64) {
            let iso = format_iso_timestamp(ts);
            let read = chrono::DateTime::parse_from_rfc3339(&iso).unwrap();
            proptest::prop_assert_eq!(read.timestamp(), ts, "{}", iso);
        }
    }
}
