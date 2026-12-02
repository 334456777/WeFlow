//! 列不全、值为空或只在 `stranger` 表中的联系人，以及这样的群和群成员，从各处读出来是什么。
mod common;

use serde_json::json;
use weflow_native::db::hex;
use weflow_native::fixture::{Fixture, MsgSpec, SessionSpec, T0};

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

/// `contact` 和 `stranger` 各缺几列、列的先后不同的联系人库：值为 `NULL` 的、名字都为空的、两张表都有的、
/// 只在 `stranger` 里的联系人，还有一行没有用户名，一行的备注存成字节。
fn bare_columns(f: &Fixture) {
    f.contact_db_from(
        "create table contact(id integer primary key, username text, local_type integer, remark text, nick_name text, quan_pin text);
         create table stranger(id integer primary key, nick_name text, username text, alias text);
         create table contact_label(label_id_ integer primary key, label_name_ text, sort_order_ integer);
         insert into contact values
             (1, 'wxid_me', 1, '', 'Me', 'me'),
             (2, 'wxid_bob', 1, 'Bobby', 'Bob', 'bob'),
             (3, 'wxid_null', null, null, null, null),
             (4, 'wxid_blank', 1, '', '', ''),
             (5, 'wxid_both', 0, null, 'Both', 'both'),
             (6, null, 1, 'Nobody', null, null),
             (7, 'weixinhelp', null, null, null, null),
             (8, 'gh_bare', 5, '', 'Bare', null),
             (9, 'wxid_blob', 1, x'426c6f62', null, null);
         insert into stranger values
             (1, 'Far', 'wxid_far', 'far_id'), (2, 'Another', 'wxid_both', 'both_id'), (3, null, 'wxid_dim', null);",
    );
    sessions(
        f,
        &[
            "wxid_bob",
            "wxid_null",
            "wxid_far",
            "wxid_dim",
            "wxid_gone",
            "wxid_both",
        ],
    );
}

/// 联系人表的行原样给出：有哪些列、列的先后和 `NULL` 都与表中的一样；`contact` 里没有的取 `stranger` 的行，
/// 两张表都没有的是空对象。
#[test]
fn contact_rows_are_given_as_they_are_stored() {
    let (_root, hub, _f) = common::custom_hub("contacts-raw", bare_columns);
    let row = |u: &str| hub.contact(u).unwrap().to_string();
    assert_eq!(
        row("wxid_bob"),
        r#"{"id":2,"username":"wxid_bob","local_type":1,"remark":"Bobby","nick_name":"Bob","quan_pin":"bob"}"#
    );
    assert_eq!(
        row("wxid_null"),
        r#"{"id":3,"username":"wxid_null","local_type":null,"remark":null,"nick_name":null,"quan_pin":null}"#
    );
    assert_eq!(
        row("wxid_far"),
        r#"{"id":1,"nick_name":"Far","username":"wxid_far","alias":"far_id"}"#
    );
    assert_eq!(
        row("wxid_both"),
        r#"{"id":5,"username":"wxid_both","local_type":0,"remark":null,"nick_name":"Both","quan_pin":"both"}"#
    );
    assert_eq!(row("wxid_gone"), "{}");
    assert_eq!(row(""), "{}");

    let all = hub.contacts().unwrap();
    let all = all.as_array().unwrap();
    assert_eq!(all.len(), 9);
    assert_eq!(all[1].to_string(), row("wxid_bob"));
    assert_eq!(
        all[5].to_string(),
        r#"{"id":6,"username":null,"local_type":1,"remark":"Nobody","nick_name":null,"quan_pin":null}"#
    );
    assert_eq!(all[8]["remark"], "Blob");
    // 公众号是联系人表的行，后面加上会话的时间
    assert_eq!(
        hub.biz_accounts().unwrap().to_string(),
        r#"{"accounts":[{"id":8,"username":"gh_bare","local_type":5,"remark":"","nick_name":"Bare","quan_pin":null,"lastTime":null}]}"#
    );
}

