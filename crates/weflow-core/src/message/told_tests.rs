//! 一条消息是什么（类型名、种类）与它的文字在各处说的是同一种消息：系统消息、带 `<sysmsg>` 的 app 消息，
//! 以及没有 `<appmsg>` 的 app 消息（#1638）。

use proptest::prelude::*;

use super::appmsg::{app_message_kind, app_type, row_kept_in};
use super::kind::message_type_name_in;
use super::quote::is_text_quote_message_in;
use super::xml::samples::{self, Form};
use super::xml::MsgXml;
use super::{export_msg_of, parse_message_content};
use crate::chat_msg::{map_msg_rows, ChatMessage};
use crate::contract::MessageView;
use weflow_native::msg_row::MsgRow;
use weflow_native::quote::QUOTE;

/// 拍一拍的 `local_type`。
const PAT: i64 = (62 << 32) | 49;

/// 存为 app 消息的各种 `local_type`，以及一个不认识的。
const UNLISTED: &[i64] = &[
    49,
    (5 << 32) | 49,
    (6 << 32) | 49,
    (999 << 32) | 49,
    QUOTE,
    PAT,
    12345,
];

fn row(local_type: i64, content: &str) -> MsgRow {
    MsgRow {
        local_type,
        content: content.into(),
        ..MsgRow::default()
    }
}

/// 聊天窗口的一条消息。
fn window(local_type: i64, content: &str) -> ChatMessage {
    map_msg_rows(
        vec![row(local_type, content)],
        "wxid_bob",
        &"wxid_me".into(),
    )
    .remove(0)
}

/// 聊天窗口的消息是否带着 `isSystem`。
fn is_told_system(m: &ChatMessage) -> bool {
    m.t49.as_ref().is_some_and(|t| t.is_system == Some(true))
}

/// 聊天窗口的一行。
fn line(local_type: i64, content: &str) -> String {
    window(local_type, content).parsed_content
}

/// 导出的文字。
fn text(local_type: i64, content: &str) -> String {
    parse_message_content(content, local_type, None, None, None).unwrap_or_default()
}

/// 消息的类型名。
fn name(local_type: i64, content: &str) -> &'static str {
    message_type_name_in(local_type, &MsgXml::new(content))
}

/// `content` 存为 `local_type` 时在各处都是系统消息：没有 app 消息的种类和字段，不是引用，
/// 文字与类型为系统消息的相同。
fn assert_system(local_type: i64, content: &str) {
    let at = format!("{content} as {local_type}");
    assert_eq!(name(local_type, content), "系统消息", "{at}");
    assert_eq!(app_message_kind(content, local_type), None, "{at}");
    assert!(
        !is_text_quote_message_in(local_type, &MsgXml::new(content)),
        "{at}"
    );
    let m = window(local_type, content);
    assert_eq!(
        serde_json::to_value(m.t49.as_deref()).unwrap(),
        serde_json::json!({ "isSystem": true }),
        "{at}"
    );
    assert_eq!(
        (&m.quoted_content, &m.quoted_sender),
        (&None, &None),
        "{at}"
    );
    assert_eq!(m.parsed_content, line(10000, content), "{at}");
    assert_eq!(text(local_type, content), line(10000, content), "{at}");
}

/// 标题等的 CDATA 里写着 `<sysmsg` 的 app 消息是 app 消息，不是系统消息；纯文字里写着的也不算。
#[test]
fn an_app_message_that_mentions_sysmsg_is_an_app_message() {
    let app = |title: &str, rest: &str| {
        format!("<msg><appmsg><title>{title}</title>{rest}</appmsg></msg>")
    };
    for (xml, said, kind, type_name) in [
        (
            app("<![CDATA[看 <sysmsg> 标签]]>", "<type>5</type>"),
            "[链接] 看 <sysmsg> 标签",
            "link",
            "链接消息",
        ),
        (
            app(
                "a.pdf",
                "<des><![CDATA[<sysmsg type=\"x\"><plain>p</plain></sysmsg>]]></des><type>6</type>",
            ),
            "[文件] a.pdf",
            "file",
            "文件消息",
        ),
        (
            app("<![CDATA[<sysmsg>]]>", "<type>57</type>"),
            "<sysmsg>",
            "quote",
            "引用消息",
        ),
    ] {
        for content in [
            xml.clone(),
            format!("wxid_bob:\n{xml}"),
            Form::Named.write(&xml),
        ] {
            let kept = if kind == "quote" {
                QUOTE
            } else {
                (5 << 32) | 49
            };
            for local_type in [49, 12345, kept] {
                let at = format!("{content} as {local_type}");
                assert_eq!(name(local_type, &content), type_name, "{at}");
                assert_eq!(app_message_kind(&content, local_type), Some(kind), "{at}");
                let m = window(local_type, &content);
                assert_eq!(m.app_msg_kind(), Some(kind), "{at}");
                assert_eq!(m.parsed_content, said, "{at}");
                assert_eq!(text(local_type, &content), said, "{at}");
            }
        }
    }
    let words = "看 <sysmsg> 标签";
    assert_eq!(name(12345, words), "其他消息");
    assert_eq!(
        (line(12345, words), text(12345, words)),
        (words.into(), words.into())
    );
}

