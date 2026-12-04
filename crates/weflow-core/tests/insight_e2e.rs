//! 用假模型服务测试 AI 见解：连接测试、触发、活动分析与冷却、静默扫描和足迹的总结，两种接口格式都测。
#![cfg(target_os = "linux")]
mod common;

use serde_json::json;
use weflow_core::insight::RecordFilters;
use weflow_fake_model::{FakeModel, KEY};

/// 指向假模型服务的模型接口设置（接口格式 `format`、模型 `model`），并为 `filter` 中的会话打开见解。
fn hub_with_ai(
    tag: &str,
    fake: &FakeModel,
    format: &str,
    model: &str,
    filter: &[&str],
) -> (
    weflow_native::fixture::TestDir,
    weflow_core::services::ServiceHub,
) {
    common::mock_hub_with(tag, ai_settings(fake, format, model, filter))
}

/// [`hub_with_ai`] 给档案的设置。
fn ai_settings(
    fake: &FakeModel,
    format: &str,
    model: &str,
    filter: &[&str],
) -> impl FnOnce(&mut weflow_core::config::ProfileConfig) {
    let filter: Vec<serde_json::Value> = filter.iter().map(|s| json!(s)).collect();
    let base = if format == "anthropic" {
        fake.anthropic_base_url()
    } else {
        fake.openai_base_url()
    };
    let (format, model) = (format.to_string(), model.to_string());
    move |p| {
        p.ai_model_api_format = Some(format);
        p.ai_model_api_base_url = Some(base);
        p.ai_model_api_key = Some(KEY.into());
        p.ai_model_api_model = Some(model);
        p.ai_insight_enabled = Some(true);
        p.extra
            .insert("ai_insight_filter_mode".into(), json!("whitelist"));
        p.extra
            .insert("ai_insight_filter_list".into(), json!(filter));
        p.extra
            .insert("ai_insight_allow_context".into(), json!(true));
        p.extra.insert("ai_footprint_enabled".into(), json!(true));
    }
}

/// 连到 `fixture` 的账号的 hub，输出放在 `root` 下，与新进程建的一样：之前连到同一文件夹的 hub 的状态不共享，
/// 只共享文件。
fn hub_over(
    root: &std::path::Path,
    fixture: &weflow_native::fixture::Fixture,
    settings: impl FnOnce(&mut weflow_core::config::ProfileConfig),
) -> weflow_core::services::ServiceHub {
    common::hub_for_account(
        root,
        &fixture.account_dir,
        &fixture.key_hex(),
        "wxid_me_ab12",
        settings,
    )
}

/// 引擎启动时会话里已有的消息不算活动，前几次检查和重启之后都不算：不请求模型，也不写见解（#1140）。
#[tokio::test]
async fn activity_starts_from_the_messages_there_when_the_engine_starts() {
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-activity-start");
    let fixture = weflow_native::fixture::Fixture::standard(&root.join("data"));
    let filter = ["wxid_bob", "room1@chatroom"];
    for _ in 0..2 {
        // 新建一个 hub 就是重启
        let hub = hub_over(
            &root,
            &fixture,
            ai_settings(&fake, "openai", "fake-chat", &filter),
        );
        for _ in 0..3 {
            hub.insight_analyze_activity(&mut |_| {}).await;
        }
    }
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
    let hub = hub_over(
        &root,
        &fixture,
        ai_settings(&fake, "openai", "fake-chat", &filter),
    );
    assert_eq!(hub.insight_list_records(&RecordFilters::default()).total, 0);

    // 由引擎自己选会话（最近的、没被黑名单排除的会话）时也一样
    let hub = hub_over(&root, &fixture, |p| {
        ai_settings(&fake, "openai", "fake-chat", &[])(p);
        p.extra
            .insert("ai_insight_filter_mode".into(), json!("blacklist"));
    });
    for _ in 0..3 {
        hub.insight_analyze_activity(&mut |_| {}).await;
    }
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
}

