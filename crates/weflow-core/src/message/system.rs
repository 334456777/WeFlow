//! 系统消息：撤回、填上名字的模板、拍一拍和通话（VoIP）。

use std::borrow::Cow;

use super::cdata::cdata_as_text;
use super::xml::{
    decode_text_entities, element_text, rx, sender_prefix_len, strip_sender_prefix, unescape_whole,
    without_quoted, xml_text, MsgXml,
};
use crate::chat_msg::clean_utf16;
use crate::owner::Owner;

/// 撤回提示中说明撤回的文字，各种界面语言的：简体中文（「撤回了一条消息」「撤回了一条成员消息」）、繁体中文、英文。
const RECALLED: [&str; 3] = ["撤回", "收回了一則訊息", "recalled a message"];
/// 账号自己撤回的提示的开头，各种界面语言的。
const RECALLED_BY_ME: [&str; 3] = ["你撤回", "你收回", "You recalled"];
/// 别人撤回的提示的结尾，各种界面语言的。
const WHAT_WAS_RECALLED: [&str; 3] = ["消息", "訊息", "message"];
/// 没有写是谁撤回的固定写法。
const TRIED_TO_RECALL: &str = "对方尝试撤回此消息";
/// 别人撤回的提示以引号中的名字开头，这些是前引号和后引号。
const QUOTES: [(char, char); 4] = [('"', '"'), ('“', '”'), ('「', '」'), ('『', '』')];

/// 撤回提示的撤回者。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Recaller {
    /// 账号自己。
    Me,
    /// 别人：提示写明的用户名，没有写明时为 `None`。
    Other(Option<String>),
}

/// 文字（如会话摘要）是否说到撤回。只说到撤回的不一定是撤回提示，是不是由 [`is_recall`] 判定。
pub(crate) fn tells_of_recall(text: &str) -> bool {
    RECALLED.iter().any(|said| text.contains(said))
}

/// 内容是 `content` 的系统消息是否是撤回提示：含 `<revokemsg>` 或 `<replacemsg>` 元素，或者文字是撤回提示的写法
/// （[`says_recalled`]）。数据库里的提示可能没有 `<sysmsg>` 外壳，文字可能是认不得的界面语言，所以先看元素。
pub(crate) fn is_recall(content: &str) -> bool {
    let xml = unescape_whole(content);
    let own = &xml[sender_prefix_len(&xml)..];
    has_element(own, &["revokemsg", "replacemsg"])
        || (tells_of_recall(own) && says_recalled(&recall_text(own)))
}

/// 去掉发送者的内容 `own` 是否是 XML；别的是纯文字，其中的名字可以写着标签。
fn is_xml(own: &str) -> bool {
    own.trim_start().starts_with('<')
}

/// 去掉发送者的内容 `own` 是 XML 并且有 `names` 中一个元素的开始标签；CDATA 里的是文字（如成员的名字、消息的标题），
/// 不算。
fn has_element(own: &str, names: &[&str]) -> bool {
    if !is_xml(own) {
        return false;
    }
    let markup = crate::xml::remove_blocks(own, "<![CDATA[", "]]>");
    names.iter().any(|name| crate::xml::has_open(&markup, name))
}

/// 去掉发送者的系统消息 `own` 的 XML，供按名字读元素：提示的文字（CDATA 里的，或者整条纯文字的提示）中，
/// 名字可以写着元素，它们不算（#1638）。
fn notice_markup(own: &str) -> Cow<'_, str> {
    if is_xml(own) {
        cdata_as_text(own)
    } else {
        Cow::Borrowed("")
    }
}

/// 系统消息 `content` 的 XML（`notice_markup`）中 `<element>` 的文字，去掉首尾空白；没有时为空。
pub(crate) fn notice_value(content: &str, element: &str) -> String {
    let xml = unescape_whole(content);
    xml_text(&notice_markup(&xml[sender_prefix_len(&xml)..]), element)
}

/// 系统消息的文字 `notice` 是否是撤回提示的写法（#1635）：
///
/// - 账号自己撤回的，以「你撤回」「你收回了一則訊息」`You recalled a message` 开头；
/// - 别人撤回的，以引号中的名字开头，后面紧接撤回的说法，到「消息」「訊息」`message` 为止。名字里可以有任何文字，
///   包括引号和撤回的说法，所以看它后面的文字和整条的结尾；
/// - [`TRIED_TO_RECALL`]。
fn says_recalled(notice: &str) -> bool {
    let recalled = |rest: &str| RECALLED.iter().any(|said| rest.starts_with(said));
    if ["你", "You "]
        .iter()
        .any(|me| notice.strip_prefix(me).is_some_and(recalled))
    {
        return true;
    }
    let by_someone = QUOTES.iter().any(|&(open, close)| {
        notice.strip_prefix(open).is_some_and(|rest| {
            rest.match_indices(close)
                .any(|(at, quote)| recalled(rest[at + quote.len()..].trim_start()))
        })
    });
    let ends = WHAT_WAS_RECALLED.iter().any(|end| notice.ends_with(end));
    (by_someone && ends) || notice == TRIED_TO_RECALL
}

/// 内容是 `content`、发送者是 `sender` 的系统消息是撤回提示时，是谁撤回的；不是撤回提示时为 `None`。
/// 账号自己（`owner`）撤回的只在这里判定，依次看：
///
/// 1. 提示写明的撤回者 `<fromusername>`；
/// 2. 文字：以「你撤回」等开头的是账号自己，以引号中的名字开头的是别人。只看开头，群成员的名字里可以有任何文字；
/// 3. 认不得的文字：发送者或 `<session>` 是账号自己。放在文字之后，因为提示会写在被撤回的那条消息上，
///    它的发送者是那条消息的：群主撤回成员的消息时，撤回者是另一个人。
///
/// 别人的用户名取 `<fromusername>`，没有时取像用户名的 `<session>`（私聊的 `<session>` 是对方，群的是群）。
pub(crate) fn recaller(content: &str, sender: &str, owner: &Owner) -> Option<Recaller> {
    if !is_recall(content) {
        return None;
    }
    let xml = unescape_whole(content);
    let own = &xml[sender_prefix_len(&xml)..];
    let written = notice_markup(own);
    let by = xml_text(&written, "fromusername");
    if !by.is_empty() && !by.ends_with("@chatroom") {
        return Some(if owner.is(&by) {
            Recaller::Me
        } else {
            Recaller::Other(Some(by))
        });
    }
    let session = xml_text(&written, "session");
    let notice = recall_text(own);
    let says_me = RECALLED_BY_ME.iter().any(|said| notice.starts_with(said));
    let names_someone = notice.starts_with(QUOTES.map(|(open, _)| open));
    if says_me || (!names_someone && (owner.is(sender) || owner.is(&session))) {
        return Some(Recaller::Me);
    }
    let is_username =
        session.starts_with("wxid_") || rx(r"^[a-zA-Z][a-zA-Z0-9_-]+$").is_match(&session);
    let of_someone = is_username && !owner.is(&session);
    Some(Recaller::Other(of_someone.then_some(session)))
}

/// 去掉发送者的系统消息 `own`（没有整条转义）给人看的文字，去掉首尾空白：是 XML 的同其他系统消息
/// （[`clean_system_message`]）；纯文字的是它本身，其中写着的标签也是文字。
fn recall_text(own: &str) -> String {
    if is_xml(own) {
        clean_system_message(own).trim().to_string()
    } else {
        decode_text_entities(own).trim().to_string()
    }
}

