//! 合成账号上聊天的读取：消息的分页与游标、资源和媒体流、语音、群聊中缓存的「我的消息数」（`chat group-hint`），
//! 以及用不了的输入报用法错误。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use serde_json::json;
use weflow_core::services::ResourceQuery;
use weflow_native::fixture::{ContactSpec, Fixture, FtsSpec, MsgSpec, SessionSpec, VoiceSpec, T0};

fn session(username: &'static str) -> SessionSpec<'static> {
    SessionSpec {
        username,
        summary: "",
        last_timestamp: T0,
        unread: 0,
        last_msg_type: 3,
        ..Default::default()
    }
}

const MD5_A: &str = "aabbccddeeff00112233445566778899";
const MD5_B: &str = "11223344556677889900aabbccddeeff";

fn image(local_id: i64, at: i64, md5: &str) -> MsgSpec {
    MsgSpec::text(
        local_id,
        "wxid_bob",
        T0 + at,
        &format!("<msg><img md5=\"{md5}\"/></msg>"),
    )
    .of_type(3)
}

fn images_world(f: &Fixture) {
    f.session_db(&[session("wxid_bob")]);
    f.contact_db(
        &[ContactSpec {
            remark: "Bobby",
            ..ContactSpec::new("wxid_bob", 1, "Bob")
        }],
        &[],
    );
    // 同一行图片消息在两个分片中都有（重新同步过的分片），分片 1 另有一条更新的
    f.message_shard(0, &[("wxid_bob", vec![image(1, 0, MD5_A)])]);
    f.message_shard(
        1,
        &[("wxid_bob", vec![image(1, 0, MD5_A), image(2, 100, MD5_B)])],
    );
}

#[test]
fn resources_and_images_are_deduplicated() {
    let (_root, hub, _f) = common::custom_hub("chat-res", images_world);
    let images = serde_json::to_value(hub.chat_all_images("wxid_bob").unwrap()).unwrap();
    let list = images["images"].as_array().unwrap();
    assert_eq!(
        list.len(),
        2,
        "the duplicated row (same ids and time) must collapse"
    );
    assert_eq!(list[0]["imageMd5"], MD5_B, "newest first");
    assert_eq!(list[1]["imageMd5"], MD5_A);

    let q = ResourceQuery {
        session_id: Some("wxid_bob".into()),
        types: vec!["image".into()],
        limit: 10,
        ..Default::default()
    };
    let r = hub.chat_resources(&q).unwrap();
    assert_eq!(r["items"].as_array().unwrap().len(), 2);
    assert_eq!(r["hasMore"], false);
    assert_eq!(r["nextCursor"], serde_json::Value::Null);
    assert_eq!(r["items"][0]["sessionDisplayName"], "Bobby");
    assert_eq!(r["items"][0]["resourceType"], "image");

    let paged = hub
        .chat_resources(&ResourceQuery {
            limit: 1,
            ..q.clone()
        })
        .unwrap();
    assert_eq!(paged["items"].as_array().unwrap().len(), 1);
    assert_eq!(paged["hasMore"], true);
    // 下一页止于两个分片都有的那一行：它只列出一次，之后再没有别的
    let rest = hub
        .chat_resources(&ResourceQuery {
            limit: 1,
            before: paged["nextCursor"].as_str().map(str::to_string),
            ..q
        })
        .unwrap();
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert_eq!(rest["items"][0]["localId"], 1);
    assert_eq!(rest["hasMore"], false);
}

fn app(local_id: i64, at: i64, xml_type: u32) -> MsgSpec {
    MsgSpec::text(
        local_id,
        "wxid_bob",
        T0 + at,
        &format!("<msg><appmsg><title>f{local_id}</title><type>{xml_type}</type></appmsg></msg>"),
    )
    .of_type(49)
}

fn resources_world(f: &Fixture) {
    f.session_db(&[
        SessionSpec {
            last_timestamp: T0 + 300,
            ..session("wxid_bob")
        },
        SessionSpec {
            last_timestamp: T0 + 250,
            ..session("wxid_amy")
        },
        SessionSpec {
            last_timestamp: T0 + 50,
            ..session("room@chatroom")
        },
    ]);
    f.message_shard(
        0,
        &[
            (
                "wxid_bob",
                vec![
                    image(1, 100, MD5_A),
                    image(2, 200, MD5_B),
                    app(3, 150, 6),
                    // 链接不是文件，而且比一页还多：读取时越过它们继续往后读
                    app(4, 160, 5),
                    app(5, 170, 5),
                    app(6, 180, 5),
                    MsgSpec::text(7, "wxid_bob", T0 + 300, "<msg><videomsg/></msg>").of_type(43),
                ],
            ),
            (
                "wxid_amy",
                vec![
                    // 与 Bob 的图片位置相同（本地 ID 和时间都相同）：两者按会话 ID 排列
                    image(2, 200, MD5_A),
                    MsgSpec::text(3, "wxid_amy", T0 + 250, "<msg><voicemsg/></msg>").of_type(34),
                    app(4, 120, 6),
                ],
            ),
            ("room@chatroom", vec![image(1, 50, MD5_A)]),
        ],
    );
    f.message_shard(1, &[("wxid_bob", vec![image(1, 100, MD5_A)])]);
}

fn listed(r: &serde_json::Value) -> Vec<String> {
    r["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| format!("{}#{}", i["sessionId"].as_str().unwrap(), i["localId"]))
        .collect()
}

#[test]
fn resources_page_across_conversations_from_a_cursor() {
    let (_root, hub, _f) = common::custom_hub("chat-res-pages", resources_world);
    let all = hub
        .chat_resources(&ResourceQuery {
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        listed(&all),
        [
            "wxid_bob#7",
            "wxid_amy#3",
            "wxid_amy#2",
            "wxid_bob#2",
            "wxid_bob#3",
            "wxid_amy#4",
            "wxid_bob#1",
            "room@chatroom#1",
        ]
    );
    assert_eq!(all["hasMore"], false);
    for limit in 1..=3 {
        let mut got = Vec::new();
        let mut before = None;
        loop {
            let page = hub
                .chat_resources(&ResourceQuery {
                    limit,
                    before: before.clone(),
                    ..Default::default()
                })
                .unwrap();
            got.extend(listed(&page));
            if page["hasMore"] == false {
                assert_eq!(page["nextCursor"], serde_json::Value::Null);
                break;
            }
            let last = page["items"].as_array().unwrap().last().unwrap();
            assert_eq!(page["nextCursor"], last["_cursor"]);
            before = page["nextCursor"].as_str().map(str::to_string);
        }
        assert_eq!(got, listed(&all), "pages of {limit}");
    }

    let files = hub
        .chat_resources(&ResourceQuery {
            types: vec!["file".into()],
            limit: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(listed(&files), ["wxid_bob#3"]);
    assert_eq!(files["hasMore"], true);
    let ranged = hub
        .chat_resources(&ResourceQuery {
            begin: T0 + 110,
            end: T0 + 200,
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        listed(&ranged),
        ["wxid_amy#2", "wxid_bob#2", "wxid_bob#3", "wxid_amy#4"]
    );

    let err = hub
        .chat_resources(&ResourceQuery {
            before: Some("1.2.3".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, "invalid_arguments");
}

/// `sort_seq` 为负的图片，和没有 `sort_seq`、发送时间为负的图片，同样列在资源和媒体流里，
/// 排在聊天窗口中的位置（#1599）。读某一时刻之后的新消息时不列出后者，不限起点时列出。
#[test]
fn images_placed_before_the_epoch_are_listed_where_the_chat_has_them() {
    let (_root, hub, _f) = common::custom_hub("chat-res-negative", |f| {
        f.session_db(&[session("wxid_bob"), session("wxid_amy")]);
        let untimed = MsgSpec {
            create_time: -7,
            null_sort_seq: true,
            ..image(3, 0, MD5_A)
        };
        f.message_shard(
            0,
            &[
                (
                    "wxid_bob",
                    vec![
                        image(1, 0, MD5_A),
                        image(2, 10, MD5_A).with_sort_seq(-5),
                        untimed,
                    ],
                ),
                (
                    "wxid_amy",
                    vec![image(4, 5, MD5_B).with_sort_seq(-6000), image(5, 20, MD5_B)],
                ),
            ],
        );
    });
    let in_order = [
        "wxid_amy#5",
        "wxid_bob#1",
        "wxid_bob#2",
        "wxid_amy#4",
        "wxid_bob#3",
    ];
    for limit in 1..=6 {
        let mut got = Vec::new();
        let mut before = None;
        loop {
            let page = hub
                .chat_resources(&ResourceQuery {
                    limit,
                    before,
                    ..Default::default()
                })
                .unwrap();
            got.extend(listed(&page));
            before = page["nextCursor"].as_str().map(str::to_string);
            if before.is_none() {
                break;
            }
        }
        assert_eq!(got, in_order, "pages of {limit}");
    }
    // 给了时间范围的任何一端，发送时间为负的不列出（#1633）
    for (begin, end) in [(0, T0 + 100), (1, 0)] {
        let sent = ["wxid_amy#5", "wxid_bob#1", "wxid_bob#2", "wxid_amy#4"];
        let page = hub
            .chat_resources(&ResourceQuery {
                begin,
                end,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(listed(&page), sent, "{begin} to {end}");
        let stream = hub.chat_media_stream(None, "image", begin, end, 0, 0);
        assert_eq!(listed(&json!(stream.unwrap())), sent, "{begin} to {end}");
    }
    for limit in 0..=6 {
        let stream = hub.chat_media_stream(None, "image", 0, 0, limit, 0);
        let shown = match usize::try_from(limit).unwrap() {
            0 => in_order.len(),
            limit => limit.min(in_order.len()),
        };
        let stream = json!(stream.unwrap());
        assert_eq!(listed(&stream), in_order[..shown], "limit {limit}");
    }
    let chat: Vec<i64> = hub
        .message_page_rows("wxid_bob", 10, 0, None, None)
        .unwrap()
        .iter()
        .map(|row| row.local_id)
        .collect();
    assert_eq!(chat, [1, 2, 3]);
    for (since, want) in [(0, &[3, 2, 1][..]), (1, &[2, 1])] {
        let new = hub.chat_new_messages("wxid_bob", since, 10).unwrap();
        let ids: Vec<i64> = new.iter().map(|m| m.local_id).collect();
        assert_eq!(ids, want, "since {since}");
    }
}

#[test]
fn only_the_files_among_resources_have_an_app_kind() {
    let (_root, hub, _f) = common::custom_hub("chat-res-kinds", resources_world);
    let all = hub
        .chat_resources(&ResourceQuery {
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    let kinds: Vec<(&str, Option<&str>)> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["resourceType"].as_str().unwrap(),
                i.get("appMsgKind").map(|k| k.as_str().unwrap()),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("video", None),
            ("voice", None),
            ("image", None),
            ("image", None),
            ("file", Some("file")),
            ("file", Some("file")),
            ("image", None),
            ("image", None),
        ]
    );
}

/// 列出的语音带着时长，与聊天窗口的相同，不论它的 XML 怎样写；没有写明时长的和别的消息没有这一项（#1628）。
#[test]
fn a_listed_voice_says_how_long_it_is() {
    let voices = [
        ("<msg><voicemsg voicelength=\"4200\"/></msg>", Some(4)),
        (
            "<msg><voicemsg length='5120' voicelength = '60000'/></msg>",
            Some(60),
        ),
        ("<msg><voicemsg voicelength=\"300\"/></msg>", Some(1)),
        (
            "&lt;msg&gt;&lt;voicemsg voicelength=&quot;3500&quot;/&gt;&lt;/msg&gt;",
            Some(4),
        ),
        (
            "<msg><voicemsg xvoicelength=\"9000\" voicelength=\"2000\"/></msg>",
            Some(2),
        ),
        ("<msg><voicemsg length=\"5120\"/></msg>", None),
        ("", None),
    ];
    let (_root, hub, _f) = common::custom_hub("chat-voice-seconds", |f| {
        f.session_db(&[session("wxid_bob")]);
        let mut messages: Vec<MsgSpec> = voices
            .iter()
            .zip(1..)
            .map(|((xml, _), id)| MsgSpec::text(id, "wxid_bob", T0 - id, xml).of_type(34))
            .collect();
        // 不是语音的，内容里写着时长也没有
        messages.push(
            MsgSpec::text(
                8,
                "wxid_bob",
                T0 - 8,
                "<msg><videomsg/><voicemsg voicelength=\"9000\"/></msg>",
            )
            .of_type(43),
        );
        f.message_shard(0, &[("wxid_bob", messages)]);
    });
    let seconds =
        |m: &serde_json::Value| m.get("voiceDurationSeconds").map(|s| s.as_i64().unwrap());
    let want: Vec<Option<i64>> = voices.iter().map(|(_, seconds)| *seconds).collect();

    let listed = hub
        .chat_resources(&ResourceQuery {
            limit: 100,
            ..Default::default()
        })
        .unwrap();
    let listed: Vec<Option<i64>> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(seconds)
        .collect();
    assert_eq!(listed, [&want[..], &[None]].concat());
    let voices = serde_json::to_value(hub.chat_all_voices("wxid_bob").unwrap()).unwrap();
    let listed: Vec<Option<i64>> = voices["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(seconds)
        .collect();
    assert_eq!(listed, want);
}

#[test]
fn group_hint_roundtrip_and_transfer_names() {
    let (_root, hub) = common::mock_hub("chat-hint");
    assert_eq!(
        serde_json::to_value(hub.group_hint("room1@chatroom").unwrap()).unwrap(),
        json!({})
    );
    hub.set_group_hint("room1@chatroom", 9).unwrap();
    let h = hub.group_hint("room1@chatroom").unwrap();
    assert_eq!((h.count, h.source.as_deref()), (Some(9), Some("disk")));
    let t = hub
        .chat_transfer_names("room1@chatroom", "wxid_bob", "wxid_me")
        .unwrap();
    assert_eq!(t.payer_name, "Bob in room");
    // 没有群昵称的成员用联系人表中的昵称
    let t = hub
        .chat_transfer_names("room1@chatroom", "wxid_quiet", "wxid_bob")
        .unwrap();
    assert_eq!(
        (t.payer_name.as_str(), t.receiver_name.as_str()),
        ("Quiet", "Bob in room")
    );
}

#[test]
fn group_hints_follow_the_cache_path_and_take_the_old_ones_along() {
    let root = common::temp_dir("chat-hint-cache-path");
    let cache = root.join("elsewhere");
    let (_root, hub) = common::mock_hub_with("chat-hint-moved", |p| {
        p.cache_path = Some(cache.to_string_lossy().into_owned());
    });
    let file = "group_my_message_counts_wxid_me.json";
    let old = hub.context().cache_dir().join(file);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(
        &old,
        json!({ "room1@chatroom": { "messageCount": 4, "updatedAt": 1 } }).to_string(),
    )
    .unwrap();
    let h = hub.group_hint("room1@chatroom").unwrap();
    assert_eq!(h.count, Some(4), "read from the home folder's cache");

    hub.set_group_hint("room2@chatroom", 7).unwrap();
    assert!(!old.exists(), "moved into the cache folder");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(cache.join(file)).unwrap()).unwrap();
    assert_eq!(saved["room1@chatroom"]["messageCount"], 4, "{saved}");
    assert_eq!(saved["room2@chatroom"]["messageCount"], 7, "{saved}");
    assert_eq!(hub.group_hint("room1@chatroom").unwrap().count, Some(4));
}

/// `local_type` 的高 32 位不为 0 的语音：只给本地 ID 时，同样按查到的这条消息的时间、发送者和服务器 ID 读出（#1399）。
#[test]
fn a_voice_whose_type_has_high_bits_is_read_by_local_id() {
    let created = 1_700_000_200_i64;
    let (_root, hub, _f) = common::custom_hub("voice-high-bits", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(
                    6,
                    "wxid_bob",
                    created,
                    "<msg><voicemsg length=\"1000\"/></msg>",
                )
                .of_type((1 << 32) | 34)],
            )],
        );
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: created,
                local_id: 6,
                svr_id: 1_006,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
    });
    let wav = hub.voice_data("wxid_bob", "6", None, None, None).unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert!(hub
        .voice_cache_dir()
        .join(format!("wxid_bob_{created}_6.wav"))
        .exists());
}

#[test]
fn voice_messages_decode_from_silk_to_a_cached_wav() {
    let (created, server) = (1_700_000_100_i64, 9_007_199_254_740_993_i64);
    let (_root, hub, _f) = common::custom_hub("voice", |f| {
        f.session_db(&[session("wxid_bob")]);
        // 语音消息本身：`chat voice-cache` 按它的本地 ID 查出它的发送时间
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(
                    5,
                    "wxid_bob",
                    created,
                    "<msg><voicemsg length=\"1000\"/></msg>",
                )
                .of_type(34)],
            )],
        );
        // 用内置的编码器生成的真正的 SILK 流：一秒 440 Hz 的音
        let silk = weflow_silk::testenc::encode_tone(24000);
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: created,
                local_id: 5,
                svr_id: server,
                data: silk,
                index: "0",
            }],
        );
    });
    // 给出 createTime 和 serverId 这样确定的键时，不必按 localId 查找消息
    let wav = hub
        .voice_data(
            "wxid_bob",
            "5",
            Some(created),
            Some("9007199254740993"),
            Some("wxid_bob"),
        )
        .unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24000);
    let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
    assert_eq!(wav.len(), 44 + data_len);
    assert!(
        data_len > 2 * 24000 / 2,
        "roughly a second of 16-bit audio, got {data_len} bytes"
    );
    let samples: Vec<i16> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    assert!(
        samples.iter().any(|s| s.abs() > 2000),
        "decoded samples carry the tone"
    );

    // 缓存在 `<cache>/Voices/<session>_<createTime>_<localId>.wav`，下次从这里读取
    let key_file = hub.voice_cache_dir().join("wxid_bob_1700000100_5.wav");
    assert!(key_file.exists(), "{}", key_file.display());
    std::fs::write(&key_file, b"cached-wav").unwrap();
    assert_eq!(
        hub.voice_data("wxid_bob", "5", Some(created), Some("1"), None)
            .unwrap(),
        b"cached-wav"
    );

    // `chat voice-cache` 按消息的发送时间找到 WAV，没有给出时间时按本地 ID 查出（#1203）
    {
        use base64::Engine as _;
        let cached = Some(base64::engine::general_purpose::STANDARD.encode(b"cached-wav"));
        for create_time in [None, Some(created)] {
            let hit = hub
                .voice_resolve_cache("wxid_bob", "5", create_time)
                .unwrap();
            assert!(hit.has_cache, "{create_time:?}");
            assert_eq!(hit.data, cached, "{create_time:?}");
        }
        // 时间不同就是另一条消息，它的语音没有解码过
        assert!(
            !hub.voice_resolve_cache("wxid_bob", "5", Some(created + 1))
                .unwrap()
                .has_cache
        );
        // 以不带时间的键缓存的 WAV 也能找到
        let untimed = hub.voice_cache_dir().join("wxid_bob_77.wav");
        std::fs::write(&untimed, b"old-wav").unwrap();
        let cached = || hub.voice_resolve_cache("wxid_bob", "77", None).unwrap();
        assert!(cached().has_cache);
        std::fs::remove_file(&untimed).unwrap();
        assert!(!cached().has_cache);
    }
    assert!(hub.voice_data("wxid_bob", "abc", None, None, None).is_err());
    // 媒体数据库中没有的语音报错，并说明怎么办
    let missing = hub
        .voice_data(
            "wxid_bob",
            "99",
            Some(created + 500),
            Some("4242"),
            Some("wxid_bob"),
        )
        .unwrap_err();
    assert!(
        missing.message.contains("voice data not found"),
        "{}",
        missing.message
    );

    // 媒体库中没有的语音预先解码不了，不算在内
    let prepared = hub
        .voice_preload(
            "wxid_bob",
            &[json!({"localId": 9, "createTime": 1700000300, "serverId": "77"})],
        )
        .unwrap();
    assert_eq!(prepared.prepared, 0, "{prepared:?}");
}

