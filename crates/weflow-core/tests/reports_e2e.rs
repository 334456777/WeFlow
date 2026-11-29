//! 合成账号上的年度报告和双人报告：一年里聊得最多的人、回复的快慢、渐渐不联系的好友，以及双方最常用的表情。
//!
//! 报告按本机的时区划分日子和年份，所以这里的消息时间都按本地时间给出，测试在哪个时区运行都一样。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use chrono::TimeZone;
use weflow_native::fixture::{ContactSpec, EmoticonSpec, Fixture, MsgSpec, SessionSpec};

/// 本地时间 `y-m-d h:00` 的 Unix 秒。
fn local(y: i32, m: u32, d: u32, h: u32) -> i64 {
    chrono::Local
        .with_ymd_and_hms(y, m, d, h, 0, 0)
        .earliest()
        .unwrap()
        .timestamp()
}

/// 会话列表中 `username` 的一行，最后一条消息在 `at`。
fn session(username: &str, at: i64) -> SessionSpec<'_> {
    SessionSpec {
        username,
        summary: "",
        last_timestamp: at,
        unread: 0,
        last_msg_type: 1,
        ..Default::default()
    }
}

/// 2023 年的账号：Pal 在 11 月发来 60 条消息，每条半分钟后都有回复；Old 在上半年每天发来一条，共 110 条，
/// 10 月又发来 5 条。
fn year_with_two_friends(f: &Fixture) {
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_pal", 1, "Pal"),
            ContactSpec::new("wxid_old", 1, "Old Friend"),
        ],
        &[],
    );
    let pal_start = local(2023, 11, 1, 9);
    let old_start = local(2023, 1, 10, 12);
    f.session_db(&[
        session("wxid_pal", pal_start + 60 * 7200),
        session("wxid_old", local(2023, 10, 20, 12)),
    ]);
    let mut pal = Vec::new();
    for i in 0..60 {
        // 每两个小时一轮：Pal 先说，半分钟后回复
        let at = pal_start + i * 7200;
        pal.push(MsgSpec::text(
            2 * i + 1,
            "wxid_pal",
            at,
            &format!("news {i}"),
        ));
        pal.push(MsgSpec::text(
            2 * i + 2,
            "wxid_me",
            at + 30,
            &format!("reply {i}"),
        ));
    }
    let mut old: Vec<MsgSpec> = (0..110)
        .map(|i| MsgSpec::text(i + 1, "wxid_old", old_start + i * 86_400, "hello"))
        .collect();
    old.extend((0..5).map(|i| {
        MsgSpec::text(
            111 + i,
            "wxid_old",
            local(2023, 10, 16 + u32::try_from(i).unwrap(), 12),
            "hi",
        )
    }));
    f.message_shard(0, &[("wxid_pal", pal), ("wxid_old", old)]);
}

/// 一年的报告：两边都发了 50 条以上、条数最接近的是「互相回应」的好友，有足够多回复的会话给出回复的快慢；
/// 上半年聊得多、下半年几乎不聊的是渐渐不联系的好友。
#[test]
fn a_years_report_names_the_mutual_friend_the_reply_speed_and_the_friend_who_drifted_away() {
    let (_root, hub, _f) = common::custom_hub("report-year", year_with_two_friends);
    let a = hub.report_annual(2023).unwrap();
    assert_eq!((a.total_messages, a.total_friends), (235, 2));
    assert_eq!(a.core_friends[0].username, "wxid_pal");

    let mutual = a.mutual_friend.unwrap();
    assert_eq!(
        (
            mutual.display_name.as_str(),
            mutual.sent_count,
            mutual.received_count
        ),
        ("Pal", 60, 60)
    );
    assert!(
        (mutual.ratio - 1.0).abs() < f64::EPSILON,
        "{}",
        mutual.ratio
    );

    let speed = a.response_speed.unwrap();
    assert_eq!(
        (
            speed.fastest_friend.as_str(),
            speed.fastest_time,
            speed.avg_response_time
        ),
        ("Pal", 30, 30)
    );

    let lost = a.lost_friend.unwrap();
    assert_eq!(
        (lost.username.as_str(), lost.display_name.as_str()),
        ("wxid_old", "Old Friend")
    );
    assert_eq!((lost.early_count, lost.late_count), (110, 5));
    assert_eq!(lost.period_desc, "2023年上半年");
}