/// 内容在发送者前缀之后是否是带自己的 `<sysmsg>` 的 XML；它引用的系统消息的不算（#1571），
/// CDATA 里写着的也不算（#1638）。
pub(super) fn has_sysmsg(x: &MsgXml<'_>) -> bool {
    if !crate::xml::has_open(x.once(), "sysmsg") {
        return false;
    }
    let own = x.own();
    has_element(&own[sender_prefix_len(own)..], &["sysmsg"])
}

/// 系统消息的文字，聊天窗口、导出、查询命令和引用的预览都写它（#1638）：`<sysmsg>` 中的 `<plain>` 或 `<text>`
/// （[`extract_readable_system_message_text`]），没有时为提示的文字（[`clean_system_message`]）；
/// 去掉发送者、XML 声明和控制字符。`content` 没有解码过，实体由这两个函数解码一次（#1554）。
pub(crate) fn system_message_text(content: &str) -> String {
    let readable = extract_readable_system_message_text(content);
    let text = if readable.is_empty() {
        clean_system_message(content)
    } else {
        readable
    };
    clean_utf16(&text)
}

/// 去掉发送者的系统消息 `own` 的 XML：`<sysmsg>` 的内容，没有 `<sysmsg>` 时为全部；纯文字的提示为 `None`。
fn notice_xml(own: &str) -> Option<&str> {
    crate::xml::outer_elements(own, "sysmsg")
        .next()
        .map(|(_, body)| body)
        .or_else(|| is_xml(own).then_some(own))
}

/// 系统消息的提示给人看的文字：XML 中写着的提示（[`written_notice`]）；没有时，以及提示是纯文字时，
/// 为去掉全部标签后的文字；再为空时是 `[系统消息]`。去掉发送者和 XML 声明，CDATA 之外的实体解码一次（#1554），
/// 调用处不再解码。
fn clean_system_message(content: &str) -> String {
    let unescaped = unescape_whole(content);
    let own = &unescaped[sender_prefix_len(&unescaped)..];
    let xml = notice_xml(own);
    if let Some(notice) = xml.and_then(written_notice) {
        return notice;
    }
    let text = rx(r"(?i)<\?xml[^?]*\?>").replace_all(xml.unwrap_or(own), "");
    let text = text_without_tags(&text);
    if text.is_empty() {
        "[系统消息]".into()
    } else {
        text
    }
}

/// 系统消息的 XML `body` 中写着的提示，依次取：`<revokemsg>` 的 `<content>`；`<replacemsg>`，为空时就是空的，
/// 不取 `<session>` 等其他元素的文字；`<template>`，其中的名字按 [`fill_template_links`] 填上；`<title>`。
/// 都没有时为 `None`。
fn written_notice(body: &str) -> Option<String> {
    // 按名字找元素：CDATA 里写着的是文字，如成员的名字（#1638）
    let markup = cdata_as_text(body);
    // 数据库中保存的撤回：`<revokemsg><content>…</content><revoketime>…</revoketime></revokemsg>`，
    // 后面有时还有别的元素；只有 `<content>` 是提示的文字
    if let Some((_, revoke)) = crate::xml::elements(&markup, "revokemsg").next() {
        let notice = xml_text(revoke, "content");
        if !notice.is_empty() {
            return Some(notice);
        }
    }
    if crate::xml::has_open(&markup, "replacemsg") {
        return Some(xml_text(&markup, "replacemsg"));
    }
    if let Some(c) = rx(r"(?i)<template><!\[CDATA\[(.*?)\]\]></template>").captures(body) {
        // 先去掉模板自己的标签再填名字：成员昵称里的 `<…>` 是昵称的一部分
        let tag = rx(r"<[^>]+>");
        let template = fill_template_links(&tag.replace_all(&c[1], ""), &markup);
        let filled = rx(r"\$\{([^}]+)\}").replace_all(&template, |caps: &regex::Captures<'_>| {
            let name = regex::escape(&caps[1]);
            let pat = format!(r"(?i)<{name}><!\[CDATA\[([^\]]*)\]\]></{name}>");
            rx(&pat)
                .captures(body)
                .map(|m| tag.replace_all(&m[1], "").into_owned())
                .unwrap_or_default()
        });
        return Some(filled.trim().to_string());
    }
    let title = xml_text(&markup, "title");
    (!title.is_empty()).then_some(title)
}

/// `xml` 去掉全部标签后的文字：CDATA 之外的实体解码一次，连续的空白并成一个空格。
fn text_without_tags(xml: &str) -> String {
    let unmarked = |s: &str| s.replace("<![CDATA[", "").replace("]]>", "");
    let mut text = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some((before, after)) = rest.split_once("<![CDATA[") {
        let (cdata, after) = after.split_once("]]>").unwrap_or((after, ""));
        text.push_str(&unmarked(before));
        // CDATA 里的 `&` 先转义，与外面的文字一起解码之后仍是它本身
        text.push_str(&unmarked(cdata).replace('&', "&amp;"));
        rest = after;
    }
    text.push_str(&unmarked(rest));
    let text = rx(r"(?i)<img[^>]*>").replace_all(&text, "");
    let text = rx(r"</?[a-zA-Z0-9_:]+[^>]*>").replace_all(&text, "");
    let text = decode_text_entities(&text);
    rx(r"\s+").replace_all(&text, " ").trim().to_string()
}

/// 拍一拍（`(62 << 32) | 49`）的文字，聊天窗口与导出相同（#1196）：取 `<title>`；没有标题时取「拍了拍」那一句，
/// 都没有时为「拍一拍」。它所引用的消息的标题不算（#1627）。与其他文字一样，CDATA 之外的实体解码一次，
/// CDATA 里的原样，写着的标签是文字（#1572）。
pub(crate) fn pat_text(content: &str) -> String {
    let unescaped = unescape_whole(content);
    let markup = cdata_as_text(&unescaped);
    let own = without_quoted(&markup);
    let title = clean_utf16(&xml_text(&own, "title")).trim().to_string();
    if !title.is_empty() {
        return title;
    }
    if let Some(sentence) = pat_sentence(&own) {
        return sentence;
    }
    // 没有标题也没有「拍了拍」那一句的 XML 不当作文字写出
    let body = &own[sender_prefix_len(&own)..];
    if is_xml(body) {
        return "拍一拍".into();
    }
    cleaned_pat(&clean_utf16(&element_text(body)))
}

/// 既没有标题也没有「拍了拍」那一句的拍一拍文字：去掉 wxid、微信附在后面的字符和长数字后的文字 `said`；
/// 剩下的不到两个字时为「拍一拍」。
fn cleaned_pat(said: &str) -> String {
    let mut cleaned = rx(r"wxid_[a-zA-Z0-9_-]+").replace_all(said, "").to_string();
    // 微信附在后面的那串字符以老挝文字符开头，夹着 i、h、t（如 `ງ໐໐໓ ຖiງht`）：
    // 只去掉以老挝文字符开头的一段，英文单词里的 i、h、t 不动
    cleaned = rx(r"[ງ໐໓ຖ][ງ໐໓ຖiht]*")
        .replace_all(&cleaned, " ")
        .to_string();
    cleaned = rx(r"\d{6,}").replace_all(&cleaned, "").to_string();
    cleaned = rx(r"\s+").replace_all(&cleaned, " ").trim().to_string();
    cleaned = clean_utf16(&cleaned);
    if cleaned.chars().count() > 1 {
        return cleaned;
    }
    "拍一拍".into()
}

