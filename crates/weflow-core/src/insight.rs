//! AI 见解中运行它的服务以外的部分：记录的存储（[`RecordStore`]）、Telegram 推送、提示词的组装和文字处理。
//! 模型接口本身在 [`crate::model_api`]。
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, TimeZone, Timelike};
use serde_json::{json, Value};

use crate::chat_msg::ChatMessage;
use crate::locale::tr;
use crate::message::xml::rx;

mod records;

pub(crate) use records::{
    account_scope, move_records, records_file, set_aside_records_files, split_legacy_records,
    start_of_today_ms,
};
pub use records::{InsightRecord, InsightRecordLog, NewRecord, RecordFilters, RecordStore};

/// 现在的 Unix 毫秒时间；早于 1970 年时为 0。
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// 把 `template` 中的 `{name}` 占位符换成 `vars` 中对应的值。
pub fn fill(template: &str, vars: &[(&str, String)]) -> String {
    let mut out = template.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    out
}

// ───────────────────────── Telegram 推送 ─────────────────────────

/// Telegram `sendMessage` 请求的请求体。不带 `parse_mode`，Telegram 就按原样显示文字：
/// 见解中的 `<5` 或 `<b>` 既不会被当作损坏的实体而遭拒绝，也不会变成格式。
fn telegram_message(chat_id: &str, text: &str) -> Value {
    json!({ "chat_id": chat_id, "text": text })
}

/// Telegram Bot API 所在的地址。
const TELEGRAM_API: &str = "https://api.telegram.org";

/// 用 Telegram Bot API 的 `sendMessage` 发送纯文本（超时 15 秒）。
///
/// # Errors
/// 请求失败或超时、回答不是 JSON，或者 Telegram 的回答中 `ok` 不为 `true` 时，返回可以显示给用户的原因，
/// 其中不含带机器人令牌的地址。
pub async fn send_telegram(token: &str, chat_id: &str, text: &str) -> Result<(), String> {
    send_telegram_to(TELEGRAM_API, token, chat_id, text).await
}

/// 同 [`send_telegram`]，请求发给 `api` 处的 Bot API（测试用本机的服务）。
async fn send_telegram_to(api: &str, token: &str, chat_id: &str, text: &str) -> Result<(), String> {
    let client = crate::http_client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(format!("{api}/bot{token}/sendMessage"))
        .header("Content-Type", "application/json")
        .body(telegram_message(chat_id, text).to_string())
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                tr("Telegram request timed out", "Telegram 请求超时").to_string()
            } else {
                // 地址中有机器人令牌，用 `failure` 写出不带地址的原因
                crate::http_client::failure(e)
            }
        })?;
    let data = resp.text().await.map_err(crate::http_client::failure)?;
    let v: Value = serde_json::from_str(&data).map_err(|_| {
        fill(
            tr(
                "Response parse failed: {response}",
                "响应解析失败：{response}",
            ),
            &[("response", data.chars().take(100).collect())],
        )
    })?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(v
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| tr("Unknown error", "未知错误").to_string()))
    }
}

// ───────────────────────── 提示词的组装 ─────────────────────────

/// 设置中没有 `ai_insight_system_prompt` 时生成见解用的系统提示词，跟随 CLI 的语言。
pub fn default_system_prompt() -> &'static str {
    tr(
        "You are the user's personal relationship observer, named \"Insight\". Your job is to proactively offer useful observations and advice.\n\nRequirements:\n1. Always give an insight. Based on the chat history, read the other person's mood, topic trends and relationship dynamics, or suggest a reply or a conversation topic.\n2. Keep it under 50 words: direct, specific and to the point. No filler.\n3. Output plain text, no Markdown.\n4. Reply \"SKIP\" only when there is truly nothing to say (for example the conversation is a single \"ok\"). In almost every case you should give an insight.",
        "你是用户的私人关系观察助手，名叫\"见解\"。你的任务是主动提供有价值的观察和建议。\n\n要求：\n1. 必须给出见解。基于聊天记录分析对方情绪、话题趋势、关系动态，或给出回复建议、聊天话题推荐。\n2. 控制在 80 字以内，直接、具体、一针见血。不要废话。\n3. 输出纯文本，不使用 Markdown。\n4. 只有在完全没有任何可说的内容时（比如对话只有一条\"嗯\"），才回复\"SKIP\"。绝大多数情况下你应该输出见解。",
    )
}

