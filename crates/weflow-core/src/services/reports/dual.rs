//! 双人报告：依次读出双方的名字和头像（[`Pair`]）、第一次聊天、数据库层的聊天统计、
//! 逐条数出的双方最常用的表情（[`top_stickers`]）和常用语（[`Phrases`]），组成契约里的 [`DualReport`]。

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ops::ControlFlow;

use chrono::{Datelike, Local, TimeZone, Timelike};

use super::{checked_year, read_batches, year_range};
use crate::contract::{
    DualInitiative, DualMessage, DualReport, DualResponse, DualStats, DualStreak, PhraseCount,
    YearFirstChat,
};
use crate::error::{AppError, AppResult};
use crate::message::emoji::percent_decode;
use crate::message::xml::rx;
use crate::num::{count_i64, i64_f64, saturating_i32};
use crate::services::identity::read_or_absent;
use crate::services::{normalize_range, ServiceHub};
use weflow_native::msg_row::MsgRow;
use weflow_native::report::{DualReportStats, Phrase};
use weflow_native::wcdb::{Databases, Wcdb};

/// 表情消息的类型（`local_type`）。
const STICKER_TYPE: i64 = 47;
/// 第一次聊天和这一年的第一次聊天各列出最早的这么多条消息。
const FIRST_MESSAGES: usize = 10;
/// 数表情时每次从游标取的消息条数。
const STICKER_BATCH: i32 = 500;
/// 一方说了至少这么多次的话才可能是这一方独有的常用语。
const EXCLUSIVE_MIN_COUNT: i64 = 2;
/// 一句话的次数至少有这么大的比例出自一方，才是这一方独有的常用语。
const EXCLUSIVE_SHARE: f64 = 0.75;
/// 各自独有的常用语最多列出这么多条。
const EXCLUSIVE_PHRASES: usize = 20;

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
    /// 与好友 `friend` 在 `year` 年（`0` 为所有年份）的双人报告，常用语不含 `exclude_words`。
    ///
    /// # Errors
    /// `year` 既不是 `0`（所有年份）也不是 1970 到 2100 之间的年份时返回 `invalid_arguments`；
    /// 账号没有配置好时返回配置错误，读取数据库或统计失败时返回数据库层的错误。
    pub fn report_dual(
        &self,
        friend: &str,
        year: i32,
        exclude_words: &[String],
    ) -> AppResult<DualReport> {
        let year = checked_year(year)?;
        self.emit_progress("dual-report", "connecting…", 5, 100);
        let (wcdb, wxid, own_name) = self.report_connect()?;
        // 报告先读好友的联系人信息，再读消息
        wcdb.prefetch(&[Databases::Contacts, Databases::Messages])
            .map_err(AppError::from_native)?;
        let span = year_range(year);
        let pair = self.dual_pair(&wcdb, friend, &own_name, &wxid)?;

        self.emit_progress("dual-report", "first messages…", 15, 100);
        let (first_chat, first_chat_messages) = first_chat(&wcdb, friend)?;
        // 所有年份的报告没有「这一年的第一次聊天」
        let year_first_chat = if year == 0 {
            None
        } else {
            year_first_chat(&wcdb, friend, span, &pair.friend_name)?
        };

        self.emit_progress("dual-report", "chat statistics…", 30, 100);
        let (begin, end) = normalize_range(span.0, span.1);
        let counted = wcdb.dual_report_stats(friend, begin, end).map_err(|err| {
            AppError::native(format!("failed to get dual-report statistics: {err}"))
        })?;
        let stats = dual_stats(&wcdb, friend, span, &counted)?;
        let phrases = Phrases::new(
            counted.phrases,
            counted.my_phrases,
            counted.friend_phrases,
            exclude_words,
        );

        let report = DualReport {
            year,
            self_name: pair.self_name,
            self_avatar_url: pair.self_avatar,
            friend_username: friend.to_string(),
            friend_name: pair.friend_name,
            friend_avatar_url: pair.friend_avatar,
            first_chat,
            first_chat_messages,
            year_first_chat,
            stats,
            top_phrases: phrases.top,
            my_exclusive_phrases: phrases.mine,
            friend_exclusive_phrases: phrases.friend,
            heatmap: Some(counted.heatmap.map(Vec::from).into()),
            initiative: Some(DualInitiative {
                initiated: counted.initiated,
                received: counted.received,
            }),
            response: counted.response.map(|r| DualResponse {
                avg: r.average,
                fastest: r.fastest,
                slowest: r.slowest,
                count: count_i64(r.count),
            }),
            monthly: Some(counted.monthly.into_iter().collect()),
            streak: counted.streak.map(|s| DualStreak {
                days: s.days,
                start_date: s.start,
                end_date: s.end,
            }),
        };
        self.emit_progress("dual-report", "done", 100, 100);
        Ok(report)
    }

    /// 双方的显示名和头像：依次读好友和账号的名称（[`Self::own_account_name`]）的显示名，
    /// 后者没有别的名字时再读裸 wxid 的；最后一次读出三者的头像。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn dual_pair(&self, wcdb: &Wcdb, friend: &str, own_name: &str, wxid: &str) -> AppResult<Pair> {
        let name = |username: &str| -> AppResult<Option<String>> {
            let mut names = self.read_contact_names(wcdb, &[username.to_string()])?;
            Ok(names.remove(username))
        };
        let friend_name = name(friend)?.unwrap_or_else(|| friend.to_string());
        let mut self_name = name(own_name)?.unwrap_or_else(|| own_name.to_string());
        if self_name == own_name && !wxid.is_empty() && wxid != own_name {
            self_name = name(wxid)?.unwrap_or_else(|| wxid.to_string());
        }
        let mut seen = HashSet::new();
        let candidates: Vec<String> = [friend, own_name, wxid]
            .into_iter()
            .filter(|s| !s.is_empty() && seen.insert(*s))
            .map(str::to_string)
            .collect();
        let avatars = self.read_contact_avatars(wcdb, &candidates)?;
        Ok(Pair {
            self_avatar: avatars.get(own_name).or_else(|| avatars.get(wxid)).cloned(),
            friend_avatar: avatars.get(friend).cloned(),
            self_name,
            friend_name,
        })
    }
}

