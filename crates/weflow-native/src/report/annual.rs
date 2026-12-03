//! 年度报告的扩展统计（[`Account::annual_report_extras`]）：与业务层的游标扫描定义相同，所以两条路径得出的数字相同。

use std::collections::HashMap;

use anyhow::Result;
use serde_json::{json, Map, Value};

use super::{int, is_phrase, phrase_list, text, typed_text, Msg, Placed, GAP, MAX_RESPONSE, TEXT};
use crate::db::Account;
use crate::msg::MsgTable;
use crate::msg_row::sort_key;
use crate::quote::{reply_text, QUOTE};

/// [`Account::extras_messages`] 在页内解密的文字的最大长度，更长的改用 SQL 读取。
const LONGEST_TEXT: usize = 4096;

/// 年度报告的扩展统计从一个会话的消息中取得的数据（见 [`Account::annual_report_extras`]）。
struct SessionExtras {
    /// 星期（周一在前）× 小时。
    heatmap: [[i64; 24]; 7],
    night: i64,
    initiated: i64,
    received: i64,
    /// 账号所有者的回复次数，以及这些回复总共用的秒数。
    replies: usize,
    reply_seconds: i64,
    in_peak: i64,
    /// 账号所有者的常用语候选，按消息的顺序。
    phrases: Vec<String>,
    /// 最长的连续天数，以及它的第一天和最后一天。
    best: i64,
    best_start: String,
    best_end: String,
}

