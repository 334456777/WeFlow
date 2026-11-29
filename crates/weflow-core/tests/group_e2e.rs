//! 合成账号上群聊的读取：群成员面板、群列表，以及一位成员的统计和导出。
mod common;

#[test]
fn members_panel_is_sorted_and_enriched() {
    let (_root, hub) = common::mock_hub("group-panel");
    let (entries, _) = hub.group_members_panel("room1@chatroom", true).unwrap();
    let entries = serde_json::to_value(entries).unwrap();
    let names: Vec<&str> = entries
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["username"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["wxid_bob", "wxid_me", "wxid_quiet"],
        "the owner (bob), then the others by their messages and names"
    );
    // 账号自己在微信联系人中的那一行与好友的一样，但账号不是自己的好友（#1079）
    assert_eq!(entries[1]["isFriend"], false, "{}", entries[1]);
    assert_eq!(entries[0]["messageCount"], 1);
    assert_eq!(entries[0]["isFriend"], true);
    assert_eq!(entries[0]["isOwner"], true);
    assert_eq!(entries[0]["groupNickname"], "Bob in room");
    assert_eq!(entries[0]["nickname"], "Bob");
    assert_eq!(entries[0]["displayName"], "Bobby");
    assert_eq!(entries[0]["alias"], "bobby_id");
    assert_eq!(entries[0]["remark"], "Bobby");
    assert_eq!(
        entries[2]["isFriend"], false,
        "quiet is in the group but not a friend"
    );
    assert_eq!(entries[2]["messageCount"], 1);
    let (without_counts, _) = hub.group_members_panel("room1@chatroom", false).unwrap();
    assert_eq!(without_counts[0].message_count, 0);
    // 成员面板把我自己的消息数存了下来，`group_hint` 读到的就是它
    assert_eq!(hub.group_hint("room1@chatroom").unwrap().count, Some(1));
}

#[test]
fn group_chats_and_full_members() {
    let (_root, hub) = common::mock_hub("group-list");
    let groups = hub.group_chats().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].username, "room1@chatroom");
    assert_eq!(groups[0].display_name, "Project Room");
    assert_eq!(groups[0].member_count, 3);
    let members = hub.group_members_full("room1@chatroom").unwrap();
    assert_eq!(members.len(), 3);
    let member = |u: &str| members.iter().find(|m| m["username"] == u).unwrap();
    // 名字取自联系人表中成员的那一行，群昵称取自群的 `ext_buffer`
    assert_eq!(
        *member("wxid_bob"),
        serde_json::json!({ "username": "wxid_bob", "displayName": "Bobby", "nickname": "Bob", "alias": "bobby_id",
            "remark": "Bobby", "groupNickname": "Bob in room", "avatarUrl": "https://example.com/bob.png",
            "isOwner": true })
    );
    assert_eq!(
        *member("wxid_quiet"),
        serde_json::json!({ "username": "wxid_quiet", "displayName": "Quiet", "nickname": "Quiet", "alias": "",
            "remark": "", "groupNickname": "", "isOwner": false })
    );
    assert_eq!(members.iter().filter(|m| m["isOwner"] == true).count(), 1);
}

/// 群主是群的 `owner` 指的那个成员；`owner` 为空，或者指的人已经不在群里时，没有成员是群主。
#[test]
fn the_owner_is_the_member_the_room_names() {
    use weflow_native::fixture::{ContactSpec, RoomSpec, SessionSpec, T0};
    let (_root, hub, _f) = common::custom_hub("group-owner", |f| {
        let members: &[(&str, &str)] = &[("wxid_me", ""), ("wxid_bob", "")];
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new("none@chatroom", 2, "No owner"),
                ContactSpec::new("gone@chatroom", 2, "Owner left"),
            ],
            &[
                RoomSpec {
                    username: "none@chatroom",
                    owner: "",
                    members,
                },
                RoomSpec {
                    username: "gone@chatroom",
                    owner: "wxid_gone",
                    members,
                },
            ],
        );
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[session("none@chatroom"), session("gone@chatroom")]);
    });
    for room in ["none@chatroom", "gone@chatroom"] {
        let members = hub.group_members_full(room).unwrap();
        assert_eq!(members.len(), 2, "{room}");
        assert!(
            members.iter().all(|m| m["isOwner"] == false),
            "{room}: {members:?}"
        );
        let (panel, _) = hub.group_members_panel(room, false).unwrap();
        assert_eq!(panel.len(), 2, "{room}");
        assert!(panel.iter().all(|m| !m.is_owner), "{room}");
    }
}