/// 联系人列表中没有的列和 `NULL` 都当作没有：显示名退到用户名，类型当作 0，没有用户名的行不列。
#[test]
fn missing_and_null_columns_read_as_nothing() {
    let (_root, hub, _f) = common::custom_hub("contacts-bare", bare_columns);
    assert_eq!(
        json!(hub.chat_contacts_parsed().unwrap()).to_string(),
        concat!(
            r#"[{"username":"wxid_bob","displayName":"Bobby","remark":"Bobby","nickname":"Bob","type":"friend"},"#,
            r#"{"username":"wxid_both","displayName":"Both","nickname":"Both","type":"former_friend"},"#,
            r#"{"username":"gh_bare","displayName":"Bare","nickname":"Bare","type":"official"},"#,
            r#"{"username":"wxid_blob","displayName":"Blob","remark":"Blob","type":"friend"},"#,
            r#"{"username":"weixinhelp","displayName":"weixinhelp","type":"friend"},"#,
            r#"{"username":"wxid_blank","displayName":"wxid_blank","type":"friend"}]"#
        )
    );
    assert_eq!(
        json!(hub.chat_tab_counts().unwrap()).to_string(),
        r#"{"private":3,"group":0,"official":1,"former_friend":1}"#
    );
    // 会话列表里由联系人表补上的公众号和 `weixin…` 账号
    let added: Vec<(String, String)> = hub
        .chat_sessions_list()
        .unwrap()
        .into_iter()
        .map(|s| (s.username, s.display_name))
        .filter(|(u, _)| !u.starts_with("wxid_"))
        .collect();
    let named = |u: &str, name: &str| (u.to_string(), name.to_string());
    assert_eq!(
        added,
        [named("weixinhelp", "weixinhelp"), named("gh_bare", "Bare")]
    );
    // 没有 `flag` 和 `chat_room_notify` 列的、不认识的都不折叠、不免打扰、不置顶
    let none = r#"{"isFolded":false,"isMuted":false,"isPinned":false}"#;
    assert_eq!(
        json!(hub
            .chat_statuses(&strs(&["wxid_bob", "wxid_far", "wxid_gone"]))
            .unwrap())
        .to_string(),
        format!(r#"{{"wxid_bob":{none},"wxid_far":{none},"wxid_gone":{none}}}"#)
    );
}

/// 显示名依次取备注、昵称、微信号，都没有时是用户名；`contact` 里没有的取 `stranger` 的行。
#[test]
fn names_fall_back_to_the_username() {
    let (_root, hub, _f) = common::custom_hub("contacts-names", bare_columns);
    let facts = |u: &str| json!(hub.chat_detail_fast(u).unwrap()).to_string();
    assert_eq!(
        facts("wxid_bob"),
        r#"{"wxid":"wxid_bob","displayName":"Bobby","remark":"Bobby","nickName":"Bob","messageCount":0}"#
    );
    assert_eq!(
        facts("wxid_far"),
        r#"{"wxid":"wxid_far","displayName":"Far","nickName":"Far","alias":"far_id","messageCount":0}"#
    );
    assert_eq!(
        facts("wxid_blob"),
        r#"{"wxid":"wxid_blob","displayName":"Blob","remark":"Blob","messageCount":0}"#
    );
    for nameless in ["wxid_null", "wxid_blank", "wxid_dim", "wxid_gone"] {
        assert_eq!(
            facts(nameless),
            format!(r#"{{"wxid":"{nameless}","displayName":"{nameless}","messageCount":0}}"#)
        );
        assert_eq!(
            hub.chat_contact_avatar(nameless),
            Some((None, nameless.to_string()))
        );
    }
    assert_eq!(
        hub.chat_contact_avatar("wxid_both"),
        Some((None, "Both".to_string())),
        "the contact row, not the stranger's"
    );
    let names = hub
        .chat_transfer_names("wxid_bob", "wxid_far", "wxid_dim")
        .unwrap();
    assert_eq!(
        (names.payer_name.as_str(), names.receiver_name.as_str()),
        ("Far", "wxid_dim")
    );
    let listed: Vec<String> = hub
        .sessions_with_names()
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["display_name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        listed,
        ["Bobby", "wxid_null", "Far", "wxid_dim", "wxid_gone", "Both"]
    );
    // 微信号：`stranger` 里的也算，没有的不是 `wxid_` 开头时才写用户名
    let ids: Vec<(String, String)> = hub
        .analytics_exclude_candidates()
        .unwrap()
        .into_iter()
        .filter(|c| !c.wechat_id.is_empty())
        .map(|c| (c.username, c.wechat_id))
        .collect();
    assert_eq!(ids, [("wxid_far".to_string(), "far_id".to_string())]);
}

/// 微信写群昵称的 `ext_buffer` 的十六进制。
#[expect(clippy::unwrap_used, reason = "名字都短于 256 字节")]
fn ext_buffer_hex(members: &[(&str, &str)]) -> String {
    let len = |s: &str| u8::try_from(s.len()).unwrap();
    let mut bytes = Vec::new();
    for (id, nick) in members {
        bytes.extend([0x0a, len(id) + len(nick) + 4, 0x0a, len(id)]);
        bytes.extend(id.as_bytes());
        bytes.extend([0x12, len(nick)]);
        bytes.extend(nick.as_bytes());
    }
    hex(&bytes)
}

/// 列齐全的联系人库和三个群：成员有值为 `NULL` 的、只在 `stranger` 里的、两张表都没有的；`a@chatroom` 的
/// `ext_buffer` 是字节；`b@chatroom` 的是十六进制的文字，群主为 `NULL`，有一个成员查不到用户名；
/// `c@chatroom` 没有成员。
fn rooms(f: &Fixture) {
    let nicknames = ext_buffer_hex(&[("wxid_bob", "Bob in room"), ("wxid_far", "Far in room")]);
    let cols = "id integer primary key, username text, local_type integer, alias text, encrypt_username text, flag integer, \
                remark text, nick_name text, quan_pin text, big_head_url text, small_head_url text, chat_room_notify integer, \
                description text, extra_buffer blob";
    f.contact_db_from(&format!(
        "create table contact({cols}); create table stranger({cols});
         create table name2id(username text primary key);
         create table contact_label(label_id_ integer primary key, label_name_ text, sort_order_ integer);
         create table chat_room(id integer primary key, username text, owner text, ext_buffer blob);
         create table chatroom_member(room_id integer, member_id integer);
         insert into contact(id, username, local_type, alias, flag, remark, nick_name, big_head_url, small_head_url, chat_room_notify) values
             (1, 'wxid_me', 1, '', null, '', 'Me', '', '', null),
             (2, 'wxid_bob', 1, 'bob_id', 512, 'Bobby', 'Bob', '', 'http://small/bob', null),
             (3, 'wxid_null', null, null, null, null, null, null, null, null),
             (10, 'a@chatroom', 2, null, null, null, 'Room A', null, null, null),
             (11, 'b@chatroom', 2, null, null, null, null, 'http://big/b', null, null);
         insert into stranger(id, username, local_type, alias, remark, nick_name, big_head_url, small_head_url) values
             (4, 'wxid_far', 3, 'far_id', null, 'Far', 'http://big/far', 'http://small/far');
         insert into name2id(rowid, username) values
             (1, 'wxid_me'), (2, 'wxid_bob'), (3, 'wxid_null'), (4, 'wxid_far'), (5, 'wxid_gone');
         insert into chat_room values (10, 'a@chatroom', 'wxid_bob', x'{nicknames}'), (11, 'b@chatroom', null, '{nicknames}'),
             (12, 'c@chatroom', '', null);
         insert into chatroom_member values (10, 1), (10, 2), (10, 3), (10, 4), (10, 5), (11, 2), (11, 99);"
    ));
    sessions(
        f,
        &[
            "b@chatroom",
            "a@chatroom",
            "c@chatroom",
            "wxid_far",
            "wxid_bob",
        ],
    );
    f.message_shard(
        0,
        &[
            (
                "a@chatroom",
                vec![MsgSpec::text(1, "wxid_far", T0, "hello")],
            ),
            ("wxid_bob", vec![MsgSpec::text(1, "wxid_bob", T0, "hi")]),
        ],
    );
}

/// 群成员的昵称、备注、微信号取自联系人的行，没有的为空；头像取自 `contact` 的行，没有大头像时是小头像，
/// 都没有时省略；群昵称取自 `ext_buffer`，不论它存成字节还是十六进制的文字。
#[test]
fn group_members_take_what_their_rows_have() {
    let (_root, hub, _f) = common::custom_hub("contacts-rooms", rooms);
    let full = |room: &str| json!(hub.group_members_full(room).unwrap()).to_string();
    assert_eq!(
        full("a@chatroom"),
        concat!(
            r#"[{"username":"wxid_me","displayName":"Me","nickname":"Me","alias":"","remark":"","groupNickname":"","isOwner":false},"#,
            r#"{"username":"wxid_bob","displayName":"Bobby","nickname":"Bob","alias":"bob_id","remark":"Bobby","#,
            r#""groupNickname":"Bob in room","avatarUrl":"http://small/bob","isOwner":true},"#,
            r#"{"username":"wxid_null","displayName":"wxid_null","nickname":"","alias":"","remark":"","groupNickname":"","isOwner":false},"#,
            r#"{"username":"wxid_far","displayName":"Far","nickname":"Far","alias":"far_id","remark":"","#,
            r#""groupNickname":"Far in room","isOwner":false},"#,
            r#"{"username":"wxid_gone","displayName":"wxid_gone","nickname":"","alias":"","remark":"","groupNickname":"","isOwner":false}]"#
        )
    );
    assert_eq!(
        full("b@chatroom"),
        concat!(
            r#"[{"username":"wxid_bob","displayName":"Bobby","nickname":"Bob","alias":"bob_id","remark":"Bobby","#,
            r#""groupNickname":"Bob in room","avatarUrl":"http://small/bob","isOwner":false}]"#
        )
    );
    assert_eq!(full("c@chatroom"), "[]", "no members");
    assert_eq!(full("d@chatroom"), "[]", "no such room");

    let (panel, _) = hub.group_members_panel("a@chatroom", true).unwrap();
    assert_eq!(
        json!(panel).to_string(),
        concat!(
            r#"[{"username":"wxid_bob","displayName":"Bobby","nickname":"Bob","alias":"bob_id","remark":"Bobby","#,
            r#""groupNickname":"Bob in room","avatarUrl":"http://small/bob","isOwner":true,"isFriend":true,"messageCount":0},"#,
            r#"{"username":"wxid_far","displayName":"Far","nickname":"Far","alias":"far_id","remark":"","#,
            r#""groupNickname":"Far in room","isOwner":false,"isFriend":false,"messageCount":1},"#,
            r#"{"username":"wxid_me","displayName":"Me","nickname":"Me","alias":"","remark":"","#,
            r#""groupNickname":"","isOwner":false,"isFriend":false,"messageCount":0},"#,
            r#"{"username":"wxid_gone","displayName":"wxid_gone","nickname":"","alias":"","remark":"","#,
            r#""groupNickname":"","isOwner":false,"isFriend":false,"messageCount":0},"#,
            r#"{"username":"wxid_null","displayName":"wxid_null","nickname":"","alias":"","remark":"","#,
            r#""groupNickname":"","isOwner":false,"isFriend":false,"messageCount":0}]"#
        )
    );
    assert_eq!(
        json!(hub.group_chats().unwrap()).to_string(),
        concat!(
            r#"[{"username":"a@chatroom","displayName":"Room A","memberCount":5},"#,
            r#"{"username":"b@chatroom","displayName":"b@chatroom","memberCount":2,"avatarUrl":"http://big/b"},"#,
            r#"{"username":"c@chatroom","displayName":"c@chatroom","memberCount":0}]"#
        )
    );
}

/// 群的好友数只数 `local_type` 为 1 的成员，不含自己；对方在哪些群里由群成员的用户名得出。
/// 免打扰的单聊看 `flag` 的第 9 位，值为 `NULL` 时当作 0。
#[test]
fn relations_and_flags_count_null_as_zero() {
    let (_root, hub, _f) = common::custom_hub("contacts-relations", rooms);
    let stats = hub
        .chat_export_stats(
            &strs(&["a@chatroom", "c@chatroom", "wxid_far", "wxid_bob"]),
            0,
            0,
            true,
        )
        .unwrap();
    let of = |id: &str| {
        let s = &stats.data[id];
        (
            s.group_member_count,
            s.group_mutual_friends,
            s.private_mutual_groups,
        )
    };
    assert_eq!(of("a@chatroom"), (Some(5), Some(1), None));
    assert_eq!(of("c@chatroom"), (Some(0), Some(0), None));
    assert_eq!(of("wxid_far"), (None, None, Some(1)));
    assert_eq!(of("wxid_bob"), (None, None, Some(2)));
    let statuses = hub
        .chat_statuses(&strs(&["wxid_bob", "wxid_null", "a@chatroom"]))
        .unwrap();
    let muted: Vec<bool> = statuses.values().map(|s| s.is_muted).collect();
    assert_eq!(muted, [true, false, false]);
}
