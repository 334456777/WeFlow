//! 把消息显示成聊天记录：每条消息一行，排在发送当天的分隔线下面，写出发送者的名字、
//! 聊天窗口显示的内容（`[图片]`、`[语音 12″]`、文件的大小、回复引用的消息），以及从哪里接着读。

use serde_json::Value;
use weflow_core::colour::Role;
use weflow_core::message::is_system_message;
use weflow_core::render::display_width;

use super::layout::{note, one_line, verbose_hint, with_kind, wrap, Align, Style, Table, Text};
use super::{number, text, when, Names, Shown};

/// 发送者的名字最多占的列数。
const SENDER_COLUMNS: usize = 12;
/// 一页中每条消息最多占的行数；其余的留给 `--verbose`。
const MESSAGE_LINES: usize = 6;
/// 消息文字折行的最小宽度，不论终端有多窄。
const TEXT_COLUMNS: usize = 20;
/// 每天的分隔线最多占的列数。
const RULE_COLUMNS: usize = 44;

/// `message` 是否是系统提示（微信自己的提示、撤回的消息、拍一拍），显示为灰色，不写发送者。
fn is_notice(message: &Value) -> bool {
    is_system_message(text(message, "rawContent"), number(message, "localType"))
}

/// `message` 的发送者：账号本人为 `我`，否则是发送者在这个聊天里的名字，再否则是用户名；
/// 私聊中没有发送者时为对方。
fn sender(message: &Value, session_id: &str, names: &Names, style: &Style) -> Text {
    if number(message, "isSend") == 1 {
        return Text::styled(Role::Success, style.tr("Me", "我"));
    }
    let username = match text(message, "senderUsername") {
        "" if !session_id.ends_with("@chatroom") => session_id,
        username => username,
    };
    match names.get(username) {
        Some(name) => Text::plain(one_line(name)),
        None if username.is_empty() => Text::styled(Role::Muted, "?"),
        None => Text::plain(username),
    }
}

/// 聊天窗口显示的 `message` 的内容，加上语音消息的时长和文件的大小。
fn words_of(message: &Value) -> String {
    let content = message["parsedContent"].as_str().unwrap_or("").trim();
    let mut words = content.to_string();
    if let Some(seconds) = message["voiceDurationSeconds"].as_i64() {
        // 聊天窗口把语音消息标为 `[语音消息]`（#1263）：换成带时长的 `[语音 12″]`，后面的文字保留；
        // 内容不以它开头时，把时长加在末尾
        words = match content.strip_prefix("[语音消息]") {
            Some(rest) => format!("[语音 {seconds}″]{rest}"),
            None => format!("{content} {seconds}″"),
        };
    }
    // 在微信里转过文字的语音，后面接转出的文字（#1716）
    if let Some(transcript) = message["voiceTranscript"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        words = format!("{words} {transcript}");
    }
    if let Some(size) = message["fileSize"]
        .as_i64()
        .filter(|s| *s > 0 && text(message, "appMsgKind") == "file")
    {
        let size = crate::term::format_bytes(u64::try_from(size).unwrap_or(0));
        words = format!("{words} ({size})");
    }
    words
}

/// 回复引用的内容，单独占一行，灰色：`└ 引用 小测.：几点开周会？`。
fn quote(message: &Value, style: &Style) -> Option<Text> {
    let quoted = text(message, "quotedContent").trim();
    let who = one_line(text(message, "quotedSender"));
    if quoted.is_empty() && who.is_empty() {
        return None;
    }
    let mut line = format!("{}{}", style.glyphs.branch(), style.tr("quoting ", "引用 "));
    line.push_str(&who);
    if !quoted.is_empty() {
        if !who.is_empty() {
            line.push_str(style.colon());
        }
        line.push_str(&one_line(quoted));
    }
    Some(Text::styled(Role::Muted, line))
}

/// 聊天记录的排版：有没有发送者一列、这一列多宽，以及一条消息最多占几行。
struct Log<'a> {
    session_id: &'a str,
    names: &'a Names,
    style: &'a Style,
    senders: bool,
    sender_width: usize,
    max_lines: Option<usize>,
}