/// 自己发的语音在媒体库中可能记在自己的名下：先按不含自己的用户名找，找不到时再连自己一起找。
/// 微信的服务器 ID 有 19 位，超出 JavaScript 能精确表示的整数，按文字传给读取层。
#[test]
fn an_own_voice_kept_under_the_own_name_is_found_in_the_second_round() {
    let (created, server) = (1_700_000_400_i64, 7_123_456_789_012_345_678_i64);
    let (_root, hub, _f) = common::custom_hub("voice-own", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(
                    7,
                    "wxid_me",
                    created,
                    "<msg><voicemsg length=\"1000\"/></msg>",
                )
                .of_type(34)],
            )],
        );
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_me",
                create_time: created,
                local_id: 7,
                svr_id: server,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
    });
    let wav = hub
        .voice_data(
            "wxid_bob",
            "7",
            Some(created),
            Some(&server.to_string()),
            Some("wxid_me"),
        )
        .unwrap();
    assert_eq!(&wav[..4], b"RIFF");
    assert!(wav.len() > 44 + 24_000, "about a second of audio");
}

/// 预先解码一批语音时，缓存中已有的不解码，同一条只算一次，没有本地 ID 或时间的跳过；
/// 会话为空或没有消息时什么也不做。
#[test]
fn preloading_counts_each_voice_already_in_the_cache_once() {
    let (_root, hub, _f) = common::custom_hub("voice-preload", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(0, &[("wxid_bob", vec![])]);
    });
    let dir = hub.voice_cache_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (id, at) in [(1, T0 + 10), (2, T0 + 20)] {
        std::fs::write(dir.join(format!("wxid_bob_{at}_{id}.wav")), b"cached").unwrap();
    }
    let messages = [
        json!({ "localId": 1, "createTime": T0 + 10, "serverId": "1001" }),
        json!({ "localId": "2", "createTime": (T0 + 20).to_string() }),
        json!({ "localId": 1, "createTime": T0 + 10 }),
        json!({ "localId": 0, "createTime": T0 + 30 }),
        json!({ "localId": 5 }),
    ];
    assert_eq!(
        hub.voice_preload("wxid_bob", &messages).unwrap().prepared,
        2
    );
    assert_eq!(hub.voice_preload(" ", &messages).unwrap().prepared, 0);
    assert_eq!(hub.voice_preload("wxid_bob", &[]).unwrap().prepared, 0);
    assert_eq!(
        std::fs::read(dir.join(format!("wxid_bob_{}_1.wav", T0 + 10))).unwrap(),
        b"cached",
        "a cached voice is left as it is"
    );
}

