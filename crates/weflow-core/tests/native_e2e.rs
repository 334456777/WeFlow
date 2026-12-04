//! 服务层在只读数据库层上的行为，主要用标准的合成账号（`weflow_native::fixture::Fixture::standard`）测试。
#![expect(
    clippy::cast_possible_truncation,
    reason = "测试用的值都放得下，或者本来就要回绕"
)]

mod common;

use serde_json::{json, Value};
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::MessageExportRequest;

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn request(session: &str, format: &str) -> MessageExportRequest {
    MessageExportRequest {
        session_id: session.into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    }
}

#[test]
fn connection_opens_the_encrypted_account() {
    let (_root, hub) = common::mock_hub("n-conn");
    assert!(hub.db_test().unwrap().account_dir.is_dir());
}

#[test]
fn a_wrong_key_is_reported_as_a_native_error() {
    let (root, _hub) = common::mock_hub("n-badkey");
    // 同一个账号，换一个密钥
    let bad = common::hub_for_account(
        &root,
        &root.join("data/wxid_me_ab12"),
        &"11".repeat(32),
        "wxid_me_ab12",
        |_| {},
    );
    let err = bad.db_test().unwrap_err();
    assert_eq!(err.code, "native_error");
    // 普通命令在读第一个数据库时检查密钥：错误和退出码都相同
    for err in [
        bad.contacts().unwrap_err(),
        bad.messages("wxid_bob", 10, 0).unwrap_err(),
        bad.sessions().unwrap_err(),
    ] {
        assert_eq!(err.code, "native_error");
        assert_eq!(err.exit_code, 4);
        assert!(err.message.contains("cannot decrypt"), "{}", err.message);
    }
}

#[test]
fn session_list_is_filtered_sorted_and_carries_unread_counts() {
    let (_root, hub) = common::mock_hub("n-sessions");
    let sessions = hub.chat_sessions_list().unwrap();
    let names: Vec<&str> = sessions.iter().map(|s| s.username.as_str()).collect();
    // 公众号不是真正的会话：会话表里它的那一行换成指向历史消息的占位行
    assert_eq!(names, ["wxid_bob", "room1@chatroom", "gh_news"]);
    assert_eq!(sessions[0].unread_count, 2);
    assert_eq!(sessions[0].summary, "see you");
    assert_ne!(sessions[2].summary, "daily");
}

/// 不带 `parsed` 的 `chat message` 的回答（JSON）：数据库的行和消息。
#[expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]
fn lookup_id(
    hub: &weflow_core::services::ServiceHub,
    session: &str,
    id: i64,
    at: Option<i64>,
) -> Value {
    let row = hub.chat_message_by_id(session, id, at).unwrap();
    serde_json::json!(hub.message_lookup(row, session))
}

/// 同 [`lookup_id`]，按服务器 ID 查找。
#[expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]
fn lookup_server_id(hub: &weflow_core::services::ServiceHub, session: &str, id: &str) -> Value {
    let row = hub.chat_message_by_server_id(session, id).unwrap();
    serde_json::json!(hub.message_lookup(row, session))
}

#[test]
fn single_messages_are_normalised_across_shards_and_compression() {
    let (_root, hub) = common::mock_hub("n-single");
    let m = lookup_id(&hub, "wxid_bob", 5, None);
    assert_eq!(m["message"]["text"], "see you");
    assert_eq!(m["message"]["isSend"], 0);
    assert_eq!(m["message"]["senderUsername"], "wxid_bob");

    let mine = lookup_id(&hub, "wxid_bob", 2, None);
    assert_eq!(mine["message"]["isSend"], 1);
    assert_eq!(mine["message"]["senderUsername"], "wxid_me");

    // `local_id` 4 在分片 1 中，存成 zstd 压缩的 blob
    let compressed = lookup_server_id(&hub, "wxid_bob", "1004");
    assert_eq!(compressed["message"]["text"], "later, compressed");
    assert!(
        hub.chat_message_by_id("wxid_bob", 99, None).is_err(),
        "unknown ids are an error"
    );
}

#[test]
fn a_local_id_shared_by_two_message_databases_is_told_apart() {
    use weflow_native::fixture::{MsgSpec, SessionSpec, DAY, T0};
    // 本地 ID 1 在分片 0 中是图片，在分片 1 中是文字（#144）
    let (_root, hub, _f) = common::custom_hub("n-local-id", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0 + DAY,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(
                        1,
                        "wxid_bob",
                        T0,
                        "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
                    )
                    .of_type(3),
                    MsgSpec::text(2, "wxid_bob", T0 + 60, "only here"),
                ],
            )],
        );
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(1, "wxid_me", T0 + DAY, "newer text")],
            )],
        );
    });

    // 不给发送时间时不猜是哪一条
    let err = hub
        .chat_message_by_id("wxid_bob", 1, None)
        .unwrap_err()
        .payload();
    assert_eq!(err.code, "invalid_arguments", "{}", err.message);
    let candidates = err.details.unwrap()["candidates"].clone();
    assert_eq!(
        candidates
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["createTime"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [T0 + DAY, T0]
    );
    // 发送时间选出其中一条
    let image = lookup_id(&hub, "wxid_bob", 1, Some(T0));
    assert_eq!(image["message"]["localType"], 3);
    let text = lookup_id(&hub, "wxid_bob", 1, Some(T0 + DAY));
    assert_eq!(text["message"]["text"], "newer text");
    assert!(hub.chat_message_by_id("wxid_bob", 1, Some(T0 + 5)).is_err());
    // 只有一个数据库有的 ID 不需要别的信息
    let only = lookup_id(&hub, "wxid_bob", 2, None);
    assert_eq!(only["message"]["text"], "only here");

    // 消息 1 的图片取的是那张图片，不是较新的文字：一直走到查找文件那一步
    let err = hub
        .image_data_for_message("wxid_bob", "1", None)
        .unwrap_err()
        .payload();
    assert!(!err.message.contains("md5"), "{}", err.message);
    assert_ne!(err.code, "invalid_arguments", "{}", err.message);
}

