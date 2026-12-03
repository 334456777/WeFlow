//! 年度报告的扩展统计：热力图、深夜的消息、聊天由谁发起、回复的快慢、高峰日各会话的消息、常用语和最长的连续聊天。
//!
//! 数据库层的查询（`annual_report_extras`）和逐条读取消息的后备方式（[`scan_extras`]）定义相同，
//! 都得出 [`AnnualExtras`]。

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::ControlFlow;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use indexmap::IndexMap;
use weflow_native::msg_row::MsgRow;
use weflow_native::quote::{reply_text, QUOTE};
use weflow_native::report::{AnnualExtras, Phrase, Replies, SessionExtras, SessionStreak, Streak};
use weflow_native::wcdb::Wcdb;

use super::Owner;
use crate::config::names_account;
use crate::error::AppResult;
use crate::num::{count_f64, saturating_i64};
use crate::services::reports::{parse_local_day, read_batches, ymd, DayStreak};
use crate::services::{normalize_range, normalize_timestamp};

/// 与上一条消息相隔超过这么多秒时开始新的一轮聊天。
const CONVERSATION_GAP: i64 = 3600;
/// 比这更慢（秒）的不算回复。
const MAX_REPLY_SECONDS: i64 = 86_400;
/// 常用语最多取这么多条。
const PHRASES: usize = 32;
/// 后备方式每次从游标取的消息条数。
const SCAN_BATCH: i32 = 1000;
/// 只求最长的连续聊天时每次从游标取的消息条数。
const STREAK_BATCH: i32 = 2000;

/// 回复的快慢的汇总。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Speed<'a> {
    /// 所有回复的平均秒数。
    pub(super) average: i64,
    /// 平均回复最快的会话，以及它的平均秒数。
    pub(super) fastest: &'a str,
    pub(super) fastest_time: i64,
}

/// 回复的快慢：按回复次数加权平均各会话的平均秒数；没有可算的回复时为 `None`。平均最快的会话有几个时取先出现的。
pub(super) fn reply_speed(extras: &AnnualExtras) -> Option<Speed<'_>> {
    let (mut sum, mut count) = (0.0f64, 0.0f64);
    let (mut fastest, mut fastest_time) = ("", f64::INFINITY);
    for session in &extras.sessions {
        let Some(replies) = session.replies else {
            continue;
        };
        let (n, average) = (count_f64(replies.count), replies.average());
        sum += average * n;
        count += n;
        if average < fastest_time {
            fastest_time = average;
            fastest = &session.username;
        }
    }
    (count > 0.0).then(|| Speed {
        average: saturating_i64((sum / count).round()),
        fastest,
        fastest_time: saturating_i64(fastest_time.round()),
    })
}

/// 各会话中最长的连续聊天（[`consider`](Self::consider)）。
#[derive(Default)]
struct LongestStreak {
    /// 比这更长的才算。
    days: i64,
    streak: Option<SessionStreak>,
}

impl LongestStreak {
    /// 会话 `username` 中最长的连续聊天比现在的长时换成它；天数相同时保留先看到的会话。
    fn consider(&mut self, username: &str, days: &DayStreak) {
        if days.longest <= self.days {
            return;
        }
        self.days = days.longest;
        self.streak = days
            .longest_start
            .zip(days.longest_end)
            .map(|(start, end)| SessionStreak {
                username: username.to_string(),
                streak: Streak {
                    days: days.longest,
                    start: ymd(start),
                    end: ymd(end),
                },
            });
    }
}

/// 第一天和最后一天是否都是本地的日子。
fn is_dated(streak: &Streak) -> bool {
    [&streak.start, &streak.end]
        .into_iter()
        .all(|day| parse_local_day(day).is_some())
}

/// 本地的一天 `day`（`YYYY-MM-DD`）的第一秒和最后一秒；`day` 为空或不是日期时为 `(0, 0)`。
fn day_span(day: &str) -> (i64, i64) {
    parse_local_day(day).map_or((0, 0), |d| (d.timestamp(), d.timestamp() + 24 * 3600 - 1))
}

