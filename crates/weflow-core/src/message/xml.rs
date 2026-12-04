//! 读取微信的 XML：正则的缓存、标签和属性的值、解析过的 `<msg>`、发送者前缀，以及被引用内容中可能带的 wxid。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use regex::Regex;

use super::cdata::cdata_as_text_outside;
use super::quote::QuoteInfo;
use super::quote::QuotedDisplay;
use super::quote::{format_quoted_reference_preview, quote_info_of, refer_fields, refermsg_xml};
use super::row::unsigned_token;
use super::system::has_sysmsg;

thread_local! {
    static RX_CACHE: RefCell<HashMap<String, Rc<Regex>>> = RefCell::new(HashMap::new());
}

/// 编译正则并缓存。这里的模式都是固定的或经过转义的，编译失败就是 bug。
///
/// 缓存交出共享的 `Rc<Regex>`：`Regex::clone` 会给克隆出的正则一个全新的（冷的）搜索缓存，
/// 用克隆时每次调用都要重新构建惰性 DFA，这会占去导出的大部分时间。
///
/// # Panics
///
/// `pattern` 不是合法的正则时。
pub fn rx(pattern: &str) -> Rc<Regex> {
    RX_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(found) = cache.get(pattern) {
            return found.clone();
        }
        let compiled =
            Rc::new(Regex::new(pattern).unwrap_or_else(|e| panic!("bad regex {pattern}: {e}")));
        cache.insert(pattern.to_string(), compiled.clone());
        compiled
    })
}

/// `xml` 中第一个 `<tag>` 里的原始内容，标签不区分大小写。
fn tag_inside<'x>(xml: &'x str, tag: &str) -> Option<&'x str> {
    if tag.is_ascii() {
        crate::xml::tag_inner(xml, tag)
    } else {
        let re = rx(&format!(r"(?is)<{0}>(.*?)</{0}>", regex::escape(tag)));
        re.captures(xml)
            .map(|c| c.get(1).map_or("", |m| m.as_str()))
    }
}

/// `xml` 中第一个 `<tag>` 里的内容，去掉首尾空白和 CDATA 标记，实体保持原样。用于本身是 XML 的值（引用的
/// `<content>`、`<recorditem>`），由读它的地方解码；给人读的文字用 [`xml_text`]。
pub fn extract_xml_value(xml: &str, tag: &str) -> String {
    tag_inside(xml, tag).map_or_else(String::new, strip_cdata)
}

/// `xml` 中第一个 `<tag>` 给人读的文字（#1199）：去掉首尾空白，
/// CDATA 之外的实体解码一次（[`decode_text_entities`]），CDATA 里的文字原样保留。
pub(crate) fn xml_text(xml: &str, tag: &str) -> String {
    let Some(inside) = tag_inside(xml, tag) else {
        return String::new();
    };
    let mut text = String::with_capacity(inside.len());
    let mut rest = inside;
    while let Some(open) = rest.find("<![CDATA[") {
        text.push_str(&decode_text_entities(&rest[..open].replace("]]>", "")));
        let body = &rest[open + "<![CDATA[".len()..];
        let (cdata, after) = body.split_once("]]>").unwrap_or((body, ""));
        text.push_str(cdata);
        rest = after;
    }
    text.push_str(&decode_text_entities(&rest.replace("]]>", "")));
    text.trim().to_string()
}

/// 一遍解码 XML 文字中的实体，解码得到的内容不再参与解码（`&amp;lt;` 得到 `&lt;`）：包括
/// [`crate::xml::decode_entities`] 认识的实体和数字实体（`&#233;`、`&#xE9;`）。`&` 后面的其他内容原样保留。
pub(crate) fn decode_text_entities(s: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    // 两种实体中最长的是 `&#x10FFFF;`
    const LONGEST: usize = 9;
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let end = after.as_bytes()[..after.len().min(LONGEST)]
            .iter()
            .position(|&b| b == b';');
        let decoded = end.and_then(|end| {
            let name = &after[..end];
            match name.strip_prefix('#') {
                Some(number) => match number.strip_prefix(['x', 'X']) {
                    Some(hex) if hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                        u32::from_str_radix(hex, 16).ok()
                    }
                    Some(_) => None,
                    None if number.bytes().all(|b| b.is_ascii_digit()) => number.parse().ok(),
                    None => None,
                }
                .and_then(char::from_u32),
                // 认识的名字解码成对应的一个字符，其他的保持原样
                None => match crate::xml::decode_entities(&rest[amp..amp + end + 2]) {
                    Cow::Owned(c) if c.chars().count() == 1 => c.chars().next(),
                    _ => None,
                },
            }
            .map(|c| (c, end))
        });
        rest = match decoded {
            Some((c, end)) => {
                out.push(c);
                &after[end + 1..]
            }
            None => {
                out.push('&');
                after
            }
        };
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// 相当于 `c.replace("<![CDATA[", "").replace("]]>", "").trim()`，没有要去掉的标记时省去中间的复制。
pub(super) fn strip_cdata(c: &str) -> String {
    use crate::xml::replace_cow;
    use std::borrow::Cow;
    replace_cow(replace_cow(Cow::Borrowed(c), "<![CDATA[", ""), "]]>", "")
        .trim()
        .to_string()
}

/// `xml` 中 `<tag>` 的属性 `attr`（[`crate::xml::exact_attribute`]），解码成给人读的文字：实体解码一次（#1199）；
/// 没有时为空字符串。
pub(crate) fn xml_attr_text(xml: &str, tag: &str, attr: &str) -> String {
    let raw = crate::xml::exact_attribute(xml, tag, attr).unwrap_or_default();
    decode_text_entities(raw).into_owned()
}

/// `<tag>` 的一项：属性 `name` 的文字（[`xml_attr_text`]），没有或为空时取 `<name>` 元素的（[`xml_text`]）；
/// 都没有时为空字符串。
pub(crate) fn xml_attr_or_text(xml: &str, tag: &str, name: &str) -> String {
    let attribute = xml_attr_text(xml, tag, name);
    if attribute.is_empty() {
        xml_text(xml, name)
    } else {
        attribute
    }
}

/// `xml` 中 `<tag>` 的属性 `attr` 的原文（[`crate::xml::exact_attribute`]），实体保持原样；没有时为空字符串。
pub(crate) fn extract_xml_attribute(xml: &str, tag: &str, attr: &str) -> String {
    crate::xml::exact_attribute(xml, tag, attr)
        .unwrap_or_default()
        .to_string()
}

/// 解码 `text` 中的实体，规则见 [`crate::xml::decode_entities`]。
pub(crate) fn decode_html_entities(text: &str) -> String {
    decode_html_entities_cow(text).into_owned()
}

/// 没有 `&` 时不复制的 [`decode_html_entities`]。
pub(super) fn decode_html_entities_cow(text: &str) -> std::borrow::Cow<'_, str> {
    crate::xml::decode_entities(text)
}

/// 规范化消息内容：整条转义过的 XML 解开一层，见 [`unescape_whole`]。
pub(super) fn normalize_app_message_content(content: &str) -> String {
    unescape_whole(content).into_owned()
}

/// 整条是转义过的 XML（去掉发送者之后以 `&lt;` 开头、以 `&gt;` 结尾）的 `content` 解开这一层，其他的原样返回。
/// 每个实体只解码一次：其中的 `&amp;quot;` 得到 `&quot;`，不会在属性中间变成裸的 `"`（#922）。
///
/// 没有转义的 XML 不解开，其中的实体属于它的文字：`<title>` 等由 [`xml_text`] 解码；本身又是 XML 的值（引用的
/// `<content>`、`<recorditem>`）由读它的地方解开它自己的一层（#1556）。解开的结果不再是整条转义过的，
/// 所以再求一次不变。
pub(crate) fn unescape_whole(content: &str) -> std::borrow::Cow<'_, str> {
    let own = content[sender_prefix_len(content)..].trim();
    if own.starts_with("&lt;") && own.ends_with("&gt;") {
        crate::xml::decode_entities(content)
    } else {
        std::borrow::Cow::Borrowed(content)
    }
}

/// `content` 规范化（[`unescape_whole`]）之后是否可能含有 `word`。规范化把每个实体换成 `<>&"'`
/// 中的一个，所以结果中不含这几个字符的一段在 `content` 里原样存在：`word` 不含这几个字符时，在规范化之前搜一遍
/// `content` 就能排除。
fn normalized_may_contain(content: &str, word: &str) -> bool {
    debug_assert!(!word.contains(['<', '>', '&', '"', '\'']));
    content.contains(word)
}

