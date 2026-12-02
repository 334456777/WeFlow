//! 年度报告的扩展统计：热力图、深夜的消息、聊天由谁发起、回复的快慢、高峰日各会话的消息、常用语和最长的连续聊天。
//!
//! 数据库层的回答（`annual_report_extras`，[`Extras::from_native`]）和逐条读取消息的后备方式（[`scan_extras`]）
//! 定义相同，都得出 [`Extras`]。

use std::cmp::Reverse;
use std::collections::HashMap;

use chrono::{DateTime, Datelike, Local, TimeZone, Timelike};
use indexmap::IndexMap;
use serde_json::Value;
use weflow_native::msg::Order;
use weflow_native::msg_row::{Columns, MsgRow};
use weflow_native::quote::{reply_text, QUOTE};
use weflow_native::wcdb::Wcdb;

use super::Owner;
use crate::contract::PhraseCount;
use crate::error::AppResult;
use crate::message::transfer::is_same_wxid;
use crate::num::{count_f64, i64_f64, saturating_i32, saturating_i64};
use crate::services::reports::{fnum, from_native, num, parse_local_day, ymd, DayStreak};
use crate::services::{normalize_range, normalize_timestamp};

/// 与上一条消息相隔超过这么多秒时开始新的一轮聊天。
const CONVERSATION_GAP: i64 = 3600;
/// 比这更慢（秒）的不算回复。
const MAX_REPLY_SECONDS: i64 = 86_400;
/// 账号所有者在一个会话里至少回复这么多次，这个会话才计入回复的快慢。
const MIN_REPLIES: usize = 10;
/// 常用语最多取这么多条。
const PHRASES: usize = 32;
/// 后备方式每次从游标取的消息条数。
const SCAN_BATCH: i32 = 1000;
/// 只求最长的连续聊天时每次从游标取的消息条数。
const STREAK_BATCH: i32 = 2000;

/// 年度报告的扩展统计。
pub(super) struct Extras {
    /// 星期（周一在前）× 小时的消息数。
    pub(super) heatmap: Vec<Vec<i64>>,
    /// 每个会话在 0:00 到 5:59 之间的消息数，按读到的顺序。
    pub(super) midnight: IndexMap<String, i64>,
    /// 每个会话的聊天由谁发起，按读到的顺序。
    pub(super) conversation: IndexMap<String, Rounds>,
    /// 高峰日那天每个会话的消息数，按读到的顺序；没有高峰日时为空。
    pub(super) peak_day: IndexMap<String, i64>,
    /// 账号所有者回复的快慢。
    pub(super) replies: Replies,
    /// 账号所有者的常用语，最多 [`PHRASES`] 条。
    pub(super) phrases: Vec<PhraseCount>,
    /// 最长的连续聊天。
    pub(super) streak: Streak,
}

/// 一个会话中由账号所有者发起和由对方发起的聊天的轮数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rounds {
    pub(super) initiated: i64,
    pub(super) received: i64,
}

/// 账号所有者回复的快慢：两种来源给出的形式不同，汇总的方法也各自保留。
pub(super) enum Replies {
    /// 数据库层给出的每个会话的回复次数和平均秒数，只有回复不少于 [`MIN_REPLIES`] 次的会话。
    Averaged(Vec<SessionReplies>),
    /// 逐条读取得出的每个会话每次回复的秒数，按读到的顺序。
    Timed(IndexMap<String, Vec<i64>>),
}

/// 数据库层给出的一个会话的回复次数和平均秒数。
pub(super) struct SessionReplies {
    session: String,
    count: f64,
    avg: f64,
}

/// 回复的快慢的汇总。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Speed<'a> {
    /// 所有回复的平均秒数。
    pub(super) average: i64,
    /// 平均回复最快的会话，以及它的平均秒数。
    pub(super) fastest: &'a str,
    pub(super) fastest_time: i64,
}