/// 比引擎启动更晚的消息只算一次活动；重启后，从记录中读出的冷却时间让它不会再写一次见解（#1140）。
#[tokio::test]
async fn a_new_message_is_activity_once_across_restarts() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec};
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-activity-new");
    let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
    // 在引擎启动（即现在）之后：测试和 hub 用的是同一个时钟
    let later = chrono::Utc::now().timestamp() + 600;
    fixture.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me Nick"),
            ContactSpec::new("wxid_bob", 1, "Bob"),
        ],
        &[],
    );
    fixture.session_db(&[SessionSpec {
        username: "wxid_bob",
        summary: "news",
        last_timestamp: later,
        unread: 1,
        last_msg_type: 1,
        ..Default::default()
    }]);
    fixture.message_shard(
        0,
        &[(
            "wxid_bob",
            vec![
                MsgSpec::text(1, "wxid_bob", later - 86_400, "yesterday"),
                MsgSpec::text(2, "wxid_bob", later, "news"),
            ],
        )],
    );
    let settings = || ai_settings(&fake, "openai", "fake-chat", &["wxid_bob"]);

    let hub = hub_over(&root, &fixture, settings());
    let mut got = Vec::new();
    for _ in 0..3 {
        hub.insight_analyze_activity(&mut |r| got.push(r.clone()))
            .await;
    }
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        (got[0].session_id.as_str(), got[0].trigger_reason.as_str()),
        ("wxid_bob", "activity")
    );
    assert_eq!(fake.requests().len(), 1);

    let restarted = hub_over(&root, &fixture, settings());
    for _ in 0..3 {
        restarted
            .insight_analyze_activity(&mut |r| got.push(r.clone()))
            .await;
    }
    assert_eq!(
        got.len(),
        1,
        "the cooldown holds across the restart: {got:?}"
    );
    assert_eq!(fake.requests().len(), 1);
}

/// 冷却期间到的新消息不触发活动见解，冷却结束后再触发一次；名单的两种模式相同（#1340）。
#[tokio::test]
async fn a_message_during_the_cooldown_is_activity_when_it_ends() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec};
    for mode in ["whitelist", "blacklist"] {
        let fake = FakeModel::start().unwrap();
        let root = common::temp_dir(&format!("ins-activity-cooldown-{mode}"));
        let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
        fixture.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
            ],
            &[],
        );
        // 时间都在引擎启动（即现在）之后
        let first = chrono::Utc::now().timestamp() + 600;
        let second = first + 60;
        let write_chat = |messages: Vec<MsgSpec>, last: i64| {
            fixture.session_db(&[SessionSpec {
                username: "wxid_bob",
                summary: "news",
                last_timestamp: last,
                unread: 1,
                last_msg_type: 1,
                ..Default::default()
            }]);
            fixture.message_shard(0, &[("wxid_bob", messages)]);
        };
        let settings = |cooldown: u32| {
            // whitelist 列出 Bob；blacklist 的名单为空，引擎自己选会话
            let list: &[&str] = if mode == "whitelist" {
                &["wxid_bob"]
            } else {
                &[]
            };
            let base = ai_settings(&fake, "openai", "fake-chat", list);
            move |p: &mut weflow_core::config::ProfileConfig| {
                base(p);
                p.extra.insert("ai_insight_filter_mode".into(), json!(mode));
                p.extra
                    .insert("ai_insight_cooldown_minutes".into(), json!(cooldown));
            }
        };

        write_chat(vec![MsgSpec::text(1, "wxid_bob", first, "news")], first);
        let hub = hub_over(&root, &fixture, settings(120));
        let mut got = Vec::new();
        hub.insight_analyze_activity(&mut |r| got.push(r.clone()))
            .await;
        assert_eq!(got.len(), 1, "{mode}: {got:?}");

        // 冷却期间来了一条新消息，之后重启：引擎自己选会话时，会话列表要隔 15 分钟才重读，
        // 重启后马上读到它；冷却时间从记录里算
        write_chat(
            vec![
                MsgSpec::text(1, "wxid_bob", first, "news"),
                MsgSpec::text(2, "wxid_bob", second, "more news"),
            ],
            second,
        );
        let hub = hub_over(&root, &fixture, settings(120));
        for _ in 0..2 {
            hub.insight_analyze_activity(&mut |r| got.push(r.clone()))
                .await;
        }
        assert_eq!(got.len(), 1, "{mode}: still cooling: {got:?}");

        // 冷却结束：服务每次都重读配置文件，把冷却时间改成 0 写进去
        let mut config = weflow_core::config::ConfigStore::default();
        let p = config.profiles.get_mut("default").unwrap();
        p.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
        p.decrypt_key = Some(fixture.key_hex());
        p.wxid = Some("wxid_me_ab12".into());
        settings(0)(p);
        config.save(&root.join("home/config.json")).unwrap();
        for _ in 0..2 {
            hub.insight_analyze_activity(&mut |r| got.push(r.clone()))
                .await;
        }
        assert_eq!(
            got.len(),
            2,
            "{mode}: the message waited out the cooldown: {got:?}"
        );
        assert_eq!(fake.requests().len(), 2, "{mode}");
    }
}