#[test]
fn dates_counts_statuses_and_tab_counts() {
    let (_root, hub) = common::mock_hub("n-dates");
    let dates = json!(hub.chat_dates("wxid_bob").unwrap());
    let dates = dates["dates"].as_array().unwrap();
    assert_eq!(
        dates.len(),
        4,
        "five messages on four distinct days: {dates:?}"
    );

    let per_day = json!(hub.chat_date_counts("wxid_bob").unwrap());
    let total: i64 = per_day["counts"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n.as_i64().unwrap())
        .sum();
    assert_eq!(total, 5);

    let counts = hub
        .chat_counts(&strs(&["wxid_bob", "room1@chatroom", "nobody"]))
        .unwrap();
    assert_eq!(
        (
            counts["wxid_bob"],
            counts["room1@chatroom"],
            counts["nobody"]
        ),
        (5, 3, 0)
    );

    let st = json!(hub
        .chat_statuses(&strs(&["room1@chatroom", "wxid_bob", "wxid_carol"]))
        .unwrap());
    assert_eq!(
        st["room1@chatroom"],
        json!({"isFolded": true, "isMuted": true, "isPinned": false})
    );
    assert_eq!(
        st["wxid_bob"],
        json!({"isFolded": false, "isMuted": false, "isPinned": false})
    );
    assert_eq!(
        st["wxid_carol"],
        json!({"isFolded": false, "isMuted": false, "isPinned": true})
    );

    let tabs = json!(hub.chat_tab_counts().unwrap());
    assert_eq!(tabs["group"], 1);
    // bob 和 carol：不算账号自己的那一行（#1079），也不算文件传输助手
    assert_eq!(tabs["private"], 2, "{tabs}");
}

