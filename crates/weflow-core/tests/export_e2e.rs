//! 合成账号上的消息导出：各种格式怎样写发送者、引用、群昵称和 app 消息的种类，消息按什么顺序写出，
//! 以及时间范围内没有消息、格式不支持时怎样报错。
mod common;

use serde_json::Value;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::MessageExportRequest;
use weflow_native::fixture::{ContactSpec, MsgSpec, RoomSpec, SessionSpec, T0};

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

fn session(username: &'static str) -> SessionSpec<'static> {
    SessionSpec {
        username,
        summary: "",
        last_timestamp: T0,
        unread: 0,
        last_msg_type: 1,
        ..Default::default()
    }
}

#[test]
fn chatlab_content_keeps_quotes_markup_and_big_server_ids() {
    let (root, hub, _f) = common::custom_hub("chatlab", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec {
                    remark: "Bobby",
                    ..ContactSpec::new("wxid_bob", 1, "Bob")
                },
            ],
            &[],
        );
        let mut picture = MsgSpec::text(
            3,
            "wxid_bob",
            T0 + 120,
            "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
        )
        .of_type(3);
        picture.server_id = 9_007_199_254_740_993; // 2^53 + 1：双精度浮点数表示不了
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_me", T0, "hello, \"world\""),
                    MsgSpec::text(2, "wxid_bob", T0 + 60, "hi <there>"),
                    picture,
                    // 每种媒体都存成 `<msg>...` 的 XML，必须保留各自的 ChatLab 类型
                    MsgSpec::text(4, "wxid_bob", T0 + 180, "<msg><voicemsg length=\"1000\"/></msg>").of_type(34),
                    MsgSpec::text(5, "wxid_bob", T0 + 240, "<msg><videomsg md5=\"aabbccddeeff00112233445566778899\"/></msg>").of_type(43),
                    MsgSpec::text(6, "wxid_bob", T0 + 300, "<msg><emoji md5=\"aabbccddeeff00112233445566778899\"/></msg>").of_type(47),
                    MsgSpec::text(7, "wxid_bob", T0 + 360, "<msg><appmsg><title>t</title><type>5</type><url>http://x</url></appmsg></msg>").of_type(49),
                    MsgSpec::text(8, "wxid_bob", T0 + 420, "<msg><appmsg><title>f</title><type>6</type></appmsg></msg>").of_type(49),
                ],
            )],
        );
    });
    let out = root.join("chat.json");
    hub.export_messages(&request("wxid_bob", "chatlab"), &out)
        .unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let msgs = v["messages"].as_array().unwrap();
    // 按时间先后：hello（我）、hi（Bob）、图片（Bob）
    assert_eq!(msgs[0]["content"], "hello, \"world\"");
    assert_eq!(msgs[0]["sender"], "wxid_me");
    assert_eq!(msgs[1]["content"], "hi <there>");
    assert_eq!(msgs[1]["accountName"], "Bobby");
    let types: Vec<i64> = msgs.iter().map(|m| m["type"].as_i64().unwrap()).collect();
    // 文字、文字、图片、语音、视频、表情、链接、文件
    assert_eq!(
        types,
        [0, 0, 1, 2, 3, 5, 7, 4],
        "media messages are not links"
    );
    // 16 位以上的服务器 ID 写成字符串，一位不差
    assert_eq!(msgs[2]["platformMessageId"], "9007199254740993");
    assert_eq!(v["meta"]["name"], "Bobby");
}

#[test]
fn group_export_uses_group_nicknames_members_and_system_messages() {
    let (root, hub, _f) = common::custom_hub("group", |f| {
        f.session_db(&[session("room1@chatroom")]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec {
                    remark: "Bobby",
                    ..ContactSpec::new("wxid_bob", 1, "Bob")
                },
                ContactSpec::new("wxid_quiet", 3, "Quiet"),
                ContactSpec::new("room1@chatroom", 2, "Room"),
            ],
            &[RoomSpec {
                username: "room1@chatroom",
                owner: "wxid_bob",
                members: &[
                    ("wxid_me", ""),
                    ("wxid_bob", "Bob in room"),
                    ("wxid_quiet", ""),
                ],
            }],
        );
        f.message_shard(
            0,
            &[(
                "room1@chatroom",
                vec![
                    MsgSpec::text(
                        1,
                        "room1@chatroom",
                        T0,
                        "<sysmsg type=\"x\"><plain>Bob joined</plain></sysmsg>",
                    )
                    .of_type(10000),
                    MsgSpec::text(2, "wxid_bob", T0 + 60, "wxid_bob:\nhello all"),
                    MsgSpec::text(3, "wxid_me", T0 + 120, "welcome"),
                ],
            )],
        );
    });
    let out = root.join("group.json");
    let mut req = request("room1@chatroom", "arkme-json");
    req.display_pref = DisplayPref::GroupNickname;
    hub.export_messages(&req, &out).unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(v["session"]["type"], "群聊");
    let members = v["groupMembers"].as_array().unwrap();
    assert!(members
        .iter()
        .any(|m| m["wxid"] == "wxid_bob" && m["groupNickname"] == "Bob in room"));
    assert!(members.iter().any(|m| m["wxid"] == "wxid_quiet"));
    // 昵称和备注取自联系人表中成员的那一行
    let bob = members.iter().find(|m| m["wxid"] == "wxid_bob").unwrap();
    assert_eq!(
        (bob["nickname"].as_str(), bob["remark"].as_str()),
        (Some("Bob"), Some("Bobby"))
    );
    // 与群成员面板相同：Bob 是好友；Quiet 不是（`local_type` 为 3），账号自己也不是（#1343）
    let is_friend = |wxid: &str| {
        members
            .iter()
            .find(|m| m["wxid"] == wxid)
            .map(|m| m["isFriend"].clone())
    };
    assert_eq!(is_friend("wxid_bob"), Some(Value::Bool(true)));
    assert_eq!(is_friend("wxid_quiet"), Some(Value::Bool(false)));
    assert_eq!(is_friend("wxid_me"), Some(Value::Bool(false)));
    let (panel, _) = hub.group_members_panel("room1@chatroom", false).unwrap();
    assert!(!panel.is_empty());
    for m in &panel {
        assert_eq!(
            is_friend(&m.username),
            Some(Value::Bool(m.is_friend)),
            "{}",
            m.username
        );
    }
    let msgs = v["messages"].as_array().unwrap();
    let system = msgs.iter().find(|m| m["localType"] == 10000).unwrap();
    assert!(
        ["[System: Bob joined]", "[系统: Bob joined]"]
            .contains(&system["content"].as_str().unwrap()),
        "system messages are wrapped: {}",
        system["content"]
    );
    // arkme-json 把每个发送者列出一次，消息用 `senderID` 指向它
    let senders = v["senders"].as_array().unwrap();
    let bob = senders.iter().find(|s| s["wxid"] == "wxid_bob").unwrap();
    assert_eq!(
        bob["displayName"], "Bob in room",
        "the group nickname wins with GroupNickname"
    );
    assert_eq!(bob["remark"], "Bobby");
    let hello = msgs
        .iter()
        .find(|m| m["content"].as_str().map(str::trim) == Some("hello all"))
        .expect("sender prefix stripped");
    assert_eq!(hello["senderID"], bob["senderID"]);
}

