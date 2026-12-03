//! 引用回复：被引用的内容、它的预览和发送者。

use super::system::{clean_system_message, unescape_notice};
use super::xml::{
    decode_text_entities, extract_app_message_type, extract_xml_value, looks_like_wxid,
    normalize_app_message_content, sanitize_quoted_content, strip_sender_prefix, xml_text, MsgXml,
};

/// 回复中被引用的消息，各项取自 `<refermsg>`，没有时为 `None`。
#[derive(Clone)]
pub(super) struct QuoteInfo {
    /// 被引用内容的预览。
    pub content: Option<String>,
    /// 被引用消息的发送者的显示名（`<displayname>`）；是 wxid 时为 `None`。
    pub sender: Option<String>,
    /// 被引用消息的类型（`<type>`）。
    pub quote_type: Option<String>,
    /// 被引用消息的服务器 ID（`<svrid>`）。
    pub svrid: Option<String>,
}

impl QuoteInfo {
    pub(super) fn empty() -> Self {
        Self {
            content: None,
            sender: None,
            quote_type: None,
            svrid: None,
        }
    }
}

/// 从已解码实体的内容中取出引用的 `<refermsg>` 块。
pub(crate) fn refermsg_xml(normalized: &str) -> Option<String> {
    let start = memchr::memmem::find(normalized.as_bytes(), b"<refermsg>")?;
    // 被引用的消息本身也带引用时（如带引用的图片），它的内容里还有一个（已解码的）<refermsg>：
    // 外层的块要到最后一个结束标签为止，否则外层的 type 和 displayname 会被截掉
    let end = memchr::memmem::rfind(normalized.as_bytes(), b"</refermsg>")?;
    if end < start {
        return None;
    }
    Some(normalized[start..end + "</refermsg>".len()].to_string())
}

/// 回复选中的部分引用：`full` 中从 `<start>` 到 `<end>` 的一段（含两端），没有时按 `<startindex>`、`<endindex>`
/// 的字符下标截取；都没有时为空字符串。
fn extract_partial_quoted_text(xml: &str, full: &str) -> String {
    if xml.is_empty() || full.is_empty() {
        return String::new();
    }
    let start_char = extract_xml_value(xml, "start");
    let end_char = extract_xml_value(xml, "end");
    let start_index = extract_xml_value(xml, "startindex").parse::<i64>().ok();
    let end_index = extract_xml_value(xml, "endindex").parse::<i64>().ok();
    if !start_char.is_empty() && !end_char.is_empty() {
        if let Some(sp) = full.find(&start_char) {
            // 从开始字符串的最后一个字符起找结束字符串，两者可以共用这个字符
            let last = start_char.char_indices().last().map_or(0, |(at, _)| at);
            let from = sp + last;
            if let Some(rel) = full.get(from..).and_then(|s| s.find(&end_char)) {
                let ep = from + rel;
                if ep >= sp {
                    let sliced = full[sp..ep + end_char.len()].trim().to_string();
                    if !sliced.is_empty() {
                        return sliced;
                    }
                }
            }
        }
    }
    if let (Some(s), Some(e)) = (start_index, end_index) {
        if let (true, Ok(skip), Ok(take)) = (e >= s, usize::try_from(s), usize::try_from(e - s + 1))
        {
            let sliced: String = full.chars().skip(skip).take(take).collect();
            let sliced = sliced.trim().to_string();
            if !sliced.is_empty() {
                return sliced;
            }
        }
    }
    String::new()
}