#[test]
fn contacts_and_groups_resolve_names_owner_and_nicknames() {
    let (_root, hub) = common::mock_hub("n-contacts");
    let contact = hub.contact("wxid_bob").unwrap();
    assert_eq!(contact["nick_name"], "Bob");
    assert_eq!(contact["remark"], "Bobby");
    assert_eq!(hub.contacts().unwrap().as_array().unwrap().len(), 7);

    let members = hub.group_members_full("room1@chatroom").unwrap();
    let names: Vec<&str> = members
        .iter()
        .map(|m| m["username"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 3);
    for n in ["wxid_me", "wxid_bob", "wxid_quiet"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    let bob = members
        .iter()
        .find(|m| m["username"] == "wxid_bob")
        .unwrap();
    assert_eq!(bob["isOwner"], true, "{bob}");
    assert_eq!(bob["groupNickname"], "Bob in room", "{bob}");
}

#[test]
fn parsed_contacts_are_grouped_and_named_with_their_avatar() {
    let (_root, hub) = common::mock_hub("n-contacts-parsed");
    let contacts = json!(hub.chat_contacts_parsed().unwrap());
    let contacts = contacts.as_array().unwrap();
    let rows: Vec<String> = contacts
        .iter()
        .map(|c| {
            format!(
                "{} {} {}",
                c["type"].as_str().unwrap(),
                c["username"].as_str().unwrap(),
                c["displayName"].as_str().unwrap()
            )
        })
        .collect();
    // 最近有会话的在前，其余按名字排列；每个联系人的种类和名字与桌面版显示的相同；
    // 账号自己的那一行（`wxid_me`，存得与好友的一样）不是联系人（#1079）
    assert_eq!(
        rows,
        [
            "friend wxid_bob Bobby",
            "group room1@chatroom Project Room",
            "official gh_news News",
            "friend wxid_carol Carol",
        ]
    );
    let bob = contacts
        .iter()
        .find(|c| c["username"] == "wxid_bob")
        .unwrap();
    assert_eq!(
        *bob,
        serde_json::json!({ "username": "wxid_bob", "displayName": "Bobby", "remark": "Bobby", "nickname": "Bob",
            "alias": "bobby_id", "type": "friend", "avatarUrl": "https://example.com/bob.png" })
    );
}

#[test]
fn every_format_exports_five_messages_of_a_conversation() {
    let (root, hub) = common::mock_hub("n-formats");
    for (format, file) in [
        ("json", "a.json"),
        ("arkme-json", "b.json"),
        ("chatlab", "c.json"),
        ("chatlab-jsonl", "d.jsonl"),
        ("excel", "e.xlsx"),
        ("txt", "f.txt"),
        ("weclone", "g.csv"),
        ("html", "h.html"),
        ("sql", "i.sql"),
    ] {
        let out = root.join("out").join(file);
        let result = hub
            .export_messages(&request("wxid_bob", format), &out)
            .unwrap_or_else(|e| panic!("{format}: {e}"));
        assert_eq!(result.count, 5, "{format}");
        assert!(
            out.metadata().unwrap().len() > 100,
            "{format} output is empty"
        );
    }
}

#[test]
fn json_export_carries_names_senders_and_decoded_text() {
    let (root, hub) = common::mock_hub("n-json");
    let out = root.join("out/bob.json");
    hub.export_messages(&request("wxid_bob", "json"), &out)
        .unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let msgs = doc["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 5);
    let contents: Vec<&str> = msgs.iter().filter_map(|m| m["content"].as_str()).collect();
    assert!(
        contents.contains(&"hello") && contents.contains(&"later, compressed"),
        "{contents:?}"
    );
    let first = &msgs[0];
    assert_eq!(first["senderUsername"], "wxid_bob");
    assert_eq!(
        first["senderDisplayName"], "Bobby",
        "remark wins over nickname"
    );
    assert_eq!(first["isSend"], 0);
    let mine = msgs.iter().find(|m| m["content"] == "hi bob").unwrap();
    assert_eq!(mine["isSend"], 1);
    assert!(
        msgs.windows(2)
            .all(|w| w[0]["createTime"].as_i64() <= w[1]["createTime"].as_i64()),
        "oldest first"
    );
}

#[test]
fn group_export_uses_group_nicknames_and_strips_sender_prefixes() {
    let (root, hub) = common::mock_hub("n-group");
    let out = root.join("out/room.json");
    let mut req = request("room1@chatroom", "json");
    req.display_pref = DisplayPref::GroupNickname;
    hub.export_messages(&req, &out).unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let msgs = doc["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 3);
    // 微信把群里的文字存成 `<wxid>:\n<text>`；导出与桌面版一样去掉 `<wxid>:`（其后的换行保留，所以比较前要 trim）
    let welcome = msgs
        .iter()
        .find(|m| m["content"].as_str().map(str::trim) == Some("welcome"))
        .expect("the sender prefix is stripped from group text");
    assert_eq!(welcome["senderUsername"], "wxid_bob");
    assert_eq!(welcome["senderDisplayName"], "Bob in room");
}

#[test]
fn date_range_and_sender_filters_apply() {
    let (root, hub) = common::mock_hub("n-filter");
    let mut req = request("wxid_bob", "txt");
    req.sender = Some("wxid_me".into());
    let out = root.join("out/mine.txt");
    let result = serde_json::to_value(hub.export_messages(&req, &out).unwrap()).unwrap();
    assert_eq!(result["count"], 2, "only my two messages");
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("hi bob") && text.contains("later, compressed") && !text.contains("hello"),
        "{text}"
    );
}

// ── 统计 ──

#[test]
fn overall_statistics_count_private_chats_by_type_and_direction() {
    let (_root, hub) = common::mock_hub("n-overall");
    let s = json!(hub.analytics_overall_statistics().unwrap());
    // 每次都从数据库读取：不保存任何在新消息到来后会过期的东西
    let cache = hub
        .image_cache_root()
        .parent()
        .unwrap()
        .join("analytics_cache.json");
    assert!(!cache.exists());
    assert_eq!(
        s["totalMessages"], 5,
        "only private chats count: the group is excluded"
    );
    // 这五条分布在四天里（T0 两条，之后的第 1、3、4 天各一条），按实际的天数计（#307）
    assert_eq!(s["activeDays"], 4);
    assert_eq!(
        (s["textMessages"].as_i64(), s["imageMessages"].as_i64()),
        (Some(4), Some(1))
    );
    assert_eq!(
        (s["sentMessages"].as_i64(), s["receivedMessages"].as_i64()),
        (Some(2), Some(3))
    );
    assert_eq!(s["firstMessageTime"], 1_700_000_000_i64);
    assert_eq!(s["lastMessageTime"], 1_700_000_000_i64 + 4 * 86_400);
    assert_eq!(s["messageTypeCounts"], json!({"1": 4, "3": 1}));
}

#[test]
fn chat_detail_lists_shard_tables_with_counts_and_times() {
    let (_root, hub) = common::mock_hub("n-detail");
    let d = json!(hub.chat_detail("wxid_bob").unwrap());
    assert_eq!(d["displayName"], "Bobby");
    assert_eq!(
        (
            d["remark"].as_str(),
            d["nickName"].as_str(),
            d["alias"].as_str()
        ),
        (Some("Bobby"), Some("Bob"), Some("bobby_id"))
    );
    assert_eq!(d["avatarUrl"], "https://example.com/bob.png");
    assert_eq!(d["messageCount"], 5);
    assert_eq!(d["firstMessageTime"], 1_700_000_000_i64);
    assert_eq!(d["latestMessageTime"], 1_700_000_000_i64 + 4 * 86_400);
    let tables = d["messageTables"].as_array().unwrap();
    assert_eq!(tables.len(), 2);
    assert_eq!(
        (tables[0]["dbName"].as_str(), tables[0]["count"].as_i64()),
        (Some("message_0.db"), Some(3))
    );
    assert_eq!(
        (tables[1]["dbName"].as_str(), tables[1]["count"].as_i64()),
        (Some("message_1.db"), Some(2))
    );
}

#[test]
fn export_stats_report_type_counts_and_group_relations() {
    let (_root, hub) = common::mock_hub("n-exportstats");
    let s = serde_json::to_value(
        hub.chat_export_stats(&strs(&["wxid_bob", "room1@chatroom"]), 0, 0, true)
            .unwrap(),
    )
    .unwrap();
    let bob = &s["data"]["wxid_bob"];
    assert_eq!(
        (
            bob["totalMessages"].as_i64(),
            bob["imageMessages"].as_i64(),
            bob["voiceMessages"].as_i64()
        ),
        (Some(5), Some(1), Some(0))
    );
    assert_eq!(bob["privateMutualGroups"], 1, "bob is a member of room1");
    let room = &s["data"]["room1@chatroom"];
    assert_eq!(room["totalMessages"], 3);
    assert_eq!(room["groupMyMessages"], 1);
    assert_eq!(room["groupActiveSpeakers"], 3);
    assert_eq!(room["groupMemberCount"], 3);
    assert_eq!(
        room["groupMutualFriends"], 1,
        "of bob/me/quiet only bob is a friend other than me"
    );
    // 只问私聊时，它所在的群从会话列表中找出
    let alone = serde_json::to_value(
        hub.chat_export_stats(&strs(&["wxid_bob"]), 0, 0, true)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(alone["data"]["wxid_bob"]["privateMutualGroups"], 1);
}

#[test]
fn group_ranking_hours_and_media_mix() {
    let (_root, hub) = common::mock_hub("n-groupstats");
    let ranking = hub
        .group_message_ranking("room1@chatroom", 10, 0, 0)
        .unwrap();
    assert_eq!(ranking.len(), 3);
    assert!(ranking.iter().all(|r| r.message_count == 1));
    // 上限为 0 时列出所有成员，与其他列表一样（#1047）
    let ranked = |limit| {
        hub.group_message_ranking("room1@chatroom", limit, 0, 0)
            .unwrap()
            .len()
    };
    assert_eq!((ranked(0), ranked(1), ranked(2)), (3, 1, 2));
    let names: Vec<&str> = ranking
        .iter()
        .map(|r| r.member.display_name.as_str())
        .collect();
    for n in ["Bobby", "Me Nick", "Quiet"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    let hours = hub.group_active_hours("room1@chatroom", 0, 0).unwrap();
    let total: i64 = hours.hourly_distribution.values().sum();
    assert_eq!(total, 3);
    let media = hub.group_media_stats("room1@chatroom", 0, 0).unwrap();
    assert_eq!(media.total, 3);
    assert_eq!(media.type_counts[0].kind, 1);
}

/// 关注的公众号是用户名以 `gh_` 开头的联系人，各带会话表中它那一行的 `last_timestamp`。
#[test]
fn official_accounts_carry_the_time_of_their_session() {
    let (_root, hub) = common::mock_hub("n-biz-accounts");
    let accounts = hub.biz_accounts().unwrap();
    let listed: Vec<(&str, &Value)> = accounts["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["username"].as_str().unwrap(), &a["lastTime"]))
        .collect();
    assert_eq!(listed, [("gh_news", &json!(1_700_000_000_i64))]);
}

/// 微信支付的通知来自两处：微信支付账号自己的会话，以及服务通知里微信支付发的卡片。两处的消息按时间合在一起分页，
/// 每一页都是合并后的那一段；别的公众号的卡片不列出，但分页时也算一条。
#[test]
fn pay_records_of_both_sessions_are_paged_as_one_list() {
    use weflow_native::fixture::{MsgSpec, T0};
    const PAY: &str = "gh_3dfda90e39d6";
    let notice = |id: i64, at: i64, title: &str| {
        let xml = format!(
            "<msg><appmsg><title>{title}</title><des>付款金额¥1.00</des><mmreader><template_header>\
             <display_name>Shop</display_name><pub_time>{}</pub_time></template_header></mmreader></appmsg></msg>",
            T0 + at
        );
        MsgSpec::text(id, PAY, T0 + at, &xml).of_type(49)
    };
    let card = |id: i64, at: i64, from: &str, title: &str| {
        let xml = format!(
            "<msg><fromusername>{from}</fromusername><appmsg><title>{title}</title><des>d</des></appmsg></msg>"
        );
        MsgSpec::text(id, "notifymessage", T0 + at, &xml).of_type(49)
    };
    let (_root, hub, _f) = common::custom_hub("n-pay-merged", |f| {
        f.session_db(&[]);
        f.contact_db(&[], &[]);
        f.biz_message_db(
            0,
            &[
                (
                    PAY,
                    vec![
                        notice(1, 0, "pay 1"),
                        notice(2, 20, "pay 3"),
                        notice(3, 40, "pay 5"),
                    ],
                ),
                (
                    "notifymessage",
                    vec![
                        card(1, 10, PAY, "card 2"),
                        card(2, 30, "gh_other", "other 4"),
                        card(3, 50, PAY, "card 6"),
                    ],
                ),
            ],
        );
    });
    let merged = ["card 6", "pay 5", "other 4", "pay 3", "card 2", "pay 1"];
    for limit in 1..=7usize {
        for offset in 0..=7usize {
            let page = hub
                .biz_pay_records(
                    i32::try_from(limit).unwrap(),
                    i32::try_from(offset).unwrap(),
                )
                .unwrap();
            let titles: Vec<&str> = page.records.iter().map(|r| r.title.as_str()).collect();
            let want: Vec<&str> = merged
                .iter()
                .skip(offset)
                .take(limit)
                .copied()
                .filter(|t| !t.starts_with("other"))
                .collect();
            assert_eq!(titles, want, "limit {limit}, offset {offset}");
            if offset + limit < merged.len() {
                assert!(page.has_more, "limit {limit}, offset {offset}");
            }
            if merged.len().saturating_sub(offset) < limit {
                assert!(!page.has_more, "limit {limit}, offset {offset}");
            }
        }
    }
    let all: Vec<String> = hub
        .biz_pay_records(0, 0)
        .unwrap()
        .records
        .into_iter()
        .map(|r| r.title)
        .collect();
    assert_eq!(all, ["card 6", "pay 5", "pay 3", "card 2", "pay 1"]);
}

#[test]
fn report_years_come_from_the_data() {
    let (_root, hub) = common::mock_hub("n-years");
    let y = hub.report_available_years().unwrap();
    assert_eq!(y.years, [2023]);
    assert_eq!(y.strategy, "native");
}

// ── 朋友圈 ──

#[test]
fn moments_timeline_is_enriched_with_names_avatars_and_fixed_urls() {
    let (_root, hub) = common::mock_hub("n-sns");
    let q = weflow_core::services::SnsTimelineQuery {
        limit: 10,
        offset: 0,
        usernames: vec![],
        keyword: None,
        start: 0,
        end: 0,
    };
    // 与 `sns timeline` 的回答相同
    let answer = json!(hub.sns_timeline_query(&q).unwrap());
    let posts = answer.as_array().unwrap();
    let descs: Vec<&str> = posts
        .iter()
        .map(|p| p["contentDesc"].as_str().unwrap())
        .collect();
    assert_eq!(
        descs,
        [
            "old style",
            "carol video",
            "second post",
            "my post",
            "bob trip"
        ]
    );

    let trip = posts
        .iter()
        .find(|p| p["contentDesc"] == "bob trip")
        .unwrap();
    assert_eq!(
        trip["nickname"], "Bobby",
        "remark wins, filled in from the contact book"
    );
    assert_eq!(trip["avatarUrl"], "https://example.com/bob.png");
    let media = trip["media"].as_array().unwrap();
    assert_eq!(media.len(), 2);
    assert_eq!(
        media[0]["url"], "https://url/1?token=TU1&idx=1",
        "http is upgraded and the token/idx are appended"
    );
    assert_eq!(media[0]["key"], "2");
    assert_eq!(trip["likes"], json!(["Me Nick", "Carol"]));
    // SQLite 存成负数的无符号雪花 ID
    assert_eq!(posts[0]["tid"], "18446744073709551611");

    let only_me = weflow_core::services::SnsTimelineQuery {
        usernames: vec!["wxid_me".into()],
        ..q.clone()
    };
    assert_eq!(hub.sns_timeline_query(&only_me).unwrap().len(), 2);
    let searched = weflow_core::services::SnsTimelineQuery {
        keyword: Some("video".into()),
        ..q
    };
    assert_eq!(hub.sns_timeline_query(&searched).unwrap().len(), 1);
}

// ── 报告 ──

#[test]
fn dual_report_combines_native_counts_with_service_side_details() {
    let (_root, hub) = common::mock_hub("n-dual");
    let d = serde_json::to_value(hub.report_dual("wxid_bob", 0, &[]).unwrap()).unwrap();
    assert_eq!(
        (d["friendName"].as_str(), d["selfName"].as_str()),
        (Some("Bobby"), Some("Me Nick"))
    );
    let s = &d["stats"];
    // 字数：`hello` 5 + `hi bob` 6 + `later, compressed` 17 + `see you` 7；图片的 XML 不算文字
    assert_eq!(
        (
            s["totalMessages"].as_i64(),
            s["totalWords"].as_i64(),
            s["imageCount"].as_i64(),
            s["voiceCount"].as_i64(),
            s["emojiCount"].as_i64()
        ),
        (Some(5), Some(35), Some(1), Some(0), Some(0))
    );
    assert_eq!(
        d["initiative"],
        json!({"initiated": 1, "received": 3}),
        "conversations start at messages 1, 3, 4 and 5; only message 4 is mine"
    );
    assert_eq!(
        d["response"],
        json!({"avg": 60, "fastest": 60, "slowest": 60, "count": 1})
    );
    assert_eq!(d["streak"]["days"], 2);
    assert_eq!(d["firstChat"]["content"], "hello");
    assert_eq!(d["firstChatMessages"].as_array().unwrap().len(), 5);
    assert!(d["yearFirstChat"].is_null(), "year 0 means all years");
    let heat_total: i64 = d["heatmap"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r.as_array().unwrap())
        .map(|n| n.as_i64().unwrap())
        .sum();
    assert_eq!(heat_total, 5);
    assert_eq!(
        d["monthly"]
            .as_object()
            .unwrap()
            .values()
            .map(|n| n.as_i64().unwrap())
            .sum::<i64>(),
        5
    );
    assert_eq!(d["topPhrases"], json!([]), "nothing was typed twice");
}

/// 双人报告中双方最常用的表情由服务层逐条数出：只读数据库层给出表情的条数，不给出排行。
#[test]
fn each_sides_top_sticker_is_counted_from_the_messages() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, T0};
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let sticker = |id: i64, from: &'static str, at: i64, md5: &str| {
        MsgSpec::text(
            id,
            from,
            T0 + at,
            &format!("<msg><emoji md5=\"{md5}\" cdnurl=\"https://e.example/{md5}\"/></msg>"),
        )
        .of_type(47)
    };
    let (_root, hub, _f) = common::custom_hub("n-dual-stickers", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
            ],
            &[],
        );
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0 + 30,
            unread: 0,
            last_msg_type: 47,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    sticker(1, "wxid_me", 0, A),
                    sticker(2, "wxid_me", 10, B),
                    sticker(3, "wxid_me", 20, A),
                    sticker(4, "wxid_bob", 30, B),
                ],
            )],
        );
    });
    let d = serde_json::to_value(hub.report_dual("wxid_bob", 0, &[]).unwrap()).unwrap();
    let s = &d["stats"];
    assert_eq!(s["emojiCount"], 4);
    assert_eq!(
        (
            s["myTopEmojiMd5"].as_str(),
            s["myTopEmojiCount"].as_i64(),
            s["myTopEmojiUrl"].as_str()
        ),
        (
            Some(A),
            Some(2),
            Some(format!("https://e.example/{A}").as_str())
        )
    );
    assert_eq!(
        (
            s["friendTopEmojiMd5"].as_str(),
            s["friendTopEmojiCount"].as_i64(),
            s["friendTopEmojiUrl"].as_str()
        ),
        (
            Some(B),
            Some(1),
            Some(format!("https://e.example/{B}").as_str())
        )
    );
}

