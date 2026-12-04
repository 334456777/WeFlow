//! 会话的消息分布在几个消息库中、其中有的库缺少要用的表或列时（#1643）：统计、会话列表、推送等用别的库里的消息，
//! 缺少的登记为未识别项、由 `db check` 报告；`chat messages`、导出等报错。消息库读不出来（损坏）时都报错。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{json, Value};
use weflow_core::error::AppResult;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{MessageExportRequest, ServiceHub};
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, TestDir, T0};

const BOB: &str = "wxid_bob";
const ME: &str = "wxid_me";
const ROOM: &str = "room1@chatroom";
/// 公众号：会话表里没有它，它的时间和未读数由消息得出。
const NEWS: &str = "gh_news";

/// 测试开始的时间（Unix 秒）：各个账号里刚发的文章时间相同。
static START: LazyLock<i64> = LazyLock::new(|| chrono::Utc::now().timestamp());

/// 消息库里可能缺少的：一张表，以及消息表的列。`upload_status` 是读取用不到的列。
const ITEMS: [&str; 12] = [
    "Name2Id",
    "server_id",
    "local_type",
    "sort_seq",
    "real_sender_id",
    "create_time",
    "status",
    "source",
    "message_content",
    "compress_content",
    "packed_info_data",
    "upload_status",
];
/// 由消息的时间得出的统计要用的。
const TIMES: &[&str] = &["create_time"];
/// 按类型和发送者的统计要用的。
const COUNTS: &[&str] = &["Name2Id", "local_type", "real_sender_id", "create_time"];
/// 按发送者的统计要用的。
const SENDERS: &[&str] = &["Name2Id", "real_sender_id", "create_time"];
/// 读出整条消息要用的。
const ROWS: &[&str] = ITEMS.split_at(11).0;

/// 账号的第 `n` 个消息库（`message_<n>` 和 `biz_message_<n>`）的样子。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shard {
    Whole,
    /// 缺少其中一项。
    Lacking(&'static str),
    /// 没有这个库。
    Absent,
    /// 读不出来。
    Damaged,
}

/// 第 `n` 个消息库中各会话的消息：两个库的消息相隔一年多，本地 ID 重叠；最后一条是语音，本地 ID 是 `10 + n`。
fn chats(n: usize) -> Vec<(&'static str, Vec<MsgSpec>)> {
    let shard = i64::try_from(n).unwrap();
    let start = T0 + shard * 400 * 86_400;
    let text = |id, from| MsgSpec::text(id, from, start + id, "hello");
    let voice = MsgSpec::text(10 + shard, BOB, start + 20, "<msg><voicemsg/></msg>").of_type(34);
    let mut bob = vec![text(1, BOB), text(2, ME), voice];
    let mut room = vec![text(1, BOB), text(2, ME)];
    // 第二个库的消息多一条
    if n > 0 {
        bob.push(MsgSpec::text(30, BOB, start + 30, "more"));
        room.push(text(3, "wxid_amy"));
    }
    vec![(BOB, bob), (ROOM, room)]
}

/// 第 `n` 个公众号的消息库：第二个库里的一条是刚发的，算作未读。
fn news(n: usize) -> Vec<(&'static str, Vec<MsgSpec>)> {
    let at = [T0, *START - 60][n];
    let article = MsgSpec::text(1, NEWS, at, "an article");
    vec![(NEWS, vec![article])]
}