/// `sessions` 在 `span`（起止秒数）之内的扩展统计，`peak_day` 是高峰日（没有时为空）。
///
/// 先用数据库层的查询；它失败时逐条读取各会话的消息（[`scan_extras`]），每读完第 n 个会话调用一次 `done(n)`。
/// 数据库层没有给出最长的连续聊天，或者它的第一天或最后一天不是本地的日子时，再逐条读取一遍各会话，
/// 找比它更长的；没有更长的就没有最长的连续聊天。
///
/// # Errors
/// 逐条读取时某个会话读不出来，返回数据库层的错误。
pub(super) fn annual_extras(
    wcdb: &Wcdb,
    sessions: &[String],
    span: (i64, i64),
    peak_day: &str,
    owner: &Owner,
    done: impl FnMut(usize),
) -> AppResult<AnnualExtras> {
    let (begin, end) = normalize_range(span.0, span.1);
    let (peak_begin, peak_end) = day_span(peak_day);
    let extras = wcdb.annual_report_extras(
        sessions,
        begin,
        end,
        normalize_timestamp(peak_begin),
        normalize_timestamp(peak_end),
    );
    let Ok(mut extras) = extras else {
        return scan_extras(wcdb, sessions, span, peak_day, owner, done);
    };
    let dated = |s: &SessionStreak| is_dated(&s.streak);
    if !extras.streak.as_ref().is_some_and(dated) {
        let mut longest = LongestStreak {
            days: extras.streak.map_or(0, |s| s.streak.days),
            streak: None,
        };
        for sid in sessions {
            let days = read_session(wcdb, sid, STREAK_BATCH, span, |_, _, _| {})?;
            longest.consider(sid, &days);
        }
        extras.streak = longest.streak;
    }
    Ok(extras)
}

/// 按发送时间从早到晚读会话 `sid` 在 `span` 之内的消息（[`read_batches`]），每次从游标取 `batch` 条。
/// 发送时间为正的每条消息连同发送时间和本地时间（本地没有这个时刻时为 `None`）交给 `see`，
/// 同时求出其中最长的连续聊天。
///
/// # Errors
/// 读不出来时返回数据库层的错误。
fn read_session(
    wcdb: &Wcdb,
    sid: &str,
    batch: i32,
    span: (i64, i64),
    mut see: impl FnMut(&MsgRow, i64, Option<DateTime<Local>>),
) -> AppResult<DayStreak> {
    let mut streak = DayStreak::default();
    read_batches(wcdb, sid, batch, span, |rows| {
        for row in &rows {
            let time = row.create_time.unwrap_or(0);
            if time <= 0 {
                continue;
            }
            let at = Local.timestamp_opt(time, 0).single();
            see(row, time, at);
            if let Some(at) = at {
                streak.see(at);
            }
        }
        ControlFlow::Continue(())
    })?;
    Ok(streak)
}

/// 逐条读取各会话的消息求扩展统计：数据库层的查询失败时的后备方式。每读完第 n 个会话调用一次 `done(n)`。
///
/// # Errors
/// 某个会话读不出来时返回数据库层的错误。
fn scan_extras(
    wcdb: &Wcdb,
    sessions: &[String],
    span: (i64, i64),
    peak_day: &str,
    owner: &Owner,
    mut done: impl FnMut(usize),
) -> AppResult<AnnualExtras> {
    let mut scan = ExtrasScan::new(owner, peak_day);
    let mut longest = LongestStreak::default();
    for (i, sid) in sessions.iter().enumerate() {
        let days = read_session(wcdb, sid, SCAN_BATCH, span, |row, time, at| {
            scan.see(sid, row, time, at);
        })?;
        longest.consider(sid, &days);
        done(i + 1);
    }
    Ok(scan.finish(longest.streak))
}

/// [`scan_extras`] 读到目前为止的统计。
struct ExtrasScan<'a> {
    owner: &'a Owner,
    /// 高峰日（`YYYY-MM-DD`），没有时为空。
    peak_day: &'a str,
    heatmap: [[i64; 24]; 7],
    /// 每个会话的统计，按读到的顺序；其中的回复不论多少次都数。
    sessions: IndexMap<String, SessionExtras>,
    /// 每句常用语的次数，以及各句第一次出现的先后。
    phrase_count: HashMap<String, i64>,
    phrase_order: Vec<String>,
    /// 每个会话上一条消息的发送时间，以及它是不是账号所有者发的。
    last_message: HashMap<String, (i64, bool)>,
}

impl<'a> ExtrasScan<'a> {
    fn new(owner: &'a Owner, peak_day: &'a str) -> Self {
        Self {
            owner,
            peak_day,
            heatmap: [[0; 24]; 7],
            sessions: IndexMap::new(),
            phrase_count: HashMap::new(),
            phrase_order: Vec::new(),
            last_message: HashMap::new(),
        }
    }

