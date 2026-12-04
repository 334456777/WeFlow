//! 统计、报告和足迹的回答逐字节写出来是什么：数据库层统计的、逐条读取的后备方式得出的，以及读不出来的。
//!
//! 日子、小时和星期按本机的时区划分，所以这里的消息时间按本地时间给出，测试在哪个时区运行都一样；
//! 足迹不看本地时间，用固定的时间。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use chrono::TimeZone;
use serde_json::{json, Value};
use weflow_core::services::{Freshness, ServiceHub};
use weflow_native::fixture::{
    ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, T0,
};
use weflow_native::msg::table_name_for;
use weflow_native::quote::QUOTE;

/// 2023 年 `m` 月 `d` 日本地时间 `h` 点的 Unix 秒。
fn local(m: u32, d: u32, h: u32) -> i64 {
    local_in(2023, m, d, h)
}

/// `y` 年 `m` 月 `d` 日本地时间 `h` 点的 Unix 秒。
fn local_in(y: i32, m: u32, d: u32, h: u32) -> i64 {
    chrono::Local
        .with_ymd_and_hms(y, m, d, h, 0, 0)
        .earliest()
        .unwrap()
        .timestamp()
}

/// 今天之后第 `days` 天的本地中午。
fn noon(days: i64) -> chrono::DateTime<chrono::Local> {
    let day = (chrono::Local::now() + chrono::Duration::days(days)).date_naive();
    chrono::Local
        .from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
        .earliest()
        .unwrap()
}

/// 按星期（周一在前）和小时的消息数写成 JSON：`cells` 中的（星期、小时、消息数），其余为 0。
fn grid(cells: &[(usize, usize, i64)]) -> String {
    let mut grid = [[0; 24]; 7];
    for &(day, hour, n) in cells {
        grid[day][hour] = n;
    }
    json!(grid).to_string()
}

/// 按小时的消息数写成 JSON：`cells` 中的（小时、消息数），其余为 0。
fn hours(cells: &[(usize, i64)]) -> String {
    let all: Vec<String> = (0..24)
        .map(|hour| {
            let n = cells.iter().find(|c| c.0 == hour).map_or(0, |c| c.1);
            format!("\"{hour}\":{n}")
        })
        .collect();
    format!("{{{}}}", all.join(","))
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

/// 一个没有列 `missing` 的消息库 `rel`，其中有会话 `session` 的表，以及 `rows` 中的行（列 `local_id`、`local_type`、
/// `real_sender_id` 和 `create_time`；没有 `create_time` 时不写）。行号 1 是账号自己，2 是 `session`。
fn table_lacking(f: &Fixture, rel: &str, session: &str, missing: &str, rows: &str) {
    let columns: Vec<&str> = [
        "local_id integer primary key",
        "server_id integer",
        "local_type integer",
        "sort_seq integer",
        "real_sender_id integer",
        "create_time integer",
        "status integer",
        "source text",
        "message_content",
        "compress_content",
        "packed_info_data blob",
    ]
    .into_iter()
    .filter(|c| !c.starts_with(missing))
    .collect();
    let table = table_name_for(session);
    let insert = if rows.is_empty() {
        String::new()
    } else {
        format!("insert into \"{table}\"(local_id, local_type, real_sender_id, create_time) values {rows};")
    };
    f.db_from(
        rel,
        &format!(
            "create table Name2Id(user_name text primary key, is_session integer);
             insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, '{session}');
             create table \"{table}\"({}); {insert}",
            columns.join(", ")
        ),
    );
}

// ── 私聊的统计 ──

/// 两个私聊的消息，分在两个分片：各种类型（没有类型的算文字，引用也算文字，转账和红包算其他），
/// 分布在三个月、两个星期日和一个星期三；另有一个没有消息的私聊和一个群。
fn chats_of_every_type(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_pal", 1, "Pal"),
            ContactSpec::new("wxid_old", 1, "Old"),
        ],
        &[],
    );
    sessions(f, &["room@chatroom", "wxid_quiet", "wxid_old", "wxid_pal"]);
    let (sunday, wednesday) = (local(1, 1, 8), local(3, 1, 23));
    let text = |id, from: &'static str, at| MsgSpec::text(id, from, at, "hello");
    f.message_shard(
        0,
        &[
            (
                "wxid_pal",
                vec![
                    text(1, "wxid_pal", sunday),
                    text(2, "wxid_me", sunday + 60),
                    text(3, "wxid_pal", sunday + 120).of_type(0),
                    text(4, "wxid_me", sunday + 180).of_type(QUOTE),
                    text(5, "wxid_pal", sunday + 240).of_type(3),
                    text(6, "wxid_pal", sunday + 300).of_type(34),
                ],
            ),
            (
                "room@chatroom",
                vec![text(1, "wxid_pal", sunday), text(2, "wxid_me", sunday)],
            ),
        ],
    );
    f.message_shard(
        1,
        &[
            (
                "wxid_pal",
                vec![
                    text(1, "wxid_me", wednesday).of_type(43),
                    text(2, "wxid_pal", wednesday + 60).of_type(47),
                    text(3, "wxid_pal", wednesday + 120).of_type((2000 << 32) | 49),
                ],
            ),
            (
                "wxid_old",
                vec![
                    text(1, "wxid_old", local(12, 31, 0)),
                    text(2, "wxid_me", local(12, 31, 0) + 5).of_type((2001 << 32) | 49),
                ],
            ),
        ],
    );
}

/// [`chats_of_every_type`] 再加一个有表但统计不了（没有 `create_time`）的私聊：统计改为逐批读出消息再数。
fn chats_that_must_be_counted_one_by_one(f: &Fixture) {
    chats_of_every_type(f);
    sessions(
        f,
        &[
            "room@chatroom",
            "wxid_quiet",
            "wxid_bad",
            "wxid_old",
            "wxid_pal",
        ],
    );
    table_lacking(f, "message/message_2.db", "wxid_bad", "create_time", "");
}

/// 总体统计、排行和时间分布，逐字节写出。
fn analytics(hub: &ServiceHub) -> [String; 3] {
    [
        json!(hub.analytics_overall_statistics().unwrap()).to_string(),
        json!(hub.analytics_contact_rankings(0, 0, 0).unwrap()).to_string(),
        json!(hub.analytics_time_distribution().unwrap()).to_string(),
    ]
}

/// 私聊的总体统计、排行和时间分布：数据库层统计的与逐批读出消息再数的逐字节相同。
#[test]
fn private_chats_are_counted_the_same_by_the_database_and_one_by_one() {
    let (_root, hub, _f) = common::custom_hub("st-analytics", chats_of_every_type);
    let counted = analytics(&hub);
    let (first, last) = (local(1, 1, 8), local(12, 31, 0) + 5);
    assert_eq!(
        counted,
        [
            format!(
                r#"{{"totalMessages":11,"textMessages":5,"imageMessages":1,"voiceMessages":1,"videoMessages":1,"emojiMessages":1,"otherMessages":2,"sentMessages":4,"receivedMessages":7,"firstMessageTime":{first},"lastMessageTime":{last},"activeDays":3,"messageTypeCounts":{{"1":4,"3":1,"34":1,"43":1,"47":1,"244813135921":1,"8589934592049":1,"8594229559345":1}}}}"#
            ),
            format!(
                r#"[{{"username":"wxid_pal","displayName":"Pal","wechatId":"","messageCount":9,"sentCount":3,"receivedCount":6,"lastMessageTime":{}}},{{"username":"wxid_old","displayName":"Old","wechatId":"","messageCount":2,"sentCount":1,"receivedCount":1,"lastMessageTime":{last}}}]"#,
                local(3, 1, 23) + 120
            ),
            format!(
                r#"{{"hourlyDistribution":{},"weekdayDistribution":{{"7":8,"3":3}},"monthlyDistribution":{{"2023-01":6,"2023-03":3,"2023-12":2}}}}"#,
                hours(&[(0, 2), (8, 6), (23, 3)])
            ),
        ]
    );
    let (_root, hub, _f) =
        common::custom_hub("st-one-by-one", chats_that_must_be_counted_one_by_one);
    assert_eq!(analytics(&hub), counted);
}