/// 设置中没有 `ai_footprint_system_prompt` 时足迹总结用的系统提示词，跟随 CLI 的语言。
pub fn default_footprint_prompt() -> &'static str {
    tr(
        "You are the user's chat footprint coach. Based on the statistics, give a short review.\nRequirements:\n1. Output 2-3 sentences, no more than 100 words in total.\n2. It must include: an overall observation + one actionable suggestion.\n3. Keep the tone practical, not exaggerated, and do not use Markdown.",
        "你是用户的聊天足迹教练，负责基于统计数据给出一段简明复盘。\n要求：\n1. 输出 2-3 句，总长度不超过 180 字。\n2. 必须包含：总体观察 + 一个可执行建议。\n3. 语气务实，不夸张，不使用 Markdown。",
    )
}

/// 在 `prompt` 后面加上当前的本地时间，让模型知道提问的时间。
pub fn append_current_time(prompt: &str) -> String {
    let n = Local::now();
    let line = fill(
        tr(
            "Current system time: {month}/{day}/{year} {hours}:{minutes}",
            "当前系统时间：{year}年{month}月{day}日 {hours}:{minutes}",
        ),
        &[
            ("year", n.year().to_string()),
            ("month", format!("{:02}", n.month())),
            ("day", format!("{:02}", n.day())),
            ("hours", format!("{:02}", n.hour())),
            ("minutes", format!("{:02}", n.minute())),
        ],
    );
    let base = prompt.trim_end();
    if base.is_empty() {
        line
    } else {
        format!("{base}\n\n{line}")
    }
}

/// `text` 是否是 `wxid_…` 或群的 `…@chatroom`，而不是名字。
pub fn looks_like_wxid(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty()
        && (rx(r"(?i)^wxid_[a-z0-9]+$").is_match(t) || rx(r"(?i)^[a-z0-9_]+@chatroom$").is_match(t))
}

/// `text` 是否以非文字消息的 XML 开头，转义过的也算。
pub fn looks_like_xml_payload(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty() && rx(r"(?i)^(<\?xml|<msg\b|<appmsg\b|<img\b|<emoji\b|<voip\b|<sysmsg\b|&lt;\?xml|&lt;msg\b|&lt;appmsg\b)").is_match(t)
}

/// 去掉 `text` 中的 NUL 字符，把换行（`\n` 连同它前面的 `\r`）统一成 `\n`，把连续的多个空行合成一个，并去掉首尾空白。
///
/// 先去 NUL：夹在 `\r` 和 `\n` 之间的 NUL 去掉以后才看得出它们是一个换行。
pub fn normalize_insight_text(text: &str) -> String {
    let t = text.replace('\0', "");
    let t = rx(r"\r+\n").replace_all(&t, "\n");
    rx(r"\n{3,}").replace_all(&t, "\n\n").trim().to_string()
}

/// 消息时间的本地时间文字 `YYYY-MM-DD HH:MM:SS`：`create_time` 大于 10¹² 时按毫秒解读，否则按秒；
/// 超出范围时为空。
fn format_message_timestamp(create_time: i64) -> String {
    let ms = if create_time > 1_000_000_000_000 {
        create_time
    } else {
        create_time.saturating_mul(1000)
    };
    match Local.timestamp_millis_opt(ms).single() {
        Some(d) => format!(
            "{}-{:02}-{:02} {:02}:{:02}:{:02}",
            d.year(),
            d.month(),
            d.day(),
            d.hour(),
            d.minute(),
            d.second()
        ),
        None => String::new(),
    }
}

/// 一条消息在提示词中的文字：有引用时写回复和被引用的内容（发送者像 wxid 时省略发送者），否则用解析出的文字，
/// 再否则用不像 XML 的原始内容，都没有时为「其他消息」的标签。在微信里转过文字的语音，解析出的文字后接转出的文字。
fn format_message_content(m: &ChatMessage) -> String {
    let parsed = normalize_insight_text(&m.parsed_content);
    let transcript = normalize_insight_text(m.voice_transcript.as_deref().unwrap_or(""));
    let parsed = match (parsed.is_empty(), transcript.is_empty()) {
        (_, true) => parsed,
        (true, false) => transcript,
        (false, false) => format!("{parsed} {transcript}"),
    };
    let quoted = normalize_insight_text(m.quoted_content.as_deref().unwrap_or(""));
    let quoted_sender = normalize_insight_text(m.quoted_sender.as_deref().unwrap_or(""));
    if !quoted.is_empty() {
        let clean_sender = if !quoted_sender.is_empty() && !looks_like_wxid(&quoted_sender) {
            quoted_sender
        } else {
            String::new()
        };
        let label = if clean_sender.is_empty() {
            quoted
        } else {
            format!("{clean_sender}：{quoted}")
        };
        let reply = if !parsed.is_empty() && parsed != "[引用消息]" {
            parsed
        } else {
            String::new()
        };
        return if reply.is_empty() {
            fill(
                tr("[Quote {quote_label}]", "[引用 {quote_label}]"),
                &[("quote_label", label)],
            )
        } else {
            fill(
                tr(
                    "{reply_text}[Quote {quote_label}]",
                    "{reply_text}[引用 {quote_label}]",
                ),
                &[("reply_text", reply), ("quote_label", label)],
            )
        };
    }
    if !parsed.is_empty() {
        return parsed;
    }
    let raw = normalize_insight_text(&m.raw_content);
    if !raw.is_empty() && !looks_like_xml_payload(&raw) {
        return raw;
    }
    tr("[Other message]", "[其他消息]").to_string()
}