/// 预先解码把媒体库中的语音解成 WAV 写进缓存，并计入 `prepared`（#1453）。
/// 读取层的回答与请求一一对应：媒体库中没有的那条排在最前面，后面的语音仍写在各自的键下。
#[test]
fn preloading_decodes_voices_from_the_media_db_into_the_cache() {
    let (first, second) = (1_700_000_500_i64, 1_700_000_600_i64);
    let (_root, hub, _f) = common::custom_hub("voice-preload-decode", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(0, &[("wxid_bob", vec![])]);
        let voice = |local_id, create_time, svr_id| VoiceSpec {
            chat: "wxid_bob",
            create_time,
            local_id,
            svr_id,
            data: weflow_silk::testenc::encode_tone(24000),
            index: "0",
        };
        f.media_db(0, &[voice(5, first, 501), voice(6, second, 601)]);
    });
    let messages = [
        json!({ "localId": 9, "createTime": first - 100, "serverId": "999", "senderWxid": "wxid_bob" }),
        json!({ "localId": 5, "createTime": first, "serverId": "501", "senderWxid": "wxid_bob" }),
        json!({ "localId": "6", "createTime": second.to_string(), "serverId": 601 }),
    ];
    assert_eq!(
        hub.voice_preload("wxid_bob", &messages).unwrap().prepared,
        2
    );
    let dir = hub.voice_cache_dir();
    for (id, at) in [(5, first), (6, second)] {
        let wav = std::fs::read(dir.join(format!("wxid_bob_{at}_{id}.wav"))).unwrap();
        assert_eq!(&wav[..4], b"RIFF", "{id}");
        assert!(wav.len() > 44 + 24_000, "about a second of audio for {id}");
    }
    assert!(!dir.join(format!("wxid_bob_{}_9.wav", first - 100)).exists());
    // 再次预先解码时都已在缓存中
    assert_eq!(
        hub.voice_preload("wxid_bob", &messages[1..])
            .unwrap()
            .prepared,
        2
    );
}

