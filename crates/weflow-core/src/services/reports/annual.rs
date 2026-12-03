//! 年度报告：依次读出基本统计（[`BaseStats`]）、扩展统计（[`extras`]）、朋友圈和联系人的信息，
//! 再由每个小节的函数组成契约里的 [`AnnualReport`]。

use std::cmp::Reverse;
use std::collections::HashMap;

use chrono::{DateTime, Datelike, Local};
use serde_json::Value;
use weflow_native::wcdb::{Databases, Wcdb};

use super::{checked_year, local_ts, num, parse_local_day, year_range, ymd};
use crate::contract::{
    ActivityHeatmap, AnnualReport, AnnualSnsStats, CoreFriend, FriendCount, LongestStreak,
    LostFriend, MidnightKing, MonthlyTopFriend, MutualFriend, PeakDay, ResponseSpeed,
    SocialInitiative,
};
use crate::error::{AppError, AppResult};
use crate::num::{i64_f64, saturating_i32};
use crate::services::identity::read_or_absent;
use crate::services::{normalize_range, ServiceHub};
use extras::{annual_extras, Extras, Replies, Streak};

mod extras;

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// 报告的账号：名称（[`ServiceHub::own_account_name`]）和裸 wxid。
struct Owner {
    name: String,
    wxid: String,
}

/// 基本统计（`annual_report_stats`，或不分月份的 `aggregate_stats`）中年度报告用到的部分。
struct BaseStats {
    total: i64,
    /// 每个有消息的会话，按回答中的顺序。
    sessions: Vec<SessionCounts>,
    /// 每天（`YYYY-MM-DD`）的消息数，按回答中的顺序。
    daily: Vec<(String, i64)>,
}

/// 一个会话在基本统计中的消息数。
struct SessionCounts {
    id: String,
    sent: i64,
    received: i64,
    /// 一年中每个月（1 到 12，范围内各年相加）的消息数；`aggregate_stats` 的回答中没有。
    monthly: HashMap<i64, i64>,
}

impl SessionCounts {
    fn total(&self) -> i64 {
        self.sent + self.received
    }
}