#[test]
fn annual_report_uses_native_extras_and_native_moments() {
    let (_root, hub) = common::mock_hub("n-annual");
    let a = serde_json::to_value(hub.report_annual(2023).unwrap()).unwrap();
    assert_eq!(
        (a["totalMessages"].as_i64(), a["totalFriends"].as_i64()),
        (Some(5), Some(1)),
        "private chats only"
    );
    let core = &a["coreFriends"][0];
    assert_eq!(
        (core["username"].as_str(), core["displayName"].as_str()),
        (Some("wxid_bob"), Some("Bobby"))
    );
    assert_eq!(
        (
            core["messageCount"].as_i64(),
            core["sentCount"].as_i64(),
            core["receivedCount"].as_i64()
        ),
        (Some(5), Some(2), Some(3))
    );
    assert_eq!(a["socialInitiative"]["initiatedChats"], 1);
    assert_eq!(a["socialInitiative"]["receivedChats"], 3);
    assert_eq!(a["longestStreak"]["days"], 2);
    assert_eq!(a["peakDay"]["messageCount"], 2);
    let november = &a["monthlyTopFriends"][10];
    assert_eq!(
        (
            november["month"].as_i64(),
            november["displayName"].as_str(),
            november["messageCount"].as_i64()
        ),
        (Some(11), Some("Bobby"), Some(5)),
        "the per-month ranking needs the native per-session monthly counts"
    );
    assert_eq!(a["monthlyTopFriends"][0]["messageCount"], 0);
    assert_eq!(
        a["snsStats"]["totalPosts"], 2,
        "the owner's own Moments posts"
    );
    assert_eq!(a["snsStats"]["topLikers"][0]["username"], "wxid_bob");
    // 没有消息的年份得到空报告，不报错；年份 0 包括所有年份
    assert_eq!(hub.report_annual(0).unwrap().total_messages, 5);
}

