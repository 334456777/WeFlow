//! 消息的 XML 的形状（标签名、根元素的属性名和 app 消息的 `<type>`）和内容的样子，登记未识别的消息时用（#1532）。
//!
//! 登记的内容会贴到公开的 issue 里，不能带上消息的文字，所以这里不用 [`MsgXml`](super::xml::MsgXml)：
//! 它只按名字找标签，注释、属性的值里写的 `<type>` 也会读成标签。这里按原文扫描，只认完整、配对、以 [`ROOTS`]
//! 之一为根的 XML；文字、属性的值、CDATA 段和注释都跳过，其中的 `<…>` 不是标签。

use std::collections::BTreeSet;

use super::xml::{sender_prefix_len, unescape_whole, OTHER_MESSAGES};
use crate::contract::ContentForm;

/// `content` 是什么样子（[`ContentForm`]）：去掉群消息开头的发送者、解开整段的转义之后判断，不记下内容本身。
pub(crate) fn content_form(content: &str) -> ContentForm {
    let whole = unescape_whole(content);
    let prefix = sender_prefix_len(&whole);
    form_of(whole[prefix..].trim(), prefix)
}

/// 去掉发送者（长 `prefix` 字节）之后的内容 `own` 的形态。
fn form_of(own: &str, prefix: usize) -> ContentForm {
    if own.is_empty() {
        return if prefix == 0 {
            ContentForm::Empty
        } else {
            ContentForm::SenderOnly
        };
    }
    if own
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        ContentForm::Binary
    } else if own.starts_with('<') {
        ContentForm::Markup
    } else {
        ContentForm::Text
    }
}

/// 文字的样子（[`text_pattern`]）最多几个字符，更长的截断，末尾加 [`CUT`]。
const MAX_PATTERN_LEN: usize = 24;

/// 文字的样子被截断时末尾的字符。
const CUT: char = '…';

/// 形态为文字（[`ContentForm::Text`]）的 `content` 是什么样子：与 [`content_form`] 一样去掉发送者、解开转义，
/// 每个字符换成它的类别，连续相同的类别只留一个，最长 [`MAX_PATTERN_LEN`] 个字符。类别见 [`class_of`]：
/// 只有数字、字母、文字、空白这几类和 ASCII 标点，不含内容本身，如「`bob_x:3240:0`」写作「`a_a:9:9`」。
/// 形态不是文字时为 `None`。
pub(crate) fn text_pattern(content: &str) -> Option<String> {
    let whole = unescape_whole(content);
    let prefix = sender_prefix_len(&whole);
    let own = whole[prefix..].trim();
    if form_of(own, prefix) != ContentForm::Text {
        return None;
    }
    let mut pattern = String::new();
    let mut last = None;
    let mut len = 0;
    for class in own.chars().map(class_of) {
        if last == Some(class) {
            continue;
        }
        last = Some(class);
        if len == MAX_PATTERN_LEN {
            pattern.push(CUT);
            break;
        }
        pattern.push(class);
        len += 1;
    }
    Some(pattern)
}

/// 文字的样子里一个字符的类别：数字为 `9`，ASCII 字母为 `a`，其他文字（汉字、假名等）为 `字`，换行为 `↵`，
/// 其他空白为空格，ASCII 标点照写，其余为 `·`。会打断 Markdown 表格和代码的竖线和反引号也写作 `·`。
fn class_of(c: char) -> char {
    match c {
        '\n' | '\r' => '↵',
        _ if c.is_numeric() => '9',
        _ if c.is_ascii_alphabetic() => 'a',
        _ if c.is_alphabetic() => '字',
        _ if c.is_whitespace() => ' ',
        '|' | '`' => '·',
        _ if c.is_ascii_punctuation() => c,
        _ => '·',
    }
}

/// `pattern` 是否可能是 [`text_pattern`] 写出的样子：不为空，只有 [`class_of`] 写出的字符，不超过最大长度，
/// 只在末尾有截断的标记。别处来的样子（如子进程的快照）用它挑出来，带不进别的文字。
pub(crate) fn is_text_pattern(pattern: &str) -> bool {
    let body = pattern.strip_suffix(CUT).unwrap_or(pattern);
    !body.is_empty()
        && body.chars().count() <= MAX_PATTERN_LEN
        && body.chars().all(|c| {
            matches!(c, '9' | 'a' | '字' | '↵' | ' ' | '·')
                || (c.is_ascii_punctuation() && !matches!(c, '|' | '`'))
        })
}

