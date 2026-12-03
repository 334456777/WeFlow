//! 由消息行的各列组成聊天窗口的消息（[`ChatMessage`]）。

use weflow_native::msg_row::MsgRow;
use weflow_native::quote::QUOTE;

use super::app::{parse_type49_message, Type49Info};
use super::{
    build_message_key, coordinates, extract_sender_from_content, first_non_empty,
    normalize_video_file_token, opt, parsed_content, quote_of, resolve_is_send,
    video_md5_from_content, video_token_in_packed, ChatMessage, SourceInfo,
};
use crate::api::js_parse_int;
use crate::message::appmsg::is_non_app_type;
use crate::message::emoji::{extract_emoji_md5, extract_emoji_thumb_url, extract_emoji_url};
use crate::message::kind::is_listed_type;
use crate::message::media::{location_names, voice_seconds};
use crate::message::xml::{
    extract_xml_attribute, extract_xml_value, unescape_whole, xml_attr_or_text,
};

/// [`chat_message`] 转换成消息的各列。
struct RowFields {
    content: String,
    local_type: i64,
    /// 保存的 `is_send`，还没有与发送者核对。
    raw_is_send: i64,
    /// 发送者列中的用户名（去掉首尾空白，为空时为 `None`）。
    sender: Option<String>,
    create_time: i64,
    local_id: i64,
    server_id: i64,
    server_id_raw: String,
    sort_seq: i64,
}

/// 把一个会话的类型化消息行转换成消息（API 和 CLI 用的模型字段）；行的所有权交给它，行的文字直接移进消息。
pub fn map_msg_rows(rows: Vec<MsgRow>, session_id: &str, my_wxid: &str) -> Vec<ChatMessage> {
    let table_name = weflow_native::msg::table_name_for(session_id);
    rows.into_iter()
        .map(|row| map_msg_row(row, &table_name, my_wxid))
        .collect()
}

/// 转换一行，同 [`map_msg_rows`]，供逐行转换的调用方用；`table_name` 是会话的表名（`table_name_for`）。
pub fn map_msg_row(mut row: MsgRow, table_name: &str, my_wxid: &str) -> ChatMessage {
    let fields = typed_fields(&mut row);
    let src = typed_source(&row, table_name);
    chat_message(fields, row.packed_info.as_deref(), src, my_wxid)
}

/// 类型化的行的各字段，文字从行中移出；`sort_seq` 取行在聊天窗口中的位置，没有存 `sort_seq` 的行也有。
fn typed_fields(row: &mut MsgRow) -> RowFields {
    let create_time = crate::message::msg_row_timestamp(row);
    let server_id = row.server_id.unwrap_or(0);
    RowFields {
        content: std::mem::take(&mut row.content),
        local_type: row.local_type,
        raw_is_send: i64::from(row.is_send),
        sender: row
            .sender
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        create_time,
        local_id: row.local_id,
        server_id,
        server_id_raw: if server_id > 0 {
            server_id.to_string()
        } else {
            "0".into()
        },
        sort_seq: row.pos().sort_seq,
    }
}

/// 行所在分片的名字和会话的表名。
fn typed_source(row: &MsgRow, table_name: &str) -> SourceInfo {
    SourceInfo {
        db_name: weflow_native::msg::shard_name(row.shard),
        table_name: table_name.to_string(),
    }
}

/// 消息自己没有的位置字段，填上 app 消息中写的位置。
fn fill_location(m: &mut ChatMessage, t: &Type49Info) {
    if m.location_lat.is_none() {
        m.location_lat = t.location_lat;
    }
    if m.location_lng.is_none() {
        m.location_lng = t.location_lng;
    }
    if m.location_poiname.is_none() {
        m.location_poiname.clone_from(&t.location_poiname);
    }
    if m.location_label.is_none() {
        m.location_label.clone_from(&t.location_label);
    }
}