#[test]
fn parsed_pages_keep_the_cursors_and_parse_each_kind() {
    let (_root, hub, _f) = common::custom_hub("parsed", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0 + 10, "hello"),
                    image(2, 20, MD5_A),
                    MsgSpec::text(
                        3,
                        "wxid_bob",
                        T0 + 30,
                        "<msg><appmsg><title>Trip plan.pdf</title><type>6</type>\
                         <appattach><totallen>2048</totallen><fileext>pdf</fileext></appattach></appmsg></msg>",
                    )
                    .of_type(49),
                ],
            )],
        );
    });
    let raw = rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, None, None)
            .unwrap(),
    );
    let parsed = parsed_page(&hub, "wxid_bob", 10);
    let rows = parsed.as_array().unwrap();
    assert_eq!(rows.len(), 3);
    // 行相同，最新的在前，每行带着对应的数据库行的游标
    for (p, r) in rows.iter().zip(raw.as_array().unwrap()) {
        assert_eq!(p["_cursor"], r["_cursor"]);
        assert_eq!(p["localId"], r["localId"]);
    }
    assert_eq!(rows[0]["localType"], 49);
    assert_eq!(rows[0]["fileName"], "Trip plan.pdf");
    assert_eq!(rows[0]["fileSize"], 2048);
    assert_eq!(rows[1]["localType"], 3);
    assert_eq!(rows[1]["imageMd5"], MD5_A);
    assert_eq!(rows[2]["parsedContent"], "hello");
    assert_eq!(rows[2]["senderUsername"], "wxid_bob");
    // 从解析过的行的游标读下一页
    let older = rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, rows[1]["_cursor"].as_str(), None)
            .unwrap(),
    );
    assert_eq!(older.as_array().unwrap().len(), 1);
}

/// 视频文件以行的 `packed_info_data` 中写的名字命名：取其中长 32 的一段十六进制（写成小写），没有时取长 16～64 的一段；
/// `packed_info_data` 里没有这样的名字，或者行里没有这一列时，用 XML 中的 MD5。
#[test]
fn a_video_is_named_by_the_token_in_its_packed_info() {
    let token = "0123456789ABCDEF0123456789abcdef";
    // 与微信写的一样是 protobuf：外层一个字段，里面是文件名
    let packed = |name: &[u8]| {
        let mut b = vec![0x0a, u8::try_from(name.len() + 2).unwrap(), 0x0a];
        b.push(u8::try_from(name.len()).unwrap());
        b.extend_from_slice(name);
        b.extend_from_slice(&[0x10, 0x01]);
        b
    };
    let video = |local_id: i64, packed_info: Option<Vec<u8>>| {
        let m = MsgSpec::text(
            local_id,
            "wxid_bob",
            T0 + local_id,
            "<msg><videomsg md5=\"AABBCCDDEEFF00112233445566778899\" playlength=\"3\"/></msg>",
        )
        .of_type(43);
        match packed_info {
            Some(p) => m.with_packed_info(&p),
            None => m,
        }
    };
    let longer = packed(b"fedcba9876543210fedcba9876543210fedcba98");
    let (_root, hub, _f) = common::custom_hub("video-packed", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    video(1, Some(packed(token.as_bytes()))),
                    video(2, Some([longer.clone(), packed(token.as_bytes())].concat())),
                    video(3, Some(packed(b"00112233445566778899"))),
                    video(4, Some(packed(b"thumb.jpg"))),
                    video(5, None),
                ],
            )],
        );
    });
    let page = parsed_page(&hub, "wxid_bob", 10);
    let named: Vec<(i64, &str)> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["localId"].as_i64().unwrap(),
                m["videoMd5"].as_str().unwrap(),
            )
        })
        .collect();
    let from_xml = "aabbccddeeff00112233445566778899";
    assert_eq!(
        named,
        [
            (5, from_xml),
            (4, from_xml),
            (3, "00112233445566778899"),
            (2, "0123456789abcdef0123456789abcdef"),
            (1, "0123456789abcdef0123456789abcdef"),
        ]
    );
}