#[test]
fn a_report_year_outside_1970_to_2100_is_refused() {
    let (_root, hub) = common::mock_hub("n-report-year");
    // 消息都在 2023 年：1970 年以前的年份算出的起止秒数是负数，读取层把它当作「不限」，会报告全部消息
    for year in [1969, 1800, -5, 2101, i32::MIN, i32::MAX] {
        let annual = hub.report_annual(year).unwrap_err();
        assert_eq!(annual.code, "invalid_arguments", "annual {year}");
        assert_eq!(annual.exit_code, 2, "annual {year}");
        let dual = hub.report_dual("wxid_bob", year, &[]).unwrap_err();
        assert_eq!(dual.code, "invalid_arguments", "dual {year}");
        assert_eq!(dual.exit_code, 2, "dual {year}");
    }
    // 范围的两端与其他年份一样：没有消息，得到空报告而不是报错
    for year in [1970, 2100] {
        let annual = hub.report_annual(year).unwrap();
        assert_eq!((annual.year, annual.total_messages), (year, 0));
        let dual = hub.report_dual("wxid_bob", year, &[]).unwrap();
        assert_eq!((dual.year, dual.stats.total_messages), (year, 0));
    }
}

#[test]
fn annual_report_breaks_ties_the_same_way_every_time() {
    use chrono::TimeZone;
    use weflow_native::fixture::{MsgSpec, SessionSpec};
    // 本地时间 1:00：不论测试在哪个时区运行，这些消息都在 0:00 到 6:00 之间
    let night = chrono::Local
        .with_ymd_and_hms(2023, 11, 14, 1, 0, 0)
        .unwrap()
        .timestamp();
    let (_root, hub, _f) = common::custom_hub("n-annual-ties", |f| {
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: night,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[session("wxid_ann"), session("wxid_cat")]);
        // 与两人的消息一样多，又在同一个夜里：`peakDay` 和 `midnightKing` 选的好友都打成平手
        let two = |who: &'static str, first: i64| {
            (
                who,
                vec![
                    MsgSpec::text(first, who, night, "hi"),
                    MsgSpec::text(first + 1, who, night + 60, "there"),
                ],
            )
        };
        f.message_shard(0, &[two("wxid_ann", 1), two("wxid_cat", 3)]);
    });
    let picks = |a: weflow_core::contract::AnnualReport| {
        (
            a.peak_day.unwrap().top_friend,
            a.midnight_king.unwrap().display_name,
        )
    };
    let first = picks(hub.report_annual(2023).unwrap());
    assert_eq!(first.0, first.1, "{first:?}");
    for _ in 0..8 {
        assert_eq!(picks(hub.report_annual(2023).unwrap()), first);
    }
}