/// `xml` 去掉标签后第一行含「拍了拍」的那一句，到 `wxid_` 或微信附在后面的字符为止；标签之间的文字各占一行。
/// `xml` 中里面有 `<` 的 CDATA 已经换成转义过的文字（[`cdata_as_text`]）。
fn pat_sentence(xml: &str) -> Option<String> {
    let text = rx(r"<[/?]?[A-Za-z_][^>]*>").replace_all(xml, "\n");
    let text = clean_utf16(&element_text(&text));
    text.lines().find_map(|line| {
        rx(r"^(.+?拍了拍.+?)(?:ງ|wxid_|$)")
            .captures(line.trim())
            .map(|c| c[1].trim().to_string())
    })
}

/// 把 `<sysmsgtemplate>` 提示的模板（`"$username$"邀请"$names$"加入了群聊`）中的每个 `$名字$` 换成 `source` 中
/// `<link name="名字">` 的成员昵称，用这个 link 的 `<separator>` 连接，没有时用 `、`。
/// 没有成员的 link 是微信里可以点的按钮（如 `$revoke$`），换成空。
fn fill_template_links(template: &str, source: &str) -> String {
    let mut text = template.to_string();
    for (attributes, body) in crate::xml::elements(source, "link") {
        let name = crate::xml::attributes(attributes)
            .find(|(attribute, _)| attribute.eq_ignore_ascii_case("name"));
        let Some((_, name)) = name.filter(|(_, name)| !name.is_empty()) else {
            continue;
        };
        let placeholder = format!("${name}$");
        if !text.contains(&placeholder) {
            continue;
        }
        let nicknames: Vec<String> = crate::xml::elements(body, "member")
            .map(|(_, member)| xml_text(member, "nickname"))
            .filter(|nickname| !nickname.is_empty())
            .collect();
        let separator = match xml_text(body, "separator") {
            s if s.is_empty() => "、".to_string(),
            s => s,
        };
        text = text.replace(&placeholder, &nicknames.join(&separator));
    }
    text
}

/// 可读的系统消息的文字：`<sysmsg>` 中的 `<plain>`，没有时取 `<text>`，CDATA 之外的实体解码一次；
/// 去掉发送者前缀，连续的空白并成一个空格。不是 XML 时为空。
fn extract_readable_system_message_text(content: &str) -> String {
    let unescaped = unescape_whole(content);
    let own = &unescaped[sender_prefix_len(&unescaped)..];
    let Some(xml) = notice_xml(own) else {
        return String::new();
    };
    let markup = cdata_as_text(xml);
    let mut text = xml_text(&markup, "plain");
    if text.is_empty() {
        text = xml_text(&markup, "text");
    }
    let text = strip_sender_prefix(&text);
    rx(r"\s+").replace_all(&text, " ").trim().to_string()
}

