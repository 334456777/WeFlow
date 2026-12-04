//! 列不全、值为空或类型不一的会话表和消息表，从各处读出来是什么。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use serde_json::json;
use weflow_core::services::{ResourceQuery, ServiceHub};
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, VoiceSpec, T0};
use weflow_native::msg::table_name_for;

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// 各会话一行、最后的时间依次更早的会话表。
fn sessions(f: &Fixture, usernames: &[&'static str]) {
    let rows: Vec<SessionSpec<'_>> = (0..)
        .zip(usernames)
        .map(|(i, username)| SessionSpec {
            username,
            summary: "hi",
            last_timestamp: T0 - i,
            last_msg_type: 1,
            ..Default::default()
        })
        .collect();
    f.session_db(&rows);
}

/// 会话列表的各项，除去每一项都相同的 `selfWxid`。
fn listed(hub: &ServiceHub) -> Vec<String> {
    let sessions = json!(hub.chat_sessions_list().unwrap());
    sessions
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let mut s = s.clone();
            s.as_object_mut().unwrap().remove("selfWxid");
            s.to_string()
        })
        .collect()
}

/// 联系人列表的用户名。
fn contacts(hub: &ServiceHub) -> Vec<String> {
    let contacts = hub.chat_contacts_parsed().unwrap();
    contacts.into_iter().map(|c| c.username).collect()
}

/// 各公众号的用户名和 `lastTime`。
fn account_times(hub: &ServiceHub) -> Vec<String> {
    let accounts = hub.biz_accounts().unwrap();
    accounts["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| format!("{} {}", a["username"].as_str().unwrap(), a["lastTime"]))
        .collect()
}

/// `begin` 之后的资源各在哪个会话。
fn resources(hub: &ServiceHub, begin: i64) -> Vec<String> {
    let page = hub
        .chat_resources(&ResourceQuery {
            limit: 100,
            begin,
            ..Default::default()
        })
        .unwrap();
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["sessionId"].as_str().unwrap().to_string())
        .collect()
}

/// 微信的各列齐全、先后不同的会话表：发送者为空文字的、其余各列都为 `NULL` 的、摘要存成字节（zstd 帧、文字、
/// 不是 UTF-8 的）和数的、摘要为空的、`sort_timestamp` 为 `NULL` 的，没有用户名的，用户名前后有空格的。
fn odd_rows(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_full", 1, "Full"),
            ContactSpec::new("wxid_null", 1, "Null"),
            ContactSpec::new("gh_a", 5, "News A"),
            ContactSpec::new("gh_b", 5, "News B"),
            ContactSpec::new("gh_c", 5, "News C"),
        ],
        &[],
    );
    f.db_from(
        "session/session.db",
        "create table SessionTable(summary, sort_timestamp integer, username text primary key, type integer,
             unread_count integer, last_timestamp integer, last_msg_type integer, last_msg_sender text,
             last_sender_display_name text, draft text);
         insert into SessionTable values
             ('早', 1700000900, 'wxid_full', 1, 3, 1700000100, 1, '', 'Full', null),
             (null, 1700000800, 'wxid_null', null, null, null, null, null, null, 'd'),
             (x'28b52ffd20021100006869', 1700000700, 'wxid_zstd', 0, 0, 0, 1, null, null, null),
             (x'426c6f62', 1700000690, 'wxid_blob', 0, 0, 5, 1, x'416d79', null, null),
             (x'ff00', 1700000680, 'wxid_bytes', 0, 0, 5, 1, null, null, null),
             (42, 1700000670, 'wxid_int', 0, 0, 5, 1, null, null, null),
             (1.5, 1700000660, 'wxid_real', 0, 0, 5, 1, null, null, null),
             ('', 1700000650, 'wxid_empty', 0, 0, 5, 3, null, null, null),
             ('x', null, 'room@chatroom', 0, -2, 1700000950, 1, 'wxid_a', null, null),
             ('y', 1700000640, ' pad@chatroom ', 0, 0, 5, 1, null, null, null),
             ('nobody', 1700000630, null, 0, 0, 5, 1, null, null, null),
             ('n', 1700000620, 'gh_a', 0, 9, 1700000300, 49, null, null, null),
             ('n', 1700000610, 'gh_b', 0, 0, null, 49, null, null, null);",
    );
    let image = |id: i64, at: i64| {
        MsgSpec::text(
            id,
            "wxid_full",
            T0 + at,
            "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
        )
        .of_type(3)
    };
    f.message_shard(
        0,
        &[
            ("wxid_full", vec![image(1, 100)]),
            ("wxid_null", vec![image(1, 700)]),
            ("room@chatroom", vec![image(1, 950)]),
        ],
    );
}