/// 没有名单可依时，引擎自己选的会话都是人：文件传输助手和公众号在会话列表中更靠前，静默的时间也一样长，
/// 但不指定会话的 `insight trigger`、静默扫描和活动分析都跳过它们（#1249）。
#[tokio::test]
async fn the_engine_picks_people_itself_not_the_file_helper_or_official_accounts() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec};
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-picks-people");
    let now = chrono::Utc::now().timestamp();
    let silent = now - 10 * 86_400;
    // 在引擎启动（即现在）之后：测试和 hub 用的是同一个时钟
    let later = now + 600;
    // 列表中先是文件传输助手，再是公众号，最后是这个人
    let ids = [("filehelper", 2), ("gh_news", 1), ("wxid_bob", 0)];
    let account = |root: &std::path::Path, base: i64| {
        let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
        fixture.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("filehelper", 1, "File Transfer"),
                ContactSpec::new("gh_news", 1, "News"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
            ],
            &[],
        );
        let sessions: Vec<SessionSpec<'_>> = ids
            .iter()
            .map(|&(id, newer)| SessionSpec {
                username: id,
                summary: "hi",
                last_timestamp: base + newer,
                unread: 1,
                last_msg_type: 1,
                ..Default::default()
            })
            .collect();
        fixture.session_db(&sessions);
        let messages: Vec<_> = ids
            .iter()
            .map(|&(id, newer)| (id, vec![MsgSpec::text(1, id, base + newer, "hi")]))
            .collect();
        fixture.message_shard(0, &messages);
        fixture
    };
    let blacklist = |p: &mut weflow_core::config::ProfileConfig| {
        ai_settings(&fake, "openai", "fake-chat", &[])(p);
        p.extra
            .insert("ai_insight_filter_mode".into(), json!("blacklist"));
    };

    let fixture = account(&root, silent);
    let hub = hub_over(&root, &fixture, blacklist);
    hub.insight_trigger_test().await.unwrap();
    assert_eq!(hub.insight_silence_scan(&mut |_| {}).await, 1);
    let written: Vec<_> = hub
        .insight_list_records(&RecordFilters::default())
        .records
        .into_iter()
        .map(|r| (r.session_id, r.trigger_reason))
        .collect();
    assert_eq!(written.len(), 2, "{written:?}");
    assert!(
        written.iter().all(|(id, _)| id == "wxid_bob"),
        "{written:?}"
    );

    let root = common::temp_dir("ins-picks-people-activity");
    let fixture = account(&root, later);
    let hub = hub_over(&root, &fixture, blacklist);
    let mut got = Vec::new();
    for _ in 0..4 {
        hub.insight_analyze_activity(&mut |r| got.push(r.session_id.clone()))
            .await;
    }
    assert_eq!(got, ["wxid_bob"]);
}

/// 一段静默只提醒一次：在新消息结束这段静默之前，第二次扫描和重启后的扫描都不再写见解（#1140）。
#[tokio::test]
async fn a_silence_is_told_once() {
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-silence-once");
    let fixture = weflow_native::fixture::Fixture::standard(&root.join("data"));
    let settings = || ai_settings(&fake, "openai", "fake-chat", &["wxid_bob"]);
    let hub = hub_over(&root, &fixture, settings());
    assert_eq!(hub.insight_silence_scan(&mut |_| {}).await, 1);
    assert_eq!(hub.insight_silence_scan(&mut |_| {}).await, 0);
    let restarted = hub_over(&root, &fixture, settings());
    assert_eq!(restarted.insight_silence_scan(&mut |_| {}).await, 0);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(
        restarted
            .insight_list_records(&RecordFilters::default())
            .total,
        1
    );
}