/// 语音在微信里「转文字」转出的文字（行的 `packed_info_data`）由聊天窗口和 `chat voice-messages` 给出（#1716）；
/// 没有转过文字的语音，以及带着同样字节的其他消息，没有这个字段。
#[test]
fn a_transcribed_voice_gives_its_text_in_the_window_and_the_voice_list() {
    let voice = |local_id: i64| {
        MsgSpec::text(
            local_id,
            "wxid_bob",
            T0 + local_id,
            "<msg><voicemsg voicelength=\"3000\"/></msg>",
        )
        .of_type(34)
    };
    let (_root, hub, _f) = common::custom_hub("voice-transcript", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    voice(1).with_voice_transcript("明天见"),
                    voice(2),
                    MsgSpec::text(3, "wxid_bob", T0 + 3, "hello").with_voice_transcript("不是语音"),
                ],
            )],
        );
    });
    let page = parsed_page(&hub, "wxid_bob", 10);
    let said: Vec<(i64, Option<&str>)> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["localId"].as_i64().unwrap(),
                m["voiceTranscript"].as_str(),
            )
        })
        .collect();
    assert_eq!(said, [(3, None), (2, None), (1, Some("明天见"))]);
    assert_eq!(page[2]["parsedContent"], "[语音消息]");

    let voices = serde_json::json!(hub.chat_all_voices("wxid_bob").unwrap());
    let listed: Vec<(i64, Option<&str>)> = voices["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["localId"].as_i64().unwrap(),
                m["voiceTranscript"].as_str(),
            )
        })
        .collect();
    assert_eq!(listed, [(2, None), (1, Some("明天见"))]);
}

/// 搜索按语音在微信里转出的文字找到它，解析后的结果带着这段文字；语音的 XML 和其他消息里同样的字节不算（#1719）。
#[test]
fn a_search_finds_a_voice_by_its_transcript() {
    let voice = |local_id: i64| {
        MsgSpec::text(
            local_id,
            "wxid_bob",
            T0 + local_id,
            "<msg><voicemsg voicelength=\"3000\" fromusername=\"明天\"/></msg>",
        )
        .of_type(34)
    };
    let (_root, hub, _f) = common::custom_hub("voice-search", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    voice(1).with_voice_transcript("明天见"),
                    voice(2),
                    MsgSpec::text(3, "wxid_bob", T0 + 3, "hello").with_voice_transcript("明天见"),
                ],
            )],
        );
    });
    for session in [Some("wxid_bob"), None] {
        let found = hub.search("明天", session, 10, 0, 0, 0).unwrap();
        let parsed = json!(hub.parsed_hits(found));
        let hits: Vec<(i64, &str)> = parsed
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["localId"].as_i64().unwrap(),
                    m["voiceTranscript"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(hits, [(1, "明天见")], "in {session:?}");
    }
}

/// 行的 `create_time` 为 0 时（微信有时不填），发送时间取 `sort_seq`：聊天窗口和导出给出同一个时间，
/// 消息也按它排在会话中。
#[test]
fn a_message_without_a_send_time_takes_it_from_its_sort_seq() {
    let (root, hub, _f) = common::custom_hub("no-create-time", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0 + 10, "first"),
                    MsgSpec::text(2, "wxid_bob", 0, "untimed").with_sort_seq((T0 + 20) * 1000 + 1),
                    MsgSpec::text(3, "wxid_bob", T0 + 30, "last"),
                ],
            )],
        );
    });
    let page = parsed_page(&hub, "wxid_bob", 10);
    let shown: Vec<(&str, i64)> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["parsedContent"].as_str().unwrap(),
                m["createTime"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [("last", T0 + 30), ("untimed", T0 + 20), ("first", T0 + 10)]
    );
    let out = root.join("bob.json");
    let request = weflow_core::services::MessageExportRequest {
        session_id: "wxid_bob".into(),
        format: "chatlab".into(),
        start: None,
        end: None,
        sender: None,
        display_pref: weflow_core::export_msg::names::DisplayPref::Remark,
        excel_compact: false,
    };
    hub.export_messages(&request, &out).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    let exported: Vec<(&str, i64)> = doc["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["content"].as_str().unwrap(),
                m["timestamp"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        exported,
        [("first", T0 + 10), ("untimed", T0 + 20), ("last", T0 + 30)]
    );
}

/// 不带 `parsed` 时读取回答的类型化的行（#492）。
fn rows_json(rows: Vec<weflow_native::msg_row::MsgRow>) -> serde_json::Value {
    serde_json::json!(rows
        .into_iter()
        .map(weflow_core::contract::MessageRow::from)
        .collect::<Vec<_>>())
}

/// 会话最新的一页，与 `chat messages --parsed` 的回答相同。
fn parsed_page(
    hub: &weflow_core::services::ServiceHub,
    session: &str,
    limit: i32,
) -> serde_json::Value {
    let rows = hub
        .message_page_rows(session, limit, 0, None, None)
        .unwrap();
    serde_json::json!(hub.parsed_rows(rows, session))
}

/// 一页中每行的（`local_id`，数据库）。
fn places(page: &serde_json::Value) -> Vec<(i64, String)> {
    page.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["localId"].as_i64().unwrap(),
                format!("message_{}", r["shard"]),
            )
        })
        .collect()
}

fn cursor_of(page: &serde_json::Value, i: usize) -> String {
    page[i]["_cursor"].as_str().unwrap().to_string()
}

#[test]
fn pages_from_a_cursor_follow_the_offset_order() {
    let (_root, hub, _f) = common::custom_hub("cursor", |f| {
        f.session_db(&[session("wxid_bob")]);
        let msg = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, &format!("m{id}"));
        f.message_shard(
            0,
            &[("wxid_bob", (1..=12).map(|i| msg(i, T0 + i * 10)).collect())],
        );
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![
                    // 排序键与第一个数据库的消息 5 完全相同
                    msg(5, T0 + 50),
                    msg(13, T0 + 130),
                    // 没有 `sort_seq`：排序键为 `create_time * 1000`
                    msg(14, T0 + 140).with_sort_seq(0),
                    msg(15, T0 + 135).with_sort_seq(0),
                    msg(16, T0 + 160),
                    msg(17, T0 + 170).with_sort_seq((T0 + 170) * 1000 + 1),
                ],
            )],
        );
    });
    let page = |limit: i32, offset: i32, before: Option<&str>, after: Option<&str>| {
        rows_json(
            hub.message_page_rows("wxid_bob", limit, offset, before, after)
                .unwrap(),
        )
    };
    let all = page(0, 0, None, None);
    let order = places(&all);
    assert_eq!(order.len(), 18);
    // 排序键相同时，第一个数据库的消息在前
    let fives: Vec<usize> = (0..order.len()).filter(|i| order[*i].0 == 5).collect();
    assert_eq!(fives.len(), 2);
    assert_eq!(
        (&order[fives[0]].1[..], &order[fives[1]].1[..]),
        ("message_0", "message_1")
    );

    // 从第一页往旧翻，每次 4 条，按顺序列出每条消息各一次
    let mut walked = places(&page(4, 0, None, None));
    let mut last = page(4, 0, None, None);
    loop {
        let next = page(
            4,
            0,
            Some(&cursor_of(&last, 3.min(last.as_array().unwrap().len() - 1))),
            None,
        );
        if next.as_array().unwrap().is_empty() {
            break;
        }
        walked.extend(places(&next));
        last = next;
    }
    assert_eq!(walked, order);

    // 也从最旧的一条往新翻，每次 4 条，每页最新的在前
    let mut forward: Vec<(i64, String)> = Vec::new();
    let mut from = cursor_of(&all, order.len() - 1);
    loop {
        let next = page(4, 0, None, Some(&from));
        let got = places(&next);
        if got.is_empty() {
            break;
        }
        forward.splice(0..0, got);
        from = cursor_of(&next, 0);
    }
    assert_eq!(forward[..], order[..order.len() - 1]);

    // 从游标读的一页与同一偏移量的一页相同
    for at in [1, 4, 8, 11, 15] {
        assert_eq!(
            places(&page(5, 0, Some(&cursor_of(&all, at - 1)), None)),
            places(&page(5, i32::try_from(at).unwrap(), None, None)),
            "after row {at}"
        );
    }
    // 每行都有游标，最新一页（不带游标和偏移量的 `chat messages`）的行也有
    assert!(page(2, 0, None, None)[1]["_cursor"].is_string());
    let err = hub
        .message_page_rows("wxid_bob", 2, 0, Some("1.2.3"), None)
        .unwrap_err();
    assert_eq!(err.code, "invalid_arguments");
}

