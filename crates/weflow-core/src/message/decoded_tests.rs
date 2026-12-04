//! 给人读的文字只在 CDATA 之外解码一次实体（#1199）：聊天窗口、导出和引用的预览读同一条消息得到相同的文字
//! （#1572）。

use proptest::prelude::*;
use weflow_native::msg_row::MsgRow;
use weflow_native::quote::QUOTE;

use super::parse_message_content;
use super::xml::samples::{self, Form};
use crate::chat_msg::{map_msg_rows, ChatMessage};

/// 拍一拍的 `local_type`。
const PAT: i64 = (62 << 32) | 49;

/// 聊天窗口的一条消息。
fn window(local_type: i64, content: &str) -> ChatMessage {
    let row = MsgRow {
        local_type,
        content: content.into(),
        ..MsgRow::default()
    };
    map_msg_rows(vec![row], "wxid_bob", &"wxid_me".into()).remove(0)
}

/// 导出的文字。
fn text(local_type: i64, content: &str) -> String {
    parse_message_content(content, local_type, None, None, None).unwrap_or_default()
}

/// 原样的 `xml`、带发送者行的，以及整条转义过一次的。
fn kept(xml: &str) -> [String; 4] {
    let escaped = Form::Named.write(xml);
    [
        xml.to_string(),
        format!("wxid_bob:\n{xml}"),
        escaped.clone(),
        format!("wxid_bob:\n{escaped}"),
    ]
}

/// 引用了 `refer`（`<refermsg>` 里的内容）的回复，回复的文字是 `ok`。
fn reply(refer: &str) -> String {
    format!(
        "<msg><appmsg><title>ok</title><type>57</type><refermsg><displayname>Bob</displayname>{refer}</refermsg>\
         </appmsg></msg>"
    )
}

/// 回复 `refer` 在聊天窗口和导出中引用的内容都是 `said`。
fn assert_quoted(refer: &str, said: &str) {
    let xml = reply(refer);
    for content in kept(&xml) {
        let m = window(QUOTE, &content);
        assert_eq!(m.quoted_content.as_deref(), Some(said), "{content}");
        assert_eq!(
            text(QUOTE, &content),
            format!("ok[引用 Bob：{said}]"),
            "{content}"
        );
    }
}

/// 位置、群公告、链接和不认识的类型的文字：CDATA 里的原样，之外的解码一次，聊天窗口和导出读的相同；
/// CDATA 里写着的标签是文字。
#[test]
fn a_place_an_announcement_and_a_title_read_the_same_in_the_window_and_the_export() {
    let app = |inside: &str| format!("<msg><appmsg>{inside}</appmsg></msg>");
    for (local_type, xml, line, exported) in [
        (
            48,
            "<msg><location x=\"1\" y=\"2\" label=\"Caf&#233; &quot;A&gt;B&quot;\" poiname=\"a &#x26; b\"/></msg>"
                .to_string(),
            "[位置] Café \"A>B\"",
            "[位置] a & b Café \"A>B\" (1,2)",
        ),
        (
            48,
            "<msg><location x=\"1\" y=\"2\"/><label><![CDATA[a &amp; \"</label>\"]]></label></msg>".into(),
            "[位置] a &amp; \"</label>\"",
            "[位置] a &amp; \"</label>\" (1,2)",
        ),
        (
            49,
            "<msg><appmsg><title>t</title><type>5</type></appmsg><location label=\"Caf&#233;\"/></msg>".into(),
            "[位置] Café",
            "[位置] Café",
        ),
        (
            49,
            app("<textannouncement><![CDATA[a &amp; b]]></textannouncement><type>87</type>"),
            "[群公告] a &amp; b",
            "[群公告] a &amp; b",
        ),
        (
            49,
            app("<title><![CDATA[写 </title> 和 <type>6</type> &amp;]]></title><type>5</type>"),
            "[链接] 写 </title> 和 <type>6</type> &amp;",
            "[链接] 写 </title> 和 <type>6</type> &amp;",
        ),
        (
            12345,
            "<msg><title><![CDATA[a &amp; </title> b]]></title></msg>".into(),
            "a &amp; </title> b",
            "",
        ),
        (
            12345,
            "<msg><title>&quot;&gt; &lt;/title&gt; &amp;lt;</title></msg>".into(),
            "\"> </title> &lt;",
            "",
        ),
    ] {
        for content in kept(&xml) {
            assert_eq!(window(local_type, &content).parsed_content, line, "{content}");
            if !exported.is_empty() {
                assert_eq!(text(local_type, &content), exported, "{content}");
            }
        }
    }
    let m = window(
        48,
        "<msg><location x=\"1\" y=\"2\" poiname=\"Caf&#233;\"/></msg>",
    );
    assert_eq!(m.location_poiname.as_deref(), Some("Café"));
}

