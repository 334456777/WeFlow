//! 年度报告（[`annual`]）和双人报告（[`dual`]）：两者共用的连接、读取和日期的辅助函数，以及可以生成报告的年份。

use std::collections::HashSet;
use std::ops::ControlFlow;

use chrono::{Datelike, Local, NaiveDate, NaiveTime, TimeZone};
use serde_json::Value;

use super::session_kind::is_private_session;
use super::*;
use crate::num::saturating_i32;
use weflow_native::msg::Order;
use weflow_native::msg_row::{Columns, MsgRow};
use weflow_native::wcdb::Wcdb;

mod annual;
mod dual;

/// 从数据库层的回答中取出 `key`，读成契约类型：没有或为 null 时为 `None`；
/// 类型不认识的字段在这里就报错，而不是让这部分回答无人察觉。
fn from_native<T: serde::de::DeserializeOwned>(
    answer: &mut Value,
    key: &str,
) -> AppResult<Option<T>> {
    match answer.get_mut(key).map(Value::take) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v)
            .map(Some)
            .map_err(|e| AppError::runtime(format!("the native {key}: {e}"))),
    }
}

fn num(v: &Value) -> i64 {
    v.as_i64()
        .or_else(|| v.as_f64().map(crate::num::saturating_i64))
        .or_else(|| v.as_str().and_then(crate::api::js_parse_int))
        .unwrap_or(0)
}

fn fnum(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .unwrap_or(0.0)
}

fn local_ts(year: i32, month: u32, day: u32, h: u32, m: u32, s: u32) -> i64 {
    NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|d| d.and_hms_opt(h, m, s))
        .and_then(|n| Local.from_local_datetime(&n).earliest())
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

/// 命令接受的报告年份：`0` 表示所有年份，否则必须是 [`crate::dates::YEARS`] 中的一年。
///
/// 1970 年以前的 Unix 时间是负数，读取层把它当作不限：这样的年份会把所有年份都报告出来。
fn checked_year(year: i32) -> AppResult<i32> {
    if year == 0 || crate::dates::YEARS.contains(&year) {
        Ok(year)
    } else {
        Err(AppError::usage(format!(
            "invalid year {year}; use 0 for all years, or 1970-2100"
        )))
    }
}

/// 本机时区中一年的第一秒和最后一秒；`0`（所有年份）时为 `(0, 0)`，即不限。
fn year_range(year: i32) -> (i64, i64) {
    year_range_in(&Local, year)
}

/// 时区 `tz` 中的 [`year_range`]，`year` 是 [`checked_year`] 检查过的年份。
///
/// 开始时间至少为 1：在 UTC 以东的时区，1970 年的开始是负的 Unix 时间，同样会被当作不限。
fn year_range_in<Tz: TimeZone>(tz: &Tz, year: i32) -> (i64, i64) {
    if year == 0 {
        return (0, 0);
    }
    let at = |month, day, hour, minute, second| {
        tz.with_ymd_and_hms(year, month, day, hour, minute, second)
            .earliest()
            .map_or(0, |t| t.timestamp())
    };
    (at(1, 1, 0, 0, 0).max(1), at(12, 31, 23, 59, 59))
}

fn ymd(d: chrono::DateTime<Local>) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

fn parse_local_day(s: &str) -> Option<chrono::DateTime<Local>> {
    let d = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Local
        .from_local_datetime(&d.and_hms_opt(0, 0, 0)?)
        .earliest()
}

/// `dt` 的本地日期的序号：相邻两天差 1，不随时区偏移和夏令时变化。
fn day_index<Tz: TimeZone>(dt: chrono::DateTime<Tz>) -> i64 {
    i64::from(dt.date_naive().num_days_from_ce())
}

/// 一个会话中最长的连续聊天天数：按发送时间从早到晚依次看每条消息（[`DayStreak::see`]）。
#[derive(Default)]
struct DayStreak {
    /// 上一条消息所在的天（[`day_index`]）。
    last_day: Option<i64>,
    /// 到上一条消息为止连续的天数，以及其中第一天的本地午夜。
    current: i64,
    current_start: Option<chrono::DateTime<Local>>,
    /// 最长的连续天数，以及其中第一天和最后一天的本地午夜。
    longest: i64,
    longest_start: Option<chrono::DateTime<Local>>,
    longest_end: Option<chrono::DateTime<Local>>,
}