/// 有两组消息库、各是 `shards` 那样的账号。
fn account(f: &Fixture, shards: [Shard; 2]) {
    let session = |username| SessionSpec {
        username,
        last_timestamp: T0 + 500 * 86_400,
        last_msg_type: 1,
        ..Default::default()
    };
    f.session_db(&[BOB, ROOM].map(session));
    f.contact_db(
        &[
            ContactSpec::new(ME, 1, "Me"),
            ContactSpec::new(BOB, 1, "Bob"),
            ContactSpec::new("wxid_amy", 1, "Amy"),
            ContactSpec::new(ROOM, 2, "Room"),
            ContactSpec::new(NEWS, 1, "News"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: BOB,
            members: &[(ME, ""), (BOB, ""), ("wxid_amy", "")],
        }],
    );
    for (n, shard) in shards.into_iter().enumerate() {
        if shard == Shard::Absent {
            continue;
        }
        let missing: &[&str] = match &shard {
            Shard::Lacking(item) => std::slice::from_ref(item),
            _ => &[],
        };
        let number = u32::try_from(n).unwrap();
        f.message_shard_lacking(number, &chats(n), missing);
        f.biz_message_db_lacking(number, &news(n), missing);
        if shard == Shard::Damaged {
            for db in ["message", "biz_message"] {
                common::damage(f, &format!("message/{db}_{n}.db"));
            }
        }
    }
}

/// 账号 [`account`] 的 hub；两条语音都解码过，缓存的文件名里有消息的发送时间。
fn hub(tag: &str, shards: [Shard; 2]) -> (TestDir, ServiceHub) {
    let (root, hub, _f) = common::custom_hub(&format!("partial-{tag}"), |f| account(f, shards));
    std::fs::create_dir_all(hub.voice_cache_dir()).unwrap();
    for (n, at) in [(0, T0 + 20), (1, T0 + 400 * 86_400 + 20)] {
        let file = format!("{BOB}_{at}_{}.wav", 10 + n);
        std::fs::write(hub.voice_cache_dir().join(file), b"wav").unwrap();
    }
    (root, hub)
}

fn value<T: serde::Serialize>(result: AppResult<T>) -> AppResult<Value> {
    result.map(|v| json!(v))
}

/// 一项读取：名字、要用的表和列，以及怎样读。
type Read = (
    &'static str,
    &'static [&'static str],
    fn(&ServiceHub) -> AppResult<Value>,
);

/// 会话列表中公众号的几项。
fn listed(hub: &ServiceHub, fields: [&str; 2]) -> AppResult<Value> {
    let sessions = value(hub.chat_sessions_list())?;
    let news = sessions.as_array().unwrap().iter();
    let mut news = news.filter(|s| s["username"] == NEWS);
    let news = news.next().unwrap();
    Ok(json!(fields.map(|field| &news[field])))
}

/// 用读得出的消息库的读取，不含会话列表。
const COUNTED: [Read; 10] = [
    ("dates", TIMES, |hub| value(hub.chat_dates(BOB))),
    ("detail --extra", TIMES, |hub| {
        value(hub.chat_detail_extra(BOB))
    }),
    ("report years", TIMES, |hub| {
        value(hub.report_available_years())
    }),
    ("export-stats", COUNTS, |hub| {
        value(hub.chat_export_stats(&[BOB.into(), ROOM.into()], 0, 0, true))
    }),
    ("analytics overall", COUNTS, |hub| {
        value(hub.analytics_overall_statistics())
    }),
    ("analytics contacts", SENDERS, |hub| {
        value(hub.analytics_contact_rankings(0, 0, 0))
    }),
    ("group members --counts", COUNTS, |hub| {
        value(hub.group_members_panel(ROOM, true).map(|panel| panel.0))
    }),
    ("latest messages", ROWS, |hub| {
        value(hub.chat_latest_messages(BOB, 100).map(described))
    }),
    ("new messages", ROWS, |hub| {
        value(hub.chat_new_messages(BOB, T0, 100).map(described))
    }),
    ("voice-cache", ROWS, |hub| {
        let cached = ["10", "11"].map(|id| hub.voice_resolve_cache(BOB, id, None));
        let mut found = Vec::new();
        for voice in cached {
            found.push(voice?.has_cache);
        }
        Ok(json!(found))
    }),
];