#[test]
fn arkme_json_names_the_app_kind_of_app_messages_only() {
    let (root, hub, _f) = common::custom_hub("arkme-kinds", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let xml = [
            (
                3,
                "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
            ),
            (34, "<msg><voicemsg length=\"1000\"/></msg>"),
            (
                43,
                "<msg><videomsg md5=\"aabbccddeeff00112233445566778899\"/></msg>",
            ),
            (
                47,
                "<msg><emoji md5=\"aabbccddeeff00112233445566778899\"/></msg>",
            ),
            (
                48,
                "<msg><location x=\"31.2\" y=\"121.4\" label=\"Bund\" poiname=\"Bund\"/></msg>",
            ),
            (
                49,
                "<msg><appmsg><title>t</title><type>5</type><url>http://x</url></appmsg></msg>",
            ),
            (
                49,
                "<msg><appmsg><title>t</title><type>999</type></appmsg></msg>",
            ),
        ];
        let msgs: Vec<MsgSpec> = xml
            .iter()
            .zip(1..)
            .map(|(&(t, content), id)| {
                MsgSpec::text(id, "wxid_bob", T0 + id * 60, content).of_type(t)
            })
            .collect();
        f.message_shard(0, &[("wxid_bob", msgs)]);
    });
    let out = root.join("arkme.json");
    hub.export_messages(&request("wxid_bob", "arkme-json"), &out)
        .unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let kinds: Vec<(i64, Option<&str>)> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["localType"].as_i64().unwrap(),
                m.get("appMsgKind").map(|k| k.as_str().unwrap()),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            (3, None),
            (34, None),
            (43, None),
            (47, None),
            (48, None),
            (49, Some("link")),
            (49, Some("card")),
        ]
    );
}