#[test]
fn member_analytics_and_exports() {
    let (root, hub) = common::mock_hub("group-export");
    let a = serde_json::to_value(
        hub.group_member_analytics("room1@chatroom", "wxid_bob", 0, 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        a["statistics"]["totalMessages"], 1,
        "only Bob's message in the room counts"
    );
    assert_eq!(a["statistics"]["textMessages"], 1);
    assert_eq!(a["statistics"]["firstMessageTime"], 1_700_000_010_i64);
    assert_eq!(a["statistics"]["activeDays"], 1);
    assert_eq!(a["timeDistribution"].as_object().unwrap().len(), 24);
    assert_eq!(
        a["commonPhrases"][0]["phrase"], "welcome",
        "the sender prefix and the line break are stripped"
    );
    let me = serde_json::to_value(
        hub.group_member_analytics("room1@chatroom", "wxid_me", 0, 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        me["statistics"]["totalMessages"], 1,
        "my own messages are matched through is_send"
    );
    assert_eq!(me["commonPhrases"][0]["phrase"], "thanks");

    let csv = root.join("members.csv");
    let res = hub.group_export_members("room1@chatroom", &csv).unwrap();
    assert_eq!(res.count, 3);
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.starts_with("\u{feff}会话信息\n"), "{text}");
    assert!(
        text.contains("Bob,Bobby,Bob in room,wxid_bob,bobby_id"),
        "{text}"
    );
    assert!(
        text.contains("微信昵称,微信备注,群昵称,wxid,微信号"),
        "{text}"
    );

    let xlsx = root.join("members.xlsx");
    hub.group_export_members("room1@chatroom", &xlsx).unwrap();
    assert!(std::fs::metadata(&xlsx).unwrap().len() > 1000);

    let msgs = root.join("bob.csv");
    let res = hub
        .group_export_member_messages("room1@chatroom", "wxid_bob", &msgs, 0, 0)
        .unwrap();
    assert_eq!(res.count, 1);
    let csv_text = std::fs::read_to_string(&msgs).unwrap();
    assert!(csv_text.starts_with("\u{feff}会话信息\n"), "{csv_text}");
    assert!(
        csv_text.contains("序号,时间,发送者wxid,消息类型,内容"),
        "{csv_text}"
    );
    assert!(
        csv_text.contains("wxid_bob") && csv_text.contains("文本") && csv_text.contains("welcome"),
        "{csv_text}"
    );
    let page = serde_json::to_value(
        hub.group_member_messages("room1@chatroom", "wxid_bob", 0, 0, 20, 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(page["hasMore"], false);
    assert_eq!(page["messages"].as_array().unwrap().len(), 1);
    assert_eq!(page["messages"][0]["parsedContent"], "welcome");
    assert_eq!(page["messages"][0]["senderUsername"], "wxid_bob");
}

/// 群的导出只写 `.csv` 或 `.xlsx`（扩展名不分大小写），其他文件名在读取任何数据之前就被拒绝（#1136）。
#[test]
fn group_exports_take_a_csv_or_xlsx_name_only() {
    let (root, hub) = common::mock_hub("group-export-names");
    for name in ["members.txt", "members.json", "members", "members.csv.bak"] {
        let out = root.join(name);
        let err = hub
            .group_export_members("room1@chatroom", &out)
            .unwrap_err();
        assert_eq!(
            (err.code.as_str(), err.exit_code),
            ("invalid_arguments", 2),
            "{name}: {}",
            err.message
        );
        assert!(
            err.message.contains("is neither a .csv nor an .xlsx file"),
            "{name}: {}",
            err.message
        );
        let err = hub
            .group_export_member_messages("room1@chatroom", "wxid_bob", &out, 0, 0)
            .unwrap_err();
        assert_eq!(err.code, "invalid_arguments", "{name}: {}", err.message);
        assert!(!out.exists(), "{name}");
    }
    for name in ["members.CSV", "members.XLSX"] {
        let out = root.join(name);
        assert_eq!(
            hub.group_export_members("room1@chatroom", &out)
                .unwrap()
                .count,
            3
        );
        assert!(out.is_file(), "{name}");
    }
    // 大写的扩展名选出的格式与小写的相同
    let csv = std::fs::read(root.join("members.CSV")).unwrap();
    assert_eq!(
        csv[..3],
        [0xEF, 0xBB, 0xBF],
        "a CSV after its byte order mark"
    );
    let xlsx = std::fs::read(root.join("members.XLSX")).unwrap();
    assert_eq!(xlsx[..4], *b"PK\x03\x04", "a workbook is a zip");
}

/// 成员的消息写成 `.xlsx` 时，超出工作簿单元格容量的消息（如转发的聊天记录的 XML）截到 32 000 个字符，
/// 而不让整个导出失败（#1136）。
#[test]
fn a_member_message_longer_than_a_cell_is_cut_in_the_workbook() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, RoomSpec, SessionSpec, T0};
    let long = format!("wxid_bob:\n{}", "x".repeat(40_000));
    let (root, hub, _) = common::custom_hub("group-export-long", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new("room1@chatroom", 2, "Project Room"),
            ],
            &[RoomSpec {
                username: "room1@chatroom",
                owner: "wxid_bob",
                members: &[("wxid_me", ""), ("wxid_bob", "")],
            }],
        );
        f.session_db(&[SessionSpec {
            username: "room1@chatroom",
            summary: "forwarded",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "room1@chatroom",
                vec![MsgSpec::text(1, "wxid_bob", T0, &long)],
            )],
        );
    });
    let out = root.join("bob.xlsx");
    let res = hub
        .group_export_member_messages("room1@chatroom", "wxid_bob", &out, 0, 0)
        .unwrap();
    assert_eq!(res.count, 1);
    let mut book = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut strings = String::new();
    std::io::Read::read_to_string(
        &mut book.by_name("xl/sharedStrings.xml").unwrap(),
        &mut strings,
    )
    .unwrap();
    let longest = strings.split(|c| c != 'x').map(str::len).max().unwrap_or(0);
    assert_eq!(longest, 32_000, "the message is cut to 32 000 characters");
}

