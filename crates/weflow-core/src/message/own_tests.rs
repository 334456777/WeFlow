//! 一条消息自己的各字段与它带着的别的消息（被引用的消息、聊天记录的条目）无关（#1627）。

use std::collections::BTreeMap;

use proptest::prelude::*;
use serde_json::Value;

use super::appmsg::{app_message_kind, extract_arkme_app_message_meta_in};
use super::export_msg_of;
use super::kind::{convert_message_type_in, message_type_name_in};
use super::link::extract_html_link_card;
use super::parse_message_content;
use super::transfer::transfer_parties;
use super::xml::samples::Form;
use super::xml::MsgXml;
use super::ExportMsg;
use crate::chat_msg::{map_msg_rows, summary_line};
use weflow_native::msg_row::MsgRow;
use weflow_native::quote::{reply_text, QUOTE};

/// 拍一拍的 `local_type`。
const PAT: i64 = (62 << 32) | 49;

/// 各处读的元素，除了 `<type>`。
const TAGS: &[&str] = &[
    "title",
    "des",
    "desc",
    "description",
    "url",
    "shareurl",
    "shareurlopen",
    "shareurloriginal",
    "shorturl",
    "dataurl",
    "lowurl",
    "streamvideoweburl",
    "weburl",
    "appname",
    "sourcename",
    "sourcedisplayname",
    "sourceusername",
    "thumburl",
    "cdnthumburl",
    "cdnmidimgurl",
    "cdnurl",
    "imgname",
    "cover",
    "coverurl",
    "thumb_url",
    "musicurl",
    "playurl",
    "songname",
    "songalbumurl",
    "singername",
    "mvSingerName",
    "playlength",
    "duration",
    "videoPlayDuration",
    "avatar",
    "nickname",
    "displayname",
    "finderusername",
    "findernickname",
    "finderobjectid",
    "objectid",
    "filename",
    "fileext",
    "totallen",
    "datasize",
    "filesize",
    "md5",
    "filemd5",
    "emoticonmd5",
    "wishmessage",
    "skuimgurl",
    "skuprice",
    "feedesc",
    "pay_memo",
    "payer_username",
    "receiver_username",
    "paysubtype",
    "receivertitle",
    "sendertitle",
    "textannouncement",
    "nativeurl",
    "label",
    "poiname",
];

/// 元素 `tag` 的一个值：数字、MD5 和地址各按元素写，其他是以 `who` 开头的文字。
fn value_of(tag: &str, who: &str) -> String {
    let digit = if who == "own" { "1" } else { "2" };
    match tag {
        "playlength" | "duration" | "videoPlayDuration" | "totallen" | "datasize" | "filesize" => {
            digit.repeat(3)
        }
        "paysubtype" => if who == "own" { "1" } else { "3" }.into(),
        "md5" | "filemd5" | "emoticonmd5" => format!("{digit}a").repeat(16),
        "imgname" | "cdnmidimgurl" => format!("{digit}b").repeat(16),
        "nativeurl" => format!("wxpay://c2cbizmessagehandler/hongbao/receivehongbao?{who}"),
        _ if tag.ends_with("url") || tag == "avatar" => format!("https://{who}.example/{tag}"),
        _ => format!("{who}-{tag}"),
    }
}

/// 有 `tag` 的值的元素。
fn element(tag: &str, who: &str) -> String {
    format!("<{tag}>{}</{tag}>", value_of(tag, who))
}

/// 什么元素和属性都有的一条消息：图片、视频、语音、表情、位置和 app 消息的，它自己也引用了一条。
fn everything() -> String {
    let md5 = value_of("md5", "other");
    let hex = value_of("imgname", "other");
    let fields: String = TAGS.iter().map(|tag| element(tag, "other")).collect();
    format!(
        "<msg username=\"wxid_o\" nickname=\"other\" bigheadimgurl=\"https://other.example/b\">\
         <img md5=\"{md5}\" aeskey=\"other\" encryver=\"9\" cdnthumburl=\"{hex}\" cdnmidimgurl=\"{hex}\" imgname=\"{hex}\" \
         length=\"9\" hdlength=\"9\"/>\
         <videomsg md5=\"{md5}\" rawmd5=\"{md5}\" playlength=\"88\"/><voicemsg voicelength=\"88000\"/>\
         <emoji md5=\"{md5}\" cdnurl=\"https://other.example/e\" thumburl=\"https://other.example/t\"/>\
         <location x=\"8.8\" y=\"9.9\" label=\"other-place\" poiname=\"other-poi\"/>\
         <appmsg appid=\"\" sdkver=\"0\">{fields}<type>2000</type>\
         <finderFeed><nickname>other-finder</nickname><avatar>https://other.example/a</avatar><desc>other-feed</desc>\
         </finderFeed><refermsg><type>1</type><svrid>8</svrid><title>other-nested</title><content>x</content></refermsg>\
         <md5>{md5}</md5></appmsg></msg>"
    )
}