#[test]
fn media_replies_keep_their_quote_and_no_app_fields_in_the_json_exports() {
    // 一条回复文字，一条回复链接；被引用的链接的 XML 会让回复看起来像 app 消息
    let refers = [
        "<refermsg><type>1</type><svrid>9001</svrid><fromusr>wxid_bob</fromusr><chatusr>wxid_bob</chatusr>\
         <displayname>Bob</displayname><content>hi there</content></refermsg>",
        "<refermsg><type>49</type><svrid>9003</svrid><fromusr>wxid_bob</fromusr><chatusr>wxid_bob</chatusr>\
         <displayname>Bob</displayname><content>&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;A link&lt;/title&gt;\
         &lt;des&gt;d&lt;/des&gt;&lt;type&gt;5&lt;/type&gt;&lt;url&gt;http://a&lt;/url&gt;&lt;/appmsg&gt;&lt;/msg&gt;</content>\
         </refermsg>",
    ];
    let media = [
        (3, "<img md5=\"aabbccddeeff00112233445566778899\"/>"),
        (34, "<voicemsg length=\"1000\"/>"),
        (43, "<videomsg md5=\"aabbccddeeff00112233445566778899\"/>"),
        (47, "<emoji md5=\"aabbccddeeff00112233445566778899\"/>"),
        (
            48,
            "<location x=\"31.2\" y=\"121.4\" label=\"Bund\" poiname=\"Bund\"/>",
        ),
    ];
    let replies: Vec<(i64, String)> = media
        .iter()
        .flat_map(|&(t, m)| {
            refers.iter().map(move |r| {
                (
                    t,
                    format!("<msg>{m}<extcommoninfo>{r}</extcommoninfo></msg>"),
                )
            })
        })
        .collect();
    let (root, hub, _f) = common::custom_hub("media-replies", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let msgs: Vec<MsgSpec> = replies
            .iter()
            .zip(1..)
            .map(|((t, content), id)| {
                MsgSpec::text(id, "wxid_bob", T0 + id * 60, content).of_type(*t)
            })
            .collect();
        f.message_shard(0, &[("wxid_bob", msgs)]);
    });
    // 每条回复引用的内容的字段，与 app 消息的引用带的字段相同
    let to_text = serde_json::json!({
        "quotedContent": "hi there",
        "quotedSender": "Bob",
        "quotedType": "1",
        "quotedSvrid": "9001",
    });
    // 被引用的链接写成它的标题（#1263）
    let to_link = serde_json::json!({
        "quotedContent": "A link",
        "quotedSender": "Bob",
        "quotedType": "49",
        "quotedSvrid": "9003",
    });
    for format in ["json", "arkme-json"] {
        let out = root.join(format!("{format}.json"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        let msgs = v["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), replies.len(), "{format}");
        for (m, want) in msgs.iter().zip([&to_text, &to_link].into_iter().cycle()) {
            let mut want = want.as_object().unwrap().clone();
            let svrid = want["quotedSvrid"].clone();
            // arkme-json 不保留被引用消息的服务器 ID
            if format == "arkme-json" {
                want.remove("quotedSvrid");
            }
            let got: serde_json::Map<String, Value> = m
                .as_object()
                .unwrap()
                .iter()
                .filter(|(k, _)| k.starts_with("quoted") || k.starts_with("appMsg"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(got, want, "{format}: {m}");
            assert_eq!(m["replyToMessageId"], svrid, "{format}: {m}");
        }
    }
}

/// 类型为 10002 的系统消息（撤回提示）与 10000 的一样写出提示的文字，不写原始的 XML（#1430）。
#[test]
fn system_messages_of_type_10002_are_written_as_their_notice() {
    const REVOKE: &str = "<sysmsg type=\"revokemsg\"><revokemsg><session>wxid_bob</session><msgid>1</msgid>                          <newmsgid>345</newmsgid><replacemsg><![CDATA[\"Bob\" 撤回了一条消息]]></replacemsg>                          </revokemsg></sysmsg>";
    let (root, hub, _f) = common::custom_hub("system-10002", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "hi"),
                    MsgSpec::text(2, "wxid_bob", T0 + 60, REVOKE).of_type(10002),
                ],
            )],
        );
    });
    for format in ["json", "arkme-json", "chatlab", "txt", "html"] {
        let out = root.join(format!("system-10002.{format}"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        let written = std::fs::read_to_string(&out).unwrap();
        assert!(written.contains("撤回了一条消息"), "{format}: {written}");
        assert!(!written.contains("revokemsg"), "{format}: {written}");
    }
}

/// 回复引用了一条系统消息（撤回提示）：引用写提示的文字，不写那条系统消息的 XML（#1432）。
#[test]
fn a_reply_to_a_system_message_quotes_its_notice() {
    let reply = "<msg><appmsg><title>好的</title><type>57</type><refermsg><type>10002</type>                 <svrid>9001</svrid><fromusr>wxid_bob</fromusr><chatusr>wxid_bob</chatusr><displayname>Bob</displayname>                 <content>&lt;sysmsg type=&quot;revokemsg&quot;&gt;&lt;revokemsg&gt;&lt;session&gt;wxid_bob&lt;/session&gt;                 &lt;replacemsg&gt;&lt;![CDATA[&quot;Bob&quot; 撤回了一条消息]]&gt;&lt;/replacemsg&gt;                 &lt;/revokemsg&gt;&lt;/sysmsg&gt;</content></refermsg></appmsg></msg>";
    let (root, hub, _f) = common::custom_hub("quote-system", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(1, "wxid_me", T0, reply).of_type(244_813_135_921)],
            )],
        );
    });
    for format in ["json", "arkme-json", "txt", "html"] {
        let out = root.join(format!("quote-system.{format}"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        let written = std::fs::read_to_string(&out).unwrap();
        assert!(written.contains("撤回了一条消息"), "{format}: {written}");
        assert!(!written.contains("revokemsg"), "{format}: {written}");
    }
    let out = root.join("quote-system-content.json");
    hub.export_messages(&request("wxid_bob", "json"), &out)
        .unwrap();
    let v: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(
        v["messages"][0]["quotedContent"], "\"Bob\" 撤回了一条消息",
        "{}",
        v["messages"][0]
    );
}

fn txt_request(sender: Option<&str>, display_pref: DisplayPref) -> MessageExportRequest {
    MessageExportRequest {
        sender: sender.map(str::to_string),
        display_pref,
        ..request("room1@chatroom", "txt")
    }
}

#[test]
fn txt_names_senders_and_honours_sender_and_display_name() {
    let (root, hub, _f) = common::custom_hub("txt", |f| {
        f.session_db(&[session("room1@chatroom")]);
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec {
                    remark: "Bobby",
                    ..ContactSpec::new("wxid_bob", 1, "Bob")
                },
                ContactSpec::new("wxid_quiet", 3, "Quiet"),
                ContactSpec::new("room1@chatroom", 2, "Room"),
            ],
            &[RoomSpec {
                username: "room1@chatroom",
                owner: "wxid_bob",
                members: &[
                    ("wxid_me", ""),
                    ("wxid_bob", "Bob in room"),
                    ("wxid_quiet", ""),
                ],
            }],
        );
        f.message_shard(
            0,
            &[(
                "room1@chatroom",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "wxid_bob:\nfirst"),
                    MsgSpec::text(2, "wxid_quiet", T0 + 60, "wxid_quiet:\nsecond"),
                    MsgSpec::text(3, "wxid_me", T0 + 120, "third"),
                ],
            )],
        );
    });
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
    let headers = |text: &str| -> Vec<String> {
        text.lines()
            .filter_map(|l| {
                l.split_once(" '")
                    .map(|(_, n)| n.trim_end_matches('\'').to_string())
            })
            .collect()
    };

    // 默认的叫法（`group-nickname`）：依次取群昵称、备注、昵称（没有备注时用昵称，不用 wxid）
    let r = serde_json::to_value(
        hub.export_messages(
            &txt_request(None, DisplayPref::GroupNickname),
            &root.join("all.txt"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(r["count"], 3);
    assert_eq!(headers(&read("all.txt")), ["Bob in room", "Quiet", "Me"]);
    assert!(
        read("all.txt").contains("'\nsecond\n\n"),
        "the sender prefix is stripped"
    );

    // `--sender` 只保留一个人的消息
    let r = serde_json::to_value(
        hub.export_messages(
            &txt_request(Some("wxid_quiet"), DisplayPref::GroupNickname),
            &root.join("quiet.txt"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(r["count"], 1);
    assert_eq!(headers(&read("quiet.txt")), ["Quiet"]);

    // `--display-name remark`：先取备注
    hub.export_messages(
        &txt_request(None, DisplayPref::Remark),
        &root.join("remark.txt"),
    )
    .unwrap();
    assert_eq!(headers(&read("remark.txt")), ["Bobby", "Quiet", "Me"]);

    // SQL 和 WeClone 同样边读消息边写：先写表头，再每条消息写一项
    let sql_req = |sender: Option<&str>| MessageExportRequest {
        format: "sql".into(),
        ..txt_request(sender, DisplayPref::GroupNickname)
    };
    let r = serde_json::to_value(
        hub.export_messages(&sql_req(None), &root.join("all.sql"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (r["count"].as_i64(), r["format"].as_str()),
        (Some(3), Some("sql"))
    );
    let sql = read("all.sql");
    assert!(sql.starts_with("CREATE TABLE IF NOT EXISTS \"messages\""));
    assert_eq!(sql.matches("INSERT INTO \"messages\"").count(), 3);
    assert!(sql.contains("'second'"));
    let r = serde_json::to_value(
        hub.export_messages(&sql_req(Some("wxid_quiet")), &root.join("quiet.sql"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["count"], 1);
    assert_eq!(read("quiet.sql").matches("INSERT INTO").count(), 1);

    let weclone = MessageExportRequest {
        format: "weclone".into(),
        ..txt_request(None, DisplayPref::GroupNickname)
    };
    hub.export_messages(&weclone, &root.join("all.csv"))
        .unwrap();
    let csv = read("all.csv");
    assert!(csv.starts_with("\u{feff}id,MsgSvrID,type_name,"));
    let rows: Vec<&str> = csv.lines().skip(1).collect();
    assert_eq!(rows.len(), 3, "{csv}");
    assert!(
        rows[0].starts_with("1,") && rows[2].starts_with("3,"),
        "{csv}"
    );

    // 时间范围内没有消息时不写任何文件
    let mut empty = sql_req(None);
    empty.start = Some(1_900_000_000);
    assert!(hub.export_messages(&empty, &root.join("none.sql")).is_err());
    assert!(!root.join("none.sql").exists());

    // 每种格式都边读消息边写：都能写出文件，也不留下暂存文件
    for format in weflow_core::services::MESSAGE_EXPORT_FORMATS.split(',') {
        let format = format.trim();
        let out = root.join(format!("all-{format}.out"));
        let req = MessageExportRequest {
            format: format.into(),
            ..txt_request(None, DisplayPref::GroupNickname)
        };
        let r = serde_json::to_value(hub.export_messages(&req, &out).unwrap()).unwrap();
        assert_eq!(r["count"], 3, "{format}");
        assert!(std::fs::metadata(&out).unwrap().len() > 0, "{format}");
        let mut none = req;
        none.start = Some(1_900_000_000);
        let empty = root.join(format!("none-{format}.out"));
        assert!(hub.export_messages(&none, &empty).is_err(), "{format}");
        assert!(!empty.exists(), "{format}: an empty range writes no file");
    }
    let leftovers: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "spool files left behind: {leftovers:?}"
    );
    let json: Value = serde_json::from_str(&read("all-json.out")).expect("streamed JSON is valid");
    assert_eq!(json["session"]["messageCount"], 3);
    assert_eq!(json["messages"].as_array().unwrap().len(), 3);
    let chatlab: Value =
        serde_json::from_str(&read("all-chatlab.out")).expect("streamed ChatLab is valid");
    assert_eq!(chatlab["messages"].as_array().unwrap().len(), 3);
    // 页面的数据在它的 JSON `<script>` 元素里
    let html = read("all-html.out");
    let open = "<script id=\"wf-data\" type=\"application/json\">";
    let data = &html[html.find(open).expect("the page has its data") + open.len()..];
    let data: Value =
        serde_json::from_str(&data[..data.find("</script>").unwrap()]).expect("valid data");
    assert_eq!(data["msgs"].as_array().unwrap().len(), 3);
}

#[test]
fn empty_range_is_an_error_and_bad_format_is_usage_error() {
    let (root, hub) = common::mock_hub("errors");
    let mut req = request("wxid_bob", "txt");
    req.start = Some(1_800_000_000);
    assert!(hub.export_messages(&req, &root.join("x.txt")).is_err());
    let err = hub
        .export_messages(&request("wxid_bob", "pdf"), &root.join("x.pdf"))
        .unwrap_err();
    assert_eq!(err.exit_code, 2);
}

#[tokio::test]
async fn an_export_whose_keys_break_the_sort_seq_rule_starts_over_in_the_right_order() {
    // 两条消息的 `sort_seq` 相同，但消息 2 先发送：从 `sort_seq` 索引取的键把它们排成 1、2，行的顺序却是 2、1；
    // 导出在第一页就发现这一点，从头再来
    let seq = (T0 + 1) * 1000;
    let (root, hub, _) = common::custom_hub("keys-rule", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0 + 9, "later").with_sort_seq(seq),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, "first").with_sort_seq(seq),
                    MsgSpec::text(3, "wxid_bob", T0 + 20, "last"),
                ],
            )],
        );
    });
    let texts = |path: &std::path::Path| -> Vec<String> {
        let doc: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        doc["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["content"].as_str().unwrap().to_string())
            .collect()
    };
    let out = root.join("stream.json");
    hub.export_messages(&request("wxid_bob", "chatlab"), &out)
        .unwrap();
    assert_eq!(texts(&out), ["first", "later", "last"]);

    // 带媒体的导出先把消息读出来：在还没读过这张表的 hub 上，顺序同样正确
    let (root2, hub, _) = common::custom_hub("keys-rule-media", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0 + 9, "later").with_sort_seq(seq),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, "first").with_sort_seq(seq),
                    MsgSpec::text(3, "wxid_bob", T0 + 20, "last"),
                ],
            )],
        );
    });
    let media = weflow_core::api::ApiMediaOptions {
        enabled: true,
        images: true,
        ..Default::default()
    };
    let out = root2.join("collected.json");
    hub.export_messages_with_media(&request("wxid_bob", "chatlab"), &out, &media)
        .await
        .unwrap();
    assert_eq!(texts(&out), ["first", "later", "last"]);
}