/// 系统消息的文字去掉发送者行和 XML 声明，没有放在 CDATA 里的 `<replacemsg>` 只写它自己的文字，
/// 聊天窗口和导出相同。
#[test]
fn a_notice_reads_the_same_in_the_window_and_the_export() {
    for (xml, said) in [
        (
            "<?xml version=\"1.0\"?>\n<msg>\n<a>甲</a>\n<b>乙</b></msg>",
            "甲 乙",
        ),
        (
            "<sysmsg type=\"revokemsg\"><revokemsg><session>room</session><msgid>1</msgid>\
             <replacemsg>\"A &amp; B\" 撤回了一条消息</replacemsg></revokemsg></sysmsg>",
            "\"A & B\" 撤回了一条消息",
        ),
        (
            "<revokemsg><session>room</session><replacemsg>x</replacemsg></revokemsg>",
            "x",
        ),
    ] {
        let escaped = Form::Named.write(xml);
        for content in [
            xml.to_string(),
            format!("1@chatroom:\n{xml}"),
            format!("1@chatroom:\n{escaped}"),
        ] {
            assert_eq!(window(10000, &content).parsed_content, said, "{content}");
            assert_eq!(text(10000, &content), said, "{content}");
        }
    }
}

/// 整条转义过的 app 消息在聊天窗口里也读出标题、地址和描述。
#[test]
fn a_message_escaped_as_a_whole_has_its_fields_in_the_window() {
    let xml = "<msg><appmsg><title>a &amp; b</title><des>d</des><type>5</type>\
               <url>https://h/?a=1&amp;b=2</url></appmsg></msg>";
    for content in kept(xml) {
        let m = window(49, &content);
        assert_eq!(m.link_title(), Some("a & b"), "{content}");
        let t = m.t49.expect("app fields");
        assert_eq!(t.link_url.as_deref(), Some("https://h/?a=1&b=2"));
        assert_eq!(t.app_msg_desc.as_deref(), Some("d"));
    }
}

/// 图片缩略图的地址与别的地址一样解码一次实体。
#[test]
fn an_image_s_thumbnail_address_is_decoded_once() {
    let xml = "<msg><img cdnthumburl=\"https://t/?a=1&amp;b=&#38;lt;\"/></msg>";
    for content in kept(xml) {
        let m = window(3, &content);
        assert_eq!(
            m.cdn_thumb_url.as_deref(),
            Some("https://t/?a=1&b=&lt;"),
            "{content}"
        );
    }
}