/// 由一行的各列组成的消息；`packed_info` 是这一行的，除了文字之外只有它里面写着媒体文件的名字。
fn chat_message(
    fields: RowFields,
    packed_info: Option<&[u8]>,
    src: SourceInfo,
    my_wxid: &str,
) -> ChatMessage {
    let RowFields {
        content,
        local_type,
        raw_is_send: raw,
        sender,
        create_time,
        local_id,
        server_id,
        server_id_raw,
        sort_seq,
    } = fields;
    let sender_raw = sender.or_else(|| extract_sender_from_content(&content));
    let is_send = resolve_is_send(raw, sender_raw.as_deref(), my_wxid);
    let mut m = ChatMessage {
        local_id,
        server_id,
        server_id_raw,
        local_type,
        create_time,
        sort_seq,
        is_send,
        sender_username: sender_raw,
        ..Default::default()
    };
    // 8589934592049 即 `(2000 << 32) | 49`，存成组合类型的转账
    if (local_type == 49 || local_type == 8589934592049) && !content.is_empty() {
        fill_app_message(&mut m, &content);
    } else {
        fill_by_local_type(&mut m, &content, packed_info);
    }
    m.parsed_content = parsed_content(
        &content,
        local_type,
        m.sender_username.as_deref(),
        Some(my_wxid),
    );
    m.raw_content = content;
    m.message_key = build_message_key(
        m.local_id,
        m.server_id,
        m.create_time,
        m.sort_seq,
        m.sender_username.as_deref(),
        m.local_type,
        &src,
    );
    m
}

/// 内容中是否有 `<appmsg>`（可能转义过一次）。
fn mentions_appmsg(content: &str) -> bool {
    content.contains("<appmsg") || content.contains("&lt;appmsg")
}

/// app 消息：[`parse_type49_message`] 读出的字段整个放进 `t49`，其中的引用也填到消息上；
/// 内容中有 `<appmsg>` 时，其中写的位置也填到消息上。
fn fill_app_message(m: &mut ChatMessage, content: &str) {
    let t = parse_type49_message(content);
    m.quoted_content = t.quoted_content.clone();
    m.quoted_sender = t.quoted_sender.clone();
    if mentions_appmsg(content) {
        fill_location(m, &t);
    }
    m.t49 = Some(Box::new(t));
}

/// 不是 app 消息的消息：按 `local_type` 读出这种消息自己的字段，再读它引用的内容和其中 `<appmsg>` 的字段。
fn fill_by_local_type(m: &mut ChatMessage, content: &str, packed_info: Option<&[u8]>) {
    let has_content = !content.is_empty();
    match m.local_type {
        47 if has_content => fill_emoji(m, content),
        3 if has_content => fill_image(m, content, packed_info),
        43 => m.video_md5 = video_md5(content, packed_info),
        34 if has_content => m.voice_duration_seconds = voice_seconds(content),
        42 if has_content => fill_card(m, content),
        48 if has_content => fill_location_message(m, content),
        // 文字等没有自己的字段，其中写着的标签就是文字（#1549）
        t if is_listed_type(t) => {}
        t if t == QUOTE || content.contains("<type>57</type>") => fill_quote(m, content),
        _ => {}
    }
    // 回复某条消息的图片、语音、视频、表情或位置：被引用的内容，与导出写的预览相同（#1263）。
    // 它们不是 app 消息，其中的 `<appmsg>` 是它的 `<refermsg>` 所引用的消息
    if is_non_app_type(m.local_type) {
        fill_quote(m, content);
    } else if !is_listed_type(m.local_type) && mentions_appmsg(content) {
        fill_from_appmsg(m, content);
    }
}

/// 表情的地址、MD5 和缩略图的地址，读法与导出相同（#1587）。
fn fill_emoji(m: &mut ChatMessage, content: &str) {
    m.emoji_cdn_url = extract_emoji_url(content);
    m.emoji_md5 = extract_emoji_md5(content);
    m.cdn_thumb_url = extract_emoji_thumb_url(content);
}

/// 图片的 MD5、AES 密钥、`encrypver`、缩略图的地址和 `.dat` 文件名（先从 `packed_info` 中找）。
fn fill_image(m: &mut ChatMessage, content: &str, packed_info: Option<&[u8]>) {
    let md5 = first_non_empty(&[
        extract_xml_value(content, "md5"),
        extract_xml_attribute(content, "img", "md5"),
    ]);
    m.image_md5 = opt(md5);
    m.aes_key = opt(extract_xml_attribute(content, "img", "aeskey"));
    m.encryp_ver = js_parse_int(&extract_xml_attribute(content, "img", "encrypver"));
    m.cdn_thumb_url = opt(extract_xml_attribute(content, "img", "cdnthumburl"));
    m.image_dat_name = packed_info
        .and_then(crate::message::media::dat_name_in_packed_info)
        .or_else(|| crate::message::media::extract_image_dat_name(content));
}

/// 视频文件的标识：先从 `packed_info` 中找，没有时取 XML 中的 MD5。
fn video_md5(content: &str, packed_info: Option<&[u8]>) -> Option<String> {
    packed_info
        .and_then(video_token_in_packed)
        .or_else(|| video_md5_from_content(content).and_then(|m| normalize_video_file_token(&m)))
}