#[test]
fn reports_count_what_quotes_say_as_phrases() {
    use chrono::TimeZone;
    use weflow_native::fixture::{MsgSpec, SessionSpec};
    let noon = chrono::Local
        .with_ymd_and_hms(2023, 11, 14, 12, 0, 0)
        .unwrap()
        .timestamp();
    let quote = |local_id, who: &'static str, after: i64, said: &str| {
        MsgSpec::text(
            local_id,
            who,
            noon + after,
            &format!(
                "<msg><appmsg appid=\"\" sdkver=\"0\"><title>{said}</title><des></des><type>57</type>\
                 <refermsg><type>1</type><svrid>1001</svrid><fromusr>wxid_pal</fromusr>\
                 <displayname>Pal</displayname><content>吃饭了吗</content></refermsg></appmsg></msg>"
            ),
        )
        .of_type(244813135921)
    };
    let (_root, hub, _f) = common::custom_hub("n-report-quotes", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_pal",
            summary: "",
            last_timestamp: noon,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_pal",
                vec![
                    MsgSpec::text(1, "wxid_pal", noon, "吃饭了吗"),
                    quote(2, "wxid_me", 60, "吃过了"),
                    // 压缩存放，微信对多数 app 消息都这样存
                    quote(3, "wxid_me", 120, "吃过了").compressed(),
                    quote(4, "wxid_pal", 180, "好的呀"),
                    quote(5, "wxid_pal", 240, "好的呀").compressed(),
                ],
            )],
        );
    });
    let mine = json!([{"phrase": "吃过了", "count": 2}]);
    let annual = serde_json::to_value(hub.report_annual(2023).unwrap()).unwrap();
    assert_eq!(
        annual["topPhrases"], mine,
        "my replies, not the quoted message"
    );
    let dual = serde_json::to_value(hub.report_dual("wxid_pal", 2023, &[]).unwrap()).unwrap();
    assert_eq!(
        dual["topPhrases"],
        json!([{"phrase": "吃过了", "count": 2}, {"phrase": "好的呀", "count": 2}])
    );
    assert_eq!(dual["myExclusivePhrases"], mine);
    assert_eq!(
        dual["friendExclusivePhrases"],
        json!([{"phrase": "好的呀", "count": 2}])
    );
}

#[test]
fn footprint_reports_private_chats_segments_and_mentions() {
    let (_root, hub) = common::mock_hub("n-footprint");
    let f = hub.footprint(0, 0).unwrap();
    assert_eq!(
        json!(f.summary),
        json!({"private_inbound_people": 1, "private_replied_people": 1, "private_outbound_people": 1, "private_reply_rate": 1.0, "mention_count": 0, "mention_group_count": 0})
    );
    let bob = &f.private_sessions[0];
    assert_eq!(
        (bob.incoming_count, bob.outgoing_count, bob.replied),
        (3, 2, true)
    );
    // 消息 1 和 2 在同一段里；3、4、5 彼此都相隔一小时以上
    assert_eq!(f.private_segments.len(), 4);
    assert_eq!(f.private_segments[0].message_count, 2);
    // 从第二天到第四天（含）：消息 3（Bob 发的）和 4（我发的），各成一段
    let d = hub.footprint(1_700_086_400, 1_700_259_200).unwrap();
    assert_eq!(
        (
            d.private_sessions[0].incoming_count,
            d.private_sessions[0].outgoing_count,
            d.private_segments.len()
        ),
        (1, 1, 2)
    );
    // 没有消息的时间范围里没有私聊
    assert_eq!(
        hub.footprint(1_800_000_000, 0)
            .unwrap()
            .summary
            .private_inbound_people,
        0
    );
}

/// 与微信存联系人的 `extra_buffer` 一样的 protobuf 字节（按长度分隔的字符串字段）。
fn extra(fields: &[(u8, &str)]) -> &'static [u8] {
    let mut out = Vec::new();
    for (n, text) in fields {
        let tag = u32::from(*n) << 3 | 2;
        if tag >= 0x80 {
            out.extend([(tag & 0x7f) as u8 | 0x80, (tag >> 7) as u8]);
        } else {
            out.push(tag as u8);
        }
        out.push(text.len() as u8);
        out.extend(text.as_bytes());
    }
    Box::leak(out.into_boxed_slice())
}