/// 时间不是正数的消息，数据库层统计和逐批读出都不数；一条都没有时没有最早和最晚的时间。
#[test]
fn messages_without_a_time_are_not_counted() {
    let (_root, hub, _f) = common::custom_hub("st-no-times", |f| {
        f.contact_db(&[ContactSpec::new("wxid_old", 1, "Old")], &[]);
        sessions(f, &["wxid_old"]);
        table_lacking(
            f,
            "message/message_0.db",
            "wxid_old",
            "nothing",
            "(1, 1, 2, -3600), (2, 1, 1, 0), (3, 3, 2, null)",
        );
    });
    assert_eq!(
        analytics(&hub),
        [
            r#"{"totalMessages":0,"textMessages":0,"imageMessages":0,"voiceMessages":0,"videoMessages":0,"emojiMessages":0,"otherMessages":0,"sentMessages":0,"receivedMessages":0,"firstMessageTime":null,"lastMessageTime":null,"activeDays":0,"messageTypeCounts":{}}"#.to_string(),
            "[]".to_string(),
            format!(
                r#"{{"hourlyDistribution":{},"weekdayDistribution":{{}},"monthlyDistribution":{{}}}}"#,
                hours(&[])
            ),
        ]
    );
}

/// 错误的代码和文字。
fn read_error(err: &weflow_core::error::AppError) -> String {
    format!("{}: {}", err.code, err.message)
}

// ── 群的统计 ──

/// 一个群的消息：发送者在两个分片中的行号不同，有的消息没有发送者，有的发送者不在 `Name2Id` 里。
fn group_chat(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_pal", 1, "Pal"),
            ContactSpec::new("wxid_amy", 1, "Amy"),
            ContactSpec::new("wxid_mute", 1, "Mute"),
            ContactSpec::new("room@chatroom", 2, "Room"),
        ],
        &[RoomSpec {
            username: "room@chatroom",
            owner: "wxid_pal",
            members: &[
                ("wxid_me", ""),
                ("wxid_pal", ""),
                ("wxid_amy", ""),
                ("wxid_mute", ""),
            ],
        }],
    );
    sessions(f, &["room@chatroom"]);
    let (morning, night) = (local(5, 1, 9), local(6, 1, 23));
    let text = |id, from: &'static str, at| MsgSpec::text(id, from, at, "hello");
    f.message_shard(
        0,
        &[(
            "room@chatroom",
            vec![
                text(1, "wxid_pal", morning),
                text(2, "wxid_me", morning + 1),
                text(3, "wxid_amy", morning + 2),
                text(4, "", morning + 3),
                text(5, "wxid_pal", morning + 4).of_type(0),
                text(6, "wxid_me", morning + 5).of_type(3),
                text(7, "wxid_amy", morning + 6).of_type(10000),
            ],
        )],
    );
    f.message_shard(
        1,
        &[(
            "room@chatroom",
            vec![
                text(1, "wxid_amy", night).of_type(34),
                text(2, "wxid_pal", night + 1).of_type(47),
                text(3, "wxid_pal", night + 2).of_type(43),
                text(4, "wxid_amy", night + 3).of_type(49),
                // app 消息的子类型写在高 32 位：链接、文件、表情、转账、表里没有的和应用分享的文字
                text(5, "wxid_amy", night + 4).of_type((5 << 32) | 49),
                text(6, "wxid_amy", night + 5).of_type((6 << 32) | 49),
                text(7, "wxid_pal", night + 6).of_type((8 << 32) | 49),
                text(8, "wxid_pal", night + 7).of_type((2000 << 32) | 49),
                text(9, "wxid_pal", night + 8).of_type((987_654 << 32) | 49),
                text(10, "wxid_pal", night + 9).of_type(QUOTE),
                text(11, "wxid_pal", night + 10).of_type((1 << 32) | 49),
            ],
        )],
    );
}