/// 回复的常用语和表情取自它说的话（标题），不取自它的 XML：XML 里的 `<![CDATA[…]]>` 不是表情（#1092）。
#[test]
fn a_replys_phrase_and_emojis_come_from_its_text_not_its_xml() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, RoomSpec, SessionSpec, T0};
    const REPLY: i64 = 244_813_135_921;
    let reply = concat!(
        "wxid_bob:\n<?xml version=\"1.0\"?><msg><appmsg appid=\"\" sdkver=\"0\">",
        "<title>好的[微笑]</title><des /><type>57</type>",
        "<appattach><cdnthumbaeskey><![CDATA[]]></cdnthumbaeskey></appattach>",
        "<refermsg><type>1</type><svrid>1001</svrid><fromusr>room1@chatroom</fromusr>",
        "<chatusr>wxid_me</chatusr><displayname>Me</displayname><content>明天见</content>",
        "<msgsource>&lt;msgsource&gt;&lt;silence&gt;&lt;![CDATA[0]]&gt;&lt;/silence&gt;&lt;/msgsource&gt;</msgsource>",
        "</refermsg></appmsg><fromusername>wxid_bob</fromusername>",
        "<appinfo><version>1</version><appname><![CDATA[null]]></appname></appinfo></msg>",
    );
    let (_root, hub, _f) = common::custom_hub("group-reply-emoji", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new("room1@chatroom", 2, "Room"),
            ],
            &[RoomSpec {
                username: "room1@chatroom",
                owner: "wxid_bob",
                members: &[("wxid_me", ""), ("wxid_bob", "")],
            }],
        );
        f.session_db(&[SessionSpec {
            username: "room1@chatroom",
            summary: "",
            last_timestamp: T0 + 20,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "room1@chatroom",
                vec![
                    MsgSpec::text(1, "wxid_me", T0, "明天见"),
                    MsgSpec::text(2, "wxid_bob", T0 + 10, reply).of_type(REPLY),
                    // 方括号里有空格或标记时不是表情
                    MsgSpec::text(
                        3,
                        "wxid_bob",
                        T0 + 20,
                        "wxid_bob:\n[微笑][微笑] [这个 链接] [<b>]",
                    ),
                ],
            )],
        );
    });
    let bob = serde_json::to_value(
        hub.group_member_analytics("room1@chatroom", "wxid_bob", 0, 0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bob["statistics"]["textMessages"], 2, "{bob}");
    assert_eq!(
        bob["commonEmojis"],
        serde_json::json!([{ "emoji": "[微笑]", "count": 3 }]),
        "the reply's emoji counts, the CDATA of its XML does not"
    );
    let phrases: Vec<&str> = bob["commonPhrases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["phrase"].as_str().unwrap())
        .collect();
    assert!(phrases.contains(&"好的[微笑]"), "{phrases:?}");
    assert!(!phrases.iter().any(|p| p.contains('<')), "{phrases:?}");
}

/// 一页成员消息有 1 到 100 条：其他的 `limit` 都是用法错误（#1067）。
#[test]
fn a_member_messages_limit_outside_1_to_100_is_a_usage_error() {
    let (_root, hub) = common::mock_hub("group-limit");
    let page =
        |limit: usize| hub.group_member_messages("room1@chatroom", "wxid_bob", 0, 0, limit, 0);
    for limit in [0, 101, 1000, usize::MAX] {
        let err = page(limit).unwrap_err();
        assert_eq!(
            (err.code.as_str(), err.exit_code),
            ("invalid_arguments", 2),
            "limit {limit}"
        );
        assert_eq!(err.message, format!("invalid limit {limit}; use 1-100"));
    }
    // 范围的两端和中间的值都回答 Bob 发过的那一条消息
    for limit in [1, 2, 50, 100] {
        let page = page(limit).unwrap();
        assert_eq!(page.messages.len(), 1, "limit {limit}");
        assert!(!page.has_more, "limit {limit}");
    }
    // 经命令和命令 API 共用的类型化读取也一样
    let read = |limit: usize| {
        weflow_core::reads::Read::GroupMemberMessages {
            chatroom_id: "room1@chatroom".into(),
            username: "wxid_bob".into(),
            limit,
            cursor: 0,
            start: None,
            end: None,
        }
        .run(&hub)
    };
    assert_eq!(read(0).unwrap_err().code, "invalid_arguments");
    assert_eq!(read(101).unwrap_err().code, "invalid_arguments");
    assert_eq!(read(100).unwrap()["messages"].as_array().unwrap().len(), 1);
}

/// 群昵称以成员的 `encrypt_username` 为键记在群里时（成员不是好友时会这样），成员面板、成员列表和导出的成员表
/// 都按它找到这个成员的群昵称。
#[test]
fn a_group_nickname_kept_under_the_encrypted_username_is_found() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, RoomSpec, SessionSpec, T0};
    const ROOM: &str = "team@chatroom";
    let (root, hub, _) = common::custom_hub("group-encrypted-nickname", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec {
                    encrypt_username: "v3_0a1b2c@stranger",
                    ..ContactSpec::new("wxid_newcomer", 0, "Newcomer")
                },
                ContactSpec::new(ROOM, 2, "Team"),
            ],
            &[RoomSpec {
                username: ROOM,
                owner: "wxid_bob",
                members: &[
                    ("wxid_me", ""),
                    ("wxid_bob", "Bob in team"),
                    ("v3_0a1b2c@stranger", "New in team"),
                ],
            }],
        );
        f.session_db(&[SessionSpec {
            username: ROOM,
            summary: "hi",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                ROOM,
                vec![MsgSpec::text(1, "wxid_newcomer", T0, "wxid_newcomer:\nhi")],
            )],
        );
    });
    let (panel, _) = hub.group_members_panel(ROOM, false).unwrap();
    let newcomer = panel
        .iter()
        .find(|m| m.username == "wxid_newcomer")
        .unwrap();
    assert_eq!(newcomer.group_nickname, "New in team");
    assert_eq!(
        panel
            .iter()
            .find(|m| m.username == "wxid_bob")
            .unwrap()
            .group_nickname,
        "Bob in team"
    );
    let full = hub.group_members_full(ROOM).unwrap();
    let row = full
        .iter()
        .find(|m| m["username"] == "wxid_newcomer")
        .unwrap();
    assert_eq!(row["groupNickname"], "New in team", "{row}");
    let csv = root.join("team.csv");
    hub.group_export_members(ROOM, &csv).unwrap();
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.contains("New in team,wxid_newcomer"), "{text}");
}