/// 微信的消息 XML 的根元素；别的根（如用户打的 HTML）不看。
const ROOTS: [&str; 3] = ["msg", "sysmsg", "voipmsg"];

/// 元素嵌套的最大层数，更深的不看。
const MAX_DEPTH: usize = 64;

/// 记下的标签名的最大长度。
const MAX_TAG_LEN: usize = 32;

/// 记下的标签名中最多的数字个数：数字多的像是 ID。
const MAX_TAG_DIGITS: usize = 4;

/// 一条消息的 XML 的形状。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct XmlShape {
    /// 出现的标签名（[`is_shape_tag`] 留下的），按字母排列。
    pub(crate) tags: BTreeSet<String>,
    /// 根元素上的属性名（[`is_shape_tag`] 留下的），不含值，按字母排列。名片这类只有一个带属性的根元素的消息，
    /// 标签名只有根元素自己，要靠它们看出是什么。
    pub(crate) attributes: BTreeSet<String>,
    /// `<msg><appmsg><type>` 中的数；没有或不是 `local_type` 的高 32 位放得下的数时为 `None`。
    pub(crate) app_type: Option<i64>,
}

/// `content` 的 XML 的形状；去掉发送者前缀后不是完整的、以 [`ROOTS`] 之一为根的 XML 时为 `None`。
/// 整段转义过一次的 XML 先解开这一层（[`unescape_whole`]），其中的文字仍然是转义的。
pub(crate) fn xml_shape(content: &str) -> Option<XmlShape> {
    let xml = unescape_whole(content);
    scan(xml[sender_prefix_len(&xml)..].trim())
}

/// 扫描一段 XML，见 [`xml_shape`]。
fn scan(xml: &str) -> Option<XmlShape> {
    let mut shape = XmlShape::default();
    let mut type_text = String::new();
    let mut open: Vec<&str> = Vec::new();
    let mut rest = xml;
    let mut rooted = false;
    while let Some(lt) = rest.find('<') {
        let (text, markup) = rest.split_at(lt);
        if open.is_empty() && !text.trim().is_empty() {
            return None;
        }
        let in_type = open == ["msg", "appmsg", "type"];
        if in_type {
            type_text.push_str(text);
        }
        rest = if let Some(cdata) = markup.strip_prefix("<![CDATA[") {
            let (text, after) = cdata.split_once("]]>")?;
            if in_type {
                type_text.push_str(text);
            }
            after
        } else if let Some(comment) = markup.strip_prefix("<!--") {
            comment.split_once("-->")?.1
        } else if let Some(declaration) = markup.strip_prefix("<?") {
            declaration.split_once("?>")?.1
        } else if let Some(end) = markup.strip_prefix("</") {
            let (name, after) = end.split_once('>')?;
            if open.pop()? != name.trim_end() {
                return None;
            }
            after
        } else {
            let tag = start_tag(markup)?;
            if open.is_empty() {
                if rooted || !ROOTS.contains(&tag.name) {
                    return None;
                }
                rooted = true;
                shape.attributes = attribute_names(tag.attributes)
                    .filter(|name| is_shape_tag(name))
                    .map(str::to_string)
                    .collect();
            }
            if is_shape_tag(tag.name) && !open.iter().any(|name| OTHER_MESSAGES.contains(name)) {
                shape.tags.insert(tag.name.to_string());
            }
            if !tag.closed {
                if open.len() == MAX_DEPTH {
                    return None;
                }
                open.push(tag.name);
            }
            tag.after
        };
    }
    if !rooted || !open.is_empty() || !rest.trim().is_empty() {
        return None;
    }
    shape.app_type = type_text
        .trim()
        .parse()
        .ok()
        .filter(|t| (0..=i64::from(i32::MAX)).contains(t));
    Some(shape)
}

/// 一个开始标签。
struct StartTag<'x> {
    name: &'x str,
    /// 名字之后、`>` 或 `/>` 之前的属性。
    attributes: &'x str,
    /// 是否以 `/>` 结束。
    closed: bool,
    /// 标签之后的文字。
    after: &'x str,
}