/// 由读得出的消息库得出的会话列表。
const LISTED: [Read; 2] = [
    ("sessions", TIMES, |hub| {
        listed(hub, ["lastTimestamp", "messageCountHint"])
    }),
    ("sessions: unread", ROWS, |hub| {
        listed(hub, ["unreadCount", "summary"])
    }),
];

/// 各条消息的键、发送者和文字。
fn described(messages: Vec<weflow_core::chat_msg::ChatMessage>) -> Vec<Value> {
    let messages = messages.into_iter();
    messages
        .map(|m| json!([m.message_key, m.sender_username, m.is_send, m.raw_content]))
        .collect()
}

/// `hub` 的每一项读取的结果，以名字为键。
fn results(hub: &ServiceHub) -> BTreeMap<&'static str, Value> {
    let reads = COUNTED.iter().chain(&LISTED);
    reads
        .map(|(name, _, read)| (*name, read(hub).unwrap()))
        .collect()
}

/// 登记的未识别项中，缺少的表和列的次数之和。
fn registered(hub: &ServiceHub) -> u64 {
    hub.unrecognized().snapshot().iter().map(|i| i.count).sum()
}

/// 一个消息库缺少一张表或一列：要用它的读取与没有这个库时的结果相同，登记了未识别项；用不到它的与什么都不缺时相同。
/// `db check` 报告缺少的。
#[test]
fn a_message_database_that_lacks_something_is_left_out_of_what_needs_it() {
    let (_root, whole) = hub("whole", [Shard::Whole; 2]);
    let whole = results(&whole);
    for n in 0..2 {
        let with = |shard| {
            let mut shards = [Shard::Whole; 2];
            shards[n] = shard;
            shards
        };
        let (_root, absent) = hub(&format!("absent-{n}"), with(Shard::Absent));
        let absent = results(&absent);
        for (name, _, _) in COUNTED.iter().chain(&LISTED) {
            // 每一项都看得出少了哪个库；公众号的未读数只看第二个库
            let same = whole[name] == absent[name];
            assert_eq!(same, *name == "sessions: unread" && n == 0, "{n}: {name}");
        }
        for item in ITEMS {
            let (_root, hub) = hub(&format!("lacking-{n}-{item}"), with(Shard::Lacking(item)));
            for (name, needs, read) in COUNTED.iter().chain(&LISTED) {
                let before = registered(&hub);
                let got = read(&hub).unwrap();
                let (want, skips) = if needs.contains(&item) {
                    (&absent, true)
                } else {
                    (&whole, false)
                };
                assert_eq!(&got, &want[name], "{n} {item}: {name}");
                // 会话列表的两项读的是同一个列表
                let of_list = LISTED.iter().any(|(listed, ..)| listed == name);
                if !of_list {
                    assert_eq!(registered(&hub) > before, skips, "{n} {item}: {name}");
                }
            }
            let checked = hub.db_check().unwrap();
            let gaps: Vec<String> = checked.items.iter().map(|i| json!(i).to_string()).collect();
            let reported = gaps.iter().any(|gap| gap.contains(item));
            assert_eq!(reported, item != "upload_status", "{n} {item}: {gaps:?}");
        }
    }
}

/// 全部消息库都缺少同一项：要用它的读取与没有消息库时的结果相同，用不到它的与什么都不缺时相同。
#[test]
fn chats_whose_databases_all_lack_something_have_no_messages() {
    let (_root, whole) = hub("all-whole", [Shard::Whole; 2]);
    let (_root2, absent) = hub("all-absent", [Shard::Absent; 2]);
    let (whole, absent) = (results(&whole), results(&absent));
    for item in ITEMS {
        let (_root, hub) = hub(&format!("all-{item}"), [Shard::Lacking(item); 2]);
        for (name, needs, read) in COUNTED.iter().chain(&LISTED) {
            let want = if needs.contains(&item) {
                &absent
            } else {
                &whole
            };
            assert_eq!(&read(&hub).unwrap(), &want[name], "{item}: {name}");
        }
    }
}