const ROOM: &str = "room1@chatroom";

/// 群 `ROOM` 的联系人和成员：Bob 的群昵称是「Bob in room」，账号自己的是「Me in room」，Quiet 没有群昵称；
/// Carol 不在群里。
fn room_contacts(f: &weflow_native::fixture::Fixture) {
    f.session_db(&[session(ROOM)]);
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec {
                remark: "Bobby",
                ..ContactSpec::new("wxid_bob", 1, "Bob")
            },
            ContactSpec::new("wxid_quiet", 3, "Quiet"),
            ContactSpec {
                remark: "Caz",
                ..ContactSpec::new("wxid_carol", 1, "Carol")
            },
            ContactSpec::new(ROOM, 2, "周末爬山"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: "wxid_bob",
            members: &[
                ("wxid_me", "Me in room"),
                ("wxid_bob", "Bob in room"),
                ("wxid_quiet", ""),
            ],
        }],
    );
}

/// 群里的一条消息：第 `id` 分钟发出，类型为 `local_type`；不是自己发的消息以写着发送者的一行开头，与微信保存的一样。
fn in_room(id: i64, sender: &'static str, local_type: i64, body: &str) -> MsgSpec {
    let content = if sender.is_empty() || sender == "wxid_me" {
        body.to_string()
    } else {
        format!("{sender}:\n{body}")
    };
    MsgSpec::text(id, sender, T0 + id * 60, &content).of_type(local_type)
}

/// 页面数据（`wf-data` 元素里的 JSON）；页面里没有这个元素或它不是 JSON 时为 `None`。
fn page_data(html: &str) -> Option<Value> {
    let open = "<script id=\"wf-data\" type=\"application/json\">";
    let data = &html[html.find(open)? + open.len()..];
    serde_json::from_str(&data[..data.find("</script>")?]).ok()
}