impl BaseStats {
    /// 读数据库层的回答。
    fn from_native(answer: &Value) -> Self {
        let monthly = |stat: &Value| -> HashMap<i64, i64> {
            stat.get("monthly")
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .map(|(k, v)| (crate::api::js_parse_int(k).unwrap_or(0), num(v)))
                        .collect()
                })
                .unwrap_or_default()
        };
        let sessions = answer
            .get("sessions")
            .and_then(Value::as_object)
            .map(|ss| {
                ss.iter()
                    .map(|(sid, stat)| SessionCounts {
                        id: sid.clone(),
                        sent: num(&stat["sent"]),
                        received: num(&stat["received"]),
                        monthly: monthly(stat),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let daily = answer
            .get("daily")
            .and_then(Value::as_object)
            .map(|days| days.iter().map(|(day, c)| (day.clone(), num(c))).collect())
            .unwrap_or_default();
        Self {
            total: num(&answer["total"]),
            sessions,
            daily,
        }
    }

    /// 消息最多的一天和它的消息数；几天一样多时取先出现的，没有消息时为 `None`。
    fn peak_day(&self) -> Option<(&str, i64)> {
        let mut peak: Option<(&str, i64)> = None;
        for (day, count) in &self.daily {
            if *count > peak.map_or(0, |p| p.1) {
                peak = Some((day, *count));
            }
        }
        peak
    }

    fn session_ids(&self) -> Vec<String> {
        self.sessions.iter().map(|s| s.id.clone()).collect()
    }

    /// 每个会话的消息数。
    fn totals(&self) -> HashMap<&str, i64> {
        self.sessions
            .iter()
            .map(|s| (s.id.as_str(), s.total()))
            .collect()
    }
}

/// 联系人的显示名和头像（[`ServiceHub::report_contacts`]）。
struct Contacts {
    names: HashMap<String, String>,
    avatars: HashMap<String, String>,
}

impl Contacts {
    /// `username` 的显示名；没有时用用户名本身。
    fn name(&self, username: &str) -> String {
        self.names
            .get(username)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| username.to_string())
    }

    fn avatar(&self, username: &str) -> Option<String> {
        self.avatars.get(username).cloned()
    }
}

/// 渐行渐远的好友：前一段和后一段时间的消息数。
struct Drift {
    username: String,
    early: i64,
    late: i64,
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
        let (wcdb, wxid, name) = self.report_connect()?;
        let owner = Owner { name, wxid };
        // 报告依次读会话、消息、朋友圈和联系人
        wcdb.prefetch(&[
            Databases::Sessions,
            Databases::Messages,
            Databases::Moments,
            Databases::Contacts,
        ])
        .map_err(AppError::from_native)?;
        let sessions = self.report_private_sessions(&wcdb, &owner.name)?;
        if sessions.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        let span = year_range(year);
        let now = Local::now();

        let base = self.annual_base_stats(&wcdb, &sessions, span)?;
        let peak = base.peak_day().map_or("", |(day, _)| day);
        self.emit_progress("annual-report", "loading extended statistics…", 30, 100);
        let extras = annual_extras(&wcdb, &sessions, span, peak, &owner, |n| {
            self.emit_progress("annual-report", "analysing chats…", n, sessions.len());
        })?;
        self.emit_progress("annual-report", "analysing Moments…", 75, 100);
        let sns_stats = self.annual_sns(&wcdb, year, span, now, &owner)?;
        self.emit_progress("annual-report", "collecting contact info…", 85, 100);
        let who = self.report_contacts(&wcdb, &base.session_ids())?;
        let self_avatar_url = self_avatar(&wcdb, &owner)?;

        let core_friends = core_friends(&base, &who);
        let monthly_top_friends = monthly_top_friends(&base, &who);
        let peak_day = peak_day(&base, &extras, &who);
        let midnight_king = midnight_king(&extras, &who);
        let longest_streak = longest_streak(&extras.streak, &who);
        let mutual_friend = mutual_friend(&base, &who);
        let social_initiative = social_initiative(&extras, &who);
        self.emit_progress("annual-report", "building report…", 95, 100);
        let response_speed = response_speed(&extras.replies, &who);
        let lost_friend = self.lost_friend(&wcdb, &sessions, &base, year, now, &who)?;
        Ok(AnnualReport {
            year,
            total_messages: base.total,
            total_friends: base.sessions.len(),
            core_friends,
            monthly_top_friends,
            peak_day,
            longest_streak,
            activity_heatmap: ActivityHeatmap {
                data: extras.heatmap,
            },
            midnight_king,
            self_avatar_url,
            mutual_friend,
            social_initiative,
            response_speed,
            top_phrases: extras.phrases,
            sns_stats,
            lost_friend,
        })
    }

    /// `sessions` 在 `span`（起止秒数）之内的基本统计：先用 `annual_report_stats`，它失败时用 `aggregate_stats`。
    ///
    /// # Errors
    /// 两者都失败时返回数据库层的错误。
    fn annual_base_stats(
        &self,
        wcdb: &Wcdb,
        sessions: &[String],
        (start, end): (i64, i64),
    ) -> AppResult<BaseStats> {
        let (begin, until) = normalize_range(start, end);
        let answer = wcdb
            .annual_report_stats(sessions, begin, until)
            .or_else(|_| wcdb.aggregate_stats(sessions, begin, until))
            .map_err(|e| AppError::native(format!("base statistics failed: {e}")))?;
        Ok(BaseStats::from_native(&answer))
    }

    /// `usernames` 的显示名和头像。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn report_contacts(&self, wcdb: &Wcdb, usernames: &[String]) -> AppResult<Contacts> {
        Ok(Contacts {
            names: self.read_contact_names(wcdb, usernames)?,
            avatars: self.read_contact_avatars(wcdb, usernames)?,
        })
    }

    /// 朋友圈的统计：`year` 年（所有年份时到 `now` 为止）的动态，以及点赞最多和被点赞最多的人；
    /// 账号没有朋友圈数据库时为 `None`。
    /// 所有年份而数据库层没有给出动态数时，按账号 ID 再数一次自己的动态（`my_posts`），不取所有人的 `total_posts`。
    ///
    /// # Errors
    /// 读不出朋友圈或联系人时返回数据库层的错误。
    fn annual_sns(
        &self,
        wcdb: &Wcdb,
        year: i32,
        span: (i64, i64),
        now: DateTime<Local>,
        owner: &Owner,
    ) -> AppResult<Option<AnnualSnsStats>> {
        let is_all = year == 0;
        let (begin, end) = if is_all { (0, now.timestamp()) } else { span };
        let answer = read_or_absent(
            wcdb.sns_annual_stats(saturating_i32(begin.max(0)), saturating_i32(end.max(0))),
        )?;
        let stats = if answer.is_object() {
            Some(self.sns_stats(wcdb, &answer)?)
        } else {
            None
        };
        if !is_all || stats.as_ref().is_some_and(|s| s.total_posts > 0) {
            return Ok(stats);
        }
        let own = read_or_absent(wcdb.sns_export_stats(Some(&owner.name)))?;
        if !own.is_object() {
            return Ok(stats);
        }
        let total_posts = num(&own["my_posts"]).max(0);
        Ok(Some(match stats {
            Some(s) => AnnualSnsStats { total_posts, ..s },
            None => AnnualSnsStats {
                total_posts,
                type_counts: None,
                top_likers: Vec::new(),
                top_liked: Vec::new(),
            },
        }))
    }

    /// 读数据库层的朋友圈统计，点赞的人带上显示名和头像。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn sns_stats(&self, wcdb: &Wcdb, answer: &Value) -> AppResult<AnnualSnsStats> {
        let listed = |key: &str| -> Vec<(String, i64)> {
            answer
                .get(key)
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
        let who = self.report_contacts(wcdb, &users)?;
        let named = |list: Vec<(String, i64)>| -> Vec<FriendCount> {
            list.into_iter()
                .map(|(username, count)| FriendCount {
                    display_name: who.name(&username),
                    avatar_url: who.avatar(&username),
                    username,
                    count,
                })
                .collect()
        };
        let type_counts = answer
            .get("typeCounts")
            .and_then(Value::as_object)
            .map(|t| t.iter().map(|(k, v)| (k.clone(), num(v))).collect());
        Ok(AnnualSnsStats {
            total_posts: num(&answer["totalPosts"]),
            type_counts,
            top_likers: named(likers),
            top_liked: named(liked),
        })
    }

    /// 曾经亲密、后来很少联系的好友：所有年份时比较聊天记录的前后两半，今年比较最近 12 个月的前后两半，
    /// 其他年份比较上下半年。
    ///
    /// # Errors
    /// 统计或读取联系人失败时返回数据库层的错误。
    fn lost_friend(
        &self,
        wcdb: &Wcdb,
        sessions: &[String],
        base: &BaseStats,
        year: i32,
        now: DateTime<Local>,
        who: &Contacts,
    ) -> AppResult<Option<LostFriend>> {
        let (drift, period) = if year == 0 {
            let drift = self.drift_over_all_years(wcdb, sessions, base)?;
            (drift, "这段时间以来".to_string())
        } else if year == now.year() {
            (
                self.drift_this_year(wcdb, sessions, now)?,
                "去年的这个时候".to_string(),
            )
        } else {
            (drift_in_year(base), format!("{year}年上半年"))
        };
        let Some(drift) = drift else {
            return Ok(None);
        };
        let looked_up;
        let names = if base.sessions.iter().any(|s| s.id == drift.username) {
            who
        } else {
            looked_up = self.report_contacts(wcdb, std::slice::from_ref(&drift.username))?;
            &looked_up
        };
        Ok(Some(LostFriend {
            display_name: names.name(&drift.username),
            avatar_url: names.avatar(&drift.username),
            username: drift.username,
            early_count: drift.early,
            late_count: drift.late,
            period_desc: period,
        }))
    }

    /// 所有年份：以有消息的第一天和最后一天的中点分成前后两段，前一段超过 100 条。
    ///
    /// # Errors
    /// 统计失败时返回数据库层的错误。
    fn drift_over_all_years(
        &self,
        wcdb: &Wcdb,
        sessions: &[String],
        base: &BaseStats,
    ) -> AppResult<Option<Drift>> {
        let mut days: Vec<&str> = base.daily.iter().map(|(day, _)| day.as_str()).collect();
        days.sort_unstable();
        let [first, .., last] = days.as_slice() else {
            return Ok(None);
        };
        let midnight = |day: &str| parse_local_day(day).map_or(0, |d| d.timestamp());
        let mid = (midnight(first) + midnight(last)).div_euclid(2);
        let early = self.aggregate_for_reports(wcdb, sessions, 0, mid)?;
        let late = self.aggregate_for_reports(wcdb, sessions, mid, 0)?;
        Ok(drift_between(sessions, &early, &late, 100))
    }

    /// 今年：最近 12 个月（11 个月前的月初到现在）以 5 个月前的月初分成前后两段，前一段超过 80 条。
    ///
    /// # Errors
    /// 统计失败时返回数据库层的错误。
    fn drift_this_year(
        &self,
        wcdb: &Wcdb,
        sessions: &[String],
        now: DateTime<Local>,
    ) -> AppResult<Option<Drift>> {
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
        let (start, mid) = (month_start(11), month_start(5));
        let early = self.aggregate_for_reports(wcdb, sessions, start, mid - 1)?;
        let late = self.aggregate_for_reports(wcdb, sessions, mid, now.timestamp())?;
        Ok(drift_between(sessions, &early, &late, 80))
    }
}