impl<'a> Log<'a> {
    /// `messages` 的排版：有发送者一列时，宽度取最长的名字，最多 [`SENDER_COLUMNS`] 列。
    fn new(
        messages: &[Value],
        session_id: &'a str,
        names: &'a Names,
        style: &'a Style,
        senders: bool,
    ) -> Self {
        let sender_width = if senders {
            messages
                .iter()
                .map(|m| sender(m, session_id, names, style).width())
                .max()
                .unwrap_or(0)
                .min(SENDER_COLUMNS)
        } else {
            0
        };
        Self {
            session_id,
            names,
            style,
            senders,
            sender_width,
            max_lines: Some(MESSAGE_LINES),
        }
    }

    /// 消息文字前面占的列数。
    fn lead(&self) -> usize {
        5 + 2
            + if self.senders {
                self.sender_width + 2
            } else {
                0
            }
    }

    /// `messages` 的各行，每天的消息上方有一条分隔线。
    fn lines(&self, messages: &[Value]) -> Vec<String> {
        let mut out = Vec::new();
        let mut day = None;
        for message in messages {
            let time = number(message, "createTime");
            let this_day = when::local(time).map(|t| t.date_naive());
            if this_day.is_some() && this_day != day {
                if let Some(d) = this_day {
                    out.push(self.rule(&when::day_heading(d, self.style)));
                }
                day = this_day;
            }
            out.extend(self.message(message));
        }
        out
    }

    /// 一天的分隔线，灰色：`──── 2026-11-23 周一 ────`。
    fn rule(&self, heading: &str) -> String {
        let total = self.style.width.min(RULE_COLUMNS);
        let fill = total.saturating_sub(display_width(heading) + 2);
        let left = fill / 2;
        let rule = self.style.glyphs.rule();
        let line = format!(
            "{} {heading} {}",
            rule.repeat(left.max(2)),
            rule.repeat((fill - left).max(2))
        );
        self.style.paint.paint(Role::Muted, &line)
    }

    /// 一条消息的各行。
    fn message(&self, message: &Value) -> Vec<String> {
        let style = self.style;
        let paint = style.paint;
        let clock = paint.paint(
            Role::Muted,
            &format!("{:<5}", when::clock(number(message, "createTime"))),
        );
        let room = style.width.saturating_sub(self.lead()).max(TEXT_COLUMNS);
        let notice = is_notice(message);
        let who = if self.senders && !notice {
            let who = sender(message, self.session_id, self.names, style).cut(self.sender_width);
            let pad = " ".repeat(self.sender_width - who.width());
            format!("{}{pad}  ", who.show(paint))
        } else if self.senders {
            " ".repeat(self.sender_width + 2)
        } else {
            String::new()
        };
        let blank = " ".repeat(self.lead());
        let words = words_of(message);
        let mut wrapped = wrap(&words, room);
        let all = wrapped.len();
        let cut = self.max_lines.is_some_and(|max| all > max);
        if let Some(max) = self.max_lines.filter(|_| cut) {
            wrapped.truncate(max - 1);
        }
        let mut out = Vec::with_capacity(wrapped.len() + 2);
        for (n, line) in wrapped.iter().enumerate() {
            let shown = if notice {
                Text::styled(Role::Muted, line.as_str())
            } else if n == 0 {
                with_kind(line)
            } else {
                Text::plain(line.as_str())
            };
            let lead = if n == 0 {
                format!("{clock}  {who}")
            } else {
                blank.clone()
            };
            out.push(
                format!("{lead}{}", shown.show(paint))
                    .trim_end()
                    .to_string(),
            );
        }
        if cut {
            let more = match style.lang {
                weflow_core::locale::Lang::Zh => format!("…（共 {all} 行，--verbose 显示全文）"),
                weflow_core::locale::Lang::En => {
                    format!("… ({all} lines in all; --verbose shows them)")
                }
            };
            out.push(format!("{blank}{}", paint.paint(Role::Muted, &more)));
        }
        if let Some(quote) = quote(message, style) {
            out.push(format!("{blank}{}", quote.cut(room).show(paint)));
        }
        out
    }
}

/// 聊天记录的标题：会话的名字、是不是群聊、有几条消息。
fn heading(session_id: &str, count: usize, names: &Names, style: &Style) -> String {
    let name = names.get(session_id).map_or(session_id, String::as_str);
    let mut rest = String::new();
    if session_id.ends_with("@chatroom") {
        rest.push_str(" · ");
        rest.push_str(style.tr("group chat", "群聊"));
    }
    rest.push_str(" · ");
    rest.push_str(&style.count(
        i64::try_from(count).unwrap_or(0),
        "message",
        "messages",
        "条",
    ));
    format!(
        "{}{}",
        style.paint.paint(Role::Strong, &one_line(name)),
        style.paint.paint(Role::Muted, &rest)
    )
}

