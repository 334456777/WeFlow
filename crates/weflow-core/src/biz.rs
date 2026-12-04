//! 公众号：关注的公众号、它们推送的文章，以及微信支付的通知。

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::chat_msg::text_message_text;
use crate::contract::{BizArticle, BizMessage, PayRecord};
use crate::message::cdata::cdata_as_text;
use crate::message::xml::{extract_xml_value, unescape_whole, xml_text};
use weflow_native::msg_row::MsgRow;
use weflow_native::session::Session;

/// `primary` 不为空时为它，否则为 `extract_fn` 的结果。
fn fallback_or_empty(primary: &str, extract_fn: impl FnOnce() -> String) -> String {
    if primary.is_empty() {
        extract_fn()
    } else {
        primary.to_string()
    }
}

/// `content_list` 中各个 `<item>` 的文章：没有标题的跳过，没有封面时用 `thumburl`，没有摘要时用 `digest`。
fn parse_biz_content_list(xml_str: &str) -> Vec<BizArticle> {
    if xml_str.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut search_from = 0;
    while let Some(start) = xml_str[search_from..].find("<item>") {
        let abs_start = search_from + start + 6;
        if let Some(end) = xml_str[abs_start..].find("</item>") {
            let item_xml = &xml_str[abs_start..abs_start + end];
            let title = xml_text(item_xml, "title");
            if !title.is_empty() {
                let cover = fallback_or_empty(&xml_text(item_xml, "cover"), || {
                    xml_text(item_xml, "thumburl")
                });
                let summary = fallback_or_empty(&xml_text(item_xml, "summary"), || {
                    xml_text(item_xml, "digest")
                });
                items.push(BizArticle {
                    title,
                    url: xml_text(item_xml, "url"),
                    cover,
                    summary,
                });
            }
            search_from = abs_start + end + 7;
        } else {
            break;
        }
    }
    items
}

/// 微信支付卡片的支付方式：顶行的 key 中写的方式，如「使用零钱支付」中的「零钱」。
/// 其他 key 写的是别的内容（金额、退款），不给出方式。
fn pay_method(xml: &str) -> Option<String> {
    let topline = crate::xml::tag_inner(xml, "topline")?;
    let key = crate::xml::tag_inner(topline, "key")?;
    let word = xml_text(key, "word");
    let method = word.strip_prefix("使用")?.strip_suffix("支付")?.trim();
    (!method.is_empty()).then(|| method.to_string())
}

/// 微信支付卡片的标题中金额之前的状态，如「已支付¥9.99」中的「已支付」。
fn pay_status(title: &str) -> Option<String> {
    let (state, _) = title.split_once(['¥', '￥'])?;
    let state = state.trim();
    (!state.is_empty()).then(|| state.to_string())
}

/// 从消息 `local_id`（收到的时间为 `create_time`）的 XML 中读出一条支付通知；既没有标题也没有描述时为 `None`。
fn parse_pay_xml(xml_str: &str, local_id: i64, create_time: Option<i64>) -> Option<PayRecord> {
    if xml_str.is_empty() {
        return None;
    }
    // 整条转义过的先解开这一层
    let unescaped = unescape_whole(xml_str);
    let xml = cdata_as_text(&unescaped);
    let xml_str = xml.as_ref();
    let title = xml_text(xml_str, "title");
    let description = xml_text(xml_str, "des");
    if title.is_empty() && description.is_empty() {
        return None;
    }
    let merchant_name = {
        let mn = xml_text(xml_str, "display_name");
        if mn.is_empty() {
            crate::locale::tr("WeChat Pay", "微信支付").to_string()
        } else {
            mn
        }
    };
    let pub_time_str = extract_xml_value(xml_str, "pub_time");
    let pub_time: i64 = pub_time_str.parse().unwrap_or(0);
    Some(PayRecord {
        method: pay_method(xml_str),
        status: pay_status(&title),
        title,
        description,
        merchant_name,
        merchant_icon: xml_text(xml_str, "icon_url"),
        timestamp: pub_time,
        local_id,
        create_time,
    })
}