/// HTML 页面按每种消息的种类给出字段：系统消息和拍一拍不属于任何人，名片写昵称，位置写地点和坐标，
/// 通话写是不是视频和时长或状态，聊天记录列出每一项，转账写金额、状态和留言（没有留言时写谁转给谁），
/// 红包写祝福语，视频号写动态的文字和作者，群公告写正文，链接、小程序、文件和其他 app 消息各写自己的字段。
#[test]
fn the_html_page_gives_each_kind_of_message_its_fields() {
    let record = "<msg><appmsg><title>群聊的聊天记录</title><des>Bob: 在吗</des><type>19</type><recorditem><![CDATA[\
                  <recordinfo><title>群聊的聊天记录</title><datalist count=\"2\">\
                  <dataitem datatype=\"1\" dataid=\"1\"><sourcename>Bob</sourcename><sourcetime>2023-11-14 22:20:00</sourcetime>\
                  <datadesc>在吗</datadesc></dataitem><dataitem datatype=\"2\" dataid=\"2\"><sourcename>Quiet</sourcename>\
                  <sourcetime>2023-11-14 22:21:00</sourcetime></dataitem></datalist></recordinfo>]]></recorditem></appmsg></msg>";
    let transfer = |subtype: u8, memo: &str| {
        format!(
            "<msg><appmsg><title>微信转账</title><type>2000</type><wcpayinfo><paysubtype>{subtype}</paysubtype>\
             <feedesc>￥12.34</feedesc>{memo}<payer_username>wxid_bob</payer_username>\
             <receiver_username>wxid_me</receiver_username></wcpayinfo></appmsg></msg>"
        )
    };
    let call = |room: u8, said: &str| {
        format!(
            "<voipmsg type=\"VoIPBubbleMsg\"><VoIPBubbleMsg><msg><![CDATA[{said}]]></msg><room_type>{room}</room_type>\
             </VoIPBubbleMsg></voipmsg>"
        )
    };
    let messages = vec![
        in_room(1, "", 10000, "\"Bob\"邀请\"Quiet\"加入了群聊"),
        in_room(2, "", 266_287_972_401, "<msg><appmsg><title>&quot;Bob&quot; 拍了拍 &quot;Quiet&quot;</title><type>62</type></appmsg></msg>"),
        in_room(3, "wxid_bob", 42, "<msg username=\"wxid_carol\" nickname=\"Carol\" alias=\"carol_c\"/>"),
        in_room(4, "wxid_bob", 48, "<msg><location x=\"31.2\" y=\"121.4\" scale=\"16\" label=\"上海市黄浦区中山东一路\" poiname=\"外滩\"/></msg>"),
        in_room(5, "wxid_bob", 50, &call(0, "通话时长 01:23")),
        in_room(6, "wxid_me", 50, &call(1, "对方无应答")),
        in_room(7, "wxid_bob", 49, record),
        in_room(8, "wxid_bob", 49, &transfer(1, "<pay_memo>饭钱</pay_memo>")),
        in_room(9, "wxid_me", 49, &transfer(3, "")),
        in_room(10, "wxid_bob", 49, "<msg><appmsg><title>微信红包</title><type>2001</type><wcpayinfo>\
                 <receivertitle>恭喜发财，大吉大利</receivertitle></wcpayinfo></appmsg></msg>"),
        in_room(11, "wxid_bob", 49, "<msg><appmsg><title>当前微信版本不支持展示该内容，请升级至最新版本。</title><type>51</type>\
                 <finderFeed><objectId>1</objectId><nickname>山野</nickname><desc>日出</desc><mediaList><media>\
                 <videoPlayDuration>30</videoPlayDuration></media></mediaList></finderFeed></appmsg></msg>"),
        in_room(12, "wxid_bob", 49, "<msg><appmsg><title>群公告</title><type>87</type>\
                 <textannouncement>周六早上八点集合</textannouncement></appmsg></msg>"),
        in_room(13, "wxid_bob", 49, "<msg><appmsg><title>徒步路线</title><des>全程 12 公里</des><type>5</type>\
                 <url>https://example.com/route</url><sourcedisplayname>户外公众号</sourcedisplayname></appmsg></msg>"),
        in_room(14, "wxid_bob", 49, "<msg><appmsg><title>拼车出发</title><type>33</type>\
                 <sourcedisplayname>拼车助手</sourcedisplayname><weappinfo><appid>wx123</appid></weappinfo></appmsg></msg>"),
        in_room(15, "wxid_me", 49, "<msg><appmsg><title>路线.pdf</title><type>6</type><appattach><totallen>2048</totallen>\
                 <fileext>pdf</fileext></appattach><md5>0123456789abcdef0123456789abcdef</md5></appmsg></msg>"),
        in_room(16, "wxid_quiet", 49, "<msg><appmsg><title>打卡</title><des>今日步数 2 万</des><type>999</type>\
                 <url>https://example.com/steps</url><appinfo><appname>运动</appname></appinfo></appmsg></msg>"),
        in_room(17, "wxid_bob", 43, "<msg><videomsg md5=\"aabbccddeeff00112233445566778899\" playlength=\"12\"/></msg>"),
        in_room(18, "wxid_bob", 34, "<msg><voicemsg voicelength=\"3200\" length=\"5120\"/></msg>"),
        in_room(19, "wxid_bob", 49, "<msg><appmsg><title>应用分享的一段文字</title><des>应用分享的一段文字</des>\
                 <type>1</type><fromopensdk>1</fromopensdk></appmsg></msg>"),
    ];
    let (root, hub, _f) = common::custom_hub("html-kinds", |f| {
        room_contacts(f);
        f.message_shard(0, &[(ROOM, messages)]);
    });
    let out = root.join("room.html");
    let req = MessageExportRequest {
        display_pref: DisplayPref::GroupNickname,
        ..request(ROOM, "html")
    };
    hub.export_messages(&req, &out).unwrap();
    let data = page_data(&std::fs::read_to_string(&out).unwrap()).expect("the page has its data");
    assert_eq!(
        (&data["kind"], &data["title"]),
        (&serde_json::json!("group"), &serde_json::json!("周末爬山"))
    );
    let users: Vec<&str> = data["users"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u[0].as_str().unwrap())
        .collect();
    assert_eq!(users, ["Bob in room", "Me in room", "Quiet"]);
    assert_eq!(data["me"], 1);
    let msgs = data["msgs"].as_array().unwrap();
    // 每条消息去掉时间以外的字段，按页面的种类编号比较
    let fields = |i: usize| {
        let mut m = msgs[i].as_object().unwrap().clone();
        let minute = i64::try_from(i).unwrap() + 1;
        assert_eq!(m.remove("t"), Some(Value::from(T0 + minute * 60)), "{i}");
        Value::Object(m)
    };
    let expected = serde_json::json!([
        {"u": -1, "k": 0, "x": "\"Bob\"邀请\"Quiet\"加入了群聊"},
        {"u": -1, "k": 0, "x": "\"Bob\" 拍了拍 \"Quiet\""},
        {"u": 0, "k": 13, "n": "Carol"},
        {"u": 0, "k": 12, "ti": "外滩", "x": "上海市黄浦区中山东一路", "la": 31.2, "lo": 121.4},
        {"u": 0, "k": 14, "v": 1, "x": "Duration 01:23"},
        {"u": 1, "k": 14, "v": 0, "x": "对方无应答"},
        {"u": 0, "k": 9, "ti": "群聊的聊天记录", "it": [
            ["Bob", "2023-11-14 22:20:00", "在吗"],
            ["Quiet", "2023-11-14 22:21:00", "[图片]"],
        ]},
        {"u": 0, "k": 10, "a": "12.34", "st": 1, "x": "饭钱"},
        {"u": 1, "k": 10, "a": "12.34", "st": 3, "x": "Bob in room 转账给 Me in room"},
        {"u": 0, "k": 11, "ti": "恭喜发财，大吉大利"},
        {"u": 0, "k": 17, "ti": "日出", "f": "山野"},
        {"u": 0, "k": 18, "x": "周六早上八点集合"},
        {"u": 0, "k": 7, "ti": "徒步路线", "x": "全程 12 公里", "l": "https://example.com/route", "f": "户外公众号"},
        {"u": 0, "k": 16, "ti": "拼车出发", "f": "拼车助手"},
        {"u": 1, "k": 6, "n": "路线.pdf", "z": 2048, "e": "pdf"},
        {"u": 2, "k": 19, "ti": "打卡", "x": "今日步数 2 万", "l": "https://example.com/steps", "f": "运动"},
        // 文件不在时没有 `s`；视频的时长取 `playlength`，语音的取 `voicelength`（毫秒换成秒）
        {"u": 0, "k": 4, "d": 12},
        {"u": 0, "k": 3, "d": 3},
        // 应用分享的文字按文字消息写
        {"u": 0, "k": 1, "x": "应用分享的一段文字"},
    ]);
    let expected = expected.as_array().unwrap();
    assert_eq!(msgs.len(), expected.len());
    for (i, want) in expected.iter().enumerate() {
        assert_eq!(&fields(i), want, "message {}", i + 1);
    }
}