impl DayStreak {
    /// 看一条在 `dt` 发送的消息。
    fn see(&mut self, dt: chrono::DateTime<Local>) {
        let idx = day_index(dt);
        if self.last_day == Some(idx) {
            return;
        }
        let day = Local
            .from_local_datetime(&dt.date_naive().and_time(NaiveTime::MIN))
            .earliest()
            .unwrap_or(dt);
        if self.last_day.is_some_and(|l| idx - l == 1) {
            self.current += 1;
        } else {
            self.current = 1;
            self.current_start = Some(day);
        }
        if self.current > self.longest {
            self.longest = self.current;
            self.longest_start = self.current_start;
            self.longest_end = Some(day);
        }
        self.last_day = Some(idx);
    }
}

impl ServiceHub {
    fn report_connect(&self) -> AppResult<(Wcdb, String, String)> {
        let profile = self.profile()?;
        let raw = profile
            .wxid
            .clone()
            .filter(|w| !w.is_empty())
            .ok_or_else(|| AppError::config("wxid is not configured"))?;
        let wcdb = self.open_wcdb()?;
        let cleaned = clean_account_dir_name(&raw);
        Ok((wcdb, cleaned, raw))
    }

    fn report_private_sessions(&self, wcdb: &Wcdb, cleaned: &str) -> Vec<String> {
        let rows = wcdb
            .sessions()
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        rows.iter()
            .map(|r| {
                r.get("username")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            })
            .filter(|u| is_private_session(u, cleaned))
            .collect()
    }

    fn add_years_from_range(years: &mut HashSet<i32>, first: i64, last: i64) {
        let current = Local::now().year();
        let min_ts = if first > 0 { first } else { last };
        let max_ts = if last > 0 { last } else { first };
        if min_ts <= 0 || max_ts <= 0 {
            return;
        }
        let year_of = |ts: i64| {
            Local
                .timestamp_opt(ts, 0)
                .single()
                .map(|d| d.year())
                .unwrap_or(0)
        };
        for y in year_of(min_ts)..=year_of(max_ts) {
            if (2010..=current).contains(&y) {
                years.insert(y);
            }
        }
    }

    fn normalize_years(years: impl IntoIterator<Item = i64>) -> Vec<i64> {
        let mut v: Vec<i64> = years
            .into_iter()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        v.sort_by(|a, b| b.cmp(a));
        v
    }

    /// 可以生成年度报告的年份：先用数据库层的查询，再看各表的时间范围，最后看最早和最晚的消息。
    ///
    /// # Errors
    ///
    /// 账号没有配置好（档案、wxid、数据目录或密钥）时返回配置错误，数据库打不开时返回数据库层的错误，
    /// 没有私聊会话时返回运行时错误。
    pub fn report_available_years(&self) -> AppResult<crate::contract::ReportYears> {
        let (wcdb, cleaned, _) = self.report_connect()?;
        let sessions = self.report_private_sessions(&wcdb, &cleaned);
        if sessions.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        if let Ok(Value::Array(native)) = wcdb.available_years(&sessions) {
            if !native.is_empty() {
                return Ok(crate::contract::ReportYears {
                    years: Self::normalize_years(native.iter().map(num)),
                    strategy: "native".into(),
                });
            }
        }
        // 按表扫描
        let mut years: HashSet<i32> = HashSet::new();
        for sid in &sessions {
            let Ok(Value::Array(tables)) = wcdb.message_table_stats(sid) else {
                continue;
            };
            for t in tables {
                let text = |key: &str| {
                    t.get(key)
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string()
                };
                let (name, db) = (text("table_name"), text("db_path"));
                if name.is_empty() || db.is_empty() {
                    continue;
                }
                let Ok(range) = wcdb.message_table_time_range(&db, &name) else {
                    continue;
                };
                let ts = |key: &str| {
                    let n = range.get(key).map_or(0.0, fnum);
                    if n <= 0.0 || !n.is_finite() {
                        0
                    } else if n > 1e12 {
                        crate::num::saturating_i64((n / 1000.0).floor())
                    } else {
                        crate::num::saturating_i64(n.floor())
                    }
                };
                Self::add_years_from_range(&mut years, ts("first_ts"), ts("last_ts"));
            }
        }
        let mut strategy = "table-scan";
        if years.is_empty() {
            strategy = "edge-scan";
            for sid in &sessions {
                let edge = |order: Order| -> i64 {
                    let Ok(cursor) = wcdb.open_message_cursor(sid, 1, order, 0, 0, Columns::Lite)
                    else {
                        return 0;
                    };
                    let r = wcdb.fetch_message_batch(cursor);
                    let _ = wcdb.close_message_cursor(cursor);
                    r.ok()
                        .and_then(|(rows, _)| rows.first().and_then(|r| r.create_time))
                        .unwrap_or(0)
                };
                Self::add_years_from_range(
                    &mut years,
                    edge(Order::OldestFirst),
                    edge(Order::NewestFirst),
                );
            }
        }
        Ok(crate::contract::ReportYears {
            years: Self::normalize_years(years.into_iter().map(i64::from)),
            strategy: strategy.into(),
        })
    }