/// 一条消息的 XML：几个函数都要从内容求出的几项（规范化后的文字、消息自己的部分、`<appmsg>` 类型、是否为系统消息、
/// 引用）在第一次被问到时求出，之后共用。消息自己的各项都从它自己的 XML（[`own`](Self::own)）中读，
/// 引用从 CDATA 换成文字的内容（`markup`）中读。
pub struct MsgXml<'a> {
    content: &'a str,
    once: std::cell::OnceCell<std::borrow::Cow<'a, str>>,
    /// CDATA 换成文字的内容；与 `once` 相同时为 `None`。
    markup: std::cell::OnceCell<Option<String>>,
    /// 消息自己的 XML；与 `markup` 相同时为 `None`。
    own: std::cell::OnceCell<Option<String>>,
    /// 是否带自己的 `<sysmsg>`（[`has_sysmsg`]）。
    sysmsg: std::cell::OnceCell<bool>,
    app_type: std::cell::OnceCell<String>,
    /// `<refermsg>` 块。
    refer: std::cell::OnceCell<Option<String>>,
    quote: std::cell::OnceCell<QuoteInfo>,
    display: std::cell::OnceCell<Option<QuotedDisplay>>,
}

/// 只显示内容的长度，不显示消息本身。
impl std::fmt::Debug for MsgXml<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MsgXml")
            .field("content_len", &self.content.len())
            .finish_non_exhaustive()
    }
}

impl<'a> MsgXml<'a> {
    /// 消息内容 `content` 的 XML，各项在用到时才求出。
    pub fn new(content: &'a str) -> Self {
        Self {
            content,
            once: Default::default(),
            markup: Default::default(),
            own: Default::default(),
            sysmsg: Default::default(),
            app_type: Default::default(),
            refer: Default::default(),
            quote: Default::default(),
            display: Default::default(),
        }
    }

    /// 导出读取的消息的 XML：`<appmsg>` 类型不为空时，直接用读取时求出的
    /// [`ExportMsg::xml_type`](super::ExportMsg::xml_type)，各格式和各函数不再重新求。
    pub fn of_export(msg: &'a super::ExportMsg) -> Self {
        Self {
            app_type: msg
                .xml_type
                .clone()
                .map(std::cell::OnceCell::from)
                .unwrap_or_default(),
            ..Self::new(&msg.content)
        }
    }

    /// 保存的原始内容。
    pub fn content(&self) -> &'a str {
        self.content
    }

    /// 规范化的内容（[`unescape_whole`]）。
    pub fn once(&self) -> &str {
        self.once.get_or_init(|| unescape_whole(self.content))
    }

    /// 规范化的内容，CDATA 换成文字（[`cdata_as_text_outside`]），标题等文字里写着的元素就不会被找到（#1647）；
    /// 它带着的别的消息（[`OTHER_MESSAGES`]）原样留下。
    pub(super) fn markup(&self) -> &str {
        let once = self.once();
        self.markup
            .get_or_init(|| match cdata_as_text_outside(once, &OTHER_MESSAGES) {
                std::borrow::Cow::Borrowed(_) => None,
                std::borrow::Cow::Owned(markup) => Some(markup),
            })
            .as_deref()
            .unwrap_or(once)
    }

    /// 消息自己的 XML（[`own_xml`]）：消息的各项都从这里读，不会取到它带着的别的消息的（#1627），
    /// 也不会取到 CDATA 里写着的。
    pub(crate) fn own(&self) -> &str {
        let markup = self.markup();
        self.own
            .get_or_init(|| match own_xml(markup) {
                std::borrow::Cow::Borrowed(_) => None,
                std::borrow::Cow::Owned(own) => Some(own),
            })
            .as_deref()
            .unwrap_or(markup)
    }

    /// 消息自己的 `<appmsg><type>`（[`app_type_in`]）。
    pub(crate) fn app_type_twice(&self) -> &str {
        self.app_type.get_or_init(|| app_type_in(self.own()))
    }

    /// 消息是否为文字可读的系统消息：类型是系统消息（[`is_system_type`](super::kind::is_system_type)），
    /// 或者类型不在类型表中（`is_listed_type`）而内容是带自己的 `<sysmsg>` 的 XML（`has_sysmsg`）。
    pub fn readable_system_once(&self, local_type: i64) -> bool {
        super::kind::is_system_type(local_type)
            || (!super::kind::is_listed_type(local_type)
                && *self.sysmsg.get_or_init(|| has_sysmsg(self)))
    }

    /// 消息自己的 `<refermsg>` 块，不是聊天记录的条目里的；原文中没有 `refermsg` 这个词就没有
    /// （见 [`normalized_may_contain`]）。
    fn refer(&self) -> Option<&str> {
        self.refer
            .get_or_init(|| {
                if normalized_may_contain(self.content, "refermsg") {
                    refermsg_xml(&without_records(self.markup()))
                } else {
                    None
                }
            })
            .as_deref()
    }

    /// 消息自己是否有 `<refermsg>`，不看它完不完整；聊天记录的条目里的不算。
    pub(super) fn has_refer(&self) -> bool {
        let has = |xml: &str| xml.contains("<refermsg>");
        has(self.once()) && has(&without_records(self.markup()))
    }

    /// 内容中的引用：被引用的是谁、说了什么。
    pub(super) fn quote_twice(&self) -> &QuoteInfo {
        self.quote
            .get_or_init(|| self.refer().map_or_else(QuoteInfo::empty, quote_info_of))
    }

    /// 内容所回复的消息，用来写回复的文字：回复本身的文字、被引用的人和被引用内容的预览；没有引用时为 `None`。
    pub fn quoted_display(&self) -> Option<&QuotedDisplay> {
        self.display
            .get_or_init(|| {
                let refer = self.refer()?;
                let info = self.quote_twice();
                // 预览不会是空的：`quote_info_of` 写不出时为 `None`，按类型写的预览没有内容时写「[消息]」
                let quoted_preview = info.content.clone().unwrap_or_else(|| {
                    format_quoted_reference_preview(
                        &extract_xml_value(refer, "content"),
                        info.quote_type.as_deref().unwrap_or_default(),
                    )
                });
                Some(QuotedDisplay {
                    reply_text: strip_sender_prefix(&xml_text(self.own(), "title")),
                    quoted_sender: info.sender.clone(),
                    quoted_preview,
                })
            })
            .as_ref()
    }

    /// 消息所回复的消息的服务器 ID（`<svrid>`）；不能回复消息的类型（`can_reply`）没有。
    pub fn reply_to_message_id(&self, local_type: i64) -> Option<String> {
        if !super::appmsg::can_reply(local_type) {
            return None;
        }
        unsigned_token(&extract_xml_value(&refer_fields(self.refer()?), "svrid"))
    }

    /// 内容所引用的消息的发送者 wxid：取 `<chatusr>`，没有时取 `<fromusr>`，`<fromusr>` 是群时为 `None`。
    pub fn quoted_sender_username(&self) -> Option<String> {
        let refer = refer_fields(self.refer()?);
        let chat = extract_xml_value(&refer, "chatusr");
        let from = extract_xml_value(&refer, "fromusr");
        if !chat.trim().is_empty() {
            return Some(chat.trim().to_string());
        }
        if from.trim().ends_with("@chatroom") {
            return None;
        }
        let f = from.trim().to_string();
        if f.is_empty() {
            None
        } else {
            Some(f)
        }
    }
}

/// 去掉群消息开头的发送者（`wxid_xxx:` 和它后面的换行）后的 `content`；`http://` 和 `1:3-1:6` 这样的文字保持原样。
/// 导出和聊天模型共用这一条规则。
pub fn strip_sender_prefix(content: &str) -> String {
    content[sender_prefix_len(content)..].to_string()
}

/// 去掉发送者行后的 `content`（`sender` 发的消息的文字，#656）。只有群里别人发的消息以写着发送者的一行开头，
/// 其他文字的第一行（如 `PS:`）保留。这一行写的是 `sender`，或者发送者就是群本身（导出时没能解析出发送者的行，
/// 发送者记为会话）时去掉。不知道发送者（`None` 或为空）时同 [`strip_sender_prefix`]。
pub fn strip_sender_line(content: &str, sender: Option<&str>) -> String {
    let Some(sender) = sender.map(str::trim).filter(|s| !s.is_empty()) else {
        return strip_sender_prefix(content);
    };
    match sender_prefix(content) {
        Some((name, end)) if name.eq_ignore_ascii_case(sender) || sender.ends_with("@chatroom") => {
            content[end..].to_string()
        }
        _ => content.to_string(),
    }
}

/// [`strip_sender_prefix`] 去掉的发送者前缀的长度，规则见 [`sender_prefix`]；没有前缀时为 0。
pub(super) fn sender_prefix_len(content: &str) -> usize {
    sender_prefix(content).map_or(0, |(_, end)| end)
}