#[test]
fn a_message_looked_up_parsed_is_the_one_of_its_page() {
    // 媒体列表只知道消息的本地 ID 和时间；从那里打开消息需要它所在页的 `_cursor`（#200）
    let (_root, hub, _f) = common::custom_hub("lookup-parsed", |f| {
        f.session_db(&[session("wxid_bob")]);
        let msg = |id: i64, at: i64, text: &str| MsgSpec::text(id, "wxid_bob", at, text);
        f.message_shard(
            0,
            &[("wxid_bob", vec![msg(1, T0, "one"), msg(2, T0 + 10, "two")])],
        );
        f.message_shard(1, &[("wxid_bob", vec![msg(2, T0 + 20, "other two")])]);
    });
    let page = parsed_page(&hub, "wxid_bob", 10);
    let in_page = |text: &str| {
        page.as_array()
            .unwrap()
            .iter()
            .find(|m| m["parsedContent"] == text)
            .unwrap()
            .clone()
    };
    for (at, text) in [(T0 + 10, "two"), (T0 + 20, "other two")] {
        let found = serde_json::json!(hub.parsed_lookup(
            hub.chat_message_by_id("wxid_bob", 2, Some(at)).unwrap(),
            "wxid_bob"
        ));
        assert_eq!(found, in_page(text), "{text}");
        assert!(found["_cursor"].is_string());
    }
    assert!(hub.chat_message_by_id("wxid_bob", 9999, None).is_err());
}

#[test]
fn a_page_since_a_time_follows_the_chat_order_where_it_is_off_the_send_time() {
    // 微信按 `sort_seq` 排列聊天，它是毫秒级的发送时间再加一点；
    // 一条消息的位置可能与它自己的发送时间相差一两秒（#242）
    let t = T0 + 100;
    let (_root, hub, _f) = common::custom_hub("since-drift", |f| {
        f.session_db(&[session("wxid_bob")]);
        let msg = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, &format!("m{id}"));
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    msg(1, t - 10),
                    // 在 t 之前发送，排在 t 之后
                    msg(2, t - 1).with_sort_seq(t * 1000 + 1),
                    // 在 t 发送，排在 t 之前
                    msg(3, t).with_sort_seq(t * 1000 - 1),
                    msg(4, t + 10),
                ],
            )],
        );
        f.message_shard(1, &[("wxid_bob", vec![msg(5, t + 20), msg(6, t - 20)])]);
    });
    let ids = |page: &serde_json::Value| -> Vec<i64> {
        page.as_array()
            .unwrap()
            .iter()
            .map(|r| r["localId"].as_i64().unwrap())
            .collect()
    };
    let newest_first = ids(&rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, None, None)
            .unwrap(),
    ));
    assert_eq!(newest_first, vec![5, 4, 2, 3, 1, 6], "the chat order");
    // 这一页从 t 在这个顺序中的位置开始：最早的一条是 2，3 在聊天顺序中紧挨在 2 之前
    let since = rows_json(hub.message_page_since("wxid_bob", 10, t).unwrap());
    assert_eq!(ids(&since), vec![5, 4, 2]);
    // 往两个方向翻的页与它首尾相接，不缺不重，每页很小时也一样
    let mut seen = ids(&since);
    let mut cursor = since[2]["_cursor"].as_str().unwrap().to_string();
    loop {
        let older = rows_json(
            hub.message_page_rows("wxid_bob", 1, 0, Some(&cursor), None)
                .unwrap(),
        );
        let Some(last) = older.as_array().unwrap().last() else {
            break;
        };
        cursor = last["_cursor"].as_str().unwrap().to_string();
        seen.extend(ids(&older));
    }
    assert_eq!(seen, newest_first);
    let small = rows_json(hub.message_page_since("wxid_bob", 1, t).unwrap());
    assert_eq!(ids(&small), vec![2]);
    let newer = rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, None, small[0]["_cursor"].as_str())
            .unwrap(),
    );
    assert_eq!(ids(&newer), vec![5, 4]);
    // 时刻正好落在某条消息的位置上时，这条消息是这一页最早的一条
    assert_eq!(
        ids(&rows_json(
            hub.message_page_since("wxid_bob", 1, t + 10).unwrap()
        )),
        vec![4]
    );
    // CLI 和命令 API 共用的读取给出同一页，带 `parsed` 时是聊天窗口的样子
    let read = |parsed: bool| {
        weflow_core::reads::Read::ChatMessages(weflow_core::reads::MessagePage {
            session_id: "wxid_bob".into(),
            limit: 10,
            offset: 0,
            before: None,
            after: None,
            since: Some(t),
            parsed,
        })
        .run(&hub)
        .unwrap()
    };
    assert_eq!(ids(&read(false)), vec![5, 4, 2]);
    let parsed = read(true);
    assert_eq!(ids(&parsed), vec![5, 4, 2]);
    assert_eq!(parsed[2]["parsedContent"], "m2");
}

/// 聊天窗口对人的称呼：在群里先用群昵称，没有群昵称时与在私聊中一样依次用备注、昵称、微信号；
/// 会话自己的用户名指会话本身。没有别的名字的用户名不列出，账号没有配置好时什么也不列出。
#[test]
fn names_in_a_chat_prefer_the_group_nickname() {
    let (_root, hub) = common::mock_hub("names-in-chat");
    let wanted: Vec<String> = ["wxid_bob", "wxid_quiet", "room1@chatroom", "wxid_nobody"]
        .map(String::from)
        .into();
    let named = |session: Option<&str>| {
        let mut names: Vec<(String, String)> =
            hub.names_in_chat(session, &wanted).into_iter().collect();
        names.sort();
        names
    };
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(u, n)| (u.to_string(), n.to_string()))
            .collect()
    };
    assert_eq!(
        named(Some("room1@chatroom")),
        pairs(&[
            ("room1@chatroom", "Project Room"),
            ("wxid_bob", "Bob in room"),
            ("wxid_quiet", "Quiet"),
        ])
    );
    let elsewhere = pairs(&[
        ("room1@chatroom", "Project Room"),
        ("wxid_bob", "Bobby"),
        ("wxid_quiet", "Quiet"),
    ]);
    assert_eq!(named(None), elsewhere);
    assert_eq!(named(Some("wxid_bob")), elsewhere);
    let root = common::temp_dir("names-unconfigured");
    let unconfigured = weflow_core::services::ServiceHub::new(
        weflow_core::config::AppContext {
            home_dir: root.join("home"),
            config_path: root.join("home/config.json"),
            version: "test".into(),
        },
        weflow_core::config::ConfigStore::default(),
    );
    assert!(unconfigured.names_in_chat(None, &wanted).is_empty());
}