/// 不在类型表中、自己带 `<sysmsg>` 的消息在各处都是系统消息，不论存为哪种 app 消息。
#[test]
fn a_message_with_its_own_sysmsg_is_a_system_message_everywhere() {
    let refer =
        "<refermsg><type>1</type><displayname>B</displayname><content>hi</content></refermsg>";
    for (xml, said) in [
        ("<sysmsg type=\"x\"><plain>p</plain></sysmsg>".to_string(), "p"),
        (
            "<msg><appmsg><title>T</title><type>5</type></appmsg><sysmsg type=\"x\"><title>N</title></sysmsg></msg>"
                .into(),
            "N",
        ),
        (
            format!("<sysmsg type=\"x\"><title>N</title><type>57</type>{refer}</sysmsg>"),
            "N",
        ),
        (
            format!("<msg><appmsg><title>T</title><type>57</type>{refer}</appmsg><sysmsg><text>N</text></sysmsg></msg>"),
            "N",
        ),
    ] {
        for content in [xml.clone(), format!("wxid_bob:\n{xml}"), Form::Named.write(&xml)] {
            assert_eq!(line(10000, &content), said, "{content}");
            for &local_type in UNLISTED {
                assert_system(local_type, &content);
            }
        }
    }
}

/// 类型是系统消息的、别的类型表中的消息没有 `isSystem`，内容里写着 `<sysmsg>` 也一样（#1647）。
#[test]
fn only_a_message_whose_content_tells_is_marked_as_a_system_message() {
    let notice = "<sysmsg type=\"x\"><plain>p</plain></sysmsg>";
    for local_type in [
        10000,
        10002,
        (7 << 32) | 10002,
        1,
        3,
        34,
        42,
        43,
        47,
        48,
        50,
    ] {
        assert!(!is_told_system(&window(local_type, notice)), "{local_type}");
    }
    let pat = "<msg><appmsg><title>A 拍了拍 B</title><type>62</type></appmsg></msg>";
    assert!(is_told_system(&window(PAT, pat)));
    assert!(is_told_system(&window(49, pat)));
    assert!(!is_told_system(&window(49, &pat.replace("62", "5"))));
}

/// 存为 `(<type> << 32) | 49`、没有 `<appmsg>` 的 app 消息，类型名、聊天窗口的一行和导出的文字都按存下的 `<type>`
/// 在表中的那一行：标签和标题，没有标题时只有标签。
#[test]
fn an_app_message_without_appmsg_is_read_by_the_type_it_is_kept_as() {
    for (content, title) in [
        ("words", ""),
        ("<msg/>", ""),
        ("<msg><title>T</title></msg>", "T"),
        (
            "wxid_bob:\n<msg><title>T</title><url>https://a</url></msg>",
            "T",
        ),
        ("&lt;msg&gt;&lt;title&gt;T&lt;/title&gt;&lt;/msg&gt;", "T"),
    ] {
        for ty in (1..=2100_i64).filter(|ty| app_type(&ty.to_string()).is_some()) {
            let kept = (ty << 32) | 49;
            // 拍一拍按整条内容写
            if kept == PAT {
                continue;
            }
            let row = row_kept_in(kept).unwrap();
            let at = format!("{content} as {ty}");
            assert_eq!(name(kept, content), row.name, "{at}");
            let said = match ty {
                // 没有标签的
                1 | 57 if !title.is_empty() => title.to_string(),
                // 只有标签的：转账写金额，表情没有文字，群公告写它的正文
                8 | 87 | 2000 => row.tag.to_string(),
                _ => format!("{} {title}", row.tag).trim().to_string(),
            };
            assert_eq!(line(kept, content), said, "{at}");
            let full = text(kept, content);
            match ty {
                // 导出写条目和正文，换行写标题
                19 => assert!(full.starts_with("[转发的聊天记录]"), "{at}: {full}"),
                24 => assert!(full.starts_with(row.tag), "{at}: {full}"),
                _ => assert_eq!(full, said, "{at}"),
            }
        }
    }
}