    /// 会话 `sid` 的统计。
    fn session(&mut self, sid: &str) -> &mut SessionExtras {
        self.sessions
            .entry(sid.to_string())
            .or_insert_with(|| SessionExtras {
                username: sid.to_string(),
                ..SessionExtras::default()
            })
    }

    /// 看会话 `sid` 中在 `time`（本地时间 `at`）发送的消息 `row`。
    fn see(&mut self, sid: &str, row: &MsgRow, time: i64, at: Option<DateTime<Local>>) {
        let sender = row.sender.as_deref().unwrap_or("");
        let sent = row.is_send || names_account(&self.owner.name, sender);
        self.see_round(sid, time, sent);
        if sent {
            self.see_phrase(row);
        }
        if let Some(at) = at {
            self.see_time(sid, at);
        }
    }

    /// 聊天的轮数和回复：与上一条消息相隔不超过 [`CONVERSATION_GAP`] 时是同一轮，其中账号所有者接着对方的话是一次回复。
    fn see_round(&mut self, sid: &str, time: i64, sent: bool) {
        let last = self.last_message.insert(sid.to_string(), (time, sent));
        let session = self.session(sid);
        match last {
            Some((last, was_sent)) if time - last <= CONVERSATION_GAP => {
                let seconds = time - last;
                if sent && !was_sent && seconds > 0 && seconds < MAX_REPLY_SECONDS {
                    let replies = session.replies.get_or_insert_default();
                    replies.count += 1;
                    replies.seconds += seconds;
                }
            }
            _ if sent => session.initiated += 1,
            _ => session.received += 1,
        }
    }

    /// 账号所有者的常用语：文字消息的文字和引用消息中回复的话，2 到 20 个字，不含链接和 `<`，不以 `[` 开头。
    fn see_phrase(&mut self, row: &MsgRow) {
        let local_type = if row.local_type == 0 {
            1
        } else {
            row.local_type
        };
        if local_type != 1 && local_type != QUOTE {
            return;
        }
        // 引用消息的内容是它的 appmsg 的 XML：说的话在它的标题里
        let text = if local_type == QUOTE {
            reply_text(&row.content)
        } else {
            row.content.trim().to_string()
        };
        let n = text.chars().count();
        if !(2..=20).contains(&n)
            || text.contains("http")
            || text.contains('<')
            || text.starts_with('[')
        {
            return;
        }
        let count = self.phrase_count.entry(text.clone()).or_insert(0);
        if *count == 0 {
            self.phrase_order.push(text);
        }
        *count += 1;
    }

    /// 按本地时间计的热力图、深夜的消息和高峰日的消息。
    fn see_time(&mut self, sid: &str, at: DateTime<Local>) {
        let weekday = at.weekday().num_days_from_monday() as usize;
        self.heatmap[weekday][at.hour() as usize] += 1;
        if at.hour() < 6 {
            self.session(sid).midnight += 1;
        }
        if !self.peak_day.is_empty() && ymd(at) == self.peak_day {
            self.session(sid).in_peak += 1;
        }
    }