/// 一个消息库读不出来（损坏）时，其余的库读得出、缺列或者缺表，读取都失败。
#[test]
fn a_message_database_that_cannot_be_read_is_an_error() {
    let others = [
        Shard::Whole,
        Shard::Lacking("Name2Id"),
        Shard::Lacking("create_time"),
        Shard::Lacking("status"),
    ];
    for n in 0..2 {
        for (case, other) in others.into_iter().enumerate() {
            let mut shards = [other; 2];
            shards[n] = Shard::Damaged;
            let (_root, hub) = hub(&format!("damaged-{n}-{case}"), shards);
            for (name, _, read) in COUNTED {
                let why = read(&hub).unwrap_err();
                assert_eq!(why.code, "native_error", "{shards:?} {name}: {why}");
                assert!(
                    why.message.contains("is damaged or incomplete"),
                    "{shards:?} {name}: {why}"
                );
            }
        }
    }
}

/// 把 [`BOB`] 的消息导出为 JSON。
fn exported(hub: &ServiceHub) -> AppResult<Value> {
    let request = MessageExportRequest {
        session_id: BOB.into(),
        format: "json".into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    };
    let out = hub.voice_cache_dir().join("out.json");
    value(hub.clone().export_messages(&request, &out).map(|_| ()))
}

/// 读消息、导出和排行等照样失败，不给出少了消息的结果。
#[test]
fn other_reads_fail_when_a_message_database_lacks_what_they_need() {
    let reads: [Read; 15] = [
        ("messages", ROWS, |hub| {
            value(hub.messages(BOB, 100, 0).map(|_| ()))
        }),
        ("messages --offset", ROWS, |hub| {
            value(hub.messages(BOB, 100, 1).map(|_| ()))
        }),
        ("messages --since", ROWS, |hub| {
            value(hub.message_page_since(BOB, 100, T0).map(|_| ()))
        }),
        ("message --local-id", ROWS, |hub| {
            value(hub.chat_message_by_id(BOB, 30, None).map(|_| ()))
        }),
        ("message --server-id", ROWS, |hub| {
            value(hub.chat_message_by_server_id(BOB, "1001").map(|_| ()))
        }),
        ("images", ROWS, |hub| {
            value(hub.chat_all_images(BOB).map(|_| ()))
        }),
        ("voice-messages", ROWS, |hub| {
            value(hub.chat_all_voices(BOB))
        }),
        ("voice-data", ROWS, |hub| {
            value(hub.voice_data(BOB, "10", None, None, None))
        }),
        ("media-stream", ROWS, |hub| {
            value(hub.chat_media_stream(None, "all", 0, 0, 10, 0))
        }),
        ("date-counts", TIMES, |hub| value(hub.chat_date_counts(BOB))),
        ("group ranking", COUNTS, |hub| {
            value(hub.group_message_ranking(ROOM, 0, 0, 0))
        }),
        ("report annual", COUNTS, |hub| value(hub.report_annual(0))),
        ("report dual", COUNTS, |hub| {
            value(hub.report_dual(BOB, 0, &[]))
        }),
        ("footprint", COUNTS, |hub| value(hub.footprint(0, 0))),
        // 导出不读 `source`
        ("export", ROWS.split_at(7).0, exported),
    ];
    // 查找一条消息从最新的库找起，找到就不看更早的
    let (_root, whole) = hub("strict-whole", [Shard::Whole; 2]);
    for (name, _, read) in reads {
        if name != "voice-data" {
            assert!(read(&whole).is_ok(), "{name}");
        }
    }
    for item in ITEMS {
        let (_root, hub) = hub(
            &format!("strict-{item}"),
            [Shard::Whole, Shard::Lacking(item)],
        );
        for (name, needs, read) in reads {
            if needs.contains(&item) {
                let why = read(&hub).unwrap_err();
                assert_eq!(why.code, "native_error", "{item} {name}: {why}");
            }
        }
    }
}