/// `markup`（以 `<` 开头）开头的开始标签，属性值中的 `<`、`>` 不算；不是完整的开始标签时为 `None`。
fn start_tag(markup: &str) -> Option<StartTag<'_>> {
    let inner = &markup[1..];
    let mut quote = None;
    let mut bounds = inner.bytes().enumerate().filter(|&(_, b)| match quote {
        Some(q) => {
            if b == q {
                quote = None;
            }
            false
        }
        None => {
            if matches!(b, b'"' | b'\'') {
                quote = Some(b);
            }
            matches!(b, b'<' | b'>')
        }
    });
    let (end, b'>') = bounds.next()? else {
        return None;
    };
    let (tag, after) = (&inner[..end], &inner[end + 1..]);
    let closed = tag.ends_with('/');
    let tag = tag.strip_suffix('/').unwrap_or(tag);
    let name = tag.split(char::is_whitespace).next()?;
    (!name.is_empty()).then_some(StartTag {
        name,
        attributes: &tag[name.len()..],
        closed,
        after,
    })
}

/// 开始标签中名字之后的 `attributes` 里各个属性的名字：值不论加不加引号都跳过，值里写的 `name=` 不算名字。
fn attribute_names(attributes: &str) -> impl Iterator<Item = &str> {
    let mut rest = attributes;
    std::iter::from_fn(move || loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .find(|c: char| c == '=' || c.is_whitespace())
            .unwrap_or(rest.len());
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        if let Some(value) = rest.strip_prefix('=') {
            let value = value.trim_start();
            rest = match value.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    value[1..].find(quote).map_or("", |at| &value[at + 2..])
                }
                _ => &value[value.find(char::is_whitespace).unwrap_or(value.len())..],
            };
        }
        if !name.is_empty() {
            return Some(name);
        }
    })
}

