//! 年度报告的扩展统计（[`Account::annual_report_extras`]）：与业务层的游标扫描定义相同，所以两条路径得出的数字相同。

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::Row;

use super::{
    is_phrase, phrase_list, typed_text, DayStreak, Msg, Phrase, Placed, Rounds, Streak, TEXT,
};
use crate::cell::{int_of, text_of};
use crate::db::Account;
use crate::msg::MsgTable;
use crate::msg_row::{sort_key, SortKey};
use crate::quote::{reply_text, QUOTE};

/// 年度报告的扩展统计，见 [`Account::annual_report_extras`]。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnnualExtras {
    /// 星期（周一在前）× 小时的消息数。
    pub heatmap: [[i64; 24]; 7],
    /// 每个有消息的会话，按请求的顺序。
    pub sessions: Vec<SessionExtras>,
    /// 账号所有者的常用语，最多 32 条。
    pub phrases: Vec<Phrase>,
    /// 最长的连续天数；几个会话一样长时取排在前面的，没有消息时为 `None`。
    pub streak: Option<SessionStreak>,
}

/// 一个会话在 [`AnnualExtras`] 中的统计。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionExtras {
    /// 会话的用户名。
    pub username: String,
    /// 00:00 到 05:59 的消息数。
    pub midnight: i64,
    /// 由账号所有者开始的聊天的轮数。
    pub initiated: i64,
    /// 由对方开始的聊天的轮数。
    pub received: i64,
    /// 高峰时段之内的消息数。
    pub in_peak: i64,
    /// 账号所有者的回复；少于 [`Replies::MIN`] 次时为 `None`。
    pub replies: Option<Replies>,
}

/// 账号所有者在一个会话中的回复。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Replies {
    /// 回复的次数。
    pub count: usize,
    /// 这些回复总共用的秒数。
    pub seconds: i64,
}

impl Replies {
    /// 一个会话中账号所有者的回复至少要有这么多次，才计入回复的统计。
    pub const MIN: usize = 10;

    /// 平均每次回复用的秒数。
    pub fn average(&self) -> f64 {
        #[expect(clippy::cast_precision_loss, reason = "秒数和回复次数，远小于 2^53")]
        let average = self.seconds as f64 / self.count as f64;
        average
    }
}

/// 一个会话中最长的连续天数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStreak {
    /// 会话的用户名。
    pub username: String,
    /// 连续的天数。
    pub streak: Streak,
}

/// [`Account::extras_messages`] 在页内解密的文字的最大长度，更长的改用 SQL 读取。
const LONGEST_TEXT: usize = 4096;

/// 年度报告的扩展统计从一个会话的消息中取得的数据（见 [`Account::annual_report_extras`]）。
struct SessionTally {
    /// 星期（周一在前）× 小时。
    heatmap: [[i64; 24]; 7],
    /// 账号所有者的常用语候选，按消息的顺序。
    phrases: Vec<String>,
    streak: Option<Streak>,
    extras: SessionExtras,
}

impl SessionTally {
    /// 按顺序汇总会话 `username` 的消息；会话没有消息时为 `None`。`peak_begin`、`peak_end` 是高峰时段，0 表示没有。
    fn of(
        username: &str,
        msgs: impl Iterator<Item = Msg>,
        peak_begin: i64,
        peak_end: i64,
    ) -> Option<Self> {
        let mut heatmap = [[0; 24]; 7];
        let mut phrases: Vec<String> = Vec::new();
        let mut extras = SessionExtras {
            username: username.to_string(),
            ..SessionExtras::default()
        };
        let (mut rounds, mut days, mut replies) =
            (Rounds::default(), DayStreak::default(), Replies::default());
        let mut any = false;
        for m in msgs {
            any = true;
            heatmap[m.weekday_mon][m.hour] += 1;
            if m.hour < 6 {
                extras.midnight += 1;
            }
            if peak_begin > 0 && peak_end > 0 && m.time >= peak_begin && m.time <= peak_end {
                extras.in_peak += 1;
            }
            if let Some(seconds) = rounds.see(&m) {
                replies.count += 1;
                replies.seconds += seconds;
            }
            if matches!(m.kind, TEXT | QUOTE) && m.mine {
                let t = m.content.trim();
                if is_phrase(t) {
                    phrases.push(t.to_string());
                }
            }
            days.see(&m);
        }
        any.then(|| Self {
            heatmap,
            phrases,
            streak: days.longest,
            extras: SessionExtras {
                initiated: rounds.initiated,
                received: rounds.received,
                replies: (replies.count >= Replies::MIN).then_some(replies),
                ..extras
            },
        })
    }
}