    fn aggregate_for_reports(
        &self,
        wcdb: &Wcdb,
        ids: &[String],
        begin: i64,
        end: i64,
    ) -> anyhow::Result<Value> {
        let (b, e) = normalize_range(begin, end);
        wcdb.aggregate_stats(ids, b, e)
    }
}

/// 按发送时间从早到晚读会话 `sid` 在 `span`（起止秒数，`0` 为不限）之内的消息，每次从游标取 `batch` 条，
/// 把取到的每一批交给 `see`；`see` 返回 [`ControlFlow::Break`] 时不再往下取。
///
/// 打不开游标时返回 `None`；取某一批失败时停在那里。
fn read_batches(
    wcdb: &Wcdb,
    sid: &str,
    batch: i32,
    (start, end): (i64, i64),
    mut see: impl FnMut(Vec<MsgRow>) -> ControlFlow<()>,
) -> Option<()> {
    let cursor = wcdb
        .open_message_cursor(
            sid,
            batch,
            Order::OldestFirst,
            saturating_i32(start.max(0)),
            saturating_i32(end.max(0)),
            Columns::Lite,
        )
        .ok()?;
    loop {
        let Ok((rows, more)) = wcdb.fetch_message_batch(cursor) else {
            break;
        };
        if see(rows).is_break() || !more {
            break;
        }
    }
    let _ = wcdb.close_message_cursor(cursor);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};
    use serde_json::json;

    #[test]
    fn a_report_year_is_all_years_or_one_from_1970_to_2100() {
        for year in [0, 1970, 1971, 2026, 2100] {
            assert_eq!(checked_year(year).unwrap(), year);
        }
        for year in [1, 1800, 1969, -1, -5, 2101, i32::MIN, i32::MAX] {
            let err = checked_year(year).unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{year}");
            assert_eq!(err.exit_code, 2, "{year}");
            assert!(err.message.contains(&year.to_string()), "{}", err.message);
        }
    }

    #[test]
    fn a_year_range_is_a_limit_in_every_time_zone() {
        for hours in -12..=14 {
            let tz = FixedOffset::east_opt(hours * 3600).unwrap();
            for year in crate::dates::YEARS {
                let (start, end) = year_range_in(&tz, year);
                assert!(
                    0 < start && start < end,
                    "{year} at UTC{hours:+}: {start}..{end}"
                );
            }
        }
    }

    #[test]
    fn a_year_range_runs_from_the_first_to_the_last_second_of_the_year() {
        let utc = year_range_in(&Utc, 2023);
        assert_eq!(utc, (1_672_531_200, 1_704_067_199));
        let tokyo = FixedOffset::east_opt(9 * 3600).unwrap();
        assert_eq!(
            year_range_in(&tokyo, 2023),
            (1_672_531_200 - 32_400, 1_704_067_199 - 32_400)
        );
        let new_york = FixedOffset::west_opt(5 * 3600).unwrap();
        assert_eq!(
            year_range_in(&new_york, 2023),
            (1_672_531_200 + 18_000, 1_704_067_199 + 18_000)
        );
        // 1970 年的开始在 UTC 是纪元本身，在 UTC 以东早于纪元：两者都会被当作不限，所以固定为 1
        assert_eq!(year_range_in(&Utc, 1970), (1, 31_535_999));
        assert_eq!(year_range_in(&tokyo, 1970), (1, 31_535_999 - 32_400));
        assert_eq!(
            year_range_in(&new_york, 1970),
            (18_000, 31_535_999 + 18_000)
        );
        assert_eq!(year_range_in(&Utc, 0), (0, 0), "all years have no limit");
    }

    /// 本地时间 `y-m-d h:mm`。
    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> chrono::DateTime<Local> {
        Local
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .earliest()
            .unwrap()
    }

    /// 连续聊天的天数按本地的日子数：同一天的几条消息算一天，隔了一天就重新开始，最长的一段记下第一天和最后一天。
    #[test]
    fn a_streak_counts_local_days_in_a_row() {
        let mut streak = DayStreak::default();
        for t in [
            at(2023, 3, 1, 23, 50),
            at(2023, 3, 2, 0, 10),
            at(2023, 3, 2, 12, 0),
            at(2023, 3, 3, 8, 0),
            at(2023, 3, 6, 9, 0),
            at(2023, 3, 7, 9, 0),
        ] {
            streak.see(t);
        }
        assert_eq!(streak.longest, 3);
        assert_eq!(streak.longest_start.map(ymd).as_deref(), Some("2023-03-01"));
        assert_eq!(streak.longest_end.map(ymd).as_deref(), Some("2023-03-03"));
        assert_eq!(
            day_index(at(2023, 3, 2, 0, 10)),
            day_index(at(2023, 3, 2, 23, 59))
        );
        assert_eq!(
            day_index(at(2023, 3, 3, 0, 0)) - day_index(at(2023, 3, 2, 23, 59)),
            1
        );
    }

    /// 日子的序号只看本地日期：同一天的序号相同，相邻两天的差 1。
    /// 两个时刻的时区偏移不同时也一样，如伦敦切换夏令时的那天，偏移从 +0 变成 +1。
    #[test]
    fn day_indices_follow_local_dates_whatever_the_offsets() {
        let local = |hours: i32, d: u32, h: u32, min: u32| {
            FixedOffset::east_opt(hours * 3600)
                .unwrap()
                .with_ymd_and_hms(2023, 3, d, h, min, 0)
                .unwrap()
        };
        for before in -12..=14 {
            let late = day_index(local(before, 26, 23, 59));
            for after in -12..=14 {
                let offsets = format!("UTC{before:+} then UTC{after:+}");
                assert_eq!(day_index(local(after, 26, 0, 0)), late, "{offsets}");
                assert_eq!(day_index(local(after, 27, 0, 0)) - late, 1, "{offsets}");
            }
        }
    }

    /// 从表的时间范围得出的年份只取 2010 年到今年之间的；只知道一端时按那一端算。
    #[test]
    fn years_from_a_time_range_are_those_between_2010_and_now() {
        let years = |first: i64, last: i64| {
            let mut set = HashSet::new();
            ServiceHub::add_years_from_range(&mut set, first, last);
            let mut v: Vec<i32> = set.into_iter().collect();
            v.sort_unstable();
            v
        };
        let ts = |y: i32| at(y, 6, 1, 12, 0).timestamp();
        assert_eq!(years(ts(2020), ts(2022)), [2020, 2021, 2022]);
        assert_eq!(years(ts(2005), ts(2011)), [2010, 2011]);
        assert_eq!(years(0, ts(2019)), [2019]);
        assert_eq!(years(ts(2019), 0), [2019]);
        assert_eq!(years(0, 0), Vec::<i32>::new());
        let current = Local::now().year();
        assert_eq!(years(ts(current), ts(current) + 400 * 86_400), [current]);
    }

    /// 读取层回答中的数可以是数字或数字的文字；本地时间的时刻不存在时为 0。
    #[test]
    fn numbers_and_local_times_of_the_native_answers() {
        assert!((fnum(&json!(1.5)) - 1.5).abs() < f64::EPSILON);
        assert!((fnum(&json!(" 2.25 ")) - 2.25).abs() < f64::EPSILON);
        assert!(fnum(&json!("x")).abs() < f64::EPSILON);
        assert!(fnum(&Value::Null).abs() < f64::EPSILON);
        assert_eq!(
            local_ts(2023, 3, 1, 8, 0, 0),
            at(2023, 3, 1, 8, 0).timestamp()
        );
        assert_eq!(local_ts(2023, 2, 30, 0, 0, 0), 0);
        assert_eq!(local_ts(2023, 1, 1, 24, 0, 0), 0);
    }
}