/// 会话列表里 `NULL` 当作没有：类型、未读数和最后一条消息的类型为 0，最后的时间取排序的时间，没有发送者；
/// 空的发送者仍是空文字。摘要存成字节的先还原，存成数的写成文字，没有的是类型的标签。没有用户名的行不列。
#[test]
fn null_and_odd_cells_of_the_session_table() {
    let (_root, hub, _f) = common::custom_hub("sessions-odd", odd_rows);
    assert_eq!(
        listed(&hub),
        [
            r#"{"username":"room@chatroom","type":0,"unreadCount":-2,"summary":"x","sortTimestamp":0,"lastTimestamp":1700000950,"lastMsgType":1,"displayName":"room@chatroom","lastMsgSender":"wxid_a"}"#,
            r#"{"username":"wxid_full","type":1,"unreadCount":3,"summary":"早","sortTimestamp":1700000900,"lastTimestamp":1700000100,"lastMsgType":1,"displayName":"Full","lastMsgSender":"","lastSenderDisplayName":"Full"}"#,
            r#"{"username":"wxid_null","type":0,"unreadCount":0,"summary":"[消息]","sortTimestamp":1700000800,"lastTimestamp":1700000800,"lastMsgType":0,"displayName":"Null"}"#,
            r#"{"username":"wxid_zstd","type":0,"unreadCount":0,"summary":"hi","sortTimestamp":1700000700,"lastTimestamp":1700000700,"lastMsgType":1,"displayName":"wxid_zstd"}"#,
            r#"{"username":"wxid_blob","type":0,"unreadCount":0,"summary":"Blob","sortTimestamp":1700000690,"lastTimestamp":5,"lastMsgType":1,"displayName":"wxid_blob","lastMsgSender":"Amy"}"#,
            r#"{"username":"wxid_bytes","type":0,"unreadCount":0,"summary":"ff00","sortTimestamp":1700000680,"lastTimestamp":5,"lastMsgType":1,"displayName":"wxid_bytes"}"#,
            r#"{"username":"wxid_int","type":0,"unreadCount":0,"summary":"42","sortTimestamp":1700000670,"lastTimestamp":5,"lastMsgType":1,"displayName":"wxid_int"}"#,
            r#"{"username":"wxid_real","type":0,"unreadCount":0,"summary":"1.5","sortTimestamp":1700000660,"lastTimestamp":5,"lastMsgType":1,"displayName":"wxid_real"}"#,
            r#"{"username":"wxid_empty","type":0,"unreadCount":0,"summary":"[图片]","sortTimestamp":1700000650,"lastTimestamp":5,"lastMsgType":3,"displayName":"wxid_empty"}"#,
            r#"{"username":" pad@chatroom ","type":0,"unreadCount":0,"summary":"y","sortTimestamp":1700000640,"lastTimestamp":5,"lastMsgType":1,"displayName":" pad@chatroom "}"#,
            r#"{"username":"gh_a","type":0,"unreadCount":0,"summary":"View the official account's past messages","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"News A"}"#,
            r#"{"username":"gh_b","type":0,"unreadCount":0,"summary":"View the official account's past messages","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"News B"}"#,
            r#"{"username":"gh_c","type":0,"unreadCount":0,"summary":"View the official account's past messages","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"News C"}"#
        ]
    );
    let raw = hub.sessions_with_names().unwrap();
    let raw: Vec<String> = raw
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.to_string())
        .collect();
    assert_eq!(
        raw,
        [
            r#"{"summary":"早","sort_timestamp":1700000900,"username":"wxid_full","display_name":"Full","type":1,"unread_count":3,"last_timestamp":1700000100,"last_msg_type":1,"last_msg_sender":"","last_sender_display_name":"Full","draft":null}"#,
            r#"{"summary":null,"sort_timestamp":1700000800,"username":"wxid_null","display_name":"Null","type":null,"unread_count":null,"last_timestamp":null,"last_msg_type":null,"last_msg_sender":null,"last_sender_display_name":null,"draft":"d"}"#,
            r#"{"summary":"hi","sort_timestamp":1700000700,"username":"wxid_zstd","display_name":"wxid_zstd","type":0,"unread_count":0,"last_timestamp":0,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"Blob","sort_timestamp":1700000690,"username":"wxid_blob","display_name":"wxid_blob","type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":"Amy","last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"ff00","sort_timestamp":1700000680,"username":"wxid_bytes","display_name":"wxid_bytes","type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":42,"sort_timestamp":1700000670,"username":"wxid_int","display_name":"wxid_int","type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":1.5,"sort_timestamp":1700000660,"username":"wxid_real","display_name":"wxid_real","type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"","sort_timestamp":1700000650,"username":"wxid_empty","display_name":"wxid_empty","type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":3,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"y","sort_timestamp":1700000640,"username":" pad@chatroom ","display_name":null,"type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"nobody","sort_timestamp":1700000630,"username":null,"display_name":null,"type":0,"unread_count":0,"last_timestamp":5,"last_msg_type":1,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"n","sort_timestamp":1700000620,"username":"gh_a","display_name":"News A","type":0,"unread_count":9,"last_timestamp":1700000300,"last_msg_type":49,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"n","sort_timestamp":1700000610,"username":"gh_b","display_name":"News B","type":0,"unread_count":0,"last_timestamp":null,"last_msg_type":49,"last_msg_sender":null,"last_sender_display_name":null,"draft":null}"#,
            r#"{"summary":"x","sort_timestamp":null,"username":"room@chatroom","display_name":"room@chatroom","type":0,"unread_count":-2,"last_timestamp":1700000950,"last_msg_type":1,"last_msg_sender":"wxid_a","last_sender_display_name":null,"draft":null}"#
        ]
    );
    assert_eq!(
        account_times(&hub),
        ["gh_a 1700000300", "gh_b null", "gh_c null"]
    );
    let groups: Vec<String> = hub
        .group_chats()
        .unwrap()
        .into_iter()
        .map(|g| g.username)
        .collect();
    assert_eq!(groups, ["pad@chatroom", "room@chatroom"]);
    assert_eq!(
        contacts(&hub),
        ["wxid_full", "wxid_null", "gh_a", "gh_b", "gh_c"]
    );
    let private: Vec<String> = hub
        .analytics_exclude_candidates()
        .unwrap()
        .into_iter()
        .map(|c| c.username)
        .collect();
    assert_eq!(
        private,
        [
            "wxid_full",
            "wxid_null",
            "wxid_zstd",
            "wxid_blob",
            "wxid_bytes",
            "wxid_int",
            "wxid_real",
            "wxid_empty"
        ]
    );
    // `sort_timestamp` 为 `NULL` 的会话排在最后：不限时间时它的图片照样列出
    assert_eq!(
        resources(&hub, 0),
        ["room@chatroom", "wxid_null", "wxid_full"]
    );
    assert_eq!(resources(&hub, T0 + 600), ["wxid_null"]);
    let stream: Vec<String> = hub
        .chat_media_stream(None, "all", 0, 0, 10, 0)
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.session_id)
        .collect();
    assert_eq!(stream, ["room@chatroom", "wxid_null", "wxid_full"]);
}