/// `chat messages`：把会话的一页消息显示成聊天记录，顺序与这一页相同。
pub(super) fn page(
    data: &Value,
    session_id: &str,
    limit: i32,
    names: &Names,
    style: &Style,
) -> Option<Shown> {
    let messages = data.as_array()?;
    if messages.is_empty() {
        return Some(Shown::of(
            vec![style.tr("No messages", "没有消息").to_string()],
            None,
        ));
    }
    let mut lines = vec![
        heading(session_id, messages.len(), names, style),
        String::new(),
    ];
    lines.extend(Log::new(messages, session_id, names, style, true).lines(messages));
    let mut parts = Vec::new();
    let full = i32::try_from(messages.len()).is_ok_and(|n| limit > 0 && n >= limit);
    if let (true, Some(first), Some(last)) = (full, messages.first(), messages.last()) {
        let older = number(first, "createTime") >= number(last, "createTime");
        let cursor = text(last, "_cursor");
        if !cursor.is_empty() {
            let (words, flag) = if older {
                (style.tr("older", "更早的消息"), "--before")
            } else {
                (style.tr("newer", "更新的消息"), "--after")
            };
            parts.push(format!(
                "{words}{}weflow chat messages {session_id} {flag} {cursor}",
                style.colon()
            ));
        }
    }
    parts.push(verbose_hint(style));
    Some(Shown::of(lines, note(&parts, style)))
}

/// `chat message`：一条消息的全文。
pub(super) fn one(data: &Value, session_id: &str, names: &Names, style: &Style) -> Option<Shown> {
    data.as_object()?;
    let messages = std::slice::from_ref(data);
    let mut log = Log::new(messages, session_id, names, style, true);
    log.max_lines = None;
    let mut lines = vec![heading(session_id, 1, names, style)];
    lines.extend(log.lines(messages));
    Some(Shown::of(lines, note(&[verbose_hint(style)], style)))
}

/// 显示 `words`，让其中第一个 `keyword` 落在 `room` 列宽的前三分之一以内：匹配处在长消息靠后的位置时，
/// 前面省去的部分写成 `…`。每一处关键字都显示为柔和的黄色，ASCII 字母不分大小写。
fn around(words: &str, keyword: &str, room: usize) -> Text {
    let lower = words.to_ascii_lowercase();
    let key = keyword.to_ascii_lowercase();
    let mut start = 0;
    if let Some(at) = lower.find(&key).filter(|_| !key.is_empty()) {
        let before = display_width(&words[..at]);
        if before > room / 3 {
            let mut skip = before - room / 3;
            for (i, c) in words.char_indices() {
                if skip == 0 || i >= at {
                    start = i;
                    break;
                }
                skip = skip.saturating_sub(display_width(c.encode_utf8(&mut [0; 4])));
                start = i + c.len_utf8();
            }
        }
    }
    let mut out = if start > 0 {
        Text::styled(Role::Muted, "…")
    } else {
        Text::default()
    };
    let rest = &words[start..];
    let rest_lower = &lower[start..];
    let mut from = 0;
    while let Some(at) = rest_lower[from..].find(&key).filter(|_| !key.is_empty()) {
        let at = from + at;
        out = out
            .then(&rest[from..at])
            .then_as(Role::Highlight, &rest[at..at + key.len()]);
        from = at + key.len();
    }
    out.then(&rest[from..])
}