/// 群的排行（一样多的按用户名）、时段、种类和成员面板的消息数；没有这个群时都为空。
#[test]
fn group_messages_by_sender_hour_and_kind() {
    let (_root, hub, _f) = common::custom_hub("st-group", group_chat);
    let of = |room: &str, start: i64, end: i64| {
        [
            json!(hub.group_message_ranking(room, 0, start, end).unwrap()).to_string(),
            json!(hub.group_active_hours(room, start, end).unwrap()).to_string(),
            json!(hub.group_media_stats(room, start, end).unwrap()).to_string(),
        ]
    };
    assert_eq!(
        of("room@chatroom", 0, 0),
        [
            r#"[{"member":{"username":"wxid_pal","displayName":"Pal"},"messageCount":9},{"member":{"username":"wxid_amy","displayName":"Amy"},"messageCount":6},{"member":{"username":"wxid_me","displayName":"Me"},"messageCount":2}]"#.to_string(),
            format!(r#"{{"hourlyDistribution":{}}}"#, hours(&[(9, 7), (23, 11)])),
            r#"{"typeCounts":[{"type":1,"name":"Text","count":6},{"type":49,"name":"Link/File","count":4},{"type":-1,"name":"Other","count":3},{"type":47,"name":"Sticker","count":2},{"type":3,"name":"Image","count":1},{"type":34,"name":"Voice","count":1},{"type":43,"name":"Video","count":1}],"total":18}"#.to_string(),
        ]
    );
    assert_eq!(
        of("room@chatroom", local(6, 1, 0), 0),
        [
            r#"[{"member":{"username":"wxid_pal","displayName":"Pal"},"messageCount":7},{"member":{"username":"wxid_amy","displayName":"Amy"},"messageCount":4}]"#.to_string(),
            format!(r#"{{"hourlyDistribution":{}}}"#, hours(&[(23, 11)])),
            r#"{"typeCounts":[{"type":49,"name":"Link/File","count":4},{"type":47,"name":"Sticker","count":2},{"type":-1,"name":"Other","count":2},{"type":1,"name":"Text","count":1},{"type":34,"name":"Voice","count":1},{"type":43,"name":"Video","count":1}],"total":11}"#.to_string(),
        ]
    );
    assert_eq!(
        of("~no/such@chatroom", 0, 0),
        [
            "[]".to_string(),
            format!(r#"{{"hourlyDistribution":{}}}"#, hours(&[])),
            r#"{"typeCounts":[],"total":0}"#.to_string(),
        ]
    );
    let counts = |hub: &ServiceHub| -> Vec<String> {
        let (members, _) = hub.group_members_panel("room@chatroom", true).unwrap();
        members
            .iter()
            .map(|m| format!("{} {}", m.username, m.message_count))
            .collect()
    };
    assert_eq!(
        counts(&hub),
        ["wxid_pal 9", "wxid_amy 6", "wxid_mute 0", "wxid_me 2"]
    );
}

/// 群有一张表没有 `create_time`：成员面板的消息数由其余的表得出，排行、时段和种类报告数据库层的错误。
#[test]
fn a_group_that_cannot_be_counted() {
    let (_root, hub, _f) = common::custom_hub("st-group-bad", |f| {
        group_chat(f);
        table_lacking(
            f,
            "message/message_2.db",
            "room@chatroom",
            "create_time",
            "",
        );
    });
    let (members, _) = hub.group_members_panel("room@chatroom", true).unwrap();
    let counts: Vec<String> = members
        .iter()
        .map(|m| format!("{} {}", m.username, m.message_count))
        .collect();
    assert_eq!(
        counts,
        ["wxid_pal 9", "wxid_amy 6", "wxid_mute 0", "wxid_me 2"]
    );
    for err in [
        hub.group_message_ranking("room@chatroom", 0, 0, 0).err(),
        hub.group_active_hours("room@chatroom", 0, 0).err(),
        hub.group_media_stats("room@chatroom", 0, 0).err(),
    ] {
        let message = read_error(&err.unwrap());
        assert!(
            message.starts_with("native_error: bad query: select n.user_name as u,")
                && message.contains("no such column: m.create_time"),
            "{message}"
        );
    }
}

// ── 年度报告 ──

/// 2022 年 12 月到 2023 年的账号：Pal 在 11 月连续 12 天来消息（单数日在凌晨），每条半分钟后回复，有两次是引用回复，
/// 另有一天双方各 50 条；Old 在 3 月发来 110 条，每天 10 条以上，之后只有一条；
/// Ann 的都是账号自己在 5 月的清晨先说的。
fn a_year(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec {
                avatar: "https://avatar.example/me",
                ..ContactSpec::new("wxid_me", 1, "Me")
            },
            ContactSpec {
                avatar: "https://avatar.example/pal",
                ..ContactSpec::new("wxid_pal", 1, "Pal")
            },
            ContactSpec::new("wxid_old", 1, "Old Friend"),
        ],
        &[],
    );
    sessions(f, &["wxid_quiet", "wxid_pal", "wxid_old", "wxid_ann"]);
    let (mut pal, mut old, mut ann) = (Vec::new(), Vec::new(), Vec::new());
    for d in 1..=12u32 {
        let at = local(11, d, if d % 2 == 1 { 1 } else { 13 });
        let id = i64::from(d) * 10;
        pal.push(MsgSpec::text(id, "wxid_pal", at, "在吗"));
        pal.push(if d == 3 || d == 4 {
            let xml = "<msg><appmsg><title>吃过了</title><type>57</type><refermsg><type>1</type>\
                       <content>吃饭了吗</content></refermsg></appmsg></msg>";
            MsgSpec::text(id + 1, "wxid_me", at + 30, xml).of_type(QUOTE)
        } else {
            MsgSpec::text(id + 1, "wxid_me", at + 30, "好的呀")
        });
    }
    for i in 0..50 {
        let at = local(11, 20, 20) + i * 2;
        pal.push(MsgSpec::text(500 + 2 * i, "wxid_pal", at, "x"));
        pal.push(MsgSpec::text(501 + 2 * i, "wxid_me", at + 1, "y"));
    }
    for d in 1..=10u32 {
        for i in 0..11 {
            let at = local(3, d, 22) + i * 60;
            let id = i64::from(d) * 100 + i;
            old.push(MsgSpec::text(id, "wxid_old", at, "hi"));
        }
        let id = i64::from(d) * 100 + 50;
        old.push(MsgSpec::text(id, "wxid_me", local(3, d, 22) + 700, "收到"));
    }
    old.push(MsgSpec::text(2000, "wxid_old", local(12, 5, 12), "hi"));
    for d in 1..=5u32 {
        let at = local(5, d, 5);
        let id = i64::from(d) * 10;
        ann.push(MsgSpec::text(id, "wxid_me", at, "早上好"));
        ann.push(MsgSpec::text(id + 1, "wxid_ann", at + 10, "早"));
    }
    ann.push(MsgSpec::text(
        100,
        "wxid_me",
        local_in(2022, 12, 31, 12),
        "早上好",
    ));
    f.message_shard(0, &[("wxid_pal", pal), ("wxid_old", old)]);
    f.message_shard(1, &[("wxid_ann", ann)]);
    let post = |tid, user, create_time, kind, likes| SnsPostSpec {
        tid,
        user,
        create_time,
        desc: "post",
        kind,
        media: 0,
        likes,
        extra: "",
    };
    f.sns_db(&[
        post(
            1,
            "wxid_me",
            local(6, 1, 12),
            2,
            &[("wxid_old", "Old"), ("wxid_ann", "Ann"), ("wxid_me", "Me")],
        ),
        post(
            2,
            "wxid_me",
            local(6, 2, 12),
            15,
            &[("wxid_old", "Old"), ("wxid_pal", "Pal")],
        ),
        post(3, "wxid_me", local(6, 3, 12), 2, &[]),
        post(4, "wxid_pal", local(6, 4, 12), 1, &[("wxid_me", "Me")]),
        post(5, "wxid_ann", local(6, 5, 12), 1, &[("wxid_pal", "Pal")]),
        post(6, "wxid_me", local_in(2022, 6, 1, 12), 2, &[]),
    ]);
}

fn annual(hub: &ServiceHub, year: i32) -> Value {
    json!(hub.report_annual(year).unwrap())
}

/// 每个月消息最多的好友写成 JSON：`top` 中的月份和内容，其余的月份为「暂无」。
fn months(top: &[(i64, &str)]) -> String {
    let all: Vec<String> = (1..=12)
        .map(|month| {
            let friend = top
                .iter()
                .find(|t| t.0 == month)
                .map_or(r#""displayName":"暂无","messageCount":0"#, |t| t.1);
            format!("{{\"month\":{month},{friend}}}")
        })
        .collect();
    format!("[{}]", all.join(","))
}

/// [`a_year`] 的热力图中星期和小时的消息数，2022 年的那一条不算。
const CELLS: [(usize, usize, i64); 28] = [
    (0, 5, 2),
    (0, 13, 2),
    (0, 20, 100),
    (0, 22, 12),
    (1, 1, 2),
    (1, 5, 2),
    (1, 12, 1),
    (1, 22, 12),
    (2, 1, 2),
    (2, 5, 2),
    (2, 13, 2),
    (2, 22, 24),
    (3, 1, 2),
    (3, 5, 2),
    (3, 13, 2),
    (3, 22, 24),
    (4, 1, 2),
    (4, 5, 2),
    (4, 13, 2),
    (4, 22, 24),
    (5, 1, 2),
    (5, 12, 0),
    (5, 13, 2),
    (5, 22, 12),
    (6, 1, 2),
    (6, 5, 0),
    (6, 13, 2),
    (6, 22, 12),
];

/// [`a_year`] 的 2023 年的报告，以及所有年份的报告，逐字节写出。
fn year_reports() -> [String; 2] {
    let months = months(&[
        (3, r#""displayName":"Old Friend","messageCount":120"#),
        (5, r#""displayName":"wxid_ann","messageCount":10"#),
        (
            11,
            r#""displayName":"Pal","avatarUrl":"https://avatar.example/pal","messageCount":124"#,
        ),
        (12, r#""displayName":"Old Friend","messageCount":1"#),
    ]);
    let mut all_years = CELLS;
    all_years[21].2 += 1;
    let (heat, all_heat) = (grid(&CELLS), grid(&all_years));
    let one = format!(
        r#"{{"year":2023,"totalMessages":255,"totalFriends":3,"coreFriends":[{{"username":"wxid_pal","displayName":"Pal","avatarUrl":"https://avatar.example/pal","messageCount":124,"sentCount":62,"receivedCount":62}},{{"username":"wxid_old","displayName":"Old Friend","messageCount":121,"sentCount":10,"receivedCount":111}},{{"username":"wxid_ann","displayName":"wxid_ann","messageCount":10,"sentCount":5,"receivedCount":5}}],"monthlyTopFriends":{months},"peakDay":{{"date":"2023-11-20","messageCount":100,"topFriend":"Pal","topFriendCount":100}},"longestStreak":{{"friendName":"Pal","days":12,"startDate":"2023-11-01","endDate":"2023-11-12"}},"activityHeatmap":{{"data":{heat}}},"midnightKing":{{"displayName":"Pal","count":12,"percentage":54.5}},"selfAvatarUrl":"https://avatar.example/me","mutualFriend":{{"displayName":"Pal","avatarUrl":"https://avatar.example/pal","sentCount":62,"receivedCount":62,"ratio":1.0}},"socialInitiative":{{"initiatedChats":5,"receivedChats":24,"initiativeRate":17.2,"topInitiatedFriend":"wxid_ann","topInitiatedCount":5}},"responseSpeed":{{"avgResponseTime":20,"fastestFriend":"Pal","fastestTime":7}},"topPhrases":[{{"phrase":"好的呀","count":10}},{{"phrase":"收到","count":10}},{{"phrase":"早上好","count":5}},{{"phrase":"吃过了","count":2}}],"snsStats":{{"totalPosts":3,"typeCounts":{{"2":2,"15":1}},"topLikers":[{{"username":"wxid_old","count":2,"displayName":"Old Friend"}},{{"username":"wxid_ann","count":1,"displayName":"wxid_ann"}},{{"username":"wxid_pal","count":1,"displayName":"Pal","avatarUrl":"https://avatar.example/pal"}}],"topLiked":[{{"username":"wxid_pal","count":1,"displayName":"Pal","avatarUrl":"https://avatar.example/pal"}}]}},"lostFriend":{{"username":"wxid_old","displayName":"Old Friend","earlyCount":120,"lateCount":1,"periodDesc":"2023年上半年"}}}}"#
    );
    let all = format!(
        r#"{{"year":0,"totalMessages":256,"totalFriends":3,"coreFriends":[{{"username":"wxid_pal","displayName":"Pal","avatarUrl":"https://avatar.example/pal","messageCount":124,"sentCount":62,"receivedCount":62}},{{"username":"wxid_old","displayName":"Old Friend","messageCount":121,"sentCount":10,"receivedCount":111}},{{"username":"wxid_ann","displayName":"wxid_ann","messageCount":11,"sentCount":6,"receivedCount":5}}],"monthlyTopFriends":{months},"peakDay":{{"date":"2023-11-20","messageCount":100,"topFriend":"Pal","topFriendCount":100}},"longestStreak":{{"friendName":"Pal","days":12,"startDate":"2023-11-01","endDate":"2023-11-12"}},"activityHeatmap":{{"data":{all_heat}}},"midnightKing":{{"displayName":"Pal","count":12,"percentage":54.5}},"selfAvatarUrl":"https://avatar.example/me","mutualFriend":{{"displayName":"Pal","avatarUrl":"https://avatar.example/pal","sentCount":62,"receivedCount":62,"ratio":1.0}},"socialInitiative":{{"initiatedChats":6,"receivedChats":24,"initiativeRate":20.0,"topInitiatedFriend":"wxid_ann","topInitiatedCount":6}},"responseSpeed":{{"avgResponseTime":20,"fastestFriend":"Pal","fastestTime":7}},"topPhrases":[{{"phrase":"好的呀","count":10}},{{"phrase":"收到","count":10}},{{"phrase":"早上好","count":6}},{{"phrase":"吃过了","count":2}}],"snsStats":{{"totalPosts":4,"typeCounts":{{"2":3,"15":1}},"topLikers":[{{"username":"wxid_old","count":2,"displayName":"Old Friend"}},{{"username":"wxid_ann","count":1,"displayName":"wxid_ann"}},{{"username":"wxid_pal","count":1,"displayName":"Pal","avatarUrl":"https://avatar.example/pal"}}],"topLiked":[{{"username":"wxid_pal","count":1,"displayName":"Pal","avatarUrl":"https://avatar.example/pal"}}]}},"lostFriend":{{"username":"wxid_old","displayName":"Old Friend","earlyCount":120,"lateCount":1,"periodDesc":"这段时间以来"}}}}"#
    );
    [one, all]
}

/// 一年、所有年份和没有消息的一年的年度报告，逐字节写出。
#[test]
fn an_annual_report_byte_by_byte() {
    let (_root, hub, _f) = common::custom_hub("st-annual", a_year);
    let [one, all] = year_reports();
    assert_eq!(annual(&hub, 2023).to_string(), one);
    assert_eq!(annual(&hub, 0).to_string(), all);
    assert_eq!(
        annual(&hub, 2021).to_string(),
        format!(
            r#"{{"year":2021,"totalMessages":0,"totalFriends":0,"coreFriends":[],"monthlyTopFriends":{},"peakDay":null,"longestStreak":null,"activityHeatmap":{{"data":{}}},"midnightKing":null,"selfAvatarUrl":"https://avatar.example/me","mutualFriend":null,"socialInitiative":null,"responseSpeed":null,"topPhrases":[],"snsStats":{{"totalPosts":0,"typeCounts":{{}},"topLikers":[],"topLiked":[]}},"lostFriend":null}}"#,
            months(&[]),
            grid(&[])
        )
    );
}

/// 扩展统计读不了一张空表（没有 `message_content`）而基本统计和逐条读取都读得了：扩展统计改为逐条读取，
/// 整个报告与数据库层统计的逐字节相同。逐条读取不论现在的时间，所有年份的报告多数到一条将来的消息。
#[test]
fn an_annual_report_whose_extras_are_read_one_by_one() {
    let (_root, hub, _f) = common::custom_hub("st-annual-scan", |f| {
        a_year(f);
        sessions(
            f,
            &[
                "wxid_quiet",
                "wxid_pal",
                "wxid_old",
                "wxid_ann",
                "wxid_bare",
            ],
        );
        table_lacking(
            f,
            "message/message_2.db",
            "wxid_bare",
            "message_content",
            "",
        );
        let message = MsgSpec::text(1, "wxid_quiet", noon(3).timestamp(), "later");
        f.message_shard(3, &[("wxid_quiet", vec![message])]);
    });
    let [one, all] = year_reports();
    assert_eq!(annual(&hub, 2023).to_string(), one);
    let (scanned, all): (Value, Value) = (annual(&hub, 0), serde_json::from_str(&all).unwrap());
    let cells = |report: &Value| -> i64 {
        let data = report["activityHeatmap"]["data"].as_array().unwrap();
        let hours = data.iter().flat_map(|day| day.as_array().unwrap());
        hours.map(|n| n.as_i64().unwrap()).sum()
    };
    assert_eq!(cells(&scanned), cells(&all) + 1);
    let differing: Vec<&String> = scanned
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, value)| all[key.as_str()] != **value)
        .map(|(key, _)| key)
        .collect();
    assert_eq!(differing, ["activityHeatmap", "socialInitiative"]);
}

/// 消息都晚于电脑现在的时间（电脑的时钟慢了）时，数据库层到现在为止没有消息，也没有最长的连续聊天：
/// 再逐条读取各会话来求它，不论时间的上限。
#[test]
fn the_streak_of_messages_after_now_is_looked_for_one_by_one() {
    let (_root, hub, _f) = common::custom_hub("st-annual-after-now", |f| {
        sessions(f, &["wxid_pal", "wxid_old"]);
        let at = |id, from, days| MsgSpec::text(id, from, noon(days).timestamp(), "hi");
        f.message_shard(
            0,
            &[
                ("wxid_pal", vec![at(1, "wxid_pal", 2)]),
                (
                    "wxid_old",
                    vec![
                        at(1, "wxid_old", 3),
                        at(2, "wxid_me", 4),
                        at(3, "wxid_old", 6),
                    ],
                ),
            ],
        );
    });
    let report = annual(&hub, 0);
    assert_eq!(report["totalMessages"], 0);
    let day = |days| noon(days).format("%Y-%m-%d").to_string();
    assert_eq!(
        report["longestStreak"].to_string(),
        format!(
            r#"{{"friendName":"wxid_old","days":2,"startDate":"{}","endDate":"{}"}}"#,
            day(3),
            day(4)
        )
    );
}

/// 朋友圈：读不了时年度报告没有这一节；所有年份而到现在为止没有自己的动态时，另数一次自己的动态，不论时间。
#[test]
fn the_moments_of_an_annual_report() {
    let (_root, hub, f) = common::custom_hub("st-annual-sns", a_year);
    let sns = |hub: &ServiceHub, year: i32| annual(hub, year)["snsStats"].to_string();
    assert_eq!(
        sns(&hub, 2022),
        r#"{"totalPosts":1,"typeCounts":{"2":1},"topLikers":[],"topLiked":[]}"#
    );
    let none = r#"{"totalPosts":0,"typeCounts":{},"topLikers":[],"topLiked":[]}"#;
    assert_eq!(sns(&hub, 2021), none);
    f.sns_db(&[SnsPostSpec {
        tid: 1,
        user: "wxid_me",
        create_time: chrono::Utc::now().timestamp() + 3 * 86_400,
        desc: "post",
        kind: 2,
        media: 0,
        likes: &[("wxid_old", "Old")],
        extra: "",
    }]);
    assert_eq!(sns(&hub, 2023), none);
    assert_eq!(
        sns(&hub, 0),
        r#"{"totalPosts":1,"typeCounts":{},"topLikers":[],"topLiked":[]}"#
    );
    f.db_from("sns/sns.db", "create table SnsTimeLine(tid integer);");
    assert_eq!(sns(&hub, 2023), "null");
    assert_eq!(sns(&hub, 0), "null");
}

/// 读不了某个消息库的表时：年度报告（基本统计失败，或者扩展统计和逐条读取都失败）和双人报告
/// （第一次聊天或统计失败）报告数据库层的错误，年份由其余的表得出。
#[test]
fn reports_that_cannot_be_counted() {
    let lacking = |tag: &str, column: &str, rows: &str| {
        common::custom_hub(tag, |f| {
            a_year(f);
            sessions(f, &["wxid_pal", "wxid_bad"]);
            table_lacking(f, "message/message_2.db", "wxid_bad", column, rows);
        })
    };
    let starts = |err: &weflow_core::error::AppError, expected: &str| {
        let message = read_error(err);
        assert!(message.starts_with(expected), "{message}");
    };
    let (_root, hub, _f) = lacking("st-report-bad", "create_time", "");
    starts(
        &hub.report_annual(2023).unwrap_err(),
        "native_error: base statistics failed: bad query: select t, strftime('%H', q,",
    );
    starts(
        &hub.report_dual("wxid_bad", 2023, &[]).unwrap_err(),
        "native_error: bad query: select sort_seq, create_time, local_id from ",
    );
    let years = hub.report_available_years().unwrap();
    assert_eq!(
        (years.strategy.as_str(), years.years),
        ("native", vec![2023])
    );

    let rows = format!(
        "(1, 1, 2, {}), (2, 1, 1, {})",
        local(7, 1, 3),
        local(7, 1, 4)
    );
    let (_root, hub, _f) = lacking("st-report-unsorted", "sort_seq", &rows);
    starts(
        &hub.report_annual(2023).unwrap_err(),
        "native_error: bad query: select sort_seq, create_time, local_id from ",
    );

    let (_root, hub, _f) = lacking("st-report-empty", "message_content", "");
    starts(
        &hub.report_dual("wxid_bad", 2023, &[]).unwrap_err(),
        "native_error: failed to get dual-report statistics: bad query: select m.create_time as t,",
    );
}

// ── 双人报告 ──

/// 双人报告中由数据库层统计的各项，逐字节写出。
fn dual(hub: &ServiceHub, friend: &str, year: i32) -> String {
    let report = json!(hub
        .report_dual(friend, year, &["晚安".to_string()])
        .unwrap());
    let kept: Vec<String> = report
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, _)| {
            [
                "year",
                "stats",
                "topPhrases",
                "myExclusivePhrases",
                "friendExclusivePhrases",
                "heatmap",
                "initiative",
                "response",
                "monthly",
                "streak",
            ]
            .contains(&key.as_str())
        })
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    kept.join("\n")
}

/// 双人报告的计数、常用语、热力图、开启聊天、回复、月份和连续天数；没有消息的一年和没有消息的好友。
#[test]
fn a_dual_report_byte_by_byte() {
    let (_root, hub, _f) = common::custom_hub("st-dual", |f| {
        sessions(f, &["wxid_pal"]);
        let said = |id, from: &'static str, at, text: &str| MsgSpec::text(id, from, at, text);
        f.message_shard(
            0,
            &[(
                "wxid_pal",
                vec![
                    said(1, "wxid_pal", local(1, 1, 12), "在吗"),
                    said(2, "wxid_me", local(1, 1, 12) + 7, "在的"),
                    said(3, "wxid_pal", local(1, 1, 12) + 20, "在吗"),
                    said(4, "wxid_me", local(1, 1, 12) + 28, "在的"),
                    said(5, "wxid_me", local(1, 2, 12), "晚安"),
                    said(6, "wxid_me", local(1, 2, 12) + 1, "晚安"),
                    said(7, "wxid_pal", local(1, 3, 12), "<img/>").of_type(3),
                    said(8, "wxid_pal", local(2, 5, 1), "").of_type(34),
                ],
            )],
        );
        f.message_shard(
            1,
            &[(
                "wxid_pal",
                vec![
                    said(1, "wxid_me", local(2, 5, 1) + 9, "").of_type(47),
                    said(2, "wxid_pal", local(2, 5, 2), "在吗"),
                    said(3, "wxid_pal", local(2, 5, 3), "好").of_type(0),
                ],
            )],
        );
    });
    let heat = grid(&[
        (0, 12, 2),
        (1, 12, 1),
        (6, 1, 2),
        (6, 2, 1),
        (6, 3, 1),
        (6, 12, 4),
    ]);
    for year in [2023, 0] {
        assert_eq!(
            dual(&hub, "wxid_pal", year),
            format!(
                r#"year={year}
stats={{"totalMessages":11,"totalWords":14,"imageCount":1,"voiceCount":1,"emojiCount":1}}
topPhrases=[{{"phrase":"在吗","count":3}},{{"phrase":"在的","count":2}}]
myExclusivePhrases=[{{"phrase":"在的","count":2}}]
friendExclusivePhrases=[{{"phrase":"在吗","count":3}}]
heatmap={heat}
initiative={{"initiated":1,"received":3}}
response={{"avg":8,"fastest":7,"slowest":9,"count":3}}
monthly={{"2023-01":7,"2023-02":4}}
streak={{"days":3,"startDate":"2023-01-01","endDate":"2023-01-03"}}"#
            )
        );
    }
    for (friend, year) in [("wxid_pal", 2021), ("wxid_nobody", 0)] {
        assert_eq!(
            dual(&hub, friend, year),
            format!(
                r#"year={year}
stats={{"totalMessages":0,"totalWords":0,"imageCount":0,"voiceCount":0,"emojiCount":0}}
topPhrases=[]
myExclusivePhrases=[]
friendExclusivePhrases=[]
heatmap={}
initiative={{"initiated":0,"received":0}}
monthly={{}}"#,
                grid(&[])
            )
        );
    }
}

// ── 足迹 ──

/// 两个私聊、一个没有消息的私聊、一个公众号和两个群：Pal 有三段聊天，Lone 只有对方的消息；
/// 群里有 @ 自己的、@ 所有人的、@ 别人的，`source` 存成文字、压缩的字节和没有的，以及没有发送者的。
fn footprint_account(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_pal", 1, "Pal"),
            ContactSpec::new("wxid_amy", 1, "Amy"),
            ContactSpec::new("g1@chatroom", 2, "Group One"),
        ],
        &[],
    );
    sessions(
        f,
        &[
            "wxid_pal",
            "wxid_lone",
            "wxid_mine",
            "wxid_quiet",
            "gh_x",
            "g1@chatroom",
            "g2@chatroom",
        ],
    );
    let at = |who: &str| format!("<msgsource><atuserlist>{who}</atuserlist></msgsource>");
    let text = MsgSpec::text;
    f.message_shard(
        0,
        &[
            (
                "wxid_pal",
                vec![
                    text(1, "wxid_pal", T0, "a"),
                    text(2, "wxid_me", T0 + 60, "b"),
                    text(3, "wxid_me", T0 + 86_400, "c"),
                    text(4, "wxid_pal", T0 + 86_430, "d"),
                ],
            ),
            (
                "wxid_lone",
                vec![
                    text(1, "wxid_lone", T0 + 5, "x"),
                    text(2, "wxid_lone", T0 + 6, "y"),
                ],
            ),
            ("wxid_mine", vec![text(1, "wxid_me", T0 + 86_430, "z")]),
            ("gh_x", vec![text(1, "gh_x", T0, "news")]),
            (
                "g1@chatroom",
                vec![
                    text(1, "wxid_amy", T0 + 10, "wxid_amy:\n@Me \"hi\"")
                        .with_source(&at("wxid_me")),
                    text(2, "wxid_amy", T0 + 20, "wxid_amy:\n@Amy hi").with_source(&at("wxid_amy")),
                    text(3, "wxid_lone", T0 + 100, "wxid_lone:\n\u{ff20}all")
                        .with_source(&at("notify@all"))
                        .compressed(),
                    text(4, "wxid_amy", T0 + 150, "no at sign").with_source(&at("wxid_me")),
                    text(5, "", T0 + 100, "@Me who").with_source(&at("wxid_me_ab12,wxid_amy")),
                    text(6, "wxid_amy", T0 + 200, "@Me a picture")
                        .with_source(&at("wxid_me"))
                        .of_type(3),
                ],
            ),
            (
                "g2@chatroom",
                vec![text(1, "wxid_amy", T0 + 50, "@Me there").with_source(&at("wxid_me"))],
            ),
        ],
    );
    f.message_shard(
        1,
        &[("wxid_pal", vec![text(1, "wxid_pal", T0 + 3 * 86_400, "e")])],
    );
}