/// 联系人表的行 `contacts` 中用户名以 `gh_` 开头的公众号，每个加上会话表的行 `sessions` 中它那一行最后一条消息的时间
/// （作为 `lastTime`），没有会话或没有时间时为 `null`。
pub fn filter_official_contacts(contacts: &Value, sessions: &[Session]) -> Vec<Value> {
    let last_times: HashMap<&str, Option<i64>> = sessions
        .iter()
        .map(|s| (s.username.as_str(), s.last_timestamp))
        .collect();
    let Some(items) = contacts.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|c| username_of(c).starts_with("gh_"))
        .map(|c| {
            let last_time = last_times.get(username_of(c));
            let mut contact = c.clone();
            if let Some(obj) = contact.as_object_mut() {
                obj.insert("lastTime".to_string(), json!(last_time));
            }
            contact
        })
        .collect()
}

/// 联系人表的一行的 `username`；不是文字时为空。
fn username_of(row: &Value) -> &str {
    row.get("username").and_then(Value::as_str).unwrap_or("")
}

/// 去掉 `<tag>…</tag>` 一段后的 `xml`。
fn without_section(xml: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    match (xml.find(&open), xml.find(&close)) {
        (Some(start), Some(end)) if end > start => {
            format!("{}{}", &xml[..start], &xml[end + close.len()..])
        }
        _ => xml.to_string(),
    }
}

/// 公众号的消息 `messages` 中的推送：图文推送是头条文章和随它发送的其他文章，纯文字推送（文字消息）是它的文字，
/// 读法与聊天窗口相同；去掉首尾空白后没有内容的消息跳过。
pub fn parse_biz_messages(messages: &[MsgRow]) -> Vec<BizMessage> {
    let mut result = Vec::new();
    for msg in messages {
        let content = msg.content.as_str();
        if content.trim().is_empty() {
            continue;
        }
        if msg.local_type == 1 {
            let text = text_message_text(content, msg.sender.as_deref());
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            result.push(BizMessage {
                local_id: msg.local_id,
                create_time: msg.create_time,
                text: text.to_string(),
                title: String::new(),
                description: String::new(),
                url: String::new(),
                cover: String::new(),
                content_list: Vec::new(),
            });
            continue;
        }
        // 整条转义过的先解开这一层；标题等写成 CDATA 的文字里写着的元素不算（#1647）
        let unescaped = unescape_whole(content);
        let content = cdata_as_text(&unescaped);
        // 取头条文章自己的字段，而不是后面列出的其他文章中的第一篇
        let lead = without_section(&content, "content_list");
        let title = xml_text(&lead, "title");
        let des = xml_text(&lead, "des");
        let url = xml_text(&lead, "url");
        let cover = fallback_or_empty(&xml_text(&lead, "cover"), || xml_text(&lead, "thumburl"));
        // 取原文：各篇文章的字段要看到自己的 CDATA 标记
        let content_list =
            parse_biz_content_list(crate::xml::tag_inner(&content, "content_list").unwrap_or(""));

        result.push(BizMessage {
            local_id: msg.local_id,
            create_time: msg.create_time,
            text: String::new(),
            title,
            description: des,
            url,
            cover,
            content_list,
        });
    }
    result
}