/// 公众号的会话导出成 HTML 时，页面的种类是 `official`；它的消息在 `biz_message_*.db` 里。
#[test]
fn an_official_accounts_page_is_of_its_own_kind() {
    let (root, hub, _f) = common::custom_hub("html-official", |f| {
        f.session_db(&[session("gh_news")]);
        f.contact_db(&[ContactSpec::new("gh_news", 1, "News")], &[]);
        let article = "<msg><appmsg><title>早报</title><type>5</type><url>https://example.com/a</url></appmsg></msg>";
        f.biz_message_db(
            0,
            &[(
                "gh_news",
                vec![MsgSpec::text(1, "gh_news", T0, article).of_type(49)],
            )],
        );
    });
    let out = root.join("news.html");
    hub.export_messages(&request("gh_news", "html"), &out)
        .unwrap();
    let data = page_data(&std::fs::read_to_string(&out).unwrap()).expect("the page has its data");
    assert_eq!(
        (&data["kind"], &data["title"], &data["users"]),
        (
            &serde_json::json!("official"),
            &serde_json::json!("News"),
            &serde_json::json!([["News", ""]])
        )
    );
    assert_eq!(
        (&data["msgs"][0]["k"], &data["msgs"][0]["ti"]),
        (&serde_json::json!(7), &serde_json::json!("早报"))
    );
}

/// 回复的 XML 里没有被引用者的名字（或者名字是 wxid）时，导出按被引用者的 wxid（`<chatusr>`，没有时 `<fromusr>`）
/// 取他显示的名字，规则与发送者相同：群昵称、备注、昵称按导出的叫法选；被引用的是账号自己时用自己的名字。
/// `<fromusr>` 是群本身时不知道被引用的是谁，只写被引用的文字。
#[test]
fn a_quote_names_the_quoted_person_by_their_wxid() {
    let reply = |title: &str, who: &str| {
        format!(
            "<msg><appmsg><title>{title}</title><type>57</type><refermsg><type>1</type><svrid>1001</svrid>{who}\
             <content>周六去哪</content></refermsg></appmsg></msg>"
        )
    };
    let messages = vec![
        in_room(1, "wxid_bob", 1, "周六去哪"),
        in_room(
            2,
            "wxid_me",
            49,
            &reply(
                "去爬山",
                "<fromusr>room1@chatroom</fromusr><chatusr>wxid_bob</chatusr>",
            ),
        ),
        in_room(
            3,
            "wxid_quiet",
            49,
            &reply(
                "同意",
                "<chatusr>wxid_me</chatusr><displayname>wxid_me</displayname>",
            ),
        ),
        in_room(
            4,
            "wxid_bob",
            49,
            &reply("问问", "<fromusr>wxid_carol</fromusr>"),
        ),
        in_room(
            5,
            "wxid_bob",
            49,
            &reply("好", "<fromusr>room1@chatroom</fromusr>"),
        ),
    ];
    let (root, hub, _f) = common::custom_hub("quote-names", |f| {
        room_contacts(f);
        f.message_shard(0, &[(ROOM, messages)]);
    });
    for (pref, bob, me) in [
        (DisplayPref::GroupNickname, "Bob in room", "Me in room"),
        (DisplayPref::Remark, "Bobby", "Me"),
    ] {
        let req = |format: &str| MessageExportRequest {
            display_pref: pref,
            ..request(ROOM, format)
        };
        let json_out = root.join(format!("{pref:?}.json"));
        hub.export_messages(&req("json"), &json_out).unwrap();
        let doc: Value = serde_json::from_slice(&std::fs::read(&json_out).unwrap()).unwrap();
        let quoted: Vec<(Option<&str>, &str)> = doc["messages"].as_array().unwrap()[1..]
            .iter()
            .map(|m| (m["quotedSender"].as_str(), m["content"].as_str().unwrap()))
            .collect();
        assert_eq!(
            quoted,
            [
                (Some(bob), format!("去爬山[引用 {bob}：周六去哪]").as_str()),
                (Some(me), format!("同意[引用 {me}：周六去哪]").as_str()),
                (Some("Caz"), "问问[引用 Caz：周六去哪]"),
                (None, "好[引用 周六去哪]"),
            ],
            "{pref:?}"
        );
        let txt_out = root.join(format!("{pref:?}.txt"));
        hub.export_messages(&req("txt"), &txt_out).unwrap();
        let txt = std::fs::read_to_string(&txt_out).unwrap();
        assert!(
            txt.contains(&format!("去爬山[引用 {bob}：周六去哪]")),
            "{txt}"
        );
    }
}

