//! 聊天统计：总体统计、联系人排行、时间分布和排除名单。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex};

use serde_json::{json, Value};

use super::identity::read_or_absent;
use super::session_kind::is_private_session;
use super::*;
use crate::contract::{ContactRank, ExcludeCandidate, OverallStatistics, TimeDistribution};
use crate::sync::MutexExt;
use weflow_native::msg::Order;
use weflow_native::msg_row::Columns;
use weflow_native::stats::{MessageStats, SessionStats, SessionTotal, TimeRange};
use weflow_native::wcdb::Databases;

/// 正在进行的聚合统计，按统计的内容登记。
///
/// 请求的统计正在进行时，等它数完并取得它的结果，而不是同时再数一遍同样的消息。统计结束后立即移除，
/// 之后的请求重新统计：不保存会因新消息而过期的结果。
#[derive(Default)]
pub(crate) struct Counting {
    running: Mutex<HashMap<String, Arc<Pending>>>,
}

#[derive(Default)]
struct Pending {
    result: Mutex<Option<Result<Arc<MessageStats>, ErrorParts>>>,
    done: Condvar,
}

/// 拆开的 [`AppError`]，让每个等待统计的请求都能得到自己的一份错误。
#[derive(Clone)]
struct ErrorParts {
    code: String,
    message: String,
    exit_code: i32,
    details: Option<Value>,
}

impl ErrorParts {
    fn of(e: &AppError) -> Self {
        Self {
            code: e.code.clone(),
            message: e.message.clone(),
            exit_code: e.exit_code,
            details: e.details.clone(),
        }
    }

    fn to_error(&self) -> AppError {
        let mut e = AppError::new(self.code.clone(), self.message.clone(), self.exit_code);
        e.details = self.details.clone();
        e
    }
}