/// 拍一拍的标题和「拍了拍」那一句与其他文字一样读：CDATA 里的原样，之外的解码一次，写着的标签是文字。
#[test]
fn a_pat_is_read_like_any_text() {
    let titled =
        |title: &str| format!("<msg><appmsg><title>{title}</title><type>62</type></appmsg></msg>");
    let untitled = |des: &str| {
        format!("<msg><appmsg><title></title><des>{des}</des><type>62</type></appmsg></msg>")
    };
    for (xml, said) in [
        (
            titled("<![CDATA[A &amp; B 拍了拍 C]]>"),
            "A &amp; B 拍了拍 C",
        ),
        (titled("Caf&#233; 拍了拍 C"), "Café 拍了拍 C"),
        (titled("写 &lt;/title&gt; 拍了拍 C"), "写 </title> 拍了拍 C"),
        (
            titled("<![CDATA[写 </title> 拍了拍 C]]>"),
            "写 </title> 拍了拍 C",
        ),
        (
            titled("<![CDATA[<refermsg> 拍了拍 C]]>"),
            "<refermsg> 拍了拍 C",
        ),
        (
            untitled("<![CDATA[我拍了拍 A &amp; B]]>"),
            "我拍了拍 A &amp; B",
        ),
        (untitled("<![CDATA[我拍了拍 <b>]]>"), "我拍了拍 <b>"),
        (untitled("我拍了拍 &lt;b&gt;"), "我拍了拍 <b>"),
        (untitled("我拍了拍 Caf&#233;"), "我拍了拍 Café"),
    ] {
        for content in kept(&xml) {
            assert_eq!(window(PAT, &content).parsed_content, said, "{content}");
            assert_eq!(text(PAT, &content), said, "{content}");
        }
    }
}

/// 回复的文字在聊天窗口和导出中相同：它自己的 `<title>`，CDATA 里的原样，之外的解码一次。
#[test]
fn a_reply_says_the_same_in_the_window_and_the_export() {
    for (title, said) in [
        ("<![CDATA[a &amp; b]]>", "a &amp; b"),
        ("Caf&#233; &#x26;", "Café &"),
        ("<![CDATA[写 </title> 就行]]>", "写 </title> 就行"),
        ("<![CDATA[<refermsg> 是什么]]>", "<refermsg> 是什么"),
    ] {
        let xml = format!(
            "<msg><appmsg><title>{title}</title><type>57</type><refermsg><type>1</type><displayname>Bob</displayname>\
             <content>hi</content></refermsg></appmsg></msg>"
        );
        for content in kept(&xml) {
            assert_eq!(window(QUOTE, &content).parsed_content, said, "{content}");
            assert_eq!(
                text(QUOTE, &content),
                format!("{said}[引用 Bob：hi]"),
                "{content}"
            );
        }
    }
}

/// 被引用的文字写成 CDATA 时原样保留，里面写着的标签是文字；之外的实体解码一次。
#[test]
fn quoted_text_in_cdata_is_kept_as_written() {
    for (refer, said) in [
        ("<type>1</type><content><![CDATA[a &amp; b]]></content>", "a &amp; b"),
        ("<type>1</type><content><![CDATA[x </content> y]]></content>", "x </content> y"),
        ("<type>1</type><content>x &amp; <![CDATA[&amp;]]></content>", "x & &amp;"),
        (
            "<type>1</type><content>full</content><selectedcontent><![CDATA[&#233;]]></selectedcontent>",
            "&#233;",
        ),
        ("<type>49</type><content><![CDATA[a &amp; b]]></content>", "a &amp; b"),
        ("<content><![CDATA[a &amp; b]]></content>", "a &amp; b"),
    ] {
        assert_quoted(refer, said);
    }
}

/// 被引用的内容是 XML 时，其中的标题按它自己的写法读：CDATA 里的原样，不论 XML 是原样放着、
/// 整个放在 CDATA 里还是转义过的。
#[test]
fn a_title_in_quoted_xml_is_read_as_written() {
    let link =
        |title: &str| format!("<msg><appmsg><title>{title}</title><type>5</type></appmsg></msg>");
    let cdata = link("<![CDATA[a &amp; b]]>");
    for (content, said) in [
        (cdata.clone(), "a &amp; b"),
        (Form::Named.write(&cdata), "a &amp; b"),
        (format!("<![CDATA[{}]]>", link("a &amp; b")), "a & b"),
        (link("a &amp; b"), "a & b"),
    ] {
        assert_quoted(
            &format!("<type>49</type><content>{content}</content>"),
            said,
        );
    }
}