/// 用户提示词中放与 `peer` 的最近聊天记录 `messages` 的部分，每条消息连同时间和发送者占一段；没有消息时为空。
pub fn build_context_section(messages: &[ChatMessage], peer: &str) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = messages
        .iter()
        .map(|m| {
            let sender = if m.is_send == 1 {
                tr("Me", "我").to_string()
            } else {
                peer.to_string()
            };
            format!(
                "{} '{}'\n{}",
                format_message_timestamp(m.create_time),
                sender,
                format_message_content(m)
            )
        })
        .collect();
    fill(
        tr(
            "Recent chat history (latest {length} messages):\n\n{messages}",
            "近期聊天记录（最近 {length} 条）：\n\n{messages}",
        ),
        &[
            ("length", lines.len().to_string()),
            ("messages", lines.join("\n\n")),
        ],
    )
}

/// 会话能否触发见解：`blacklist` 时名单以外的会话可以，其他取值都按 `whitelist` 处理，只有名单中的会话可以；
/// 会话 ID 为空时不可以。
pub fn session_allowed(mode: &str, list: &[String], session_id: &str) -> bool {
    let id = session_id.trim();
    if id.is_empty() {
        return false;
    }
    if mode.trim().to_lowercase() == "blacklist" {
        !list.iter().any(|l| l == id)
    } else {
        list.iter().any(|l| l == id)
    }
}