/// Excel 的精简模式（`excel_compact`）每条消息只有序号、时间、发送者、类型和内容五列；
/// 群聊的完整模式另有发送者的昵称、wxid、备注和群昵称各一列。
#[test]
fn excel_columns_follow_the_compact_setting() {
    let (root, hub, _f) = common::custom_hub("excel-columns", |f| {
        room_contacts(f);
        let messages = vec![
            in_room(1, "wxid_bob", 1, "周六去哪"),
            in_room(2, "wxid_me", 1, "爬山"),
        ];
        f.message_shard(0, &[(ROOM, messages)]);
    });
    // 各单元格的文字在共享字符串表里，每段文字一项
    let cells = |compact: bool| -> Vec<String> {
        let out = root.join(format!("room-{compact}.xlsx"));
        let req = MessageExportRequest {
            excel_compact: compact,
            display_pref: DisplayPref::GroupNickname,
            ..request(ROOM, "excel")
        };
        hub.export_messages(&req, &out).unwrap();
        let mut book = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut book.by_name("xl/sharedStrings.xml").unwrap(), &mut xml)
            .unwrap();
        xml.split("<t>")
            .skip(1)
            .filter_map(|t| t.split_once("</t>").map(|(text, _)| text.to_string()))
            .collect()
    };
    let compact = cells(true);
    for text in [
        "No.",
        "Time",
        "Sender",
        "Message type",
        "Content",
        "Bob in room",
        "Me in room",
        "周六去哪",
    ] {
        assert!(compact.iter().any(|c| c == text), "{text}: {compact:?}");
    }
    for text in [
        "Sender nickname",
        "Sender WeChat ID",
        "Group nickname",
        "wxid_bob",
        "Bobby",
    ] {
        assert!(!compact.iter().any(|c| c == text), "{text}: {compact:?}");
    }
    let full = cells(false);
    for text in [
        "Sender nickname",
        "Sender WeChat ID",
        "Sender remark",
        "Group nickname",
        "Sender",
        "Bob",
        "wxid_bob",
        "Bobby",
        "Bob in room",
        "Me in room",
    ] {
        assert!(full.iter().any(|c| c == text), "{text}: {full:?}");
    }
}

/// WeClone 的 `src` 一列：文件写文件名（`<filename>`，没有时取标题），图片写 `.dat` 文件名，其他消息为空。
#[test]
fn weclone_names_the_file_of_each_file_message() {
    let file = |title: &str, name: &str| {
        format!(
            "<msg><appmsg><title>{title}</title><type>6</type>{name}<appattach><totallen>2048</totallen>\
             <fileext>pdf</fileext></appattach></appmsg></msg>"
        )
    };
    let (root, hub, _f) = common::custom_hub("weclone-files", |f| {
        room_contacts(f);
        let messages = vec![
            in_room(1, "wxid_bob", 49, &file("路线.pdf", "")),
            in_room(
                2,
                "wxid_bob",
                49,
                &file("路线", "<filename>route-v2.pdf</filename>"),
            ),
            in_room(3, "wxid_quiet", 1, "收到"),
        ];
        f.message_shard(0, &[(ROOM, messages)]);
    });
    let out = root.join("room.csv");
    let req = MessageExportRequest {
        display_pref: DisplayPref::GroupNickname,
        ..request(ROOM, "weclone")
    };
    hub.export_messages(&req, &out).unwrap();
    let csv = std::fs::read_to_string(&out).unwrap();
    let rows: Vec<Vec<&str>> = csv
        .lines()
        .skip(1)
        .map(|l| l.split(',').collect())
        .collect();
    let picked: Vec<(&str, &str, &str)> = rows.iter().map(|r| (r[2], r[4], r[6])).collect();
    assert_eq!(
        picked,
        [
            ("file", "Bob in room", "路线.pdf"),
            ("file", "Bob in room", "route-v2.pdf"),
            ("text", "Quiet", ""),
        ],
        "{csv}"
    );
}