/// 被引用的内容怎样写在 `<refermsg>` 的 `<content>` 里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept {
    /// 转义过一层，微信通常这样写。
    Escaped,
    /// 整个放在 CDATA 里。
    Cdata,
    /// 原样放着。
    Raw,
}

impl Kept {
    const ALL: [Self; 3] = [Self::Escaped, Self::Cdata, Self::Raw];

    fn write(self, xml: &str) -> String {
        match self {
            Self::Escaped => Form::Named.write(xml),
            Self::Cdata => Form::Cdata.write(xml),
            Self::Raw => xml.to_string(),
        }
    }
}

/// 引用了 `content` 的 `<refermsg>`。它说被引用的是图片，所以被引用内容的预览总是 `[图片]`。
fn refer(content: &str) -> String {
    format!(
        "<refermsg><type>3</type><svrid>7</svrid><fromusr>wxid_b</fromusr><displayname>B</displayname>\
         <content>{content}</content></refermsg>"
    )
}

/// 聊天记录的 `<recorditem>`，其中的记录自己有标题，条目里什么元素都有，或者只有文字。
fn record_item(kept: Kept, rich: bool) -> String {
    let item = if rich {
        let fields: String = TAGS.iter().map(|tag| element(tag, "other")).collect();
        format!(
            "<dataitem datatype=\"6\"><type>2000</type>{fields}<locitem><label>other-place</label>\
             <poiname>other-poi</poiname></locitem><finderFeed><avatar>https://other.example/a</avatar></finderFeed>\
             <refermsg><type>1</type><svrid>8</svrid><displayname>X</displayname><content>x</content></refermsg>\
             <datadesc>hi</datadesc></dataitem>"
        )
    } else {
        "<dataitem datatype=\"1\"><datadesc>hi</datadesc></dataitem>".into()
    };
    let info = format!("<recordinfo><datalist count=\"1\">{item}</datalist></recordinfo>");
    format!("<recorditem>{}</recorditem>", kept.write(&info))
}

/// 消息的各字段：聊天窗口、导出、`arkme-json` 的元数据、种类、文字、链接卡片、转账双方和查找视频的 MD5。
/// 不含原文和聊天记录的条目。
fn fields(local_type: i64, content: &str) -> BTreeMap<String, String> {
    let row = || MsgRow {
        local_type,
        content: content.into(),
        sender: Some("wxid_bob".into()),
        ..MsgRow::default()
    };
    let mut out = BTreeMap::new();
    let mut put = |name: &str, value: String| {
        out.insert(name.to_string(), value);
    };
    let chat = map_msg_rows(vec![row()], "wxid_bob", &"wxid_me".into()).remove(0);
    put("summary", format!("{:?}", summary_line(&chat)));
    let Value::Object(chat) = serde_json::to_value(&chat).unwrap() else {
        panic!("a message is an object")
    };
    for (name, value) in chat {
        if name != "rawContent" {
            put(&format!("chat.{name}"), value.to_string());
        }
    }
    let mut export = export_msg_of(row(), "wxid_bob", &"wxid_me".into());
    export.content.clear();
    export.chat_record_list = None;
    put(
        "export.md5",
        format!("{:?}", (&export.image_md5, &export.video_md5)),
    );
    put(
        "export.image_dat_name",
        format!("{:?}", export.image_dat_name),
    );
    put(
        "export.emoji",
        format!("{:?}", (&export.emoji_md5, &export.emoji_cdn_url)),
    );
    put(
        "export.file",
        format!(
            "{:?}",
            (
                &export.file_name,
                export.file_size,
                &export.file_ext,
                &export.file_md5
            )
        ),
    );
    put("export", format!("{export:?}"));
    let x = MsgXml::new(content);
    for (name, value) in extract_arkme_app_message_meta_in(&x, local_type).unwrap_or_default() {
        put(&format!("meta.{name}"), value.to_string());
    }
    put(
        "kind",
        format!("{:?}", app_message_kind(content, local_type)),
    );
    put(
        "type",
        format!(
            "{} {}",
            message_type_name_in(local_type, &x),
            convert_message_type_in(local_type, &x)
        ),
    );
    let text = parse_message_content(
        content,
        local_type,
        Some(&"wxid_me".into()),
        Some("wxid_bob"),
        None,
    );
    // 聊天记录从第二行起写条目
    let text = text.unwrap_or_default();
    put("text", text.lines().next().unwrap_or_default().to_string());
    put(
        "reply",
        x.quoted_display()
            .map_or(String::new(), |d| d.reply_text.clone()),
    );
    if local_type == QUOTE {
        put("native reply", reply_text(content));
    }
    put(
        "card",
        extract_html_link_card(content, local_type)
            .map_or(String::new(), |c| format!("{} {}", c.title, c.url)),
    );
    put("parties", format!("{:?}", transfer_parties(content)));
    put(
        "video",
        format!("{:?}", crate::video::parse_video_md5(content)),
    );
    put(
        "sizes",
        format!(
            "{:?}",
            ["length", "hdlength"].map(|name| super::media::written_size(x.own(), name))
        ),
    );
    put(
        "voice",
        format!("{:?}", super::media::voice_seconds(x.own())),
    );
    out
}