#[tokio::test]
async fn connection_test_says_where_it_asked_and_what_came_back() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai("ins-test", &fake, "openai", "fake-chat", &[]);
    let r = hub.insight_test_connection().await.unwrap();
    assert!(r.message.unwrap().contains("connection successful"));
    let probe = r.probe.unwrap();
    assert!(
        probe.endpoint.ends_with("/v1/chat/completions"),
        "{probe:?}"
    );
    assert_eq!(
        (probe.model.as_str(), probe.reply.as_str()),
        ("fake-chat", "connection successful")
    );
    let request = &fake.requests()[0];
    assert_eq!(request.path, "/v1/chat/completions", "no second /v1");
    assert_eq!(request.json().unwrap()["model"], "fake-chat");
}

#[tokio::test]
async fn trigger_test_builds_context_and_stores_a_record() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai("ins-trigger", &fake, "openai", "fake-chat", &["wxid_bob"]);
    hub.insight_trigger_test().await.unwrap();
    let body = fake.requests()[0].json().unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.contains("Recent chat history"),
        "context section present: {user}"
    );
    assert!(user.contains("Give your insight"), "{user}");
    assert!(user.contains("Current system time"), "{user}");

    let list = hub.insight_list_records(&RecordFilters::default());
    assert_eq!((list.total, list.unread_count), (1, 1));
    let rec = &list.records[0];
    assert_eq!(rec.session_id, "wxid_bob");
    assert_eq!(rec.trigger_reason, "test");
    assert!(!rec.insight.is_empty());
    let id = rec.id.clone();
    let full = serde_json::to_value(hub.insight_get_record(&id).unwrap()).unwrap();
    let log = &full["record"]["log"];
    assert_eq!(
        (log["format"].as_str(), log["model"].as_str()),
        (Some("openai"), Some("fake-chat"))
    );
    assert!(log["endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/v1/chat/completions"));
    assert_eq!(log["finalInsight"], rec.insight.as_str());
    assert_eq!(hub.insight_mark_record_read(&id).unwrap().id, id);
    assert_eq!(
        hub.insight_list_records(&RecordFilters::default())
            .unread_count,
        0
    );
    assert_eq!(hub.insight_today_stats().len(), 1);
    assert_eq!(
        hub.insight_clear_records(&RecordFilters::default())
            .unwrap()
            .removed,
        1
    );
}

/// 会话的一个消息库缺少要用的表或列时，提问带上另一个库里的聊天记录；那个库读不出来时不提问（#1643）。
#[tokio::test]
async fn a_prompt_carries_the_chat_of_the_databases_that_can_be_read() {
    use weflow_native::fixture::{Fixture, MsgSpec, SessionSpec, T0};
    for item in ["Name2Id", "create_time", "status"] {
        let fake = FakeModel::start().unwrap();
        let root = common::temp_dir("ins-partial");
        let fixture = Fixture::new(&root.join("data"), "wxid_me_ab12");
        fixture.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            ..Default::default()
        }]);
        let said = |id, text| vec![MsgSpec::text(id, "wxid_bob", T0 + id, text)];
        let lacking = ("wxid_bob", said(1, "in the one that lacks"));
        fixture.message_shard_lacking(0, &[lacking], &[item]);
        fixture.message_shard(1, &[("wxid_bob", said(2, "in the other"))]);
        let settings = || ai_settings(&fake, "openai", "fake-chat", &["wxid_bob"]);
        let hub = hub_over(&root, &fixture, settings());
        hub.insight_trigger_session("wxid_bob").await.unwrap();
        let body = fake.requests()[0].json().unwrap();
        let user = body["messages"][1]["content"].as_str().unwrap();
        assert!(
            user.contains("in the other") && !user.contains("in the one that lacks"),
            "{item}: {user}"
        );
        common::damage(&fixture, "message/message_1.db");
        assert!(hub.insight_trigger_session("wxid_bob").await.is_err());
        assert_eq!(fake.requests().len(), 1, "{item}");
    }
}