/// 最新的几条消息从旧到新排列。私聊里只留对方和自己发的消息，发送者是第三个人的（如别人在私聊里拍了拍）不留；
/// 全是这种消息时都留下。`sort_seq` 相同的消息按发送时间排。
#[test]
fn the_latest_messages_are_the_two_sides_of_a_private_chat_oldest_first() {
    let seq = (T0 + 100) * 1000;
    let (_root, hub, _f) = common::custom_hub("latest-messages", |f| {
        f.session_db(&[session("wxid_bob"), session("wxid_ann")]);
        f.message_shard(
            0,
            &[
                (
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0 + 10, "早"),
                        MsgSpec::text(2, "wxid_me", T0 + 20, "早上好"),
                        MsgSpec::text(3, "wxid_carol", T0 + 30, "Carol 的消息"),
                        MsgSpec::text(5, "wxid_bob", T0 + 101, "后到").with_sort_seq(seq),
                        MsgSpec::text(4, "wxid_bob", T0 + 100, "先到").with_sort_seq(seq),
                    ],
                ),
                (
                    "wxid_ann",
                    vec![MsgSpec::text(1, "wxid_carol", T0, "只有别人的消息")],
                ),
            ],
        );
    });
    let texts = |session: &str, limit: usize| -> Vec<String> {
        hub.chat_latest_messages(session, limit)
            .unwrap()
            .into_iter()
            .map(|m| m.parsed_content)
            .collect()
    };
    assert_eq!(texts("wxid_bob", 10), ["早", "早上好", "先到", "后到"]);
    assert_eq!(texts("wxid_bob", 2), ["先到", "后到"]);
    assert_eq!(texts("wxid_ann", 10), ["只有别人的消息"]);
}

#[test]
fn a_page_since_a_time_starts_at_its_first_message_and_hits_page_from_theirs() {
    let (_root, hub, _f) = common::custom_hub("since", |f| {
        f.session_db(&[session("wxid_bob")]);
        let msg = |id: i64, at: i64, text: &str| MsgSpec::text(id, "wxid_bob", at, text);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                (1..=8)
                    .map(|i| msg(i, T0 + i * 10, &format!("m{i}")))
                    .collect(),
            )],
        );
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![
                    // 一条与第一个数据库的消息 4 同一秒，另一条没有 `sort_seq`
                    msg(9, T0 + 40, "m9 trip"),
                    msg(10, T0 + 55, "m10 trip").with_sort_seq(0),
                ],
            )],
        );
    });
    let ids = |page: &serde_json::Value| -> Vec<i64> {
        page.as_array()
            .unwrap()
            .iter()
            .map(|r| r["localId"].as_i64().unwrap())
            .collect()
    };
    // 在 T0 + 40 及之后发送的最早几条，最新的在前：那一秒的两条和其后的两条
    let since = rows_json(hub.message_page_since("wxid_bob", 4, T0 + 40).unwrap());
    assert_eq!(ids(&since), vec![10, 5, 9, 4]);
    // 落在两条消息之间时，后一条是这一页最早的一条
    assert_eq!(
        ids(&rows_json(
            hub.message_page_since("wxid_bob", 2, T0 + 51).unwrap()
        )),
        vec![6, 10]
    );
    // 在最后一条之后时为空，在第一条之前时是最旧的一条
    assert!(ids(&rows_json(
        hub.message_page_since("wxid_bob", 5, T0 + 81).unwrap()
    ))
    .is_empty());
    assert_eq!(
        ids(&rows_json(
            hub.message_page_since("wxid_bob", 1, T0).unwrap()
        )),
        vec![1]
    );
    // 从这一页自己的游标往两个方向翻页
    let older = rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, since[3]["_cursor"].as_str(), None)
            .unwrap(),
    );
    assert_eq!(ids(&older), vec![3, 2, 1]);
    let newer = rows_json(
        hub.message_page_rows("wxid_bob", 10, 0, None, since[0]["_cursor"].as_str())
            .unwrap(),
    );
    assert_eq!(ids(&newer), vec![8, 7, 6]);

    // 搜索结果带着消息的游标和所在会话，解析与否都一样
    let found = hub.search("trip", Some("wxid_bob"), 10, 0, 0, 0).unwrap();
    let hits = json!(found
        .iter()
        .cloned()
        .map(weflow_core::contract::SearchHit::from)
        .collect::<Vec<_>>());
    assert_eq!(ids(&hits), vec![10, 9]);
    let parsed = json!(hub.parsed_hits(found));
    for (p, h) in parsed
        .as_array()
        .unwrap()
        .iter()
        .zip(hits.as_array().unwrap())
    {
        assert!(h["_cursor"].is_string());
        assert_eq!(h["_session_id"], "wxid_bob");
        assert_eq!(p["_cursor"], h["_cursor"]);
        assert_eq!(p["_session_id"], "wxid_bob");
    }
    assert_eq!(parsed[1]["parsedContent"], "m9 trip");
    // 一条搜索结果前后的消息：从它的游标往旧翻，也往新翻
    let around = rows_json(
        hub.message_page_rows("wxid_bob", 2, 0, None, hits[1]["_cursor"].as_str())
            .unwrap(),
    );
    assert_eq!(ids(&around), vec![10, 5]);
}

// ── 搜索的结果不随机器的快慢变化（#1543）──

/// 群里最旧的一条是微信的索引没有收录的链接，其余是收录了的压缩文字，它们不含要找的词。
/// 从最新的消息往旧读到最旧的这条要解压很多文字，耗时超过旧的 15 毫秒预算，但行数在预算以内。
#[test]
fn a_search_finds_the_same_messages_however_slow_the_machine_is() {
    const ROOM: &str = "room1@chatroom";
    const LINK: i64 = (4 << 32) | 49;
    let (_root, hub, _f) = common::custom_hub("chat-search-slow", |f| {
        f.session_db(&[session(ROOM)]);
        let mut messages = vec![MsgSpec::text(
            1,
            "wxid_alice",
            T0,
            "wxid_alice:\n<msg><appmsg><title>好好看</title><type>5</type></appmsg></msg>",
        )
        .of_type(LINK)];
        let mut indexed = Vec::new();
        let mut x = 1u64;
        for i in 2..=1900 {
            let mut text = String::new();
            for _ in 0..750 {
                // 随机的十六进制文字：压缩后约剩一半，解压要花时间
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                text.push_str(&format!("{x:016x}"));
            }
            messages.push(
                MsgSpec::text(i, "wxid_alice", T0 + i, &format!("wxid_alice:\n{text}"))
                    .compressed(),
            );
            indexed.push(FtsSpec {
                text: format!("text {i}"),
                local_id: i,
                sort_seq: (T0 + i) * 1000,
                local_type: 1,
                session: ROOM,
                create_time: T0 + i,
            });
        }
        f.message_shard(0, &[(ROOM, messages)]);
        f.message_fts_db(&[indexed]);
    });
    let found = hub.search("好好看", Some(ROOM), 10, 0, 0, 0).unwrap();
    let ids: Vec<i64> = found.iter().map(|hit| hit.row.local_id).collect();
    assert_eq!(ids, [1]);
}

// ── 用不了的输入报用法错误（#1047）──