/// 账号自己的头像：先按账号的名称找，再按裸 wxid 找。
///
/// # Errors
/// 读不出联系人时返回数据库层的错误。
fn self_avatar(wcdb: &Wcdb, owner: &Owner) -> AppResult<Option<String>> {
    let mut avatars = read_or_absent(wcdb.avatar_urls(&[&owner.name, &owner.wxid]))?;
    Ok(avatars
        .remove(&owner.name)
        .or_else(|| avatars.remove(&owner.wxid)))
}

/// 消息最多的三位好友；一样多时按会话的顺序。
fn core_friends(base: &BaseStats, who: &Contacts) -> Vec<CoreFriend> {
    let mut by_count: Vec<&SessionCounts> = base.sessions.iter().collect();
    by_count.sort_by_key(|s| Reverse(s.total()));
    by_count
        .into_iter()
        .take(3)
        .map(|s| CoreFriend {
            username: s.id.clone(),
            display_name: who.name(&s.id),
            avatar_url: who.avatar(&s.id),
            message_count: s.total(),
            sent_count: s.sent,
            received_count: s.received,
        })
        .collect()
}

/// 每个月消息最多的好友；几位一样多时取先出现的，那个月没有消息时为「暂无」。
fn monthly_top_friends(base: &BaseStats, who: &Contacts) -> Vec<MonthlyTopFriend> {
    (1..=12i64)
        .map(|month| {
            let (mut max_count, mut top) = (0i64, "");
            for s in &base.sessions {
                let count = s.monthly.get(&month).copied().unwrap_or(0);
                if count > max_count {
                    max_count = count;
                    top = &s.id;
                }
            }
            let (display_name, avatar_url) = if top.is_empty() {
                ("暂无".to_string(), None)
            } else {
                (who.name(top), who.avatar(top))
            };
            MonthlyTopFriend {
                month,
                display_name,
                avatar_url,
                message_count: max_count,
            }
        })
        .collect()
}

