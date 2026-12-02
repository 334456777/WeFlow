//! 年度报告。

use std::collections::HashMap;

use chrono::{Datelike, Local, TimeZone, Timelike};
use indexmap::IndexMap;
use serde_json::{Map, Value};

use super::{
    checked_year, fnum, from_native, local_ts, num, parse_local_day, year_range, ymd, DayStreak,
};
use crate::contract::{
    ActivityHeatmap, AnnualReport, AnnualSnsStats, CoreFriend, FriendCount, LongestStreak,
    LostFriend, MidnightKing, MonthlyTopFriend, MutualFriend, PeakDay, PhraseCount, ResponseSpeed,
    SocialInitiative,
};
use crate::error::{AppError, AppResult};
use crate::message::transfer::is_same_wxid;
use crate::num::{count_f64, i64_f64};
use crate::services::{normalize_range, normalize_timestamp, ServiceHub};
use weflow_native::msg::Order;
use weflow_native::msg_row::Columns;
use weflow_native::quote::{reply_text, QUOTE};
use weflow_native::wcdb::Databases;

const CONVERSATION_GAP: i64 = 3600;

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// `sender` 是否是账号自己：按数据库层的规则（[`is_same_wxid`]）与配置的 wxid 或它的裸 wxid 比较。
fn sent_by_me(sender: &str, raw_wxid: &str, cleaned: &str) -> bool {
    is_same_wxid(sender, raw_wxid) || is_same_wxid(sender, cleaned)
}

