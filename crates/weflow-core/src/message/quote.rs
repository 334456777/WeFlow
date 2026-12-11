//! 引用回复：被引用的内容、它的预览和发送者。

use std::borrow::Cow;

use super::cdata::cdata_as_text_outside;
use super::kind::{is_card_type, is_listed_type, is_system_type};
use super::system::{parse_voip_message, system_message_text};
use super::xml::{
    decode_html_entities_cow, decode_text_entities, element_text, extract_xml_value,
    looks_like_wxid, sanitize_quoted_content, strip_cdata, strip_sender_prefix, unescape_whole,
    xml_text, MsgXml,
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

/// 从规范化后的内容中取出引用的 `<refermsg>` 块，其中的值是原文：被引用的内容（`<content>`）和 `<msgsource>`
/// 转义过的仍是转义的。其余的项（如被引用者的名字）写成 CDATA 时换成转义过的文字，里面写着的元素不算（#1647）。
pub(crate) fn refermsg_xml(normalized: &str) -> Option<String> {
    let start = memchr::memmem::find(normalized.as_bytes(), b"<refermsg>")?;
    // 被引用的消息本身也带引用时（如带引用的图片），没有转义的内容里还有一个 <refermsg>：
    // 外层的块要到最后一个结束标签为止，否则外层的 type 和 displayname 会被截掉
    let end = memchr::memmem::rfind(normalized.as_bytes(), b"</refermsg>")?;
    if end < start {
        return None;
    }
    let refer = &normalized[start..end + "</refermsg>".len()];
    Some(cdata_as_text_outside(refer, &["content", "msgsource"]).into_owned())
}

/// `<refermsg>` 块除了被引用的内容（`<content>`）的部分：内容没有转义时是被引用消息的 XML，它也可能是回复，
/// 有自己的 `<type>`、`<displayname>` 等（#1627）。
pub(super) fn refer_fields(refer: &str) -> Cow<'_, str> {
    crate::xml::without_outer_elements(refer, "content")
}

/// `<refermsg>` 块中被引用内容（`<content>`）的原文，CDATA 标记和实体都在；CDATA 里写着的 `</content>`
/// 不是它的结尾（#1572）。没有时为空。
pub(super) fn quoted_content_of(refer: &str) -> &str {
    crate::xml::outer_elements(refer, "content")
        .next()
        .map_or("", |(_, inside)| inside)
}