#[test]
fn contacts_carry_labels_signature_and_region_and_sort_by_pinyin() {
    use weflow_native::fixture::{ContactSpec, SessionSpec, T0};
    let (_root, hub, _f) = common::custom_hub("n-contact-extra", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_dummy",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db_with_labels(
            &[
                ContactSpec {
                    extra: extra(&[
                        (4, "hello sign"),
                        (5, "CN"),
                        (6, "Guangdong"),
                        (7, "Shenzhen"),
                        (30, "1,3"),
                    ]),
                    ..ContactSpec::new("wxid_zhang", 1, "张三")
                },
                ContactSpec {
                    extra: extra(&[(5, "US"), (6, "California")]),
                    ..ContactSpec::new("wxid_alice", 1, "Alice")
                },
                ContactSpec {
                    description: "my desc",
                    ..ContactSpec::new("wxid_li", 1, "李四")
                },
                ContactSpec::new("wxid_plain", 1, "Zed"),
            ],
            &[],
            &[(1, "Family"), (3, "Gym")],
        );
    });
    let list = json!(hub.chat_contacts_parsed().unwrap());
    let list = list.as_array().unwrap();
    let names: Vec<&str> = list
        .iter()
        .map(|c| c["displayName"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["李四", "张三", "Alice", "Zed"],
        "no recent chat: pinyin order, Han before Latin"
    );
    let by = |u: &str| list.iter().find(|c| c["username"] == u).unwrap();
    let zhang = by("wxid_zhang");
    assert_eq!(zhang["labels"], json!(["Family", "Gym"]));
    assert_eq!(zhang["detailDescription"], "hello sign");
    assert_eq!(
        zhang["region"], "广东 深圳",
        "the domestic country is hidden and the names are Chinese"
    );
    assert_eq!(by("wxid_alice")["region"], "美国 California");
    assert_eq!(by("wxid_li")["detailDescription"], "my desc");
    let plain = by("wxid_plain");
    assert!(
        plain.get("labels").is_none()
            && plain.get("region").is_none()
            && plain.get("detailDescription").is_none()
    );
}

#[test]
fn clearing_account_data_removes_only_that_account() {
    let (root, hub) = common::mock_hub("n-clear");
    let base = hub.image_cache_root().parent().unwrap().to_path_buf();
    let put = |p: std::path::PathBuf| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"x").unwrap();
        p
    };
    let mine = [
        put(base.join("Images/wxid_me_ab12/a.jpg")),
        put(base.join("Voices/wxid_me_ab12/v.wav")),
        put(base.join("wxid_me-moments.json")),
    ];
    let other = put(base.join("Emojis/wxid_other/e.gif"));
    let exports = root.join("exports");
    let mine_export = put(exports.join("wxid_me_chat.json"));
    let other_export = put(exports.join("someone_else.json"));
    // 以本账号的 ID 开头、但更长的 ID 是另一个账号（#907）
    let longer_id_export = put(exports.join("wxid_me2.json"));

    // `cache clear-account` 询问之前列出的，就是要删除的
    let shown = hub
        .account_data_paths(std::slice::from_ref(&exports))
        .unwrap();
    let r = hub
        .clear_current_account_data(std::slice::from_ref(&exports))
        .unwrap();
    let shown: Vec<String> = shown
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    assert_eq!(r.removed_paths, shown, "{r:?}");
    assert!(mine.iter().all(|p| !p.exists()), "{r:?}");
    assert!(!mine_export.exists());
    assert!(
        other.exists() && other_export.exists() && longer_id_export.exists(),
        "other accounts and unrelated exports stay"
    );
}

/// 缓存的语音以会话命名：名字以账号的 ID 开头的是别的账号与它聊天的，清除账号时留下（#1652）。
#[test]
fn clearing_account_data_keeps_the_voices_of_other_accounts_chats_with_it() {
    let (_root, hub) = common::mock_hub("n-clear-voices");
    let voices = hub.voice_cache_dir();
    let put = |path: std::path::PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        path
    };
    let mine = put(voices.join("wxid_me/v.wav"));
    let theirs = [
        "wxid_me_1700000000_7.wav",
        "wxid_me_7.wav",
        "WXID_ME_1700000000_8.wav",
        "wxid_bob_1700000000_7.wav",
    ]
    .map(|name| put(voices.join(name)));
    let shown = hub.account_data_paths(&[]).unwrap();
    for path in &theirs {
        assert!(!shown.contains(path), "{} in {shown:?}", path.display());
    }
    let cleared = hub.clear_current_account_data(&[]).unwrap();
    assert!(!mine.exists(), "{cleared:?}");
    for path in &theirs {
        assert!(path.exists(), "{} is gone", path.display());
    }
}

/// 解密的图片放在以会话命名的文件夹里：以账号的 ID 命名的可能是别的账号与它聊天的，清除账号时留下；
/// 会话的 ID 不会带目录后缀，以账号目录名命名的照样删除（#1657）。
#[test]
fn clearing_account_data_keeps_the_images_of_other_accounts_chats_with_it() {
    let (_root, hub) = common::mock_hub("n-clear-images");
    let images = hub.image_cache_root();
    let put = |path: std::path::PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        path
    };
    let mine = put(images.join("wxid_me_ab12/2026-01/a.jpg"));
    let theirs = [
        "wxid_me/2026-01/a.jpg",
        "wxid_bob/2026-01/a.jpg",
        "0123456789abcdef0123456789abcdef.jpg",
    ]
    .map(|name| put(images.join(name)));
    let shown = hub.account_data_paths(&[]).unwrap();
    for path in &theirs {
        assert!(
            !shown.iter().any(|shown| path.starts_with(shown)),
            "{} in {shown:?}",
            path.display()
        );
    }
    let cleared = hub.clear_current_account_data(&[]).unwrap();
    assert!(!mine.exists(), "{cleared:?}");
    for path in &theirs {
        assert!(path.exists(), "{} is gone", path.display());
    }
}

