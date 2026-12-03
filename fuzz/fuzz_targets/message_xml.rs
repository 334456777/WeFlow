//! 模糊测试消息内容（文字和各种消息的 XML）的解析和分类：`weflow-core` 读一行消息时的各个入口。
//!
//! 输入的格式见 `weflow_fuzz::MessageInput`：消息类型、发送方和会话，以及消息的内容、`packed_info_data` 和
//! `source`。同一行交给导出（`export_msg_of`）、聊天窗口（`map_msg_row`、`summary_line`）、
//! 见解的上下文和消息的文字（`parse_message_content`），只检查它们不崩溃。
#![no_main]

use libfuzzer_sys::fuzz_target;
use weflow_core::owner::Owner;
use weflow_core::{chat_msg, insight, message};
use weflow_fuzz::MessageInput;
use weflow_native::msg_row::MsgRow;

/// 账号所有者。
const ME: &str = "wxid_fuzzme";
/// 群聊中发消息的另一个成员。
const MEMBER: &str = "wxid_member";
/// 发送时间（2023-11-14）。
const TIME: i64 = 1_700_000_000;

fuzz_target!(|data: &[u8]| {
    let Some(input) = MessageInput::parse(data) else {
        return;
    };
    let (session, peer) = if input.group {
        ("room1@chatroom", MEMBER)
    } else {
        ("wxid_peer", "wxid_peer")
    };
    let sender = if input.sent { ME } else { peer };
    let me = Owner::from(ME);
    let content = String::from_utf8_lossy(input.content).into_owned();
    let row = MsgRow {
        local_id: 7,
        server_id: Some(9_000_000_007),
        local_type: input.local_type,
        sort_seq: Some(TIME * 1000),
        create_time: Some(TIME),
        status: Some(2),
        sender: Some(sender.to_string()),
        is_send: input.sent,
        content: content.clone(),
        source: input
            .source
            .map(|s| String::from_utf8_lossy(s).into_owned()),
        packed_info: input.packed_info.map(<[u8]>::to_vec),
        ..MsgRow::default()
    };

    let _ =
        message::parse_message_content(&content, input.local_type, Some(&me), Some(sender), None);
    let _ = message::export_msg_of(row.clone(), session, &me);
    let table = weflow_native::msg::table_name_for(session);
    let chat = chat_msg::map_msg_row(row, &table, &me);
    let _ = chat_msg::summary_line(&chat);
    let _ = insight::build_context_section(std::slice::from_ref(&chat), "Peer");
    let _ = message::emoji::extract_emoji_url(&content);
    let _ = message::emoji::extract_emoji_md5(&content);
    let _ = message::transfer::transfer_parties(&content);
    let _ = weflow_native::quote::reply_text(&content);
});