impl ServiceHub {
    /// `year` 年的年度报告（`0` 为所有年份）。
    ///
    /// # Errors
    /// `year` 既不是 `0`（所有年份）也不是 1970 到 2100 之间的年份时返回 `invalid_arguments`；
    /// 账号没有配置好时返回配置错误，读取数据库或统计失败时返回数据库层的错误；
    /// 没有私聊会话，或数据库层的回答不符合契约类型时返回运行时错误。
    pub fn report_annual(&self, year: i32) -> AppResult<AnnualReport> {
        let year = checked_year(year)?;
        self.emit_progress("annual-report", "connecting…", 5, 100);
        let (wcdb, cleaned, raw_wxid) = self.report_connect()?;
        // 报告依次读会话、消息、朋友圈和联系人
        wcdb.prefetch(&[
            Databases::Sessions,
            Databases::Messages,
            Databases::Moments,
            Databases::Contacts,
        ])
        .map_err(AppError::from_native)?;
        let sessions = self.report_private_sessions(&wcdb, &cleaned);
        if sessions.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        let is_all = year == 0;
        let (start, end) = year_range(year);
        let now = Local::now();

        let (nb, ne) = normalize_range(start, end);
        let d = wcdb
            .annual_report_stats(&sessions, nb, ne)
            .or_else(|_| self.aggregate_for_reports(&wcdb, &sessions, start, end))
            .map_err(|e| AppError::native(format!("base statistics failed: {e}")))?;
        let total_messages = num(&d["total"]);

        let mut contact_stats: Vec<(String, i64, i64)> = Vec::new(); // 会话 ID、发出、收到
        let mut monthly_stats: Vec<(String, HashMap<i64, i64>)> = Vec::new();
        if let Some(ss) = d.get("sessions").and_then(Value::as_object) {
            for (sid, stat) in ss {
                contact_stats.push((sid.clone(), num(&stat["sent"]), num(&stat["received"])));
                let m: HashMap<i64, i64> = stat
                    .get("monthly")
                    .and_then(Value::as_object)
                    .map(|o| {
                        o.iter()
                            .map(|(k, v)| (crate::api::js_parse_int(k).unwrap_or(0), num(v)))
                            .collect()
                    })
                    .unwrap_or_default();
                monthly_stats.push((sid.clone(), m));
            }
        }
        let mut daily_stats: Vec<(String, i64)> = Vec::new();
        let (mut peak_day_key, mut peak_day_count) = (String::new(), 0i64);
        if let Some(days) = d.get("daily").and_then(Value::as_object) {
            for (day, c) in days {
                let c = num(c);
                daily_stats.push((day.clone(), c));
                if c > peak_day_count {
                    peak_day_count = c;
                    peak_day_key = day.clone();
                }
            }
        }
        let mut heatmap = vec![vec![0i64; 24]; 7];
        let mut midnight_stats: IndexMap<String, i64> = IndexMap::new();
        let mut daily_contact: HashMap<String, IndexMap<String, i64>> = HashMap::new();
        let mut conversation: IndexMap<String, (i64, i64)> = IndexMap::new();
        let mut response_sql: Option<Map<String, Value>> = None;
        let mut top_phrases_sql: Option<Vec<PhraseCount>> = None;
        let (mut streak_sid, mut streak_days) = (String::new(), 0i64);
        let (mut streak_start, mut streak_end): (
            Option<chrono::DateTime<Local>>,
            Option<chrono::DateTime<Local>>,
        ) = (None, None);
        let mut streak_done = false;
        let mut use_sql_extras = false;

        let (peak_begin, peak_end) = if peak_day_key.is_empty() {
            (0, 0)
        } else {
            match parse_local_day(&peak_day_key) {
                Some(d) => (d.timestamp(), d.timestamp() + 24 * 3600 - 1),
                None => (0, 0),
            }
        };
        self.emit_progress("annual-report", "loading extended statistics…", 30, 100);
        let (eb, ee) = normalize_range(start, end);
        let extras = wcdb.annual_report_extras(
            &sessions,
            eb,
            ee,
            normalize_timestamp(peak_begin),
            normalize_timestamp(peak_end),
        );
        if let Ok(mut ex) = extras {
            if let Some(hm) = ex
                .get("heatmap")
                .and_then(Value::as_array)
                .filter(|h| h.len() == 7)
            {
                for (w, row) in hm.iter().enumerate() {
                    if let Some(row) = row.as_array() {
                        for (h, cell) in heatmap[w].iter_mut().enumerate() {
                            *cell = row.get(h).map(num).unwrap_or(0);
                        }
                    }
                }
            }
            if let Some(m) = ex.get("midnight").and_then(Value::as_object) {
                for (sid, c) in m {
                    midnight_stats.insert(sid.clone(), num(c));
                }
            }
            if let Some(c) = ex.get("conversation").and_then(Value::as_object) {
                for (sid, st) in c {
                    conversation.insert(sid.clone(), (num(&st["initiated"]), num(&st["received"])));
                }
            }
            response_sql = match ex.get_mut("response").map(Value::take) {
                Some(Value::Object(m)) => Some(m),
                _ => None,
            };
            if let (false, Some(p)) = (
                peak_day_key.is_empty(),
                ex.get("peakDay").and_then(Value::as_object),
            ) {
                let m: IndexMap<String, i64> = p.iter().map(|(k, v)| (k.clone(), num(v))).collect();
                if !m.is_empty() {
                    daily_contact.insert(peak_day_key.clone(), m);
                }
            }
            top_phrases_sql =
                from_native::<Vec<PhraseCount>>(&mut ex, "topPhrases")?.filter(|p| !p.is_empty());
            if let Some(s) = ex.get("streak") {
                let sid = s.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let days = num(&s["days"]);
                if !sid.is_empty() && days > 0 {
                    streak_sid = sid.to_string();
                    streak_days = days;
                    streak_start = s
                        .get("startDate")
                        .and_then(Value::as_str)
                        .and_then(parse_local_day);
                    streak_end = s
                        .get("endDate")
                        .and_then(Value::as_str)
                        .and_then(parse_local_day);
                    if streak_start.is_some() && streak_end.is_some() {
                        streak_done = true;
                    }
                }
            }
            use_sql_extras = true;
        }

        // 逐条读取的后备方式所用的对话、回复和常用语的状态
        let mut response_times: IndexMap<String, Vec<i64>> = IndexMap::new();
        let mut phrase_count: HashMap<String, i64> = HashMap::new();
        let mut phrase_order: Vec<String> = Vec::new();
        if !use_sql_extras {
            let mut last_message: HashMap<String, (i64, bool)> = HashMap::new();
            for (i, sid) in sessions.iter().enumerate() {
                let Ok(cursor) = wcdb.open_message_cursor(
                    sid,
                    1000,
                    Order::OldestFirst,
                    crate::num::saturating_i32(start.max(0)),
                    crate::num::saturating_i32(end.max(0)),
                    Columns::Lite,
                ) else {
                    continue;
                };
                let mut streak = DayStreak::default();
                loop {
                    let Ok((rows, more)) = wcdb.fetch_message_batch(cursor) else {
                        break;
                    };
                    for row in &rows {
                        let create_time = row.create_time.unwrap_or(0);
                        if create_time == 0 {
                            continue;
                        }
                        let sent = row.is_send
                            || sent_by_me(row.sender.as_deref().unwrap_or(""), &raw_wxid, &cleaned);
                        let local_type = if row.local_type == 0 {
                            1
                        } else {
                            row.local_type
                        };
                        let conv = conversation.entry(sid.clone()).or_insert((0, 0));
                        match last_message.get(sid) {
                            Some(&(t, was_sent)) if create_time - t <= CONVERSATION_GAP => {
                                if was_sent != sent && sent && !was_sent {
                                    let rt = create_time - t;
                                    if rt > 0 && rt < 86400 {
                                        response_times.entry(sid.clone()).or_default().push(rt);
                                    }
                                }
                            }
                            _ => {
                                if sent {
                                    conv.0 += 1;
                                } else {
                                    conv.1 += 1;
                                }
                            }
                        }
                        last_message.insert(sid.clone(), (create_time, sent));
                        if (local_type == 1 || local_type == QUOTE) && sent {
                            // 引用消息的内容是它的 appmsg 的 XML：说的话在它的标题里
                            let text = if local_type == QUOTE {
                                reply_text(&row.content)
                            } else {
                                row.content.trim().to_string()
                            };
                            let n = text.chars().count();
                            if (2..=20).contains(&n)
                                && !text.contains("http")
                                && !text.contains('<')
                                && !text.starts_with('[')
                            {
                                let e = phrase_count.entry(text.clone()).or_insert(0);
                                if *e == 0 {
                                    phrase_order.push(text);
                                }
                                *e += 1;
                            }
                        }
                        let Some(dt) = Local.timestamp_opt(create_time, 0).single() else {
                            continue;
                        };
                        let wd = dt.weekday().num_days_from_monday() as usize;
                        heatmap[wd][dt.hour() as usize] += 1;
                        streak.see(dt);
                        if dt.hour() < 6 {
                            *midnight_stats.entry(sid.clone()).or_insert(0) += 1;
                        }
                        if !peak_day_key.is_empty() && ymd(dt) == peak_day_key {
                            *daily_contact
                                .entry(peak_day_key.clone())
                                .or_default()
                                .entry(sid.clone())
                                .or_insert(0) += 1;
                        }
                    }
                    if !more {
                        break;
                    }
                }
                let _ = wcdb.close_message_cursor(cursor);
                if streak.longest > streak_days {
                    streak_days = streak.longest;
                    streak_sid = sid.clone();
                    streak_start = streak.longest_start;
                    streak_end = streak.longest_end;
                }
                self.emit_progress("annual-report", "analysing chats…", i + 1, sessions.len());
            }
            streak_done = true;
        }
        if !streak_done {
            // 逐条读取，计算最长的连续聊天天数
            for sid in &sessions {
                let Ok(cursor) = wcdb.open_message_cursor(
                    sid,
                    2000,
                    Order::OldestFirst,
                    crate::num::saturating_i32(start.max(0)),
                    crate::num::saturating_i32(end.max(0)),
                    Columns::Lite,
                ) else {
                    continue;
                };
                let mut streak = DayStreak::default();
                loop {
                    let Ok((rows, more)) = wcdb.fetch_message_batch(cursor) else {
                        break;
                    };
                    for row in &rows {
                        let ct = row.create_time.unwrap_or(0);
                        if ct == 0 {
                            continue;
                        }
                        if let Some(dt) = Local.timestamp_opt(ct, 0).single() {
                            streak.see(dt);
                        }
                    }
                    if !more {
                        break;
                    }
                }
                let _ = wcdb.close_message_cursor(cursor);
                if streak.longest > streak_days {
                    streak_days = streak.longest;
                    streak_sid = sid.clone();
                    streak_start = streak.longest_start;
                    streak_end = streak.longest_end;
                }
            }
        }

        // 朋友圈
        self.emit_progress("annual-report", "analysing Moments…", 75, 100);
        let mut sns_stats: Option<AnnualSnsStats> = None;
        let (sb, se) = if is_all {
            (0, now.timestamp())
        } else {
            (start, end)
        };
        if let Ok(sd) = wcdb.sns_annual_stats(
            crate::num::saturating_i32(sb.max(0)),
            crate::num::saturating_i32(se.max(0)),
        ) {
            if sd.is_object() {
                let listed = |key: &str| -> Vec<(String, i64)> {
                    sd.get(key)
                        .and_then(Value::as_array)
                        .map(|a| a.as_slice())
                        .unwrap_or(&[])
                        .iter()
                        .map(|u| {
                            let name = u.get("username").and_then(Value::as_str).unwrap_or("");
                            (name.to_string(), num(&u["count"]))
                        })
                        .collect()
                };
                let (likers, liked) = (listed("topLikers"), listed("topLiked"));
                let mut users: Vec<String> = Vec::new();
                for (n, _) in likers.iter().chain(&liked) {
                    if !n.is_empty() && !users.contains(n) {
                        users.push(n.clone());
                    }
                }
                let (names, avatars) = self.names_and_avatars(&wcdb, &users);
                let enrich = |list: Vec<(String, i64)>| -> Vec<FriendCount> {
                    list.into_iter()
                        .map(|(username, count)| FriendCount {
                            display_name: names
                                .get(&username)
                                .filter(|n| !n.is_empty())
                                .cloned()
                                .unwrap_or_else(|| username.clone()),
                            avatar_url: avatars.get(&username).cloned(),
                            username,
                            count,
                        })
                        .collect()
                };
                let type_counts = sd
                    .get("typeCounts")
                    .and_then(Value::as_object)
                    .map(|t| t.iter().map(|(k, v)| (k.clone(), num(v))).collect());
                sns_stats = Some(AnnualSnsStats {
                    total_posts: num(&sd["totalPosts"]),
                    type_counts,
                    top_likers: enrich(likers),
                    top_liked: enrich(liked),
                });
            }
        }
        // 所有年份时按账号 ID 再数一次自己的动态（`my_posts`），不取所有人的 `total_posts`
        if is_all && sns_stats.as_ref().is_none_or(|s| s.total_posts <= 0) {
            let id = if cleaned.is_empty() {
                &raw_wxid
            } else {
                &cleaned
            };
            if let Ok(st) = wcdb.sns_export_stats(Some(id)) {
                let total_posts = num(&st["my_posts"]).max(0);
                sns_stats = Some(match sns_stats {
                    Some(s) => AnnualSnsStats { total_posts, ..s },
                    None => AnnualSnsStats {
                        total_posts,
                        type_counts: None,
                        top_likers: Vec::new(),
                        top_liked: Vec::new(),
                    },
                });
            }
        }

        // 联系人信息
        self.emit_progress("annual-report", "collecting contact info…", 85, 100);
        let contact_ids: Vec<String> = contact_stats.iter().map(|c| c.0.clone()).collect();
        let (names, avatars) = self.names_and_avatars(&wcdb, &contact_ids);
        let info = |sid: &str| -> (String, Option<String>) {
            (
                names
                    .get(sid)
                    .filter(|n| !n.is_empty())
                    .cloned()
                    .unwrap_or_else(|| sid.to_string()),
                avatars.get(sid).cloned(),
            )
        };
        let self_avatar = {
            let list = vec![raw_wxid.clone(), cleaned.clone()];
            wcdb.avatar_urls(&list).ok().and_then(|m| {
                m.get(&raw_wxid)
                    .or_else(|| m.get(&cleaned))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        };

        let mut core: Vec<(String, i64, i64)> = contact_stats.clone();
        core.sort_by_key(|a| std::cmp::Reverse(a.1 + a.2));
        let core_friends: Vec<CoreFriend> = core
            .iter()
            .take(3)
            .map(|(sid, sent, recv)| {
                let (display_name, avatar_url) = info(sid);
                CoreFriend {
                    username: sid.clone(),
                    display_name,
                    avatar_url,
                    message_count: sent + recv,
                    sent_count: *sent,
                    received_count: *recv,
                }
            })
            .collect();

        let monthly_top: Vec<MonthlyTopFriend> = (1..=12i64)
            .map(|month| {
                let (mut max_count, mut top) = (0i64, String::new());
                for (sid, m) in &monthly_stats {
                    let c = m.get(&month).copied().unwrap_or(0);
                    if c > max_count {
                        max_count = c;
                        top = sid.clone();
                    }
                }
                let (display_name, avatar_url) = if top.is_empty() {
                    ("暂无".to_string(), None)
                } else {
                    info(&top)
                };
                MonthlyTopFriend {
                    month,
                    display_name,
                    avatar_url,
                    message_count: max_count,
                }
            })
            .collect();

        let mut peak_day = None;
        let mut max_day = 0i64;
        for (day, count) in &daily_stats {
            if *count > max_day {
                max_day = *count;
                let (mut top_friend, mut top_count) = (String::new(), 0i64);
                if let Some(m) = daily_contact.get(day) {
                    // 这个表保持读取会话的顺序，所以次数相同时保留先读到的好友
                    for (sid, c) in m {
                        if *c > top_count {
                            top_count = *c;
                            top_friend = info(sid).0;
                        }
                    }
                }
                peak_day = Some(PeakDay {
                    date: day.clone(),
                    message_count: *count,
                    top_friend,
                    top_friend_count: top_count,
                });
            }
        }

        let total_midnight: i64 = midnight_stats.values().sum();
        let midnight_king = if total_midnight > 0 {
            let (mut max_m, mut sid) = (0i64, String::new());
            for (s, c) in &midnight_stats {
                if *c > max_m {
                    max_m = *c;
                    sid = s.clone();
                }
            }
            Some(MidnightKing {
                display_name: info(&sid).0,
                count: max_m,
                percentage: round1(i64_f64(max_m) / i64_f64(total_midnight) * 100.0),
            })
        } else {
            None
        };

        let longest_streak = match (
            streak_sid.is_empty(),
            streak_days > 0,
            streak_start,
            streak_end,
        ) {
            (false, true, Some(s), Some(e)) => Some(LongestStreak {
                friend_name: info(&streak_sid).0,
                days: streak_days,
                start_date: ymd(s),
                end_date: ymd(e),
            }),
            _ => None,
        };

        let mut mutual = None;
        let mut best_diff = f64::INFINITY;
        for (sid, sent, recv) in &contact_stats {
            if *sent >= 50 && *recv >= 50 {
                let ratio = i64_f64(*sent) / i64_f64(*recv);
                let diff = (ratio - 1.0).abs();
                if diff < best_diff {
                    best_diff = diff;
                    let (display_name, avatar_url) = info(sid);
                    mutual = Some(MutualFriend {
                        display_name,
                        avatar_url,
                        sent_count: *sent,
                        received_count: *recv,
                        ratio: (ratio * 100.0).round() / 100.0,
                    });
                }
            }
        }

        let (mut total_init, mut total_recv, mut top_init_sid, mut top_init) =
            (0i64, 0i64, String::new(), 0i64);
        for (sid, (i, r)) in &conversation {
            total_init += i;
            total_recv += r;
            if *i > top_init {
                top_init = *i;
                top_init_sid = sid.clone();
            }
        }
        let total_conv = total_init + total_recv;
        let social = (total_conv > 0).then(|| SocialInitiative {
            initiated_chats: total_init,
            received_chats: total_recv,
            initiative_rate: round1(i64_f64(total_init) / i64_f64(total_conv) * 100.0),
            top_initiated_friend: (top_init > 0).then(|| info(&top_init_sid).0),
            top_initiated_count: (top_init > 0).then_some(top_init),
        });

        self.emit_progress("annual-report", "building report…", 95, 100);
        let response_speed = if let Some(resp) = response_sql.as_ref().filter(|r| !r.is_empty()) {
            let (mut sum, mut cnt, mut fastest_id, mut fastest) =
                (0.0f64, 0.0f64, String::new(), f64::INFINITY);
            for (sid, st) in resp {
                let (count, avg) = (fnum(&st["count"]), fnum(&st["avg"]));
                if count <= 0.0 || avg <= 0.0 {
                    continue;
                }
                sum += avg * count;
                cnt += count;
                if avg < fastest {
                    fastest = avg;
                    fastest_id = sid.clone();
                }
            }
            (cnt > 0.0).then(|| ResponseSpeed {
                avg_response_time: crate::num::saturating_i64((sum / cnt).round()),
                fastest_friend: info(&fastest_id).0,
                fastest_time: crate::num::saturating_i64(fastest.round()),
            })
        } else {
            let (mut all, mut fastest_id, mut fastest) =
                (Vec::<i64>::new(), String::new(), f64::INFINITY);
            for (sid, times) in &response_times {
                if times.len() >= 10 {
                    all.extend(times);
                    let avg = i64_f64(times.iter().sum::<i64>()) / count_f64(times.len());
                    if avg < fastest {
                        fastest = avg;
                        fastest_id = sid.clone();
                    }
                }
            }
            (!all.is_empty()).then(|| ResponseSpeed {
                avg_response_time: crate::num::saturating_i64(
                    (i64_f64(all.iter().sum::<i64>()) / count_f64(all.len())).round(),
                ),
                fastest_friend: info(&fastest_id).0,
                fastest_time: crate::num::saturating_i64(fastest.round()),
            })
        };

        let top_phrases: Vec<PhraseCount> = match top_phrases_sql {
            Some(p) if !p.is_empty() => p,
            _ => {
                let mut v: Vec<(String, i64)> = phrase_order
                    .iter()
                    .map(|k| (k.clone(), phrase_count[k]))
                    .filter(|(_, c)| *c >= 2)
                    .collect();
                v.sort_by_key(|a| std::cmp::Reverse(a.1));
                v.truncate(32);
                v.into_iter()
                    .map(|(phrase, count)| PhraseCount { phrase, count })
                    .collect()
            }
        };

        // 曾经亲密、后来很少联系的好友（`lost_friend`）
        let mut lost = None;
        let (mut max_early, mut best_early, mut best_late, mut best_sid, mut best_desc) =
            (80i64, 0i64, 0i64, String::new(), String::new());
        let current_year = now.year();
        let sums = |data: &Value, sid: &str| -> i64 {
            data.get("sessions")
                .and_then(|s| s.get(sid))
                .map(|s| num(&s["sent"]) + num(&s["received"]))
                .unwrap_or(0)
        };
        if is_all {
            let mut days: Vec<String> = d
                .get("daily")
                .and_then(Value::as_object)
                .map(|o| o.keys().cloned().collect())
                .unwrap_or_default();
            days.sort();
            if let [first_day, .., last_day] = days.as_slice() {
                let first = parse_local_day(first_day)
                    .map(|d| d.timestamp())
                    .unwrap_or(0);
                let last = parse_local_day(last_day)
                    .map(|d| d.timestamp())
                    .unwrap_or(0);
                let mid = (first + last).div_euclid(2);
                if let (Ok(e), Ok(l)) = (
                    self.aggregate_for_reports(&wcdb, &sessions, 0, mid),
                    self.aggregate_for_reports(&wcdb, &sessions, mid, 0),
                ) {
                    for sid in &sessions {
                        let (early, late) = (sums(&e, sid), sums(&l, sid));
                        if early > 100 && early > late * 5 && early > max_early {
                            (max_early, best_early, best_late, best_sid, best_desc) =
                                (early, early, late, sid.clone(), "这段时间以来".into());
                        }
                    }
                }
            }
        } else if year == current_year {
            let month_start = |back: i32| {
                let total = now.year() * 12 + now.month0().cast_signed() - back;
                local_ts(
                    total.div_euclid(12),
                    (total.rem_euclid(12) + 1) as u32,
                    1,
                    0,
                    0,
                    0,
                )
            };
            let (rolling_start, rolling_mid, rolling_end) =
                (month_start(11), month_start(5), now.timestamp());
            if let (Ok(e), Ok(l)) = (
                self.aggregate_for_reports(&wcdb, &sessions, rolling_start, rolling_mid - 1),
                self.aggregate_for_reports(&wcdb, &sessions, rolling_mid, rolling_end),
            ) {
                for sid in &sessions {
                    let (early, late) = (sums(&e, sid), sums(&l, sid));
                    if early > 80 && early > late * 5 && early > max_early {
                        (max_early, best_early, best_late, best_sid, best_desc) =
                            (early, early, late, sid.clone(), "去年的这个时候".into());
                    }
                }
            }
        } else if let Some(ss) = d.get("sessions").and_then(Value::as_object) {
            for (sid, stat) in ss {
                let monthly = stat.get("monthly");
                let m = |k: i64| {
                    monthly
                        .and_then(|m| m.get(k.to_string()))
                        .map(num)
                        .unwrap_or(0)
                };
                let early: i64 = (1..=6).map(m).sum();
                let late: i64 = (7..=12).map(m).sum();
                if early > 80 && early > late * 5 && early > max_early {
                    (max_early, best_early, best_late, best_sid, best_desc) =
                        (early, early, late, sid.clone(), format!("{year}年上半年"));
                }
            }
        }
        if !best_sid.is_empty() {
            let (display_name, avatar_url) = if contact_ids.contains(&best_sid) {
                info(&best_sid)
            } else {
                let (n, a) = self.names_and_avatars(&wcdb, std::slice::from_ref(&best_sid));
                (
                    n.get(&best_sid)
                        .filter(|x| !x.is_empty())
                        .cloned()
                        .unwrap_or_else(|| best_sid.clone()),
                    a.get(&best_sid).cloned(),
                )
            };
            lost = Some(LostFriend {
                username: best_sid,
                display_name,
                avatar_url,
                early_count: best_early,
                late_count: best_late,
                period_desc: best_desc,
            });
        }

        Ok(AnnualReport {
            year,
            total_messages,
            total_friends: contact_stats.len(),
            core_friends,
            monthly_top_friends: monthly_top,
            peak_day,
            longest_streak,
            activity_heatmap: ActivityHeatmap { data: heatmap },
            midnight_king,
            self_avatar_url: self_avatar,
            mutual_friend: mutual,
            social_initiative: social,
            response_speed,
            top_phrases,
            sns_stats,
            lost_friend: lost,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