#[tokio::test]
async fn an_anthropic_model_writes_insights_too() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai(
        "ins-anthropic",
        &fake,
        "anthropic",
        "fake-claude",
        &["wxid_bob"],
    );
    let r = hub.insight_trigger_session("wxid_bob").await.unwrap();
    let request = &fake.requests()[0];
    assert_eq!(request.path, "/v1/messages");
    let body = request.json().unwrap();
    assert!(
        body["system"].as_str().unwrap().contains("Insight"),
        "{body}"
    );
    let id = r.record.unwrap().id;
    let full = serde_json::to_value(hub.insight_get_record(&id).unwrap()).unwrap();
    assert_eq!(full["record"]["log"]["format"], "anthropic");
}

#[tokio::test]
async fn a_failed_trigger_says_why() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai("ins-fail", &fake, "openai", "fake-quota", &["wxid_bob"]);
    let message = hub
        .insight_trigger_test()
        .await
        .unwrap_err()
        .message
        .clone();
    assert!(
        message.contains("HTTP 429") && message.contains("insufficient_quota"),
        "{message}"
    );
    assert_eq!(hub.insight_list_records(&RecordFilters::default()).total, 0);

    let (_root2, skip) = hub_with_ai("ins-fail-skip", &fake, "openai", "fake-skip", &["wxid_bob"]);
    let message = skip
        .insight_trigger_session("wxid_bob")
        .await
        .unwrap_err()
        .message
        .clone();
    assert!(message.contains("SKIP"), "{message}");
    assert!(
        !message.contains("ai_insight_allow_context"),
        "the chat was sent: {message}"
    );
}

#[tokio::test]
async fn silence_scan_and_skip_answers() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai("ins-silence", &fake, "openai", "fake-chat", &["wxid_bob"]);
    let mut got = Vec::new();
    let n = hub.insight_silence_scan(&mut |r| got.push(r.clone())).await;
    assert_eq!(n, 1, "only the whitelisted silent private chat");
    assert_eq!(got[0].trigger_reason, "silence");
    assert!(got[0].log.user_prompt.contains("days since you contacted"));

    let (_root2, hub2) = hub_with_ai("ins-skip", &fake, "anthropic", "fake-skip", &["wxid_bob"]);
    assert_eq!(hub2.insight_silence_scan(&mut |_| {}).await, 0);
    assert_eq!(
        hub2.insight_list_records(&RecordFilters::default()).total,
        0,
        "SKIP answers are dropped"
    );
}

#[tokio::test]
async fn footprint_summary_formats_the_prompt() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = hub_with_ai("ins-foot", &fake, "anthropic", "fake-claude", &[]);
    let payload = json!({
        "range_label": "Last 7 days",
        // 账号所有者发过消息的 6 个私聊里，有 2 个对方从没发过消息：回复的人数是双方都发过的 4 个（#1348）
        "summary": { "private_inbound_people": 5, "private_outbound_people": 6, "private_replied_people": 4, "private_reply_rate": 0.8, "mention_count": 2, "mention_group_count": 1 },
        "private_segments": [{ "display_name": "Bob", "incoming_count": 3, "outgoing_count": 2, "message_count": 5, "replied": true }],
        "mention_groups": [{ "display_name": "Team", "count": 2 }]
    });
    let r = hub.insight_footprint_summary(&payload).await.unwrap();
    assert!(r.insight.unwrap().contains("steady pace"));
    let body = fake.requests()[0].json().unwrap();
    let user = body["messages"][0]["content"].as_str().unwrap();
    // 回复率 = 回复的人数 / 有聊天的人数 = 4 / 5
    assert!(user.contains("People chatted with: 5\n"), "{user}");
    assert!(user.contains("People I replied to: 4\n"), "{user}");
    assert!(user.contains("Reply rate: 80.0%"), "{user}");
    assert!(user.contains("@-mentions of me: 2\n"), "{user}");
    assert!(user.contains("Groups involved: 1\n"), "{user}");
    assert!(
        user.contains("1. Bob (in 3/out 2/total 5/replied)"),
        "{user}"
    );
    assert!(user.contains("1. Team (@-mentioned me 2 times)"), "{user}");
}

