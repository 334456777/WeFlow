//! 双人报告。

use std::collections::HashSet;

use chrono::{Datelike, Local, TimeZone, Timelike};
use serde_json::{json, Value};

use super::{checked_year, from_native, num, year_range};
use crate::contract::{DualMessage, DualReport, DualStats, PhraseCount, YearFirstChat};
use crate::error::{AppError, AppResult};
use crate::message::emoji::percent_decode;
use crate::message::xml::rx;
use crate::num::i64_f64;
use crate::services::{normalize_range, ServiceHub};
use weflow_native::msg::Order;
use weflow_native::msg_row::{Columns, MsgRow};
use weflow_native::wcdb::Databases;

// ── 双人报告的表情辅助函数 ──

fn normalize_emoji_md5(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    rx(r"([a-fA-F0-9]{16,64})")
        .captures(t)
        .map(|c| c[1].to_lowercase())
}

fn normalize_emoji_url(raw: &str) -> Option<String> {
    let mut url = raw.trim().replace("&amp;", "&");
    if url.is_empty() {
        return None;
    }
    if url.contains('%') {
        url = percent_decode(&url);
    }
    (!url.is_empty()).then_some(url)
}

fn extract_emoji_url(content: &str) -> Option<String> {
    if content.is_empty() {
        return None;
    }
    if let Some(d) = normalize_emoji_url(content).filter(|d| rx(r"(?i)^https?://").is_match(d)) {
        return Some(d);
    }
    let attr = rx(r#"(?i)(?:cdnurl|thumburl)\s*=\s*['"]([^'"]+)['"]"#)
        .captures(content)
        .or_else(|| rx(r#"(?i)(?:cdnurl|thumburl)\s*=\s*([^'"\s>]+)"#).captures(content));
    if let Some(c) = attr {
        return normalize_emoji_url(&c[1]);
    }
    let tag = rx(r"(?i)<(?:cdnurl|thumburl)>([^<]+)</(?:cdnurl|thumburl)>")
        .captures(content)
        .or_else(|| rx(r"(?i)(?:cdnurl|thumburl)[^>]*>([^<]+)").captures(content));
    tag.and_then(|c| normalize_emoji_url(&c[1]))
}

fn extract_emoji_md5(content: &str) -> Option<String> {
    if content.is_empty() {
        return None;
    }
    if let Some(d) = normalize_emoji_md5(content).filter(|d| d.len() >= 24) {
        return Some(d);
    }
    let m = rx(r#"(?i)md5\s*=\s*['"]([a-fA-F0-9]{16,64})['"]"#)
        .captures(content)
        .or_else(|| rx(r"(?i)md5\s*=\s*([a-fA-F0-9]{16,64})").captures(content))
        .or_else(|| rx(r"(?i)<md5>([a-fA-F0-9]{16,64})</md5>").captures(content));
    m.and_then(|c| normalize_emoji_md5(&c[1]))
}

fn strip_emoji_owner_prefix(content: &str) -> String {
    rx(r"^\s*[01]\s*:\s*").replace(content, "").to_string()
}

/// 从表情消息的 XML 中读出的 md5 和 CDN 地址。
fn emoji_of(content: &str) -> (Option<String>, Option<String>) {
    let stripped = strip_emoji_owner_prefix(content);
    (extract_emoji_md5(&stripped), extract_emoji_url(&stripped))
}

/// app 消息的种类（`appMsgKind`）：报告与聊天窗口一样按它称呼消息的种类（#1263）。不是 app 消息时为 `None`。
fn app_msg_kind_of(row: &MsgRow) -> Option<String> {
    crate::chat_msg::map_msg_row(row.clone(), "", "")
        .app_msg_kind()
        .map(str::to_string)
}

fn format_date_time(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms).single() {
        Some(d) => format!(
            "{:02}/{:02} {:02}:{:02}",
            d.month(),
            d.day(),
            d.hour(),
            d.minute()
        ),
        None => String::new(),
    }
}

impl ServiceHub {
    fn first_messages(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        session: &str,
        limit: usize,
        begin: i64,
        end: i64,
    ) -> Vec<MsgRow> {
        let safe_begin = begin.max(0);
        let safe_end = if end > 0 {
            end
        } else {
            chrono::Utc::now().timestamp()
        };
        let Ok(cursor) = wcdb.open_message_cursor(
            session,
            crate::num::saturating_i32(limit.max(1)),
            Order::OldestFirst,
            crate::num::saturating_i32(safe_begin.max(0)),
            crate::num::saturating_i32(safe_end.max(0)),
            Columns::Lite,
        ) else {
            return Vec::new();
        };
        let mut rows: Vec<MsgRow> = Vec::new();
        loop {
            let Ok((batch, more)) = wcdb.fetch_message_batch(cursor) else {
                break;
            };
            rows.extend(batch.into_iter().take(limit - rows.len()));
            if !more || rows.len() >= limit {
                break;
            }
        }
        let _ = wcdb.close_message_cursor(cursor);
        rows.truncate(limit);
        rows
    }

    /// 与好友 `friend` 在 `year` 年（`0` 为所有年份）的双人报告，常用语不含 `exclude_words`。
    ///
    /// # Errors
    /// `year` 既不是 `0`（所有年份）也不是 1970 到 2100 之间的年份时返回 `invalid_arguments`；
    /// 账号没有配置好时返回配置错误，读取数据库或统计失败时返回数据库层的错误；
    /// 数据库层的回答不符合契约类型时返回运行时错误。
    pub fn report_dual(
        &self,
        friend: &str,
        year: i32,
        exclude_words: &[String],
    ) -> AppResult<DualReport> {
        let year = checked_year(year)?;
        self.emit_progress("dual-report", "connecting…", 5, 100);
        let (wcdb, cleaned, raw_wxid) = self.report_connect()?;
        // 报告先读好友的联系人信息，再读消息
        wcdb.prefetch(&[Databases::Contacts, Databases::Messages])
            .map_err(AppError::from_native)?;
        let is_all = year == 0;
        let (start, end) = year_range(year);

        let display = |u: &str, fb: &str| -> String {
            wcdb.display_names(&[u])
                .ok()
                .and_then(|m| {
                    m.get(u)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| fb.to_string())
        };
        let friend_name = display(friend, friend);
        let mut my_name = display(&raw_wxid, &raw_wxid);
        if my_name == raw_wxid && !cleaned.is_empty() && cleaned != raw_wxid {
            my_name = display(&cleaned, &raw_wxid);
        }
        let candidates: Vec<String> = {
            let mut seen = HashSet::new();
            [friend.to_string(), raw_wxid.clone(), cleaned.clone()]
                .into_iter()
                .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                .collect()
        };
        let avatars = wcdb.avatar_urls(&candidates).ok();
        let av = |k: &str| {
            avatars
                .as_ref()
                .and_then(|m| m.get(k))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let self_avatar = av(&raw_wxid).or_else(|| av(&cleaned));
        let friend_avatar = av(friend);

        let message_view = |row: &MsgRow| -> DualMessage {
            let create_ms = row.create_time.unwrap_or(0) * 1000;
            let local_type = row.local_type;
            let (md5, url) = if local_type == 47 {
                emoji_of(&row.content)
            } else {
                (None, None)
            };
            DualMessage {
                content: row.content.clone(),
                is_sent_by_me: row.is_send,
                sender_username: None,
                create_time: create_ms,
                create_time_str: format_date_time(create_ms),
                local_type,
                app_msg_kind: app_msg_kind_of(row),
                emoji_md5: md5,
                emoji_cdn_url: url,
            }
        };

        self.emit_progress("dual-report", "first messages…", 15, 100);
        let first_rows = self.first_messages(&wcdb, friend, 10, 0, 0);
        let first_chat = first_rows.first().map(|row| DualMessage {
            sender_username: row.sender.clone(),
            ..message_view(row)
        });
        let first_chat_messages: Vec<DualMessage> = first_rows.iter().map(&message_view).collect();

        let mut year_first_chat = None;
        if !is_all {
            let rows = self.first_messages(&wcdb, friend, 10, start, end);
            if let Some(first) = rows.first() {
                let view = message_view(first);
                year_first_chat = Some(YearFirstChat {
                    create_time: view.create_time,
                    create_time_str: view.create_time_str,
                    content: view.content,
                    is_sent_by_me: view.is_sent_by_me,
                    friend_name: friend_name.clone(),
                    first_three_messages: rows.iter().map(&message_view).collect(),
                    local_type: view.local_type,
                    app_msg_kind: view.app_msg_kind,
                    emoji_md5: view.emoji_md5,
                    emoji_cdn_url: view.emoji_cdn_url,
                });
            }
        }

        self.emit_progress("dual-report", "chat statistics…", 30, 100);
        let (b, e) = normalize_range(start, end);
        let mut cpp = wcdb.dual_report_stats(friend, b, e).map_err(|err| {
            AppError::native(format!("failed to get dual-report statistics: {err}"))
        })?;
        let counts = cpp
            .get_mut("counts")
            .map(Value::take)
            .unwrap_or_else(|| json!({}));
        let emoji_count = num(&counts["emoji"]);

        let (mut my_md5, mut my_url, mut my_count) = (None::<String>, None::<String>, -1i64);
        let (mut fr_md5, mut fr_url, mut fr_count) = (None::<String>, None::<String>, -1i64);
        // 只读数据库层只数表情的条数，双方最常用的表情在这里逐条扫描会话得出
        if emoji_count > 0 {
            let mut tally: Vec<(bool, String, Option<String>, i64)> = Vec::new();
            if let Ok(cursor) = wcdb.open_message_cursor(
                friend,
                500,
                Order::OldestFirst,
                crate::num::saturating_i32(start.max(0)),
                crate::num::saturating_i32(end.max(0)),
                Columns::Lite,
            ) {
                loop {
                    let Ok((rows, more)) = wcdb.fetch_message_batch(cursor) else {
                        break;
                    };
                    for row in &rows {
                        if row.local_type != 47 {
                            continue;
                        }
                        let (Some(md5), url) = emoji_of(&row.content) else {
                            continue;
                        };
                        let me = row.is_send;
                        match tally.iter_mut().find(|t| t.0 == me && t.1 == md5) {
                            Some(t) => {
                                t.3 += 1;
                                if t.2.is_none() {
                                    t.2 = url;
                                }
                            }
                            None => tally.push((me, md5, url, 1)),
                        }
                    }
                    if !more {
                        break;
                    }
                }
                let _ = wcdb.close_message_cursor(cursor);
            }
            type TallyRow = (bool, String, Option<String>, i64);
            let (mut my_top, mut fr_top): (Option<&TallyRow>, Option<&TallyRow>) = (None, None);
            for t in &tally {
                if t.0 {
                    if my_top.is_none_or(|m| t.3 > m.3) {
                        my_top = Some(t);
                    }
                } else if fr_top.is_none_or(|m| t.3 > m.3) {
                    fr_top = Some(t);
                }
            }
            if let Some(t) = my_top {
                (my_md5, my_url, my_count) = (Some(t.1.clone()), t.2.clone(), t.3);
            }
            if let Some(t) = fr_top {
                (fr_md5, fr_url, fr_count) = (Some(t.1.clone()), t.2.clone(), t.3);
            }
        }
        // 消息里没有地址的表情：用表情数据库中给它记的地址
        let stored_url = |md5: &Option<String>| {
            let url = wcdb.emoticon_cdn_url(md5.as_deref()?).ok()?;
            (!url.is_empty()).then_some(url)
        };
        let my_url = my_url.or_else(|| stored_url(&my_md5));
        let fr_url = fr_url.or_else(|| stored_url(&fr_md5));
        let stats = DualStats {
            total_messages: num(&counts["total"]),
            total_words: num(&counts["words"]),
            image_count: num(&counts["image"]),
            voice_count: num(&counts["voice"]),
            emoji_count,
            my_top_emoji_md5: my_md5,
            my_top_emoji_url: my_url,
            friend_top_emoji_md5: fr_md5,
            friend_top_emoji_url: fr_url,
            my_top_emoji_count: (my_count >= 0).then_some(my_count),
            friend_top_emoji_count: (fr_count >= 0).then_some(fr_count),
        };

        let exclude: HashSet<&str> = exclude_words.iter().map(String::as_str).collect();
        let mut filter = |key: &str| -> AppResult<Vec<PhraseCount>> {
            let list: Vec<PhraseCount> = from_native(&mut cpp, key)?.unwrap_or_default();
            Ok(list
                .into_iter()
                .filter(|p| !exclude.contains(p.phrase.as_str()))
                .collect())
        };
        let (top_phrases, clean_my, clean_fr) = (
            filter("phrases")?,
            filter("myPhrases")?,
            filter("friendPhrases")?,
        );
        let phrase_map = |list: &[PhraseCount]| -> Vec<(String, i64)> {
            list.iter().map(|p| (p.phrase.clone(), p.count)).collect()
        };
        let (my_map, fr_map) = (phrase_map(&clean_my), phrase_map(&clean_fr));
        let lookup = |m: &[(String, i64)], k: &str| {
            m.iter()
                .rev()
                .find(|(p, _)| p == k)
                .map(|(_, c)| *c)
                .unwrap_or(0)
        };
        let exclusive = |own: &[(String, i64)], other: &[(String, i64)]| -> Vec<PhraseCount> {
            let mut seen = HashSet::new();
            let mut v: Vec<(String, i64)> = Vec::new();
            for (phrase, _) in own {
                if !seen.insert(phrase.clone()) {
                    continue;
                }
                let c = lookup(own, phrase);
                let total = c + lookup(other, phrase);
                if c >= 2 && total > 0 && i64_f64(c) / i64_f64(total) >= 0.75 {
                    v.push((phrase.clone(), c));
                }
            }
            v.sort_by_key(|a| std::cmp::Reverse(a.1));
            v.truncate(20);
            v.into_iter()
                .map(|(phrase, count)| PhraseCount { phrase, count })
                .collect()
        };
        let my_excl = exclusive(&my_map, &fr_map);
        let fr_excl = exclusive(&fr_map, &my_map);

        let report = DualReport {
            year,
            self_name: my_name,
            self_avatar_url: self_avatar,
            friend_username: friend.to_string(),
            friend_name,
            friend_avatar_url: friend_avatar,
            first_chat,
            first_chat_messages,
            year_first_chat,
            stats,
            top_phrases,
            my_exclusive_phrases: my_excl,
            friend_exclusive_phrases: fr_excl,
            heatmap: from_native(&mut cpp, "heatmap")?,
            initiative: from_native(&mut cpp, "initiative")?,
            response: from_native(&mut cpp, "response")?,
            monthly: from_native(&mut cpp, "monthly")?,
            streak: from_native(&mut cpp, "streak")?,
        };
        self.emit_progress("dual-report", "done", 100, 100);
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_urls_with_broken_escapes_do_not_panic() {
        // `%` 后面紧跟多字节字符，在地址中和整条消息中各试一次
        assert_eq!(normalize_emoji_url("%a中").as_deref(), Some("%a中"));
        let xml = r#"<msg><emoji cdnurl="http://emoji.example/%a中?m=%E4%B8%AD" /></msg>"#;
        assert_eq!(
            extract_emoji_url(xml).as_deref(),
            Some("http://emoji.example/%a中?m=中")
        );
        assert_eq!(emoji_of(&format!("0:{xml}")).1, extract_emoji_url(xml));
        assert_eq!(
            normalize_emoji_url("http://e.example/%+5").as_deref(),
            Some("http://e.example/%+5"),
            "a sign is not a hex digit"
        );
    }

    #[test]
    fn a_report_names_an_app_message_as_the_chat_window_does() {
        let row = |local_type: i64, content: &str| MsgRow {
            local_type,
            content: content.into(),
            ..MsgRow::default()
        };
        let transfer = "<msg><appmsg><title>微信转账</title><type>2000</type></appmsg></msg>";
        // 转账保存为普通的 app 消息，以及在高 32 位带着自己的类型
        for local_type in [49, (2000 << 32) | 49] {
            assert_eq!(
                app_msg_kind_of(&row(local_type, transfer)).as_deref(),
                Some("transfer")
            );
        }
        assert_eq!(app_msg_kind_of(&row(1, "hi")), None);
        assert_eq!(
            app_msg_kind_of(&row(3, r#"<msg><img md5="x"/></msg>"#)),
            None
        );
    }
}