/// [`strip_sender_prefix`] 去掉的发送者前缀中的名字，以及其后文字开始的位置。前缀是开头的空白、名字（字母、数字和
/// `_@-`）和冒号，冒号后面紧跟换行，或者名字以 `wxid_`、`gh_` 开头，而且后面不是 `//`；
/// 相当于 `^\s*([A-Za-z0-9_@-]+):(\r?\n|)` 再加这两个条件。
fn sender_prefix(content: &str) -> Option<(&str, usize)> {
    // 群消息保存为 "wxid:\ntext"（企业微信成员的是 "…@openim:\ntext"）；一行里像 "1:3-1:6" 的是正文本身，
    // 不当作前缀去掉
    let h = content.as_bytes();
    let start = crate::xml::skip_ws(content, 0);
    let name_len = h[start..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'@' | b'-'))
        .count();
    let colon = start + name_len;
    if name_len == 0 || h.get(colon) != Some(&b':') {
        return None;
    }
    let rest = &h[colon + 1..];
    let newline = if rest.starts_with(b"\r\n") {
        2
    } else {
        usize::from(rest.starts_with(b"\n"))
    };
    let end = colon + 1 + newline;
    let name = &content[start..colon];
    let looks_like_id = name.starts_with("wxid_") || name.starts_with("gh_");
    ((newline > 0 || looks_like_id) && !content[end..].starts_with("//")).then_some((name, end))
}

/// 消息自己的 `<appmsg><type>`（先规范化内容），读法见 [`app_type_in`]；没有时为空字符串。
pub(super) fn extract_app_message_type(content: &str) -> String {
    MsgXml::new(content).app_type_twice().to_string()
}

/// 里面是别的消息的元素：回复的 `<refermsg>`、拍一拍的 `<patmsg>` 和聊天记录的 `<recorditem>`。
pub(super) const OTHER_MESSAGES: [&str; 3] = ["refermsg", "patmsg", "recorditem"];

/// 消息自己的 XML：规范化后的 `normalized` 去掉 [`OTHER_MESSAGES`]，它们里面的消息各有自己的 `<type>`（#1241）、
/// `<sysmsg>`（#1571）、标题和地址等（#1627）。
pub(super) fn own_xml(normalized: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let mut own = Cow::Borrowed(normalized);
    for tag in OTHER_MESSAGES {
        let removed = match crate::xml::without_outer_elements(&own, tag) {
            Cow::Owned(removed) => Some(removed),
            Cow::Borrowed(_) => None,
        };
        if let Some(removed) = removed {
            own = Cow::Owned(removed);
        }
    }
    own
}

/// 规范化后的 `normalized` 去掉回复所引用的消息（`<refermsg>`），聊天记录的条目还在。
pub(super) fn without_quoted(normalized: &str) -> std::borrow::Cow<'_, str> {
    crate::xml::without_outer_elements(normalized, "refermsg")
}

/// 规范化后的 `normalized` 去掉聊天记录的条目（`<recorditem>`），所引用的消息还在。
fn without_records(normalized: &str) -> std::borrow::Cow<'_, str> {
    crate::xml::without_outer_elements(normalized, "recorditem")
}

/// 已有消息自己的 XML（[`own_xml`]）`own` 时的 [`extract_app_message_type`]。
fn app_type_in(own: &str) -> String {
    // 相当于 `(?is)<appmsg.*?>(.*?)</appmsg>`，再取其中的 `<type>`，微信写成 CDATA 的也算：先取不在别的元素里的，
    // 「听一听」的分享等在自己的 `<type>` 之前还有别的元素里的 `<type>`；标签不配对时取第一个
    if let Some(c) = crate::xml::element_inner(own, "<appmsg", "</appmsg>") {
        if let Some(t) =
            crate::xml::child_inner(c, "type").or_else(|| crate::xml::tag_inner(c, "type"))
        {
            return strip_cdata(t);
        }
    }
    if !own.contains("<appmsg") && !own.contains("<msg>") {
        return String::new();
    }
    // 正则要有 `<type>` 才能匹配，而只有这几个字母的 ASCII 大小写折叠成它们：图片、语音和表情都没有 `<type>`
    if crate::xml::find_ci(own, 0, "<type>").is_none() {
        return String::new();
    }
    rx(r"(?i)<type>(\d+)</type>")
        .captures(own)
        .map(|c| c[1].to_string())
        .unwrap_or_default()
}

/// `text` 是否像 wxid（不区分大小写）：以 `wxid_` 开头，或者是 `wx` 加至少 4 个字母、数字、`_` 或 `-`。
pub(crate) fn looks_like_wxid(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    if t.is_empty() {
        return false;
    }
    // 相当于 `^wx[a-z0-9_-]{4,}$`
    let wx_id = t.len() >= 6
        && t.starts_with("wx")
        && t.bytes()
            .skip(2)
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'));
    t.starts_with("wxid_") || wx_id
}

/// 清理被引用的文字：去掉 wxid（`wxid_[A-Za-z0-9_-]{3,}`）和开头的分隔符（`^[\s:：\-]+`），
/// 连续的冒号（`[:：]{2,}`）换成 `:`，连续的空白并成一个空格。
pub fn sanitize_quoted_content(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let is_lead = |c: char| c.is_whitespace() || matches!(c, ':' | '：' | '-');
    let without_ids = remove_wxids(content);
    let collapsed = collapse_colon_runs(without_ids.trim_start_matches(is_lead));
    // `\s` 和 `split_whitespace` 都按 Unicode 的 White_Space
    let words: Vec<&str> = collapsed
        .trim_start_matches(is_lead)
        .split_whitespace()
        .collect();
    words.join(" ")
}

/// 从左到右去掉 `s` 中的 `wxid_[A-Za-z0-9_-]{3,}`。
fn remove_wxids(s: &str) -> std::borrow::Cow<'_, str> {
    let h = s.as_bytes();
    let mut out = String::new();
    let (mut kept, mut from) = (0, 0);
    while let Some(rel) = memchr::memmem::find(&h[from..], b"wxid_") {
        let at = from + rel;
        let tail = h[at + 5..]
            .iter()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            .count();
        if tail >= 3 {
            out.push_str(&s[kept..at]);
            kept = at + 5 + tail;
            from = kept;
        } else {
            from = at + 1;
        }
    }
    if kept == 0 {
        return std::borrow::Cow::Borrowed(s);
    }
    out.push_str(&s[kept..]);
    std::borrow::Cow::Owned(out)
}

/// 把 `s` 中的 `[:：]{2,}` 换成 `:`。
fn collapse_colon_runs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if !matches!(c, ':' | '：') {
            out.push(c);
            continue;
        }
        let mut run = 1;
        while chars.next_if(|n| matches!(n, ':' | '：')).is_some() {
            run += 1;
        }
        out.push(if run >= 2 { ':' } else { c });
    }
    out
}

fn is_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// 相当于 `([a-f0-9]{min,max})(?![a-f0-9])`：在第一段长度至少为 `min` 的十六进制中，
/// 取末尾最多 `max` 个字符，即带前瞻的正则匹配到的部分。
pub(super) fn last_hex_token(text: &str, min: usize, max: usize) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if is_hex(chars[i]) {
            let start = i;
            while i < chars.len() && is_hex(chars[i]) {
                i += 1;
            }
            let len = i - start;
            if len >= min {
                let take = len.min(max);
                return Some(chars[i - take..i].iter().collect());
            }
        } else {
            i += 1;
        }
    }
    None
}

/// 性质测试用的文字，以及它们在 XML 中的写法。
#[cfg(test)]
pub(crate) mod samples {
    use std::collections::HashMap;

    use proptest::prelude::*;

    /// 由字母、数字、中文、表情符号、空白、标点，以及像实体、标签和 CDATA 的片段组成的文字，首尾没有空白，
    /// 不含 `]]>`。
    pub(crate) fn text() -> impl Strategy<Value = String> {
        const PIECES: &[&str] = &[
            "a", "Bc", "7", " ", "\u{3000}", "中文", "é", "🙂", "&", "&amp;", "amp;", "&lt;",
            "&gt;", "&#65;", "#", ";", "<", "<b", "b>", "\"", "'", "]", "]]", "/", "-", "_", ".",
            "，", "（x）", "@", "%41", "$",
        ];
        prop::collection::vec(prop::sample::select(PIECES), 0..12)
            .prop_map(|pieces| pieces.concat().trim().to_string())
    }