/// 所有年份的报告以有消息的第一天和最后一天的中点分成前后两段，
/// 前一段聊了 100 条以上、后一段不到五分之一的好友是渐渐不联系的。
#[test]
fn an_all_years_report_compares_the_halves_of_the_whole_chat_history() {
    let (_root, hub, _f) = common::custom_hub("report-all-years", year_with_two_friends);
    let lost = hub.report_annual(0).unwrap().lost_friend.unwrap();
    assert_eq!(lost.username, "wxid_old");
    assert_eq!((lost.early_count, lost.late_count), (110, 5));
    assert_eq!(lost.period_desc, "这段时间以来");
}

/// 今年的报告比较的是最近 12 个月：前半年聊了 80 条以上、后半年不到五分之一的好友是渐渐不联系的，
/// 那些消息可以在去年。
#[test]
fn this_years_report_compares_the_last_twelve_months() {
    let now = chrono::Utc::now().timestamp();
    let early = now - 300 * 86_400;
    let late = now - 30 * 86_400;
    let (_root, hub, _f) = common::custom_hub("report-this-year", |f| {
        f.contact_db(&[ContactSpec::new("wxid_away", 1, "Away")], &[]);
        f.session_db(&[session("wxid_away", late + 2)]);
        let mut messages: Vec<MsgSpec> = (0..90)
            .map(|i| MsgSpec::text(i + 1, "wxid_away", early + i * 60, "hey"))
            .collect();
        messages.extend((0..3).map(|i| MsgSpec::text(91 + i, "wxid_away", late + i, "hey")));
        f.message_shard(0, &[("wxid_away", messages)]);
    });
    let year = chrono::Datelike::year(&chrono::Local::now());
    let lost = hub.report_annual(year).unwrap().lost_friend.unwrap();
    assert_eq!(
        (
            lost.display_name.as_str(),
            lost.early_count,
            lost.late_count
        ),
        ("Away", 90, 3)
    );
    assert_eq!(lost.period_desc, "去年的这个时候");
}

/// 可以生成报告的年份是私聊里有消息的年份，不论消息在哪个分片；没有私聊会话时报错。
#[test]
fn report_years_are_those_of_the_private_chats_in_every_shard() {
    let (_root, hub, _f) = common::custom_hub("report-years-shards", |f| {
        f.session_db(&[
            session("wxid_pal", local(2023, 5, 1, 12)),
            session("room@chatroom", local(2024, 5, 1, 12)),
        ]);
        f.message_shard(
            0,
            &[(
                "wxid_pal",
                vec![MsgSpec::text(1, "wxid_pal", local(2021, 3, 1, 12), "old")],
            )],
        );
        f.message_shard(
            1,
            &[
                (
                    "wxid_pal",
                    vec![MsgSpec::text(1, "wxid_pal", local(2023, 5, 1, 12), "new")],
                ),
                // 群聊不算
                (
                    "room@chatroom",
                    vec![MsgSpec::text(
                        1,
                        "wxid_pal",
                        local(2024, 5, 1, 12),
                        "wxid_pal:\nhi",
                    )],
                ),
            ],
        );
    });
    let years = hub.report_available_years().unwrap();
    assert_eq!(years.years, [2023, 2021]);
    assert_eq!(years.strategy, "native");

    let (_root, groups_only, _f) = common::custom_hub("report-years-none", |f| {
        f.session_db(&[session("room@chatroom", local(2024, 5, 1, 12))]);
        f.message_shard(0, &[("room@chatroom", vec![])]);
    });
    let err = groups_only.report_available_years().unwrap_err();
    assert_eq!(err.message, "no message sessions found");
    let err = groups_only.report_annual(2024).unwrap_err();
    assert_eq!(err.message, "no message sessions found");
}