/// 消息最多的一天，以及那天消息最多的好友。
fn peak_day(base: &BaseStats, extras: &Extras, who: &Contacts) -> Option<PeakDay> {
    let (day, count) = base.peak_day()?;
    let (mut top_friend, mut top_count) = (String::new(), 0i64);
    // 这个表保持读取会话的顺序，所以次数相同时保留先读到的好友
    for (sid, c) in &extras.peak_day {
        if *c > top_count {
            top_count = *c;
            top_friend = who.name(sid);
        }
    }
    Some(PeakDay {
        date: day.to_string(),
        message_count: count,
        top_friend,
        top_friend_count: top_count,
    })
}

/// 深夜（0:00 到 5:59）消息最多的好友，以及他的消息占深夜消息的百分比；几位一样多时取先读到的。
fn midnight_king(extras: &Extras, who: &Contacts) -> Option<MidnightKing> {
    let total: i64 = extras.midnight.values().sum();
    if total <= 0 {
        return None;
    }
    let (mut most, mut sid) = (0i64, "");
    for (s, c) in &extras.midnight {
        if *c > most {
            most = *c;
            sid = s;
        }
    }
    Some(MidnightKing {
        display_name: who.name(sid),
        count: most,
        percentage: round1(i64_f64(most) / i64_f64(total) * 100.0),
    })
}

