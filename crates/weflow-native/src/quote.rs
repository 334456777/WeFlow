//! 引用消息（`local_type` 为 [`QUOTE`]）：引用之前一条消息的回复，以及取出回复的文字。

use crate::entities::{decode_entities, element_text};

/// 引用消息的 `local_type`：子类型为 57 的 app 消息，它的 `<appmsg>` XML 中 `<title>` 是回复的文字，
/// `<refermsg>` 是被引用的消息。
pub const QUOTE: i64 = 244_813_135_921;

/// 从引用消息的 `content` 取出回复的文字：它自己的 `<title>`（`own_title`）的文字（[`element_text`]：CDATA
/// 之外的实体解码一次，CDATA 里的原样），去掉制表符和换行符以外的控制字符，再去掉首尾空白；没有 `<title>`
/// 时为空，被引用的消息的标题不算。只解码标题的内容，所以回复里转义过的 `</title>` 属于回复的文字；
/// 整段 XML 都被转义时（解码前没有 `<title>`）先解开这一层。
pub fn reply_text(content: &str) -> String {
    let unescaped;
    let raw = match own_title(content) {
        Some(raw) => raw,
        None => {
            unescaped = decode_entities(content);
            own_title(&unescaped).unwrap_or_default()
        }
    };
    without_controls(&element_text(raw)).trim().to_string()
}

/// app 消息 XML 中它自己的 `<title>`（`own_title`）的文字（[`element_text`]）。用普通的字符串查找：
/// 搜索读到的每条 app 消息都要运行它。
pub(crate) fn title_text(xml: &str) -> Option<String> {
    own_title(xml).map(|raw| element_text(raw).into_owned())
}

/// 里面是别的消息的元素：被引用的消息、拍一拍和聊天记录的条目，各写作开始标签（不带 `>`）和结束标签。
const OTHER_MESSAGES: [(&str, &str); 3] = [
    ("<refermsg", "</refermsg>"),
    ("<patmsg", "</patmsg>"),
    ("<recorditem", "</recorditem>"),
];

/// 消息自己的第一个 `<title>` 与其后第一个 `</title>` 之间的原文，标签不区分 ASCII 大小写；
/// [`OTHER_MESSAGES`] 里的是别的消息的，CDATA 里写着的标签是文字，都不算。
fn own_title(xml: &str) -> Option<&str> {
    const OPEN: &str = "<title>";
    const CLOSE: &str = "</title>";
    let mut from = 0;
    loop {
        let open = find_tag(xml, from, OPEN)?;
        let other = OTHER_MESSAGES
            .iter()
            .find(|(start, _)| begins(&xml[from..open], start));
        let Some((_, close)) = other else {
            let start = open + OPEN.len();
            let end = find_tag(xml, start, CLOSE)?;
            return Some(&xml[start..end]);
        };
        // 别的消息里也可能带着别的消息，它的结束标签原样放在里面，所以到最后一个结束标签为止
        from = tags(xml, from, close).last()? + close.len();
    }
}

/// `xml` 中是否有一个不是自闭合的元素的开始标签 `start`（不带 `>`）。
fn begins(xml: &str, start: &str) -> bool {
    tags(xml, 0, start).any(|p| {
        let rest = &xml[p..];
        !rest.find('>').is_some_and(|gt| rest[..gt].ends_with('/'))
    })
}

/// `xml` 中从 `from` 起第一个 `tag`（以 `<` 开头，不区分 ASCII 大小写）的字节偏移。
fn find_tag(xml: &str, from: usize, tag: &str) -> Option<usize> {
    tags(xml, from, tag).next()
}

/// `xml` 中从 `from` 起每个 `tag`（以 `<` 开头，不区分 ASCII 大小写）的字节偏移，CDATA 里写着的不算。
/// `from` 不在 CDATA 里面。匹配从 `<` 开始，所以偏移落在 `char` 的边界上。
fn tags<'a>(xml: &'a str, from: usize, tag: &'a str) -> impl Iterator<Item = usize> + 'a {
    let bytes = xml.as_bytes();
    brackets(xml, from).filter(move |&p| {
        bytes
            .get(p..p + tag.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(tag.as_bytes()))
    })
}

/// `xml` 中从 `from` 起每个在 CDATA 之外的 `<` 的字节偏移；没有结尾的 CDATA 按标签看。
fn brackets(xml: &str, from: usize) -> impl Iterator<Item = usize> + '_ {
    const OPEN: &str = "<![CDATA[";
    const CLOSE: &str = "]]>";
    let mut at = from;
    std::iter::from_fn(move || loop {
        let p = at + xml[at..].find('<')?;
        let cdata = xml[p..]
            .strip_prefix(OPEN)
            .and_then(|text| text.find(CLOSE));
        match cdata {
            Some(len) => at = p + OPEN.len() + len + CLOSE.len(),
            None => {
                at = p + 1;
                return Some(p);
            }
        }
    })
}