/// `chat search`：每条结果一行，带会话和发送者，关键字显示为柔和的黄色。
pub(super) fn search(
    data: &Value,
    keyword: &str,
    limit: i32,
    offset: i32,
    names: &Names,
    style: &Style,
) -> Option<Shown> {
    let hits = data.as_array()?;
    let name = |username: &str| {
        names
            .get(username)
            .map_or(username, String::as_str)
            .to_string()
    };
    let mut table = Table::new(&[
        (style.tr("time", "时间"), Align::Left),
        (style.tr("conversation", "会话"), Align::Left),
        (style.tr("sender", "发送者"), Align::Left),
        (style.tr("message", "内容"), Align::Left),
    ])
    .cap(1, 16)
    .cap(2, SENDER_COLUMNS);
    let mut rows = Vec::new();
    for hit in hits {
        let session = text(hit, "_session_id");
        rows.push((
            Text::styled(Role::Muted, when::stamp(number(hit, "createTime"), style)),
            Text::plain(one_line(&name(session))),
            sender(hit, session, names, style),
            one_line(&words_of(hit)),
        ));
    }
    // 内容一列取其他列剩下的宽度
    let others = rows
        .iter()
        .map(|(t, s, w, _)| (t.width(), s.width().min(16), w.width().min(SENDER_COLUMNS)))
        .fold((0, 0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)));
    let room = style
        .width
        .saturating_sub(others.0 + others.1 + others.2 + 6)
        .max(TEXT_COLUMNS);
    for (time, session, who, words) in rows {
        table.row(vec![time, session, who, around(&words, keyword, room)]);
    }
    let mut parts = vec![style.count(
        i64::try_from(hits.len()).unwrap_or(0),
        "hit",
        "hits",
        "条结果",
    )];
    if i32::try_from(hits.len()).is_ok_and(|n| limit > 0 && n >= limit) {
        let next = offset.saturating_add(limit);
        parts.push(match style.lang {
            weflow_core::locale::Lang::Zh => format!("--offset {next} 看后面的结果"),
            weflow_core::locale::Lang::En => format!("--offset {next} shows the next ones"),
        });
    }
    parts.push(verbose_hint(style));
    let lines = if table.is_empty() {
        vec![style.tr("Nothing found", "没有找到").to_string()]
    } else {
        table.lines(style)
    };
    Some(Shown::of(lines, note(&parts, style)))
}

