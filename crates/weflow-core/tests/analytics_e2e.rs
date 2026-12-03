//! 合成账号上私聊的统计分析：排行、时间分布和排除名单。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use serde_json::{json, Value};

fn sum(v: &Value) -> i64 {
    v.as_object()
        .unwrap()
        .values()
        .map(|n| n.as_i64().unwrap())
        .sum()
}

#[test]
fn rankings_and_time_distribution() {
    let (_root, hub) = common::mock_hub("an-rank");
    let r = json!(hub.analytics_contact_rankings(10, 0, 0).unwrap());
    assert_eq!(
        r.as_array().unwrap().len(),
        1,
        "only private chats with messages are ranked: bob"
    );
    assert_eq!(r[0]["username"], "wxid_bob");
    assert_eq!(r[0]["displayName"], "Bobby");
    assert_eq!(r[0]["wechatId"], "bobby_id");
    assert_eq!(r[0]["messageCount"], 5);
    assert_eq!(r[0]["sentCount"], 2);
    assert_eq!(hub.analytics_contact_rankings(1, 0, 0).unwrap().len(), 1);

    let t = json!(hub.analytics_time_distribution().unwrap());
    // 小时和星期按本地时间算，所以只检查总数和形状，不检查落在哪个小时
    assert_eq!(t["hourlyDistribution"].as_object().unwrap().len(), 24);
    assert_eq!(sum(&t["hourlyDistribution"]), 5);
    let weekdays = t["weekdayDistribution"].as_object().unwrap();
    assert!(
        weekdays.keys().all(|k| ("1"..="7").contains(&k.as_str())),
        "Sunday is 7, not 0: {weekdays:?}"
    );
    assert_eq!(sum(&t["weekdayDistribution"]), 5);
    assert_eq!(t["monthlyDistribution"]["2023-11"], 5);
}

/// 上限为 0 时列出所有参与排行的私聊，与其他列表一样（#1047）。
#[test]
fn a_limit_of_zero_ranks_every_chat() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, T0};
    let (_root, hub, _f) = common::custom_hub("an-rank-all", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
                ContactSpec::new("wxid_carol", 1, "Carol"),
            ],
            &[],
        );
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[session("wxid_bob"), session("wxid_carol")]);
        f.message_shard(
            0,
            &[
                (
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, "hello"),
                        MsgSpec::text(2, "wxid_me", T0 + 1, "hi"),
                    ],
                ),
                (
                    "wxid_carol",
                    vec![MsgSpec::text(1, "wxid_carol", T0, "hey")],
                ),
            ],
        );
    });
    let ranked = |limit| hub.analytics_contact_rankings(limit, 0, 0).unwrap();
    assert_eq!(ranked(1).len(), 1);
    assert_eq!(ranked(2).len(), 2);
    let all = ranked(0);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].username, "wxid_bob", "the most messages first");
}