/// 会话表只有几列、都没有声明类型，数存成文字或小数：没有的列当作没有，存成文字的数仍读作数，小数取整数部分。
#[test]
fn numbers_kept_as_text_and_missing_columns_of_the_session_table() {
    let (_root, hub, _f) = common::custom_hub("sessions-text", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_text", 1, "Text"),
                ContactSpec::new("wxid_real", 1, "Real"),
                ContactSpec::new("wxid_int", 1, "Int"),
                ContactSpec::new("gh_int", 5, "News"),
                ContactSpec::new("gh_none", 5, "None"),
            ],
            &[],
        );
        f.db_from(
            "session/session.db",
            "create table SessionTable(username, unread_count, sort_timestamp, last_msg_type, last_timestamp);
             insert into SessionTable values
                 ('wxid_text', '3', '1700000500', '34', '1700000400'),
                 ('wxid_real', 2.9, 1700000600.0, 3.0, 1700000300.7),
                 ('wxid_int', 1, 1700000700, 43, 1700000200),
                 ('wxid_word', 'x', 'y', 'z', ''),
                 ('gh_int', 1, 1700000100, 49, 1700000050);",
        );
        let image = |at: i64| {
            MsgSpec::text(
                1,
                "wxid_text",
                T0 + at,
                "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
            )
            .of_type(3)
        };
        f.message_shard(
            0,
            &[
                ("wxid_text", vec![image(500)]),
                ("wxid_real", vec![image(600)]),
                ("wxid_int", vec![image(700)]),
            ],
        );
    });
    assert_eq!(
        listed(&hub),
        [
            r#"{"username":"wxid_int","type":0,"unreadCount":1,"summary":"[视频]","sortTimestamp":1700000700,"lastTimestamp":1700000200,"lastMsgType":43,"displayName":"Int"}"#,
            r#"{"username":"wxid_real","type":0,"unreadCount":2,"summary":"[图片]","sortTimestamp":1700000600,"lastTimestamp":1700000300,"lastMsgType":3,"displayName":"Real"}"#,
            r#"{"username":"wxid_text","type":0,"unreadCount":3,"summary":"[语音消息]","sortTimestamp":1700000500,"lastTimestamp":1700000400,"lastMsgType":34,"displayName":"Text"}"#,
            r#"{"username":"wxid_word","type":0,"unreadCount":0,"summary":"[消息]","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"wxid_word"}"#,
            r#"{"username":"gh_int","type":0,"unreadCount":0,"summary":"View the official account's past messages","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"News"}"#,
            r#"{"username":"gh_none","type":0,"unreadCount":0,"summary":"View the official account's past messages","sortTimestamp":0,"lastTimestamp":0,"lastMsgType":0,"displayName":"None"}"#
        ]
    );
    assert_eq!(
        contacts(&hub),
        ["wxid_int", "wxid_real", "wxid_text", "gh_int", "gh_none"]
    );
    assert_eq!(account_times(&hub), ["gh_int 1700000050", "gh_none null"]);
    // 会话按 `sort_timestamp` 从新到旧读，读到比 `begin` 早的会话就停：存成文字的时间也按数比较
    assert_eq!(
        resources(&hub, T0 + 450),
        ["wxid_int", "wxid_real", "wxid_text"]
    );
}