/// `group member-messages`：一位成员在群里的消息，显示成不带发送者一列的聊天记录。
pub(super) fn member(
    data: &Value,
    chatroom_id: &str,
    username: &str,
    limit: usize,
    names: &Names,
    style: &Style,
) -> Option<Shown> {
    let messages = data["messages"].as_array()?;
    let who = names.get(username).map_or(username, String::as_str);
    let group = names.get(chatroom_id).map_or(chatroom_id, String::as_str);
    let mut lines = vec![format!(
        "{}{}",
        style.paint.paint(Role::Strong, &one_line(who)),
        style.paint.paint(
            Role::Muted,
            &format!(
                "{}{} · {}",
                style.tr(" in ", " · "),
                one_line(group),
                style.count(
                    i64::try_from(messages.len()).unwrap_or(0),
                    "message",
                    "messages",
                    "条"
                )
            )
        )
    )];
    if messages.is_empty() {
        lines.push(style.tr("No messages", "没有消息").to_string());
    } else {
        lines.push(String::new());
        lines.extend(Log::new(messages, chatroom_id, names, style, false).lines(messages));
    }
    let mut parts = Vec::new();
    if data["hasMore"] == true {
        let next = number(data, "nextCursor");
        let words = style.tr("more", "更多");
        let limit = if limit == 50 {
            String::new()
        } else {
            format!(" --limit {limit}")
        };
        parts.push(format!(
            "{words}{}weflow group member-messages {chatroom_id} {username}{limit} --cursor {next}",
            style.colon()
        ));
    }
    parts.push(verbose_hint(style));
    Some(Shown::of(lines, note(&parts, style)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::layout::tests::style;
    use chrono::{Local, TimeZone};
    use serde_json::json;
    use weflow_core::locale::Lang;

    fn at(d: u32, h: u32, m: u32) -> i64 {
        Local
            .with_ymd_and_hms(2026, 11, d, h, m, 0)
            .unwrap()
            .timestamp()
    }

    fn names() -> Names {
        [
            ("g@chatroom", "示例群聊"),
            ("wxid_a", "成员A"),
            ("wxid_b", "测试员."),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    #[test]
    fn a_page_reads_as_a_chat_log() {
        let data = json!([
            { "localType": 43, "createTime": at(23, 11, 16), "isSend": 1, "senderUsername": "wxid_me",
              "parsedContent": "[视频]", "rawContent": "<msg/>", "_cursor": "c1" },
            { "localType": 244_813_135_921_i64, "createTime": at(23, 11, 10), "isSend": 0,
              "senderUsername": "wxid_a", "parsedContent": "改到周四下午", "quotedContent": "几点开周会？",
              "quotedSender": "我", "_cursor": "c2" },
            { "localType": 34, "createTime": at(22, 23, 40), "isSend": 0, "senderUsername": "wxid_b",
              "parsedContent": "[语音消息]", "voiceDurationSeconds": 12, "_cursor": "c3" },
            { "localType": 10000, "createTime": at(22, 23, 39), "isSend": 0,
              "parsedContent": "成员A 拍了拍 测试员.", "_cursor": "c4" },
        ]);
        let shown = page(&data, "g@chatroom", 4, &names(), &style(Lang::Zh, 60)).unwrap();
        assert_eq!(
            shown.body,
            "示例群聊 · 群聊 · 4 条\n\
             \n\
             ─────────── 2026-11-23 周一 今天 ───────────\n\
             11:16  我       [视频]\n\
             11:10  成员A    改到周四下午\n\
             \x20               └ 引用 我：几点开周会？\n\
             ─────────── 2026-11-22 周日 昨天 ───────────\n\
             23:40  测试员.  [语音 12″]\n\
             23:39           成员A 拍了拍 测试员.\n"
        );
        assert_eq!(
            shown.note.as_deref(),
            Some("更早的消息：weflow chat messages g@chatroom --before c4 · --verbose 显示全部字段\n")
        );
    }

    /// 在微信里转过文字的语音写成 `[语音 12″] 明天见`；只有空白的不写（#1716）。
    #[test]
    fn a_transcribed_voice_reads_with_its_text() {
        let voice = |transcript: &str| {
            json!({ "localType": 34, "parsedContent": "[语音消息]", "voiceDurationSeconds": 12,
                    "voiceTranscript": transcript })
        };
        assert_eq!(words_of(&voice(" 明天见\n")), "[语音 12″] 明天见");
        assert_eq!(words_of(&voice(" ")), "[语音 12″]");
    }

    /// 系统消息不写发送者，不论是由 `localType` 还是由内容判出的；别的写（#1638）。
    #[test]
    fn a_notice_has_no_sender_whatever_tells_it_is_one() {
        let sysmsg = "<sysmsg type=\"x\"><plain>p</plain></sysmsg>";
        let pat = "<msg><appmsg><title>t</title><type>62</type></appmsg></msg>";
        let link = "<msg><appmsg><title><![CDATA[<sysmsg>]]></title><type>5</type></appmsg></msg>";
        for (local_type, raw, notice) in [
            (10000, "p", true),
            (10002, sysmsg, true),
            ((7_i64 << 32) | 10002, "p", true),
            (12345, sysmsg, true),
            (49, sysmsg, true),
            (49, pat, true),
            ((62 << 32) | 49, "", true),
            ((62 << 32) | 49, pat, true),
            (1, sysmsg, false),
            (49, link, false),
            (12345, "p", false),
            ((7 << 32) | 3, "<msg><img/></msg>", false),
        ] {
            let data = json!([{ "localType": local_type, "createTime": at(23, 9, 0), "isSend": 0,
                "senderUsername": "wxid_a", "parsedContent": "words", "rawContent": raw }]);
            let shown = page(&data, "g@chatroom", 50, &names(), &style(Lang::Zh, 60)).unwrap();
            assert!(shown.body.contains("words"), "{}", shown.body);
            assert_eq!(
                shown.body.contains("成员A"),
                !notice,
                "{raw} as {local_type}: {}",
                shown.body
            );
        }
    }

    #[test]
    fn a_long_message_is_cut_to_a_few_lines() {
        let long: Vec<String> = (1..=10).map(|n| format!("line {n}")).collect();
        let data = json!([{ "localType": 1, "createTime": at(23, 9, 0), "isSend": 1,
                             "parsedContent": long.join("\n") }]);
        let shown = page(&data, "wxid_a", 50, &names(), &style(Lang::En, 60)).unwrap();
        assert!(shown.body.contains("line 5\n"), "{}", shown.body);
        assert!(!shown.body.contains("line 6"), "{}", shown.body);
        assert!(shown
            .body
            .contains("(10 lines in all; --verbose shows them)"));
        // 比上限短的一页就是最后一页，附注里没有翻页的命令
        assert_eq!(shown.note.as_deref(), Some("--verbose shows every field\n"));
    }

    #[test]
    fn a_hit_is_shown_around_its_keyword() {
        let words = format!("{}开会改到周四", "很长的开头".repeat(10));
        let shown = around(&words, "开会", 20);
        assert!(
            shown.plain_text().starts_with('…'),
            "{}",
            shown.plain_text()
        );
        assert!(shown.plain_text().contains("开会改到周四"));
        assert_eq!(
            around("Hello World", "world", 40).plain_text(),
            "Hello World"
        );
    }
}