impl Replies {
    /// 回复的快慢；没有可算的回复时为 `None`。平均最快的会话有几个时取先出现的。
    pub(super) fn speed(&self) -> Option<Speed<'_>> {
        match self {
            Self::Averaged(sessions) => averaged_speed(sessions),
            Self::Timed(times) => timed_speed(times),
        }
    }
}

/// 按回复次数加权平均各会话的平均秒数，不算次数或平均秒数不是正数的会话。
fn averaged_speed(sessions: &[SessionReplies]) -> Option<Speed<'_>> {
    let (mut sum, mut count) = (0.0f64, 0.0f64);
    let (mut fastest, mut fastest_time) = ("", f64::INFINITY);
    for s in sessions {
        if s.count <= 0.0 || s.avg <= 0.0 {
            continue;
        }
        sum += s.avg * s.count;
        count += s.count;
        if s.avg < fastest_time {
            fastest_time = s.avg;
            fastest = &s.session;
        }
    }
    (count > 0.0).then(|| Speed {
        average: saturating_i64((sum / count).round()),
        fastest,
        fastest_time: saturating_i64(fastest_time.round()),
    })
}

/// 回复不少于 [`MIN_REPLIES`] 次的会话中所有回复的平均秒数。
fn timed_speed(times: &IndexMap<String, Vec<i64>>) -> Option<Speed<'_>> {
    let mut all: Vec<i64> = Vec::new();
    let (mut fastest, mut fastest_time) = ("", f64::INFINITY);
    for (sid, seconds) in times {
        if seconds.len() >= MIN_REPLIES {
            all.extend(seconds);
            let avg = i64_f64(seconds.iter().sum::<i64>()) / count_f64(seconds.len());
            if avg < fastest_time {
                fastest_time = avg;
                fastest = sid;
            }
        }
    }
    (!all.is_empty()).then(|| Speed {
        average: saturating_i64((i64_f64(all.iter().sum::<i64>()) / count_f64(all.len())).round()),
        fastest,
        fastest_time: saturating_i64(fastest_time.round()),
    })
}

/// 最长的连续聊天：会话、天数，以及第一天和最后一天的本地午夜。没有时会话为空、天数为 0。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Streak {
    pub(super) session: String,
    pub(super) days: i64,
    pub(super) start: Option<DateTime<Local>>,
    pub(super) end: Option<DateTime<Local>>,
}

impl Streak {
    /// 数据库层的 `streak`；没有会话或天数不是正数时为空。
    fn from_native(streak: Option<&Value>) -> Self {
        let Some(s) = streak else {
            return Self::default();
        };
        let session = s.get("sessionId").and_then(Value::as_str).unwrap_or("");
        let days = num(&s["days"]);
        if session.is_empty() || days <= 0 {
            return Self::default();
        }
        let day = |key: &str| s.get(key).and_then(Value::as_str).and_then(parse_local_day);
        Self {
            session: session.to_string(),
            days,
            start: day("startDate"),
            end: day("endDate"),
        }
    }

    /// 会话 `session` 中最长的连续聊天比现在的长时换成它；天数相同时保留先看到的会话。
    fn consider(&mut self, session: &str, streak: &DayStreak) {
        if streak.longest > self.days {
            *self = Self {
                session: session.to_string(),
                days: streak.longest,
                start: streak.longest_start,
                end: streak.longest_end,
            };
        }
    }

    /// 第一天和最后一天都知道。
    fn is_dated(&self) -> bool {
        self.start.is_some() && self.end.is_some()
    }
}