/// ChatLab 中聊天记录的每一项带自己的时间：记录里写的本地时间读成 Unix 时间；读不出（不是这种格式，
/// 或者日期不存在）时用这条消息自己的时间。
#[test]
fn chatlab_records_keep_the_time_each_item_was_sent() {
    let record = |times: &[&str]| {
        let items: String = times
            .iter()
            .zip(1..)
            .map(|(t, i)| {
                format!(
                    "<dataitem datatype=\"1\" dataid=\"{i}\"><sourcename>Bob</sourcename><sourcetime>{t}</sourcetime>\
                     <datadesc>第 {i} 条</datadesc></dataitem>"
                )
            })
            .collect();
        format!(
            "<msg><appmsg><title>聊天记录</title><type>19</type><recorditem><![CDATA[<recordinfo><datalist>{items}\
             </datalist></recordinfo>]]></recorditem></appmsg></msg>"
        )
    };
    let times = [
        "2023-11-14 22:20:00",
        "2024-02-29 08:05:09",
        "昨天 22:20",
        "2023-02-30 10:00:00",
    ];
    let (root, hub, _f) = common::custom_hub("chatlab-records", |f| {
        room_contacts(f);
        f.message_shard(
            0,
            &[(ROOM, vec![in_room(7, "wxid_bob", 49, &record(&times))])],
        );
    });
    let out = root.join("records.json");
    hub.export_messages(&request(ROOM, "chatlab"), &out)
        .unwrap();
    let doc: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let records = doc["messages"][0]["chatRecords"].as_array().unwrap();
    let local = |ts: i64| {
        use chrono::TimeZone;
        chrono::Local
            .timestamp_opt(ts, 0)
            .single()
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let read: Vec<String> = records
        .iter()
        .map(|r| local(r["timestamp"].as_i64().unwrap()))
        .collect();
    let sent = local(T0 + 7 * 60);
    assert_eq!(read, [times[0], times[1], sent.as_str(), sent.as_str()]);
    assert_eq!(records[1]["content"], "第 2 条");
    // 只出现在聊天记录里的人也是成员
    let members: Vec<&str> = doc["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["platformId"].as_str().unwrap())
        .collect();
    assert!(members.contains(&"Bob"), "{members:?}");
}

/// 系统消息、被引用者的名字和转发的聊天记录的标题在各格式中只解码一次实体，CDATA 里的原样（#1554）。
#[test]
fn notices_quoted_names_and_record_titles_are_decoded_once() {
    let revoke =
        "<sysmsg type=\"revokemsg\"><revokemsg><content>\"A &amp; B\" 撤回了一条消息</content>\
                  <revoketime>0</revoketime></revokemsg></sysmsg>";
    let cdata = "<sysmsg type=\"x\"><title><![CDATA[群公告 C &amp; D]]></title></sysmsg>";
    let plain = "<sysmsg type=\"x\"><plain>E &amp;amp; F 加入了群聊</plain></sysmsg>";
    let reply =
        "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>1</type><svrid>9001</svrid>\
         <displayname>G &amp; H</displayname><content>hi</content></refermsg></appmsg></msg>";
    let record = "<msg><appmsg><title>I &amp; J的聊天记录</title><type>19</type><recorditem><![CDATA[<recordinfo>\
                  <datalist><dataitem datatype=\"1\"><sourcename>K</sourcename><datadesc>hi</datadesc></dataitem>\
                  </datalist></recordinfo>]]></recorditem></appmsg></msg>";
    let (root, hub, _f) = common::custom_hub("entities", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, revoke).of_type(10000),
                    MsgSpec::text(2, "wxid_bob", T0 + 60, cdata).of_type(10000),
                    MsgSpec::text(3, "wxid_bob", T0 + 120, plain).of_type(10000),
                    MsgSpec::text(4, "wxid_bob", T0 + 180, reply).of_type(244_813_135_921),
                    MsgSpec::text(5, "wxid_bob", T0 + 240, record).of_type(49),
                ],
            )],
        );
    });
    for format in ["json", "arkme-json", "chatlab", "txt", "html"] {
        let out = root.join(format!("entities.{format}"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        let written = std::fs::read_to_string(&out).unwrap();
        let mark = if format == "txt" { "\"" } else { "\\\"" };
        let notice = format!("{mark}A & B{mark} 撤回了一条消息");
        for text in [
            notice.as_str(),
            "群公告 C &amp; D",
            "E &amp; F 加入了群聊",
            "G & H",
            "I & J的聊天记录",
        ] {
            assert!(written.contains(text), "{format}: no {text} in {written}");
        }
    }
}

/// 引用另一条回复、链接、不认识的类型和系统消息时，预览里的换行和多转义了一层的 `&#x0A;` 在各格式中都是一个空格，
/// TXT 不把一条消息拆成几行（#1212、#1554）。
#[test]
fn a_quote_is_written_on_one_line_in_every_format() {
    let reply = |refer_type: &str, content: &str| {
        format!(
            "<msg><appmsg><title>ok</title><type>57</type><refermsg><type>{refer_type}</type><svrid>9001</svrid>\
             <displayname>Bob</displayname><content>{content}</content></refermsg></appmsg></msg>"
        )
    };
    let app = |title: &str, app_type: &str| {
        format!(
            "&lt;msg&gt;&lt;appmsg&gt;&lt;title&gt;{title}&lt;/title&gt;&lt;type&gt;{app_type}&lt;/type&gt;\
             &lt;/appmsg&gt;&lt;/msg&gt;"
        )
    };
    let replies = [
        reply("49", &app("回复一&amp;#x0A;二", "57")),
        reply("49", &app("链接一&amp;amp;#x0A;二", "5")),
        reply("99", "其他一&amp;#x0A;二"),
        reply(
            "10002",
            "&lt;sysmsg&gt;&lt;title&gt;系统一\n二&lt;/title&gt;&lt;/sysmsg&gt;",
        ),
    ];
    let (root, hub, _f) = common::custom_hub("one-line", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let rows = (1..)
            .zip(&replies)
            .map(|(i, xml)| MsgSpec::text(i, "wxid_bob", T0 + i * 60, xml).of_type(244_813_135_921))
            .collect();
        f.message_shard(0, &[("wxid_bob", rows)]);
    });
    for format in ["json", "arkme-json", "chatlab", "txt", "html"] {
        let out = root.join(format!("one-line.{format}"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        let written = std::fs::read_to_string(&out).unwrap();
        for text in ["回复一 二", "链接一 二", "其他一 二", "系统一 二"] {
            assert!(written.contains(text), "{format}: no {text} in {written}");
            if format == "txt" {
                let line = format!("ok[引用 Bob：{text}]");
                assert!(written.lines().any(|l| l == line), "{written}");
            }
        }
    }
}

/// 在微信里转过文字的语音（#1718）：TXT、SQL、Excel 和详细 JSON 的内容在 `[语音消息]` 后写转出的文字，
/// JSON 和 arkme-json 另有 `voiceTranscript`；ChatLab 以转出的文字为内容，类型仍为语音；WeClone 写成文字消息；
/// HTML 页面把它放在语音的 `x` 里。没有转过文字的语音照旧。
#[test]
fn a_transcribed_voice_carries_its_text_into_every_format() {
    const VOICE: &str = "<msg><voicemsg voicelength=\"3000\" /></msg>";
    let (root, hub, _f) = common::custom_hub("voice-transcript", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        let voice = |id: i64| MsgSpec::text(id, "wxid_bob", T0 + id * 60, VOICE).of_type(34);
        let messages = vec![voice(1).with_voice_transcript("明天见"), voice(2)];
        f.message_shard(0, &[("wxid_bob", messages)]);
    });
    let export = |format: &str| {
        let out = root.join(format!("voice-{format}.out"));
        hub.export_messages(&request("wxid_bob", format), &out)
            .unwrap();
        out
    };
    let text = |format: &str| std::fs::read_to_string(export(format)).unwrap();
    for format in ["txt", "sql"] {
        let written = text(format);
        assert_eq!(
            written.matches("[语音消息] 明天见").count(),
            1,
            "{format}: {written}"
        );
        assert_eq!(
            written.matches("[语音消息]").count(),
            2,
            "{format}: {written}"
        );
    }
    let mut book = zip::ZipArchive::new(std::fs::File::open(export("excel")).unwrap()).unwrap();
    let mut cells = String::new();
    std::io::Read::read_to_string(
        &mut book.by_name("xl/sharedStrings.xml").unwrap(),
        &mut cells,
    )
    .unwrap();
    assert!(cells.contains("<t>[语音消息] 明天见</t>"), "{cells}");
    for format in ["json", "arkme-json"] {
        let v: Value = serde_json::from_str(&text(format)).unwrap();
        let m = &v["messages"];
        assert_eq!(m[0]["content"], "[语音消息] 明天见", "{format}");
        assert_eq!(m[0]["voiceTranscript"], "明天见", "{format}");
        assert_eq!(m[1]["content"], "[语音消息]", "{format}");
        assert!(m[1].get("voiceTranscript").is_none(), "{format}");
    }
    let chatlab: Value = serde_json::from_str(&text("chatlab")).unwrap();
    let m = &chatlab["messages"];
    assert_eq!(m[0]["content"], "明天见");
    assert_eq!(m[1]["content"], "[语音消息]");
    assert_eq!(m[0]["type"], m[1]["type"]);
    let weclone = text("weclone");
    let rows: Vec<&str> = weclone.lines().skip(1).collect();
    assert!(
        rows[0].contains(",text,") && rows[0].contains(",明天见,"),
        "{weclone}"
    );
    assert!(
        rows[1].contains(",voice,") && rows[1].contains(",[语音消息],"),
        "{weclone}"
    );
    let page = page_data(&text("html")).unwrap();
    let m = &page["msgs"];
    assert_eq!(
        (&m[0]["k"], &m[0]["x"]),
        (&m[1]["k"], &Value::from("明天见"))
    );
    assert!(m[1].get("x").is_none(), "{m}");
}