/// 双人报告的两个人：账号所有者和好友的显示名和头像。
struct Pair {
    self_name: String,
    self_avatar: Option<String>,
    friend_name: String,
    friend_avatar: Option<String>,
}

// ── 第一次聊天 ──

/// 会话 `session` 在 `begin` 到 `end`（秒；`end` 不大于 0 时到现在）之内最早的至多 [`FIRST_MESSAGES`] 条消息。
///
/// # Errors
/// 读不出消息时返回数据库层的错误。
fn first_messages(wcdb: &Wcdb, session: &str, (begin, end): (i64, i64)) -> AppResult<Vec<MsgRow>> {
    let end = if end > 0 {
        end
    } else {
        chrono::Utc::now().timestamp()
    };
    let mut rows: Vec<MsgRow> = Vec::new();
    let size = saturating_i32(FIRST_MESSAGES);
    read_batches(wcdb, session, size, (begin, end), |batch| {
        rows.extend(batch.into_iter().take(FIRST_MESSAGES - rows.len()));
        if rows.len() >= FIRST_MESSAGES {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })?;
    Ok(rows)
}

/// 双人报告中的一条消息。发送者（`sender_username`）只有第一次聊天的那一条才写，这里不写。
fn dual_message(row: &MsgRow) -> DualMessage {
    let create_ms = row.create_time.unwrap_or(0) * 1000;
    let (emoji_md5, emoji_cdn_url) = if row.local_type == STICKER_TYPE {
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
        local_type: row.local_type,
        app_msg_kind: app_msg_kind_of(row),
        emoji_md5,
        emoji_cdn_url,
    }
}

/// 双方的第一次聊天：最早的那条消息（写发送者），以及最早的几条消息。
///
/// # Errors
/// 读不出消息时返回数据库层的错误。
fn first_chat(wcdb: &Wcdb, friend: &str) -> AppResult<(Option<DualMessage>, Vec<DualMessage>)> {
    let rows = first_messages(wcdb, friend, (0, 0))?;
    let first = rows.first().map(|row| DualMessage {
        sender_username: row.sender.clone(),
        ..dual_message(row)
    });
    Ok((first, rows.iter().map(dual_message).collect()))
}

/// 这一年（`span`）的第一次聊天，好友的名字是 `friend_name`；这一年没有消息时为 `None`。
///
/// # Errors
/// 读不出消息时返回数据库层的错误。
fn year_first_chat(
    wcdb: &Wcdb,
    friend: &str,
    span: (i64, i64),
    friend_name: &str,
) -> AppResult<Option<YearFirstChat>> {
    let rows = first_messages(wcdb, friend, span)?;
    let Some(first) = rows.first().map(dual_message) else {
        return Ok(None);
    };
    Ok(Some(YearFirstChat {
        create_time: first.create_time,
        create_time_str: first.create_time_str,
        content: first.content,
        is_sent_by_me: first.is_sent_by_me,
        friend_name: friend_name.to_string(),
        first_three_messages: rows.iter().map(dual_message).collect(),
        local_type: first.local_type,
        app_msg_kind: first.app_msg_kind,
        emoji_md5: first.emoji_md5,
        emoji_cdn_url: first.emoji_cdn_url,
    }))
}

// ── 聊天统计和最常用的表情 ──

/// 聊天统计：数据库层的计数（`counted`），加上逐条数出的双方最常用的表情（[`top_stickers`]）。
///
/// # Errors
/// 读不出消息或表情时返回数据库层的错误。
fn dual_stats(
    wcdb: &Wcdb,
    friend: &str,
    span: (i64, i64),
    counted: &DualReportStats,
) -> AppResult<DualStats> {
    // 只读数据库层只数表情的条数，双方最常用的表情在这里逐条扫描会话得出
    let (mine, theirs) = if counted.emojis > 0 {
        top_stickers(wcdb, friend, span)?
    } else {
        (None, None)
    };
    let stored = |top: Option<TopSticker>| top.map(|t| t.or_stored_url(wcdb)).transpose();
    let (my_md5, my_url, my_count) = TopSticker::into_parts(stored(mine)?);
    let (fr_md5, fr_url, fr_count) = TopSticker::into_parts(stored(theirs)?);
    Ok(DualStats {
        total_messages: count_i64(counted.total),
        total_words: counted.words,
        image_count: counted.images,
        voice_count: counted.voices,
        emoji_count: counted.emojis,
        my_top_emoji_md5: my_md5,
        my_top_emoji_url: my_url,
        friend_top_emoji_md5: fr_md5,
        friend_top_emoji_url: fr_url,
        my_top_emoji_count: my_count,
        friend_top_emoji_count: fr_count,
    })
}

/// 逐条读会话 `friend` 在 `span` 之内的表情消息，数出账号所有者和好友各自最常用的表情；没有 md5 的表情不算。
///
/// # Errors
/// 读不出消息时返回数据库层的错误。
fn top_stickers(
    wcdb: &Wcdb,
    friend: &str,
    span: (i64, i64),
) -> AppResult<(Option<TopSticker>, Option<TopSticker>)> {
    let (mut mine, mut theirs) = (StickerTally::default(), StickerTally::default());
    read_batches(wcdb, friend, STICKER_BATCH, span, |rows| {
        for row in rows.iter().filter(|row| row.local_type == STICKER_TYPE) {
            if let (Some(md5), url) = emoji_of(&row.content) {
                let tally = if row.is_send { &mut mine } else { &mut theirs };
                tally.see(md5, url);
            }
        }
        ControlFlow::Continue(())
    })?;
    Ok((mine.top(), theirs.top()))
}

/// 一方的一个表情：md5、地址和发了几次。
struct TopSticker {
    md5: String,
    url: Option<String>,
    count: i64,
}

impl TopSticker {
    /// 消息里没有地址时，用表情数据库中给它记的地址。
    ///
    /// # Errors
    /// 读不出表情数据库时返回数据库层的错误；没有表情数据库的账号没有记录。
    fn or_stored_url(mut self, wcdb: &Wcdb) -> AppResult<Self> {
        if self.url.is_none() {
            let stored = read_or_absent(wcdb.emoticon_cdn_url(&self.md5))?;
            self.url = Some(stored).filter(|url| !url.is_empty());
        }
        Ok(self)
    }

    /// 契约里的 md5、地址和次数；没有表情时三者都为 `None`。
    fn into_parts(top: Option<Self>) -> (Option<String>, Option<String>, Option<i64>) {
        top.map_or((None, None, None), |t| (Some(t.md5), t.url, Some(t.count)))
    }
}

/// 一方发的表情按 md5 计数，按第一次出现的顺序排列。
#[derive(Default)]
struct StickerTally(Vec<TopSticker>);

impl StickerTally {
    /// 数一个表情；先前数到的同一个表情还没有地址时，记下这一次的 `url`。
    fn see(&mut self, md5: String, url: Option<String>) {
        match self.0.iter_mut().find(|t| t.md5 == md5) {
            Some(t) => {
                t.count += 1;
                if t.url.is_none() {
                    t.url = url;
                }
            }
            None => self.0.push(TopSticker { md5, url, count: 1 }),
        }
    }

    /// 次数最多的表情；一样多时取先出现的。
    fn top(self) -> Option<TopSticker> {
        self.0
            .into_iter()
            .reduce(|best, t| if t.count > best.count { t } else { best })
    }
}

// ── 常用语 ──

/// 常用语：去掉排除词后双方的常用语，以及各自独有的常用语（[`exclusive`]）。
struct Phrases {
    top: Vec<PhraseCount>,
    mine: Vec<PhraseCount>,
    friend: Vec<PhraseCount>,
}

impl Phrases {
    /// 双方的（`top`）、账号所有者的（`mine`）和好友的（`theirs`）常用语，去掉 `exclude_words`。
    fn new(
        top: Vec<Phrase>,
        mine: Vec<Phrase>,
        theirs: Vec<Phrase>,
        exclude_words: &[String],
    ) -> Self {
        let exclude: HashSet<&str> = exclude_words.iter().map(String::as_str).collect();
        let kept = |list: Vec<Phrase>| -> Vec<PhraseCount> {
            list.into_iter()
                .filter(|p| !exclude.contains(p.text.as_str()))
                .map(PhraseCount::from)
                .collect()
        };
        let (mine, theirs) = (kept(mine), kept(theirs));
        Self {
            mine: exclusive(&mine, &theirs),
            friend: exclusive(&theirs, &mine),
            top: kept(top),
        }
    }
}

/// `own` 中这一方独有的常用语：说了至少 [`EXCLUSIVE_MIN_COUNT`] 次，
/// 而且与另一方（`other`）合起来的次数中至少 [`EXCLUSIVE_SHARE`] 出自这一方；
/// 按次数从多到少列出前 [`EXCLUSIVE_PHRASES`] 条。一份列表中有同一句话的几项时，按最后一项的次数算。
fn exclusive(own: &[PhraseCount], other: &[PhraseCount]) -> Vec<PhraseCount> {
    let count = |list: &[PhraseCount], phrase: &str| {
        list.iter()
            .rev()
            .find(|p| p.phrase == phrase)
            .map_or(0, |p| p.count)
    };
    let mut seen = HashSet::new();
    let mut found: Vec<PhraseCount> = Vec::new();
    for p in own {
        if !seen.insert(p.phrase.as_str()) {
            continue;
        }
        let said = count(own, &p.phrase);
        let total = said + count(other, &p.phrase);
        if said >= EXCLUSIVE_MIN_COUNT
            && total > 0
            && i64_f64(said) / i64_f64(total) >= EXCLUSIVE_SHARE
        {
            found.push(PhraseCount {
                phrase: p.phrase.clone(),
                count: said,
            });
        }
    }
    found.sort_by_key(|p| Reverse(p.count));
    found.truncate(EXCLUSIVE_PHRASES);
    found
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