    /// 文字在 XML 中的一种写法。
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Form {
        /// 特殊字符写成有名字的实体（`&amp;`）。
        Named,
        /// 特殊字符写成十进制的数字实体（`&#38;`）。
        Decimal,
        /// 特殊字符写成十六进制的数字实体（`&#x26;`）。
        Hex,
        /// 整段放在 CDATA 里。
        Cdata,
    }

    impl Form {
        /// 按这种写法写出 `text`；`text` 含 `]]>` 时不能用 [`Form::Cdata`]。
        pub(crate) fn write(self, text: &str) -> String {
            if self == Self::Cdata {
                return format!("<![CDATA[{text}]]>");
            }
            text.chars()
                .map(|c| {
                    let name = match c {
                        '&' => "amp",
                        '<' => "lt",
                        '>' => "gt",
                        '"' => "quot",
                        '\'' => "apos",
                        _ => return c.to_string(),
                    };
                    match self {
                        Self::Decimal => format!("&#{};", u32::from(c)),
                        Self::Hex => format!("&#x{:X};", u32::from(c)),
                        Self::Named | Self::Cdata => format!("&{name};"),
                    }
                })
                .collect()
        }
    }

    /// 元素里的文字可以用的写法。
    pub(crate) fn form() -> impl Strategy<Value = Form> {
        prop::sample::select(&[Form::Named, Form::Decimal, Form::Hex, Form::Cdata][..])
    }

    /// 属性里的文字可以用的写法。
    pub(crate) fn attribute_form() -> impl Strategy<Value = Form> {
        prop::sample::select(&[Form::Named, Form::Decimal, Form::Hex][..])
    }

    /// 一个属性的写法。
    #[derive(Clone, Copy, Debug)]
    struct AttributeStyle {
        /// 包着值的引号。
        quote: char,
        /// 没有时只转义 XML 要求转义的 `&`、`<` 和包着值的那种引号，另一种引号和 `>` 原样写。
        form: Option<Form>,
        /// 等号的写法。
        equals: &'static str,
    }

    impl AttributeStyle {
        /// 按这种写法写出值为 `text` 的属性 `name`，前面带空白。
        fn write(self, name: &str, text: &str) -> String {
            let Self {
                quote,
                form,
                equals,
            } = self;
            let value: String = match form {
                Some(form) => form.write(text),
                None => text
                    .chars()
                    .map(|c| match c {
                        '&' | '<' => Form::Named.write(&c.to_string()),
                        c if c == quote => Form::Named.write(&c.to_string()),
                        c => c.to_string(),
                    })
                    .collect(),
            };
            format!(" {name}{equals}{quote}{value}{quote}")
        }
    }

    /// 任意一种属性的写法。
    fn attribute_style() -> impl Strategy<Value = AttributeStyle> {
        (
            prop::sample::select(&['"', '\''][..]),
            prop::option::of(attribute_form()),
            prop::sample::select(&["=", " = ", "\n="][..]),
        )
            .prop_map(|(quote, form, equals)| AttributeStyle {
                quote,
                form,
                equals,
            })
    }

