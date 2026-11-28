//! 按读者的说法写出本地时区的时间：今天的写 `11:16`，昨天的写 `昨天` / `yesterday`，
//! 今年的写 `11-20`，更早的写 `2025-10-07`。

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};

use super::layout::Style;

/// 从 Unix 纪元起 `seconds` 秒的本地时间；0 和负数表示没有时间，为 `None`。
pub(crate) fn local(seconds: i64) -> Option<DateTime<Local>> {
    (seconds > 0)
        .then(|| Local.timestamp_opt(seconds, 0).single())
        .flatten()
}

/// `day` 是今天或昨天时，写成文字。
fn day_word(day: NaiveDate, style: &Style) -> Option<&'static str> {
    let today = style.now.date_naive();
    if day == today {
        Some(style.tr("today", "今天"))
    } else if today.pred_opt() == Some(day) {
        Some(style.tr("yesterday", "昨天"))
    } else {
        None
    }
}

/// 列表用的短时间：今天的写钟点，昨天的写 `昨天`，今年的写月和日，更早的写日期。
pub(crate) fn short(seconds: i64, style: &Style) -> String {
    let Some(time) = local(seconds) else {
        return String::new();
    };
    let day = time.date_naive();
    if day == style.now.date_naive() {
        time.format("%H:%M").to_string()
    } else if let Some(word) = day_word(day, style) {
        word.to_string()
    } else if day.year() == style.now.year() {
        time.format("%m-%d").to_string()
    } else {
        time.format("%Y-%m-%d").to_string()
    }
}

/// 带钟点的时间：今天的写 `11:16`，昨天的写 `昨天 23:40`，今年的写 `11-20 09:05`，更早的写 `2025-09-01 08:30`。
pub(crate) fn stamp(seconds: i64, style: &Style) -> String {
    let Some(time) = local(seconds) else {
        return String::new();
    };
    let day = time.date_naive();
    let clock = time.format("%H:%M");
    if day == style.now.date_naive() {
        clock.to_string()
    } else if let Some(word) = day_word(day, style) {
        format!("{word} {clock}")
    } else if day.year() == style.now.year() {
        time.format("%m-%d %H:%M").to_string()
    } else {
        time.format("%Y-%m-%d %H:%M").to_string()
    }
}

/// `seconds` 的钟点：`11:16`。
pub(crate) fn clock(seconds: i64) -> String {
    local(seconds).map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

/// `seconds` 的日期和钟点：`2025-10-07 22:49`。
pub(crate) fn full(seconds: i64) -> String {
    local(seconds).map_or_else(String::new, |t| t.format("%Y-%m-%d %H:%M").to_string())
}

/// `seconds` 的日期：`2025-10-07`。
pub(crate) fn date(seconds: i64) -> String {
    local(seconds).map_or_else(String::new, |t| t.format("%Y-%m-%d").to_string())
}

/// 一天的消息上方的标题：`2026-11-23 周一`，今天和昨天再加上 `今天` 或 `昨天`。
pub(crate) fn day_heading(day: NaiveDate, style: &Style) -> String {
    let weekday = match style.lang {
        weflow_core::locale::Lang::Zh => ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
            [day.weekday().num_days_from_monday() as usize],
        weflow_core::locale::Lang::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            [day.weekday().num_days_from_monday() as usize],
    };
    let word = day_word(day, style).map_or_else(String::new, |w| format!(" {w}"));
    format!("{} {weekday}{word}", day.format("%Y-%m-%d"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::layout::tests::style;
    use weflow_core::locale::Lang;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn a_short_time_says_the_day_as_a_reader_would() {
        let zh = style(Lang::Zh, 80);
        assert_eq!(short(at(2026, 11, 23, 11, 16), &zh), "11:16");
        assert_eq!(short(at(2026, 11, 22, 23, 40), &zh), "昨天");
        assert_eq!(short(at(2026, 11, 20, 9, 5), &zh), "11-20");
        assert_eq!(short(at(2025, 10, 7, 22, 49), &zh), "2025-10-07");
        assert_eq!(short(0, &zh), "");
        let en = style(Lang::En, 80);
        assert_eq!(short(at(2026, 11, 22, 23, 40), &en), "yesterday");
        assert_eq!(stamp(at(2026, 11, 22, 23, 40), &zh), "昨天 23:40");
        assert_eq!(stamp(at(2026, 11, 20, 9, 5), &zh), "11-20 09:05");
        assert_eq!(full(at(2025, 10, 7, 22, 49)), "2025-10-07 22:49");
    }

    #[test]
    fn a_day_heading_names_its_weekday() {
        let zh = style(Lang::Zh, 80);
        let day = |d| NaiveDate::from_ymd_opt(2026, 11, d).unwrap();
        assert_eq!(day_heading(day(23), &zh), "2026-11-23 周一 今天");
        assert_eq!(day_heading(day(22), &zh), "2026-11-22 周日 昨天");
        assert_eq!(day_heading(day(20), &style(Lang::En, 80)), "2026-11-20 Fri");
    }
}