/// 通话消息（`local_type` 50）的文字 `[<通话种类>] <时长或状态>`：`room_type` 为 0 是视频通话，为 1 是语音通话；
/// 接通的写时长，没接通的写状态。`content` 是保存的内容：转义过的先解开这一层，去掉控制字符；
/// 聊天窗口、导出和引用的预览都由这里读，写出的相同（#1647）。
pub fn parse_voip_message(content: &str) -> String {
    if content.is_empty() {
        return "[通话]".into();
    }
    let own = &content[sender_prefix_len(content)..];
    let xml = if own.trim_start().starts_with("&lt;") {
        crate::xml::decode_entities(content)
    } else {
        Cow::Borrowed(content)
    };
    let content = clean_utf16(&xml);
    let msg = rx(r"(?i)<msg><!\[CDATA\[(.*?)\]\]></msg>")
        .captures(&content)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();
    let room_type = rx(r"(?i)<room_type>(\d+)</room_type>")
        .captures(&content)
        .and_then(|c| c[1].parse::<i64>().ok())
        .unwrap_or(-1);
    let call_type = match room_type {
        0 => "视频通话",
        1 => "语音通话",
        _ => "通话",
    };
    if msg.contains("通话时长") {
        let duration = rx(r"(?i)通话时长\s*(\d{1,2}:\d{2}(?::\d{2})?)")
            .captures(&msg)
            .map(|c| c[1].to_string())
            .unwrap_or_default();
        return if duration.is_empty() {
            format!("[{call_type}] 已接听")
        } else {
            format!("[{call_type}] {duration}")
        };
    }
    let status = if msg.contains("对方无应答") {
        Some("对方无应答")
    } else if msg.contains("已取消") {
        Some("已取消")
    } else if msg.contains("已在其它设备接听") || msg.contains("已在其他设备接听") {
        Some("已在其他设备接听")
    } else if msg.contains("对方已拒绝") || msg.contains("已拒绝") {
        Some("对方已拒绝")
    } else if msg.contains("忙线未接听") || msg.contains("忙线") {
        Some("忙线未接听")
    } else if msg.contains("未接听") {
        Some("未接听")
    } else {
        None
    };
    if let Some(s) = status {
        return format!("[{call_type}] {s}");
    }
    if !msg.is_empty() {
        return format!("[{call_type}] {msg}");
    }
    format!("[{call_type}]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::xml::samples::{self, Form};
    use weflow_native::msg_row::MsgRow;

    #[test]
    fn voip_parsing() {
        let xml = "<voipmsg><VoIPBubbleMsg><msg><![CDATA[通话时长 01:23]]></msg><room_type>1</room_type></VoIPBubbleMsg></voipmsg>";
        assert_eq!(parse_voip_message(xml), "[语音通话] 01:23");
        let xml = "<voipmsg><VoIPBubbleMsg><msg><![CDATA[对方无应答]]></msg><room_type>0</room_type></VoIPBubbleMsg></voipmsg>";
        assert_eq!(parse_voip_message(xml), "[视频通话] 对方无应答");
    }

    /// 聊天窗口和导出中通话的文字。
    fn call_texts(content: &str) -> [String; 2] {
        let row = MsgRow {
            local_type: 50,
            content: content.into(),
            sender: Some("wxid_bob".into()),
            ..MsgRow::default()
        };
        let chat = crate::chat_msg::map_msg_rows(vec![row], "room@chatroom", &"wxid_me".into());
        let export = crate::message::parse_message_content(content, 50, None, None, None);
        [chat[0].parsed_content.clone(), export.unwrap_or_default()]
    }

    /// 整条转义过的通话先解开这一层，聊天窗口和导出相同；提示是 CDATA 里的原文（#1647）。
    #[test]
    fn a_call_escaped_as_a_whole_reads_the_same_in_the_chat_window_and_the_export() {
        let call = |msg: &str| {
            format!(
                "<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[{msg}]]></msg>\
                 <room_type>1</room_type></VoIPBubbleMsg></voipmsg>"
            )
        };
        for (msg, said) in [
            ("通话时长 01:23", "[语音通话] 01:23"),
            ("已取消", "[语音通话] 已取消"),
            ("A &amp; B", "[语音通话] A &amp; B"),
        ] {
            let xml = call(msg);
            let escaped = Form::Named.write(&xml);
            for content in [
                xml.clone(),
                format!("wxid_bob:\n{xml}"),
                escaped.clone(),
                format!("wxid_bob:\n{escaped}"),
                // 没有结尾的
                escaped[..escaped.len() - "&lt;/voipmsg&gt;".len() + 4].to_string(),
                xml.replace("<msg>", "\u{1}<msg>"),
            ] {
                assert_eq!(call_texts(&content), [said, said], "{content}");
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意通话的提示：聊天窗口和导出写的相同，与整条有没有转义、有没有发送者无关（#1647）。
        #[test]
        fn any_call_reads_the_same_everywhere(
            msg in samples::text(),
            room in proptest::sample::select(&["", "<room_type>0</room_type>", "<room_type>1</room_type>"][..]),
            whole in proptest::bool::ANY,
            sender in proptest::sample::select(&["", "wxid_bob:\n"][..]),
        ) {
            let xml = format!("<voipmsg><VoIPBubbleMsg><msg><![CDATA[{msg}]]></msg>{room}</VoIPBubbleMsg></voipmsg>");
            let plain = parse_voip_message(&xml);
            let content = if whole { Form::Named.write(&xml) } else { xml };
            let content = format!("{sender}{content}");
            let [chat, export] = call_texts(&content);
            proptest::prop_assert_eq!(&chat, &plain, "{}", content);
            proptest::prop_assert_eq!(&export, &plain, "{}", content);
        }
    }

    /// 通话没接通时写状态（「其它设备」写成「其他设备」），接通了却读不出时长时写「已接听」，
    /// 不认识的提示原样写出；`room_type` 不是 0、1 时只说是通话。
    #[test]
    fn a_call_that_was_not_answered_says_why() {
        let call = |room: &str, msg: &str| {
            parse_voip_message(&format!(
                "<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[{msg}]]></msg>{room}\
                 </VoIPBubbleMsg></voipmsg>"
            ))
        };
        let voice = "<room_type>1</room_type>";
        for (msg, said) in [
            ("已取消", "[语音通话] 已取消"),
            ("已在其它设备接听", "[语音通话] 已在其他设备接听"),
            ("已在其他设备接听", "[语音通话] 已在其他设备接听"),
            ("对方已拒绝", "[语音通话] 对方已拒绝"),
            ("已拒绝", "[语音通话] 对方已拒绝"),
            ("忙线未接听", "[语音通话] 忙线未接听"),
            ("对方忙线", "[语音通话] 忙线未接听"),
            ("未接听", "[语音通话] 未接听"),
            ("通话时长", "[语音通话] 已接听"),
            ("通话时长 1:02:03", "[语音通话] 1:02:03"),
            ("通话中断", "[语音通话] 通话中断"),
            ("", "[语音通话]"),
        ] {
            assert_eq!(call(voice, msg), said, "{msg:?}");
        }
        assert_eq!(call("<room_type>2</room_type>", "已取消"), "[通话] 已取消");
        assert_eq!(call("", "通话时长 00:09"), "[通话] 00:09");
        assert_eq!(parse_voip_message(""), "[通话]");
    }

    /// 性质测试用的成员昵称：不为空，可以像标签（`<b>`），没有模板的占位用的 `$`。
    fn nickname() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        (samples::text(), ">?")
            .prop_map(|(t, end)| {
                format!("{t}{end}")
                    .replace(['$', ']'], "")
                    .trim()
                    .to_string()
            })
            .prop_filter("空的昵称", |t| !t.is_empty())
    }

    /// 性质测试用的撤回者的名字：任意文字，或者像账号自己撤回的提示。
    fn recaller_name() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        const LIKE_MINE: &[&str] = &[
            "你",
            "爱你",
            "你撤回了一条消息",
            "你收回",
            "You recalled a message",
            "收回了一則訊息",
            "撤回",
            " 撤回了一条消息",
            "A\" 撤回了一条消息",
            "” recalled a message",
            "<revokemsg>",
            "</revokemsg></sysmsg>",
            "<replacemsg>你撤回了</replacemsg>",
            "<title>你撤回了一条消息</title>",
            "<content>你撤回了一条消息</content>",
            "<plain>你撤回了一条消息</plain>",
            "<fromusername>wxid_0000000</fromusername>",
            "<session>wxid_0000000</session>",
        ];
        prop_oneof![
            samples::text(),
            prop::sample::select(LIKE_MINE).prop_map(str::to_string),
        ]
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意撤回提示的文字，不论放在 `<replacemsg>` 还是 `<content>` 里，读出的都是它，聊天窗口也一样；
        /// 其后的其他元素不算提示的文字。
        #[test]
        fn any_revoke_notice_reads_back(
            name in recaller_name(),
            form in samples::form(),
            replaced in proptest::bool::ANY,
            session in "(wxid_[a-z]{1,6}|[a-zA-Z][a-z0-9_-]{1,6})",
        ) {
            let name = name.replace("]]", "] ]");
            let notice = format!("\"{name}\" 撤回了一条消息");
            let written = form.write(&notice);
            let body = if replaced {
                format!("<session>{session}</session><replacemsg><![CDATA[{notice}]]></replacemsg>")
            } else {
                format!("<content>{written}</content><revoketime>0</revoketime><fromusername>{session}</fromusername>")
            };
            let xml = format!(
                "<sysmsg type=\"revokemsg\"><revokemsg>{body}</revokemsg><extcommoninfo><id>7</id></extcommoninfo></sysmsg>"
            );
            proptest::prop_assert_eq!(system_message_text(&xml), notice.as_str());
            let row = MsgRow { local_type: 10002, content: xml.clone(), ..MsgRow::default() };
            let shown = crate::chat_msg::map_msg_rows(vec![row], "wxid_bob", &"wxid_me".into()).remove(0);
            proptest::prop_assert_eq!(shown.parsed_content, notice.as_str(), "{}", xml);
        }

        /// 任意名字的人撤回的不是账号自己撤回的，不论界面语言、提示的写法和发送者；账号自己撤回的，不论界面语言、
        /// 提示的写法、发送者和会话，都是它撤回的（#1621）。
        #[test]
        fn any_recall_is_of_the_one_the_notice_says(
            name in recaller_name(),
            does in proptest::sample::select(&["撤回了一条消息", "收回了一則訊息", "recalled a message", "…"][..]),
            own in proptest::sample::select(&["你撤回了一条消息", "你收回了一則訊息", "You recalled a message"][..]),
            form in samples::form(),
            shape in 0..3_usize,
            sender in proptest::sample::select(&["", "wxid_bob", "wxid_0000000", "wxid_0000000_ab12"][..]),
            session in "(wxid_[a-z]{1,6}|[a-zA-Z][a-z0-9_-]{1,6}|[0-9]{3,6}@chatroom)",
        ) {
            let me = Owner::configured(None, "wxid_0000000_ab12");
            let xml = |notice: &str, by: &str| {
                let notice = notice.replace("]]", "] ]");
                let body = match shape {
                    0 => format!("<session>{session}</session><replacemsg><![CDATA[{notice}]]></replacemsg>"),
                    1 => format!("<content>{}</content><revoketime>0</revoketime>", form.write(&notice)),
                    _ => format!("<content>{}</content><fromusername>{by}</fromusername>", form.write(&notice)),
                };
                format!("<sysmsg type=\"revokemsg\"><revokemsg>{body}</revokemsg></sysmsg>")
            };
            let other = xml(&format!("\"{name}\" {does}"), "wxid_carol");
            let known = match shape {
                0 if session.contains('@') => None,
                0 => Some(session.clone()),
                1 => None,
                _ => Some("wxid_carol".to_string()),
            };
            proptest::prop_assert_eq!(recaller(&other, sender, &me), Some(Recaller::Other(known)), "{}", other);
            let own = xml(own, "wxid_0000000_ab12");
            proptest::prop_assert_eq!(recaller(&own, sender, &me), Some(Recaller::Me), "{}", own);
        }

        /// 任意名字的人撤回的纯文字提示都是撤回提示，撤回者是别人；账号自己撤回的，不论名字，是它撤回的（#1635）。
        #[test]
        fn any_plain_recall_is_of_the_one_the_notice_says(
            name in recaller_name(),
            (open, close) in proptest::sample::select(&QUOTES[..]),
            does in proptest::sample::select(
                &[
                    "撤回了一条消息",
                    "撤回了一条成员消息",
                    "撤回了成员\"A\"的一条消息",
                    "收回了一則訊息",
                    "recalled a message",
                ][..]
            ),
            own in proptest::sample::select(
                &["你撤回了一条消息", "你收回了一則訊息", "You recalled a message", "你撤回了成员"][..]
            ),
            gap in proptest::sample::select(&["", " "][..]),
            prefix in proptest::sample::select(&["", "1@chatroom:\n"][..]),
            sender in proptest::sample::select(&["", "wxid_bob", "wxid_0000000"][..]),
        ) {
            let me = Owner::from("wxid_0000000");
            for name in [name.clone(), Form::Named.write(&name)] {
                let other = format!("{prefix}{open}{name}{close}{gap}{does}");
                proptest::prop_assert_eq!(recaller(&other, sender, &me), Some(Recaller::Other(None)), "{}", other);
                let own = format!("{prefix}{own}\"{name}\"的一条消息");
                proptest::prop_assert_eq!(recaller(&own, sender, &me), Some(Recaller::Me), "{}", own);
            }
        }

        /// 任意名字的人入群、改群名等提示都不是撤回提示，不论提示是纯文字还是写成模板（#1635）。
        #[test]
        fn any_other_notice_is_no_recall_whatever_the_names_in_it(
            who in recaller_name(),
            whom in recaller_name(),
            notice in proptest::sample::select(
                &[
                    "\"$who$\"邀请\"$whom$\"加入了群聊",
                    "\"$who$\"邀请你和\"$whom$\"加入了群聊",
                    "你邀请\"$whom$\"加入了群聊",
                    "\"$who$\"通过扫描\"$whom$\"分享的二维码加入群聊",
                    "\"$who$\"将\"$whom$\"移出了群聊",
                    "\"$who$\"修改群名为“$whom$”",
                    "你修改群名为“$whom$”",
                    "\"$who$\"已成为新群主",
                    "\"$who$\" invited \"$whom$\" to the group chat",
                    "\"$who$\" changed the group name to \"$whom$\"",
                    "「$who$」將群組名稱改為「$whom$」",
                ][..]
            ),
            prefix in proptest::sample::select(&["", "1@chatroom:\n"][..]),
        ) {
            let (who, whom) = (who.replace('$', ""), whom.replace('$', ""));
            let plain = format!("{prefix}{}", notice.replace("$who$", &who).replace("$whom$", &whom));
            proptest::prop_assert!(!is_recall(&plain), "{}", plain);
            let link = |name: &str, nickname: &str| {
                let nickname = nickname.replace("]]", "] ]");
                format!(
                    "<link name=\"{name}\"><memberlist><member><nickname><![CDATA[{nickname}]]></nickname></member>\
                     </memberlist></link>"
                )
            };
            let template = format!(
                "{prefix}<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template><template><![CDATA[{notice}]]>\
                 </template><link_list>{}{}</link_list></content_template></sysmsgtemplate></sysmsg>",
                link("who", &who),
                link("whom", &whom),
            );
            proptest::prop_assert!(!is_recall(&template), "{}", template);
        }

        /// 任意模板：每个 `$名字$` 换成那个 link 的全部成员的昵称，用它的分隔符连接，没有成员的换成空，
        /// 其余文字保持原样；各 link 的先后不影响结果。
        #[test]
        fn any_template_is_filled_with_the_names_of_its_links(
            who in proptest::collection::vec(nickname(), 1..4),
            invited in proptest::collection::vec(nickname(), 0..4),
            separator in proptest::option::of(proptest::sample::select(&["、", "，", ", "][..])),
            swapped in proptest::bool::ANY,
        ) {
            let link = |name: &str, members: &[String]| {
                let members: String = members
                    .iter()
                    .map(|m| format!("<member><username>u</username><nickname><![CDATA[{m}]]></nickname></member>"))
                    .collect();
                let separator = separator
                    .map_or(String::new(), |s| format!("<separator><![CDATA[{s}]]></separator>"));
                format!("<link name=\"{name}\" type=\"link_profile\"><memberlist>{members}</memberlist>{separator}</link>")
            };
            let (first, second) = (link("username", &who), link("names", &invited));
            let links = if swapped { format!("{second}{first}") } else { format!("{first}{second}") };
            let xml = format!(
                "<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template type=\"tmpl_type_profile\">\
                 <plain><![CDATA[]]></plain><template><![CDATA[\"$username$\"邀请\"$names$\"加入了群聊]]></template>\
                 <link_list>{links}</link_list></content_template></sysmsgtemplate></sysmsg>"
            );
            // 分隔符两端的空白去掉，与其他元素的值一样
            let joined = |names: &[String]| names.join(separator.map_or("、", str::trim));
            let want = format!("\"{}\"邀请\"{}\"加入了群聊", joined(&who), joined(&invited));
            proptest::prop_assert_eq!(clean_system_message(&xml), want, "{}", xml);
        }

        /// 任意带 `<plain>` 的系统消息，可读的文字就是它，连续的空白并成一个空格。
        #[test]
        fn any_plain_notice_reads_back(
            words in proptest::collection::vec("[a-zA-Z0-9中文]{1,5}", 1..5),
            gap in "[ \n\t]{1,3}",
            sender in "((wxid_a|1@chatroom):\n)?",
        ) {
            let xml = format!(
                "{sender}<sysmsg type=\"x\"><plain><![CDATA[{}]]></plain><text>other</text></sysmsg>",
                words.join(&gap)
            );
            proptest::prop_assert_eq!(extract_readable_system_message_text(&xml), words.join(" "));
        }

        /// 任意拍一拍的标题，转义后读出的都是原来的文字（#1196）；没有标题时读出「拍了拍」那一句，
        /// 不带微信附在后面的 wxid 和字符。
        #[test]
        fn any_pat_reads_back(
            who in "[a-zA-Z0-9中文é🙂&\"']{1,8}",
            whom in "[a-zA-Z0-9中文é🙂&']{1,8}",
            tail in "(wxid_[a-z0-9]{3,8}|ງ໐໐໓)?",
        ) {
            let said = format!("\"{who}\" 拍了拍 \"{whom}\"");
            let written = Form::Named.write(&said);
            let titled = format!("<msg><appmsg><title>{written}</title><type>62</type></appmsg></msg>");
            proptest::prop_assert_eq!(pat_text(&titled), said.as_str());
            let untitled = format!("<msg><appmsg><title></title><des>{written}{tail}</des></appmsg></msg>");
            proptest::prop_assert_eq!(pat_text(&untitled), said.as_str());
        }

        /// 任意接通的通话都写出它的种类和时长。
        #[test]
        fn any_answered_call_says_how_long_it_was(
            room in 0..3_u32,
            hours in proptest::option::of(1..100_u32),
            minutes in 0..60_u32,
            seconds in 0..60_u32,
            space in " {0,2}",
        ) {
            let time = hours.map_or(format!("{minutes:02}:{seconds:02}"), |h| {
                format!("{h}:{minutes:02}:{seconds:02}")
            });
            let xml = format!(
                "<voipmsg><VoIPBubbleMsg><msg><![CDATA[通话时长{space}{time}]]></msg><room_type>{room}</room_type>\
                 </VoIPBubbleMsg></voipmsg>"
            );
            let kind = ["视频通话", "语音通话", "通话"][room as usize];
            proptest::prop_assert_eq!(parse_voip_message(&xml), format!("[{kind}] {time}"));
        }
    }

    /// 拍一拍的标题带转义的实体，解码一次后读出（#1196）。
    #[test]
    fn a_pat_is_its_title_decoded_once() {
        let xml = "<msg><appmsg><title>&quot;A&amp;B&quot; 拍了拍 &quot;C&quot;</title><type>62</type></appmsg></msg>";
        assert_eq!(pat_text(xml), "\"A&B\" 拍了拍 \"C\"");
        assert_eq!(pat_text(""), "拍一拍");
    }

    /// 没有标题的拍一拍取「拍了拍」那一句，到换行、`wxid_` 或微信附在后面的字符为止；
    /// 没有这一句时去掉 wxid 和长数字，剩下的不到两个字或者是 XML 时为「拍一拍」。
    #[test]
    fn a_pat_without_a_title_is_its_sentence() {
        let pat = |content: &str| {
            crate::message::parse_message_content(content, 266_287_972_401, None, None, None)
                .unwrap()
        };
        for (content, said) in [
            ("\"Alice\" 拍了拍 \"Bob\"", "\"Alice\" 拍了拍 \"Bob\""),
            (
                "\"Alice\" 拍了拍 \"Bob\"\n的肩膀",
                "\"Alice\" 拍了拍 \"Bob\"",
            ),
            ("我拍了拍 \"Bob\"wxid_a1b2c3", "我拍了拍 \"Bob\""),
            ("我拍了拍 &quot;Bob&quot;ງ໐໓ຖ", "我拍了拍 \"Bob\""),
            ("wxid_a1b2c3 1700000000", "拍一拍"),
            ("<?xml version=\"1.0\"?><msg/>", "拍一拍"),
            // 没有标题和「拍了拍」那一句的 XML 不当作文字写出
            (
                "<msg><patMsg><fromusername>wxid_a1b2c3</fromusername></patMsg></msg>",
                "拍一拍",
            ),
            (
                "wxid_a1b2c3:\n<msg><patMsg><fromusername>wxid_a1b2c3</fromusername></patMsg></msg>",
                "拍一拍",
            ),
        ] {
            assert_eq!(pat(content), said, "{content:?}");
        }
    }

    /// 没有标题的 XML 只在标签之间的文字里找「拍了拍」那一句，不取整段 XML（#1433）。
    #[test]
    fn a_pat_without_a_title_in_xml_is_the_sentence_between_tags() {
        for (content, said) in [
            (
                "<msg><appmsg><des>\"Alice\" 拍了拍 \"Bob\"</des><type>62</type></appmsg></msg>",
                "\"Alice\" 拍了拍 \"Bob\"",
            ),
            (
                "<?xml version=\"1.0\"?><msg><appmsg><title></title>\
                 <des><![CDATA[我拍了拍 \"Bob\"]]></des></appmsg></msg>",
                "我拍了拍 \"Bob\"",
            ),
            (
                "<msg><appmsg><type>62</type><des>我拍了拍 \"Bob\"wxid_a1b2c3</des></appmsg></msg>",
                "我拍了拍 \"Bob\"",
            ),
        ] {
            assert_eq!(pat_text(content), said, "{content:?}");
        }
    }

    /// 没有「拍了拍」时只去掉微信附在后面的那串字符，英文里的 i、h、t 照原样保留（#1433）。
    #[test]
    fn a_pat_without_its_sentence_keeps_the_english_letters() {
        for (content, said) in [
            ("\"Alice\" patted \"Bob\"", "\"Alice\" patted \"Bob\""),
            (
                "\"Alice\" patted \"Bob\" ງ໐໐໓ ຖiງht620000wxid_a1b2c3",
                "\"Alice\" patted \"Bob\"",
            ),
            ("ງ໐໐໓ ຖiງht", "拍一拍"),
        ] {
            assert_eq!(pat_text(content), said, "{content:?}");
        }
    }

    #[test]
    fn system_messages() {
        let xml = "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg><![CDATA[\"Bob\" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>";
        assert_eq!(clean_system_message(xml), "\"Bob\" 撤回了一条消息");
        // 数据库中保存的撤回：撤回时间和它后面的内容不属于提示
        for more in [
            "",
            "<extcommoninfo><groupinfo><type>1</type><id>0a1b-2c3d</id><count>2</count></groupinfo>\
             <media_expire_at>1700000000</media_expire_at></extcommoninfo>",
        ] {
            let xml = format!(
                "<?xml version=\"1.0\"?><sysmsg type=\"revokemsg\"><revokemsg><content>\"Bob\" 撤回了一条消息</content>\
                 <revoketime>0</revoketime></revokemsg>{more}</sysmsg>"
            );
            assert_eq!(clean_system_message(&xml), "\"Bob\" 撤回了一条消息");
        }
        // 写成模板的提示：其中的人名在后面的 link 里
        let member = |id: &str, name: &str| {
            format!("<member><username><![CDATA[{id}]]></username><nickname><![CDATA[{name}]]></nickname></member>")
        };
        let invite = format!(
            "room@chatroom:\n<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template type=\"tmpl_type_profile\">\
             <plain><![CDATA[]]></plain><template><![CDATA[\"$username$\"邀请\"$names$\"加入了群聊  $revoke$]]></template>\
             <link_list><link name=\"username\" type=\"link_profile\"><memberlist>{}</memberlist></link>\
             <link name=\"names\" type=\"link_profile\"><memberlist>{}{}</memberlist>\
             <separator><![CDATA[、]]></separator></link>\
             <link name=\"revoke\" type=\"link_revoke\"><title><![CDATA[撤销]]></title></link></link_list>\
             </content_template></sysmsgtemplate></sysmsg>",
            member("wxid_a", "Alice"),
            member("wxid_b", "Bob"),
            member("wxid_c", "Carol"),
        );
        assert_eq!(
            clean_system_message(&invite),
            "\"Alice\"邀请\"Bob、Carol\"加入了群聊"
        );
        for local_type in [10000, 10002] {
            assert!(MsgXml::new("x").readable_system_once(local_type));
        }
    }

    /// 模板的 link 按完整的属性名 `name` 找，别的属性的值里有 `>`、引号和 `name=` 也一样（#1627）。
    #[test]
    fn a_template_link_is_found_by_its_whole_name() {
        for attributes in [
            r#"name="who" type="link_profile""#,
            r#"type="a>b" name="who""#,
            r#"nickname="x" name = 'who'"#,
            r#"type=' name="x"' name="who""#,
        ] {
            let xml = format!(
                "<sysmsg><template><![CDATA[$who$加入了群聊]]></template><link_list><link {attributes}><memberlist>\
                 <member><nickname><![CDATA[Alice]]></nickname></member></memberlist></link></link_list></sysmsg>"
            );
            assert_eq!(
                clean_system_message(&xml),
                "Alice加入了群聊",
                "{attributes}"
            );
        }
    }

    /// 系统消息是不是撤回提示、是谁撤回的：各种写法的提示，以及说到撤回以外的系统消息。
    #[test]
    fn a_notice_tells_who_recalled() {
        const ME: &str = "wxid_me";
        let own = Owner::configured(None, "wxid_me_ab12");
        let me = Some(Recaller::Me);
        let other = |who: Option<&str>| Some(Recaller::Other(who.map(str::to_string)));
        for (content, sender, want) in [
            // 纯文字的提示，群里的带发送者前缀
            ("你撤回了一条消息", "wxid_bob", me.clone()),
            ("你撤回了成员\"Bob\"的一条消息", "wxid_bob", me.clone()),
            ("wxid_bob:\n你收回了一則訊息", "", me.clone()),
            ("You recalled a message", "", me.clone()),
            ("\"Bob\" recalled a message", ME, other(None)),
            ("\"Bob\" 收回了一則訊息", ME, other(None)),
            ("“你撤回” 撤回了一条消息", ME, other(None)),
            ("&quot;你&quot;撤回了一条消息", ME, other(None)),
            ("对方尝试撤回此消息", "wxid_bob", other(None)),
            // 认不得的文字看发送者和 `<session>`
            ("<revokemsg><content>…</content></revokemsg>", "WXID_ME_ab12", me.clone()),
            ("<revokemsg><content>…</content></revokemsg>", "wxid_bob", other(None)),
            ("<revokemsg><session>wxid_me</session></revokemsg>", "", me.clone()),
            ("<revokemsg><session>bob</session></revokemsg>", "", other(Some("bob"))),
            ("<sysmsg type=\"revokemsg\"><revokemsg/></sysmsg>", "", other(None)),
            // 提示写明的撤回者，群本身不算
            (
                "<revokemsg><session>bob</session><fromusername><![CDATA[wxid_me]]></fromusername></revokemsg>",
                "bob",
                me.clone(),
            ),
            (
                "<revokemsg><session>wxid_me</session><fromusername>1@openim</fromusername></revokemsg>",
                ME,
                other(Some("1@openim")),
            ),
            (
                "<revokemsg><fromusername>1@chatroom</fromusername><content>你撤回了一条消息</content></revokemsg>",
                "",
                me.clone(),
            ),
            // 整条转义的，`<replacemsg>` 没有 CDATA 的
            (
                "&lt;sysmsg type=&quot;revokemsg&quot;&gt;&lt;revokemsg&gt;&lt;replacemsg&gt;You recalled a message\
                 &lt;/replacemsg&gt;&lt;/revokemsg&gt;&lt;/sysmsg&gt;",
                "",
                me,
            ),
            (
                "<replacemsg>\"You recalled\" recalled a message</replacemsg>",
                ME,
                other(None),
            ),
            // 说到的撤回者的名字可以是任何文字，写着标签的也是文字
            ("1@chatroom:\n\"A\" 撤回了一条消息\" 撤回了一条消息", ME, other(None)),
            ("\"<fromusername>wxid_me</fromusername>\" 撤回了一条消息", "", other(None)),
            ("\"<title>你撤回</title>\" 撤回了一条消息", "", other(None)),
            // 提示放在 CDATA 里时，名字里写着的元素同样是文字（#1638）
            (
                "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg><![CDATA[\"<fromusername>wxid_me</fromusername>\" \
                 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>",
                "",
                other(None),
            ),
            (
                "<revokemsg><content><![CDATA[\"<session>carol</session>\" 撤回了一条消息]]></content>\
                 <session>bob</session></revokemsg>",
                "",
                other(Some("bob")),
            ),
            (
                "<revokemsg><replacemsg><![CDATA[\"<content>你撤回了一条消息</content>\" 撤回了一条消息]]></replacemsg>\
                 </revokemsg>",
                "",
                other(None),
            ),
            ("\"Bob\" 撤回了成员\"Carol\"的一条消息", ME, other(None)),
            ("「Bob」收回了一則訊息", ME, other(None)),
            // 不是撤回提示
            ("你邀请\"revokemsg\"加入了群聊", ME, None),
            ("你收回了红包", ME, None),
            ("You recalled nothing", ME, None),
            ("", ME, None),
            // 名字里说到撤回的其他提示
            ("\"撤回了一条消息\"邀请你加入了群聊", ME, None),
            ("\"Bob\"邀请\"撤回大师\"加入了群聊", ME, None),
            ("\"Bob\"邀请\" 撤回了一条消息\"加入了群聊", ME, None),
            ("\"A\" 撤回了一条消息\"已成为新群主", ME, None),
            ("\"Bob\"修改群名为“撤回了一条消息”", ME, None),
            ("你修改群名为“你撤回了一条消息”", ME, None),
            ("\"Bob\" changed the group name to \"recalled a message\"", ME, None),
            ("\"<revokemsg>\"加入了群聊", ME, None),
            ("撤回了一条消息", ME, None),
            ("对方尝试撤回此消息了吗", ME, None),
            (
                "<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template><template>\
                 <![CDATA[\"$username$\"邀请你加入了群聊]]></template><link_list><link name=\"username\"><memberlist>\
                 <member><nickname><![CDATA[<revokemsg>撤回]]></nickname></member></memberlist></link></link_list>\
                 </content_template></sysmsgtemplate></sysmsg>",
                ME,
                None,
            ),
        ] {
            assert_eq!(recaller(content, sender, &own), want, "{content} {sender}");
            assert_eq!(is_recall(content), want.is_some(), "{content}");
        }
    }

    /// 撤回者的 id 与账号自己的只差 `_` 加 4 个字符时是别人，不论写在提示里还是消息的发送者（#1589）。
    #[test]
    fn a_recaller_whose_id_is_like_the_account_is_someone_else() {
        for (folder, others) in [
            ("lily_ab12", ["lily_2000", "lily_1998"]),
            ("lily_1998_ab12", ["lily", "lily_2000"]),
        ] {
            let own = Owner::configured(None, folder);
            for other in others {
                let by = format!("<revokemsg><fromusername>{other}</fromusername></revokemsg>");
                let in_chat_with = format!("<revokemsg><session>{other}</session></revokemsg>");
                let of_other = Some(Recaller::Other(Some(other.to_string())));
                assert_eq!(recaller(&by, own.wxid(), &own), of_other, "{folder}");
                assert_eq!(recaller(&in_chat_with, other, &own), of_other, "{folder}");
            }
        }
    }

    /// 导出和聊天窗口写的撤回提示的发送者是撤回者，账号自己撤回的是账号，不论界面语言（#1621）。
    #[test]
    fn the_sender_of_a_notice_is_who_recalled() {
        for (notice, sender, want) in [
            ("你收回了一則訊息", "wxid_bob", "wxid_me"),
            ("You recalled a message", "wxid_bob", "wxid_me"),
            ("\"Bob\" recalled a message", "wxid_bob", "1@chatroom"),
            ("\"你撤回了\" 撤回了一条消息", "wxid_me", "1@chatroom"),
        ] {
            let stored = format!("<revokemsg><content>{notice}</content></revokemsg>");
            for content in [notice, &stored] {
                let row = MsgRow {
                    local_type: 10000,
                    content: content.into(),
                    sender: Some(sender.into()),
                    is_send: sender == "wxid_me",
                    ..MsgRow::default()
                };
                let read = crate::message::msg_row_sender(&row, "1@chatroom", &"wxid_me".into());
                assert_eq!(read, want, "{content}");
                let exported = crate::message::export_msg_of(row, "1@chatroom", &"wxid_me".into());
                assert_eq!(exported.sender_username, want, "{content}");
            }
        }
        // 名字里说到撤回的其他提示，发送者是会话（#1635）
        for notice in [
            "你邀请\"撤回大师\"加入了群聊",
            "你修改群名为“撤回了一条消息”",
        ] {
            let row = MsgRow {
                local_type: 10000,
                content: notice.into(),
                sender: Some("wxid_me".into()),
                is_send: true,
                ..MsgRow::default()
            };
            let read = crate::message::msg_row_sender(&row, "1@chatroom", &"wxid_me".into());
            assert_eq!(read, "1@chatroom", "{notice}");
        }
    }

    /// 模板中的 `${名字}` 换成提示里同名元素的 CDATA，没有这个元素时换成空；没有模板的提示取 `<title>`，
    /// 标题为空时取去掉全部标签的文字，什么都不剩时为「[系统消息]」。
    #[test]
    fn a_notice_fills_its_variables_or_falls_back_to_its_title() {
        let template = "<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template type=\"tmpl_type_profile\">\
                        <template><![CDATA[\"${nickname}\"修改群名为“${roomname}”${missing}]]></template>\
                        <nickname><![CDATA[Alice]]></nickname><roomname><![CDATA[周末<b>爬山</b>]]></roomname>\
                        </content_template></sysmsgtemplate></sysmsg>";
        assert_eq!(
            clean_system_message(template),
            "\"Alice\"修改群名为“周末爬山”"
        );
        let titled = "<sysmsg type=\"ClientCheckConsistency\"><title><![CDATA[ 群二维码已过期 ]]></title></sysmsg>";
        assert_eq!(clean_system_message(titled), "群二维码已过期");
        let untitled = "<sysmsg type=\"x\"><title></title><content>  你已添加了 <b>Bob</b>\n现在可以聊天了</content></sysmsg>";
        assert_eq!(
            clean_system_message(untitled),
            "你已添加了 Bob 现在可以聊天了"
        );
        assert_eq!(
            clean_system_message("<sysmsg><img src=\"a\"/></sysmsg>"),
            "[系统消息]"
        );
        assert_eq!(clean_system_message(""), "[系统消息]");
        assert_eq!(extract_readable_system_message_text(""), "");
    }

    /// 系统消息的文字只解码一次实体，CDATA 里的原样（#1554）。
    #[test]
    fn a_notice_is_decoded_once_outside_cdata() {
        let sysmsg = |body: &str| format!("<sysmsg type=\"x\">{body}</sysmsg>");
        for (body, said) in [
            // 数据库中保存的撤回
            (
                "<revokemsg><content>\"A &amp; B\" 撤回了一条消息</content><revoketime>0</revoketime></revokemsg>",
                "\"A & B\" 撤回了一条消息",
            ),
            (
                "<revokemsg><content>\"&lt;b&gt; &amp;amp;\" 撤回了一条消息</content></revokemsg>",
                "\"<b> &amp;\" 撤回了一条消息",
            ),
            (
                "<revokemsg><content><![CDATA[\"A &amp; B\" 撤回了一条消息]]></content></revokemsg>",
                "\"A &amp; B\" 撤回了一条消息",
            ),
            (
                "<revokemsg><replacemsg><![CDATA[\"A &amp; B\" 撤回了一条消息]]></replacemsg></revokemsg>",
                "\"A &amp; B\" 撤回了一条消息",
            ),
            ("<title>A &amp; B &#233;</title>", "A & B é"),
            ("<title><![CDATA[A &amp; B]]></title>", "A &amp; B"),
            ("<a>A &amp; B</a> &lt;b&gt; &amp;amp;", "A & B <b> &amp;"),
            ("<a><![CDATA[A &amp; <i>B</i>]]></a> &amp; C", "A &amp; B & C"),
            ("<a><![CDATA[A &amp; B", "A &amp; B"),
            ("<a>第一行&#x0A;第二行</a>", "第一行 第二行"),
        ] {
            assert_eq!(clean_system_message(&sysmsg(body)), said, "{body}");
        }
        // 纯文字的提示，以及整条转义过的 XML
        assert_eq!(
            clean_system_message("\"A &amp; B\" 撤回了一条消息"),
            "\"A & B\" 撤回了一条消息"
        );
        assert_eq!(
            clean_system_message("&lt;b&gt; 加入了群聊"),
            "<b> 加入了群聊"
        );
        for prefix in ["", "room@chatroom:\n"] {
            assert_eq!(
                clean_system_message(&format!(
                    "{prefix}&lt;sysmsg type=&quot;revokemsg&quot;&gt;&lt;revokemsg&gt;&lt;content&gt;\"A &amp;amp; B\" \
                     撤回了一条消息&lt;/content&gt;&lt;/revokemsg&gt;&lt;/sysmsg&gt;"
                )),
                "\"A & B\" 撤回了一条消息"
            );
        }
    }

    /// 模板里的名字只解码一次实体，CDATA 里的原样；名字里的 `<…>` 是名字的一部分，去掉的只是模板自己的标签（#1554）。
    #[test]
    fn the_names_in_a_template_are_decoded_once() {
        let invite = |name: &str, separator: &str| {
            clean_system_message(&format!(
                "<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template>\
                 <template><![CDATA[<a href=\"$names$\">\"$names$\"</a>加入了群聊]]></template><link_list>\
                 <link name=\"names\"><memberlist><member><nickname>{name}</nickname></member>\
                 <member><nickname><![CDATA[C]]></nickname></member></memberlist>\
                 <separator>{separator}</separator></link></link_list></content_template></sysmsgtemplate></sysmsg>"
            ))
        };
        for (name, read) in [
            ("A &amp; B", "A & B"),
            ("A &amp;amp; B", "A &amp; B"),
            ("&lt;A&gt;", "<A>"),
            ("<![CDATA[A &amp; B]]>", "A &amp; B"),
            ("<![CDATA[<A>]]>", "<A>"),
        ] {
            assert_eq!(
                invite(name, "、"),
                format!("\"{read}、C\"加入了群聊"),
                "{name}"
            );
        }
        assert_eq!(invite("A", "&amp;"), "\"A&C\"加入了群聊");
        assert_eq!(invite("A", "<![CDATA[&amp;]]>"), "\"A&amp;C\"加入了群聊");
    }

    /// 名字里写着的元素不是提示的元素：模板里的名字原样保留，纯文字的提示是整条文字去掉标签（#1638）。
    #[test]
    fn the_elements_a_name_mentions_are_not_of_the_notice() {
        for name in [
            "<plain>p</plain>",
            "<text>p</text>",
            "<title>p</title>",
            "<replacemsg>p</replacemsg>",
            "<revokemsg><content>p</content></revokemsg>",
            "</sysmsg>",
            "</link>",
        ] {
            let template = format!(
                "<sysmsg type=\"sysmsgtemplate\"><sysmsgtemplate><content_template><template><![CDATA[\"$who$\"加入了群聊]]>\
                 </template><link_list><link name=\"who\"><memberlist><member><nickname><![CDATA[{name}]]></nickname>\
                 </member></memberlist></link></link_list></content_template></sysmsgtemplate></sysmsg>"
            );
            assert_eq!(
                system_message_text(&template),
                format!("\"{name}\"加入了群聊")
            );
            let said = if name.starts_with("</") { "" } else { "p" };
            assert_eq!(
                system_message_text(&format!("\"{name}\"加入了群聊")),
                format!("\"{said}\"加入了群聊"),
                "{name}"
            );
        }
        // 发送者写法不同的前缀之后的 `<sysmsg>` 仍是提示
        let odd = "1@chatroom:<sysmsg type=\"x\"><title>t</title></sysmsg>";
        assert_eq!(system_message_text(odd), "t");
    }

    /// `<plain>`、`<text>` 只解码一次实体，CDATA 里的原样（#1554）。
    #[test]
    fn the_plain_text_of_a_notice_is_decoded_once() {
        for (body, said) in [
            ("<plain>A &amp; B &#233;</plain>", "A & B é"),
            ("<plain>A &amp;amp; B</plain>", "A &amp; B"),
            ("<plain><![CDATA[A &amp; B]]></plain>", "A &amp; B"),
            ("<plain></plain><text>A &amp; B</text>", "A & B"),
        ] {
            let xml = format!("room@chatroom:\n<sysmsg type=\"x\">{body}</sysmsg>");
            assert_eq!(extract_readable_system_message_text(&xml), said, "{body}");
        }
    }
}