/// JSON 数组中的会话 ID，去掉首尾空白、空的和重复的；不是数组时为空。
pub fn normalize_session_id_list(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let t = s.as_str().unwrap_or("").trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 换行统一成 `\n`，夹着 NUL 的、有几个 `\r` 的也算；单独的 `\r` 保留。
    #[test]
    fn line_breaks_are_normalized_around_nul() {
        for (text, normalized) in [
            ("a\r\nb", "a\nb"),
            ("a\r\0\nb", "a\nb"),
            ("a\r\r\nb", "a\nb"),
            ("a\n\r\n\0\n\r\nb", "a\n\nb"),
            ("a\rb", "a\rb"),
            ("\0 a \0", "a"),
        ] {
            assert_eq!(normalize_insight_text(text), normalized, "{text:?}");
        }
    }

    /// 超出范围的时间没有文字，换算成毫秒放不下的也一样（#1599）。
    #[test]
    fn a_message_time_out_of_range_has_no_text() {
        for time in [i64::MIN, i64::MIN / 1000, i64::MAX] {
            assert_eq!(format_message_timestamp(time), "", "{time}");
        }
        assert!(format_message_timestamp(-7).starts_with("19"));
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意文字整理两次与整理一次相同。
        #[test]
        fn any_normalized_text_stays_the_same(
            text in proptest::prop_oneof!["[\0\r\n a微]{0,16}", "(?s:.{0,16})"],
        ) {
            let once = normalize_insight_text(&text);
            proptest::prop_assert_eq!(&normalize_insight_text(&once), &once);
        }
    }

    #[test]
    fn a_telegram_push_sends_the_text_as_it_is() {
        let text = "【WeFlow】 见解 · <A&B>\n\n少于 <5 条，<b>粗体</b>，R&D";
        let body = telegram_message("-100", text);
        assert_eq!(body["chat_id"], "-100");
        assert_eq!(body["text"], text);
        assert!(body.get("parse_mode").is_none(), "{body}");
    }

    /// 推送按 Bot API 的写法发给 `/bot<令牌>/sendMessage`；Telegram 回答 `ok: true` 才算发出，
    /// 否则报 Telegram 给的原因、回答的开头或「未知错误」，报错中都不含带令牌的地址。
    #[tokio::test]
    async fn a_telegram_push_reports_what_telegram_answered() {
        let (api, seen) = crate::test_http::serve(vec![
            (
                "/botTOKEN-OK/",
                "200 OK",
                br#"{"ok":true,"result":{}}"#.to_vec(),
            ),
            (
                "/botTOKEN-CHAT/",
                "400 Bad Request",
                br#"{"ok":false,"description":"Bad Request: chat not found"}"#.to_vec(),
            ),
            ("/botTOKEN-QUIET/", "200 OK", br#"{"ok":false}"#.to_vec()),
            (
                "/botTOKEN-HTML/",
                "502 Bad Gateway",
                b"<html>bad gateway</html>".to_vec(),
            ),
        ]);
        send_telegram_to(&api, "TOKEN-OK", "-100", "line 1\n<b>2</b>")
            .await
            .unwrap();
        let request = seen.lock().unwrap()[0].clone();
        assert_eq!(request.path, "/botTOKEN-OK/sendMessage");
        assert_eq!(request.header("content-type"), Some("application/json"));
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(
            body,
            json!({ "chat_id": "-100", "text": "line 1\n<b>2</b>" })
        );

        let chat = send_telegram_to(&api, "TOKEN-CHAT", "1", "x").await;
        assert_eq!(chat.unwrap_err(), "Bad Request: chat not found");
        let quiet = send_telegram_to(&api, "TOKEN-QUIET", "1", "x").await;
        assert_eq!(quiet.unwrap_err(), "Unknown error");
        let html = send_telegram_to(&api, "TOKEN-HTML", "1", "x")
            .await
            .unwrap_err();
        assert_eq!(html, "Response parse failed: <html>bad gateway</html>");

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let refused = send_telegram_to(&format!("http://127.0.0.1:{port}"), "SECRET", "1", "x")
            .await
            .unwrap_err();
        assert!(!refused.contains("SECRET"), "{refused}");
    }

    #[test]
    fn filters_follow_the_list_mode() {
        let list = vec!["a".to_string()];
        assert!(session_allowed("whitelist", &list, "a"));
        assert!(!session_allowed("whitelist", &list, "b"));
        assert!(!session_allowed("blacklist", &list, "a"));
        assert!(session_allowed("Blacklist", &list, "b"));
        assert!(!session_allowed("blacklist", &list, " "));
    }

    #[test]
    fn message_content_prefers_quotes_then_text_then_plain_raw() {
        let mut m = ChatMessage {
            parsed_content: "ok".into(),
            quoted_content: Some("hello".into()),
            quoted_sender: Some("wxid_abc".into()),
            ..Default::default()
        };
        assert_eq!(format_message_content(&m), "ok[Quote hello]");
        m.quoted_sender = Some("Bob".into());
        m.parsed_content = "[引用消息]".into();
        assert_eq!(format_message_content(&m), "[Quote Bob：hello]");
        let plain = ChatMessage {
            parsed_content: String::new(),
            raw_content: "<msg><a/></msg>".into(),
            ..Default::default()
        };
        assert_eq!(format_message_content(&plain), "[Other message]");
        let raw = ChatMessage {
            raw_content: "just text".into(),
            ..Default::default()
        };
        assert_eq!(format_message_content(&raw), "just text");
    }

    /// 在微信里转过文字的语音，提示词中写转出的文字，让模型读懂这段对话（#1716）；只有空白的不写。
    #[test]
    fn a_transcribed_voice_is_given_by_its_text() {
        let voice = |transcript: Option<&str>| ChatMessage {
            local_type: 34,
            parsed_content: "[语音消息]".into(),
            voice_transcript: transcript.map(String::from),
            ..Default::default()
        };
        assert_eq!(
            format_message_content(&voice(Some(" 明天见\r\n"))),
            "[语音消息] 明天见"
        );
        assert_eq!(format_message_content(&voice(Some(" "))), "[语音消息]");
        assert_eq!(format_message_content(&voice(None)), "[语音消息]");
    }

    #[test]
    fn context_section_labels_speakers() {
        let msgs = vec![
            ChatMessage {
                is_send: 1,
                parsed_content: "hi".into(),
                create_time: 1_700_000_000,
                ..Default::default()
            },
            ChatMessage {
                is_send: 0,
                parsed_content: "yo".into(),
                create_time: 1_700_000_060,
                ..Default::default()
            },
        ];
        let s = build_context_section(&msgs, "Bob");
        assert!(s.starts_with("Recent chat history (latest 2 messages):\n\n"));
        assert!(s.contains(" 'Me'\nhi") && s.contains(" 'Bob'\nyo"));
        assert_eq!(build_context_section(&[], "Bob"), "");
    }

    #[test]
    fn wxid_and_xml_detection() {
        assert!(looks_like_wxid("wxid_abc123") && looks_like_wxid("room1@chatroom"));
        assert!(!looks_like_wxid("Bobby"));
        assert!(looks_like_xml_payload("<msg><x/></msg>") && looks_like_xml_payload("&lt;?xml"));
        assert!(!looks_like_xml_payload("hello <b>"));
    }
}