/// 会话列表登记会话表缺的列，读一次登记一次；只要用户名和时间的其他读取不登记，没有会话时也不登记。
#[test]
fn only_the_session_list_registers_the_columns_it_lacks() {
    let lacking = |rows: &'static str| {
        move |f: &Fixture| {
            f.contact_db(&[ContactSpec::new("wxid_me", 1, "Me")], &[]);
            f.db_from(
                "session/session.db",
                &format!(
                    "create table SessionTable(username text primary key, sort_timestamp integer,
                         last_timestamp integer, type integer);
                     {rows}"
                ),
            );
            f.message_shard(
                0,
                &[("wxid_bob", vec![MsgSpec::text(1, "wxid_bob", T0, "hi")])],
            );
        }
    };
    let registered = |hub: &ServiceHub| -> Vec<String> {
        let items = hub.unrecognized().snapshot();
        items
            .into_iter()
            .map(|i| format!("{} {} x{}", i.table.unwrap(), i.column.unwrap(), i.count))
            .collect()
    };
    let (_root, hub, _f) = common::custom_hub(
        "sessions-lacking",
        lacking("insert into SessionTable values ('wxid_bob', 1700000100, 1700000100, 0);"),
    );
    contacts(&hub);
    account_times(&hub);
    resources(&hub, 0);
    hub.sessions_with_names().unwrap();
    hub.group_chats().unwrap();
    hub.chat_media_stream(None, "all", 0, 0, 10, 0).unwrap();
    hub.chat_export_stats(&strs(&["wxid_bob"]), 0, 0, true)
        .unwrap();
    hub.analytics_contact_rankings(0, 0, 0).unwrap();
    hub.report_available_years().unwrap();
    assert_eq!(registered(&hub), [""; 0]);
    hub.chat_sessions_list().unwrap();
    hub.chat_sessions_list().unwrap();
    assert_eq!(
        registered(&hub),
        [
            "SessionTable last_msg_type x2",
            "SessionTable summary x2",
            "SessionTable unread_count x2"
        ]
    );

    let (_root, empty, _f) = common::custom_hub("sessions-lacking-empty", lacking(""));
    empty.chat_sessions_list().unwrap();
    assert_eq!(registered(&empty), [""; 0]);
}