/// 把 `text` 中表示空白（换行、制表符、空格）的数字实体换成空格。被引用的文字大多像其他 XML 文字一样只转义一次；
/// 有些把换行和空格写成多转义了一层的 `&#x0A;`、`&#x20;`，解码引用之后仍留在文字里（#1212）。
/// 预览本来就把空白并成一个空格。
fn white_space_references_as_spaces(text: &str) -> std::borrow::Cow<'_, str> {
    const REFERENCES: [&str; 8] = [
        "&#x0a;", "&#10;", "&#x0d;", "&#13;", "&#x09;", "&#9;", "&#x20;", "&#32;",
    ];
    if !text.contains("&#") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("&#") {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        match REFERENCES.iter().find(|r| {
            tail.get(..r.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(r))
        }) {
            Some(r) => {
                out.push(' ');
                rest = &tail[r.len()..];
            }
            None => {
                out.push_str("&#");
                rest = &tail[2..];
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// 并成一行的 `text`：换行和连续的空白（包括 [`white_space_references_as_spaces`] 换成的）并成一个空格，
/// 去掉首尾的。只并空白，用于标题和系统消息的提示：开头的分隔符等是它们的一部分，不清理。
fn on_one_line(text: &str) -> String {
    let text = white_space_references_as_spaces(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ")
}

/// 并成一行并清理过（[`sanitize_quoted_content`]）的被引用的文字。
fn clean_quoted_text(text: &str) -> String {
    sanitize_quoted_content(&white_space_references_as_spaces(text))
}

/// `<refermsg>` 块中被引用的文字：回复选了其中一部分时取那一部分（按 `<start>`、`<end>`，下标，
/// 或 `<selectedcontent>` 等元素），否则取全部。
pub(crate) fn extract_preferred_quoted_text(refer_xml: &str) -> String {
    if refer_xml.is_empty() {
        return String::new();
    }
    // 块里被引用的文字多转义了一层，数字实体也是，如微信表示换行的 `&#x0A;`（#1212）
    let mut sources = vec![decode_text_entities(refer_xml).into_owned()];
    let raw_msgsource = extract_xml_value(refer_xml, "msgsource");
    if !raw_msgsource.is_empty() {
        let decoded = decode_text_entities(&raw_msgsource).into_owned();
        if !decoded.is_empty() {
            sources.push(decoded);
        }
    }
    let first = if sources[0].is_empty() {
        refer_xml.to_string()
    } else {
        sources[0].clone()
    };
    let full = clean_quoted_text(&extract_xml_value(&first, "content"));
    let partial = extract_partial_quoted_text(&first, &full);
    if !partial.is_empty() {
        return partial;
    }
    let tags = [
        "selectedcontent",
        "selectedtext",
        "selectcontent",
        "selecttext",
        "quotecontent",
        "quotetext",
        "partcontent",
        "parttext",
        "excerpt",
        "summary",
        "preview",
    ];
    for source in &sources {
        for tag in tags {
            let v = clean_quoted_text(&extract_xml_value(source, tag));
            if !v.is_empty() {
                return v;
            }
        }
    }
    full
}

/// 规范化后的内容中的 `<refermsg>` 块所引用的消息。
pub(super) fn quote_info_of(refer: impl AsRef<str>) -> QuoteInfo {
    let refer = refer.as_ref();
    let mut sender = xml_text(refer, "displayname");
    if !sender.is_empty() && looks_like_wxid(&sender) {
        sender.clear();
    }
    let refer_content = extract_xml_value(refer, "content");
    let refer_type = extract_xml_value(refer, "type");
    let svrid = extract_xml_value(refer, "svrid");
    let quoted_body = strip_sender_prefix(&decode_text_entities(&refer_content));
    let quotes_system = refer_type.parse().is_ok_and(super::kind::is_system_type)
        || quoted_body.trim_start().starts_with("<sysmsg");
    let display = if quotes_system {
        // 被引用的是系统消息（撤回提示等）：写提示的文字，不写它的 XML（#1432）
        system_quote_text(crate::xml::tag_inner(refer, "content").unwrap_or_default())
    } else {
        match refer_type.as_str() {
            "1" => extract_preferred_quoted_text(refer),
            "3" => "[图片]".into(),
            "34" => "[语音消息]".into(),
            "43" => "[视频]".into(),
            "47" => "[表情]".into(),
            // app 消息按它自己的 XML 写：回复写它的文字，链接写标题，文件写文件名（#1263）
            "49" => quoted_other_preview(&refer_content),
            "42" => "[名片]".into(),
            "48" => "[位置]".into(),
            _ => quoted_other_preview(&refer_content),
        }
    };
    // 本身是 XML 的被引用文字（如引用了一条带图片的消息）换成可读的预览
    let display = if looks_like_xml_payload(&display) {
        quoted_xml_preview(&display)
    } else {
        display
    };
    let opt = |s: String| if s.is_empty() { None } else { Some(s) };
    QuoteInfo {
        content: opt(display),
        sender: opt(sender),
        quote_type: opt(refer_type),
        svrid: opt(svrid),
    }
}

/// 被引用的系统消息的文字，`content` 是 `<refermsg>` 的 `<content>` 的原文（CDATA 标记和实体都在）。
/// 撤回提示的 `replacemsg` 写着发生了什么，有它时只取它（为空时不去取 `<session>` 等其他元素的文字），其他按
/// [`clean_system_message`]；实体与系统消息自己的文字一样，CDATA 之外的解码一次（#1554）。
/// 提示为空时写聊天窗口给系统消息的标签「[系统消息]」，不退回到按类型写的预览：类型不是数字时那里会写出 XML（#1469）。
fn system_quote_text(content: &str) -> String {
    // 整个放在 CDATA 里的内容（截短的没有结尾）取里面的系统消息
    let content = content.trim();
    let content = content
        .strip_prefix("<![CDATA[")
        .map(|inner| inner.strip_suffix("]]>").unwrap_or(inner))
        .filter(|inner| !inner.contains("]]>"))
        .unwrap_or(content);
    let notice = strip_sender_prefix(&unescape_notice(content));
    let text = on_one_line(&if notice.contains("<replacemsg") {
        xml_text(&notice, "replacemsg")
    } else {
        clean_system_message(&notice)
    });
    if text.is_empty() {
        "[系统消息]".into()
    } else {
        text
    }
}

/// 本身是 XML 的被引用内容的可读预览（被引用的是另一条回复、文件、图片、笔记等）。
fn quoted_xml_preview(content: &str) -> String {
    let normalized = normalize_app_message_content(content);
    let title = on_one_line(&extract_xml_value(&normalized, "title"));
    if normalized.contains("<appmsg") {
        let with_title = |label: &str| {
            if title.is_empty() {
                label.to_string()
            } else {
                format!("{label} {title}")
            }
        };
        return match extract_app_message_type(&normalized).as_str() {
            "57" => {
                if title.is_empty() {
                    "[引用消息]".into()
                } else {
                    title
                }
            }
            "8" => "[表情]".into(),
            "6" => with_title("[文件]"),
            "19" => "[聊天记录]".into(),
            "24" => "[笔记]".into(),
            "33" | "36" => "[小程序]".into(),
            _ => {
                if title.is_empty() {
                    "[链接]".into()
                } else {
                    title
                }
            }
        };
    }
    if normalized.contains("<img") {
        "[图片]".into()
    } else if normalized.contains("<emoji") {
        "[表情]".into()
    } else if normalized.contains("<voicemsg") {
        "[语音消息]".into()
    } else if normalized.contains("<videomsg") {
        "[视频]".into()
    } else {
        "[消息]".into()
    }
}

/// `text` 是否为 XML，只看开头：微信会截短较长的被引用内容，XML 可能没有结束标签。
fn looks_like_xml_payload(text: &str) -> bool {
    let head = text.trim_start();
    [
        "<?xml",
        "<msg",
        "<img",
        "<appmsg",
        "<emoji",
        "<voicemsg",
        "<videomsg",
    ]
    .iter()
    .any(|p| head.starts_with(p))
}

/// 被引用内容的文字：XML 换成可读的预览，其他文字解码一次实体、清理后返回；为空或含 wxid 的内容为 `[消息]`。
fn quoted_other_preview(refer_content: &str) -> String {
    let decoded = decode_text_entities(refer_content);
    let body = strip_sender_prefix(&decoded);
    if looks_like_xml_payload(&body) {
        return quoted_xml_preview(&body);
    }
    if decoded.is_empty() || decoded.contains("wxid_") {
        "[消息]".into()
    } else {
        clean_quoted_text(&decoded)
    }
}

/// [`quote_info_of`] 写不出预览时（如被引用的内容为空或只剩分隔符）按被引用消息的类型 `refer_type` 写的预览：
/// app 消息（49）写「[链接]」，它走到这里时内容只剩分隔符，没有标题和文件名；其他类型写导出给这种消息的文字；
/// 类型不是数字时按 [`quoted_other_preview`]。
pub(super) fn format_quoted_reference_preview(content: &str, refer_type: &str) -> String {
    let t: Option<i64> = refer_type.trim().parse().ok();
    let Some(ty) = t else {
        let s = quoted_other_preview(content);
        return if s.is_empty() { "[消息]".into() } else { s };
    };
    if ty == 49 {
        return "[链接]".into();
    }
    // 导出给这种类型的消息写的文字（#1263）
    let content = decode_text_entities(content);
    let out = super::parse_message_content(&content, ty, None, None, None).unwrap_or_default();
    let out = on_one_line(&out);
    if out.is_empty() {
        "[消息]".into()
    } else {
        out
    }
}

/// 引用回复显示出来的三部分。
#[derive(Clone, Debug)]
pub struct QuotedDisplay {
    /// 回复本身的文字。
    pub reply_text: String,
    /// 被引用消息的发送者。
    pub quoted_sender: Option<String>,
    /// 被引用内容的预览。
    pub quoted_preview: String,
}

/// 引用回复的文字 `<回复>[引用 <发送者>：<预览>]`：没有发送者时不写「<发送者>：」，没有回复时只写方括号的部分。
pub fn build_quoted_reply_text(d: &QuotedDisplay) -> String {
    let label = match &d.quoted_sender {
        Some(s) if !s.is_empty() => format!("{s}：{}", d.quoted_preview),
        _ => d.quoted_preview.clone(),
    };
    if d.reply_text.is_empty() {
        format!("[引用 {label}]")
    } else {
        format!("{}[引用 {label}]", d.reply_text)
    }
}

/// 消息是否为回复（文字引用）：只有 `local_type` 为 244813135921 的和 `<type>` 为 57 的 app 消息是。
/// 图片、转发的聊天记录等也可能带 `<refermsg>`，但不是文字引用。
pub fn is_text_quote_message_in(local_type: i64, x: &MsgXml<'_>) -> bool {
    if local_type == 244_813_135_921 {
        return true;
    }
    if matches!(local_type & 0xFFFF_FFFF, 3 | 34 | 43 | 47) {
        return false;
    }
    x.app_type_twice() == "57"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::parse_message_content;
    use crate::message::xml::samples;

    /// 被引用的系统消息提示为空（空的 `replacemsg`）时，预览写「[系统消息]」；`<type>` 不是数字时也一样，
    /// 不写出转义过的 XML（#1469）。
    #[test]
    fn a_quoted_system_message_without_a_notice_is_previewed_as_a_system_message() {
        let notice = "&lt;sysmsg type=&quot;revokemsg&quot;&gt;&lt;revokemsg&gt;&lt;session&gt;room&lt;/session&gt;                      &lt;replacemsg&gt;&lt;![CDATA[]]&gt;&lt;/replacemsg&gt;&lt;/revokemsg&gt;&lt;/sysmsg&gt;";
        for refer_type in ["10002", "x"] {
            let xml = format!(
                "<msg><appmsg><title>嗯</title><type>57</type><refermsg><type>{refer_type}</type>                 <displayname>Bob</displayname><content>{notice}</content><svrid>8</svrid></refermsg></appmsg></msg>"
            );
            let d = MsgXml::new(&xml).quoted_display().cloned().unwrap();
            assert_eq!(d.quoted_preview, "[系统消息]", "{refer_type}");
            assert_eq!(
                build_quoted_reply_text(&d),
                "嗯[引用 Bob：[系统消息]]",
                "{refer_type}"
            );
        }
    }

    #[test]
    fn quoted_reply_text() {
        let xml = "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>1</type><displayname>Bob</displayname><content>hi there</content><svrid>123</svrid></refermsg></appmsg></msg>";
        let d = MsgXml::new(xml).quoted_display().cloned().unwrap();
        assert_eq!(build_quoted_reply_text(&d), "ok[引用 Bob：hi there]");
        assert_eq!(
            MsgXml::new(xml).reply_to_message_id().as_deref(),
            Some("123")
        );
        assert_eq!(
            parse_message_content(xml, 49, None, None, None).unwrap(),
            "ok[引用 Bob：hi there]"
        );
    }

    /// 被引用的内容为空或只剩分隔符时（被引用的消息已删除，或者被引用的就是一个「-」），预览按被引用消息的类型写：
    /// 文字写它原来的文字，为空时写「[消息]」；app 消息写「[链接]」，不知道类型的写「[消息]」。
    /// 被引用者照样写出，回复的文字也保留。
    #[test]
    fn a_quote_with_nothing_left_of_its_content_is_previewed_by_its_type() {
        let reply = |refer: &str| {
            let xml = format!(
                "<msg><appmsg><title>收到</title><type>57</type><refermsg>{refer}<displayname>Bob</displayname>\
                 <svrid>7</svrid></refermsg></appmsg></msg>"
            );
            let x = MsgXml::new(&xml);
            let d = x.quoted_display().cloned().unwrap();
            assert_eq!(x.reply_to_message_id().as_deref(), Some("7"), "{refer}");
            (
                build_quoted_reply_text(&d),
                parse_message_content(&xml, 244_813_135_921, None, None, None).unwrap(),
            )
        };
        for (refer, preview) in [
            ("<type>1</type><content></content>", "[消息]"),
            ("<type>1</type><content>  </content>", "[消息]"),
            ("<type>1</type>", "[消息]"),
            ("<type>1</type><content>-</content>", "-"),
            ("<type>49</type><content>-</content>", "[链接]"),
            ("<type>49</type><content> ：: </content>", "[链接]"),
            ("<content>：</content>", "[消息]"),
        ] {
            let want = format!("收到[引用 Bob：{preview}]");
            assert_eq!(reply(refer), (want.clone(), want), "{refer}");
        }
    }

    /// 引用文字消息的回复的 XML，`said` 是写进 `<content>` 的 XML，`more` 是 `<refermsg>` 里的其他元素。
    fn reply_xml(reply: &str, said: &str, more: &str) -> String {
        format!(
            "<msg><appmsg><title>{reply}</title><type>57</type><refermsg><type>1</type><svrid>9</svrid>\
             <displayname>Bob</displayname><content>{said}</content>{more}</refermsg></appmsg></msg>"
        )
    }

    /// 性质测试用的被引用的文字：清理过的、没有 XML 的特殊字符的文字，至少一个字符。
    fn quoted_text() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        prop::collection::vec(
            prop::sample::select(&["a", "B", "7", "中", "文", "é", "🙂", "，", "。", " ", "x"][..]),
            1..24,
        )
        .prop_map(|pieces| sanitize_quoted_content(&pieces.concat()))
        .prop_filter("只剩空白", |t| !t.is_empty())
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 回复、被引用者的名字和引用的任意文字，不论怎样写，读出的都是原来的文字：回复和名字保持原样（#1554），
        /// 被引用的只做清理（[`sanitize_quoted_content`]）。
        #[test]
        fn any_reply_and_what_it_quotes_read_back(
            reply in samples::text(),
            reply_form in samples::form(),
            said in samples::text(),
            said_form in samples::attribute_form(),
            who in samples::text(),
            who_form in samples::form(),
        ) {
            let (reply, who) = (reply.replace("]]", "] ]"), who.replace("]]", "] ]"));
            let xml = reply_xml(&reply_form.write(&reply), &said_form.write(&said), "")
                .replace("Bob", &who_form.write(&who));
            let d = MsgXml::new(&xml).quoted_display().cloned().unwrap();
            proptest::prop_assert_eq!(&d.reply_text, &reply, "{}", xml);
            let sender = (!who.is_empty()).then_some(who.as_str());
            proptest::prop_assert_eq!(d.quoted_sender.as_deref(), sender, "{}", xml);
            let clean = sanitize_quoted_content(&said);
            if !clean.is_empty() {
                proptest::prop_assert_eq!(&d.quoted_preview, &clean, "{}", xml);
                let sender = sender.map_or(String::new(), |s| format!("{s}："));
                proptest::prop_assert_eq!(
                    parse_message_content(&xml, 244_813_135_921, None, None, None),
                    Some(format!("{reply}[引用 {sender}{clean}]"))
                );
            }
        }

        /// 按下标引用的任意一部分，是被引用的文字中从 `startindex` 到 `endindex` 的字符（含两端），去掉首尾空白；
        /// 这一段为空或者下标反了时是全部。
        #[test]
        fn any_part_quoted_by_indexes_is_that_slice(
            said in quoted_text(),
            start in -2..30_i64,
            len in -2..30_i64,
        ) {
            let end = start + len - 1;
            let more = format!("<startindex>{start}</startindex><endindex>{end}</endindex>");
            let xml = reply_xml("ok", &said, &more);
            let slice: String = said
                .chars()
                .zip(0_i64..)
                .filter(|(_, i)| start >= 0 && (start..=end).contains(i))
                .map(|(c, _)| c)
                .collect();
            let want = if slice.trim().is_empty() { said.as_str() } else { slice.trim() };
            let d = MsgXml::new(&xml).quoted_display().cloned().unwrap();
            proptest::prop_assert_eq!(d.quoted_preview, want, "{}", xml);
        }

        /// 按首尾的文字引用的任意一部分：取自被引用的文字，从第一处开始的文字起，到其后第一处结束的文字止。
        #[test]
        fn any_part_quoted_by_its_ends_runs_from_one_to_the_other(
            said in quoted_text(),
            from in 0..30_usize,
            to in 0..30_usize,
            width in 1..3_usize,
        ) {
            let chars: Vec<char> = said.chars().collect();
            let (from, to) = (from % chars.len(), to % chars.len());
            let (from, to) = (from.min(to), from.max(to));
            let start: String = chars[from..(from + width).min(to + 1)].iter().collect();
            let end = chars[to].to_string();
            // 两端是空格的，空格会随元素的首尾空白去掉
            if start.trim() != start || end.trim() != end {
                return Ok(());
            }
            let more = format!("<start>{start}</start><end>{end}</end>");
            let xml = reply_xml("ok", &said, &more);
            let part = MsgXml::new(&xml).quoted_display().cloned().unwrap().quoted_preview;
            proptest::prop_assert!(part.starts_with(&start) && part.ends_with(&end), "{} in {}", part, xml);
            let at = said.find(&start).unwrap();
            proptest::prop_assert!(said[at..].starts_with(&part), "{} in {}", part, xml);
            // 结束的文字只在末尾，或者在开始的文字里
            let after_start = &part[start.len()..];
            proptest::prop_assert!(
                after_start.is_empty() || after_start.find(&end) == Some(after_start.len() - end.len()),
                "{} in {}", part, xml
            );
        }

        /// 任意被引用的内容（不论类型，标签不配对的 XML 也一样，只要标题自己不是 XML）都有预览，预览不是 XML。
        #[test]
        fn any_quote_has_a_preview_that_is_not_xml(
            ty in proptest::sample::select(&["1", "3", "34", "42", "43", "47", "48", "49", "57", "10000", "x", ""][..]),
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "<msg>", "</msg>", "<appmsg>", "</appmsg>", "<title>t</title>", "<title/>", "</title>", "<type>6</type>",
                    "<type>57</type>", "<img md5=\"a\"/>", "<emoji/>", "<?xml version=\"1.0\"?>", "wxid_abcd:\n", "-", "：", " ",
                    "hi", "中", "&", "<sysmsg type=\"revokemsg\">", "</sysmsg>",
                ][..]),
                0..8,
            ),
        ) {
            let said = samples::Form::Named.write(&pieces.concat());
            let xml = format!(
                "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>{ty}</type><content>{said}</content>\
                 </refermsg></appmsg></msg>"
            );
            let d = MsgXml::new(&xml).quoted_display().cloned().unwrap();
            proptest::prop_assert!(!d.quoted_preview.trim().is_empty(), "{}", xml);
            proptest::prop_assert!(!looks_like_xml_payload(&d.quoted_preview), "{} from {}", d.quoted_preview, xml);
        }

        /// 任意文字中表示空白的数字实体换成的结果与正则换成的相同，其他文字不动。
        #[test]
        fn any_white_space_reference_becomes_a_space(
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "&#x0A;", "&#x0a;", "&#X0D;", "&#10;", "&#13;", "&#9;", "&#x09;", "&#32;", "&#x20;", "&#65;", "&#",
                    "&", "#", ";", "10;", "x0A;", "中", "a", "&amp;",
                ][..]),
                0..16,
            ),
        ) {
            let text = pieces.concat();
            let re = regex::Regex::new(r"(?i)&#(?:x0a|10|x0d|13|x09|9|x20|32);").unwrap();
            proptest::prop_assert_eq!(white_space_references_as_spaces(&text), re.replace_all(&text, " "));
        }
    }

    #[test]
    fn partial_quote_uses_indexes() {
        let xml = "<refermsg><type>1</type><content>abcdefg</content><startindex>1</startindex><endindex>3</endindex></refermsg>";
        assert_eq!(extract_preferred_quoted_text(xml), "bcd");
    }

    #[test]
    fn partial_quote_between_start_and_end_characters() {
        let quote = |content: &str, start: &str, end: &str| {
            extract_preferred_quoted_text(&format!(
                "<refermsg><type>1</type><content>{content}</content><start>{start}</start><end>{end}</end></refermsg>"
            ))
        };
        assert_eq!(quote("abcdefg", "b", "d"), "bcd");
        // 多字节的开始和结束字符
        assert_eq!(quote("今天天气很好，去公园吧", "天", "好"), "天天气很好");
        assert_eq!(quote("今天天气很好，去公园吧", "天气", "好"), "天气很好");
        // 开始和结束可以共用一个字符
        assert_eq!(quote("今天天气很好，去公园吧", "公", "公"), "公");
        assert_eq!(quote("今天天气很好，去公园吧", "很好", "好"), "很好");
        assert_eq!(quote("今天天气很好🙂，去公园吧", "🙂", "园"), "🙂，去公园");
    }

    /// `<refermsg>` 的内容是 `refer` 的回复的预览和被引用者。
    fn quoted(refer: &str) -> (String, Option<String>) {
        let xml = format!(
            "<msg><appmsg><title>ok</title><type>57</type><refermsg>{refer}</refermsg></appmsg></msg>"
        );
        let d = MsgXml::new(&xml).quoted_display().cloned().unwrap();
        (d.quoted_preview, d.quoted_sender)
    }

    /// 被引用者的名字解码一次实体，CDATA 里的原样（#1554）。
    #[test]
    fn the_quoted_sender_is_decoded_once() {
        for (name, want) in [
            ("A &amp; B", "A & B"),
            ("A &amp;amp; B", "A &amp; B"),
            ("<![CDATA[A &amp; B]]>", "A &amp; B"),
            ("Caf&#233;", "Café"),
        ] {
            let refer =
                format!("<type>1</type><displayname>{name}</displayname><content>hi</content>");
            assert_eq!(quoted(&refer), ("hi".into(), Some(want.into())), "{name}");
        }
        let xml = "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>1</type>\
                   <displayname>A &amp; B</displayname><content>hi</content></refermsg></appmsg></msg>";
        assert_eq!(
            parse_message_content(xml, 244_813_135_921, None, None, None).as_deref(),
            Some("ok[引用 A & B：hi]")
        );
        // 是 wxid 的名字不写
        let refer = "<type>1</type><displayname>wx&#105;d_abcd</displayname><content>hi</content>";
        assert_eq!(quoted(refer), ("hi".into(), None));
    }

    /// 类型不认识的被引用内容：文字解码一次实体，XML 的标题不多解码（#1554）。
    #[test]
    fn quoted_content_of_an_unknown_type_is_decoded_once() {
        for (content, want) in [
            ("A &amp; B", "A & B"),
            ("A &amp;amp; B", "A &amp; B"),
            ("Caf&#233;", "Café"),
            (
                "&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;A &amp;amp;amp; B&lt;/title&gt;&lt;type&gt;5&lt;/type&gt;\
                 &lt;/appmsg&gt;&lt;/msg&gt;",
                "A &amp; B",
            ),
        ] {
            let refer = format!("<type>99</type><content>{content}</content>");
            assert_eq!(quoted(&refer).0, want, "{content}");
        }
    }

    /// 被引用的系统消息的提示与系统消息自己的文字一样，只解码一次实体，CDATA 里的原样（#1554）。
    #[test]
    fn a_quoted_system_message_is_decoded_once() {
        let escape = |xml: &str| {
            xml.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        for (notice, want) in [
            (
                "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg><![CDATA[\"A &amp; B\" 撤回了一条消息]]></replacemsg>\
                 </revokemsg></sysmsg>",
                "\"A &amp; B\" 撤回了一条消息",
            ),
            (
                "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg>\"A &amp;amp; B\" 撤回了一条消息</replacemsg>\
                 </revokemsg></sysmsg>",
                "\"A &amp; B\" 撤回了一条消息",
            ),
            (
                "<sysmsg type=\"revokemsg\"><revokemsg><content>\"A &amp;amp; B\" 撤回了一条消息</content>\
                 <revoketime>0</revoketime></revokemsg></sysmsg>",
                "\"A &amp; B\" 撤回了一条消息",
            ),
            (
                "<sysmsg type=\"x\"><title>A &amp;amp; B</title></sysmsg>",
                "A &amp; B",
            ),
            (
                "<sysmsg type=\"x\"><title><![CDATA[A &amp; B]]></title></sysmsg>",
                "A &amp; B",
            ),
        ] {
            // 转义过的，以及整个放在 CDATA 里的（其中没有 CDATA 时）
            let refer = format!("<type>10002</type><content>{}</content>", escape(notice));
            assert_eq!(quoted(&refer).0, want, "{notice}");
            if !notice.contains("CDATA") {
                let refer = format!("<type>10002</type><content><![CDATA[{notice}]]></content>");
                assert_eq!(quoted(&refer).0, want, "{notice}");
            }
        }
        for (content, want) in [
            ("\"A &amp; B\" 撤回了一条消息", "\"A & B\" 撤回了一条消息"),
            (
                "room@chatroom:\n\"A &amp; B\" 撤回了一条消息",
                "\"A & B\" 撤回了一条消息",
            ),
            (
                "<![CDATA[\"A &amp; B\" 撤回了一条消息]]>",
                "\"A & B\" 撤回了一条消息",
            ),
            ("A &amp;amp; B", "A &amp; B"),
        ] {
            let refer = format!("<type>10000</type><content>{content}</content>");
            assert_eq!(quoted(&refer).0, want, "{content}");
        }
    }

    /// 不论被引用的是什么，预览都是一行，换行和连续的空白并成一个空格，包括多转义了一层的 `&#x0A;`、`&#x20;`：
    /// 聊天窗口、导出的文字和 Arkme 相同（#1212、#1554）。
    #[test]
    fn a_quote_of_any_type_is_previewed_on_one_line() {
        let escape = |xml: &str| {
            xml.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let check = |refer_type: &str, content: &str, want: &str| {
            let xml = format!(
                "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>{refer_type}</type>\
                 <content>{content}</content></refermsg></appmsg></msg>"
            );
            let x = MsgXml::new(&xml);
            let d = x.quoted_display().cloned().unwrap();
            assert_eq!(d.quoted_preview, want, "{refer_type} {content:?}");
            assert_eq!(
                parse_message_content(&xml, 244_813_135_921, None, None, None),
                Some(format!("ok[引用 {want}]")),
                "{refer_type} {content:?}"
            );
            let meta =
                crate::message::appmsg::extract_arkme_app_message_meta_in(&x, 244_813_135_921)
                    .unwrap();
            if let Some(arkme) = meta.get("quotedContent").and_then(|v| v.as_str()) {
                assert_eq!(arkme, want, "{refer_type} {content:?}");
            }
        };
        for gap in [
            "\n",
            "\r\n",
            " \t ",
            "&#x0A;",
            "&#10;",
            "&#x20;&#x20;",
            "&amp;#x0A;",
            "&amp;#10;",
            "&amp;#x20;",
            "&amp;#x0D;&amp;#x0A; \n",
        ] {
            let said = format!("一{gap}二");
            let app = |title: &str, app_type: &str| {
                escape(&format!(
                    "<msg><appmsg><title>{title}</title><type>{app_type}</type></appmsg></msg>"
                ))
            };
            let notice = |body: &str| escape(&format!("<sysmsg type=\"x\">{body}</sysmsg>"));
            // 文字
            for refer_type in ["1", "99", "x", "", "10000"] {
                check(refer_type, &said, "一 二");
            }
            // 另一条回复、链接和文件
            for refer_type in ["49", "57", "99", "x"] {
                check(refer_type, &app(&said, "57"), "一 二");
                check(refer_type, &app(&said, "5"), "一 二");
                check(refer_type, &app(&said, "6"), "[文件] 一 二");
            }
            check("49", &app(gap, "57"), "[引用消息]");
            check("49", &app(gap, "6"), "[文件]");
            // 系统消息
            for body in [
                format!("<revokemsg><content>{said}</content></revokemsg>"),
                format!("<revokemsg><replacemsg>{said}</replacemsg></revokemsg>"),
                format!("<title>{said}</title>"),
                format!("<a>{said}</a>"),
            ] {
                check("10002", &notice(&body), "一 二");
            }
            check(
                "10002",
                &notice(&format!("<replacemsg>{gap}</replacemsg>")),
                "[系统消息]",
            );
            // 只剩分隔符的内容
            check("1", &format!("-{gap}-"), "- -");
            check("99", &format!("-{gap}-"), "- -");
            check("1", gap, "[消息]");
            // CDATA 里的；其中的 `&amp;` 是文字
            if !gap.contains("&amp;") {
                let said = format!("<![CDATA[{said}]]>");
                check("49", &app(&said, "5"), "一 二");
                check("99", &said, "一 二");
                check(
                    "10002",
                    &notice(&format!("<replacemsg>{said}</replacemsg>")),
                    "一 二",
                );
                check("10002", &notice(&format!("<title>{said}</title>")), "一 二");
            }
        }
        // 只并空白：标题开头的分隔符和里面的冒号不动
        check(
            "49",
            &escape("<msg><appmsg><title>- a：：b</title><type>5</type></appmsg></msg>"),
            "- a：：b",
        );
    }
}