/// 微信支付账号的消息 `messages` 中的支付通知；既没有标题也没有描述的消息跳过。
pub fn parse_pay_records(messages: &[MsgRow]) -> Vec<PayRecord> {
    messages
        .iter()
        .filter_map(|msg| parse_pay_xml(&msg.content, msg.local_id, msg.create_time))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_pay_xml() {
        let xml = r"<xml><title>Payment</title><des>¥100</des><display_name>Shop</display_name><pub_time>1700000000</pub_time></xml>";
        let result = json!(parse_pay_xml(xml, 0, None).unwrap());
        assert_eq!(result["title"], "Payment");
        assert_eq!(result["description"], "¥100");
        assert_eq!(result["merchantName"], "Shop");
        assert_eq!(result["timestamp"], 1700000000);
    }

    /// 微信在服务通知中写的微信支付凭证卡片，其中的值是编造的。
    const RECEIPT: &str = "<msg><appmsg><title><![CDATA[已支付¥9.99]]></title>\
        <des><![CDATA[使用零钱支付¥9.99]]></des><type>5</type><mmreader>\
        <template_header><title><![CDATA[微信支付凭证]]></title><pub_time>1700000000</pub_time>\
        <display_name><![CDATA[Shop]]></display_name></template_header>\
        <template_detail><template_show_type>1</template_show_type><line_content><topline>\
        <key><word><![CDATA[使用零钱支付]]></word><color><![CDATA[#888888]]></color></key>\
        <value><word><![CDATA[¥9.99]]></word></value>\
        </topline></line_content></template_detail></mmreader></appmsg>\
        <fromusername><![CDATA[gh_3dfda90e39d6]]></fromusername></msg>";

    #[test]
    fn takes_the_method_and_state_out_of_a_receipt_card() {
        let record = parse_pay_xml(RECEIPT, 0, None).expect("a receipt card is a notice");
        assert_eq!(record.method.as_deref(), Some("零钱"));
        assert_eq!(record.status.as_deref(), Some("已支付"));
        assert_eq!(record.description, "使用零钱支付¥9.99");
        assert_eq!(record.merchant_name, "Shop");
        assert_eq!(record.timestamp, 1700000000);
    }

    #[test]
    fn gives_no_method_or_state_a_notice_does_not_name() {
        // 带标签的几行，没有顶行，标题中没有金额
        let lines = "<msg><appmsg><title>微信支付凭证</title><des>付款金额¥28.00\n支付方式零钱</des></appmsg></msg>";
        let record = parse_pay_xml(lines, 0, None).expect("a notice");
        assert_eq!((record.method, record.status), (None, None));
        // 顶行的 key 中没有写支付方式
        let amount =
            "<topline><key><word>退款金额</word></key><value><word>¥5.00</word></value></topline>";
        assert_eq!(pay_method(amount), None);
        assert_eq!(
            pay_method("<topline><key><word>使用支付</word></key></topline>"),
            None
        );
        assert_eq!(pay_status("￥9.99"), None);
        assert_eq!(pay_status("已退款 ￥5.00").as_deref(), Some("已退款"));
    }

    #[test]
    fn parses_pay_xml_empty() {
        assert!(parse_pay_xml("", 0, None).is_none());
        assert!(parse_pay_xml("<xml><a>1</a></xml>", 0, None).is_none());
    }

    fn row(local_id: i64, create_time: i64, local_type: i64, content: &str) -> MsgRow {
        MsgRow {
            local_id,
            server_id: None,
            local_type,
            sort_seq: None,
            create_time: Some(create_time),
            status: None,
            sender: None,
            is_send: false,
            content: content.into(),
            source: None,
            packed_info: None,
            shard: 0,
            unreadable: false,
        }
    }

    #[test]
    fn reads_native_message_rows() {
        let pay = [row(
            7,
            1700000000,
            49,
            "<msg><appmsg><title>Paid</title><des>¥1.00</des><display_name>Shop</display_name><pub_time>1700000000</pub_time></appmsg></msg>",
        )];
        let records = json!(parse_pay_records(&pay));
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["title"], "Paid");
        assert_eq!(records[0]["localId"], 7);
        assert_eq!(records[0]["createTime"], 1700000000);

        let news = [row(
            8,
            1700000001,
            49,
            "<msg><appmsg><title>Daily</title><des>Digest</des><url>http://n</url><content_list><item><title>A1</title><url>http://a1</url></item></content_list></appmsg></msg>",
        )];
        let parsed = json!(parse_biz_messages(&news));
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["text"], "");
        assert_eq!(parsed[0]["title"], "Daily");
        assert_eq!(parsed[0]["description"], "Digest");
        assert_eq!(parsed[0]["contentList"][0]["title"], "A1");
    }

    #[test]
    fn reads_a_plain_text_push_as_its_text() {
        let texts = [row(9, 1700000002, 1, "  A notice  ")];
        let parsed = json!(parse_biz_messages(&texts));
        assert_eq!(parsed.as_array().unwrap().len(), 1);
        assert_eq!(parsed[0]["text"], "A notice");
        assert_eq!(parsed[0]["title"], "");
        assert_eq!(parsed[0]["description"], "");
        assert_eq!(parsed[0]["url"], "");
        assert_eq!(parsed[0]["contentList"], json!([]));
    }

    #[test]
    fn a_text_push_is_told_by_its_type_and_read_as_the_chat_window_reads_it() {
        let texts = [
            // 以 `<` 开头的文字仍是文字，不当成 XML 解析
            row(1, 1700000000, 1, "<通知>明天停课"),
            row(2, 1700000001, 1, "a\u{1}b\u{7f}c\n第二行"),
        ];
        let parsed = parse_biz_messages(&texts);
        let read: Vec<(&str, &str)> = parsed
            .iter()
            .map(|m| (m.text.as_str(), m.title.as_str()))
            .collect();
        assert_eq!(read, [("<通知>明天停课", ""), ("abc\n第二行", "")]);
        for (m, row) in parsed.iter().zip(&texts) {
            let chat = text_message_text(&row.content, None);
            assert_eq!(m.text, chat.trim(), "{:?}", row.content);
        }
    }

    #[test]
    fn a_message_of_only_white_space_is_no_push() {
        let blank = [
            row(1, 1700000000, 1, " \n\t "),
            row(2, 1700000001, 49, "  "),
            // 去掉控制字符后什么也不剩的文字
            row(3, 1700000002, 1, "\u{1}\u{2}"),
        ];
        assert!(parse_biz_messages(&blank).is_empty());
    }

    #[test]
    fn recognises_official_accounts_in_native_contact_rows() {
        // 联系人表的行没有类型，公众号按用户名识别；`lastTime` 取会话表的行的 `last_timestamp`
        let contacts = json!([
            {"username": "gh_abc", "local_type": 1, "nick_name": "Official"},
            {"username": "gh_def", "local_type": 1, "nick_name": "Other"},
            {"username": "wxid_friend", "local_type": 1, "nick_name": "Friend"}
        ]);
        let session = |username: &str, last_timestamp, sort_timestamp| Session {
            username: username.to_string(),
            last_timestamp: Some(last_timestamp),
            sort_timestamp,
            ..Session::default()
        };
        let sessions = [
            session("gh_abc", 1700000000, 1),
            session("wxid_friend", 1700000002, 1700000002),
        ];
        let result = filter_official_contacts(&contacts, &sessions);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0]["username"], "gh_abc");
        assert_eq!(result[0]["lastTime"], 1700000000);
        assert_eq!(result[1]["username"], "gh_def");
        assert_eq!(result[1]["lastTime"], Value::Null, "no session");
    }

    #[test]
    fn parses_biz_content_list() {
        let xml = r"<content_list><item><title>A1</title><url>http://a1</url><cover>http://img</cover></item><item><title>A2</title><url>http://a2</url></item></content_list>";
        let result = json!(parse_biz_content_list(xml));
        assert_eq!(result.as_array().unwrap().len(), 2);
        assert_eq!(result[0]["title"], "A1");
        assert_eq!(result[1]["title"], "A2");
    }

    /// 文章和支付通知里的地址与文字一样解码一次实体，CDATA 里的原样（#1572）。
    #[test]
    fn the_addresses_of_a_push_are_decoded_once() {
        let news = [row(
            8,
            1_700_000_001,
            49,
            "<msg><appmsg><title>t</title><url>http://n/?a=1&amp;b=2</url><thumburl>http://t/?a=1&#38;b=2</thumburl>\
             <content_list><item><title>A</title><url>http://a/?x=&amp;amp;</url><cover>http://c/?a=1&amp;b=2</cover>\
             </item><item><title>B</title><url><![CDATA[http://b/?x=&amp;]]></url>\
             <thumburl>http://d/?a=1&amp;b=2</thumburl></item></content_list></appmsg></msg>",
        )];
        let push = parse_biz_messages(&news).remove(0);
        assert_eq!(
            (push.url.as_str(), push.cover.as_str()),
            ("http://n/?a=1&b=2", "http://t/?a=1&b=2")
        );
        let articles: Vec<(&str, &str)> = push
            .content_list
            .iter()
            .map(|a| (a.url.as_str(), a.cover.as_str()))
            .collect();
        assert_eq!(
            articles,
            [
                ("http://a/?x=&amp;", "http://c/?a=1&b=2"),
                ("http://b/?x=&amp;", "http://d/?a=1&b=2")
            ]
        );
        let paid = "<msg><title>t</title><icon_url>http://i/?a=1&amp;b=2</icon_url></msg>";
        assert_eq!(
            parse_pay_xml(paid, 0, None).unwrap().merchant_icon,
            "http://i/?a=1&b=2"
        );
    }

    /// 整条转义过的推送和支付通知与别的 app 消息一样先解开这一层（#1572）。
    #[test]
    fn a_push_escaped_as_a_whole_is_read() {
        let xml = "<msg><appmsg><title>A &amp; B</title><des>d</des><url>http://n/?a=1&amp;b=2</url><content_list>\
                   <item><title>C</title></item></content_list></appmsg></msg>";
        let escaped = xml
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let push = parse_biz_messages(&[row(8, 1_700_000_001, 49, &escaped)]).remove(0);
        assert_eq!(
            (push.title.as_str(), push.url.as_str()),
            ("A & B", "http://n/?a=1&b=2")
        );
        assert_eq!(push.content_list.len(), 1);
        assert_eq!(parse_pay_xml(&escaped, 0, None).unwrap().title, "A & B");
    }

    /// 文章和支付通知里给人读的文字解码一次实体，CDATA 里的原样（#1554）。
    #[test]
    fn the_texts_of_a_push_are_decoded_once() {
        let news = [row(
            8,
            1_700_000_001,
            49,
            "<msg><appmsg><title>A &amp; B</title><des>C &amp;amp; D</des><content_list>\
             <item><title>E &amp; F</title><summary>G &#233;</summary></item>\
             <item><title><![CDATA[H &amp; I]]></title><digest><![CDATA[J &lt;]]></digest></item>\
             </content_list></appmsg></msg>",
        )];
        let push = parse_biz_messages(&news).remove(0);
        assert_eq!(
            (push.title.as_str(), push.description.as_str()),
            ("A & B", "C &amp; D")
        );
        let articles: Vec<(&str, &str)> = push
            .content_list
            .iter()
            .map(|a| (a.title.as_str(), a.summary.as_str()))
            .collect();
        assert_eq!(articles, [("E & F", "G é"), ("H &amp; I", "J &lt;")]);

        let record = parse_pay_xml(
            "<msg><appmsg><title>已支付&#165;9.99</title><des>A &amp; B</des><display_name>C &amp; D</display_name>\
             <topline><key><word>使用E &amp; F支付</word></key></topline></appmsg></msg>",
            0,
            None,
        )
        .unwrap();
        assert_eq!(
            (record.title.as_str(), record.status.as_deref()),
            ("已支付¥9.99", Some("已支付"))
        );
        assert_eq!(
            (record.description.as_str(), record.merchant_name.as_str()),
            ("A & B", "C & D")
        );
        assert_eq!(record.method.as_deref(), Some("E & F"));
        // CDATA 里写着的元素是文字（#1647）
        let news = [row(
            8,
            1_700_000_001,
            49,
            "<msg><appmsg><title><![CDATA[怎样写 <url> 和 </title> <cover>c</cover>]]></title><des>d</des><content_list>\
             <item><title><![CDATA[<item><summary>s</summary></item>]]></title><url><![CDATA[http://a/?b=1&c=2]]></url>\
             </item></content_list></appmsg></msg>",
        )];
        let push = parse_biz_messages(&news).remove(0);
        assert_eq!(push.title, "怎样写 <url> 和 </title> <cover>c</cover>");
        assert_eq!((push.url.as_str(), push.cover.as_str()), ("", ""));
        let article = &push.content_list[0];
        assert_eq!(push.content_list.len(), 1, "{:?}", push.content_list);
        assert_eq!(article.title, "<item><summary>s</summary></item>");
        assert_eq!(
            (article.summary.as_str(), article.url.as_str()),
            ("", "http://a/?b=1&c=2")
        );
        let paid =
            "<msg><title><![CDATA[<display_name>N</display_name>]]></title><des>d</des></msg>";
        let record = parse_pay_xml(paid, 0, None).unwrap();
        assert_ne!(record.merchant_name, "N");
        let cdata = "<msg><des><![CDATA[A &amp; B]]></des></msg>";
        assert_eq!(
            parse_pay_xml(cdata, 0, None).unwrap().description,
            "A &amp; B"
        );
    }
}