/// 最长的连续聊天；不知道第一天或最后一天时为 `None`。
fn longest_streak(streak: &Streak, who: &Contacts) -> Option<LongestStreak> {
    match (
        streak.session.is_empty(),
        streak.days > 0,
        streak.start,
        streak.end,
    ) {
        (false, true, Some(start), Some(end)) => Some(LongestStreak {
            friend_name: who.name(&streak.session),
            days: streak.days,
            start_date: ymd(start),
            end_date: ymd(end),
        }),
        _ => None,
    }
}

/// 互动最平衡的好友：双方各发了至少 50 条、发出和收到之比最接近 1 的一位；一样接近时取先出现的。
fn mutual_friend(base: &BaseStats, who: &Contacts) -> Option<MutualFriend> {
    let mut mutual = None;
    let mut best_diff = f64::INFINITY;
    for s in &base.sessions {
        if s.sent >= 50 && s.received >= 50 {
            let ratio = i64_f64(s.sent) / i64_f64(s.received);
            let diff = (ratio - 1.0).abs();
            if diff < best_diff {
                best_diff = diff;
                mutual = Some(MutualFriend {
                    display_name: who.name(&s.id),
                    avatar_url: who.avatar(&s.id),
                    sent_count: s.sent,
                    received_count: s.received,
                    ratio: (ratio * 100.0).round() / 100.0,
                });
            }
        }
    }
    mutual
}

/// 聊天由谁发起：账号所有者发起的比例，以及他最常主动找的好友。
fn social_initiative(extras: &Extras, who: &Contacts) -> Option<SocialInitiative> {
    let (mut initiated, mut received, mut top_sid, mut top) = (0i64, 0i64, "", 0i64);
    for (sid, rounds) in &extras.conversation {
        initiated += rounds.initiated;
        received += rounds.received;
        if rounds.initiated > top {
            top = rounds.initiated;
            top_sid = sid;
        }
    }
    let total = initiated + received;
    (total > 0).then(|| SocialInitiative {
        initiated_chats: initiated,
        received_chats: received,
        initiative_rate: round1(i64_f64(initiated) / i64_f64(total) * 100.0),
        top_initiated_friend: (top > 0).then(|| who.name(top_sid)),
        top_initiated_count: (top > 0).then_some(top),
    })
}

/// 回复的快慢（[`Replies::speed`]）。
fn response_speed(replies: &Replies, who: &Contacts) -> Option<ResponseSpeed> {
    let speed = replies.speed()?;
    Some(ResponseSpeed {
        avg_response_time: speed.average,
        fastest_friend: who.name(speed.fastest),
        fastest_time: speed.fastest_time,
    })
}

/// `candidates`（会话、前一段和后一段的消息数）中前一段超过 `more_than` 条、后一段不到前一段的五分之一的会话里，
/// 前一段最多的一个；前一段至少要超过 80 条，几个一样多时取先出现的。
fn most_drifted<'a>(
    candidates: impl IntoIterator<Item = (&'a str, i64, i64)>,
    more_than: i64,
) -> Option<Drift> {
    let mut best: Option<Drift> = None;
    for (username, early, late) in candidates {
        if early > more_than && early > late * 5 && early > best.as_ref().map_or(80, |b| b.early) {
            best = Some(Drift {
                username: username.to_string(),
                early,
                late,
            });
        }
    }
    best
}

/// 按前后两段时间的统计（`aggregate_stats` 的回答 `early`、`late`）中各会话的消息数找出 [`most_drifted`] 的好友。
fn drift_between(
    sessions: &[String],
    early: &Value,
    late: &Value,
    more_than: i64,
) -> Option<Drift> {
    let (early, late) = (BaseStats::from_native(early), BaseStats::from_native(late));
    let (early, late) = (early.totals(), late.totals());
    let count = |totals: &HashMap<&str, i64>, sid: &str| totals.get(sid).copied().unwrap_or(0);
    let candidates = sessions
        .iter()
        .map(|sid| (sid.as_str(), count(&early, sid), count(&late, sid)));
    most_drifted(candidates, more_than)
}

/// 其他年份：比较上半年和下半年，上半年超过 80 条。
fn drift_in_year(base: &BaseStats) -> Option<Drift> {
    let candidates = base.sessions.iter().map(|s| {
        let months = |range: std::ops::RangeInclusive<i64>| -> i64 {
            range.map(|m| s.monthly.get(&m).copied().unwrap_or(0)).sum()
        };
        (s.id.as_str(), months(1..=6), months(7..=12))
    });
    most_drifted(candidates, 80)
}