/// 没有开启足迹总结时不请求模型，报错说明在哪里开启。
#[tokio::test]
async fn a_footprint_summary_needs_it_turned_on() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = common::mock_hub_with("ins-foot-off", |p| {
        ai_settings(&fake, "openai", "fake-chat", &[])(p);
        p.extra.insert("ai_footprint_enabled".into(), json!(false));
    });
    let err = hub.insight_footprint_summary(&json!({})).await.unwrap_err();
    assert!(
        err.message.contains("AI Footprint summary"),
        "{}",
        err.message
    );
    assert!(fake.requests().is_empty());
}

/// `insight models` 列出服务提供的模型，两种接口格式都从 `/v1/models` 读（Anthropic 格式一次要 1000 个）；
/// 既没有密钥也没有基础地址时报配置错误。
#[tokio::test]
async fn the_models_the_service_offers_are_listed_in_either_format() {
    let fake = FakeModel::start().unwrap();
    for (format, path) in [
        ("openai", "/v1/models"),
        ("anthropic", "/v1/models?limit=1000"),
    ] {
        let (_root, hub) = hub_with_ai(
            &format!("ins-models-{format}"),
            &fake,
            format,
            "fake-chat",
            &[],
        );
        let list = hub.insight_models().await.unwrap();
        assert!(list.endpoint.ends_with(path), "{format}: {}", list.endpoint);
        let ids: Vec<&str> = list.models.iter().map(|m| m.id.as_str()).collect();
        assert!(
            ids.contains(&"fake-chat") && ids.contains(&"fake-claude"),
            "{format}: {ids:?}"
        );
    }
    let (_root, hub) = common::mock_hub("ins-models-unset");
    let err = hub.insight_models().await.unwrap_err();
    assert_eq!(err.code, "config_error", "{}", err.message);
}

/// 连接测试在请求之前说明缺了什么设置；服务回答错误时说明失败的原因。
#[tokio::test]
async fn the_connection_test_says_what_is_missing_or_what_went_wrong() {
    let fake = FakeModel::start().unwrap();
    let (_root, no_model) = hub_with_ai("ins-test-no-model", &fake, "openai", "", &[]);
    let err = no_model.insight_test_connection().await.unwrap_err();
    assert!(err.message.contains("model name"), "{}", err.message);
    assert!(fake.requests().is_empty());
    let (_root, quota) = hub_with_ai("ins-test-quota", &fake, "openai", "fake-quota", &[]);
    let err = quota.insight_test_connection().await.unwrap_err();
    assert!(
        err.message.starts_with("Connection failed: ") && err.message.contains("429"),
        "{}",
        err.message
    );
}

/// `serve --insight` 两次静默扫描的间隔每次从设置读出；没有设置时为 4 小时。
#[test]
fn the_scan_interval_is_read_from_the_settings() {
    let (_root, set) = common::mock_hub_with("ins-interval", |p| {
        p.extra
            .insert("ai_insight_scan_interval_hours".into(), json!(0.5));
    });
    assert_eq!(
        set.insight_scan_interval(),
        std::time::Duration::from_secs(1800)
    );
    let (_root, unset) = common::mock_hub("ins-interval-unset");
    assert_eq!(
        unset.insight_scan_interval(),
        std::time::Duration::from_secs(4 * 3600)
    );
}