#[test]
fn clearing_account_data_takes_its_insights_and_hints_wherever_the_cache_is() {
    let root = common::temp_dir("n-clear-cache-path");
    let cache = root.join("elsewhere");
    let (_root, hub) = common::mock_hub_with("n-clear-moved", |p| {
        p.cache_path = Some(cache.to_string_lossy().into_owned());
    });
    let home = hub.context().home_dir.clone();
    let put = |p: std::path::PathBuf, text: String| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    };
    // 存全部账号见解记录的文件，以及两个缓存目录中各一份群里「我的消息数」的文件
    let record = |id: &str, scope: &str| weflow_core::insight::InsightRecord {
        id: id.into(),
        account_scope: scope.into(),
        ..Default::default()
    };
    let records = json!({ "version": 1, "records": [record("a", "wxid:wxid_me"), record("b", "wxid:wxid_other")] });
    let legacy_records = put(
        home.join("weflow-insight-records.json"),
        records.to_string(),
    );
    let hint = "group_my_message_counts_wxid_me.json";
    let old_hint = put(hub.context().cache_dir().join(hint), "{}".into());
    let new_hint = put(cache.join(hint), "{}".into());

    let shown = hub.account_data_paths(&[]).unwrap();
    let mine = home.join("insights/wxid_me.json");
    for path in [&mine, &old_hint, &new_hint] {
        assert!(shown.contains(path), "{} in {shown:?}", path.display());
    }
    assert!(!legacy_records.exists(), "split into the accounts' files");
    hub.clear_current_account_data(&[]).unwrap();
    assert!(!mine.exists() && !old_hint.exists() && !new_hint.exists());
    let others = home.join("insights/wxid_other.json");
    assert!(
        std::fs::read_to_string(&others)
            .unwrap()
            .contains("wxid:wxid_other"),
        "another account's records stay"
    );
}

#[test]
fn cache_parts_clear_on_their_own_and_all_together() {
    use weflow_core::contract::CachePart;
    let (_root, hub) = common::mock_hub("n-cache-parts");
    let base = hub.image_cache_root().parent().unwrap().to_path_buf();
    let put = |p: std::path::PathBuf| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"jpg").unwrap();
        p
    };
    let image = put(base.join("Images/wxid_bob/2023-11/x.jpg"));
    let rest = [
        put(base.join("Voices/v.wav")),
        put(base.join("Emojis/e.gif")),
        put(base.join("sns_cache/m.jpg")),
        put(base.join("analytics_cache.json")),
        put(base.join("api-media/s/x.jpg")),
        put(base.join("push-avatar-files/a.png")),
        put(hub.serve_files_dir().join("0123/voice.wav")),
        put(hub.cache_part_paths(CachePart::Keys)[0].clone()),
    ];
    // 旧版本的运行时目录和 ffmpeg 构建；用户自己放在 `ffmpeg/` 里的文件保留
    let home = hub.context().home_dir.clone();
    let older = put(home.join("runtime/2.0.0/t/manifest.json"));
    let ffmpeg = put(home.join("ffmpeg/b6.1.1/ffmpeg"));
    let own = put(home.join("ffmpeg/notes.txt"));

    let list = json!(hub.cache_list());
    let entry = |name: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|e| e["part"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(list.as_array().unwrap().len(), CachePart::ALL.len());
    assert_eq!(
        (
            entry("images")["bytes"].clone(),
            entry("images")["files"].clone()
        ),
        (json!(3), json!(1))
    );
    assert_eq!(entry("api")["files"], 3);
    assert_eq!(
        entry("runtime")["paths"],
        json!([
            home.join("runtime").join("2.0.0"),
            home.join("ffmpeg").join("b6.1.1")
        ])
    );

    let r = hub.cache_clear(&[CachePart::Images]);
    assert_eq!(r.freed_bytes, 3, "{r:?}");
    assert!(!image.exists());
    assert!(rest.iter().all(|p| p.exists()) && older.exists() && ffmpeg.exists());

    let r = hub.cache_clear(&CachePart::ALL);
    assert!(r.warnings.is_empty(), "{r:?}");
    assert_eq!(r.freed_bytes, 3 * (rest.len() as u64 + 2), "{r:?}");
    assert!(rest.iter().all(|p| !p.exists()), "{r:?}");
    assert!(!older.exists() && !ffmpeg.exists());
    assert!(own.exists());

    // 没有可清理的东西之后，每一部分都不占空间
    let list = json!(hub.cache_list());
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["bytes"] == json!(0) && e["files"] == json!(0)));
}

/// `cache clear --web` 与 `web prune` 一样，保留正在运行的 `weflow serve` 占用的网页版本和对它的选定（#1139）；
/// `cache list` 统计这部分占用的空间时不算它。
#[test]
fn cache_clear_leaves_the_webui_version_a_server_shows() {
    use weflow_core::contract::CachePart;
    let (_root, hub) = common::mock_hub("n-cache-web");
    let store = hub.web_store();
    for version in ["0.5.0", "0.6.0"] {
        let dir = store.dir(version);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), b"<!doctype html>").unwrap();
    }
    store.choose("0.6.0").unwrap();
    let hold = store.hold("0.6.0").unwrap();

    let list = json!(hub.cache_list());
    let web = list
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["part"] == "web")
        .unwrap();
    assert_eq!(web["paths"], json!([store.dir("0.5.0")]), "{web}");
    assert_eq!((&web["bytes"], &web["files"]), (&json!(15), &json!(1)));

    let r = hub.cache_clear(&[CachePart::Web]);
    assert_eq!(
        r.removed_paths,
        [store.dir("0.5.0").to_string_lossy().into_owned()]
    );
    assert_eq!(r.freed_bytes, 15, "{r:?}");
    assert_eq!(
        r.warnings,
        ["WebUI 0.6.0 is shown by a running `weflow serve`; it was kept"]
    );
    assert!(store.dir("0.6.0").join("index.html").is_file());
    assert_eq!(store.chosen().as_deref(), Some("0.6.0"));

    // 服务停止后，这个版本连同对它的选定一起删除
    drop(hold);
    let r = hub.cache_clear(&CachePart::ALL);
    assert!(r.warnings.is_empty(), "{r:?}");
    assert!(!store.dir("0.6.0").exists() && store.chosen().is_none());
}