/// 消息的时间都晚于电脑现在的时间（电脑的时钟慢了）时，数据库层按「到现在为止」统计出 0 条，
/// 统计改为逐批读出每条消息再数：总数、收发、类型、时间分布和排行都数到这些消息，星期日记作 7。
#[test]
fn messages_after_now_are_counted_one_by_one() {
    use chrono::{Datelike, Local, TimeZone};
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, DAY};
    // 两天之后的第一个星期日的本地中午
    let mut day = (Local::now() + chrono::Duration::days(2)).date_naive();
    while day.weekday() != chrono::Weekday::Sun {
        day = day.succ_opt().unwrap();
    }
    let noon = Local
        .from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap())
        .earliest()
        .unwrap()
        .timestamp();
    let (_root, hub, _f) = common::custom_hub("an-after-now", |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
            ],
            &[],
        );
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: noon + 120,
            last_msg_type: 3,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", noon, "hello"),
                    MsgSpec::text(2, "wxid_me", noon + 60, "hi"),
                ],
            )],
        );
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(
                    3,
                    "wxid_bob",
                    noon + 120,
                    "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
                )
                .of_type(3)],
            )],
        );
    });
    let overall = hub.analytics_overall_statistics().unwrap();
    assert_eq!(
        (
            overall.total_messages,
            overall.sent_messages,
            overall.received_messages,
            overall.text_messages,
            overall.image_messages,
        ),
        (3, 1, 2, 2, 1)
    );
    assert_eq!(overall.first_message_time, Some(noon));
    assert_eq!(overall.last_message_time, Some(noon + 120));
    let t = json!(hub.analytics_time_distribution().unwrap());
    assert_eq!(t["weekdayDistribution"], json!({ "7": 3 }));
    assert_eq!(t["hourlyDistribution"]["12"], 3);
    assert_eq!(
        t["monthlyDistribution"][format!("{}-{:02}", day.year(), day.month())],
        3
    );
    let ranked = json!(hub.analytics_contact_rankings(10, 0, 0).unwrap());
    assert_eq!(
        (
            &ranked[0]["username"],
            &ranked[0]["messageCount"],
            &ranked[0]["sentCount"]
        ),
        (&json!("wxid_bob"), &json!(3), &json!(1))
    );
    // 时间范围早于这些消息时一条也不数
    let earlier = hub
        .analytics_contact_rankings(10, noon - 2 * DAY, noon - DAY)
        .unwrap();
    assert!(earlier.is_empty(), "{earlier:?}");
}

/// 发送时间为负的消息不计入统计：数据库层的统计不数它们，逐批读出再数时同样不数（#1599）。
#[test]
fn messages_before_the_epoch_are_not_counted_one_by_one_either() {
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let (_root, hub, _f) = common::custom_hub("an-before-epoch", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", -3600, "hello"),
                    MsgSpec::text(2, "wxid_me", -60, "hi").with_sort_seq(T0 * 1000),
                ],
            )],
        );
    });
    let overall = hub.analytics_overall_statistics().unwrap();
    assert_eq!(
        (overall.total_messages, overall.active_days),
        (0, 0),
        "{overall:?}"
    );
    assert_eq!(overall.first_message_time, None);
    assert!(hub.analytics_contact_rankings(10, 0, 0).unwrap().is_empty());
}

#[test]
fn exclusion_list_roundtrip_and_candidates() {
    let (root, hub) = common::mock_hub("an-exclude");
    assert!(hub.analytics_excluded_usernames().unwrap().is_empty());
    let cand = hub.analytics_exclude_candidates().unwrap();
    assert!(cand.iter().any(|c| c.username == "wxid_bob"
        && c.display_name == "Bobby"
        && c.wechat_id == "bobby_id"));
    assert!(!cand.iter().any(|c| c.username == "room1@chatroom"));

    let saved = hub
        .analytics_set_excluded_usernames(&[
            "  WXID_Bob ".into(),
            "wxid_bob".into(),
            String::new(),
            "Ghost".into(),
        ])
        .unwrap();
    assert_eq!(saved, vec!["wxid_bob", "ghost"]);
    assert_eq!(hub.analytics_excluded_usernames().unwrap(), saved);
    let persisted = std::fs::read_to_string(root.join("home/config.json")).unwrap();
    assert!(persisted.contains("analytics_excluded_usernames"));

    // 排除的会话不计入汇总，但仍在候选中，可以再选
    let err = hub.analytics_overall_statistics().unwrap_err();
    assert!(
        err.message.contains("no message sessions"),
        "{}",
        err.message
    );
    let cand = hub.analytics_exclude_candidates().unwrap();
    assert!(cand.iter().any(|c| c.username == "ghost"));
    assert!(cand.iter().any(|c| c.username == "wxid_bob"));
    assert_eq!(
        hub.analytics_set_excluded_usernames(&[]).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        hub.analytics_overall_statistics().unwrap().total_messages,
        5
    );
}