/// 为绑定了朋友圈的人提问时带上他最近的几条动态：每条写明时间，太长的截到 180 个字，没有时间的只写文字，
/// 没有文字的不算；没有绑定的人不带。系统提示词可以在设置中换成自己的。
#[tokio::test]
async fn a_prompt_carries_the_moments_of_the_person_it_is_bound_to() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec, SnsPostSpec, T0};
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-moments");
    let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
    fixture.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me Nick"),
            ContactSpec::new("wxid_bob", 1, "Bob"),
            ContactSpec::new("wxid_carol", 1, "Carol"),
        ],
        &[],
    );
    fixture.session_db(&[
        SessionSpec {
            username: "wxid_bob",
            summary: "hi",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        },
        SessionSpec {
            username: "wxid_carol",
            summary: "hi",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        },
    ]);
    fixture.message_shard(
        0,
        &[
            ("wxid_bob", vec![MsgSpec::text(1, "wxid_bob", T0, "hi")]),
            ("wxid_carol", vec![MsgSpec::text(1, "wxid_carol", T0, "hi")]),
        ],
    );
    let long = "a".repeat(200);
    fn post<'a>(tid: i64, user: &'a str, create_time: i64, desc: &'a str) -> SnsPostSpec<'a> {
        SnsPostSpec {
            tid,
            user,
            create_time,
            desc,
            kind: 1,
            media: 0,
            likes: &[],
            extra: "",
        }
    }
    fixture.sns_db(&[
        post(1, "wxid_bob", T0 + 300, &long),
        post(2, "wxid_bob", T0 + 200, ""),
        post(3, "wxid_bob", 0, "undated"),
        post(4, "wxid_carol", T0 + 100, "carol's post"),
    ]);
    let hub = hub_over(&root, &fixture, |p| {
        ai_settings(&fake, "openai", "fake-chat", &[])(p);
        p.extra
            .insert("ai_insight_allow_moments_context".into(), json!(true));
        p.extra.insert(
            "ai_insight_moments_bindings".into(),
            json!({ "wxid_bob": { "enabled": true }, "wxid_carol": { "enabled": false } }),
        );
        p.extra
            .insert("ai_insight_system_prompt".into(), json!("Be brief."));
    });
    hub.insight_trigger_session("wxid_bob").await.unwrap();
    hub.insight_trigger_session("wxid_carol").await.unwrap();
    let requests = fake.requests();
    let body = requests[0].json().unwrap();
    assert_eq!(body["messages"][0]["content"], "Be brief.");
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.contains("Recent Moments (latest 2 posts):\n"),
        "{user}"
    );
    assert!(
        user.contains(&format!("] {}...\n", "a".repeat(180))),
        "cut at 180 characters: {user}"
    );
    assert!(user.contains("[Moments] undated"), "{user}");
    let carol = requests[1].json().unwrap();
    assert!(
        !carol["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Moments"),
        "{carol}"
    );
}

/// 绑定的微博读不出来时，这次提问不带微博，照样写下见解；开启了 Telegram 推送却缺少令牌时只警告，不发推送。
#[tokio::test]
async fn an_insight_is_written_when_its_weibo_or_telegram_settings_are_unusable() {
    let fake = FakeModel::start().unwrap();
    let (_root, hub) = common::mock_hub_with("ins-weibo-telegram", |p| {
        ai_settings(&fake, "openai", "fake-chat", &["wxid_bob"])(p);
        p.extra
            .insert("ai_insight_allow_social_context".into(), json!(true));
        p.extra.insert(
            "ai_insight_weibo_bindings".into(),
            json!({ "wxid_bob": { "uid": "not a uid" } }),
        );
        p.extra
            .insert("ai_insight_telegram_enabled".into(), json!(true));
        p.extra
            .insert("ai_insight_telegram_chat_ids".into(), json!(12345));
    });
    let reply = hub.insight_trigger_session("wxid_bob").await.unwrap();
    assert!(reply.record.is_some());
    let body = fake.requests()[0].json().unwrap();
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(!user.contains("Weibo"), "{user}");
    assert_eq!(fake.requests().len(), 1, "nothing else is asked");
}

/// 测试触发找不到名单允许的私聊时报错；模型回答 SKIP 而又没有发送聊天记录时，提示怎样开启发送。
#[tokio::test]
async fn a_test_trigger_says_why_it_wrote_nothing() {
    let fake = FakeModel::start().unwrap();
    let (_root, nobody) = hub_with_ai(
        "ins-test-nobody",
        &fake,
        "openai",
        "fake-chat",
        &["wxid_nobody"],
    );
    let err = nobody.insight_trigger_test().await.unwrap_err();
    assert!(
        err.message
            .starts_with("No private chat that can be triggered was found"),
        "{}",
        err.message
    );
    assert!(fake.requests().is_empty());

    let (_root, skip) = common::mock_hub_with("ins-test-skip", |p| {
        ai_settings(&fake, "openai", "fake-skip", &["wxid_bob"])(p);
        p.extra
            .insert("ai_insight_allow_context".into(), json!(false));
    });
    let err = skip.insight_trigger_test().await.unwrap_err();
    assert!(err.message.contains("SKIP"), "{}", err.message);
    assert!(
        err.message.contains("ai_insight_allow_context"),
        "says how to send the chat: {}",
        err.message
    );
    let err = skip.insight_trigger_session("wxid_bob").await.unwrap_err();
    assert!(
        err.message.contains("ai_insight_allow_context"),
        "{}",
        err.message
    );
}