/// `name` 是否可以登记：以 ASCII 字母或 `_` 开头，其余是 ASCII 字母、数字或 `_-.:`，不超过 [`MAX_TAG_LEN`] 个字符、
/// [`MAX_TAG_DIGITS`] 个数字，不以 `wxid_`、`gh_` 开头（那样的是用户名）。
pub(crate) fn is_shape_tag(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.len() <= MAX_TAG_LEN
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
        && name.bytes().filter(u8::is_ascii_digit).count() <= MAX_TAG_DIGITS
        && !lower.starts_with("wxid_")
        && !lower.starts_with("gh_")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内容的形态只看去掉群发送者、解开转义之后的部分；控制字符先于开头的 `<` 判断。
    #[test]
    fn a_content_is_told_by_its_form() {
        for (content, form) in [
            ("", ContentForm::Empty),
            (" \n ", ContentForm::Empty),
            ("wxid_bob:\n", ContentForm::SenderOnly),
            ("abc@chatroom:\n  ", ContentForm::SenderOnly),
            ("\u{8}\u{1}\u{12}\u{4}ab", ContentForm::Binary),
            ("wxid_bob:\n\u{1a}\u{2}hi", ContentForm::Binary),
            ("<msg>\u{0}</msg>", ContentForm::Binary),
            ("\u{85}\u{9f}", ContentForm::Binary),
            ("<msg><voicemsg/></msg>", ContentForm::Markup),
            ("<voicemsg length=\"1\"", ContentForm::Markup),
            ("wxid_bob:\n<msg/>", ContentForm::Markup),
            ("&lt;msg&gt;&lt;/msg&gt;", ContentForm::Markup),
            ("[语音]", ContentForm::Text),
            ("wxid_bob:\nhello\tthere\r\n", ContentForm::Text),
        ] {
            assert_eq!(content_form(content), form, "{content:?}");
        }
    }

    /// 文字的样子是各字符的类别，连续相同的只留一个，与形态一样先去掉发送者、解开转义；不是文字的没有样子（#1712）。
    #[test]
    fn a_text_is_told_by_the_classes_of_its_characters() {
        for (content, pattern) in [
            ("bob_x:3240:0\n", Some("a_a:9:9")),
            ("wxid_bob:3240:0", Some("9:9")),
            ("wxid_bob:\n3240:0", Some("9:9")),
            ("[语音] 3\"", Some("[字] 9\"")),
            ("Ｈｉ，１２\r\nok", Some("字·9↵a")),
            ("a|b`c😀d", Some("a·a·a·a")),
            ("&quot;x&quot;", Some("&a;a&a;")),
            (" {\"len\": 3240} ", Some("{\"a\": 9}")),
            ("", None),
            ("wxid_bob:\n", None),
            ("<msg/>", None),
            ("\u{8}\u{1}ab", None),
        ] {
            assert_eq!(text_pattern(content).as_deref(), pattern, "{content:?}");
        }
        let long = "a1".repeat(MAX_PATTERN_LEN);
        let cut = text_pattern(&long).unwrap();
        assert_eq!(cut, format!("{}…", "a9".repeat(MAX_PATTERN_LEN / 2)));
        assert_eq!(
            text_pattern(&"a1".repeat(MAX_PATTERN_LEN / 2)).unwrap(),
            "a9".repeat(MAX_PATTERN_LEN / 2)
        );
        assert!(is_text_pattern(&cut));
        for not in [
            "",
            "…",
            "abc",
            "9|9",
            "a`a",
            "字字…字",
            &"9a".repeat(MAX_PATTERN_LEN),
        ] {
            assert!(!is_text_pattern(not), "{not:?}");
        }
    }

    /// 根元素的属性名不含值；值里写的 `name="x"`、`<`、`>` 不算，像 ID 的属性名不要，别的元素的属性不看。
    #[test]
    fn the_attributes_of_the_root_are_names_only() {
        let card = "wxid_bob:\n<msg username=\"wxid_secret\" nickname='a b=\"c\"' sex=1 \
                    certflag = \"0\" bigheadimgurl=\"http://x?a=1&amp;b=2\" wxid_abc=\"1\" 张三=\"2\" empty \
                    tricky=\"<b x='y'>\"/>";
        let shape = xml_shape(card).unwrap();
        assert_eq!(
            shape.attributes.into_iter().collect::<Vec<_>>(),
            [
                "bigheadimgurl",
                "certflag",
                "empty",
                "nickname",
                "sex",
                "tricky",
                "username"
            ]
        );
        let nested = "<msg><appmsg appid=\"wx1\"><title>t</title></appmsg></msg>";
        assert!(xml_shape(nested).unwrap().attributes.is_empty());
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意内容：样子只在形态是文字时有，总是 [`is_text_pattern`] 认得的，不带内容里的字母和数字。
        #[test]
        fn any_text_pattern_is_a_pattern(content in "(?s)\\PC{0,60}") {
            let pattern = text_pattern(&content);
            proptest::prop_assert_eq!(pattern.is_some(), content_form(&content) == ContentForm::Text);
            if let Some(pattern) = pattern {
                proptest::prop_assert!(is_text_pattern(&pattern), "{:?} of {:?}", pattern, content);
                proptest::prop_assert!(
                    pattern.chars().all(|c| !c.is_alphanumeric() || matches!(c, '9' | 'a' | '字')),
                    "{:?}", pattern
                );
            }
        }

        /// 属性的值写什么，都不进属性名。
        #[test]
        fn any_attribute_value_stays_out_of_the_names(value in "[ -~\u{4e00}-\u{4e20}]{0,40}") {
            for quote in ['"', '\''] {
                let value = value.replace(quote, "").replace(['<', '>'], "");
                let xml = format!("<msg kind={quote}{value}{quote} size=\"1\"/>");
                let shape = xml_shape(&xml).unwrap();
                proptest::prop_assert_eq!(
                    shape.attributes.into_iter().collect::<Vec<_>>(),
                    ["kind", "size"]
                );
            }
        }
    }

    fn tags(content: &str) -> Option<Vec<String>> {
        xml_shape(content).map(|s| s.tags.into_iter().collect())
    }

    fn names(names: &[&str]) -> Option<Vec<String>> {
        Some(names.iter().map(|n| n.to_string()).collect())
    }

    #[test]
    fn the_shape_is_the_message_s_own_elements() {
        let xml = "wxid_bob:\n<?xml version=\"1.0\"?>\n<msg><!-- <hidden> --><appmsg appid=\"a>b\" sdkver='<0>'>\
                   <title>x</title><type>999</type><newthing a=\"1\"/><refermsg><quotedonly>\
                   <type>1</type></quotedonly></refermsg></appmsg></msg>\n";
        let shape = xml_shape(xml).unwrap();
        assert_eq!(shape.app_type, Some(999));
        assert_eq!(
            tags(xml),
            names(&["appmsg", "msg", "newthing", "refermsg", "title", "type"])
        );
        let cdata = "<msg><appmsg><type><![CDATA[2001]]></type></appmsg></msg>";
        assert_eq!(xml_shape(cdata).unwrap().app_type, Some(2001));
        // 不在 `<msg><appmsg>` 下的 `<type>`，以及放不下的数，不算
        for other in [
            "<msg><type>5</type></msg>",
            "<msg><appmsg><a><type>5</type></a></appmsg></msg>",
            "<msg><appmsg><type>13800138000</type></appmsg></msg>",
            "<msg><appmsg><type>five</type></appmsg></msg>",
        ] {
            assert_eq!(xml_shape(other).unwrap().app_type, None, "{other}");
        }
    }

    /// 文字里写的 `<…>` 不是标签，不论它是转义的、在 CDATA 里、在属性里还是整段都转义过。
    #[test]
    fn words_in_the_text_are_never_part_of_the_shape() {
        for xml in [
            "<msg><appmsg><title>Vec&lt;Secret&gt; &lt;type&gt;7&lt;/type&gt;</title></appmsg></msg>",
            "<msg><appmsg><title><![CDATA[<Secret/><type>7</type>]]></title></appmsg></msg>",
            "<msg><appmsg secret=\"<Secret/>\"><title>a</title></appmsg></msg>",
            "&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;Vec&amp;lt;Secret&amp;gt;&lt;/title&gt;\
             &lt;/appmsg&gt;&lt;/msg&gt;",
        ] {
            let shape = xml_shape(xml).unwrap();
            assert!(!shape.tags.contains("Secret"), "{xml}");
            assert!(shape.tags.contains("appmsg"), "{xml}");
            assert_eq!(shape.app_type, None, "{xml}");
        }
        for text in [
            "hello <b>world</b>",
            "<secret>hunter2</secret>",
            "<b>hi</b>",
            "<msg><title>a < b <Secret></title></msg>",
            "<msg><appmsg></msg></appmsg>",
            "<msg></msg><secret></secret>",
            "<msg></msg> secret",
            "<msg><secret",
            "<msg><secret words <b></secret></msg>",
            "<msg",
            "&lt;secret&gt;&lt;/secret&gt;",
            "",
        ] {
            assert_eq!(xml_shape(text), None, "{text}");
        }
    }

    #[test]
    fn names_that_look_like_ids_are_left_out() {
        let xml =
            "<msg><wxid_abc/><WXID_x/><gh_01/><v1_12345678/><张三/><a/><x9/><md5>1</md5></msg>";
        assert_eq!(tags(xml), names(&["a", "md5", "msg", "x9"]));
        assert!(is_shape_tag(&"a".repeat(MAX_TAG_LEN)));
        for name in ["", "1abc", "a@chatroom", &"a".repeat(MAX_TAG_LEN + 1)] {
            assert!(!is_shape_tag(name), "{name}");
        }
        let deep = format!(
            "{}{}",
            "<msg>".repeat(MAX_DEPTH + 1),
            "</msg>".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(xml_shape(&deep), None);
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 放在标题里的任何文字，转义后或者写成 CDATA，都不改变形状：登记的内容里不会有消息的文字。
        #[test]
        fn any_text_leaves_the_shape_as_it_is(text in "[ -~\u{4e00}-\u{4e20}]{0,40}") {
            let escaped = text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let cdata = text.replace("]]>", "");
            for title in [escaped, format!("<![CDATA[{cdata}]]>")] {
                let xml = format!("<msg><appmsg><title>{title}</title><type>999</type></appmsg></msg>");
                let shape = xml_shape(&xml);
                proptest::prop_assert_eq!(
                    shape.map(|s| (s.tags.into_iter().collect::<Vec<_>>(), s.app_type)),
                    Some((names(&["appmsg", "msg", "title", "type"]).unwrap_or_default(), Some(999)))
                );
            }
        }

        /// 任何内容都扫描得完，不 panic。
        #[test]
        fn any_content_is_scanned(text in "[<>/!?\\[\\]CDAT&;\"' a-m\u{5f20}-]{0,60}") {
            let _ = xml_shape(&text);
            let _ = xml_shape(&format!("<msg>{text}</msg>"));
        }
    }
}