/// 一张消息表的建表语句，有 `columns` 中的列。
fn message_table(session: &str, columns: &str) -> String {
    format!(
        "create table \"{}\"(local_id integer primary key, {columns});",
        table_name_for(session)
    )
}

/// 消息表的列。
const COLUMNS: &str = "server_id integer, local_type integer, sort_seq integer, real_sender_id integer, \
     create_time integer, status integer, source text, message_content, compress_content, packed_info_data blob";
/// 没有 `create_time` 的消息表的列。
const NO_TIME: &str =
    "server_id integer, local_type integer, sort_seq integer, real_sender_id integer, \
     status integer, source text, message_content, compress_content, packed_info_data blob";

/// 一个分片：`wxid_none` 的消息都没有时间，`wxid_bad` 的表没有 `create_time`，`wxid_ms` 的时间是毫秒，
/// `wxid_old` 跨三年，其中一条的时间为 0；`gh_bad` 的表没有 `create_time`，`gh_good` 的正常。
fn odd_tables(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_old", 1, "Old"),
            ContactSpec::new("gh_bad", 5, "Bad"),
            ContactSpec::new("gh_good", 5, "Good"),
        ],
        &[],
    );
    sessions(
        f,
        &[
            "wxid_none",
            "wxid_bad",
            "wxid_ms",
            "wxid_old",
            "room@chatroom",
        ],
    );
    let insert = |session: &str, rows: &str| {
        format!(
            "insert into \"{}\"(local_id, local_type, sort_seq, real_sender_id, create_time, message_content) values {rows};",
            table_name_for(session)
        )
    };
    let sql = [
        "create table Name2Id(user_name text primary key, is_session integer);
         insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_old');"
            .to_string(),
        message_table("wxid_none", COLUMNS),
        insert("wxid_none", "(1, 1, 1, 1, null, 'a'), (2, 1, 2, 2, 0, 'b')"),
        message_table("wxid_bad", NO_TIME),
        format!(
            "insert into \"{}\"(local_id, local_type, message_content) values (1, 1, 'a');",
            table_name_for("wxid_bad")
        ),
        message_table("wxid_ms", COLUMNS),
        insert("wxid_ms", "(1, 1, 1, 2, 1262400000000, 'a')"),
        message_table("wxid_old", COLUMNS),
        insert(
            "wxid_old",
            "(1, 1, 1, 2, 1338508800, 'a'), (2, 3, 2, 1, 1401580800, 'b'), (3, 1, 3, 2, 0, 'c')",
        ),
        message_table("room@chatroom", NO_TIME),
        message_table("gh_bad", NO_TIME),
        format!(
            "insert into \"{}\"(local_id, local_type, message_content) values (1, 49, 'a');",
            table_name_for("gh_bad")
        ),
        message_table("gh_good", COLUMNS),
        insert(
            "gh_good",
            "(1, 49, 1, 2, 1700000300, 'a'), (2, 49, 2, 2, 0, 'b')",
        ),
    ]
    .concat();
    f.db_from("message/message_0.db", &sql);
}