    /// 名字和值（由各自的策略给出）如 `fields` 的各个属性，按任意顺序、任意写法写出：每个属性的值，
    /// 以及前面都带空白的各个属性的 XML。
    pub(crate) fn attributes(
        fields: Vec<(&'static str, BoxedStrategy<String>)>,
    ) -> impl Strategy<Value = (HashMap<&'static str, String>, String)> {
        fields
            .into_iter()
            .map(|(name, value)| (Just(name), value, attribute_style()))
            .collect::<Vec<_>>()
            .prop_shuffle()
            .prop_map(|written| {
                let xml = written
                    .iter()
                    .map(|(name, value, style)| style.write(name, value))
                    .collect();
                let said = written
                    .into_iter()
                    .map(|(name, value, _)| (name, value))
                    .collect();
                (said, xml)
            })
    }

    /// 属性的值：[`text`]，后面可能接着看起来像另一个属性的文字。
    pub(crate) fn attribute_text() -> BoxedStrategy<String> {
        (
            text(),
            prop::sample::select(&["", " md5=\"x\"", " label='x'", " nickname=x", " y=\"9\""][..]),
        )
            .prop_map(|(text, look)| format!("{text}{look}").trim().to_string())
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::emoji::extract_loose_hex_md5;
    use crate::message::media::{dat_name_in_packed_info, normalize_image_dat_name_token};

    /// 类型不在类型表中的消息 `content` 是否为可读的系统消息。
    fn is_readable_system_message(content: &str) -> bool {
        MsgXml::new(content).readable_system_once(0)
    }

    #[test]
    fn xml_value_strips_cdata() {
        let xml = "<msg><title><![CDATA[ hello ]]></title></msg>";
        assert_eq!(extract_xml_value(xml, "title"), "hello");
        assert_eq!(
            extract_xml_attribute(
                r#"<location x="1.5" y="2" poiname="P"/>"#,
                "location",
                "poiname"
            ),
            "P"
        );
    }

    /// 给人读的文字只在 CDATA 之外解码一次实体（#1199）。
    #[test]
    fn xml_text_decodes_entities_once_outside_cdata() {
        for (inside, want) in [
            ("A &amp; B", "A & B"),
            ("&amp;amp; &amp;lt;", "&amp; &lt;"),
            ("Caf&#233; &#xE9;&#XE9;", "Café éé"),
            ("&lt;b&gt; &quot;q&quot; &apos;", "<b> \"q\" '"),
            ("&#xZZ; &#; &nbsp; & a;b", "&#xZZ; &#; &nbsp; & a;b"),
            ("&#1114112; &#55296;", "&#1114112; &#55296;"),
            (" <![CDATA[ a &amp; b ]]> ", "a &amp; b"),
            ("x &amp; <![CDATA[&amp;]]> &amp; y", "x & &amp; & y"),
            ("中&amp;文", "中&文"),
        ] {
            let xml = format!("<msg><title>{inside}</title></msg>");
            assert_eq!(xml_text(&xml, "title"), want, "{inside:?}");
        }
        assert_eq!(xml_text("<msg/>", "title"), "");
        assert_eq!(
            xml_attr_text(
                r#"<location label="Caf&#233; &amp; Bar"/>"#,
                "location",
                "label"
            ),
            "Café & Bar"
        );
        // 本身是 XML 的字段的值保留实体，由读它的地方解码
        assert_eq!(
            extract_xml_value(
                "<refermsg><content>&lt;msg&gt;</content></refermsg>",
                "content"
            ),
            "&lt;msg&gt;"
        );
    }

    #[test]
    fn sender_prefix_keeps_urls() {
        assert_eq!(strip_sender_prefix("wxid_abc:hello"), "hello");
        assert_eq!(strip_sender_prefix("http://x.y"), "http://x.y");
        assert_eq!(strip_sender_prefix("  a-b_c:\nx"), "x");
        // 正文中的 "1:3-1:6" 和 "4:1" 不是发送者前缀
        assert_eq!(strip_sender_prefix("1:3-1:6"), "1:3-1:6");
        assert_eq!(strip_sender_prefix("4:1"), "4:1");
        assert_eq!(strip_sender_prefix("10:1 abc"), "10:1 abc");
        // 企业微信成员的 ID
        assert_eq!(strip_sender_prefix("123456@openim:\nhi"), "hi");
        assert_eq!(strip_sender_prefix("a@b.c:hi"), "a@b.c:hi");
    }

    #[test]
    fn only_the_line_naming_the_sender_is_a_sender_line() {
        // 群里别人发的消息（#656）
        assert_eq!(strip_sender_line("wxid_bob:\nhi", Some("wxid_bob")), "hi");
        assert_eq!(strip_sender_line("WXID_bob:\nhi", Some("wxid_bob")), "hi");
        assert_eq!(strip_sender_line("1@openim:\nhi", Some("1@openim")), "hi");
        // 导出没能解析出的发送者记为群本身
        assert_eq!(strip_sender_line("wxid_bob:\nhi", Some("1@chatroom")), "hi");
        // 其他消息的第一行属于正文
        for (text, sender) in [
            ("PS:\nsee you", "wxid_bob"),
            ("TODO:\nbuy milk", "wxid_me"),
            ("wxid_carol:\nhi", "wxid_bob"),
            ("4:1", "wxid_bob"),
        ] {
            assert_eq!(strip_sender_line(text, Some(sender)), text, "{text}");
        }
        // 不知道发送者时只按文字判断
        assert_eq!(strip_sender_line("PS:\nsee you", None), "see you");
        assert_eq!(strip_sender_line("PS:\nsee you", Some(" ")), "see you");
    }

    #[test]
    fn app_type_ignores_refermsg() {
        let xml = "<msg><appmsg><title>t</title><type>57</type><refermsg><type>1</type></refermsg></appmsg></msg>";
        assert_eq!(extract_app_message_type(xml), "57");
    }

    /// app 消息的类型是它自己的 `<type>`：写在被引用的 app 消息的整段 XML 或聊天记录的条目之后时也是，
    /// 写成 CDATA 时也是（#1241）。
    #[test]
    fn the_app_type_is_the_messages_own() {
        let quoted_file =
            "&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;a.pdf&lt;/title&gt;&lt;type&gt;6&lt;/type&gt;\
            &lt;/appmsg&gt;&lt;/msg&gt;";
        for (xml, ty) in [
            (
                format!(
                    "<msg><appmsg><title>好</title><refermsg><type>49</type><content>{quoted_file}</content>\
                     </refermsg><type>57</type></appmsg></msg>"
                ),
                "57",
            ),
            (
                "<msg><appmsg><title>记录</title><recorditem>&lt;recordinfo&gt;&lt;refermsgitem&gt;\
                 &lt;type&gt;1&lt;/type&gt;&lt;/refermsgitem&gt;&lt;/recordinfo&gt;</recorditem><type>19</type>\
                 </appmsg></msg>"
                    .to_string(),
                "19",
            ),
            (
                "<msg><appmsg><title>红包</title><type><![CDATA[2001]]></type></appmsg></msg>".to_string(),
                "2001",
            ),
        ] {
            assert_eq!(extract_app_message_type(&xml), ty, "{xml}");
            assert_eq!(MsgXml::new(&xml).app_type_twice(), ty, "{xml}");
            assert_eq!(regex_reference::extract_app_message_type(&xml), ty, "{xml}");
        }
    }

    /// XML 扫描函数所替代的正则，留作参考实现，扫描函数的结果必须与它们一致。
    mod regex_reference {
        use super::super::{
            cdata_as_text_outside, last_hex_token, normalize_app_message_content, own_xml, rx,
            OTHER_MESSAGES,
        };
        use crate::message::emoji::{normalize_md5, percent_decode};

        pub fn strip_sender_prefix(content: &str) -> String {
            let re = rx(r"^\s*([A-Za-z0-9_@-]+):(\r?\n|)");
            if let Some(c) = re.captures(content) {
                let whole = c.get_match();
                let looks_like_id = c[1].starts_with("wxid_") || c[1].starts_with("gh_");
                if (!c[2].is_empty() || looks_like_id) && !content[whole.end()..].starts_with("//")
                {
                    return content[whole.end()..].to_string();
                }
            }
            content.to_string()
        }

        pub fn is_readable_system_message(content: &str) -> bool {
            let normalized = normalize_app_message_content(content);
            let own = strip_sender_prefix(&normalized);
            let own = cdata_as_text_outside(&own, &OTHER_MESSAGES);
            let own = own_xml(&own);
            let markup = rx(r"(?is)<!\[CDATA\[.*?\]\]>").replace_all(&own, "");
            rx(r"^\s*<").is_match(&own) && rx(r"(?i)<sysmsg\b").is_match(&markup)
        }

        pub fn sysmsg_body(content: &str) -> Option<String> {
            rx(r"(?is)<sysmsg\b[^>]*>(.*?)</sysmsg>")
                .captures(content)
                .map(|c| c[1].to_string())
        }

        pub fn loose_hex_md5(content: &str) -> Option<String> {
            rx(r"(?i)(?:emoji|sticker|md5)[^a-fA-F0-9]{0,32}([a-fA-F0-9]{32})")
                .captures(content)
                .or_else(|| rx(r"(?i)([a-fA-F0-9]{32})").captures(content))
                .and_then(|c| normalize_md5(&c[1]))
        }

        pub fn all(re: &str, s: &str, group: usize) -> Vec<String> {
            rx(re)
                .captures_iter(s)
                .map(|c| c[group].to_string())
                .collect()
        }

        pub fn extract_app_message_type(content: &str) -> String {
            if content.is_empty() {
                return String::new();
            }
            let normalized = normalize_app_message_content(content);
            let own = own_xml(&normalized);
            if let Some(c) = rx(r"(?is)<appmsg.*?>(.*?)</appmsg>").captures(&own) {
                if let Some(t) = rx(r"(?is)<type>(.*?)</type>").captures(&c[1]) {
                    return t[1]
                        .replace("<![CDATA[", "")
                        .replace("]]>", "")
                        .trim()
                        .to_string();
                }
            }
            if !own.contains("<appmsg") && !own.contains("<msg>") {
                return String::new();
            }
            rx(r"(?i)<type>(\d+)</type>")
                .captures(&own)
                .map(|c| c[1].to_string())
                .unwrap_or_default()
        }

        pub fn looks_like_wxid(text: &str) -> bool {
            let t = text.trim().to_lowercase();
            if t.is_empty() {
                return false;
            }
            t.starts_with("wxid_") || rx(r"^wx[a-z0-9_-]{4,}$").is_match(&t)
        }

        pub fn sanitize_quoted_content(content: &str) -> String {
            if content.is_empty() {
                return String::new();
            }
            let mut r = rx(r"wxid_[A-Za-z0-9_-]{3,}")
                .replace_all(content, "")
                .to_string();
            r = rx(r"^[\s:：\-]+").replace(&r, "").to_string();
            r = rx(r"[:：]{2,}").replace_all(&r, ":").to_string();
            r = rx(r"^[\s:：\-]+").replace(&r, "").to_string();
            rx(r"\s+").replace_all(&r, " ").trim().to_string()
        }

        pub fn normalize_image_dat_name_token(value: &str) -> Option<String> {
            let mut text = value.trim().to_string();
            if text.is_empty() {
                return None;
            }
            text = text.replace("&amp;", "&");
            text = percent_decode(&text);
            if let Some(c) = rx(r"(?i)([0-9a-fA-F]{8,})(?:\.t)?\.dat").captures(&text) {
                return Some(c[1].to_lowercase());
            }
            let no_query = text.split(['?', '#']).next().unwrap_or("").to_string();
            let base = rx(r"^.*[\\/]").replace(&no_query, "").to_string();
            let base = rx(r"(?i)\.(?:t\.)?dat$")
                .replace(&base, "")
                .trim()
                .to_string();
            if base.is_empty() {
                return None;
            }
            let cdn_token = if base.contains('_') {
                base.split('_').next().unwrap_or("").to_string()
            } else {
                base
            };
            if rx(r"^[a-fA-F0-9]{16,64}$").is_match(&cdn_token) {
                return Some(cdn_token.to_lowercase());
            }
            if let Some(t) = last_hex_token(&cdn_token, 32, 32) {
                return Some(t.to_lowercase());
            }
            last_hex_token(&cdn_token, 16, 64).map(|t| t.to_lowercase())
        }

        pub fn dat_name_in_packed_info(bytes: &[u8]) -> Option<String> {
            let text: String = bytes
                .iter()
                .map(|b| {
                    if (0x20..=0x7e).contains(b) {
                        *b as char
                    } else {
                        ' '
                    }
                })
                .collect();
            if let Some(c) = rx(r"(?i)([0-9a-fA-F]{8,})(?:\.t)?\.dat").captures(&text) {
                return Some(c[1].to_lowercase());
            }
            rx(r"([0-9a-fA-F]{16,})")
                .captures(&text)
                .map(|c| c[1].to_lowercase())
        }
    }

    #[test]
    fn the_regex_free_helpers_match_the_regexes_on_random_snippets() {
        use rand::{rngs::StdRng, RngExt, SeedableRng};
        // `\u{3000}` 和 `\u{85}` 是空白，`：` 是全角冒号，`٣` 是 Unicode 的 `\d`
        const TOKENS: &[&str] = &[
            "wxid_",
            "wxid_ab",
            "WXID_",
            "wx",
            "abc",
            "-",
            "_",
            ":",
            "：",
            " ",
            "\n",
            "\u{3000}",
            "\u{85}",
            "<type>",
            "<TYPE>",
            "</type>",
            "</Type>",
            "57",
            "٣",
            "<msg>",
            "<appmsg>",
            ".dat",
            ".t.dat",
            ".DAT",
            ".T.Dat",
            "0123456789abcdef",
            "ABCDEF01",
            "deadbeef",
            "/",
            "\\",
            "?",
            "#",
            "%2F",
            "&amp;",
            "x",
            "中",
            "\u{1}",
            "\u{7f}",
            "<msg><type>57</type>",
            "<type>5</type>",
            "<TYPE>٣</type>",
            "<msg><appmsg><type>",
        ];
        let mut rng = StdRng::seed_from_u64(547);
        let mut hits = [0usize; 5];
        for _ in 0..40_000 {
            let s: String = (0..rng.random_range(0..12))
                .map(|_| TOKENS[rng.random_range(0..TOKENS.len())])
                .collect();
            let typed = extract_app_message_type(&s);
            hits[0] += usize::from(!typed.is_empty());
            assert_eq!(
                typed,
                regex_reference::extract_app_message_type(&s),
                "{s:?}"
            );
            let wx = looks_like_wxid(&s);
            hits[1] += usize::from(wx && !s.trim().starts_with("wxid_"));
            assert_eq!(wx, regex_reference::looks_like_wxid(&s), "{s:?}");
            let sanitized = sanitize_quoted_content(&s);
            hits[2] += usize::from(sanitized.len() != s.len());
            assert_eq!(
                sanitized,
                regex_reference::sanitize_quoted_content(&s),
                "{s:?}"
            );
            let token = normalize_image_dat_name_token(&s);
            hits[3] += usize::from(token.is_some());
            assert_eq!(
                token,
                regex_reference::normalize_image_dat_name_token(&s),
                "{s:?}"
            );
            let packed = dat_name_in_packed_info(s.as_bytes());
            hits[4] += usize::from(packed.is_some());
            assert_eq!(
                packed,
                regex_reference::dat_name_in_packed_info(s.as_bytes()),
                "{s:?}"
            );
        }
        assert!(hits.iter().all(|&n| n >= 100), "{hits:?}");
    }

    #[test]
    fn xml_scanners_match_the_regexes_on_random_snippets() {
        use rand::{rngs::StdRng, RngExt, SeedableRng};
        // `\u{3000}` 是空白，`é` 和组合字符 `\u{301}` 是单词字符（`\b`），`²` 不是
        const TOKENS: &[&str] = &[
            "<img",
            "<IMG ",
            "<videomsg",
            "<location",
            "<appattach",
            " md5",
            "MD5",
            "md5",
            "cdnthumbmd5",
            "=",
            " = ",
            "\"",
            "'",
            ">",
            "<",
            "/",
            " ",
            "\n",
            "\r\n",
            "\u{3000}",
            "<md5>",
            "</md5>",
            "</MD5>",
            "0123456789abcdef0123456789ABCDEF",
            "deadbeef",
            "x",
            "X=",
            "cdnurl",
            "CdnUrl",
            "&amp;",
            "&lt;",
            "&gt;",
            "%41",
            "emoji",
            "sticker",
            "中",
            "é",
            "\u{301}",
            "²",
            "<sysmsg",
            "<SysMsg ",
            "</sysmsg>",
            "<refermsg>",
            "</refermsg>",
            "wxid_ab",
            "gh_",
            "a-b",
            ":",
            "//",
            "<dataitem",
            "</dataitem>",
            "<recorditem>",
            "</RecordItem>",
            "<![CDATA[",
            "]]>",
            "_",
            " md5=\"",
            " x=\"",
            "cdnurl=\"",
            "=\"1.5\"",
            "\"0123456789abcdef0123456789abcdef\"",
            "wxid_ab:",
            "gh_x:\n",
            "a-b:\r\n",
            "1@openim:\n",
            "@",
            "<DataItem datatype=\"1\">",
            "<msgsource>",
            "</MsgSource>",
        ];
        let mut rng = StdRng::seed_from_u64(521);
        // 统计每个扫描函数找到内容的次数，免得比较的全是没找到的情况
        let mut hits = std::collections::BTreeMap::<&str, usize>::new();
        let mut hit = |name, found: bool| *hits.entry(name).or_default() += usize::from(found);
        for _ in 0..40_000 {
            let s: String = (0..rng.random_range(0..16))
                .map(|_| TOKENS[rng.random_range(0..TOKENS.len())])
                .collect();
            hit("sender prefix", sender_prefix_len(&s) > 0);
            hit("sysmsg", crate::xml::has_open(&s, "sysmsg"));
            hit("loose md5", extract_loose_hex_md5(&s).is_some());
            hit(
                "dataitem",
                crate::xml::elements(&s, "dataitem").next().is_some(),
            );
            hit(
                "recorditem",
                crate::xml::tag_inners(&s, "recorditem").next().is_some(),
            );
            hit(
                "cdata",
                crate::xml::between(&s, "<![CDATA[", "]]>").next().is_some(),
            );
            hit(
                "msgsource",
                crate::xml::tag_element(&s, "msgsource").is_some(),
            );
            assert_eq!(
                strip_sender_prefix(&s),
                regex_reference::strip_sender_prefix(&s),
                "{s:?}"
            );
            assert_eq!(
                is_readable_system_message(&s),
                regex_reference::is_readable_system_message(&s),
                "{s:?}"
            );
            // 正则在第一个 `>` 结束开始标签，不看引号，所以比较没有引号的
            let unquoted = s.replace(['"', '\''], "");
            assert_eq!(
                crate::xml::elements(&unquoted, "sysmsg")
                    .next()
                    .map(|(_, b)| b.to_string()),
                regex_reference::sysmsg_body(&unquoted),
                "{unquoted:?}"
            );
            assert_eq!(
                extract_loose_hex_md5(&s),
                regex_reference::loose_hex_md5(&s),
                "{s:?}"
            );
            let pairs = |it: &mut dyn Iterator<Item = (&str, &str)>| -> Vec<String> {
                it.map(|(a, b)| format!("{a}|{b}")).collect()
            };
            assert_eq!(
                pairs(&mut crate::xml::elements(&unquoted, "dataitem")),
                rx(r"(?is)<dataitem\b([^>]*)>(.*?)</dataitem>")
                    .captures_iter(&unquoted)
                    .map(|c| format!("{}|{}", &c[1], &c[2]))
                    .collect::<Vec<_>>(),
                "{unquoted:?}"
            );
            assert_eq!(
                crate::xml::tag_inners(&s, "recorditem").collect::<Vec<_>>(),
                regex_reference::all(r"(?is)<recorditem>(.*?)</recorditem>", &s, 1),
                "{s:?}"
            );
            assert_eq!(
                crate::xml::between(&s, "<![CDATA[", "]]>").collect::<Vec<_>>(),
                regex_reference::all(r"(?s)<!\[CDATA\[(.*?)\]\]>", &s, 1),
                "{s:?}"
            );
            assert_eq!(
                crate::xml::tag_element(&s, "msgsource"),
                rx(r"(?i)<msgsource>[\s\S]*?</msgsource>")
                    .find(&s)
                    .map(|m| m.as_str()),
                "{s:?}"
            );
        }
        assert!(
            hits.values().all(|&n| n >= 100),
            "too few matches: {hits:?}"
        );
    }

    #[test]
    fn entities_are_decoded_once() {
        for (input, want) in [
            ("&amp;lt;b&amp;gt;", "&lt;b&gt;"),
            ("&lt;b&gt;", "<b>"),
            ("&amp;quot;&amp;#39;&amp;apos;", "&quot;&#39;&apos;"),
            ("a &amp; b", "a & b"),
        ] {
            assert_eq!(decode_html_entities(input), want, "{input:?}");
        }
    }

    #[test]
    fn normalizing_unescapes_one_level() {
        assert_eq!(
            normalize_app_message_content(
                "&lt;title t=&quot;a &amp;quot; b&quot;&gt;x &amp;lt;y&amp;gt;&lt;/title&gt;"
            ),
            "<title t=\"a &quot; b\">x &lt;y&gt;</title>"
        );
        // 没有转义的 XML 时内容保持原样
        assert_eq!(normalize_app_message_content("a &amp; b"), "a &amp; b");
        let x = MsgXml::new("&lt;a&gt;&amp;lt;b&amp;gt;&lt;/a&gt;");
        assert_eq!(x.once(), "<a>&lt;b&gt;</a>");
    }

    #[test]
    fn a_word_missing_from_the_content_is_missing_once_normalized() {
        use rand::{rngs::StdRng, RngExt, SeedableRng};
        const TOKENS: &[&str] = &[
            "refer", "msg", "refermsg", "emoticon", "EMOTICON", "md5", "MD5", "&lt;", "&gt;",
            "&amp;", "&quot;", "&#39;", "&", "lt;", "gt;", "amp;", "<", ">", ";", "#39", "x",
        ];
        let mut rng = StdRng::seed_from_u64(546);
        let mut found = [0usize; 2];
        for _ in 0..40_000 {
            let s: String = (0..rng.random_range(0..10))
                .map(|_| TOKENS[rng.random_range(0..TOKENS.len())])
                .collect();
            let normalized = normalize_app_message_content(&s);
            if normalized.contains("refermsg") {
                found[0] += 1;
                assert!(normalized_may_contain(&s, "refermsg"), "{s:?}");
            }
            if crate::xml::find_ci(&normalized, 0, "emoticonmd5").is_some() {
                found[1] += 1;
                assert!(crate::xml::find_ci(&s, 0, "emoticonmd5").is_some(), "{s:?}");
            }
        }
        assert!(found.iter().all(|&n| n >= 100), "{found:?}");
    }

    /// 被引用者的 wxid 取 `<chatusr>`（群里的发送者），没有时取 `<fromusr>`；`<fromusr>` 是群本身时不知道是谁。
    /// 转义过的引用同样读得出，首尾的空白去掉。
    #[test]
    fn the_quoted_sender_is_the_chat_user_else_the_sender_unless_that_is_the_group() {
        let sender = |refer: &str| {
            let xml = format!(
                "<msg><appmsg><title>好</title><type>57</type><refermsg><type>1</type>{refer}\
                 <content>hi</content></refermsg></appmsg></msg>"
            );
            MsgXml::new(&xml).quoted_sender_username()
        };
        let both = "<fromusr>room@chatroom</fromusr><chatusr> wxid_bob </chatusr>";
        assert_eq!(sender(both).as_deref(), Some("wxid_bob"));
        assert_eq!(
            sender("<fromusr>wxid_bob</fromusr><chatusr></chatusr>").as_deref(),
            Some("wxid_bob")
        );
        assert_eq!(sender("<fromusr>room@chatroom</fromusr>"), None);
        assert_eq!(sender("<fromusr> </fromusr>"), None);
        assert_eq!(sender(""), None);
        assert_eq!(
            MsgXml::new("<msg><appmsg><title>好</title></appmsg></msg>").quoted_sender_username(),
            None
        );
        let escaped = "&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;57&lt;/type&gt;&lt;refermsg&gt;\
                       &lt;chatusr&gt;wxid_carol&lt;/chatusr&gt;&lt;/refermsg&gt;&lt;/appmsg&gt;&lt;/msg&gt;";
        assert_eq!(
            MsgXml::new(escaped).quoted_sender_username().as_deref(),
            Some("wxid_carol")
        );
    }

    /// 性质测试用的 `<appmsg>` 里的别的元素，其中写着的 `<type>` 都不是消息自己的。
    const NESTED: &[&str] = &[
        "<tingListenItem><type>1</type></tingListenItem>",
        "<a k=\"v\"><b/><type>6</type><c>x</c></a>",
        "<a><b><type><![CDATA[8]]></type></b></a>",
        "<des><![CDATA[<type>3</type>]]></des>",
        "<!-- <type>2</type> -->",
        "<self/>",
        "<des>x</des>",
    ];

    /// 性质测试用的 app 消息中的一块，其中是别的消息的 XML，有它自己的 `<type>`，可能又带着一块：
    /// 引用（被引用的 XML 转义过、放在 CDATA 里，或者原样放着）、拍一拍、聊天记录。
    fn foreign_block() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let tags = || prop::sample::select(&["refermsg", "patmsg", "patMsg", "recorditem"][..]);
        let kept = prop::option::of(prop::sample::select(
            &[samples::Form::Named, samples::Form::Cdata][..],
        ));
        let inner = (1..3000_u32, kept, prop::option::of(tags())).prop_map(|(ty, kept, nested)| {
            let nested = nested.map_or(String::new(), |tag| {
                format!("<{tag}><type>9</type></{tag}>")
            });
            let xml =
                format!("<msg><appmsg><title>x</title>{nested}<type>{ty}</type></appmsg></msg>");
            kept.map_or_else(|| xml.clone(), |form| form.write(&xml))
        });
        (tags(), inner, 0..100_u32).prop_map(|(tag, inner, ty)| {
            format!("<{tag}><type>{ty}</type><content>{inner}</content></{tag}>")
        })
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意文字写进元素，不论用哪几种写法（有名字的实体、数字实体、CDATA）拼起来，读出的都是原来的文字，
        /// 只去掉首尾空白（#1199）。
        #[test]
        fn any_text_in_an_element_reads_back(
            parts in proptest::collection::vec((samples::text(), samples::form(), ">?"), 0..5),
        ) {
            let mut written = String::new();
            let mut said = String::new();
            for (text, form, gt) in &parts {
                // 这里只读一个元素，文字可以有 `>`
                let text = format!("{text}{gt}").replace("]]>", "]] >");
                written.push_str(&form.write(&text));
                said.push_str(&text);
            }
            let xml = format!("<msg><des>d</des><title>{written}</title></msg>");
            proptest::prop_assert_eq!(xml_text(&xml, "title"), said.trim());
            proptest::prop_assert_eq!(xml_text(&xml, "TITLE"), said.trim());
            proptest::prop_assert_eq!(xml_text(&xml, "des"), "d");
        }

        /// 任意文字写进属性，不论用有名字的还是数字的实体，读出的都是原来的文字。
        #[test]
        fn any_text_in_an_attribute_reads_back(
            label in samples::text(),
            poi in samples::text(),
            form in samples::attribute_form(),
        ) {
            let xml = format!(
                "<msg><location x=\"1.5\" label=\"{}\" poiname = \"{}\" y=\"2\"/></msg>",
                form.write(&label),
                form.write(&poi)
            );
            proptest::prop_assert_eq!(xml_attr_text(&xml, "location", "label"), label);
            proptest::prop_assert_eq!(xml_attr_text(&xml, "LOCATION", "poiname"), poi);
            proptest::prop_assert_eq!(xml_attr_text(&xml, "location", "y"), "2");
        }

        /// 任意消息整条转义之后，各项都与没有转义的相同，其中被引用的内容是文字，或者本来就转义了一层的 XML：
        /// 两者的 [`MsgXml::once`] 都是没有转义的消息，被引用的内容那一层没有解开。
        #[test]
        fn any_message_escaped_as_a_whole_reads_the_same(
            ty in proptest::option::of(1..3000_u32),
            title in "[a-z中文 ]{0,8}",
            refer in proptest::option::of((
                1..60_u32,
                proptest::option::of("[a-z中文]{0,8}"),
                "(wxid_[a-z]{3})?",
                1..u64::MAX,
            )),
            system in proptest::bool::ANY,
        ) {
            use proptest::prop_assert_eq;
            let ty = ty.map_or(String::new(), |n| format!("<type>{n}</type>"));
            let (from, svrid) = refer.clone().map_or((None, None), |(_, _, from, svrid)| {
                (Some(from).filter(|f| !f.is_empty()), Some(svrid.to_string()))
            });
            let refer = refer.map_or(String::new(), |(ty, said, from, svrid)| {
                let said = said.unwrap_or_else(|| {
                    let file = "<msg><appmsg><title>a.pdf</title><type>6</type></appmsg></msg>";
                    samples::Form::Named.write(file)
                });
                format!(
                    "<refermsg><type>{ty}</type><svrid>{svrid}</svrid><chatusr>{from}</chatusr>\
                     <displayname>Bob</displayname><content>{said}</content></refermsg>"
                )
            });
            let xml = if system {
                format!("<sysmsg type=\"x\"><title>{title}</title>{refer}</sysmsg>")
            } else {
                format!("<msg><appmsg appid=\"\"><title>{title}</title>{ty}{refer}</appmsg></msg>")
            };
            let escaped = samples::Form::Named.write(&xml);
            let (plain, escaped) = (MsgXml::new(&xml), MsgXml::new(&escaped));
            prop_assert_eq!(escaped.once(), xml.as_str());
            prop_assert_eq!(plain.once(), xml.as_str());
            prop_assert_eq!(escaped.app_type_twice(), plain.app_type_twice());
            prop_assert_eq!(escaped.readable_system_once(0), system);
            prop_assert_eq!(plain.readable_system_once(0), system);
            prop_assert_eq!(
                format!("{:?}", escaped.quoted_display()),
                format!("{:?}", plain.quoted_display())
            );
            prop_assert_eq!(escaped.quoted_display().is_some(), svrid.is_some());
            for x in [&plain, &escaped] {
                prop_assert_eq!(&x.reply_to_message_id(49), &svrid);
                prop_assert_eq!(&x.quoted_sender_username(), &from);
            }
        }

        /// 任意 app 消息的类型是 `<appmsg>` 直接的那个 `<type>`，前后不论有多少个别的元素里也写着 `<type>`。
        #[test]
        fn any_app_type_is_not_one_inside_another_element(
            n in 1..3000_u32,
            before in proptest::collection::vec(proptest::sample::select(NESTED), 0..4),
            after in proptest::collection::vec(proptest::sample::select(NESTED), 0..4),
        ) {
            let xml = format!(
                "<msg><appmsg appid=\"x\"><title>t</title>{}<type>{n}</type>{}</appmsg></msg>",
                before.concat(),
                after.concat()
            );
            let want = n.to_string();
            proptest::prop_assert_eq!(extract_app_message_type(&xml), want.as_str(), "{}", xml);
            let x = MsgXml::new(&xml);
            proptest::prop_assert_eq!(x.app_type_twice(), want.as_str(), "{}", xml);
        }

        /// 任意 app 消息的类型都是它自己的 `<type>`，前后不论有多少块别的消息的 XML（#1241）；
        /// 没有自己的 `<type>` 时为空，不取别的消息的（#1263）。
        #[test]
        fn any_app_type_is_the_messages_own(
            ty in proptest::option::of((1..3000_u32, proptest::bool::ANY)),
            before in proptest::collection::vec(foreign_block(), 0..3),
            after in proptest::collection::vec(foreign_block(), 0..3),
        ) {
            let own = match ty {
                None => String::new(),
                Some((n, true)) => format!("<type><![CDATA[{n}]]></type>"),
                Some((n, false)) => format!("<type>{n}</type>"),
            };
            let xml = format!(
                "<msg><appmsg><title>t</title>{}{own}{}</appmsg></msg>",
                before.concat(),
                after.concat()
            );
            let want = ty.map_or(String::new(), |(n, _)| n.to_string());
            proptest::prop_assert_eq!(extract_app_message_type(&xml), want.as_str(), "{}", xml);
            let x = MsgXml::new(&xml);
            proptest::prop_assert_eq!(x.app_type_twice(), want.as_str(), "{}", xml);
        }

        /// 任意消息去掉任意几块别的消息的 XML 之后，剩下的正是它自己的部分；没有这样的块时不复制（#1627）。
        #[test]
        fn any_message_s_own_xml_is_what_is_around_the_other_messages(
            parts in proptest::collection::vec(("(<[a-c]>[a-z中]{0,2}</[a-c]>|<refermsg/>){0,2}", foreign_block()), 0..4),
            rest in "[a-z中<>/ ]{0,4}",
        ) {
            let mut xml = String::new();
            let mut own = String::new();
            for (around, block) in &parts {
                xml.push_str(&format!("{around}{block}"));
                own.push_str(around);
            }
            xml.push_str(&rest);
            own.push_str(&rest);
            let got = own_xml(&xml);
            proptest::prop_assert_eq!(&got, &own, "{}", xml);
            proptest::prop_assert_eq!(matches!(got, std::borrow::Cow::Borrowed(_)), parts.is_empty());
        }

        /// 任意名字和任意文字：写着发送者的一行从文字前面整行去掉，文字一个字也不少；只有这一行写的是消息的发送者
        /// （不分大小写），或者发送者是群本身时才去掉（#656）。文字以 `//` 开头的不当作有这一行。
        #[test]
        fn any_sender_line_comes_off_whole_and_only_for_its_sender(
            space in "[ \n\u{3000}]{0,2}",
            name in "[A-Za-z0-9_@-]{1,20}",
            newline in "\r?\n",
            text in "\\PC{0,20}",
        ) {
            let content = format!("{space}{name}:{newline}{text}");
            let want = if text.starts_with("//") { content.as_str() } else { text.as_str() };
            proptest::prop_assert_eq!(strip_sender_prefix(&content), want);
            let upper = name.to_uppercase();
            for sender in [name.as_str(), upper.as_str(), "1@chatroom", "", " "] {
                proptest::prop_assert_eq!(strip_sender_line(&content, Some(sender)), want, "{}", sender);
            }
            let other = format!("{name}x");
            proptest::prop_assert_eq!(strip_sender_line(&content, Some(&other)), content.as_str());
        }

        /// 任意文字去掉的发送者前缀都与正则去掉的相同，剩下的是它的结尾。
        #[test]
        fn any_text_loses_the_prefix_the_regex_matches(
            head in "[ \t]{0,2}(wxid_|gh_|[a-z@-]{1,3})?[a-z0-9]{0,3}:?",
            tail in "(\r|\n|/|:| |\\PC){0,12}",
        ) {
            let content = format!("{head}{tail}");
            let stripped = strip_sender_prefix(&content);
            proptest::prop_assert!(content.ends_with(&stripped));
            proptest::prop_assert_eq!(stripped, regex_reference::strip_sender_prefix(&content));
        }

        /// 任意被引用的文字清理一次就清理干净：再清理一次不变，没有 wxid、开头的分隔符、连着的空白和冒号。
        #[test]
        fn any_quoted_text_is_cleaned_in_one_go(
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "wxid_", "wxid_ab", "wxid_abcd", "wx", "id_", "abc", "-", "_", ":", "：", " ", "\n", "\u{3000}",
                    "\u{85}", "中", "é", "🙂", ".", "7",
                ][..]),
                0..20,
            ),
        ) {
            let content = pieces.concat();
            let clean = sanitize_quoted_content(&content);
            proptest::prop_assert_eq!(&clean, &regex_reference::sanitize_quoted_content(&content));
            proptest::prop_assert_eq!(&sanitize_quoted_content(&clean), &clean, "{:?}", content);
            proptest::prop_assert!(!rx(r"wxid_[A-Za-z0-9_-]{3,}").is_match(&clean), "{:?}", clean);
            proptest::prop_assert!(!rx(r"^[\s:：\-]|[:：]{2}|\s\s|\s$").is_match(&clean), "{:?}", clean);
        }
    }

    #[test]
    fn xml_scanners_keep_the_regex_quirks() {
        assert!(is_readable_system_message("wxid_a:\n<sysmsg type=\"x\">"));
        assert!(!is_readable_system_message("<sysmsgé>"));
        assert!(is_readable_system_message("<SYSMSG²>"));
    }

    /// 只有整条转义过的内容才解开一层：发送者行之后以 `&lt;` 开头、以 `&gt;` 结尾。没有转义的 XML 里，
    /// 文字和被引用的内容中的实体原样保留（#1556）。
    #[test]
    fn only_content_escaped_as_a_whole_is_unescaped() {
        for content in [
            "<msg><appmsg><title>写 &lt;/title&gt; 就行</title></appmsg></msg>",
            "<?xml version=\"1.0\"?>\n<msg><title>&lt;a&gt; &amp;lt;b</title></msg>",
            "wxid_bob:\n<msg><title>&lt;a&gt;</title></msg>",
            "<msg><refermsg><content>&lt;msg&gt;&lt;img/&gt;&lt;/msg&gt;</content></refermsg></msg>",
            "<sysmsg><plain>&lt;a&gt; &amp;amp;</plain></sysmsg>",
            "说 &lt;b&gt;",
            "&lt;b&gt; 加入了群聊",
        ] {
            assert_eq!(normalize_app_message_content(content), content);
            assert_eq!(MsgXml::new(content).once(), content);
        }
        for (content, want) in [
            (
                "&lt;msg&gt;&lt;title&gt;A &amp;amp; B&lt;/title&gt;&lt;/msg&gt;",
                "<msg><title>A &amp; B</title></msg>",
            ),
            ("wxid_bob:\n&lt;msg/&gt;", "wxid_bob:\n<msg/>"),
            (" \n&lt;msg/&gt;\n", " \n<msg/>\n"),
            (
                "&lt;?xml version=&quot;1.0&quot;?&gt;\n&lt;msg/&gt;",
                "<?xml version=\"1.0\"?>\n<msg/>",
            ),
        ] {
            assert_eq!(normalize_app_message_content(content), want);
            // 解开之后就不是整条转义过的了
            assert_eq!(normalize_app_message_content(want), want);
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意标题写进 app 消息后读出来仍是它本身，不论消息怎样存：原样、带发送者行、带 XML 声明，
        /// 或者整条转义过；类型也仍是消息自己的（#1556）。
        #[test]
        fn any_title_reads_back_however_the_message_is_kept(
            said in "(\\PC|[<>&;]|&lt;|&gt;|&amp;|</title>|<type>6</type>|<refermsg>|</appmsg>){0,12}",
        ) {
            let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let xml = format!(
                "<msg><appmsg><title>{}</title><type>5</type></appmsg></msg>",
                escape(&said)
            );
            for content in [
                xml.clone(),
                format!("wxid_bob:\n{xml}"),
                format!("<?xml version=\"1.0\"?>\n{xml}"),
                escape(&xml),
                format!("wxid_bob:\n{}", escape(&xml)),
            ] {
                let x = MsgXml::new(&content);
                proptest::prop_assert_eq!(xml_text(x.once(), "title"), said.trim(), "{}", content);
                proptest::prop_assert_eq!(extract_app_message_type(&content), "5", "{}", content);
            }
        }
    }
}
