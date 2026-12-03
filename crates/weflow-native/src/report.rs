//! 报告的统计：年度报告的扩展统计、双人报告和足迹，以及它们共用的消息和常用语。
//!
//! 公式与业务层自己的游标扫描相同，也与桌面版的相同：一轮聊天是相邻消息间隔不超过一小时的一段连续消息；
//! 只统计账号所有者的回复；常用语是完全相同的短文字，取自文字消息和引用消息的回复（[`reply_text`]）；
//! 日期和小时按本地时间。

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::Result;
use rusqlite::Row;
use serde_json::Value;

use crate::cell::{int_of, text_of};
use crate::db::Account;
use crate::msg::MsgTable;
use crate::msg_row::sort_key;
use crate::quote::{reply_text, QUOTE};

mod annual;
mod dual;
mod footprint;

pub use annual::{AnnualExtras, Replies, SessionExtras, SessionStreak};
pub use dual::{DualReportStats, ResponseTimes};

/// 静默超过这么多秒后开始新的一轮聊天（或足迹的新一段）。
const GAP: i64 = 3600;
/// 比这更慢的回复不算回复（秒）。
const MAX_RESPONSE: i64 = 86_400;
/// 文字消息；与 [`QUOTE`] 一起，是文字由用户输入、可以成为常用语的两种类型（[`typed_text`]）。只有微信 4 保存的
/// `(57 << 32) | 49` 才算引用回复：报告只读 `local_type`，所以保存成 49、`<type>` 只在 XML 里的回复不算（#1263）。
const TEXT: i64 = 1;