fn refused(err: &weflow_core::error::AppError, said: &str) {
    assert_eq!(
        (err.code.as_str(), err.exit_code),
        ("invalid_arguments", 2),
        "{}",
        err.message
    );
    assert!(err.message.contains(said), "{}", err.message);
}

fn not_found(err: &weflow_core::error::AppError) {
    assert_eq!(
        err.details.as_ref().map(|d| &d["failureKind"]),
        Some(&json!("not_found")),
        "{}",
        err.message
    );
}

#[test]
fn a_server_id_that_is_not_a_number_is_a_usage_error() {
    let (_root, hub) = common::mock_hub("c-server-id");
    for bad in ["abc", "12x", "", " ", "1.5", "99999999999999999999"] {
        let err = hub.chat_message_by_server_id("wxid_bob", bad).unwrap_err();
        refused(&err, "invalid server id");
    }
    // 是数字但没有对应的消息时报 `not_found`
    not_found(&hub.chat_message_by_server_id("wxid_bob", "77").unwrap_err());
}

#[test]
fn the_media_of_a_message_of_another_kind_is_a_usage_error() {
    use weflow_core::services::ImageVariant;
    let (_root, hub, _f) = common::custom_hub("c-not-media", |f| {
        f.session_db(&[session("wxid_bob")]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "hello"),
                    // 没有指明文件的图片
                    MsgSpec::text(2, "wxid_bob", T0 + 1, "<msg><img/></msg>").of_type(3),
                ],
            )],
        );
    });
    for variant in [
        ImageVariant::Best,
        ImageVariant::Thumb,
        ImageVariant::Normal,
        ImageVariant::Hd,
    ] {
        let err = hub
            .image_variant_for_message("wxid_bob", "1", None, variant)
            .unwrap_err();
        refused(&err, "the message is not an image");
    }
    let err = hub
        .image_info_for_message("wxid_bob", "1", None)
        .unwrap_err();
    refused(&err, "the message is not an image");
    let err = hub
        .voice_data("wxid_bob", "1", None, None, None)
        .unwrap_err();
    refused(&err, "the message is not a voice message");

    // 没有指明文件的图片仍报处理中的错误（`runtime_error`），不是用法错误
    let err = hub
        .image_info_for_message("wxid_bob", "2", None)
        .unwrap_err();
    assert_eq!(err.code, "runtime_error", "{}", err.message);
    assert!(err.message.contains("md5"), "{}", err.message);
    // 不存在的消息报 `not_found`，不论按哪种媒体请求
    not_found(
        &hub.image_info_for_message("wxid_bob", "99", None)
            .unwrap_err(),
    );
    not_found(
        &hub.voice_data("wxid_bob", "99", None, None, None)
            .unwrap_err(),
    );
}

#[test]
fn an_unknown_media_type_is_a_usage_error() {
    let (_root, hub) = common::mock_hub("c-types");
    for types in [
        vec!["bogus"],
        vec!["image", "vedio"],
        vec!["images"],
        vec![""],
        vec!["Image"],
    ] {
        let q = ResourceQuery {
            types: types.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        refused(
            &hub.chat_resources(&q).unwrap_err(),
            "unknown resource type",
        );
    }
    for types in [
        vec![],
        vec!["image"],
        vec!["image", "video", "voice", "file"],
    ] {
        let q = ResourceQuery {
            types: types.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        assert!(hub.chat_resources(&q).is_ok(), "{types:?}");
    }

    for bad in ["bogus", "images", "", "voice", "Image"] {
        let err = hub.chat_media_stream(None, bad, 0, 0, 10, 0).unwrap_err();
        refused(&err, "unknown media type");
    }
    for kind in ["image", "video", "all"] {
        hub.chat_media_stream(None, kind, 0, 0, 10, 0).unwrap();
    }
}

/// 负的偏移量读第一页，与数据库层的处理一致，下一页接在这一页之后。
#[test]
fn a_negative_media_stream_offset_is_the_first_page() {
    let (_root, hub) = common::mock_hub("c-media-offset");
    let first = hub.chat_media_stream(None, "all", 0, 0, 10, 0).unwrap();
    // 会话取自会话表：标准账号的图片和视频只有 bob 发的一张图片
    let sessions: Vec<&str> = first.items.iter().map(|i| i.session_id.as_str()).collect();
    assert_eq!(sessions, ["wxid_bob"]);
    let negative = hub.chat_media_stream(None, "all", 0, 0, 10, -5).unwrap();
    assert_eq!(negative.items.len(), first.items.len());
    assert_eq!(negative.next_offset, first.next_offset);
}

/// 没有 `sort_seq`（null 或 0）的消息按发送时间排，最新的消息和某一时刻之后的消息都与聊天窗口的顺序相同（#1558）。
#[test]
fn messages_without_a_sort_seq_are_placed_by_their_send_time() {
    let msg = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
    let seq = |at: i64| at * 1000;
    let sequenced = |id: i64, at: i64| msg(id, at).with_sort_seq(seq(at) + 1);
    let null = |id: i64, at: i64| msg(id, at).without_sort_seq();
    let zero = |id: i64, at: i64| msg(id, at).with_sort_seq(0);
    // `sort_seq` 与时间不一致的两条之间夹着一条没有 `sort_seq` 的：两两比较时间和 `sort_seq` 会成环
    let around = |middle: MsgSpec| {
        vec![
            msg(1, T0 + 10).with_sort_seq(seq(T0) + 1),
            middle,
            msg(3, T0 + 1).with_sort_seq(seq(T0) + 2),
        ]
    };
    let cases = [
        (
            "null, later",
            vec![sequenced(1, T0 + 1), null(2, T0 + 2)],
            vec![1, 2],
        ),
        (
            "0, later",
            vec![sequenced(1, T0 + 1), zero(2, T0 + 2)],
            vec![1, 2],
        ),
        (
            "null, earlier",
            vec![sequenced(1, T0 + 2), null(2, T0 + 1)],
            vec![2, 1],
        ),
        (
            "0, earlier",
            vec![sequenced(1, T0 + 2), zero(2, T0 + 1)],
            vec![2, 1],
        ),
        ("null, cycle", around(null(2, T0 + 5)), vec![1, 3, 2]),
        ("0, cycle", around(zero(2, T0 + 5)), vec![1, 3, 2]),
        (
            "null and 0",
            vec![
                null(1, T0 + 4),
                zero(2, T0 + 3),
                null(3, T0 + 2),
                zero(4, T0 + 1),
            ],
            vec![4, 3, 2, 1],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, messages, want) in cases {
        let (_root, hub, _f) = common::custom_hub("no-sort-seq", |f| {
            f.session_db(&[session("wxid_bob")]);
            f.message_shard(0, &[("wxid_bob", messages)]);
        });
        let window: Vec<i64> = hub
            .messages("wxid_bob", 10, 0)
            .unwrap()
            .iter()
            .rev()
            .map(|r| r.local_id)
            .collect();
        assert_eq!(window, want, "{name}");
        for (read, got) in [
            ("latest", hub.chat_latest_messages("wxid_bob", 10)),
            ("new", hub.chat_new_messages("wxid_bob", T0, 10)),
        ] {
            let got: Vec<i64> = got.unwrap().iter().map(|m| m.local_id).collect();
            if got != want {
                wrong.push(format!("{name}, {read}: {got:?}, not {want:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