/// 足迹，逐字节写出；读取所用的时间换成 0。
fn footprint(hub: &ServiceHub, begin: i64, end: i64) -> String {
    let mut data = json!(hub.footprint(begin, end).unwrap());
    assert!(data["diagnostics"]["elapsed_ms"].is_u64());
    data["diagnostics"]["elapsed_ms"] = json!(0);
    data.to_string()
}

/// 足迹的原样输出（`export footprint`）和它排成的时间线；时间范围为负数时不限，范围内没有消息时都为空。
#[test]
fn a_footprint_byte_by_byte() {
    let (_root, hub, _f) = common::custom_hub("st-footprint", footprint_account);
    let all = r#"{"summary":{"private_inbound_people":2,"private_replied_people":1,"private_outbound_people":2,"private_reply_rate":0.5,"mention_count":4,"mention_group_count":2},"private_sessions":[{"session_id":"wxid_pal","incoming_count":3,"outgoing_count":2,"replied":true,"first_incoming_ts":1700000000,"first_reply_ts":1700000060,"latest_ts":1700259200,"anchor_local_id":1},{"session_id":"wxid_mine","incoming_count":0,"outgoing_count":1,"replied":false,"first_incoming_ts":0,"first_reply_ts":0,"latest_ts":1700086430,"anchor_local_id":1},{"session_id":"wxid_lone","incoming_count":2,"outgoing_count":0,"replied":false,"first_incoming_ts":1700000005,"first_reply_ts":0,"latest_ts":1700000006,"anchor_local_id":2}],"private_segments":[{"session_id":"wxid_pal","segment_index":1,"start_ts":1700000000,"end_ts":1700000060,"duration_sec":60,"incoming_count":1,"outgoing_count":1,"message_count":2,"replied":true,"first_incoming_ts":1700000000,"first_reply_ts":1700000060,"anchor_local_id":1},{"session_id":"wxid_lone","segment_index":1,"start_ts":1700000005,"end_ts":1700000006,"duration_sec":1,"incoming_count":2,"outgoing_count":0,"message_count":2,"replied":false,"first_incoming_ts":1700000005,"first_reply_ts":0,"anchor_local_id":1},{"session_id":"wxid_pal","segment_index":2,"start_ts":1700086400,"end_ts":1700086430,"duration_sec":30,"incoming_count":1,"outgoing_count":1,"message_count":2,"replied":true,"first_incoming_ts":1700086430,"first_reply_ts":0,"anchor_local_id":3},{"session_id":"wxid_mine","segment_index":1,"start_ts":1700086430,"end_ts":1700086430,"duration_sec":0,"incoming_count":0,"outgoing_count":1,"message_count":1,"replied":false,"first_incoming_ts":0,"first_reply_ts":0,"anchor_local_id":1},{"session_id":"wxid_pal","segment_index":3,"start_ts":1700259200,"end_ts":1700259200,"duration_sec":0,"incoming_count":1,"outgoing_count":0,"message_count":1,"replied":false,"first_incoming_ts":1700259200,"first_reply_ts":0,"anchor_local_id":1}],"mentions":[{"session_id":"g1@chatroom","local_id":5,"create_time":1700000100,"sender_username":"","message_content":"@Me who","source":"<msgsource><atuserlist>wxid_me_ab12,wxid_amy</atuserlist></msgsource>"},{"session_id":"g1@chatroom","local_id":3,"create_time":1700000100,"sender_username":"wxid_lone","message_content":"wxid_lone:\n＠all","source":"<msgsource><atuserlist>notify@all</atuserlist></msgsource>"},{"session_id":"g2@chatroom","local_id":1,"create_time":1700000050,"sender_username":"wxid_amy","message_content":"@Me there","source":"<msgsource><atuserlist>wxid_me</atuserlist></msgsource>"},{"session_id":"g1@chatroom","local_id":1,"create_time":1700000010,"sender_username":"wxid_amy","message_content":"wxid_amy:\n@Me \"hi\"","source":"<msgsource><atuserlist>wxid_me</atuserlist></msgsource>"}],"mention_groups":[{"session_id":"g1@chatroom","count":3,"latest_ts":1700000100},{"session_id":"g2@chatroom","count":1,"latest_ts":1700000050}],"diagnostics":{"scanned_dbs":2,"elapsed_ms":0,"private_session_count":4,"group_session_count":2}}"#;
    assert_eq!(footprint(&hub, 0, 0), all);
    assert_eq!(footprint(&hub, -5, i64::MIN), all);
    assert_eq!(
        footprint(&hub, T0 + 60, T0 + 150),
        r#"{"summary":{"private_inbound_people":0,"private_replied_people":0,"private_outbound_people":1,"private_reply_rate":0.0,"mention_count":2,"mention_group_count":1},"private_sessions":[{"session_id":"wxid_pal","incoming_count":0,"outgoing_count":1,"replied":false,"first_incoming_ts":0,"first_reply_ts":0,"latest_ts":1700000060,"anchor_local_id":2}],"private_segments":[{"session_id":"wxid_pal","segment_index":1,"start_ts":1700000060,"end_ts":1700000060,"duration_sec":0,"incoming_count":0,"outgoing_count":1,"message_count":1,"replied":false,"first_incoming_ts":0,"first_reply_ts":0,"anchor_local_id":2}],"mentions":[{"session_id":"g1@chatroom","local_id":5,"create_time":1700000100,"sender_username":"","message_content":"@Me who","source":"<msgsource><atuserlist>wxid_me_ab12,wxid_amy</atuserlist></msgsource>"},{"session_id":"g1@chatroom","local_id":3,"create_time":1700000100,"sender_username":"wxid_lone","message_content":"wxid_lone:\n＠all","source":"<msgsource><atuserlist>notify@all</atuserlist></msgsource>"}],"mention_groups":[{"session_id":"g1@chatroom","count":2,"latest_ts":1700000100}],"diagnostics":{"scanned_dbs":2,"elapsed_ms":0,"private_session_count":4,"group_session_count":2}}"#
    );
    assert_eq!(
        footprint(&hub, T0 + 900_000, 0),
        r#"{"summary":{"private_inbound_people":0,"private_replied_people":0,"private_outbound_people":0,"private_reply_rate":0.0,"mention_count":0,"mention_group_count":0},"private_sessions":[],"private_segments":[],"mentions":[],"mention_groups":[],"diagnostics":{"scanned_dbs":2,"elapsed_ms":0,"private_session_count":4,"group_session_count":2}}"#
    );
    let (columns, rows) = hub
        .footprint_timeline(&hub.footprint(0, 0).unwrap())
        .unwrap();
    assert_eq!(
        json!(columns).to_string(),
        r#"["Time","Kind","Conversation","Sender","Received","Sent","Replied","Content","Conversation ID"]"#
    );
    // 时间按本地时间写出，这里不核对
    let rows: Vec<String> = rows.iter().map(|row| json!(row[1..]).to_string()).collect();
    assert_eq!(
        rows,
        [
            r#"["private chat","Pal","",1,1,"yes","","wxid_pal"]"#,
            r#"["private chat","wxid_lone","",2,0,"no","","wxid_lone"]"#,
            r#"["mention","Group One","Amy","","","","@Me \"hi\"","g1@chatroom"]"#,
            r#"["mention","g2@chatroom","Amy","","","","@Me there","g2@chatroom"]"#,
            r#"["mention","Group One","","","","","@Me who","g1@chatroom"]"#,
            r#"["mention","Group One","wxid_lone","","","","＠all","g1@chatroom"]"#,
            r#"["private chat","Pal","",1,1,"yes","","wxid_pal"]"#,
            r#"["private chat","wxid_mine","",0,1,"no","","wxid_mine"]"#,
            r#"["private chat","Pal","",1,0,"no","","wxid_pal"]"#,
        ]
    );
}

