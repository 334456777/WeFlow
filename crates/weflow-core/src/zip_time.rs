//! zip 条目的时间：按 zip 的惯例写成本地日期和时间（#1215）。
//!
//! zip 条目的时间是 MS-DOS 日期和时间，没有时区：解压工具和文件管理器把它当作电脑的本地时间。
//! zip crate 默认写当前的 UTC 时间，用它的默认值时，解压出的每个文件都会差几个小时。

use std::time::SystemTime;

use chrono::{Datelike as _, Timelike as _};

/// 把 `time` 写成 zip 条目的最后修改时间，即它的本地日期和时间。
/// 超出 zip 能表示的 1980 到 2107 年时，为 zip 的默认值（1980-01-01 00:00）。
pub(crate) fn local_zip_time(time: SystemTime) -> zip::DateTime {
    let local: chrono::DateTime<chrono::Local> = time.into();
    let part = |value: u32| u8::try_from(value).unwrap_or(u8::MAX);
    u16::try_from(local.year())
        .ok()
        .and_then(|year| {
            zip::DateTime::from_date_and_time(
                year,
                part(local.month()),
                part(local.day()),
                part(local.hour()),
                part(local.minute()),
                part(local.second()),
            )
            .ok()
        })
        .unwrap_or_default()
}

/// `path` 处文件的最后修改时间，按 [`local_zip_time`] 写；读不到时用现在的时间。
pub(crate) fn file_zip_time(path: &std::path::Path) -> zip::DateTime {
    local_zip_time(
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .unwrap_or_else(|_| SystemTime::now()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    /// 一个时刻的 zip 时间就是它的本地日期和时间，不论运行测试的电脑在哪个时区。
    #[test]
    fn a_zip_time_is_the_local_time() {
        for secs in [1_700_000_000_u64, 1_000_000_000, 4_102_444_800] {
            let time = UNIX_EPOCH + Duration::from_secs(secs);
            let local: chrono::DateTime<chrono::Local> = time.into();
            let zip = local_zip_time(time);
            assert_eq!(
                (zip.year(), zip.month(), zip.day(), zip.hour(), zip.minute()),
                (
                    u16::try_from(local.year()).unwrap(),
                    u8::try_from(local.month()).unwrap(),
                    u8::try_from(local.day()).unwrap(),
                    u8::try_from(local.hour()).unwrap(),
                    u8::try_from(local.minute()).unwrap(),
                ),
                "{secs}"
            );
        }
        // 1980 年之前的时间 zip 表示不了：用 zip 自己的默认值
        assert_eq!(local_zip_time(UNIX_EPOCH), zip::DateTime::default());
    }
}