/// 名片分享的用户名、昵称和头像的地址。
fn fill_card(m: &mut ChatMessage, content: &str) {
    let xml = unescape_whole(content);
    let read = |name: &str| xml_attr_or_text(&xml, "msg", name);
    m.card_username = opt(read("username"));
    m.card_nickname = opt(read("nickname"));
    m.card_avatar_url = opt(first_non_empty(&[
        read("bigheadimgurl"),
        read("smallheadimgurl"),
    ]));
}

/// 位置消息的经纬度、标签和地点名称。
fn fill_location_message(m: &mut ChatMessage, content: &str) {
    let xml = unescape_whole(content);
    (m.location_lat, m.location_lng) = coordinates(&xml);
    let (poiname, label) = location_names(&xml);
    (m.location_poiname, m.location_label) = (opt(poiname), opt(label));
}

/// 回复所引用的内容和发送者，即导出写在回复后面的预览（#1263）。
fn fill_quote(m: &mut ChatMessage, content: &str) {
    (m.quoted_content, m.quoted_sender) = quote_of(content);
}

/// 内容中有 `<appmsg>`、本身不是 app 消息的消息（如存成别的类型的回复，或存为 `(<type> << 32) | 49` 的 app 消息）：
/// [`parse_type49_message`] 读出的引用和位置填到消息上，其余的字段放进 `t49`。
fn fill_from_appmsg(m: &mut ChatMessage, content: &str) {
    let t = parse_type49_message(content);
    fill_location(m, &t);
    m.quoted_content = m.quoted_content.take().or(t.quoted_content);
    m.quoted_sender = m.quoted_sender.take().or(t.quoted_sender);
    m.t49 = Some(Box::new(Type49Info {
        quoted_content: None,
        quoted_sender: None,
        location_lat: None,
        location_lng: None,
        location_poiname: None,
        location_label: None,
        ..t
    }));
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::chat_msg::summary_line;
    use crate::message::appmsg::extract_arkme_contact_card_meta;
    use crate::message::export_msg_of;
    use crate::message::xml::samples;

    /// 与 `wxid_bob` 的私聊中的一行。
    fn row_of(local_type: i64, content: &str) -> MsgRow {
        MsgRow {
            local_type,
            content: content.into(),
            ..MsgRow::default()
        }
    }

    /// [`row_of`] 组成的消息。
    fn message_of(local_type: i64, content: &str) -> ChatMessage {
        map_msg_rows(vec![row_of(local_type, content)], "wxid_bob", "wxid_me").remove(0)
    }

    /// 名片和位置的值读到包着它的那种引号为止：双引号里的撇号、单引号里的双引号和 `>` 都是值的一部分（#1587）。
    #[test]
    fn a_card_or_place_is_read_to_its_own_quote() {
        for (written, said) in [
            (r#""Tom's""#, "Tom's"),
            (r#"'Say "hi" > all'"#, "Say \"hi\" > all"),
            (
                r#""A &amp; B&apos;s &quot;C&quot; &#233;""#,
                "A & B's \"C\" é",
            ),
        ] {
            let m = message_of(
                42,
                &format!(
                    "<msg shortnickname=\"x\" nickname={written} username='wxid_c' \
                     bigheadimgurl=\"https://h/a'b?x=1&amp;y=2\"/>"
                ),
            );
            assert_eq!(m.card_nickname.as_deref(), Some(said), "{written}");
            assert_eq!(m.card_username.as_deref(), Some("wxid_c"), "{written}");
            assert_eq!(
                m.card_avatar_url.as_deref(),
                Some("https://h/a'b?x=1&y=2"),
                "{written}"
            );
            assert_eq!(summary_line(&m).as_deref(), Some(said), "{written}");

            let place =
                format!("<location x=\"31.2\" y='121.5' label={written} poiname={written}/>");
            for (local_type, content) in [
                (48, format!("<msg>{place}</msg>")),
                (
                    49,
                    format!("<msg><appmsg><title>t</title><type>17</type></appmsg>{place}</msg>"),
                ),
            ] {
                let m = message_of(local_type, &content);
                assert_eq!(m.location_label.as_deref(), Some(said), "{content}");
                assert_eq!(m.location_poiname.as_deref(), Some(said), "{content}");
                assert_eq!(
                    (m.location_lat, m.location_lng),
                    (Some(31.2), Some(121.5)),
                    "{content}"
                );
                assert_eq!(m.parsed_content, format!("[位置] {said}"), "{content}");
            }
        }
    }

    /// 表情的各项与导出读的相同：MD5 是 32 位十六进制（小写），不是时没有 MD5，地址仍在（#1587）。
    #[test]
    fn an_emoji_reads_the_same_as_in_the_export() {
        let (own, other) = ("A".repeat(32), "b".repeat(32));
        for (attrs, md5) in [
            (
                format!(r#"externmd5="{other}" androidmd5="{other}" md5="{own}""#),
                Some("a".repeat(32)),
            ),
            (r#"md5="0A1B2C""#.into(), None),
        ] {
            let content = format!(
                "<msg><emoji {attrs} cdnurl=\"http://e/a?x=1&amp;y='2'\" thumburl=\"http://t\"/></msg>"
            );
            let m = message_of(47, &content);
            assert_eq!(m.emoji_md5, md5, "{content}");
            assert_eq!(m.emoji_cdn_url.as_deref(), Some("http://e/a?x=1&y='2'"));
            assert_eq!(m.cdn_thumb_url.as_deref(), Some("http://t"));
            let export = export_msg_of(row_of(47, &content), "wxid_bob", "wxid_me");
            assert_eq!(
                (m.emoji_md5, m.emoji_cdn_url),
                (export.emoji_md5, export.emoji_cdn_url),
                "{content}"
            );
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意名片，不论各属性按什么顺序、怎样写，聊天窗口的昵称、用户名和头像都是原来的文字，昵称与 Arkme
        /// 导出的相同（#1587）。
        #[test]
        fn any_card_reads_the_same_in_the_chat_and_the_export(
            (said, attrs) in samples::attributes(vec![
                ("username", samples::attribute_text()),
                ("encryptusername", samples::attribute_text()),
                ("nickname", samples::attribute_text()),
                ("shortnickname", samples::attribute_text()),
                ("nicknames", samples::attribute_text()),
                ("bigheadimgurl", samples::attribute_text()),
                ("smallheadimgurl", samples::attribute_text()),
                ("sign", samples::attribute_text()),
            ]),
        ) {
            let xml = format!("<msg{attrs}/>");
            let some = |name: &str| Some(said[name].clone()).filter(|t| !t.is_empty());
            let m = message_of(42, &xml);
            proptest::prop_assert_eq!(&m.card_nickname, &some("nickname"), "{}", xml);
            proptest::prop_assert_eq!(&m.card_username, &some("username"), "{}", xml);
            proptest::prop_assert_eq!(
                &m.card_avatar_url,
                &some("bigheadimgurl").or_else(|| some("smallheadimgurl")),
                "{}", xml
            );
            let meta = extract_arkme_contact_card_meta(&xml, 42).unwrap();
            let nickname = meta.get("contactCardNickname").and_then(Value::as_str);
            proptest::prop_assert_eq!(nickname, m.card_nickname.as_deref(), "{}", xml);
        }

        /// 任意位置，不论各属性按什么顺序、怎样写，聊天窗口的地点名称、标签、坐标和一行都是原来的，
        /// 各项与导出的相同（#1587）。
        #[test]
        fn any_place_reads_the_same_in_the_chat_and_the_export(
            (said, attrs) in samples::attributes(vec![
                ("label", samples::attribute_text()),
                ("sublabel", samples::attribute_text()),
                ("poiname", samples::attribute_text()),
                ("frompoiname", samples::attribute_text()),
                ("category", samples::attribute_text()),
            ]),
            (x, y) in (-90.0..90.0_f64, -180.0..180.0_f64),
        ) {
            let xml = format!("<msg><location{attrs} x=\"{x}\" y='{y}'/></msg>");
            let some = |name: &str| Some(said[name].clone()).filter(|t| !t.is_empty());
            let m = message_of(48, &xml);
            proptest::prop_assert_eq!(&m.location_label, &some("label"), "{}", xml);
            proptest::prop_assert_eq!(&m.location_poiname, &some("poiname"), "{}", xml);
            let line = some("label")
                .or_else(|| some("poiname"))
                .map_or("[位置]".to_string(), |place| format!("[位置] {place}"));
            proptest::prop_assert_eq!(&m.parsed_content, &line, "{}", xml);
            let export = export_msg_of(row_of(48, &xml), "wxid_bob", "wxid_me");
            proptest::prop_assert_eq!(
                (m.location_lat, m.location_lng, m.location_label, m.location_poiname),
                (export.location_lat, export.location_lng, export.location_label, export.location_poiname),
                "{}", xml
            );
        }
    }
}