/// 回复选中的部分引用：`full` 中从 `<start>` 到 `<end>` 的一段（含两端），没有时按 `<startindex>`、`<endindex>`
/// 的字符下标截取；都没有时为空字符串。
fn extract_partial_quoted_text(xml: &str, full: &str) -> String {
    if xml.is_empty() || full.is_empty() {
        return String::new();
    }
    let start_char = xml_text(xml, "start");
    let end_char = xml_text(xml, "end");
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
/// 有些把换行和空格写成多转义了一两层的 `&#x0A;`、`&#x20;`，解码一次之后仍留下 `&#x0A;` 或 `&amp;#x0A;`（#1212）。
/// 预览本来就把空白并成一个空格。
fn white_space_references_as_spaces(text: &str) -> Cow<'_, str> {
    const REFERENCES: [&str; 8] = [
        "#x0a;", "#10;", "#x0d;", "#13;", "#x09;", "#9;", "#x20;", "#32;",
    ];
    if !text.contains("&#") && !text.contains("&amp;#") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let reference = after.strip_prefix("amp;").unwrap_or(after);
        match REFERENCES.iter().find(|r| {
            reference
                .get(..r.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(r))
        }) {
            Some(r) => {
                out.push(' ');
                rest = &reference[r.len()..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// 并成一行的 `text`：换行和连续的空白（包括 [`white_space_references_as_spaces`] 换成的）并成一个空格，
/// 去掉首尾的。只并空白，用于标题和系统消息的提示：开头的分隔符等是它们的一部分，不清理。
fn on_one_line(text: &str) -> String {
    let text = white_space_references_as_spaces(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ")
}

/// 被引用者的名字 `name`，与预览一样是一行（#1572）：有换行时把换行和连续的空白并成一个空格；
/// 没有换行的原样返回，其中的全角空格和连续空格是名字的一部分。
fn name_on_one_line(name: String) -> String {
    if !name.contains(['\n', '\r']) {
        return name;
    }
    let words: Vec<&str> = name.split_whitespace().collect();
    words.join(" ")
}

/// 并成一行并清理过（[`sanitize_quoted_content`]）的被引用的文字。
fn clean_quoted_text(text: &str) -> String {
    sanitize_quoted_content(&white_space_references_as_spaces(text))
}

/// `<refermsg>` 块中被引用的文字：回复选了其中一部分时取那一部分（按 `<start>`、`<end>`，下标，
/// 或 `<selectedcontent>` 等元素，写在块里或它的 `<msgsource>` 里），否则取全部。`fields` 是块的 [`refer_fields`]。
fn extract_preferred_quoted_text(refer_xml: &str, fields: &str) -> String {
    if refer_xml.is_empty() {
        return String::new();
    }
    // `<msgsource>` 是转义过的 XML，解开这一层才看得到其中的元素
    let msgsource = extract_xml_value(fields, "msgsource");
    let msgsource = decode_html_entities_cow(&msgsource);
    let sources = [fields, msgsource.as_ref()];
    let full = clean_quoted_text(&element_text(quoted_content_of(refer_xml)));
    let partial = sources
        .iter()
        .map(|source| extract_partial_quoted_text(source, &full))
        .find(|partial| !partial.is_empty());
    if let Some(partial) = partial {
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
    for source in sources {
        for tag in tags {
            let v = clean_quoted_text(&xml_text(source, tag));
            if !v.is_empty() {
                return v;
            }
        }
    }
    full
}

/// `<refermsg>` 块（[`refermsg_xml`]）所引用的消息。预览按被引用消息的类型（`<type>`）写：类型表中的只看类型，
/// 文字消息的内容就是文字，不论它以什么标签开头（#1594）；app 消息、没有类型和类型不认识的看内容，
/// 与这些消息自己的判定相同（[`is_listed_type`]）。
pub(super) fn quote_info_of(refer: impl AsRef<str>) -> QuoteInfo {
    let refer = refer.as_ref();
    let fields = refer_fields(refer);
    let mut sender = name_on_one_line(xml_text(&fields, "displayname"));
    if !sender.is_empty() && looks_like_wxid(&sender) {
        sender.clear();
    }
    let content = quoted_content_of(refer);
    let refer_type = extract_xml_value(&fields, "type");
    let svrid = extract_xml_value(&fields, "svrid");
    let quoted_type = refer_type.parse().ok();
    let quotes_system = match quoted_type {
        Some(listed) if is_listed_type(listed) => is_system_type(listed),
        _ => strip_sender_prefix(&decode_text_entities(&strip_cdata(content)))
            .trim_start()
            .starts_with("<sysmsg"),
    };
    let display = if quotes_system {
        // 被引用的是系统消息（撤回提示等）：写提示的文字，不写它的 XML（#1432）
        system_quote_text(content)
    } else {
        match quoted_type {
            Some(1) => extract_preferred_quoted_text(refer, &fields),
            Some(3) => "[图片]".into(),
            Some(34) => "[语音消息]".into(),
            Some(43) => "[视频]".into(),
            Some(47) => "[表情]".into(),
            Some(t) if is_card_type(t) => "[名片]".into(),
            Some(48) => "[位置]".into(),
            Some(50) => call_quote_text(content),
            // app 消息按它自己的 XML 写：回复写它的文字，链接写标题，文件写文件名（#1263）
            _ => quoted_other_preview(content),
        }
    };
    let opt = |s: String| if s.is_empty() { None } else { Some(s) };
    QuoteInfo {
        content: opt(display),
        sender: opt(sender),
        quote_type: opt(refer_type),
        svrid: opt(svrid),
    }
}

/// 整个放在一段 CDATA 里的 `content`（去掉首尾空白后）取里面的；微信会截短较长的内容，没有结尾的也取。
/// 其他的原样返回，其中的 CDATA 还在。
fn without_whole_cdata(content: &str) -> &str {
    let content = content.trim();
    content
        .strip_prefix("<![CDATA[")
        .map(|inner| inner.strip_suffix("]]>").unwrap_or(inner))
        .filter(|inner| !inner.contains("]]>"))
        .unwrap_or(content)
}

/// `<refermsg>` 的 `<content>`（`content` 是它的原文，见 [`quoted_content_of`]）中被引用的消息，去掉了发送者：
/// 整个放在 CDATA 里的取里面的，整条转义过的解开这一层。微信会截短较长的内容，没有结尾的 CDATA，
/// 以及开头是转义过的 XML 声明或 `<element>` 的同样解开。
fn quoted_message(content: &str, element: &str) -> String {
    let content = without_whole_cdata(content);
    let own = strip_sender_prefix(content);
    let starts_xml = own
        .trim_start()
        .strip_prefix("&lt;")
        .is_some_and(|name| name.starts_with("?xml") || name.starts_with(element));
    let unescaped = if starts_xml {
        decode_html_entities_cow(content)
    } else {
        unescape_whole(content)
    };
    strip_sender_prefix(&unescaped)
}

/// 被引用的系统消息的文字，与系统消息自己的相同（[`system_message_text`]），`content` 同 [`quoted_message`]。
/// 纯文字的提示以什么标签开头都是文字（#1638）。
/// 提示为空时写聊天窗口给系统消息的标签「[系统消息]」，不退回到按类型写的预览：类型不是数字时那里会写出 XML（#1469）。
fn system_quote_text(content: &str) -> String {
    let text = on_one_line(&system_message_text(&quoted_message(content, "sysmsg")));
    if text.is_empty() {
        "[系统消息]".into()
    } else {
        text
    }
}

/// 被引用的通话的文字，与通话自己的相同（[`parse_voip_message`]），不写它的 XML（#1638）；纯文字的内容就是它，
/// 没有内容时为「[通话]」。`content` 同 [`quoted_message`]。
fn call_quote_text(content: &str) -> String {
    let call = quoted_message(content, "voipmsg");
    let call = call.trim_start();
    if call.is_empty() || call.starts_with('<') {
        on_one_line(&parse_voip_message(call))
    } else {
        quoted_other_preview(content)
    }
}

/// 被引用的内容（`content` 是它的原文，见 [`quoted_content_of`]）本身是 XML 时的 XML，去掉了发送者：
/// 原样放着的和整个放在 CDATA 里的不变，转义过的解开这一层（被引用的消息自己也整条转义过时再解开一层）。
/// 其中的 CDATA 和文字的实体由读它的地方解开（#1572）。不是 XML 时为 `None`。
fn quoted_xml(content: &str) -> Option<String> {
    // 整个放在 CDATA 里的，发送者可能在 CDATA 里面或外面
    let as_xml = |content: &str| {
        let own = strip_sender_prefix(without_whole_cdata(content));
        let xml = strip_sender_prefix(without_whole_cdata(&own));
        Some(xml).filter(|xml| looks_like_xml_payload(xml))
    };
    as_xml(content).or_else(|| {
        let decoded = decode_text_entities(without_whole_cdata(content));
        as_xml(&decoded).or_else(|| as_xml(&unescape_whole(&decoded)))
    })
}

/// 被引用的 XML（[`quoted_xml`]）的可读预览（被引用的是另一条回复、文件、图片、笔记等）。
fn quoted_xml_preview(xml: &str) -> String {
    let x = MsgXml::new(xml);
    let xml = x.own();
    let title = on_one_line(&xml_text(xml, "title"));
    if xml.contains("<appmsg") {
        let with_title = |label: &str| {
            if title.is_empty() {
                label.to_string()
            } else {
                format!("{label} {title}")
            }
        };
        return match x.app_type_twice() {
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
            "33" | "36" | "44" => "[小程序]".into(),
            _ => {
                if title.is_empty() {
                    "[链接]".into()
                } else {
                    title
                }
            }
        };
    }
    if xml.contains("<img") {
        "[图片]".into()
    } else if xml.contains("<emoji") {
        "[表情]".into()
    } else if xml.contains("<voicemsg") {
        "[语音消息]".into()
    } else if xml.contains("<videomsg") {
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

/// 被引用内容（`content` 是它的原文，见 [`quoted_content_of`]）的文字：XML 换成可读的预览，其他文字按
/// [`element_text`] 读（CDATA 里的原样）、清理后返回；为空或含 wxid 的内容为 `[消息]`。
fn quoted_other_preview(content: &str) -> String {
    if let Some(xml) = quoted_xml(content) {
        return quoted_xml_preview(&xml);
    }
    let said = element_text(content);
    if said.is_empty() || said.contains("wxid_") {
        return "[消息]".into();
    }
    let text = clean_quoted_text(&said);
    // 清理掉开头的分隔符之后才像 XML 的
    if looks_like_xml_payload(&text) {
        quoted_xml_preview(&text)
    } else {
        text
    }
}

/// [`quote_info_of`] 写不出预览时（如被引用的内容为空或只剩分隔符）按被引用消息的类型 `refer_type` 写的预览：
/// app 消息（49）写「[链接]」，它走到这里时内容只剩分隔符，没有标题和文件名；其他类型写导出给这种消息的文字；
/// 类型不是数字时按 [`quoted_other_preview`]。`content` 是被引用内容的原文（[`quoted_content_of`]）。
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
    let content = element_text(content);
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
/// 图片、转发的聊天记录等也可能带 `<refermsg>`，但不是文字引用；文字里写着的 `<type>57</type>` 也不算（#1549）。
/// 内容是系统消息的也不是（#1638）。
pub fn is_text_quote_message_in(local_type: i64, x: &MsgXml<'_>) -> bool {
    if is_listed_type(local_type)
        || super::appmsg::is_non_app_type(local_type)
        || x.readable_system_once(local_type)
    {
        return false;
    }
    local_type == 244_813_135_921 || x.app_type_twice() == "57"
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

    /// 回复自己的标题是消息的文字，第一行像发送者行（如 `PS:`）时也保留（#656）。
    #[test]
    fn a_reply_title_keeps_its_first_line() {
        let xml = "<msg><appmsg><title>PS:\nsee you</title><type>57</type><refermsg><type>1</type>\
                   <displayname>Bob</displayname><content>hi there</content><svrid>123</svrid></refermsg></appmsg></msg>";
        let d = MsgXml::new(xml).quoted_display().cloned().unwrap();
        assert_eq!(d.reply_text, "PS:\nsee you");
        assert_eq!(
            parse_message_content(xml, 244_813_135_921, None, None, None),
            Some("PS:\nsee you[引用 Bob：hi there]".into())
        );
        assert_eq!(weflow_native::quote::reply_text(xml), "PS:\nsee you");
    }

    #[test]
    fn quoted_reply_text() {
        let xml = "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>1</type><displayname>Bob</displayname><content>hi there</content><svrid>123</svrid></refermsg></appmsg></msg>";
        let d = MsgXml::new(xml).quoted_display().cloned().unwrap();
        assert_eq!(build_quoted_reply_text(&d), "ok[引用 Bob：hi there]");
        assert_eq!(
            MsgXml::new(xml).reply_to_message_id(49).as_deref(),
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
            assert_eq!(x.reply_to_message_id(49).as_deref(), Some("7"), "{refer}");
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

        /// 任意被引用的内容（不论类型，标签不配对的 XML 也一样，只要标题自己不是 XML）都有预览；
        /// 除了就是文字的（类型 1，以及系统消息的提示），预览不是 XML。
        #[test]
        fn any_quote_has_a_preview_that_is_not_xml(
            ty in proptest::sample::select(
                &["1", "3", "34", "42", "43", "47", "48", "49", "50", "57", "10000", "10002", "x", ""][..]
            ),
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "<msg>", "</msg>", "<appmsg>", "</appmsg>", "<title>t</title>", "<title/>", "</title>", "<type>6</type>",
                    "<type>57</type>", "<img md5=\"a\"/>", "<emoji/>", "<?xml version=\"1.0\"?>", "wxid_abcd:\n", "-", "：", " ",
                    "hi", "中", "&", "<sysmsg type=\"revokemsg\">", "</sysmsg>", "<voipmsg type=\"x\">", "</voipmsg>",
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
            if !matches!(ty, "1" | "10000" | "10002") {
                proptest::prop_assert!(!looks_like_xml_payload(&d.quoted_preview), "{} from {}", d.quoted_preview, xml);
            }
        }

        /// 任意文字中表示空白的数字实体（`&` 可以多转义一层）换成的结果与正则换成的相同，其他文字不动。
        #[test]
        fn any_white_space_reference_becomes_a_space(
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "&#x0A;", "&#x0a;", "&#X0D;", "&#10;", "&#13;", "&#9;", "&#x09;", "&#32;", "&#x20;", "&#65;", "&#",
                    "&", "#", ";", "10;", "x0A;", "中", "a", "&amp;", "amp;",
                ][..]),
                0..16,
            ),
        ) {
            let text = pieces.concat();
            let re = regex::Regex::new(r"&(?:amp;)?(?i:#(?:x0a|10|x0d|13|x09|9|x20|32);)").unwrap();
            proptest::prop_assert_eq!(white_space_references_as_spaces(&text), re.replace_all(&text, " "));
        }
    }

    /// `<refermsg>` 块 `refer` 中被引用的文字。
    fn preferred(refer: &str) -> String {
        extract_preferred_quoted_text(refer, &refer_fields(refer))
    }

    #[test]
    fn partial_quote_uses_indexes() {
        let xml = "<refermsg><type>1</type><content>abcdefg</content><startindex>1</startindex><endindex>3</endindex></refermsg>";
        assert_eq!(preferred(xml), "bcd");
    }

    #[test]
    fn partial_quote_between_start_and_end_characters() {
        let quote = |content: &str, start: &str, end: &str| {
            preferred(&format!(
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

    /// 被引用的消息原样放着、它又是一条回复时，回复写的类型、发送者和服务器 ID 是它自己的 `<refermsg>` 的，
    /// 没有就没有，不取更里面一层的（#1627）。
    #[test]
    fn the_quoted_message_is_named_by_the_reply_s_own_refermsg() {
        let inner = "<refermsg><type>1</type><svrid>99</svrid><fromusr>wxid_x</fromusr><chatusr>wxid_x</chatusr>\
                     <displayname>X</displayname><content>更早</content><selectedcontent>更</selectedcontent></refermsg>";
        let quoted =
            format!("<msg><appmsg><title>原文</title><type>57</type>{inner}</appmsg></msg>");
        for content in [
            quoted.clone(),
            format!("<![CDATA[{quoted}]]>"),
            samples::Form::Named.write(&quoted),
        ] {
            let reply = |before: &str, after: &str| {
                format!(
                    "<msg><appmsg><title>好</title><type>57</type><refermsg>{before}<content>{content}</content>{after}\
                     </refermsg></appmsg></msg>"
                )
            };
            let xml = reply("<type>49</type>", "");
            let x = MsgXml::new(&xml);
            let info = x.quote_twice();
            assert_eq!(info.quote_type.as_deref(), Some("49"), "{xml}");
            assert_eq!((&info.sender, &info.svrid), (&None, &None), "{xml}");
            assert_eq!(x.reply_to_message_id(49), None, "{xml}");
            assert_eq!(x.quoted_sender_username(), None, "{xml}");
            assert_eq!(info.content.as_deref(), Some("原文"), "{xml}");
            // 写在内容后面的也是它自己的
            let xml = reply(
                "",
                "<type>49</type><svrid>7</svrid><chatusr>wxid_b</chatusr><displayname>B</displayname>",
            );
            let x = MsgXml::new(&xml);
            let info = x.quote_twice();
            assert_eq!(info.sender.as_deref(), Some("B"), "{xml}");
            assert_eq!(info.svrid.as_deref(), Some("7"), "{xml}");
            assert_eq!(
                x.quoted_sender_username().as_deref(),
                Some("wxid_b"),
                "{xml}"
            );
        }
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

    /// 转义一次的 `xml`。
    fn escaped(xml: &str) -> String {
        xml.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// 被引用的文字里写着标签时仍是文字，实体解码一次；选了其中一部分的也一样（#1556）。
    #[test]
    fn quoted_text_that_mentions_tags_is_text() {
        for refer_type in ["1", "99", "x"] {
            for said in [
                "a <b> &lt;",
                "写 </content> 就行",
                "写 </refermsg> 就行",
                "在 <svrid>7</svrid> 里",
                "<type>6</type> 和 <displayname>C</displayname>",
                "见 <summary>摘要</summary>",
            ] {
                let refer = format!(
                    "<type>{refer_type}</type><content>{}</content><displayname>Bob</displayname>",
                    escaped(said)
                );
                assert_eq!(quoted(&refer), (said.into(), Some("Bob".into())), "{refer}");
            }
        }
        let text = |refer: &str| quoted(&format!("<type>1</type>{refer}")).0;
        // 选中的一部分：按开始和结束的文字，或者写在 `<refermsg>`、msgsource 里
        assert_eq!(
            text(
                "<content>x &lt;b&gt; &amp;lt; y</content><partialtext><start>&lt;</start><end>&amp;lt;</end></partialtext>"
            ),
            "<b> &lt;"
        );
        assert_eq!(
            text("<content>a &lt;b&gt;</content><excerpt>&lt;b&gt; &amp;amp;</excerpt>"),
            "<b> &amp;"
        );
        assert_eq!(
            text(&format!(
                "<content>a &lt;b&gt;</content><msgsource>{}</msgsource>",
                escaped(
                    "<msgsource><selectedcontent>&lt;b&gt; &amp;amp;</selectedcontent></msgsource>"
                )
            )),
            "<b> &amp;"
        );
        assert_eq!(
            text(&format!(
                "<content>甲乙丙丁</content><msgsource>{}</msgsource>",
                escaped("<msgsource><startindex>1</startindex><endindex>2</endindex></msgsource>")
            )),
            "乙丙"
        );
    }

    /// 被引用的是文字时预览就是那段文字，不论它以什么标签开头、`<content>` 怎样写，聊天窗口和导出相同；
    /// 选了其中一部分的写那一部分。图片等同样只看类型；没有类型或类型不认识的才看内容（#1594）。
    #[test]
    fn a_quoted_text_is_text_whatever_it_starts_with() {
        for said in [
            "<sysmsg> 是什么",
            "<sysmsg type=\"x\"><title>t</title></sysmsg>",
            "<msg> 是什么",
            "<msg><img aeskey=\"",
            "<msg><appmsg><title>t</title><type>6</type></appmsg></msg>",
            "<img> 是什么",
            "<?xml version=\"1.0\"?>",
            "<appmsg>",
            "<emoji>",
            "<voicemsg>",
            "<videomsg>",
        ] {
            for content in [
                escaped(said),
                format!("wxid_bob:\n{}", escaped(said)),
                format!("<![CDATA[{said}]]>"),
            ] {
                let refer = format!("<type>1</type><content>{content}</content>");
                assert_eq!(quoted(&refer).0, said, "{refer}");
                let xml = format!(
                    "<msg><appmsg><title>ok</title><type>57</type><refermsg>{refer}</refermsg></appmsg></msg>"
                );
                let export = parse_message_content(&xml, 244_813_135_921, None, None, None);
                assert_eq!(export, Some(format!("ok[引用 {said}]")), "{refer}");
            }
            let part = format!(
                "<type>1</type><content>说 {0}</content><excerpt>{0}</excerpt>",
                escaped(said)
            );
            assert_eq!(quoted(&part).0, said, "{part}");
        }
        let content = escaped("<sysmsg> 是什么");
        for (refer_type, want) in [
            ("<type>3</type>", "[图片]"),
            ("<type>34</type>", "[语音消息]"),
            ("<type>42</type>", "[名片]"),
            ("<type>66</type>", "[名片]"),
            ("<type>67</type>", "[名片]"),
            ("<type>43</type>", "[视频]"),
            ("<type>47</type>", "[表情]"),
            ("<type>48</type>", "[位置]"),
            ("<type>10000</type>", "是什么"),
            ("<type>49</type>", "是什么"),
            ("<type>99</type>", "是什么"),
            ("<type>x</type>", "是什么"),
            ("", "是什么"),
        ] {
            let refer = format!("{refer_type}<content>{content}</content>");
            assert_eq!(quoted(&refer).0, want, "{refer}");
        }
        for refer_type in ["<type>99</type>", "<type>x</type>", ""] {
            let content = escaped("<img> 是什么");
            let refer = format!("{refer_type}<content>{content}</content>");
            assert_eq!(quoted(&refer).0, "[图片]", "{refer}");
        }
    }

    /// 被引用的是系统消息时写它的提示，纯文字的提示以什么标签开头都是文字（#1638）。
    #[test]
    fn a_quoted_notice_is_text_whatever_it_starts_with() {
        for said in [
            "<img> 领取了你的红包",
            "<msg> 加入了群聊",
            "<appmsg 的\"邀请你加入了群聊",
            "<emoji> 撤回了一条消息",
            "<b> 加入了群聊",
        ] {
            for refer_type in ["10000", "10002"] {
                for content in [escaped(said), format!("1@chatroom:\n{}", escaped(said))] {
                    let refer = format!("<type>{refer_type}</type><content>{content}</content>");
                    assert_eq!(quoted(&refer).0, said, "{refer}");
                }
            }
        }
        // 与系统消息自己的文字一样读：`<plain>`，名字里写着的元素不算
        for (notice, said) in [
            (
                "<sysmsg type=\"x\"><plain>p</plain><title>t</title></sysmsg>",
                "p",
            ),
            (
                "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg><![CDATA[\"<content>x</content>\" 撤回了一条消息]]>\
                 </replacemsg></revokemsg></sysmsg>",
                "\"<content>x</content>\" 撤回了一条消息",
            ),
        ] {
            for refer_type in ["<type>10002</type>", "<type>99</type>", ""] {
                let refer = format!("{refer_type}<content>{}</content>", escaped(notice));
                assert_eq!(quoted(&refer).0, said, "{refer}");
            }
        }
    }

    /// 被引用的是通话时写通话的文字，不写它的 XML；截短的、没有内容的写「[通话]」，纯文字的就是它（#1638）。
    #[test]
    fn a_quoted_call_is_previewed_as_a_call() {
        let call =
            "<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[通话时长 01:23]]></msg>\
                    <room_type>1</room_type></VoIPBubbleMsg></voipmsg>";
        for (content, said) in [
            (escaped(call), "[语音通话] 01:23"),
            (format!("wxid_bob:\n{}", escaped(call)), "[语音通话] 01:23"),
            (call.to_string(), "[语音通话] 01:23"),
            (
                escaped(&format!("<?xml version=\"1.0\"?>{call}")),
                "[语音通话] 01:23",
            ),
            (
                escaped("<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[通话"),
                "[通话]",
            ),
            (String::new(), "[通话]"),
            ("通话时长 01:23".into(), "通话时长 01:23"),
        ] {
            let refer = format!("<type>50</type><content>{content}</content>");
            assert_eq!(quoted(&refer).0, said, "{refer}");
        }
    }

    /// 被引用的是 XML 时标题里写着的标签是文字，实体解码一次；里面再引用的消息不算（#1556）。
    #[test]
    fn a_quoted_message_whose_title_mentions_tags_is_previewed_by_its_title() {
        let app = |title: &str, rest: &str| {
            format!("<msg><appmsg><title>{title}</title>{rest}</appmsg></msg>")
        };
        for (title, said) in [
            ("写 &lt;/title&gt; 就行", "写 </title> 就行"),
            ("&lt;type&gt;6&lt;/type&gt;", "<type>6</type>"),
            ("&lt;img&gt; 是什么", "<img> 是什么"),
            ("&lt;a&gt; &amp;lt;b", "<a> &lt;b"),
            ("<![CDATA[A &amp; <b>]]>", "A &amp; <b>"),
        ] {
            for (xml, want) in [
                (app(title, "<type>5</type>"), said.to_string()),
                (app(title, "<type>6</type>"), format!("[文件] {said}")),
                (
                    app(
                        title,
                        &format!(
                            "<type>57</type><refermsg><type>49</type><content>{}</content></refermsg>",
                            escaped(&app("里面", "<type>6</type>"))
                        ),
                    ),
                    said.to_string(),
                ),
            ] {
                for refer_type in ["49", "99", "x"] {
                    for content in [
                        escaped(&xml),
                        format!("wxid_bob:\n{}", escaped(&xml)),
                        // 被引用的消息自己整条转义过
                        escaped(&escaped(&xml)),
                    ] {
                        let refer =
                            format!("<type>{refer_type}</type><content>{content}</content>");
                        assert_eq!(quoted(&refer).0, want, "{refer}");
                    }
                }
            }
        }
    }

    /// 微信截短的被引用内容没有结尾，仍按 XML 读（#1556）。
    #[test]
    fn a_quoted_message_cut_short_is_read_as_xml() {
        for (refer_type, xml, want) in [
            (
                "49",
                "<msg><appmsg><title>长文章</title><type>5</ty",
                "长文章",
            ),
            ("99", "<msg><img aeskey=\"", "[图片]"),
            (
                "10002",
                "<sysmsg type=\"revokemsg\"><revokemsg><content>\"Bob\" 撤回了一条消息",
                "\"Bob\" 撤回了一条消息",
            ),
            (
                "10000",
                "<?xml version=\"1.0\"?><sysmsg><title>群公告</title><x",
                "群公告",
            ),
        ] {
            let content = escaped(xml);
            for content in [content.clone(), format!("wxid_bob:\n{content}")] {
                let refer = format!("<type>{refer_type}</type><content>{content}</content>");
                assert_eq!(quoted(&refer).0, want, "{refer}");
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意文字被引用后，预览是清理过的原文；写出的标签和实体都在，以标签开头的也一样（#1594）。
        /// 文字以「中」或标签开头，不会是空的。
        #[test]
        fn any_quoted_text_is_previewed_as_it_was_said(
            said in "(中|<sysmsg|<msg>|<img|<\\?xml|<appmsg>|<emoji|<voicemsg|<videomsg|</msg>|<b>)\
                     ([a-z&;<>/ ]|&lt;|&gt;|&amp;|</content>|</refermsg>|<type>6</type>|<msg>|</sysmsg>|\\n){0,12}",
        ) {
            let want = clean_quoted_text(&said);
            for source in ["", "<msgsource>&lt;msgsource&gt;&lt;/msgsource&gt;</msgsource>"] {
                let refer = format!("<type>1</type><content>{}</content>{source}", escaped(&said));
                proptest::prop_assert_eq!(&quoted(&refer).0, &want, "{}", refer);
            }
        }
    }
}