fn int(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn text(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 一句常用语和它的次数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phrase {
    /// 完整的一条文字，去掉了首尾空白。
    pub text: String,
    /// 说了几次。
    pub count: i64,
}

/// 一个会话中连续有消息的天数，按本地的日子。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Streak {
    /// 天数。
    pub days: i64,
    /// 第一天，`YYYY-MM-DD`；日子读不出来时为空。
    pub start: String,
    /// 最后一天，`YYYY-MM-DD`；日子读不出来时为空。
    pub end: String,
}

/// 会话中的一条消息，只保留报告需要的字段。
struct Msg {
    time: i64,
    local_id: i64,
    kind: i64,
    mine: bool,
    hour: usize,
    weekday_mon: usize,
    day: String,
    day_no: i64,
    content: String,
}

fn range_sql(begin: i64, end: i64) -> String {
    let mut s = String::new();
    if begin > 0 {
        s.push_str(&format!(" and m.create_time >= {begin}"));
    }
    if end > 0 {
        s.push_str(&format!(" and m.create_time <= {end}"));
    }
    s
}

/// 一方的常用语列表：`texts` 是 2..=20 个字符、不含 `http` 和 `<`、不以 `[` 开头的文字（[`is_phrase`]），
/// 按完全相同计数，至少出现两次才保留，按次数排序，次数相同时按第一次出现的先后，最多 `cap` 条。
fn phrase_list(texts: &[&str], cap: usize) -> Vec<Phrase> {
    let mut counts: HashMap<&str, (i64, usize)> = HashMap::new();
    for (i, t) in texts.iter().enumerate() {
        counts.entry(t).or_insert((0, i)).0 += 1;
    }
    let mut v: Vec<(&str, i64, usize)> = counts
        .into_iter()
        .filter(|(_, (c, _))| *c >= 2)
        .map(|(p, (c, i))| (p, c, i))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
    v.into_iter()
        .take(cap)
        .map(|(text, count, _)| Phrase {
            text: text.to_string(),
            count,
        })
        .collect()
}

fn is_phrase(t: &str) -> bool {
    let n = t.chars().count();
    (2..=20).contains(&n) && !t.contains("http") && !t.contains('<') && !t.starts_with('[')
}

/// 类型为 `kind`、内容为 `content` 的消息中用户输入的文字：文字消息取内容，引用消息取回复的文字。
/// SQL 只读这两种类型的内容。
fn typed_text(kind: i64, content: String) -> String {
    if kind == QUOTE {
        reply_text(&content)
    } else {
        content
    }
}

/// 按顺序看一个会话的各条消息，求最长的连续天数。
#[derive(Default)]
struct DayStreak {
    /// 上一条消息的日子。
    last_day: Option<i64>,
    /// 到上一条消息为止连续的天数，以及其中的第一天。
    run: i64,
    run_start: String,
    longest: Option<Streak>,
}

impl DayStreak {
    fn see(&mut self, m: &Msg) {
        if self.last_day == Some(m.day_no) {
            return;
        }
        if self.last_day.is_some_and(|l| m.day_no - l == 1) {
            self.run += 1;
        } else {
            self.run = 1;
            self.run_start = m.day.clone();
        }
        if self.run > self.longest.as_ref().map_or(0, |s| s.days) {
            self.longest = Some(Streak {
                days: self.run,
                start: self.run_start.clone(),
                end: m.day.clone(),
            });
        }
        self.last_day = Some(m.day_no);
    }
}

/// 按顺序看一个会话的各条消息，数出一轮轮聊天由谁开始，以及账号所有者的回复。
#[derive(Default)]
struct Rounds {
    /// 上一条消息的时间，以及是否由账号所有者发送。
    last: Option<(i64, bool)>,
    /// 由账号所有者和由对方开始的轮数。
    initiated: i64,
    received: i64,
}

impl Rounds {
    /// 看一条消息；它是账号所有者对上一条消息的回复时，返回回复用的秒数。
    fn see(&mut self, m: &Msg) -> Option<i64> {
        let last = self.last.replace((m.time, m.mine));
        match last {
            Some((time, was_mine)) if m.time - time <= GAP => {
                let seconds = m.time - time;
                (!was_mine && m.mine && seconds > 0 && seconds < MAX_RESPONSE).then_some(seconds)
            }
            _ => {
                if m.mine {
                    self.initiated += 1;
                } else {
                    self.received += 1;
                }
                None
            }
        }
    }
}

/// 消息在会话顺序中的位置（`sort_seq`，没有时用 `create_time * 1000`；其次是 `create_time` 和 `local_id`），
/// 以及消息本身。
type Placed = ((i64, i64, i64), Msg);

impl Account {
    /// 会话在 `[begin, end]` 之内的消息，按时间顺序，从它的 `tables` 读出（合并全部分片）；
    /// `mine` 是各数据库中账号所有者的发送者行号（[`my_ids_of`](Self::my_ids_of)）。
    fn conversation(
        &self,
        tables: &[MsgTable],
        mine: &HashMap<PathBuf, String>,
        begin: i64,
        end: i64,
    ) -> Result<Vec<Msg>> {
        let mut rows: Vec<Placed> = Vec::new();
        for t in tables {
            rows.extend(self.table_messages(t, &mine[&t.db], begin, end)?);
        }
        rows.sort_by_key(|a| a.0);
        Ok(rows.into_iter().map(|(_, m)| m).collect())
    }

    /// 用 SQL 读出一张表在 `[begin, end]` 之内的消息，每条带着它的位置。
    fn table_messages(
        &self,
        t: &MsgTable,
        mine: &str,
        begin: i64,
        end: i64,
    ) -> Result<Vec<Placed>> {
        let range = range_sql(begin, end);
        let local = |f: &str| format!("strftime('{f}', m.create_time, 'unixepoch', 'localtime')");
        let sql = format!(
            "select m.create_time as t, m.sort_seq as s, m.local_id as l, coalesce(nullif(m.local_type, 0), 1) as k, \
             (m.real_sender_id in ({mine})) as mine, cast({h} as integer) as h, cast({w} as integer) as w, \
             date(m.create_time, 'unixepoch', 'localtime') as d, \
             cast(julianday(date(m.create_time, 'unixepoch', 'localtime')) + 0.5 as integer) as dn, \
             case when m.local_type in ({TEXT}, {QUOTE}) then m.message_content end as c \
             from \"{table}\" m where m.create_time > 0{range}",
            h = local("%H"),
            w = local("%w"),
            table = t.table
        );
        self.query_as(&t.db, &sql, &[], |_| {
            |row: &Row<'_>| {
                let int = |column: usize| -> rusqlite::Result<i64> {
                    Ok(int_of(row.get_ref(column)?).unwrap_or(0))
                };
                let (time, local_id, kind) = (int(0)?, int(2)?, int(3)?);
                let msg = Msg {
                    time,
                    local_id,
                    kind,
                    mine: int(4)? == 1,
                    hour: usize::try_from(int(5)?.clamp(0, 23)).unwrap_or(0),
                    weekday_mon: usize::try_from((int(6)? + 6).rem_euclid(7)).unwrap_or(0),
                    day: text_of(row.get_ref(7)?),
                    day_no: int(8)?,
                    content: typed_text(kind, text_of(row.get_ref(9)?)),
                };
                Ok((sort_key(int(1)?, time, local_id), msg))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, MsgSpec, SessionSpec, TestDir, DAY, T0};

    pub(super) fn world(
        tag: &str,
        sessions: &[SessionSpec<'_>],
        shard: &[(&str, Vec<MsgSpec>)],
    ) -> (TestDir, Account) {
        let root = TestDir::new(&format!("weflow-report-{tag}"));
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(sessions);
        f.message_shard(0, shard);
        let acct = Account::new(f.db_storage(), &f.key_hex())
            .unwrap()
            .with_my_wxid(Some("wxid_me_ab12".into()));
        (root, acct)
    }

    pub(super) fn session(username: &'static str) -> SessionSpec<'static> {
        SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }
    }

    pub(super) fn dual() -> (TestDir, Account) {
        let m = |id, who: &'static str, dt: i64, text: &str| MsgSpec::text(id, who, T0 + dt, text);
        world(
            "dual",
            &[session("wxid_pal")],
            &[(
                "wxid_pal",
                vec![
                    m(1, "wxid_pal", 0, "ok"),
                    m(2, "wxid_me", 10, "ok"),
                    m(3, "wxid_pal", 20, "haha"),
                    m(4, "wxid_me", 30, "haha"),
                    m(5, "wxid_me", 7_200, "ok"),
                    m(6, "wxid_pal", 7_210, "ok"),
                    m(7, "wxid_me", DAY, "ok"),
                    m(8, "wxid_pal", DAY + 100, "<img/>").of_type(3),
                    m(9, "wxid_pal", 2 * DAY, "").of_type(34),
                    m(10, "wxid_me", 2 * DAY + 5, "").of_type(47),
                ],
            )],
        )
    }

    #[test]
    fn phrase_rule_filters_links_markup_and_length() {
        assert!(is_phrase("ok") && is_phrase("好的呀"));
        assert!(!is_phrase("a") && !is_phrase(&"x".repeat(21)));
        assert!(!is_phrase("see http://x") && !is_phrase("<b>hi</b>") && !is_phrase("[Smile]"));
        assert_eq!(
            phrase_list(&["b", "a", "b", "a", "c"], 10),
            phrases(&[("b", 2), ("a", 2)]),
            "ties keep first-seen order"
        );
        assert_eq!(
            phrase_list(&["a", "a", "a", "b", "b"], 1),
            phrases(&[("a", 3)])
        );
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意消息的常用语：只有至少出现两次的，每条恰好一次，次数不减，次数相同的按第一次出现的先后，最多 `cap` 条。
        #[test]
        fn any_phrases_are_counted_and_ranked(
            said in proptest::collection::vec(proptest::sample::select(&["a", "bb", "中", "d", "e"][..]), 0..24),
            cap in 0..6_usize,
        ) {
            let listed = phrase_list(&said, cap);
            let count = |p: &str| said.iter().filter(|t| **t == p).count();
            let first = |p: &str| said.iter().position(|t| *t == p);
            let mut want: Vec<&str> = ["a", "bb", "中", "d", "e"].into_iter().filter(|p| count(p) >= 2).collect();
            want.sort_by_key(|p| (std::cmp::Reverse(count(p)), first(p)));
            want.truncate(cap);
            let want: Vec<Phrase> = want
                .into_iter()
                .map(|p| Phrase { text: p.to_string(), count: i64::try_from(count(p)).unwrap() })
                .collect();
            proptest::prop_assert_eq!(listed, want);
        }
    }

    /// 这些常用语和次数。
    pub(super) fn phrases(v: &[(&str, i64)]) -> Vec<Phrase> {
        v.iter()
            .map(|(text, count)| Phrase {
                text: text.to_string(),
                count: *count,
            })
            .collect()
    }

    pub(super) fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
}