impl SessionExtras {
    /// 按顺序汇总一个会话的消息；会话没有消息时为 `None`。
    fn of(msgs: impl Iterator<Item = Msg>, peak_begin: i64, peak_end: i64) -> Option<Self> {
        let mut e = Self {
            heatmap: [[0; 24]; 7],
            night: 0,
            initiated: 0,
            received: 0,
            replies: 0,
            reply_seconds: 0,
            in_peak: 0,
            phrases: Vec::new(),
            best: 0,
            best_start: String::new(),
            best_end: String::new(),
        };
        let mut any = false;
        let mut last: Option<(i64, bool)> = None;
        let (mut last_day, mut run, mut run_start) = (None::<i64>, 0i64, String::new());
        for m in msgs {
            any = true;
            e.heatmap[m.weekday_mon][m.hour] += 1;
            if m.hour < 6 {
                e.night += 1;
            }
            if peak_begin > 0 && peak_end > 0 && m.time >= peak_begin && m.time <= peak_end {
                e.in_peak += 1;
            }
            match last {
                Some((t, was_mine)) if m.time - t <= GAP => {
                    if !was_mine && m.mine && m.time - t > 0 && m.time - t < MAX_RESPONSE {
                        e.replies += 1;
                        e.reply_seconds += m.time - t;
                    }
                }
                _ => {
                    if m.mine {
                        e.initiated += 1;
                    } else {
                        e.received += 1;
                    }
                }
            }
            last = Some((m.time, m.mine));
            if matches!(m.kind, TEXT | QUOTE) && m.mine {
                let t = m.content.trim();
                if is_phrase(t) {
                    e.phrases.push(t.to_string());
                }
            }
            if last_day != Some(m.day_no) {
                if last_day.is_some_and(|l| m.day_no - l == 1) {
                    run += 1;
                } else {
                    run = 1;
                    run_start = m.day.clone();
                }
                if run > e.best {
                    (e.best, e.best_start, e.best_end) = (run, run_start.clone(), m.day.clone());
                }
                last_day = Some(m.day_no);
            }
        }
        any.then_some(e)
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
            key: (i64, i64, i64),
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
            for r in self.query(&t.db, &sql, &[])? {
                texts.insert(int(&r, "l"), text(&r, "c"));
            }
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

    /// `session_ids` 在 `[begin, end]` 之内的年度报告扩展统计：`heatmap`（星期 × 小时，周一在前）、
    /// `midnight`（每个会话 00:00 到 05:59 的消息数）、`conversation`（每个会话的 `initiated` 和 `received`）、
    /// `response`（账号所有者的回复，只算至少有 10 次回复的会话）、
    /// `peakDay`（每个会话在 `[peak_begin, peak_end]` 之内的消息数）、`topPhrases`（账号所有者的常用语，最多 32 条），
    /// 以及 `streak`（一个会话中连续有消息的最长天数；天数相同时取排在前面的会话）。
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
    ) -> Result<Value> {
        /// 会话中账号所有者的回复至少要有这么多次，才计入回复的统计。
        const MIN_REPLIES: usize = 10;
        const PHRASES: usize = 32;
        let mut heatmap = vec![vec![0i64; 24]; 7];
        let (mut midnight, mut conversation, mut response, mut peak) =
            (Map::new(), Map::new(), Map::new(), Map::new());
        let mut my_texts: Vec<String> = Vec::new();
        let mut streak: Option<(String, i64, String, String)> = None;
        let tables = self.message_tables_of(session_ids)?;
        let mine = self.my_ids_of(tables.iter().flatten())?;
        // 每个会话在各自的线程上读取并汇总：内存里只留下汇总的结果
        let sessions: Vec<(&String, &Vec<MsgTable>)> = session_ids.iter().zip(&tables).collect();
        let summed = crate::stats::each_table(&sessions, |(_, ts)| {
            let mut placed: Vec<Placed> = Vec::new();
            for t in *ts {
                placed.extend(self.extras_messages(t, &mine[&t.db], begin, end)?);
            }
            placed.sort_by_key(|a| a.0);
            Ok(SessionExtras::of(
                placed.into_iter().map(|(_, m)| m),
                peak_begin,
                peak_end,
            ))
        })?;
        for ((sid, _), e) in sessions.iter().zip(summed) {
            let Some(e) = e else { continue };
            for (row, sums) in heatmap.iter_mut().zip(&e.heatmap) {
                for (cell, n) in row.iter_mut().zip(sums) {
                    *cell += n;
                }
            }
            my_texts.extend(e.phrases);
            if e.night > 0 {
                midnight.insert((*sid).clone(), json!(e.night));
            }
            conversation.insert(
                (*sid).clone(),
                json!({ "initiated": e.initiated, "received": e.received }),
            );
            if e.replies >= MIN_REPLIES {
                #[expect(clippy::cast_precision_loss, reason = "秒数和回复次数，远小于 2^53")]
                let avg = e.reply_seconds as f64 / e.replies as f64;
                response.insert((*sid).clone(), json!({ "count": e.replies, "avg": avg }));
            }
            if e.in_peak > 0 {
                peak.insert((*sid).clone(), json!(e.in_peak));
            }
            if e.best > streak.as_ref().map_or(0, |s| s.1) {
                streak = Some(((*sid).clone(), e.best, e.best_start, e.best_end));
            }
        }
        let refs: Vec<&str> = my_texts.iter().map(String::as_str).collect();
        let mut out = json!({
            "heatmap": heatmap, "midnight": midnight, "conversation": conversation, "response": response,
            "peakDay": peak, "topPhrases": phrase_list(&refs, PHRASES),
        });
        if let Some((sid, days, start, end)) = streak {
            out["streak"] =
                json!({ "sessionId": sid, "days": days, "startDate": start, "endDate": end });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{MsgSpec, DAY, T0};
    use crate::report::tests::{dual, ids, session, world};

    #[test]
    fn annual_extras_follow_the_service_layer_definitions() {
        let (_dir, a) = dual();
        let v = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, 0, 0)
            .unwrap();
        let heat: i64 = v["heatmap"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|r| r.as_array().unwrap())
            .map(|n| n.as_i64().unwrap())
            .sum();
        assert_eq!((v["heatmap"].as_array().unwrap().len(), heat), (7, 10));
        assert_eq!(
            v["conversation"],
            json!({"wxid_pal": {"initiated": 2, "received": 2}})
        );
        assert_eq!(
            v["response"],
            json!({}),
            "3 replies is below the 10-reply floor"
        );
        assert_eq!(
            v["topPhrases"],
            json!([{"phrase": "ok", "count": 3}]),
            "only my phrases, seen at least twice"
        );
        assert_eq!(
            (
                v["streak"]["sessionId"].clone(),
                v["streak"]["days"].clone()
            ),
            (json!("wxid_pal"), json!(3))
        );
        assert!(
            v["streak"]["startDate"].as_str().unwrap() < v["streak"]["endDate"].as_str().unwrap()
        );
        assert_eq!(v["peakDay"], json!({}), "no peak window asked for");
        assert!(v["midnight"]
            .as_object()
            .unwrap()
            .values()
            .all(|n| n.as_i64().unwrap() <= 10));

        let peak = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, T0, T0 + 100)
            .unwrap();
        assert_eq!(peak["peakDay"], json!({"wxid_pal": 4}));
        let ranged = a
            .annual_report_extras(&ids(&["wxid_pal"]), T0 + DAY, 0, 0, 0)
            .unwrap();
        assert_eq!(
            ranged["conversation"],
            json!({"wxid_pal": {"initiated": 1, "received": 1}})
        );
        let none = a
            .annual_report_extras(&ids(&["nobody"]), 0, 0, 0, 0)
            .unwrap();
        assert!(
            none.get("streak").is_none()
                && none["conversation"] == json!({})
                && none["topPhrases"] == json!([])
        );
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
        let mine = json!([{"phrase": "吃过了", "count": 3}]);
        let extras = a
            .annual_report_extras(&ids(&["wxid_pal"]), 0, 0, 0, 0)
            .unwrap();
        assert_eq!(
            extras["topPhrases"], mine,
            "my replies, not the quoted messages"
        );
        let dual = a.dual_report_stats("wxid_pal", 0, 0).unwrap();
        assert_eq!(dual["myPhrases"], mine);
        assert_eq!(
            dual["friendPhrases"],
            json!([{"phrase": "好的呀", "count": 2}])
        );
        assert_eq!(
            dual["counts"]["words"], 3,
            "only text messages count their words"
        );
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
        assert_eq!(
            v["response"],
            json!({"wxid_fast": {"count": 10, "avg": 30.0}})
        );
        assert_eq!(
            v["conversation"]["wxid_fast"],
            json!({"initiated": 0, "received": 10})
        );
        // wxid_slow 跨 2 天；wxid_fast 最多跨 2 天（18 小时），而 slow 排在前面，所以取 slow
        assert_eq!(
            (
                v["streak"]["sessionId"].clone(),
                v["streak"]["days"].clone()
            ),
            (json!("wxid_slow"), json!(2))
        );
        let tie = a
            .annual_report_extras(&ids(&["wxid_fast", "wxid_slow"]), 0, T0 + 2 * 3_600, 0, 0)
            .unwrap();
        assert_eq!(
            tie["streak"]["sessionId"], "wxid_fast",
            "a tie keeps the first session"
        );
    }

    #[test]
    fn annual_stats_add_month_of_year_counts_per_session() {
        let (_dir, a) = dual();
        let v = a.annual_report_stats(&ids(&["wxid_pal"]), 0, 0).unwrap();
        let plain = a.aggregate_stats(&ids(&["wxid_pal"]), 0, 0).unwrap();
        assert_eq!(v["total"], plain["total"]);
        assert!(
            plain["sessions"]["wxid_pal"].get("monthly").is_none(),
            "the plain aggregate keeps its shape"
        );
        let monthly = v["sessions"]["wxid_pal"]["monthly"].as_object().unwrap();
        assert!(
            monthly
                .keys()
                .all(|k| (1..=12).contains(&k.parse::<i64>().unwrap())),
            "{monthly:?}"
        );
        assert_eq!(
            monthly.values().map(|n| n.as_i64().unwrap()).sum::<i64>(),
            10
        );
        assert_eq!(
            (
                v["sessions"]["wxid_pal"]["sent"].clone(),
                v["sessions"]["wxid_pal"]["received"].clone()
            ),
            (json!(5), json!(5))
        );
    }
}