/// 读不了某个会话的表（没有 `create_time`）时，足迹报告数据库层的错误。
#[test]
fn a_footprint_that_cannot_be_read() {
    let (_root, hub, _f) = common::custom_hub("st-footprint-bad", |f| {
        footprint_account(f);
        table_lacking(f, "message/message_2.db", "wxid_lone", "create_time", "");
    });
    let message = read_error(&hub.footprint(0, 0).unwrap_err());
    assert!(
        message.starts_with("native_error: bad query: select m.create_time as t,")
            && message.contains("no such column: m.create_time"),
        "{message}"
    );
}

// ── 朋友圈的数字 ──

/// 发布者带着空白、为空、只有空白的动态：发过动态的人、每人的动态数和总数。
#[test]
fn moments_whose_posters_are_blank() {
    let (_root, hub, _f) = common::custom_hub("st-sns", |f| {
        f.session_db(&[]);
        f.contact_db(&[], &[]);
        let xml = |tid, user, create_time| {
            SnsPostSpec {
                tid,
                user,
                create_time,
                desc: "post",
                kind: 1,
                media: 0,
                likes: &[],
                extra: "",
            }
            .xml()
        };
        f.sns_db_rows(&[
            (1, "wxid_pal", xml(1, "wxid_pal", T0)),
            (2, " wxid_amy ", xml(2, "wxid_amy", T0 + 100)),
            (3, "", xml(3, "wxid_lone", T0 + 200)),
            (4, "  ", xml(4, "wxid_lone", T0 + 300)),
            (5, "wxid_me", xml(5, "wxid_me", T0 + 50)),
            (6, "wxid_pal", xml(6, "wxid_pal", T0 + 150)),
            (7, "wxid_me_ab12", "not xml".to_string()),
        ]);
    });
    assert_eq!(
        hub.sns_usernames_list().unwrap(),
        ["wxid_pal", "wxid_amy", "wxid_me", "wxid_me_ab12"]
    );
    assert_eq!(
        json!(hub.sns_user_post_counts(Freshness::Fresh).unwrap()).to_string(),
        r#"{"wxid_amy":1,"wxid_lone":1,"wxid_me":1,"wxid_me_ab12":1,"wxid_pal":2}"#
    );
    assert_eq!(
        json!(hub.sns_export_stats(Freshness::Cached).unwrap()).to_string(),
        r#"{"totalPosts":7,"totalFriends":5,"myPosts":2}"#
    );
}