/// 双人报告中双方最常用的表情：同一个表情有的消息带地址、有的不带时用带的那个；
/// 消息里都没有地址时用表情数据库为它记的地址；没有 md5 的表情和其他消息不算。
#[test]
fn the_top_stickers_of_a_dual_report_take_an_address_wherever_one_is_known() {
    const MINE: &str = "11111111111111111111111111111111";
    const THEIRS: &str = "22222222222222222222222222222222";
    let at = local(2023, 6, 1, 10);
    let sticker = |id: i64, from: &'static str, after: i64, md5: &str, url: Option<&str>| {
        let url = url.map(|u| format!(" cdnurl=\"{u}\"")).unwrap_or_default();
        MsgSpec::text(
            id,
            from,
            at + after,
            &format!("<msg><emoji md5=\"{md5}\"{url}/></msg>"),
        )
        .of_type(47)
    };
    let (_root, hub, _f) = common::custom_hub("report-dual-stickers", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_pal", 1, "Pal"),
            ],
            &[],
        );
        f.session_db(&[session("wxid_pal", at + 100)]);
        f.emoticon_db(
            &[EmoticonSpec {
                md5: THEIRS,
                caption: "",
                cdn_url: "https://emoji.example/theirs",
                extern_url: "",
            }],
            &[],
        );
        f.message_shard(
            0,
            &[(
                "wxid_pal",
                vec![
                    sticker(1, "wxid_me", 0, MINE, None),
                    sticker(2, "wxid_me", 10, MINE, Some("https://emoji.example/mine")),
                    sticker(3, "wxid_pal", 20, THEIRS, None),
                    MsgSpec::text(4, "wxid_pal", at + 30, "<msg><emoji/></msg>").of_type(47),
                    MsgSpec::text(5, "wxid_pal", at + 40, "just words"),
                ],
            )],
        );
    });
    let s = hub.report_dual("wxid_pal", 2023, &[]).unwrap().stats;
    assert_eq!(s.emoji_count, 4);
    assert_eq!(
        (
            s.my_top_emoji_md5.as_deref(),
            s.my_top_emoji_count,
            s.my_top_emoji_url.as_deref()
        ),
        (Some(MINE), Some(2), Some("https://emoji.example/mine"))
    );
    assert_eq!(
        (
            s.friend_top_emoji_md5.as_deref(),
            s.friend_top_emoji_count,
            s.friend_top_emoji_url.as_deref()
        ),
        (Some(THEIRS), Some(1), Some("https://emoji.example/theirs"))
    );
}

/// 报告里朋友圈的动态数是自己发的条数：自己没有发过动态时，所有年份和单独一年的报告都是 0，
/// 不算好友发的（[#1456](https://github.com/334456777/WeFlow/issues/1456)）。
#[test]
fn the_moments_post_count_in_a_report_counts_only_the_owners_own_posts() {
    use weflow_native::fixture::SnsPostSpec;
    let (_root, hub, _f) = common::custom_hub("report-sns-own", |f| {
        year_with_two_friends(f);
        let post = |tid, user, create_time| SnsPostSpec {
            tid,
            user,
            create_time,
            desc: "a friend's post",
            kind: 1,
            media: 0,
            likes: &[],
            extra: "",
        };
        f.sns_db(&[
            post(3001, "wxid_pal", local(2023, 6, 1, 12)),
            post(3002, "wxid_old", local(2023, 7, 1, 12)),
        ]);
    });
    let posts = [0, 2023].map(|year| {
        let sns = hub.report_annual(year).unwrap().sns_stats;
        sns.map(|s| s.total_posts)
    });
    assert_eq!(posts, [Some(0), Some(0)], "all years, 2023");
}
