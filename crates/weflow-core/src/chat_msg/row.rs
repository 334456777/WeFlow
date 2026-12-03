//! 由消息行的各列组成聊天窗口的消息（[`ChatMessage`]）。

use weflow_native::msg_row::MsgRow;
use weflow_native::quote::QUOTE;

use super::app::{parse_type49_message, Type49Info};
use super::{
    attr_text, build_message_key, extract_sender_from_content, first_non_empty,
    normalize_video_file_token, opt, parse_emoji_info, parse_js_float,
    parse_voice_duration_seconds, parsed_content, quote_of, resolve_is_send,
    video_md5_from_content, video_token_in_packed, xml_attr, ChatMessage, SourceInfo,
};
use crate::api::js_parse_int;
use crate::message::appmsg::is_non_app_type;
use crate::message::emoji::percent_decode;
use crate::message::kind::is_listed_type;
use crate::message::xml::{extract_xml_value, rx, xml_text};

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
        34 if has_content => m.voice_duration_seconds = parse_voice_duration_seconds(content),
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

/// 表情的地址、MD5 和缩略图的地址；地址解码 `&amp;` 和百分号转义。
fn fill_emoji(m: &mut ChatMessage, content: &str) {
    let e = parse_emoji_info(content);
    m.emoji_cdn_url = e.cdn_url;
    m.emoji_md5 = e.md5;
    m.cdn_thumb_url = rx(r#"(?i)thumburl\s*=\s*['"]([^'"]+)['"]"#)
        .captures(content)
        .map(|c| percent_decode(&c[1].replace("&amp;", "&")));
}

/// 图片的 MD5、AES 密钥、`encrypver`、缩略图的地址和 `.dat` 文件名（先从 `packed_info` 中找）。
fn fill_image(m: &mut ChatMessage, content: &str, packed_info: Option<&[u8]>) {
    let md5 = first_non_empty(&[
        extract_xml_value(content, "md5"),
        xml_attr(content, "img", "md5"),
    ]);
    m.image_md5 = opt(md5);
    m.aes_key = opt(xml_attr(content, "img", "aeskey"));
    m.encryp_ver = js_parse_int(&xml_attr(content, "img", "encrypver"));
    m.cdn_thumb_url = opt(xml_attr(content, "img", "cdnthumburl"));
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
    m.card_username = opt(xml_attr(content, "msg", "username"));
    m.card_nickname = opt(attr_text(content, "msg", "nickname"));
    m.card_avatar_url = opt(first_non_empty(&[
        attr_text(content, "msg", "bigheadimgurl"),
        attr_text(content, "msg", "smallheadimgurl"),
    ]));
}

/// 位置消息的经纬度、标签和地点名称。
fn fill_location_message(m: &mut ChatMessage, content: &str) {
    let lat = first_non_empty(&[
        xml_attr(content, "location", "x"),
        xml_attr(content, "location", "latitude"),
    ]);
    let lng = first_non_empty(&[
        xml_attr(content, "location", "y"),
        xml_attr(content, "location", "longitude"),
    ]);
    m.location_lat = parse_js_float(&lat);
    m.location_lng = parse_js_float(&lng);
    m.location_label = opt(first_non_empty(&[
        attr_text(content, "location", "label"),
        xml_text(content, "label"),
    ]));
    m.location_poiname = opt(first_non_empty(&[
        attr_text(content, "location", "poiname"),
        xml_text(content, "poiname"),
    ]));
}

/// 回复所引用的内容和发送者，即导出写在回复后面的预览（#1263）。
fn fill_quote(m: &mut ChatMessage, content: &str) {
    (m.quoted_content, m.quoted_sender) = quote_of(content);
}

/// 内容中有 `<appmsg>`、本身不是 app 消息的消息（如存成别的类型的回复，或存为 `(<type> << 32) | 49` 的 app 消息）：
/// 填上 [`parse_type49_message`] 读出的、消息还没有的字段。
fn fill_from_appmsg(m: &mut ChatMessage, content: &str) {
    let t = parse_type49_message(content);
    fill_missing_app_fields(m.t49.get_or_insert_default(), &t);
    fill_location(m, &t);
    if m.quoted_content.is_none() {
        m.quoted_content = t.quoted_content.clone();
    }
    if m.quoted_sender.is_none() {
        m.quoted_sender = t.quoted_sender;
    }
}

/// `cur` 还没有的、由 `t49` 输出的字段取 `t` 的；由消息自己输出的引用和位置不取。
fn fill_missing_app_fields(cur: &mut Type49Info, t: &Type49Info) {
    macro_rules! fill {
        ($($f:ident),* $(,)?) => {
            $(fill_none(&mut cur.$f, &t.$f);)*
        };
    }
    fill!(
        xml_type,
        link_title,
        link_url,
        link_thumb,
        file_name,
        file_size,
        file_ext,
        file_md5,
        app_msg_kind,
        app_msg_desc,
        app_msg_app_name,
        app_msg_source_name,
        app_msg_source_username,
        app_msg_thumb_url,
        app_msg_music_url,
        app_msg_data_url,
        app_msg_location_label,
        finder_nickname,
        finder_username,
        finder_cover_url,
        finder_avatar,
        finder_duration,
        music_album_url,
        music_url,
        gift_image_url,
        gift_wish,
        gift_price,
        chat_record_title,
        transfer_payer_username,
        transfer_receiver_username,
    );
}

/// `cur` 为 `None` 时取 `t` 的值。
fn fill_none<T: Clone>(cur: &mut Option<T>, t: &Option<T>) {
    if cur.is_none() {
        *cur = t.clone();
    }
}