/// 被引用者的名字与预览一样是一行；没有换行的名字原样保留，其中的全角空格和连续空格是名字的一部分。
#[test]
fn a_quoted_sender_is_on_one_line() {
    for (name, read) in [
        ("A&#x0A;B", "A B"),
        ("A&#13;&#10; B", "A B"),
        ("A\n  B", "A B"),
        ("<![CDATA[A\nB]]>", "A B"),
        ("A&#x3000; B", "A\u{3000} B"),
    ] {
        let xml = format!(
            "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>1</type><displayname>{name}</displayname>\
             <content>hi</content></refermsg></appmsg></msg>"
        );
        for content in kept(&xml) {
            let m = window(QUOTE, &content);
            assert_eq!(m.quoted_sender.as_deref(), Some(read), "{content}");
            assert_eq!(
                text(QUOTE, &content),
                format!("ok[引用 {read}：hi]"),
                "{content}"
            );
        }
    }
}

/// 笔记正文的实体只解码一次，CDATA 里的原样。
#[test]
fn a_note_is_decoded_once() {
    let record = |desc: &str| {
        format!("<recordinfo><datalist><dataitem datatype=\"1\"><datadesc>{desc}</datadesc></dataitem></datalist></recordinfo>")
    };
    let note = |record: &str| {
        format!("<msg><appmsg><title>t</title><type>24</type><recorditem>{record}</recorditem></appmsg></msg>")
    };
    for (desc, said) in [
        ("&#38;lt;", "&lt;"),
        ("&#x26;amp;", "&amp;"),
        ("&amp;#233;", "&#233;"),
        ("a&#x0A;b &#32;c", "a\nb  c"),
        ("<![CDATA[a &amp; &#233;]]>", "a &amp; &#233;"),
    ] {
        // 原样放着的、转义过的，以及（记录里没有 CDATA 时）整个放在 CDATA 里的记录
        let mut records = vec![record(desc), Form::Named.write(&record(desc))];
        if !desc.contains("CDATA") {
            records.push(format!("<![CDATA[{}]]>", record(desc)));
        }
        for record in records {
            let content = note(&record);
            assert_eq!(text(49, &content), format!("[笔记]\n{said}"), "{content}");
        }
    }
}

proptest! {
    #![proptest_config(crate::property_cases(256))]

    /// 任意回复的文字，不论用哪种写法、整条有没有转义，聊天窗口和导出读出的都是它（#1572）。
    #[test]
    fn any_reply_says_the_same_in_the_window_and_the_export(
        said in samples::text().prop_filter("没有文字", |t| !t.is_empty()),
        look in prop::sample::select(&["", "</title>", "<refermsg>", "</appmsg>", "<type>6</type>"][..]),
        form in samples::form(),
        whole in prop::bool::ANY,
    ) {
        let said = format!("{said}{look}");
        let xml = format!(
            "<msg><appmsg><title>{}</title><type>57</type><refermsg><type>1</type><content>hi</content></refermsg>\
             </appmsg></msg>",
            form.write(&said)
        );
        let content = if whole { Form::Named.write(&xml) } else { xml };
        prop_assert_eq!(window(QUOTE, &content).parsed_content, said.as_str(), "{}", content);
        prop_assert_eq!(text(QUOTE, &content), format!("{said}[引用 hi]"), "{}", content);
    }

    /// 任意拍一拍的标题，不论用哪种写法、整条有没有转义，读出的都是它（#1572）。
    #[test]
    fn any_pat_title_reads_as_written(
        who in samples::text().prop_filter("没有文字", |t| !t.is_empty()),
        look in prop::sample::select(&["", "</title>", "<refermsg>", "</appmsg>"][..]),
        form in samples::form(),
        whole in prop::bool::ANY,
    ) {
        let said = format!("{who}{look} 拍了拍 C");
        let xml = format!("<msg><appmsg><title>{}</title><type>62</type></appmsg></msg>", form.write(&said));
        let content = if whole { Form::Named.write(&xml) } else { xml };
        prop_assert_eq!(window(PAT, &content).parsed_content, said.as_str(), "{}", content);
        prop_assert_eq!(text(PAT, &content), said.as_str(), "{}", content);
    }
}