/// 静默扫描中请求失败的会话跳过，接着扫描其余的会话；缺少模型的设置时第一个失败后就停下，因为其余的也会失败。
#[tokio::test]
async fn a_silence_scan_goes_on_after_a_failure_and_stops_when_settings_are_missing() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec};
    let fake = FakeModel::start().unwrap();
    let root = common::temp_dir("ins-silence-fail");
    let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
    let silent = chrono::Utc::now().timestamp() - 10 * 86_400;
    let ids = ["wxid_ann", "wxid_bob"];
    fixture.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me Nick"),
            ContactSpec::new("wxid_ann", 1, "Ann"),
            ContactSpec::new("wxid_bob", 1, "Bob"),
        ],
        &[],
    );
    let sessions: Vec<SessionSpec<'_>> = ids
        .iter()
        .map(|&id| SessionSpec {
            username: id,
            summary: "hi",
            last_timestamp: silent,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        })
        .collect();
    fixture.session_db(&sessions);
    let messages: Vec<_> = ids
        .iter()
        .map(|&id| (id, vec![MsgSpec::text(1, id, silent, "hi")]))
        .collect();
    fixture.message_shard(0, &messages);

    let quota = hub_over(
        &root,
        &fixture,
        ai_settings(&fake, "openai", "fake-quota", &ids),
    );
    assert_eq!(quota.insight_silence_scan(&mut |_| {}).await, 0);
    assert_eq!(fake.requests().len(), 2, "both chats were asked about");
    assert_eq!(
        quota.insight_list_records(&RecordFilters::default()).total,
        0
    );

    let unset = hub_over(&root, &fixture, ai_settings(&fake, "openai", "", &ids));
    assert_eq!(unset.insight_silence_scan(&mut |_| {}).await, 0);
    assert_eq!(
        fake.requests().len(),
        2,
        "no model is asked without a model name"
    );
}

/// 活动见解的请求失败时不写见解，两种名单模式都是；之后不在这一轮里再试别的会话。
#[tokio::test]
async fn a_failed_activity_insight_writes_nothing_in_either_list_mode() {
    use weflow_native::fixture::{ContactSpec, MsgSpec, SessionSpec};
    for mode in ["whitelist", "blacklist"] {
        let fake = FakeModel::start().unwrap();
        let root = common::temp_dir(&format!("ins-activity-fail-{mode}"));
        let fixture = weflow_native::fixture::Fixture::new(&root.join("data"), "wxid_me_ab12");
        let later = chrono::Utc::now().timestamp() + 600;
        fixture.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me Nick"),
                ContactSpec::new("wxid_bob", 1, "Bob"),
            ],
            &[],
        );
        fixture.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "news",
            last_timestamp: later,
            unread: 1,
            last_msg_type: 1,
            ..Default::default()
        }]);
        fixture.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![MsgSpec::text(1, "wxid_bob", later, "news")],
            )],
        );
        let list: &[&str] = if mode == "whitelist" {
            &["wxid_bob"]
        } else {
            &[]
        };
        let hub = hub_over(&root, &fixture, |p| {
            ai_settings(&fake, "openai", "fake-quota", list)(p);
            p.extra.insert("ai_insight_filter_mode".into(), json!(mode));
        });
        let mut got = Vec::new();
        hub.insight_analyze_activity(&mut |r| got.push(r.clone()))
            .await;
        assert!(got.is_empty(), "{mode}: {got:?}");
        assert_eq!(fake.requests().len(), 1, "{mode}");
        assert_eq!(
            hub.insight_list_records(&RecordFilters::default()).total,
            0,
            "{mode}"
        );
    }
}
