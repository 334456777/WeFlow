//! `build.rs` 写进 `weflow --version` 的构建时间。在这里自己算，不调用外部的 `date`：
//! Windows 上只有 Git Bash 里才有它。
//!
//! `build.rs` 和 `tests/build_script.rs` 都用 `#[path]` 引入这个文件，因为 `cargo test` 不测试构建脚本。

use std::time::{SystemTime, UNIX_EPOCH};

/// `time` 的 UTC 时间，写成 `YYYY-MM-DD HH:MMZ`；1970 年以前的时间为 `None`。
pub fn utc_stamp(time: SystemTime) -> Option<String> {
    let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
    let minutes_of_day = secs % 86_400 / 60;
    let (year, month, day) = civil_from_days(secs / 86_400);
    Some(format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}Z",
        minutes_of_day / 60,
        minutes_of_day % 60
    ))
}

/// 从 1970-01-01 往后 `days` 天那一天的公历 `(year, month, day)`（Howard Hinnant 的 `civil_from_days`）：
/// 从 0000-03-01 起以 400 年（146097 天）为一个周期计数，这样闰日是一年中的最后一天。
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}