/// 性质测试用的内容的片段。
const PIECES: &[&str] = &[
    "<msg>",
    "</msg>",
    "<appmsg>",
    "</appmsg>",
    "<title>T</title>",
    "<title><![CDATA[<sysmsg>]]></title>",
    "<type>5</type>",
    "<type>57</type>",
    "<type>999</type>",
    "<refermsg><type>1</type><content>q</content></refermsg>",
    "<refermsg><type>10002</type><content><sysmsg>x</sysmsg></content></refermsg>",
    "<sysmsg type=\"x\">",
    "</sysmsg>",
    "<plain>p</plain>",
    "<finderUsername>v2_x</finderUsername>",
    "words",
    "wxid_a:\n",
];

/// 系统消息的提示，各种界面语言的文字，以及它的一种写法。
fn notice() -> impl Strategy<Value = (&'static str, String)> {
    let words = prop::sample::select(
        &[
            "\"Bob\" 撤回了一条消息",
            "你撤回了一条消息",
            "\"Bob\" 收回了一則訊息",
            "You recalled a message",
            "\"Bob\" recalled a message",
            "\"Bob\"邀请\"Carol\"加入了群聊",
            "\"Bob\" invited \"Carol\" to the group chat",
            "群聊人数已达 100",
            "群公告：10:30\n集合",
        ][..],
    );
    (words, samples::form(), 0..9_usize).prop_map(|(words, form, shape)| {
        let written = form.write(words);
        let cdata = Form::Cdata.write(words);
        let sysmsg = |body: String| format!("<sysmsg type=\"x\">{body}</sysmsg>");
        let written = match shape {
            0 => Form::Named.write(words),
            1 => sysmsg(format!(
                "<revokemsg><content>{written}</content><revoketime>0</revoketime></revokemsg>"
            )),
            2 => sysmsg(format!(
                "<revokemsg><session>room</session><replacemsg>{cdata}</replacemsg></revokemsg>"
            )),
            3 => format!(
                "<revokemsg><session>room</session><replacemsg>{written}</replacemsg></revokemsg>"
            ),
            4 => sysmsg(format!("<plain>{written}</plain><title>t</title>")),
            5 => sysmsg(format!("<text>{written}</text>")),
            6 => sysmsg(format!("<title>{written}</title>")),
            7 => sysmsg(format!("<template>{cdata}</template>")),
            _ => format!("<a>{written}</a>"),
        };
        (words, written)
    })
}

proptest! {
    #![proptest_config(crate::property_cases(512))]

    /// 任意系统消息的文字在聊天窗口、导出和查询命令中相同，与前面的发送者、XML 声明和整条有没有转义无关（#1638）。
    #[test]
    fn any_notice_reads_the_same_everywhere(
        (words, notice) in notice(),
        prefix in prop::sample::select(&["", "1@chatroom:\n", "wxid_bob:\n", "gh_a:"][..]),
        declared in prop::bool::ANY,
        whole in prop::bool::ANY,
        local_type in prop::sample::select(&[10000_i64, 10002, (7 << 32) | 10002][..]),
    ) {
        let said = line(10000, &notice);
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        prop_assert_eq!(one_line(&said), one_line(words), "{}", notice);
        let xml = notice.starts_with('<');
        let mut content = notice;
        if xml && declared {
            content = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{content}");
        }
        if xml && whole {
            content = Form::Named.write(&content);
        }
        content = format!("{prefix}{content}");
        prop_assert_eq!(line(local_type, &content), &said[..], "{}", content);
        prop_assert_eq!(text(local_type, &content), &said[..], "{}", content);
        let m = export_msg_of(row(local_type, &content), "1@chatroom", &"wxid_me".into());
        prop_assert_eq!(MessageView::of(&m, &"wxid_me".into()).text, Some(said), "{}", content);
    }

    /// 任意不在类型表中的消息，带着自己的 `<sysmsg>` 时在各处都是系统消息，别的不是（拍一拍除外）；
    /// 聊天窗口的种类是导出判出的种类。
    #[test]
    fn any_unlisted_message_is_one_kind_everywhere(
        local_type in prop::sample::select(UNLISTED),
        pieces in prop::collection::vec(prop::sample::select(PIECES), 0..8),
        whole in prop::bool::ANY,
    ) {
        let mut content = pieces.concat();
        if whole {
            content = Form::Named.write(&content);
        }
        if MsgXml::new(&content).readable_system_once(local_type) {
            assert_system(local_type, &content);
        } else if local_type != PAT {
            prop_assert!(name(local_type, &content) != "系统消息", "{} as {}", content, local_type);
        }
        let kind = app_message_kind(&content, local_type);
        let shown = window(local_type, &content);
        prop_assert_eq!(shown.app_msg_kind(), kind, "{} as {}", content, local_type);
        // 类型不是系统消息的，聊天窗口由 `isSystem` 知道它是（#1647）
        let is_system = name(local_type, &content) == "系统消息";
        prop_assert_eq!(is_told_system(&shown), is_system, "{} as {}", content, local_type);
    }
}