/// 会话详情的表：没有时间的消息照样计数，最早和最晚的时间没有；读不了的表（没有 `create_time`）不列。
#[test]
fn the_tables_of_a_session_without_times() {
    let (_root, hub, _f) = common::custom_hub("tables-detail", odd_tables);
    let detail = |s: &str| json!(hub.chat_detail_extra(s).unwrap()).to_string();
    assert_eq!(
        detail("wxid_none"),
        r#"{"firstMessageTime":null,"latestMessageTime":null,"messageTables":[{"dbName":"message_0.db","tableName":"Msg_981d0befb56e3455b1d9f7924238567f","count":2}]}"#
    );
    assert_eq!(
        detail("wxid_old"),
        r#"{"firstMessageTime":1338508800,"latestMessageTime":1401580800,"messageTables":[{"dbName":"message_0.db","tableName":"Msg_668fbecc58c69dc0574eb32c8172582f","count":3}]}"#
    );
    assert_eq!(
        detail("wxid_bad"),
        r#"{"firstMessageTime":null,"latestMessageTime":null,"messageTables":[]}"#
    );
    assert_eq!(
        detail("wxid_gone"),
        r#"{"firstMessageTime":null,"latestMessageTime":null,"messageTables":[]}"#
    );
    let counts = hub
        .chat_counts(&strs(&[
            "wxid_old",
            "wxid_bad",
            " wxid_none ",
            "wxid_gone",
            "wxid_old",
        ]))
        .unwrap();
    assert_eq!(
        json!(counts).to_string(),
        r#"{"wxid_old":3,"wxid_bad":1,"wxid_none":2,"wxid_gone":0}"#
    );
    let dates = |s: &str| json!(hub.chat_dates(s).unwrap()).to_string();
    assert_eq!(
        dates("wxid_none"),
        r#"{"sessionId":"wxid_none","dates":[]}"#
    );
    assert_eq!(dates("wxid_bad"), r#"{"sessionId":"wxid_bad","dates":[]}"#);
    assert_eq!(
        dates("wxid_gone"),
        r#"{"sessionId":"wxid_gone","dates":[]}"#
    );
    assert_eq!(hub.chat_dates("wxid_old").unwrap().dates.len(), 2);
    assert_eq!(
        json!(hub.chat_date_counts("wxid_none").unwrap()).to_string(),
        r#"{"sessionId":"wxid_none","counts":{}}"#
    );
    assert_eq!(hub.chat_date_counts("wxid_old").unwrap().counts.len(), 2);
    let err = hub.chat_date_counts("wxid_bad").unwrap_err();
    let message = format!("{}: {}", err.code, err.message);
    assert!(
        message.starts_with("native_error: bad query: select date(")
            && message.contains("no such column: create_time"),
        "{message}"
    );
}

/// 导出统计：没有消息的会话各项为 0、不写时间，群另有自己的各项；消息表没有 `create_time` 的会话也这样，
/// 一起统计的其他会话不受影响。
#[test]
fn export_statistics_of_tables_without_times_are_zero() {
    let (_root, hub, _f) = common::custom_hub("tables-stats", odd_tables);
    let stats =
        |ids: &[&str]| json!(hub.chat_export_stats(&strs(ids), 0, 0, false).unwrap()).to_string();
    assert_eq!(
        stats(&["wxid_old", "wxid_none", " wxid_old"]),
        r#"{"data":{"wxid_old":{"totalMessages":2,"voiceMessages":0,"imageMessages":1,"videoMessages":0,"emojiMessages":0,"transferMessages":0,"redPacketMessages":0,"callMessages":0,"firstTimestamp":1338508800,"lastTimestamp":1401580800},"wxid_none":{"totalMessages":0,"voiceMessages":0,"imageMessages":0,"videoMessages":0,"emojiMessages":0,"transferMessages":0,"redPacketMessages":0,"callMessages":0}}}"#
    );
    assert_eq!(
        stats(&["wxid_old", "room@chatroom"]),
        r#"{"data":{"wxid_old":{"totalMessages":2,"voiceMessages":0,"imageMessages":1,"videoMessages":0,"emojiMessages":0,"transferMessages":0,"redPacketMessages":0,"callMessages":0,"firstTimestamp":1338508800,"lastTimestamp":1401580800},"room@chatroom":{"totalMessages":0,"voiceMessages":0,"imageMessages":0,"videoMessages":0,"emojiMessages":0,"transferMessages":0,"redPacketMessages":0,"callMessages":0,"groupMyMessages":0,"groupActiveSpeakers":0,"groupMemberCount":0}}}"#
    );
    let ranged = hub
        .chat_export_stats(&strs(&["wxid_old"]), 1_400_000_000, 1_500_000_000, false)
        .unwrap();
    assert_eq!(
        json!(ranged).to_string(),
        r#"{"data":{"wxid_old":{"totalMessages":1,"voiceMessages":0,"imageMessages":1,"videoMessages":0,"emojiMessages":0,"transferMessages":0,"redPacketMessages":0,"callMessages":0,"firstTimestamp":1401580800,"lastTimestamp":1401580800}}}"#
    );
}

/// 公众号的消息数和最后的时间取自它的消息表，读不了的（没有 `create_time`）保持原样。
#[test]
fn official_accounts_take_what_can_be_read_of_their_tables() {
    let (_root, hub, _f) = common::custom_hub("tables-official", odd_tables);
    let rows: Vec<(String, Option<i64>, i64, i64)> = hub
        .chat_sessions_list()
        .unwrap()
        .into_iter()
        .filter(|s| s.username.starts_with("gh_"))
        .map(|s| {
            (
                s.username,
                s.message_count_hint,
                s.sort_timestamp,
                s.last_timestamp,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("gh_good".to_string(), Some(2), T0 + 300, T0 + 300),
            ("gh_bad".to_string(), None, 0, 0)
        ]
    );
}

/// 有一张表没有 `create_time` 时，年份由其余的表得出；其余的表都没有能换算成日期的时间时，由各表的时间范围得出：
/// 毫秒的时间换成秒，最早和最晚之间的年份都算，没有时间的表不算。排行改为逐批读出消息再数。
#[test]
fn years_and_rankings_fall_back_when_a_table_cannot_be_counted() {
    let years = |sessions_listed: &[&'static str]| {
        let (_root, hub, _f) = common::custom_hub("tables-years", |f| {
            odd_tables(f);
            let ms = table_name_for("wxid_ms2");
            let sql = format!(
                "{} insert into \"{ms}\"(local_id, create_time) values (1, 1338508800000), (2, 1401580800000);",
                message_table("wxid_ms2", COLUMNS)
            );
            f.db_from("message/message_1.db", &sql);
            sessions(f, sessions_listed);
        });
        let years = hub.report_available_years().unwrap();
        (years.strategy, years.years)
    };
    assert_eq!(
        years(&["wxid_none", "wxid_bad", "wxid_ms", "wxid_old"]),
        ("native".to_string(), vec![2014, 2012])
    );
    assert_eq!(
        years(&["wxid_none", "wxid_bad", "wxid_ms", "wxid_ms2"]),
        ("table-scan".to_string(), vec![2014, 2013, 2012, 2010])
    );
    let (_root, hub, _f) = common::custom_hub("tables-rankings", odd_tables);
    assert_eq!(
        json!(hub.analytics_contact_rankings(0, 0, 0).unwrap()).to_string(),
        r#"[{"username":"wxid_old","displayName":"Old","wechatId":"","messageCount":2,"sentCount":1,"receivedCount":1,"lastMessageTime":1401580800},{"username":"wxid_ms","displayName":"wxid_ms","wechatId":"","messageCount":1,"sentCount":0,"receivedCount":1,"lastMessageTime":1262400000000}]"#
    );
}

/// 消息一样多的私聊按会话列表的顺序排列，收发的数目和最后的时间各是自己的。
#[test]
fn chats_with_as_many_messages_rank_in_the_order_of_the_sessions() {
    let names = ["wxid_f", "wxid_b", "wxid_e", "wxid_a", "wxid_d", "wxid_c"];
    let (_root, hub, _f) = common::custom_hub("tables-ties", |f| {
        f.contact_db(&[ContactSpec::new("wxid_me", 1, "Me")], &[]);
        sessions(f, &names);
        let chats: Vec<(&str, Vec<MsgSpec>)> = names
            .iter()
            .zip(0..)
            .map(|(name, i)| {
                let mut msgs = vec![
                    MsgSpec::text(1, name, T0 + i, "in"),
                    MsgSpec::text(2, "wxid_me", T0 + 100 + i, "out"),
                    MsgSpec::text(3, name, T0 + 50, "in"),
                ];
                if *name == "wxid_a" {
                    msgs.push(MsgSpec::text(4, name, T0, "in"));
                }
                (*name, msgs)
            })
            .collect();
        f.message_shard(0, &chats);
    });
    let rows: Vec<String> = hub
        .analytics_contact_rankings(0, 0, 0)
        .unwrap()
        .into_iter()
        .map(|r| {
            format!(
                "{} {} {} {} {:?}",
                r.username, r.message_count, r.sent_count, r.received_count, r.last_message_time
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            "wxid_a 4 1 3 Some(1700000103)",
            "wxid_f 3 1 2 Some(1700000100)",
            "wxid_b 3 1 2 Some(1700000101)",
            "wxid_e 3 1 2 Some(1700000102)",
            "wxid_d 3 1 2 Some(1700000104)",
            "wxid_c 3 1 2 Some(1700000105)"
        ]
    );
}

/// 预先解码时消息的服务器 ID 可以是整数或写成文字的整数（前后可以有空白）；其他写法当作没有，
/// 这时按本地 ID 和时间找。
#[test]
fn a_voice_is_preloaded_by_its_server_id_as_a_number_or_as_text() {
    let at = 1_700_000_500_i64;
    let (_root, hub, _f) = common::custom_hub("tables-voice", |f| {
        f.session_db(&[]);
        f.message_shard(0, &[("wxid_bob", vec![])]);
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: at,
                local_id: 5,
                svr_id: 501,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
    });
    // 本地 ID 和时间都对不上，只有服务器 ID 能找到
    let by_server = |local_id: i64, server: serde_json::Value| {
        let message = json!({ "localId": local_id, "createTime": at + 9000, "serverId": server, "senderWxid": "wxid_bob" });
        hub.voice_preload("wxid_bob", &[message]).unwrap().prepared
    };
    let found = [
        by_server(11, json!(501)),
        by_server(12, json!("501")),
        by_server(13, json!(" 501 ")),
        by_server(14, json!(501.0)),
        by_server(15, json!("501x")),
        by_server(16, json!(true)),
        by_server(17, json!(null)),
        by_server(18, json!(u64::MAX)),
        by_server(19, json!("")),
        by_server(20, json!(0)),
    ];
    assert_eq!(found, [1, 1, 1, 0, 0, 0, 0, 0, 0, 0]);
    // 服务器 ID 没有用处时按本地 ID 和时间找
    let message = json!({ "localId": 5, "createTime": at, "serverId": "none" });
    assert_eq!(
        hub.voice_preload("wxid_bob", &[message]).unwrap().prepared,
        1
    );
}