    /// 读完各会话后的统计，`streak` 是其中最长的连续聊天。
    /// 常用语至少说过两次，按次数排序，次数相同时按第一次出现的先后。
    fn finish(self, streak: Option<SessionStreak>) -> AnnualExtras {
        let mut phrases: Vec<Phrase> = self
            .phrase_order
            .into_iter()
            .map(|text| Phrase {
                count: self.phrase_count[&text],
                text,
            })
            .filter(|p| p.count >= 2)
            .collect();
        phrases.sort_by_key(|p| Reverse(p.count));
        phrases.truncate(PHRASES);
        let counted = |replies: &Replies| replies.count >= Replies::MIN;
        let sessions = self.sessions.into_values().map(|session| SessionExtras {
            replies: session.replies.filter(counted),
            ..session
        });
        AnnualExtras {
            heatmap: self.heatmap,
            sessions: sessions.collect(),
            phrases,
            streak,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::reports::year_range;
    use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, TestDir};

    #[test]
    fn own_messages_are_told_by_the_account_s_id_not_by_a_prefix() {
        assert!(names_account("wxid_me_1a2b", "wxid_me"));
        assert!(names_account("wxid_me_1a2b", "WXID_ME"));
        assert!(names_account("john_1a2b", "john"));
        // 好友的自定义 ID 是账号的 ID 加 `_` 和别的字符，以及反过来的情形
        assert!(!names_account("john_smith", "john"));
        assert!(!names_account("john", "john_smith"));
        assert!(!names_account("john", "john_2000"));
        assert!(!names_account("john", ""));
    }

    /// 本地时间 2023 年 `m` 月 `d` 日 `h:mm` 的 Unix 秒。
    fn local(m: u32, d: u32, h: u32, min: u32) -> i64 {
        Local
            .with_ymd_and_hms(2023, m, d, h, min, 0)
            .earliest()
            .unwrap()
            .timestamp()
    }

    /// 账号所有者引用 Pal 的一条消息、回复 `said` 的引用消息。
    fn quote(local_id: i64, at: i64, said: &str) -> MsgSpec {
        let xml = format!(
            "<msg><appmsg appid=\"\" sdkver=\"0\"><title>{said}</title><des></des><type>57</type>\
             <refermsg><type>1</type><svrid>1001</svrid><fromusr>wxid_pal</fromusr>\
             <displayname>Pal</displayname><content>吃饭了吗</content></refermsg></appmsg></msg>"
        );
        MsgSpec::text(local_id, "wxid_me", at, &xml).of_type(QUOTE)
    }

    /// 三个会话：Pal 在 11 月连续 12 天来消息（单数日在深夜，2 日晚上又来一条），每次半分钟后回复，
    /// 有两次用引用回复；Old 在 3 月连续 10 天来消息，每次一分钟后回复；New 的 5 天都是账号所有者在清晨先说话。
    fn three_chats(f: &Fixture) {
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: local(11, 30, 12, 0),
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[
            session("wxid_pal"),
            session("wxid_old"),
            session("wxid_new"),
        ]);
        f.contact_db(&[ContactSpec::new("wxid_pal", 1, "Pal")], &[]);
        let (mut pal, mut old, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for d in 1..=12u32 {
            let at = local(11, d, if d % 2 == 1 { 1 } else { 13 }, 0);
            let id = i64::from(d) * 10;
            pal.push(MsgSpec::text(id, "wxid_pal", at, "在吗"));
            pal.push(if d == 3 || d == 4 {
                quote(id + 1, at + 30, "吃过了")
            } else {
                MsgSpec::text(id + 1, "wxid_me", at + 30, "好的呀")
            });
        }
        pal.push(MsgSpec::text(200, "wxid_pal", local(11, 2, 20, 0), "晚安"));
        // 发送时间为负：哪一年都不算它，所有年份的也不算（#1599）
        pal.push(MsgSpec::text(201, "wxid_pal", -3600, "在吗"));
        for d in 1..=10u32 {
            let at = local(3, d, 22, 0);
            let id = i64::from(d) * 10;
            old.push(MsgSpec::text(id, "wxid_old", at, "hi"));
            old.push(MsgSpec::text(id + 1, "wxid_me", at + 60, "收到"));
        }
        for d in 1..=5u32 {
            let at = local(5, d, 5, 30);
            let id = i64::from(d) * 10;
            new.push(MsgSpec::text(id, "wxid_me", at, "早上好"));
            new.push(MsgSpec::text(id + 1, "wxid_new", at + 10, "早"));
        }
        f.message_shard(0, &[("wxid_pal", pal), ("wxid_old", old)]);
        f.message_shard(1, &[("wxid_new", new)]);
    }

    /// 数据库层最长的连续聊天没有日子时，只有更长的才取代它；几个会话一样长时取先看到的。
    #[test]
    fn only_a_longer_streak_replaces_one_without_days() {
        let days = |n: u32| {
            let mut days = DayStreak::default();
            for d in 1..=n {
                let noon = Local.with_ymd_and_hms(2023, 3, d, 12, 0, 0);
                days.see(noon.earliest().unwrap());
            }
            days
        };
        let mut longest = LongestStreak {
            days: 3,
            streak: None,
        };
        longest.consider("wxid_short", &days(3));
        assert_eq!(longest.streak, None);
        longest.consider("wxid_first", &days(5));
        longest.consider("wxid_second", &days(5));
        let found = longest.streak.unwrap();
        assert_eq!(found.username, "wxid_first");
        let streak = |start: &str, end: &str| Streak {
            days: 5,
            start: start.to_string(),
            end: end.to_string(),
        };
        assert_eq!(found.streak, streak("2023-03-01", "2023-03-05"));
        assert!(is_dated(&found.streak));
        for (start, end) in [("", ""), ("2023-03-01", ""), ("", "2023-03-05")] {
            assert!(!is_dated(&streak(start, end)), "{start} .. {end}");
        }
    }

    /// 逐条读取的后备方式与数据库层的扩展统计定义相同，同一个账号得出的统计一样。
    /// 数据库层的查询只在读不了某个消息库时失败，合成账号上的报告走不到后备方式，所以在这里直接比较两者。
    #[test]
    fn the_scan_finds_the_extras_the_native_statistics_find() {
        let root = TestDir::new("weflow-annual-extras");
        let f = Fixture::new(&root, "wxid_me_ab12");
        three_chats(&f);
        let mut wcdb = Wcdb::new();
        let account = f.db_storage().parent().unwrap().to_path_buf();
        wcdb.open(&account, &f.key_hex(), Some("wxid_me_ab12"))
            .unwrap();
        let owner = Owner {
            name: "wxid_me_ab12".into(),
            wxid: "wxid_me".into(),
        };
        let sessions: Vec<String> = ["wxid_pal", "wxid_old", "wxid_new"]
            .map(String::from)
            .into();
        let (span, peak) = (year_range(2023), "2023-11-02");

        let native = annual_extras(&wcdb, &sessions, span, peak, &owner, |n| {
            panic!("the native statistics read the session {n} message by message")
        })
        .unwrap();
        let mut done = Vec::new();
        let scanned = scan_extras(&wcdb, &sessions, span, peak, &owner, |n| done.push(n)).unwrap();
        assert_eq!(done, [1, 2, 3]);

        let phrases = |e: &AnnualExtras| -> Vec<(String, i64)> {
            e.phrases
                .iter()
                .map(|p| (p.text.clone(), p.count))
                .collect()
        };
        let said = |phrase: &str, count: i64| (phrase.to_string(), count);
        assert_eq!(
            phrases(&native),
            [
                said("好的呀", 10),
                said("收到", 10),
                said("早上好", 5),
                said("吃过了", 2)
            ]
        );
        assert_eq!(phrases(&scanned), phrases(&native));
        let longest = native.streak.as_ref().unwrap();
        assert_eq!(longest.username, "wxid_pal");
        assert_eq!(longest.streak.days, 12);
        assert_eq!(longest.streak.start, "2023-11-01");
        assert_eq!(longest.streak.end, "2023-11-12");
        assert_eq!(scanned.streak, native.streak);
        let speed = Speed {
            // Pal 的 12 次各 30 秒，Old 的 10 次各 60 秒
            average: 44,
            fastest: "wxid_pal",
            fastest_time: 30,
        };
        assert_eq!(reply_speed(&native), Some(speed));
        assert_eq!(reply_speed(&scanned), reply_speed(&native));
        let counts = |count: fn(&SessionExtras) -> i64| -> Vec<(&str, i64)> {
            let sessions = native.sessions.iter();
            sessions
                .map(|s| (s.username.as_str(), count(s)))
                .filter(|(_, n)| *n > 0)
                .collect()
        };
        assert_eq!(counts(|s| s.midnight), [("wxid_pal", 12), ("wxid_new", 10)]);
        assert_eq!(
            native
                .sessions
                .iter()
                .map(|s| (s.initiated, s.received))
                .collect::<Vec<_>>(),
            [(0, 13), (0, 10), (5, 0)]
        );
        assert_eq!(counts(|s| s.in_peak), [("wxid_pal", 3)]);
        assert_eq!(scanned.sessions, native.sessions);
        assert_eq!(native.heatmap.iter().flatten().sum::<i64>(), 55);
        assert_eq!(scanned.heatmap, native.heatmap);

        // 账号的消息都在这一年，所以所有年份的统计与这一年的相同
        let every_year =
            scan_extras(&wcdb, &sessions, year_range(0), peak, &owner, |_| {}).unwrap();
        assert_eq!(every_year.sessions, native.sessions);
        assert_eq!(every_year.heatmap, native.heatmap);
        assert_eq!(every_year.streak, native.streak);

        // 一个消息库读不出来：数据库层的查询失败，逐条读取时同样失败，不给出少算了一个库的统计（#1534）
        let shard = f.db_storage().join("message/message_1.db");
        let mut bytes = std::fs::read(&shard).unwrap();
        for page in bytes
            .chunks_mut(weflow_native::sqlcipher::PAGE_SIZE)
            .skip(1)
        {
            page[100] ^= 0xff;
        }
        std::fs::write(&shard, bytes).unwrap();
        let failed = annual_extras(&wcdb, &sessions, span, peak, &owner, |_| {});
        assert_eq!(failed.map(|_| ()).unwrap_err().code, "native_error");
    }
}