/// 去掉 C0 和 C1 控制字符的 `text`，保留制表符、换行符和回车符。
fn without_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(*c as u32, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F..=0x9F))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn quote(title: &str) -> String {
        format!(
            "wxid_bob:\n<msg><appmsg><title>{title}</title><type>57</type>\
             <refermsg><type>1</type><content>hi</content></refermsg></appmsg></msg>"
        )
    }

    #[test]
    fn a_quote_says_its_title() {
        for (title, said) in [
            ("好的 &amp; 收到", "好的 & 收到"),
            ("<![CDATA[好的]]>", "好的"),
            ("  <![CDATA[ 好的 ]]>\n", "好的"),
            // 回复里写出的标签是回复的文字，不是标题的结尾
            ("写 &lt;/title&gt; 就行", "写 </title> 就行"),
            ("好\u{1}的\t呀", "好的\t呀"),
            ("", ""),
        ] {
            assert_eq!(reply_text(&quote(title)), said, "{title:?}");
        }
        assert_eq!(
            reply_text("<msg><appmsg><TITLE>好的</Title></appmsg></msg>"),
            "好的"
        );
        // 第一个标题是回复，不是被引用的消息的标题
        for content in [
            "<appmsg><title>回复</title><refermsg><title>原文</title></refermsg></appmsg>",
            "<appmsg><refermsg><title>原文</title></refermsg><title>回复</title></appmsg>",
        ] {
            assert_eq!(reply_text(content), "回复", "{content}");
        }
    }

    /// 标题与其他给人读的文字一样读：CDATA 之外的实体（包括数字实体）解码一次，CDATA 里的原样，
    /// 里面写着的标签是文字（#1572）。
    #[test]
    fn a_title_is_decoded_once_outside_cdata() {
        for (title, said) in [
            ("Caf&#233; &#xE9; &amp;#233;", "Café é &#233;"),
            ("<![CDATA[a &amp; b]]>", "a &amp; b"),
            ("\n <![CDATA[a &amp; b]]> \n", "a &amp; b"),
            ("x &amp; <![CDATA[&amp;]]>", "x & &amp;"),
            ("<![CDATA[写 </title> 就行]]>", "写 </title> 就行"),
            ("<![CDATA[<refermsg> 是什么]]>", "<refermsg> 是什么"),
        ] {
            let xml = quote(title);
            assert_eq!(reply_text(&xml), said, "{title:?}");
            assert_eq!(title_text(&xml).as_deref(), Some(said), "{title:?}");
        }
        // 前面的元素在 CDATA 里写着的标签不算
        let xml = "<msg><appmsg><des><![CDATA[<recorditem><title>别的</title>]]></des><title>自己</title></appmsg></msg>";
        assert_eq!(reply_text(xml), "自己");
        assert_eq!(title_text(xml).as_deref(), Some("自己"));
    }

    #[test]
    fn a_quote_escaped_as_a_whole_is_decoded_first() {
        assert_eq!(
            reply_text("&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;好的&lt;/title&gt;&lt;/appmsg&gt;&lt;/msg&gt;"),
            "好的"
        );
    }

    #[test]
    fn a_quote_without_a_title_says_nothing() {
        for content in [
            "<msg><appmsg><type>57</type><refermsg><content>hi</content></refermsg></appmsg></msg>",
            "<msg><appmsg><title>unclosed</appmsg></msg>",
            // 被引用的消息的标题不是回复，不论它怎样写（#1627）
            "<msg><appmsg><title/><refermsg><content>&lt;msg&gt;&lt;title&gt;原文&lt;/title&gt;&lt;/msg&gt;</content>\
             </refermsg></appmsg></msg>",
            "<appmsg><refermsg><content><![CDATA[<title>原文</title>]]></content></refermsg></appmsg>",
            "<appmsg><refermsg><content><title>原文</title><refermsg><title>更早</title></refermsg></content></refermsg>\
             </appmsg>",
            "<appmsg><refermsg><content><title>原文</title>",
            "",
            "<",
            "中文<titl",
        ] {
            assert_eq!(reply_text(content), "", "{content:?}");
        }
    }

    /// 消息的标题是它自己的，不是它带着的别的消息的，不论那条消息怎样写、写在前面还是后面（#1638）。
    #[test]
    fn a_message_is_titled_by_its_own_title() {
        for tag in ["refermsg", "recorditem", "patMsg"] {
            for other in [
                "<content><![CDATA[<title>别的</title>]]></content>".to_string(),
                "<msg><title>别的</title></msg>".into(),
                format!("<title>别的</title><{tag}><title>更早</title></{tag}>"),
            ] {
                let other = format!("<{tag}>{other}</{tag}>");
                for (xml, title) in [
                    (
                        format!("<msg><appmsg><title>自己</title>{other}</appmsg></msg>"),
                        Some("自己"),
                    ),
                    (
                        format!("<msg><appmsg>{other}<title>自己</title></appmsg></msg>"),
                        Some("自己"),
                    ),
                    (format!("<msg><appmsg><title/>{other}</appmsg></msg>"), None),
                    (
                        format!("<msg><appmsg><title /><{tag}/>{other}</appmsg></msg>"),
                        None,
                    ),
                    (format!("<msg><appmsg>{other}</appmsg></msg>"), None),
                ] {
                    assert_eq!(title_text(&xml).as_deref(), title, "{xml}");
                    assert_eq!(reply_text(&xml), title.unwrap_or_default(), "{xml}");
                }
            }
            // 没有内容的不算
            for empty in [format!("<{tag}/>"), format!("<{tag} a=\"1\" />")] {
                let xml = format!("<msg><appmsg>{empty}<title>A &amp;lt; B</title></appmsg></msg>");
                assert_eq!(title_text(&xml).as_deref(), Some("A &lt; B"), "{xml}");
            }
        }
        assert_eq!(title_text("<msg/>"), None);
    }

    proptest! {
        #![proptest_config(crate::property_cases(256))]

        #[test]
        fn any_escaped_reply_reads_back(said in "\\PC*") {
            let escaped = said.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            prop_assert_eq!(reply_text(&quote(&escaped)), said.trim());
        }

        /// 整条转义过的引用消息，回复的文字与没有转义时相同（#1556）。
        #[test]
        fn any_reply_escaped_as_a_whole_reads_the_same(said in "(\\PC|[<>&;]|&lt;|</title>){0,12}") {
            let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            prop_assert_eq!(reply_text(&escape(&quote(&escape(&said)))), said.trim());
        }
    }
}