impl Account {
    /// 年度报告扩展统计用的 [`table_messages`](Self::table_messages)，经叶页扫描读取。
    /// 只有扩展统计要读的文字才保留，即账号所有者的、文字可能成为常用语的文字消息和引用消息（[`typed_text`]、
    /// [`is_phrase`]）；扫描不解密的文字（长于 [`LONGEST_TEXT`]、存在溢出页上或经过压缩）改用 SQL 读取。
    /// 扫描读不了这张表时全部改用 SQL 读取。
    fn extras_messages(
        &self,
        t: &MsgTable,
        mine: &str,
        begin: i64,
        end: i64,
    ) -> Result<Vec<Placed>> {
        let ids = crate::stats::id_set(mine);
        /// 扫描找到的一条消息：位置、类型、是否由账号所有者发送，以及保留下来的文字。
        struct Found {
            key: SortKey,
            kind: i64,
            mine: bool,
            text: Option<String>,
            /// 文字要改用 SQL 读取。
            unread: bool,
        }
        let scanned = self.read_db(
            &t.db,
            |conn| {
                // 扫描给出 rowid，只有 `local_id` 就是 rowid 时，它才是排序和 SQL 所用的 `local_id`
                let local_id_is_rowid: bool = conn.query_row(
                    "select count(*) = 1 and coalesce(sum(name = 'local_id' and upper(type) = 'INTEGER'), 0) = 1 \
                     from pragma_table_info(?1) where pk > 0",
                    [&t.table],
                    |r| r.get(0),
                )?;
                if !local_id_is_rowid {
                    return Ok(None);
                }
                crate::leaf_scan::target(
                    conn,
                    &t.table,
                    &[
                        "sort_seq",
                        "create_time",
                        "local_type",
                        "real_sender_id",
                        "message_content",
                    ],
                )
            },
            |file, target| {
                let Some((root, columns)) = target else {
                    return Ok(None);
                };
                crate::leaf_scan::rows(
                    file,
                    root,
                    &columns[..4],
                    Some((columns[4], LONGEST_TEXT)),
                    Vec::<Found>::new,
                    |found, row| {
                        let [seq, time, kind, sender] = row.ints else {
                            return;
                        };
                        let Some(time) = time.filter(|&t| t > 0) else {
                            return;
                        };
                        if (begin > 0 && time < begin) || (end > 0 && time > end) {
                            return;
                        }
                        let mine = sender.is_some_and(|s| ids.contains(&s));
                        // 与 SQL 一致：只取这两种类型的内容，类型缺失的行不取
                        let wanted = mine && matches!(*kind, Some(TEXT | QUOTE));
                        let (text, unread) = match (wanted, row.text) {
                            (false, _) | (true, crate::leaf_scan::Text::Null) => (None, false),
                            (true, crate::leaf_scan::Text::Short(t)) if *kind == Some(QUOTE) => {
                                (Some(reply_text(t)).filter(|said| is_phrase(said)), false)
                            }
                            (true, crate::leaf_scan::Text::Short(t)) => {
                                (is_phrase(t.trim()).then(|| t.to_string()), false)
                            }
                            (true, crate::leaf_scan::Text::Other) => (None, true),
                        };
                        found.push(Found {
                            key: sort_key(seq.unwrap_or(0), time, row.rowid),
                            kind: match kind {
                                None | Some(0) => 1,
                                Some(k) => *k,
                            },
                            mine,
                            text,
                            unread,
                        });
                    },
                )
            },
        )?;
        let Some(parts) = scanned else {
            return self.table_messages(t, mine, begin, end);
        };
        let mut found: Vec<Found> = parts.into_iter().flatten().collect();
        // 扫描留下没读的文字
        let unread: Vec<i64> = found.iter().filter(|f| f.unread).map(|f| f.key.2).collect();
        let mut texts: HashMap<i64, String> = HashMap::new();
        for ids in unread.chunks(500) {
            let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let sql = format!(
                "select m.local_id as l, case when m.local_type in ({TEXT}, {QUOTE}) then m.message_content end as c \
                 from \"{}\" m where m.local_id in ({list})",
                t.table
            );
            texts.extend(self.query_as(&t.db, &sql, &[], |_| {
                |row: &Row<'_>| {
                    let local_id = int_of(row.get_ref(0)?).unwrap_or(0);
                    Ok((local_id, text_of(row.get_ref(1)?)))
                }
            })?);
        }
        for f in found.iter_mut().filter(|f| f.unread) {
            f.text = texts.remove(&f.key.2).map(|c| typed_text(f.kind, c));
        }
        // 每一刻钟的本地小时、星期和日期（见 `stats::time_groups`）
        let quarters: std::collections::BTreeSet<i64> =
            found.iter().map(|f| f.key.1 / 900).collect();
        let list = serde_json::to_string(&quarters.iter().collect::<Vec<_>>())?;
        let day = "date(value * 900, 'unixepoch', 'localtime')";
        let sql = format!(
            "select value, cast(strftime('%H', value * 900, 'unixepoch', 'localtime') as integer), \
             cast(strftime('%w', value * 900, 'unixepoch', 'localtime') as integer), {day}, \
             cast(julianday({day}) + 0.5 as integer) from json_each(?1)"
        );
        let local: HashMap<i64, (i64, i64, String, i64)> = self.with_db(&t.db, |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([&list])?;
            let mut out = HashMap::new();
            while let Some(r) = rows.next()? {
                let n = |i: usize| -> Result<i64> {
                    Ok(match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Integer(v) => v,
                        _ => 0,
                    })
                };
                let d = r.get_ref(3)?.as_str_or_null()?.unwrap_or("").to_string();
                out.insert(n(0)?, (n(1)?, n(2)?, d, n(4)?));
            }
            Ok(out)
        })?;
        Ok(found
            .into_iter()
            .map(|f| {
                let (hour, weekday, day, day_no) =
                    local.get(&(f.key.1 / 900)).cloned().unwrap_or_default();
                let msg = Msg {
                    time: f.key.1,
                    local_id: f.key.2,
                    kind: f.kind,
                    mine: f.mine,
                    hour: usize::try_from(hour.clamp(0, 23)).unwrap_or(0),
                    weekday_mon: usize::try_from((weekday + 6).rem_euclid(7)).unwrap_or(0),
                    day,
                    day_no,
                    content: f.text.unwrap_or_default(),
                };
                (f.key, msg)
            })
            .collect())
    }

    /// `session_ids` 在 `[begin, end]` 之内的年度报告扩展统计，高峰时段为 `[peak_begin, peak_end]`（0 表示没有）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn annual_report_extras(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
        peak_begin: i64,
        peak_end: i64,
    ) -> Result<AnnualExtras> {
        const PHRASES: usize = 32;
        let tables = self.message_tables_of(session_ids)?;
        let mine = self.my_ids_of(tables.iter().flatten())?;
        // 每个会话在各自的线程上读取并汇总：内存里只留下汇总的结果
        let sessions: Vec<(&String, &Vec<MsgTable>)> = session_ids.iter().zip(&tables).collect();
        let summed = crate::stats::each_table(&sessions, |(username, ts)| {
            let mut placed: Vec<Placed> = Vec::new();
            for t in *ts {
                placed.extend(self.extras_messages(t, &mine[&t.db], begin, end)?);
            }
            placed.sort_by_key(|a| a.0);
            Ok(SessionTally::of(
                username,
                placed.into_iter().map(|(_, m)| m),
                peak_begin,
                peak_end,
            ))
        })?;
        let mut extras = AnnualExtras::default();
        let mut said: Vec<String> = Vec::new();
        for tally in summed.into_iter().flatten() {
            for (row, sums) in extras.heatmap.iter_mut().zip(&tally.heatmap) {
                for (cell, n) in row.iter_mut().zip(sums) {
                    *cell += n;
                }
            }
            said.extend(tally.phrases);
            let longest = extras.streak.as_ref().map_or(0, |s| s.streak.days);
            if let Some(streak) = tally.streak.filter(|s| s.days > longest) {
                extras.streak = Some(SessionStreak {
                    username: tally.extras.username.clone(),
                    streak,
                });
            }
            extras.sessions.push(tally.extras);
        }
        let said: Vec<&str> = said.iter().map(String::as_str).collect();
        extras.phrases = phrase_list(&said, PHRASES);
        Ok(extras)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{MsgSpec, DAY, T0};
    use crate::report::tests::{dual, ids, phrases, session, world};

    /// 扩展统计中会话 `username` 的轮数：由账号所有者和由对方开始的。
    fn rounds(extras: &AnnualExtras, username: &str) -> Option<(i64, i64)> {
        let mut sessions = extras.sessions.iter();
        let session = sessions.find(|s| s.username == username)?;
        Some((session.initiated, session.received))
    }

    /// 有回复的统计的会话。
    fn replies(extras: &AnnualExtras) -> Vec<(&str, Replies)> {
        let sessions = extras.sessions.iter();
        sessions
            .filter_map(|s| Some((s.username.as_str(), s.replies?)))
            .collect()
    }

    /// 最长的连续天数：会话和天数。
    fn streak(extras: &AnnualExtras) -> Option<(&str, i64)> {
        let longest = extras.streak.as_ref()?;
        Some((&longest.username, longest.streak.days))
    }

    #[test]
    fn annual_extras_follow_the_service_layer_definitions() {
        let (_dir, a) = dual();
        let v = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, 0, 0)
            .unwrap();
        assert_eq!(v.heatmap.iter().flatten().sum::<i64>(), 10);
        assert_eq!(v.sessions.len(), 1);
        assert_eq!(rounds(&v, "wxid_pal"), Some((2, 2)));
        assert!(
            replies(&v).is_empty(),
            "3 replies is below the 10-reply floor"
        );
        assert_eq!(
            v.phrases,
            phrases(&[("ok", 3)]),
            "only my phrases, seen at least twice"
        );
        assert_eq!(streak(&v), Some(("wxid_pal", 3)));
        let days = &v.streak.as_ref().unwrap().streak;
        assert!(days.start < days.end);
        assert!(
            v.sessions.iter().all(|s| s.in_peak == 0),
            "no peak window asked for"
        );
        assert!(v.sessions.iter().all(|s| s.midnight <= 10));

        let peak = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, T0, T0 + 100)
            .unwrap();
        assert_eq!(peak.sessions[0].in_peak, 4);
        let ranged = a
            .annual_report_extras(&ids(&["wxid_pal"]), T0 + DAY, 0, 0, 0)
            .unwrap();
        assert_eq!(rounds(&ranged, "wxid_pal"), Some((1, 1)));
        let none = a
            .annual_report_extras(&ids(&["nobody"]), 0, 0, 0, 0)
            .unwrap();
        assert!(none.streak.is_none() && none.sessions.is_empty() && none.phrases.is_empty());
    }

    #[test]
    fn what_quotes_say_counts_as_phrases() {
        let quote = |id, who: &'static str, dt: i64, said: &str, quoted: &str| {
            let xml = format!(
                "<msg><appmsg><title>{said}</title><type>57</type><refermsg><type>1</type>\
                 <content>{quoted}</content></refermsg></appmsg></msg>"
            );
            MsgSpec::text(id, who, T0 + dt, &xml).of_type(QUOTE)
        };
        let long = "长".repeat(LONGEST_TEXT);
        let (_dir, a) = world(
            "quotes",
            &[session("wxid_pal")],
            &[(
                "wxid_pal",
                vec![
                    MsgSpec::text(1, "wxid_pal", T0, "吃了吗"),
                    // 依次是扫描能读的、压缩的和长于扫描解密范围的：后两条改用 SQL 读取
                    quote(2, "wxid_me", 10, "吃过了", "吃了吗"),
                    quote(3, "wxid_me", 20, "吃过了", "吃了吗").compressed(),
                    quote(4, "wxid_me", 30, "吃过了", &long),
                    quote(5, "wxid_pal", 40, "好的呀", "吃过了"),
                    quote(6, "wxid_pal", 50, "好的呀", "吃过了"),
                ],
            )],
        );
        let mine = phrases(&[("吃过了", 3)]);
        let extras = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, 0, 0)
            .unwrap();
        assert_eq!(extras.phrases, mine, "my replies, not the quoted messages");
        let dual = a.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(dual.my_phrases, mine);
        assert_eq!(dual.friend_phrases, phrases(&[("好的呀", 2)]));
        assert_eq!(dual.words, 3, "only text messages count their words");
    }

    #[test]
    fn annual_extras_response_needs_ten_replies_and_streak_ties_go_to_the_first_session() {
        let mut quick = Vec::new();
        for i in 0..10 {
            quick.push(MsgSpec::text(
                i * 2 + 1,
                "wxid_fast",
                T0 + i * 7_200,
                "ping",
            ));
            quick.push(MsgSpec::text(
                i * 2 + 2,
                "wxid_me",
                T0 + i * 7_200 + 30,
                "pong",
            ));
        }
        let (_dir, a) = world(
            "annual-response",
            &[session("wxid_fast"), session("wxid_slow")],
            &[
                ("wxid_fast", quick),
                (
                    "wxid_slow",
                    vec![
                        MsgSpec::text(1, "wxid_slow", T0, "hi"),
                        MsgSpec::text(2, "wxid_me", T0 + 20, "yo"),
                        MsgSpec::text(3, "wxid_slow", T0 + DAY, "again"),
                    ],
                ),
            ],
        );
        let v = a
            .annual_report_extras(&ids(&["wxid_slow", "wxid_fast"]), 0, 0, 0, 0)
            .unwrap();
        let fast = Replies {
            count: 10,
            seconds: 300,
        };
        assert_eq!(replies(&v), [("wxid_fast", fast)]);
        assert!((fast.average() - 30.0).abs() < f64::EPSILON);
        assert_eq!(rounds(&v, "wxid_fast"), Some((0, 10)));
        // wxid_slow 跨 2 天；wxid_fast 最多跨 2 天（18 小时），而 slow 排在前面，所以取 slow
        assert_eq!(streak(&v), Some(("wxid_slow", 2)));
        let tie = a
            .annual_report_extras(&ids(&["wxid_fast", "wxid_slow"]), 0, T0 + 2 * 3_600, 0, 0)
            .unwrap();
        assert_eq!(
            streak(&tie).map(|s| s.0),
            Some("wxid_fast"),
            "a tie keeps the first session"
        );
    }

    #[test]
    fn annual_stats_add_month_of_year_counts_per_session() {
        let (_dir, a) = dual();
        let v = a.annual_report_stats(&ids(&["wxid_pal"]), 0, 0).unwrap();
        let plain = a.aggregate_stats(&ids(&["wxid_pal"]), 0, 0).unwrap();
        assert_eq!(v.total, plain.total);
        assert!(
            plain.sessions[0].months.is_none(),
            "the plain aggregate keeps its shape"
        );
        let pal = &v.sessions[0];
        assert_eq!(pal.username, "wxid_pal");
        let months = pal.months.unwrap();
        assert_eq!(months.iter().sum::<i64>(), 10, "{months:?}");
        assert_eq!((pal.count.sent, pal.count.received()), (5, 5));
    }
}