/// 朋友圈的数据库没有要读的列时：总数为 0，每人的动态数为空；发过动态的人报告数据库层的错误。
#[test]
fn moments_without_the_columns_to_read() {
    let (_root, hub, _f) = common::custom_hub("st-sns-bad", |f| {
        f.session_db(&[]);
        f.contact_db(&[], &[]);
        f.db_from("sns/sns.db", "create table SnsTimeLine(tid integer);");
    });
    let bad_query = "native_error: bad query: select tid, user_name, content from SnsTimeLine: no such column: user_name";
    let message = read_error(&hub.sns_usernames_list().unwrap_err());
    assert!(message.starts_with(bad_query), "{message}");
    for freshness in [Freshness::Fresh, Freshness::Cached] {
        assert_eq!(
            json!(hub.sns_export_stats(freshness).unwrap()).to_string(),
            r#"{"totalPosts":0,"totalFriends":0,"myPosts":0}"#
        );
        assert!(hub.sns_user_post_counts(freshness).unwrap().is_empty());
    }
}

// ── 类型不一的单元格 ──

/// 消息表里各种存法的格：类型为 `NULL`、0、文字，`sort_seq` 为 `NULL`、0、文字、小数，发送者为 `NULL` 和不认识的，
/// 时间为小数、文字，内容为字节（UTF-8 的、zstd 的、不是 UTF-8 的）、数和 `NULL`；`source` 为字节和 `NULL`。
fn odd_cells(f: &Fixture) {
    sessions(f, &["wxid_odd", "room@chatroom"]);
    let columns = "local_id integer primary key, server_id integer, local_type integer, sort_seq integer, \
         real_sender_id integer, create_time integer, status integer, source text, message_content, \
         compress_content, packed_info_data blob";
    let table = |session: &str, rows: &str| {
        let table = table_name_for(session);
        format!(
            "create table \"{table}\"({columns});
             insert into \"{table}\"(local_id, local_type, sort_seq, real_sender_id, create_time, source, message_content)
             values {rows};"
        )
    };
    let sql = [
        "create table Name2Id(user_name text primary key, is_session integer);
         insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_odd'), (3, 'wxid_amy');"
            .to_string(),
        table(
            "wxid_odd",
            "(1, null, null, 1, 1700000000, null, 'one'),
             (2, 0, 0, 2, 1700000010, null, 'two'),
             (3, 1, 'x', 2, 1700000020.5, null, 'again'),
             (4, 1, 1.5, null, 1700000030, null, 'again'),
             (5, 1, 1700000040000, 1, 1700000040, null, x'6279746573'),
             (6, 1, 1700000041000, 1, 1700000041, null, x'6279746573'),
             (7, 1, 1700000050000, 1, 1700000050, null, x'ff00'),
             (8, 1, 1700000051000, 1, 1700000051, null, x'ff00'),
             (9, 1, 1700000060000, 2, 1700000060, null, 1234),
             (10, 1, 1700000061000, 2, 1700000061, null, 1234),
             (11, 'abc', 1700000070000, 1, 1700000070, null, 'typed'),
             (12, 1, 1700000080000, 1, 'soon', null, 'soon'),
             (13, 1, 1700000090000, 9, 1700000090, null, null),
             (14, 1, 1700000100000, 1, 1700000100, null, x'28b52ffd20021100006869'),
             (15, 1, 1700000110000, 1, 1700000110, null, x'28b52ffd20021100006869')",
        ),
        table(
            "room@chatroom",
            "(1, 1, 1700000000000, 3, 1700000000, '<atuserlist>wxid_me</atuserlist>', 'wxid_amy: @text'),
             (2, 1, 1700000001000, null, 1700000001, cast('<atuserlist>wxid_me</atuserlist>' as blob), x'40'),
             (3, 1, 1700000002000, 3, 1700000002, cast('<atuserlist>wxid_you</atuserlist>' as blob), '@you'),
             (4, 1, 1700000003000, 9, 1700000003.5, '<atuserlist>wxid_me</atuserlist>', '@real'),
             (5, 1, 1700000004000, 2, 'soon', '<atuserlist>wxid_me</atuserlist>', '@soon'),
             (6, 'abc', 1700000005000, 3, 1700000005, '<atuserlist>wxid_me</atuserlist>', '@typed'),
             (7, 1, 1700000006000, 3, 1700000006, '<atuserlist>wxid_me</atuserlist>', 7),
             (8, 1, 1700000007000, 3, 1700000007, null, '@nobody'),
             (9, null, 1700000008000, null, 1700000008, null, null)",
        ),
    ]
    .concat()
    .replace(['\n'], " ");
    f.db_from("message/message_0.db", &sql);
}