/// 两组字段中不同的，写成 `名字: 应有的值 → 读到的值`。
fn differences(want: &BTreeMap<String, String>, got: &BTreeMap<String, String>) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = want.keys().chain(got.keys()).collect();
    names
        .into_iter()
        .filter(|name| want.get(*name) != got.get(*name))
        .map(|name| {
            let show = |fields: &BTreeMap<String, String>| {
                fields
                    .get(name)
                    .map_or("-".to_string(), |v| v.chars().take(80).collect())
            };
            format!("{name}: {} → {}", show(want), show(got))
        })
        .collect()
}

/// 每种消息除了 `<type>` 什么都没有，只带着一条什么都有的消息：它的字段与引用一句文字时相同（#1627）。
#[test]
fn a_bare_message_takes_nothing_from_the_message_it_quotes() {
    let mut found = Vec::new();
    let app_types = [
        "", "1", "3", "4", "5", "6", "8", "17", "19", "24", "33", "51", "53", "57", "62", "76",
        "87", "115", "2000", "2001", "999",
    ];
    let app = app_types.map(|ty| {
        let ty_xml = if ty.is_empty() {
            String::new()
        } else {
            format!("<type>{ty}</type>")
        };
        (
            49,
            format!("app {ty}"),
            format!("<msg><appmsg>{ty_xml}<title/>{{}}</appmsg></msg>"),
        )
    });
    let others = [
        (3, "<msg><img cdnthumburl=\"\"/>{}</msg>"),
        (34, "<msg><voicemsg/>{}</msg>"),
        (43, "<msg><videomsg/>{}</msg>"),
        (47, "<msg><emoji thumburl=\"\"/>{}</msg>"),
        (48, "<msg><location x=\"\"/>{}</msg>"),
        (
            QUOTE,
            "<msg><appmsg><title/><type>57</type>{}</appmsg></msg>",
        ),
        (PAT, "<msg><appmsg><title/><type>62</type>{}</appmsg></msg>"),
        (
            (5 << 32) | 49,
            "<msg><appmsg><title/><type>5</type>{}</appmsg></msg>",
        ),
        (777, "<msg><title/>{}</msg>"),
    ]
    .map(|(t, xml)| (t, format!("{t}"), xml.to_string()));
    for (local_type, name, xml) in app.into_iter().chain(others) {
        let want = fields(local_type, &xml.replace("{}", &refer("hi")));
        for kept in Kept::ALL {
            let got = fields(
                local_type,
                &xml.replace("{}", &refer(&kept.write(&everything()))),
            );
            for difference in differences(&want, &got) {
                found.push(format!("{name} quoting {kept:?}: {difference}"));
            }
        }
        // 这几种不会是聊天记录
        if matches!(local_type, QUOTE | 777 | PAT) {
            continue;
        }
        let want = fields(
            local_type,
            &xml.replace("{}", &record_item(Kept::Cdata, false)),
        );
        for kept in Kept::ALL {
            let got = fields(local_type, &xml.replace("{}", &record_item(kept, true)));
            for difference in differences(&want, &got) {
                found.push(format!("{name} with a record {kept:?}: {difference}"));
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} differences\n{}",
        found.len(),
        found.join("\n")
    );
}

/// 各种导出格式写一条消息时也只写它自己的：除了原文，写出的文件与引用一句文字时逐字节相同（#1627）。
#[test]
fn every_export_format_writes_only_what_the_message_itself_says() {
    let messages: Vec<(i64, &str)> = vec![
        (49, "<msg><appmsg><title/><type>6</type>{}</appmsg></msg>"),
        (49, "<msg><appmsg><title/><type>5</type>{}</appmsg></msg>"),
        (49, "<msg><appmsg><title/><type>3</type>{}</appmsg></msg>"),
        (49, "<msg><appmsg><title/><type>51</type>{}</appmsg></msg>"),
        (49, "<msg><appmsg><title/><type>57</type>{}</appmsg></msg>"),
        (49, "<msg><appmsg><title/><type>87</type>{}</appmsg></msg>"),
        (
            49,
            "<msg><appmsg><title/><type>2000</type>{}</appmsg></msg>",
        ),
        (
            49,
            "<msg><appmsg><title/><type>2001</type>{}</appmsg></msg>",
        ),
        (3, "<msg><img/>{}</msg>"),
        (34, "<msg><voicemsg/>{}</msg>"),
        (43, "<msg><videomsg/>{}</msg>"),
        (47, "<msg><emoji/>{}</msg>"),
        (48, "<msg><location/>{}</msg>"),
    ];
    let rows = |quoted: &str| -> Vec<ExportMsg> {
        messages
            .iter()
            .enumerate()
            .map(|(i, (local_type, xml))| {
                let row = MsgRow {
                    local_id: i64::try_from(i).unwrap() + 1,
                    local_type: *local_type,
                    create_time: Some(1_700_000_000),
                    content: xml.replace("{}", &refer(quoted)),
                    ..MsgRow::default()
                };
                export_msg_of(row, "wxid_bob", &"wxid_me".into())
            })
            .collect()
    };
    for format in crate::export_msg::tests::TEXT_FORMATS {
        let written = |quoted: &str| {
            let rows = rows(quoted);
            let text = crate::export_msg::tests::written(format, &rows);
            // 原文写在哪里都不比较
            rows.iter().fold(text, |text, row| {
                let raw = serde_json::to_string(&row.content).unwrap();
                text.replace(&raw, "\"\"")
                    .replace(&row.content.replace('\'', "''"), "")
            })
        };
        let want = written("hi");
        for kept in Kept::ALL {
            let got = written(&kept.write(&everything()));
            for (want, got) in want.lines().zip(got.lines()) {
                assert_eq!(got, want, "{format} quoting {kept:?}");
            }
            assert_eq!(got.len(), want.len(), "{format} quoting {kept:?}");
        }
    }
}

/// 性质测试用的 app 消息：它的 `<type>`，以及几个元素，各写成自闭合、为空，或者有值（几种写法）。
fn app_parts() -> impl Strategy<Value = (Option<i64>, Vec<String>)> {
    let ty = prop_oneof![
        4 => prop::sample::select(
            &[1_i64, 3, 4, 5, 6, 8, 19, 24, 33, 36, 49, 51, 53, 57, 62, 76, 87, 92, 115, 2000, 2001][..]
        )
        .prop_map(Some),
        1 => (1..3000_i64).prop_map(Some),
        1 => Just(None),
    ];
    let elements = prop::sample::subsequence(TAGS, 0..=10)
        .prop_shuffle()
        .prop_flat_map(|tags| {
            tags.into_iter()
                .map(|tag| {
                    (0..5_u8, super::xml::samples::form()).prop_map(
                        move |(shape, form)| match shape {
                            0 => format!("<{tag}/>"),
                            1 => format!("<{tag}></{tag}>"),
                            _ => format!("<{tag}>{}</{tag}>", form.write(&value_of(tag, "own"))),
                        },
                    )
                })
                .collect::<Vec<_>>()
        });
    (ty, elements)
}

/// 性质测试用的图片、语音、视频、表情和位置：`local_type` 和 `<msg>` 里的元素，各属性可有可无。
fn media_parts() -> impl Strategy<Value = (i64, String)> {
    let hex = value_of("md5", "own");
    let some = move |name: &'static str, value: String| {
        prop::sample::select(vec![
            String::new(),
            format!(" {name}=\"\""),
            format!(" {name}=\"{value}\""),
        ])
    };
    let attributes = move |fields: &[(&'static str, &str)]| {
        fields
            .iter()
            .map(|&(name, value)| {
                let value = if value == "hex" {
                    hex.clone()
                } else {
                    value.into()
                };
                some(name, value)
            })
            .collect::<Vec<_>>()
            .prop_map(|written| written.concat())
    };
    let image = attributes(&[
        ("md5", "hex"),
        ("aeskey", "k"),
        ("encryver", "1"),
        ("cdnthumburl", "hex"),
        ("cdnmidimgurl", "hex"),
    ]);
    let video = attributes(&[("md5", "hex"), ("rawmd5", "hex"), ("playlength", "7")]);
    let voice = attributes(&[("voicelength", "3400")]);
    let emoji = attributes(&[
        ("md5", "hex"),
        ("cdnurl", "http://own/e"),
        ("thumburl", "http://own/t"),
    ]);
    let place = attributes(&[
        ("x", "1.5"),
        ("y", "2.5"),
        ("label", "own"),
        ("poiname", "own-poi"),
    ]);
    prop_oneof![
        image.prop_map(|a| (3, format!("<img{a}/>"))),
        voice.prop_map(|a| (34, format!("<voicemsg{a}/>"))),
        video.prop_map(|a| (43, format!("<videomsg{a}/>"))),
        emoji.prop_map(|a| (47, format!("<emoji{a}/>"))),
        place.prop_map(|a| (48, format!("<location{a}/>"))),
    ]
}

/// 性质测试用的被引用的内容：什么都有的消息，或者它的开头一段（微信截短较长的内容），按各种写法。
fn quoted() -> impl Strategy<Value = String> {
    let whole = everything();
    let len = whole.chars().count();
    (
        prop::sample::select(&Kept::ALL[..]),
        prop_oneof![1 => Just(len), 1 => 0..len],
    )
        .prop_map(move |(kept, n)| {
            // 原样放着的截短之后标签不配对，不知道到哪里为止
            let n = if kept == Kept::Raw { len } else { n };
            kept.write(&whole.chars().take(n).collect::<String>())
        })
}

/// 给人读的文字所在的元素：里面写着什么都只是文字。
const TEXT_TAGS: &[&str] = &[
    "title",
    "des",
    "appname",
    "sourcename",
    "songname",
    "filename",
    "feedesc",
    "pay_memo",
    "wishmessage",
    "textannouncement",
];

/// 文字里写着的像 XML 的片段，没有 `&`：各处读的元素、别的消息、决定种类的元素，以及各处的开始和结束标签。
fn markup_in_text() -> impl Strategy<Value = String> {
    let mut pieces: Vec<String> = TAGS.iter().map(|tag| element(tag, "other")).collect();
    pieces.extend(
        [
            "<type>2000</type>",
            "<type>62</type>",
            "<finderFeed><nickname>other</nickname><desc>other-feed</desc></finderFeed>",
            "<location x=\"8.8\" y=\"9.9\" label=\"other-place\" poiname=\"other-poi\"/>",
            "<appmsg appid=\"\">",
            "</appmsg>",
            "</msg>",
            "</title>",
            "</des>",
            "<title>",
            "<refermsg>",
            "</refermsg>",
            "<recorditem>",
            "</recorditem>",
            "<patmsg>",
            "<sysmsg type=\"x\">",
            "<img md5=\"2a\"/>",
            "<emoji cdnurl=\"https://other.example/e\"/>",
            "怎样写 ",
            "a < b",
            "]]",
        ]
        .map(String::from),
    );
    pieces.push(refer("other"));
    pieces.push(record_item(Kept::Raw, true));
    prop::collection::vec(prop::sample::select(pieces), 1..4).prop_map(|p| p.concat())
}

/// 标题和描述的 CDATA 里写着的元素都是文字，消息自己没有的项不从那里取（#1647）。
#[test]
fn a_message_takes_nothing_from_what_its_cdata_says() {
    let message = |ty: &str, title: &str| {
        format!(
            "<msg><appmsg appid=\"\"><title><![CDATA[{title}]]></title><type>{ty}</type>\
             </appmsg></msg>"
        )
    };
    let said = "怎样写 <url>http://x.example/a</url>";
    let link = fields(49, &message("5", said));
    assert_eq!(link["chat.linkTitle"], format!("{said:?}"));
    assert!(!link.contains_key("chat.linkUrl"), "{link:#?}");
    assert!(!link.contains_key("meta.linkUrl"), "{link:#?}");
    assert_eq!(link["card"], "");
    for (ty, said, kind) in [
        ("999", "<finderFeed>", "card"),
        ("5", "<label>西湖</label>", "link"),
        ("5", "<sourcename>N</sourcename>", "link"),
        ("999", "<musicurl>http://m.example</musicurl>", "card"),
        ("5", "<refermsg><content>x</content></refermsg>", "link"),
        ("", "<type>2000</type>", "card"),
    ] {
        let ty_xml = message(ty, said).replace("<type></type>", "");
        let got = fields(49, &ty_xml);
        assert_eq!(got["kind"], format!("Some({kind:?})"), "{ty_xml}");
        assert_eq!(got["chat.appMsgKind"], format!("{kind:?}"), "{ty_xml}");
    }
    // 写着别的消息的标签时，后面真正的别的消息和各项照读
    let said = "<sysmsg><refermsg><recorditem>";
    let reply = format!(
        "<msg><appmsg appid=\"\"><title><![CDATA[{said}]]></title><type>57</type>{}</appmsg></msg>",
        refer("hi")
    );
    for local_type in [49, QUOTE] {
        let got = fields(local_type, &reply);
        assert_eq!(got["kind"], "Some(\"quote\")", "{local_type}");
        assert_eq!(got["type"], "引用消息 25", "{local_type}");
        assert_eq!(
            got["text"],
            format!("{said}[引用 B：[图片]]"),
            "{local_type}"
        );
        assert_eq!(got["reply"], said, "{local_type}");
        assert_eq!(got["chat.quotedContent"], "\"[图片]\"", "{local_type}");
    }
    let record = format!(
        "<msg><appmsg appid=\"\"><title><![CDATA[<nickname>N</nickname>{said}]]></title><type>19</type>{}\
         </appmsg></msg>",
        record_item(Kept::Cdata, false)
    );
    let text = parse_message_content(&record, 49, None, None, None).unwrap();
    assert_eq!(
        text,
        format!("[转发的聊天记录]<nickname>N</nickname>{said}\nhi")
    );
    // 被引用者的名字里写着的也是文字
    let named = "<msg><appmsg><title>好</title><type>57</type><refermsg><type>3</type><displayname>\
                 <![CDATA[<svrid>8</svrid><content>x</content>]]></displayname><svrid>7</svrid></refermsg></appmsg></msg>";
    let got = fields(49, named);
    assert_eq!(got["meta.quotedSvrid"], "\"7\"", "{got:#?}");
    assert_eq!(
        got["chat.quotedSender"],
        "\"<svrid>8</svrid><content>x</content>\""
    );
    // 元素自己写成 CDATA 的内容照取
    let own ="<msg><appmsg appid=\"\"><title><![CDATA[A & <b>]]></title><type><![CDATA[5]]></type>\
               <url><![CDATA[http://own.example/?a=1&b=2]]></url><appname><![CDATA[App <1>]]></appname></appmsg></msg>";
    let own = fields(49, own);
    assert_eq!(own["chat.linkTitle"], "\"A & <b>\"");
    assert_eq!(own["chat.linkUrl"], "\"http://own.example/?a=1&b=2\"");
    assert_eq!(own["chat.appMsgAppName"], "\"App <1>\"");
    assert_eq!(own["kind"], "Some(\"link\")");
}

proptest! {
    #![proptest_config(crate::property_cases(192))]

    /// 任意一条 app 消息，它的文字里写着什么元素都只是文字：写成 CDATA 与写成实体时，读出的各字段相同（#1647）。
    #[test]
    fn any_app_message_reads_its_cdata_as_text(
        (ty, elements) in app_parts(),
        texts in prop::collection::vec((prop::sample::select(TEXT_TAGS), markup_in_text()), 1..3),
        own_refer in prop::bool::ANY,
        stored in prop::sample::select(&[49_i64, 0, QUOTE][..]),
        first in prop::bool::ANY,
    ) {
        let local_type = match (stored, ty) {
            (0, Some(ty)) => (ty << 32) | 49,
            (0, None) => 49,
            (kept, _) => kept,
        };
        // 拍一拍先解码整条内容的实体
        prop_assume!(local_type != PAT);
        let ty = ty.map_or(String::new(), |ty| format!("<type>{ty}</type>"));
        let message = |form: Form| {
            let texts: String = texts
                .iter()
                .map(|(tag, said)| format!("<{tag}>{}</{tag}>", form.write(said)))
                .collect();
            let refer = if own_refer { refer("hi") } else { String::new() };
            let parts = elements.concat();
            let parts = if first {
                format!("{texts}{ty}{parts}{refer}")
            } else {
                format!("{refer}{ty}{parts}{texts}")
            };
            format!("<msg><appmsg appid=\"\" sdkver=\"0\">{parts}</appmsg></msg>")
        };
        let mut want = fields(local_type, &message(Form::Named));
        let mut got = fields(local_type, &message(Form::Cdata));
        if local_type == QUOTE {
            // 聊天窗口的这一项由数据库层按 `</title>` 截取，没有区分 CDATA
            for name in ["chat.parsedContent", "summary", "native reply"] {
                want.remove(name);
                got.remove(name);
            }
        }
        let differences = differences(&want, &got);
        prop_assert!(differences.is_empty(), "{:#?}\n{}", differences, message(Form::Cdata));
    }

    /// 任意一条 app 消息，不论怎样存、整条有没有转义，引用任意一条消息之后，它自己的各字段都不变；
    /// `<refermsg>` 写在哪里都一样（#1627）。
    #[test]
    fn any_app_message_keeps_its_own_fields_whatever_it_quotes(
        (ty, elements) in app_parts(),
        quoted in quoted(),
        local_type in prop::sample::select(&[49_i64, 0, QUOTE, 777][..]),
        at in 0..12_usize,
        whole in prop::bool::ANY,
    ) {
        let local_type = match (local_type, ty) {
            (0, Some(ty)) => (ty << 32) | 49,
            (0, None) => 49,
            (kept, _) => kept,
        };
        let ty = ty.map_or(String::new(), |ty| format!("<type>{ty}</type>"));
        let message = |quoted: &str| {
            let mut parts = elements.clone();
            parts.insert(0, ty.clone());
            parts.insert(at.min(parts.len()), refer(quoted));
            let xml = format!("<msg><appmsg appid=\"\" sdkver=\"0\">{}</appmsg></msg>", parts.concat());
            if whole { Form::Named.write(&xml) } else { xml }
        };
        let (want, got) = (fields(local_type, &message("hi")), fields(local_type, &message(&quoted)));
        let differences = differences(&want, &got);
        prop_assert!(differences.is_empty(), "{:#?}\n{}", differences, message(&quoted));
    }

    /// 任意一条图片、语音、视频、表情或位置，引用任意一条消息之后，它自己的各字段都不变（#1627）。
    #[test]
    fn any_media_message_keeps_its_own_fields_whatever_it_quotes(
        (local_type, own) in media_parts(),
        quoted in quoted(),
        first in prop::bool::ANY,
        whole in prop::bool::ANY,
    ) {
        let message = |quoted: &str| {
            let refer = format!("<extcommoninfo>{}</extcommoninfo>", refer(quoted));
            let xml = if first {
                format!("<msg>{refer}{own}</msg>")
            } else {
                format!("<msg>{own}{refer}</msg>")
            };
            if whole { Form::Named.write(&xml) } else { xml }
        };
        let (want, got) = (fields(local_type, &message("hi")), fields(local_type, &message(&quoted)));
        let differences = differences(&want, &got);
        prop_assert!(differences.is_empty(), "{:#?}\n{}", differences, message(&quoted));
    }

    /// 任意一条聊天记录，不论其中有什么条目、怎样写，它自己的各字段都不变（#1627）。
    #[test]
    fn any_chat_record_keeps_its_own_fields_whatever_is_in_it(
        (_, elements) in app_parts(),
        kept in prop::sample::select(&Kept::ALL[..]),
        at in 0..12_usize,
        whole in prop::bool::ANY,
    ) {
        let message = |rich: bool| {
            let mut parts = elements.clone();
            parts.insert(0, "<type>19</type>".into());
            parts.insert(at.min(parts.len()), record_item(kept, rich));
            let xml = format!("<msg><appmsg appid=\"\">{}</appmsg></msg>", parts.concat());
            if whole { Form::Named.write(&xml) } else { xml }
        };
        for local_type in [49, (19 << 32) | 49] {
            let (want, got) = (fields(local_type, &message(false)), fields(local_type, &message(true)));
            let differences = differences(&want, &got);
            prop_assert!(differences.is_empty(), "{:#?}\n{}", differences, message(true));
        }
    }
}

/// 转发了位置、视频号视频的聊天记录仍是聊天记录，条目的发送者、大小、文件名和扩展名不是它自己的（#1627）。
#[test]
fn a_chat_record_is_not_what_is_forwarded_in_it() {
    for item in [
        "<dataitem datatype=\"6\"><locitem><label>西湖</label><poiname>断桥</poiname></locitem>\
         <sourcename>Bob</sourcename><datasize>88</datasize></dataitem>",
        "<dataitem datatype=\"22\"><finderFeed><nickname>频道</nickname></finderFeed>\
         <sourcename>Bob</sourcename></dataitem>",
        "<dataitem datatype=\"8\"><datatitle>a.pdf</datatitle><fileext>pdf</fileext><datasize>88</datasize>\
         <sourcename>Bob</sourcename></dataitem>",
    ] {
        let xml = format!(
            "<msg><appmsg appid=\"\"><title>群聊的聊天记录</title><des>Bob: [位置]</des><type>19</type><sourcename />\
             <recorditem><![CDATA[<recordinfo><title>群聊的聊天记录</title><datalist count=\"1\">{item}</datalist>\
             </recordinfo>]]></recorditem></appmsg></msg>"
        );
        let got = fields(49, &xml);
        assert_eq!(got["kind"], "Some(\"chat-record\")", "{item}");
        assert_eq!(got["chat.parsedContent"], "\"[聊天记录] 群聊的聊天记录\"", "{item}");
        assert_eq!(got["text"], "[转发的聊天记录]群聊的聊天记录", "{item}");
        assert_eq!(got["export.file"], "(Some(\"群聊的聊天记录\"), None, None, None)", "{item}");
        for name in ["chat.appMsgSourceName", "meta.appMsgSourceName", "chat.locationPoiname"] {
            assert!(!got.contains_key(name), "{name} of {item}");
        }
    }
}

/// 引用了聊天记录的聊天记录：条目和标题都是它自己的（#1627）。
#[test]
fn the_items_of_a_quoted_record_are_not_the_message_s_own() {
    let item = |said: &str| {
        format!(
            "<recorditem><recordinfo><datalist><dataitem datatype=\"1\" dataid=\"{said}\"><datadesc>{said}</datadesc>\
             </dataitem></datalist></recordinfo></recorditem>"
        )
    };
    let quoted = format!(
        "<msg><appmsg><title>更早</title><nickname>N</nickname><type>19</type>{}</appmsg></msg>",
        item("other")
    );
    for kept in Kept::ALL {
        let refer = refer(&kept.write(&quoted));
        let own = format!("<title>记录</title><type>19</type>{}", item("own"));
        for parts in [format!("{own}{refer}"), format!("{refer}{own}")] {
            let xml = format!("<msg><appmsg>{parts}</appmsg></msg>");
            let text = parse_message_content(&xml, 49, None, None, None).unwrap();
            assert_eq!(text, "[转发的聊天记录]记录\nown", "{xml}");
            let row = MsgRow {
                local_type: 49,
                content: xml.clone(),
                ..MsgRow::default()
            };
            let items = export_msg_of(row, "wxid_bob", &"wxid_me".into()).chat_record_list;
            let said: Vec<_> = items
                .iter()
                .flatten()
                .map(|item| item.datadesc.as_deref())
                .collect();
            assert_eq!(said, [Some("own")], "{xml}");
        }
        let note =
            format!("<msg><appmsg><title/><type>24</type><des>预览</des>{refer}</appmsg></msg>");
        let text = parse_message_content(&note, 49, None, None, None).unwrap();
        assert_eq!(text, "[笔记]\n预览", "{note}");
    }
}