impl Counting {
    /// `count()` 的结果；同一项统计（`key`）已经在进行时，取那一次的结果。
    fn share(
        &self,
        key: String,
        count: impl FnOnce() -> AppResult<Arc<MessageStats>>,
    ) -> AppResult<Arc<MessageStats>> {
        let (pending, mine) = {
            let mut running = self.running.lock_or_panic();
            match running.get(&key) {
                Some(p) => (p.clone(), false),
                None => {
                    let p = Arc::new(Pending::default());
                    running.insert(key.clone(), p.clone());
                    (p, true)
                }
            }
        };
        if mine {
            // 不论统计怎样结束（包括 panic），等待的请求都会得到回答，这项统计也会被移除
            struct Finish<'a> {
                counting: &'a Counting,
                key: &'a str,
                pending: &'a Pending,
            }
            impl Drop for Finish<'_> {
                fn drop(&mut self) {
                    let mut result = self
                        .pending
                        .result
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if result.is_none() {
                        *result = Some(Err(ErrorParts::of(&AppError::runtime(
                            "the statistics stopped before they were counted",
                        ))));
                    }
                    drop(result);
                    self.counting
                        .running
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(self.key);
                    self.pending.done.notify_all();
                }
            }
            let _finish = Finish {
                counting: self,
                key: &key,
                pending: &pending,
            };
            let result = count();
            *pending.result.lock_or_panic() =
                Some(result.as_ref().map(Arc::clone).map_err(ErrorParts::of));
            return result;
        }
        let mut slot = pending.result.lock_or_panic();
        loop {
            if let Some(r) = slot.as_ref() {
                return r.clone().map_err(|e| e.to_error());
            }
            slot = pending
                .done
                .wait(slot)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

fn normalize_username(u: &str) -> String {
    u.trim().to_lowercase()
}

fn normalize_excluded(v: &Value) -> Vec<String> {
    let Some(items) = v.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    items
        .iter()
        .filter_map(Value::as_str)
        .map(normalize_username)
        .filter(|s| !s.is_empty())
        .filter(|s| seen.insert(s.clone()))
        .collect()
}

/// 用游标逐批读出会话 `session_id` 在 `begin` 到 `end`（秒，0 表示不限）之间的消息，得出的统计。
/// 与数据库层的统计一样，只数发送时间为正的。
///
/// # Errors
///
/// 会话的消息列不出来，或者其中一批读不出来。
fn stats_by_cursor(
    wcdb: &weflow_native::wcdb::Wcdb,
    session_id: &str,
    begin: i64,
    end: i64,
) -> anyhow::Result<MessageStats> {
    use chrono::{Datelike, Local, TimeZone, Timelike};
    let cursor = wcdb.open_message_cursor(
        session_id,
        500,
        Order::OldestFirst,
        crate::num::saturating_i32(begin.max(0)),
        crate::num::saturating_i32(end.max(0)),
        Columns::Lite,
    )?;
    let mut stats = MessageStats::default();
    let (mut first, mut last) = (0i64, 0i64);
    for rows in cursor.into_batches() {
        for row in rows? {
            let create_time = row.create_time.unwrap_or(0);
            if create_time <= 0
                || (begin > 0 && create_time < begin)
                || (end > 0 && create_time > end)
            {
                continue;
            }
            let local_type = if row.local_type == 0 {
                1
            } else {
                row.local_type
            };
            stats.total += 1;
            stats.sent += i64::from(row.is_send);
            *stats.types.entry(local_type).or_insert(0) += 1;
            if first == 0 || create_time < first {
                first = create_time;
            }
            last = last.max(create_time);
            if let Some(d) = Local.timestamp_opt(create_time, 0).single() {
                let month = format!("{}-{:02}", d.year(), d.month());
                let weekday = d.weekday().num_days_from_sunday();
                let day = format!("{month}-{:02}", d.day());
                *stats.hourly.entry(d.hour().into()).or_insert(0) += 1;
                *stats.weekday.entry(weekday.into()).or_insert(0) += 1;
                *stats.daily.entry(day).or_insert(0) += 1;
                *stats.monthly.entry(month).or_insert(0) += 1;
            }
        }
    }
    stats.times = TimeRange::new(first, last);
    if stats.total > 0 {
        stats.sessions.push(SessionStats {
            username: session_id.to_string(),
            count: SessionTotal {
                total: stats.total,
                sent: stats.sent,
                last_time: stats.times.last,
            },
            months: None,
        });
    }
    Ok(stats)
}

/// 把另一些会话的统计 `more` 加到 `all` 上。
fn add_stats(all: &mut MessageStats, more: MessageStats) {
    fn add<K: Ord>(all: &mut BTreeMap<K, i64>, more: BTreeMap<K, i64>) {
        for (key, n) in more {
            *all.entry(key).or_insert(0) += n;
        }
    }
    all.total += more.total;
    all.sent += more.sent;
    let earliest = [all.times.first, more.times.first];
    all.times = TimeRange {
        first: earliest.into_iter().flatten().min(),
        last: all.times.last.max(more.times.last),
    };
    add(&mut all.types, more.types);
    add(&mut all.hourly, more.hourly);
    add(&mut all.weekday, more.weekday);
    add(&mut all.daily, more.daily);
    add(&mut all.monthly, more.monthly);
    all.sessions.extend(more.sessions);
}

impl ServiceHub {
    pub(super) fn fresh_config(&self) -> ConfigStore {
        if !self.ctx.config_path.exists() {
            return self.config.clone();
        }
        ConfigStore::load(&self.ctx.config_path).unwrap_or_else(|_| self.config.clone())
    }

    /// 把当前档案的一个配置键写入配置文件。
    fn set_config_value(&self, key: &str, value: Value) -> AppResult<()> {
        ConfigStore::update_or(
            &self.ctx.config_path,
            || self.config.clone(),
            |cfg| cfg.set_key(Some(&self.profile_name), key, value),
        )
    }

    fn excluded_list(&self) -> Vec<String> {
        normalize_excluded(
            &self
                .fresh_config()
                .get_key(Some(&self.profile_name), "analytics_excluded_usernames"),
        )
    }

    /// 统计时排除的会话（`analytics excluded`）。
    ///
    /// # Errors
    ///
    /// 不会返回错误。
    pub fn analytics_excluded_usernames(&self) -> AppResult<Vec<String>> {
        Ok(self.excluded_list())
    }

    /// 保存统计时排除的会话（`analytics excluded --set`），返回保存的名单。
    ///
    /// 用户名去掉首尾空白、转成小写，去掉空项和重复项后保存。
    ///
    /// # Errors
    ///
    /// 写入配置文件失败时返回错误。
    pub fn analytics_set_excluded_usernames(&self, usernames: &[String]) -> AppResult<Vec<String>> {
        let normalized = normalize_excluded(&json!(usernames));
        self.set_config_value("analytics_excluded_usernames", json!(normalized))?;
        Ok(normalized)
    }

    fn private_sessions(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        own_name: &str,
        excluded: Option<&HashSet<String>>,
    ) -> AppResult<Vec<String>> {
        let sessions = wcdb.sessions().map_err(AppError::from_native)?;
        let own;
        let excluded = match excluded {
            Some(e) => e,
            None => {
                own = self.excluded_list().into_iter().collect::<HashSet<_>>();
                &own
            }
        };
        Ok(sessions
            .into_iter()
            .map(|s| s.username)
            .filter(|u| is_private_session(u, own_name))
            .filter(|u| excluded.is_empty() || !excluded.contains(&normalize_username(u)))
            .collect())
    }

    /// 数据库层的聚合统计失败或为空时的后备：逐批读出各会话的消息再统计（[`stats_by_cursor`]）。
    /// 没有消息表的会话没有消息，消息表缺少要读的列的会话同样按没有消息算（[`read_or_absent`]）。
    ///
    /// # Errors
    ///
    /// 有会话读不出来或只读出一部分时返回数据库层的错误，不给出少算的结果。
    fn aggregate_by_cursor(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        session_ids: &[String],
        begin: i64,
        end: i64,
    ) -> AppResult<MessageStats> {
        let mut stats = MessageStats::default();
        for session_id in session_ids {
            let one = read_or_absent(stats_by_cursor(wcdb, session_id, begin, end))?;
            add_stats(&mut stats, one);
        }
        Ok(stats)
    }

    /// 数据库层的聚合结果，失败或为空时逐批读出消息统计。
    ///
    /// 每次都从数据库读取，所以包含新消息；统计期间到来的同一项统计的请求共用这次统计（见 [`Counting`]）。
    ///
    /// # Errors
    ///
    /// 逐批读取也读不出来时返回它的错误：数据库层的统计可能是因为某张表缺列而失败，逐批读取的错误总是真正读不出的原因。
    fn aggregate_with_fallback(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        ids: &[String],
        begin: i64,
        end: i64,
    ) -> AppResult<Arc<MessageStats>> {
        let key = format!("{begin}\u{1f}{end}\u{1f}{}", ids.join("\u{1f}"));
        let (b, e) = normalize_range(begin, end);
        self.analytics_counting.share(key, || {
            Ok(Arc::new(match wcdb.aggregate_stats(ids, b, e) {
                Ok(stats) if stats.total > 0 => stats,
                _ => self.aggregate_by_cursor(wcdb, ids, begin, end)?,
            }))
        })
    }

    /// 只统计 [`aggregate_with_fallback`](Self::aggregate_with_fallback) 结果中的 `sessions`，
    /// 不做其余部分所需的按类型和时间分组；数据库层的计数失败或为空时逐批读出消息统计。
    ///
    /// # Errors
    ///
    /// 同 [`aggregate_with_fallback`](Self::aggregate_with_fallback)。
    fn session_totals(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        ids: &[String],
        begin: i64,
        end: i64,
    ) -> AppResult<HashMap<String, SessionTotal>> {
        let (b, e) = normalize_range(begin, end);
        match wcdb.session_totals(ids, b, e) {
            Ok(totals) if !totals.is_empty() => Ok(totals),
            _ => {
                let counted = self.aggregate_by_cursor(wcdb, ids, begin, end)?;
                Ok(counted
                    .sessions
                    .into_iter()
                    .map(|s| (s.username, s.count))
                    .collect())
            }
        }
    }

    /// 打开的数据库和账号的名称（[`Self::own_account_name`]）。
    fn analytics_connect(&self) -> AppResult<(weflow_native::wcdb::Wcdb, String)> {
        if self.profile()?.wxid.as_deref().is_none_or(str::is_empty) {
            return Err(AppError::config("wxid is not configured"));
        }
        let wcdb = self.open_wcdb()?;
        // 每项统计都先读会话列表，再读消息
        wcdb.prefetch(&[Databases::Sessions, Databases::Messages])
            .map_err(AppError::from_native)?;
        Ok((wcdb, self.own_account_name()))
    }

    fn alias_map(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> HashMap<String, String> {
        if usernames.is_empty() {
            return HashMap::new();
        }
        wcdb.contact_alias_map(usernames).unwrap_or_default()
    }

    /// 可以在统计中排除的私聊，带显示名、头像和微信号；已排除而不在会话列表里的用户名也列出。
    ///
    /// # Errors
    ///
    /// 账号没有配置好（档案、wxid、数据目录或密钥）时返回配置错误，读取数据库失败时返回数据库层的错误。
    pub fn analytics_exclude_candidates(&self) -> AppResult<Vec<ExcludeCandidate>> {
        let (wcdb, own_name) = self.analytics_connect()?;
        let excluded: HashSet<String> = self.excluded_list().into_iter().collect();
        let mut usernames: Vec<String> =
            self.private_sessions(&wcdb, &own_name, Some(&HashSet::new()))?;
        for name in &excluded {
            if !usernames.contains(name) {
                usernames.push(name.clone());
            }
        }
        if usernames.is_empty() {
            return Ok(Vec::new());
        }
        let (names, avatars) = self.names_and_avatars(&wcdb, &usernames);
        let aliases = self.alias_map(&wcdb, &usernames);
        Ok(usernames
            .iter()
            .map(|u| {
                let alias = aliases.get(u).cloned().unwrap_or_default();
                let wechat_id = if !alias.is_empty() {
                    alias
                } else if !u.starts_with("wxid_") {
                    u.clone()
                } else {
                    String::new()
                };
                ExcludeCandidate {
                    username: u.clone(),
                    display_name: names
                        .get(u)
                        .filter(|n| !n.is_empty())
                        .cloned()
                        .unwrap_or_else(|| u.clone()),
                    avatar_url: avatars.get(u).cloned(),
                    wechat_id,
                }
            })
            .collect())
    }

    /// 排除名单以外的全部私聊的总体统计（`analytics overall`）。
    ///
    /// # Errors
    ///
    /// 账号没有配置好（档案、wxid、数据目录或密钥）时返回配置错误，读取数据库失败时返回数据库层的错误，
    /// 没有私聊会话时返回运行时错误。
    pub fn analytics_overall_statistics(&self) -> AppResult<OverallStatistics> {
        let (wcdb, own_name) = self.analytics_connect()?;
        let usernames = self.private_sessions(&wcdb, &own_name, None)?;
        if usernames.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        self.emit_progress("analytics", "aggregating…", 30, 100);
        let stats = self.aggregate_with_fallback(&wcdb, &usernames, 0, 0)?;
        let type_count = |t: i64| stats.types.get(&t).copied().unwrap_or(0);
        let total = stats.total;
        let text = type_count(1) + type_count(244813135921);
        let (image, voice, video, emoji) = (
            type_count(3),
            type_count(34),
            type_count(43),
            type_count(47),
        );
        let other = (total - text - image - voice - video - emoji).max(0);
        Ok(OverallStatistics {
            total_messages: total,
            text_messages: text,
            image_messages: image,
            voice_messages: voice,
            video_messages: video,
            emoji_messages: emoji,
            other_messages: other,
            sent_messages: stats.sent,
            received_messages: stats.received(),
            first_message_time: stats.times.first,
            last_message_time: stats.times.last,
            // 有消息的天数，由聚合结果逐日计数（桌面版按每月 20 天估算，#307）
            active_days: crate::num::count_i64(stats.daily.len()),
            message_type_counts: stats
                .types
                .iter()
                .map(|(kind, n)| (kind.to_string(), *n))
                .collect(),
        })
    }

    /// `begin` 到 `end` 之间消息最多的 `limit` 个私聊（`analytics rankings`），不含排除名单；`limit` 为 0 时列出全部。
    ///
    /// # Errors
    ///
    /// 同 [`analytics_overall_statistics`](Self::analytics_overall_statistics)。
    pub fn analytics_contact_rankings(
        &self,
        limit: usize,
        begin: i64,
        end: i64,
    ) -> AppResult<Vec<ContactRank>> {
        let (wcdb, own_name) = self.analytics_connect()?;
        let usernames = self.private_sessions(&wcdb, &own_name, None)?;
        if usernames.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        let mut totals = self.session_totals(&wcdb, &usernames, begin, end)?;
        // 消息一样多的按会话列表的顺序
        let counted: Vec<(String, SessionTotal)> = usernames
            .into_iter()
            .filter_map(|u| totals.remove(&u).map(|total| (u, total)))
            .collect();
        let names: Vec<String> = counted.iter().map(|(u, _)| u.clone()).collect();
        let (display, avatars) = self.names_and_avatars(&wcdb, &names);
        let aliases = self.alias_map(&wcdb, &names);
        let mut rankings: Vec<ContactRank> = counted
            .iter()
            .map(|(u, stat)| {
                let alias = aliases.get(u).cloned().unwrap_or_default();
                let wechat_id = if !alias.is_empty() {
                    alias
                } else if !u.starts_with("wxid_") {
                    u.clone()
                } else {
                    String::new()
                };
                ContactRank {
                    username: u.clone(),
                    display_name: display
                        .get(u)
                        .filter(|n| !n.is_empty())
                        .cloned()
                        .unwrap_or_else(|| u.clone()),
                    avatar_url: avatars.get(u).cloned(),
                    wechat_id,
                    message_count: stat.total,
                    sent_count: stat.sent,
                    received_count: stat.received(),
                    last_message_time: stat.last_time,
                }
            })
            .collect();
        rankings.sort_by_key(|r| std::cmp::Reverse(r.message_count));
        if limit > 0 {
            rankings.truncate(limit);
        }
        Ok(rankings)
    }

    /// 排除名单以外的全部私聊的消息按小时、星期和月份的分布（`analytics time`）。
    ///
    /// # Errors
    ///
    /// 同 [`analytics_overall_statistics`](Self::analytics_overall_statistics)。
    pub fn analytics_time_distribution(&self) -> AppResult<TimeDistribution> {
        let (wcdb, own_name) = self.analytics_connect()?;
        let usernames = self.private_sessions(&wcdb, &own_name, None)?;
        if usernames.is_empty() {
            return Err(AppError::runtime("no message sessions found"));
        }
        let stats = self.aggregate_with_fallback(&wcdb, &usernames, 0, 0)?;
        // 数据库层给出 0 = 星期日……6 = 星期六，界面要的是 1 = 星期一……7 = 星期日
        let weekday = stats
            .weekday
            .iter()
            .map(|(&day, &n)| (if day == 0 { 7 } else { day }.to_string(), n))
            .collect();
        let hourly = (0..24)
            .map(|hour| {
                let n = stats.hourly.get(&hour).copied().unwrap_or(0);
                (hour.to_string(), n)
            })
            .collect();
        Ok(TimeDistribution {
            hourly_distribution: hourly,
            weekday_distribution: weekday,
            monthly_distribution: stats
                .monthly
                .iter()
                .map(|(month, n)| (month.clone(), *n))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;

    /// 总数为 `total` 的统计。
    fn stats(total: i64) -> AppResult<Arc<MessageStats>> {
        Ok(Arc::new(MessageStats {
            total,
            ..MessageStats::default()
        }))
    }

    fn total(result: &AppResult<Arc<MessageStats>>) -> Option<i64> {
        result.as_ref().ok().map(|stats| stats.total)
    }

    #[test]
    fn requests_that_meet_share_one_count_and_later_ones_count_again() {
        let counting = Counting::default();
        let counted = AtomicUsize::new(0);
        let (started, release) = (Barrier::new(2), Barrier::new(2));
        let results: Vec<AppResult<Arc<MessageStats>>> = std::thread::scope(|s| {
            let first = s.spawn(|| {
                counting.share("k".into(), || {
                    counted.fetch_add(1, Ordering::SeqCst);
                    started.wait();
                    release.wait();
                    stats(1)
                })
            });
            // 第一个请求正在统计时，第二个请求到来
            started.wait();
            let second = s.spawn(|| counting.share("k".into(), || panic!("counted twice")));
            while counting
                .running
                .lock_or_panic()
                .get("k")
                .map(Arc::strong_count)
                != Some(3)
            {
                std::thread::yield_now();
            }
            release.wait();
            vec![first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(counted.load(Ordering::SeqCst), 1);
        assert!(results.iter().all(|r| total(r) == Some(1)));
        // 统计结束后什么都不保留
        assert!(counting.running.lock_or_panic().is_empty());
        assert_eq!(total(&counting.share("k".into(), || stats(2))), Some(2));
        let failed = counting.share("k".into(), || Err(AppError::native("broken")));
        assert_eq!(failed.unwrap_err().message, "broken");
    }

    #[test]
    fn a_count_that_panics_still_answers_who_waits() {
        let counting = Counting::default();
        let (started, release) = (Barrier::new(2), Barrier::new(2));
        let waiter = std::thread::scope(|s| {
            let first = s.spawn(|| {
                counting.share("k".into(), || {
                    started.wait();
                    release.wait();
                    panic!("the count broke")
                })
            });
            started.wait();
            let second = s.spawn(|| counting.share("k".into(), || stats(0)));
            while counting
                .running
                .lock_or_panic()
                .get("k")
                .map(Arc::strong_count)
                != Some(3)
            {
                std::thread::yield_now();
            }
            release.wait();
            assert!(first.join().is_err());
            second.join().unwrap()
        });
        assert!(waiter.is_err());
        assert!(counting.running.lock_or_panic().is_empty());
    }
}