/// 成员消息的导出按消息的种类写「消息类型」：常见的几种各有名字，app 消息取它的子类型的标签，
/// 不认识的写类型号；成员的统计分别数出图片、语音、视频和表情。时间范围也可以用毫秒给出。
#[test]
fn a_members_messages_are_named_and_counted_by_their_kind() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, RoomSpec, SessionSpec, T0};
    const ROOM: &str = "kinds@chatroom";
    let said = |id: i64, local_type: i64, xml: &str| {
        MsgSpec::text(id, "wxid_bob", T0 + id, &format!("wxid_bob:\n{xml}")).of_type(local_type)
    };
    let (root, hub, _) = common::custom_hub("group-member-kinds", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new(ROOM, 2, "Kinds"),
            ],
            &[RoomSpec {
                username: ROOM,
                owner: "wxid_bob",
                members: &[("wxid_me", ""), ("wxid_bob", "")],
            }],
        );
        f.session_db(&[SessionSpec {
            username: ROOM,
            summary: "",
            last_timestamp: T0 + 20,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                ROOM,
                vec![
                    said(1, 1, "hello"),
                    said(
                        2,
                        3,
                        r#"<msg><img md5="00112233445566778899aabbccddeeff"/></msg>"#,
                    ),
                    said(3, 34, r#"<msg><voicemsg length="1000"/></msg>"#),
                    said(4, 42, r#"<msg username="wxid_carol" nickname="Carol"/>"#),
                    said(
                        5,
                        43,
                        r#"<msg><videomsg md5="ffeeddccbbaa99887766554433221100"/></msg>"#,
                    ),
                    said(
                        6,
                        47,
                        r#"<msg><emoji md5="0f1e2d3c4b5a69788796a5b4c3d2e1f0"/></msg>"#,
                    ),
                    said(
                        7,
                        48,
                        r#"<msg><location x="31.2" y="121.5" label="Bund"/></msg>"#,
                    ),
                    said(8, 50, "<voipmsg/>"),
                    said(
                        9,
                        (5 << 32) | 49,
                        "<msg><appmsg><title>news</title><type>5</type></appmsg></msg>",
                    ),
                    said(
                        10,
                        49,
                        "<msg><appmsg><title>other</title><type>999</type></appmsg></msg>",
                    ),
                    said(11, 9999, "something new"),
                ],
            )],
        );
    });
    let csv = root.join("bob.csv");
    let res = hub
        .group_export_member_messages(ROOM, "wxid_bob", &csv, 0, 0)
        .unwrap();
    assert_eq!(res.count, 11);
    let text = std::fs::read_to_string(&csv).unwrap();
    // 消息的各行以序号开头，在会话信息之后
    let kinds: Vec<&str> = text
        .lines()
        .filter(|l| {
            l.split(',')
                .next()
                .is_some_and(|n| n.parse::<u32>().is_ok())
        })
        .map(|l| l.split(',').nth(3).unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "文本",
            "图片",
            "语音",
            "名片",
            "视频",
            "表情",
            "位置",
            "通话",
            "链接",
            "链接/文件",
            "类型 9999"
        ]
    );

    let stats = |start: i64, end: i64| {
        hub.group_member_analytics(ROOM, "wxid_bob", start, end)
            .unwrap()
            .statistics
    };
    let all = stats(0, 0);
    assert_eq!(
        (
            all.total_messages,
            all.text_messages,
            all.image_messages,
            all.voice_messages,
            all.video_messages,
            all.emoji_messages,
            all.other_messages
        ),
        (11, 1, 1, 1, 1, 1, 6)
    );
    let seconds = stats(T0 + 2, T0 + 6);
    let millis = stats((T0 + 2) * 1000, (T0 + 6) * 1000);
    assert_eq!(seconds.total_messages, 5, "{seconds:?}");
    assert_eq!(millis.total_messages, seconds.total_messages);
}