impl Extras {
    /// 读数据库层的回答。`peak_day` 是高峰日（`YYYY-MM-DD`），没有时为空。
    ///
    /// # Errors
    /// 常用语（`topPhrases`）不符合契约类型时返回运行时错误。
    fn from_native(mut answer: Value, peak_day: &str) -> AppResult<Self> {
        let counts = |key: &str| -> IndexMap<String, i64> {
            answer
                .get(key)
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.clone(), num(v))).collect())
                .unwrap_or_default()
        };
        let midnight = counts("midnight");
        let peak = if peak_day.is_empty() {
            IndexMap::new()
        } else {
            counts("peakDay")
        };
        let conversation = answer
            .get("conversation")
            .and_then(Value::as_object)
            .map(|c| {
                c.iter()
                    .map(|(sid, st)| {
                        let (initiated, received) = (num(&st["initiated"]), num(&st["received"]));
                        (
                            sid.clone(),
                            Rounds {
                                initiated,
                                received,
                            },
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let replies = answer
            .get("response")
            .and_then(Value::as_object)
            .map(|r| {
                r.iter()
                    .map(|(sid, st)| SessionReplies {
                        session: sid.clone(),
                        count: fnum(&st["count"]),
                        avg: fnum(&st["avg"]),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let heatmap = native_heatmap(answer.get("heatmap"));
        let streak = Streak::from_native(answer.get("streak"));
        let phrases =
            from_native::<Vec<PhraseCount>>(&mut answer, "topPhrases")?.unwrap_or_default();
        Ok(Self {
            heatmap,
            midnight,
            conversation,
            peak_day: peak,
            replies: Replies::Averaged(replies),
            phrases,
            streak,
        })
    }
}

/// 数据库层的热力图：不是 7 行时全为 0，不是数组的行全为 0，缺少的格为 0。
fn native_heatmap(heatmap: Option<&Value>) -> Vec<Vec<i64>> {
    let mut cells = vec![vec![0i64; 24]; 7];
    if let Some(rows) = heatmap.and_then(Value::as_array).filter(|h| h.len() == 7) {
        for (day, row) in cells.iter_mut().zip(rows) {
            if let Some(row) = row.as_array() {
                for (hour, cell) in day.iter_mut().enumerate() {
                    *cell = row.get(hour).map_or(0, num);
                }
            }
        }
    }
    cells
}

/// 本地的一天 `day`（`YYYY-MM-DD`）的第一秒和最后一秒；`day` 为空或不是日期时为 `(0, 0)`。
fn day_span(day: &str) -> (i64, i64) {
    parse_local_day(day).map_or((0, 0), |d| (d.timestamp(), d.timestamp() + 24 * 3600 - 1))
}

/// `sessions` 在 `span`（起止秒数）之内的扩展统计，`peak_day` 是高峰日（没有时为空）。
///
/// 先用数据库层的查询；它失败时逐条读取各会话的消息（[`scan_extras`]），每读完第 n 个会话调用一次 `done(n)`。
/// 数据库层给出的最长连续聊天缺少第一天或最后一天时，再逐条读取一遍各会话求它。
///
/// # Errors
/// 数据库层的回答不符合契约类型时返回运行时错误。
pub(super) fn annual_extras(
    wcdb: &Wcdb,
    sessions: &[String],
    span: (i64, i64),
    peak_day: &str,
    owner: &Owner,
    done: impl FnMut(usize),
) -> AppResult<Extras> {
    let (begin, end) = normalize_range(span.0, span.1);
    let (peak_begin, peak_end) = day_span(peak_day);
    let answer = wcdb.annual_report_extras(
        sessions,
        begin,
        end,
        normalize_timestamp(peak_begin),
        normalize_timestamp(peak_end),
    );
    let Ok(answer) = answer else {
        return Ok(scan_extras(wcdb, sessions, span, peak_day, owner, done));
    };
    let mut extras = Extras::from_native(answer, peak_day)?;
    if !extras.streak.is_dated() {
        for sid in sessions {
            if let Some(days) = read_session(wcdb, sid, STREAK_BATCH, span, |_, _, _| {}) {
                extras.streak.consider(sid, &days);
            }
        }
    }
    Ok(extras)
}

/// 按发送时间从早到晚读会话 `sid` 在 `span` 之内的消息，每次从游标取 `batch` 条。
/// 发送时间不为 0 的每条消息连同发送时间和本地时间（本地没有这个时刻时为 `None`）交给 `see`，
/// 同时求出其中最长的连续聊天。
///
/// 打不开游标时返回 `None`；取某一批失败时停在那里。
fn read_session(
    wcdb: &Wcdb,
    sid: &str,
    batch: i32,
    (start, end): (i64, i64),
    mut see: impl FnMut(&MsgRow, i64, Option<DateTime<Local>>),
) -> Option<DayStreak> {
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
    let mut streak = DayStreak::default();
    loop {
        let Ok((rows, more)) = wcdb.fetch_message_batch(cursor) else {
            break;
        };
        for row in &rows {
            let time = row.create_time.unwrap_or(0);
            if time == 0 {
                continue;
            }
            let at = Local.timestamp_opt(time, 0).single();
            see(row, time, at);
            if let Some(at) = at {
                streak.see(at);
            }
        }
        if !more {
            break;
        }
    }
    let _ = wcdb.close_message_cursor(cursor);
    Some(streak)
}

/// 逐条读取各会话的消息求扩展统计：数据库层的查询失败时的后备方式。每读完第 n 个会话调用一次 `done(n)`；
/// 打不开游标的会话跳过，也不调用 `done`。
fn scan_extras(
    wcdb: &Wcdb,
    sessions: &[String],
    span: (i64, i64),
    peak_day: &str,
    owner: &Owner,
    mut done: impl FnMut(usize),
) -> Extras {
    let mut scan = ExtrasScan::new(owner, peak_day);
    let mut streak = Streak::default();
    for (i, sid) in sessions.iter().enumerate() {
        let Some(days) = read_session(wcdb, sid, SCAN_BATCH, span, |row, time, at| {
            scan.see(sid, row, time, at);
        }) else {
            continue;
        };
        streak.consider(sid, &days);
        done(i + 1);
    }
    scan.finish(streak)
}

/// `sender` 是否是账号自己：按数据库层的规则（[`is_same_wxid`]）与配置的 wxid 或它的裸 wxid 比较。
fn sent_by_me(sender: &str, raw_wxid: &str, cleaned: &str) -> bool {
    is_same_wxid(sender, raw_wxid) || is_same_wxid(sender, cleaned)
}

/// [`scan_extras`] 读到目前为止的统计。
struct ExtrasScan<'a> {
    owner: &'a Owner,
    /// 高峰日（`YYYY-MM-DD`），没有时为空。
    peak_day: &'a str,
    heatmap: Vec<Vec<i64>>,
    midnight: IndexMap<String, i64>,
    conversation: IndexMap<String, Rounds>,
    peak: IndexMap<String, i64>,
    /// 每个会话每次回复的秒数。
    replies: IndexMap<String, Vec<i64>>,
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
            heatmap: vec![vec![0i64; 24]; 7],
            midnight: IndexMap::new(),
            conversation: IndexMap::new(),
            peak: IndexMap::new(),
            replies: IndexMap::new(),
            phrase_count: HashMap::new(),
            phrase_order: Vec::new(),
            last_message: HashMap::new(),
        }
    }

    /// 看会话 `sid` 中在 `time`（本地时间 `at`）发送的消息 `row`。
    fn see(&mut self, sid: &str, row: &MsgRow, time: i64, at: Option<DateTime<Local>>) {
        let sender = row.sender.as_deref().unwrap_or("");
        let sent = row.is_send || sent_by_me(sender, &self.owner.wxid, &self.owner.cleaned);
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
        let rounds = self.conversation.entry(sid.to_string()).or_default();
        match self.last_message.get(sid) {
            Some(&(last, was_sent)) if time - last <= CONVERSATION_GAP => {
                let reply = time - last;
                if sent && !was_sent && reply > 0 && reply < MAX_REPLY_SECONDS {
                    self.replies.entry(sid.to_string()).or_default().push(reply);
                }
            }
            _ if sent => rounds.initiated += 1,
            _ => rounds.received += 1,
        }
        self.last_message.insert(sid.to_string(), (time, sent));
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
            *self.midnight.entry(sid.to_string()).or_insert(0) += 1;
        }
        if !self.peak_day.is_empty() && ymd(at) == self.peak_day {
            *self.peak.entry(sid.to_string()).or_insert(0) += 1;
        }
    }

    /// 读完各会话后的统计，`streak` 是其中最长的连续聊天。
    /// 常用语至少说过两次，按次数排序，次数相同时按第一次出现的先后。
    fn finish(self, streak: Streak) -> Extras {
        let mut phrases: Vec<(String, i64)> = self
            .phrase_order
            .into_iter()
            .map(|phrase| {
                let count = self.phrase_count[&phrase];
                (phrase, count)
            })
            .filter(|(_, count)| *count >= 2)
            .collect();
        phrases.sort_by_key(|p| Reverse(p.1));
        phrases.truncate(PHRASES);
        Extras {
            heatmap: self.heatmap,
            midnight: self.midnight,
            conversation: self.conversation,
            peak_day: self.peak,
            replies: Replies::Timed(self.replies),
            phrases: phrases
                .into_iter()
                .map(|(phrase, count)| PhraseCount { phrase, count })
                .collect(),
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
        assert!(sent_by_me("wxid_me", "wxid_me_1a2b", "wxid_me"));
        assert!(sent_by_me("WXID_ME", "wxid_me_1a2b", "wxid_me"));
        assert!(sent_by_me("john", "john_1a2b", "john"));
        // 好友的自定义 ID 是账号的 ID 加 `_` 和别的字符，以及反过来的情形
        assert!(!sent_by_me("john", "john_smith", "john_smith"));
        assert!(!sent_by_me("john_smith", "john", "john"));
        assert!(!sent_by_me("", "john", "john"));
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
            wxid: "wxid_me_ab12".into(),
            cleaned: "wxid_me".into(),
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
        let scanned = scan_extras(&wcdb, &sessions, span, peak, &owner, |n| done.push(n));
        assert_eq!(done, [1, 2, 3]);

        let phrases = |e: &Extras| -> Vec<(String, i64)> {
            e.phrases
                .iter()
                .map(|p| (p.phrase.clone(), p.count))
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
        assert_eq!(native.streak.session, "wxid_pal");
        assert_eq!(native.streak.days, 12);
        assert_eq!(native.streak.start.map(ymd).as_deref(), Some("2023-11-01"));
        assert_eq!(native.streak.end.map(ymd).as_deref(), Some("2023-11-12"));
        assert_eq!(scanned.streak, native.streak);
        let speed = Speed {
            // Pal 的 12 次各 30 秒，Old 的 10 次各 60 秒
            average: 44,
            fastest: "wxid_pal",
            fastest_time: 30,
        };
        assert_eq!(native.replies.speed(), Some(speed));
        assert_eq!(scanned.replies.speed(), native.replies.speed());
        assert_eq!(
            native
                .midnight
                .iter()
                .map(|(s, n)| (s.as_str(), *n))
                .collect::<Vec<_>>(),
            [("wxid_pal", 12), ("wxid_new", 10)]
        );
        assert_eq!(scanned.midnight, native.midnight);
        let rounds = |initiated, received| Rounds {
            initiated,
            received,
        };
        assert_eq!(
            native.conversation.values().copied().collect::<Vec<_>>(),
            [rounds(0, 13), rounds(0, 10), rounds(5, 0)]
        );
        assert_eq!(scanned.conversation, native.conversation);
        assert_eq!(
            native
                .peak_day
                .iter()
                .map(|(s, n)| (s.as_str(), *n))
                .collect::<Vec<_>>(),
            [("wxid_pal", 3)]
        );
        assert_eq!(scanned.peak_day, native.peak_day);
        assert_eq!(native.heatmap.iter().flatten().sum::<i64>(), 55);
        assert_eq!(scanned.heatmap, native.heatmap);
    }
}
