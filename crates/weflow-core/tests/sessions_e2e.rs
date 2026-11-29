//! 合成账号的会话列表和联系人：列出哪些，叫什么名字，是什么种类。
mod common;

use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, DAY, T0};

#[test]
fn sessions_are_filtered_and_named() {
    let (_root, hub) = common::mock_hub("sessions-list");
    let sessions = hub.chat_sessions_list().unwrap();
    let find = |u: &str| sessions.iter().find(|s| s.username == u);
    let bob = find("wxid_bob").unwrap();
    assert_eq!(bob.display_name, "Bobby");
    assert_eq!(bob.unread_count, 2);
    assert_eq!(find("room1@chatroom").unwrap().display_name, "Project Room");
    assert!(find("medianote").is_none());
}

#[test]
fn names_and_avatars_come_from_the_database_whatever_the_cache_holds() {
    let (_root, hub) = common::mock_hub("sessions-desktop-contacts");
    // 桌面版写下的联系人缓存，其中的名字和头像已经过时（#1017）
    let cache = hub.image_cache_root().parent().unwrap().to_path_buf();
    let stale = serde_json::json!({
        "wxid_bob": { "displayName": "Stale Bob", "avatarUrl": "https://stale.invalid/bob.jpg" },
        "room1@chatroom": { "displayName": "Stale Room", "avatarUrl": "https://stale.invalid/room.jpg" },
    });
    std::fs::write(cache.join("contacts.json"), stale.to_string()).unwrap();
    let is_stale = |name: &str, avatar: Option<&str>| {
        name.starts_with("Stale") || avatar.is_some_and(|a| a.contains("stale.invalid"))
    };

    let sessions = hub.chat_sessions_list().unwrap();
    assert!(!sessions.is_empty());
    for s in &sessions {
        assert!(!is_stale(&s.display_name, s.avatar_url.as_deref()), "{s:?}");
    }
    let groups = hub.group_chats().unwrap();
    let room = groups
        .iter()
        .find(|g| g.username == "room1@chatroom")
        .unwrap();
    assert_eq!(room.display_name, "Project Room");
    assert!(
        !is_stale(&room.display_name, room.avatar_url.as_deref()),
        "{room:?}"
    );
}

/// 会话的类型、摘要、未读数、两个时间和最后一条消息的类型取自会话表中它的那一行；会话表没有消息数。
#[test]
fn each_session_carries_what_its_row_holds() {
    let (_root, hub) = common::mock_hub("sessions-fields");
    let sessions = hub.chat_sessions_list().unwrap();
    let row = |u: &str| {
        let s = sessions.iter().find(|s| s.username == u).unwrap();
        (
            s.kind,
            s.summary.as_str(),
            s.unread_count,
            s.sort_timestamp,
            s.last_timestamp,
            s.last_msg_type,
            s.message_count_hint,
        )
    };
    assert_eq!(
        row("wxid_bob"),
        (0, "see you", 2, T0 + 4 * DAY, T0 + 4 * DAY, 1, None)
    );
    assert_eq!(
        row("room1@chatroom"),
        (0, "ok", 0, T0 + 2 * DAY, T0 + 2 * DAY, 1, None)
    );
}

/// 联系人表中有企业微信联系人（类型为 5 的才列出）、`weixin…` 账号、公众号和曾经的好友；
/// 会话表中只有两个企业微信联系人，公众号的消息在 `biz_message_0.db` 中。
fn contacts_world(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("corp@openim", 5, "Corp"),
            ContactSpec::new("other@openim", 1, "Other"),
            ContactSpec::new("added@openim", 5, "Added"),
            ContactSpec::new("weixinteam", 1, "Team"),
            ContactSpec::new("gh_news", 1, "News"),
            ContactSpec::new("wxid_old", 0, "Old Friend"),
            // 类型为 0、没有拼音：不是曾经的好友
            ContactSpec::new("wxid_stranger", 0, ""),
        ],
        &[],
    );
    let session = |username, last_timestamp| SessionSpec {
        username,
        summary: "hi",
        last_timestamp,
        unread: 0,
        last_msg_type: 1,
    };
    f.session_db(&[
        session("corp@openim", T0 + 20),
        session("other@openim", T0 + 10),
    ]);
    f.biz_message_db(
        0,
        &[(
            "gh_news",
            vec![
                MsgSpec::text(1, "gh_news", T0 + 5, "first"),
                MsgSpec::text(2, "gh_news", T0 + 30, "second"),
            ],
        )],
    );
}

/// 企业微信联系人按它在联系人表中的类型列出；会话表中没有的 `weixin…` 账号和公众号由联系人表补上，
/// 公众号的消息数和最后的时间取自它的消息表。
#[test]
fn enterprise_contacts_and_official_accounts_are_listed_by_their_contact_rows() {
    let (_root, hub, _f) = common::custom_hub("sessions-contact-rows", contacts_world);
    let sessions = hub.chat_sessions_list().unwrap();
    let names: Vec<&str> = sessions.iter().map(|s| s.username.as_str()).collect();
    assert_eq!(
        names,
        ["gh_news", "corp@openim", "added@openim", "weixinteam"]
    );
    let news = &sessions[0];
    assert_eq!(
        (
            news.message_count_hint,
            news.sort_timestamp,
            news.last_timestamp
        ),
        (Some(2), T0 + 30, T0 + 30)
    );
    let shown: Vec<&str> = sessions.iter().map(|s| s.display_name.as_str()).collect();
    assert_eq!(shown, ["News", "Corp", "Added", "Team"]);
}

/// 联系人按联系人表中的类型分类：类型为 5 的企业微信联系人和 `weixin…` 账号是好友，类型为 0、有拼音的是曾经的好友；
/// 有会话的按会话表中的时间排在前面，其余按名字排列。
#[test]
fn contacts_are_classified_by_their_type() {
    let (_root, hub, _f) = common::custom_hub("sessions-contact-kinds", contacts_world);
    let contacts = hub.chat_contacts_parsed().unwrap();
    let rows: Vec<(&str, &str)> = contacts
        .iter()
        .map(|c| (c.username.as_str(), c.kind.name()))
        .collect();
    assert_eq!(
        rows,
        [
            ("corp@openim", "friend"),
            ("added@openim", "friend"),
            ("gh_news", "official"),
            ("wxid_old", "former_friend"),
            ("weixinteam", "friend"),
        ]
    );
}

/// 联系人的名字依次取备注、昵称，不认识的用户名用它本身；头像取自联系人表。
#[test]
fn a_contacts_name_and_avatar_come_from_its_row() {
    let (_root, hub) = common::mock_hub("sessions-contact-avatar");
    let named = |u: &str| hub.chat_contact_avatar(u).unwrap();
    assert_eq!(
        named("wxid_bob"),
        (
            Some("https://example.com/bob.png".to_string()),
            "Bobby".to_string()
        )
    );
    assert_eq!(named("wxid_carol"), (None, "Carol".to_string()));
    assert_eq!(named("nobody"), (None, "nobody".to_string()));
}