/// 时间不是整数的消息没有时间，不计入统计；不给范围时，群里的 @ 照样列出它们。其余的格，读不成整数的按 0，
/// 读不成文字的按空文字，字节先还原压缩；有这样的格的表用 SQL 统计。
#[test]
fn odd_cells_are_counted_as_zero_or_empty() {
    let (_root, hub, _f) = common::custom_hub("st-odd", odd_cells);
    assert_eq!(
        footprint(&hub, 0, 0),
        r#"{"summary":{"private_inbound_people":1,"private_replied_people":1,"private_outbound_people":1,"private_reply_rate":1.0,"mention_count":4,"mention_group_count":1},"private_sessions":[{"session_id":"wxid_odd","incoming_count":5,"outgoing_count":8,"replied":true,"first_incoming_ts":1700000010,"first_reply_ts":1700000040,"latest_ts":1700000110,"anchor_local_id":15}],"private_segments":[{"session_id":"wxid_odd","segment_index":1,"start_ts":1700000000,"end_ts":1700000110,"duration_sec":110,"incoming_count":5,"outgoing_count":8,"message_count":13,"replied":true,"first_incoming_ts":1700000010,"first_reply_ts":1700000040,"anchor_local_id":1}],"mentions":[{"session_id":"room@chatroom","local_id":2,"create_time":1700000001,"sender_username":"","message_content":"@","source":"<atuserlist>wxid_me</atuserlist>"},{"session_id":"room@chatroom","local_id":1,"create_time":1700000000,"sender_username":"wxid_amy","message_content":"wxid_amy: @text","source":"<atuserlist>wxid_me</atuserlist>"},{"session_id":"room@chatroom","local_id":5,"create_time":0,"sender_username":"wxid_odd","message_content":"@soon","source":"<atuserlist>wxid_me</atuserlist>"},{"session_id":"room@chatroom","local_id":4,"create_time":0,"sender_username":"","message_content":"@real","source":"<atuserlist>wxid_me</atuserlist>"}],"mention_groups":[{"session_id":"room@chatroom","count":4,"latest_ts":1700000001}],"diagnostics":{"scanned_dbs":1,"elapsed_ms":0,"private_session_count":1,"group_session_count":1}}"#
    );
    let dual = json!(hub.report_dual("wxid_odd", 0, &[]).unwrap());
    let part = |report: &Value, key: &str| report[key].to_string();
    assert_eq!(
        [
            "stats",
            "topPhrases",
            "myExclusivePhrases",
            "friendExclusivePhrases",
            "initiative",
            "response",
        ]
        .map(|key| part(&dual, key)),
        [
            r#"{"totalMessages":13,"totalWords":27,"imageCount":0,"voiceCount":0,"emojiCount":0}"#,
            r#"[{"phrase":"bytes","count":2},{"phrase":"ff00","count":2},{"phrase":"hi","count":2}]"#,
            r#"[{"phrase":"bytes","count":2},{"phrase":"ff00","count":2},{"phrase":"hi","count":2}]"#,
            "[]",
            r#"{"initiated":1,"received":0}"#,
            r#"{"avg":10,"fastest":9,"slowest":10,"count":3}"#,
        ]
    );
    let annual = annual(&hub, 0);
    assert_eq!(
        [
            "totalMessages",
            "coreFriends",
            "socialInitiative",
            "responseSpeed",
            "topPhrases",
        ]
        .map(|key| part(&annual, key)),
        [
            "13",
            r#"[{"username":"wxid_odd","displayName":"wxid_odd","messageCount":13,"sentCount":8,"receivedCount":5}]"#,
            r#"{"initiatedChats":1,"receivedChats":0,"initiativeRate":100.0,"topInitiatedFriend":"wxid_odd","topInitiatedCount":1}"#,
            "null",
            r#"[{"phrase":"bytes","count":2},{"phrase":"ff00","count":2},{"phrase":"hi","count":2}]"#,
        ]
    );
    let [overall, rankings, _] = analytics(&hub);
    assert_eq!(
        overall,
        r#"{"totalMessages":13,"textMessages":12,"imageMessages":0,"voiceMessages":0,"videoMessages":0,"emojiMessages":0,"otherMessages":1,"sentMessages":8,"receivedMessages":5,"firstMessageTime":1700000000,"lastMessageTime":1700000110,"activeDays":1,"messageTypeCounts":{"0":1,"1":12}}"#
    );
    assert_eq!(
        rankings,
        r#"[{"username":"wxid_odd","displayName":"wxid_odd","wechatId":"","messageCount":13,"sentCount":8,"receivedCount":5,"lastMessageTime":1700000110}]"#
    );
    assert_eq!(
        json!(hub.group_message_ranking("room@chatroom", 0, 0, 0).unwrap()).to_string(),
        r#"[{"member":{"username":"wxid_amy","displayName":"wxid_amy"},"messageCount":5}]"#
    );
    assert_eq!(
        json!(hub.group_media_stats("room@chatroom", 0, 0).unwrap()).to_string(),
        r#"{"typeCounts":[{"type":1,"name":"Text","count":6},{"type":-1,"name":"Other","count":1}],"total":7}"#
    );
    let years = hub.report_available_years().unwrap();
    assert_eq!(
        (years.strategy.as_str(), years.years),
        ("native", vec![2023])
    );
}
