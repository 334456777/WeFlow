//! 见解遇到读不出来的数据库（#1612）：读不出聊天记录时不提问，读不出朋友圈时不带着它提问，读不出会话时跳过，
//! 都给出警告。

use serde_json::json;
use weflow_fake_model::{FakeModel, KEY};
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, SnsPostSpec, TestDir};

use super::*;
use crate::output::captured;

const ME: &str = "wxid_me_ab12";
/// 消息在 `message_0.db` 的会话。
const BOB: &str = "wxid_bob";
/// 消息在 `message_1.db` 的会话。
const CAROL: &str = "wxid_carol";
const BOB_DB: &str = "message/message_0.db";
const CAROL_DB: &str = "message/message_1.db";
const SNS_DB: &str = "sns/sns.db";
const SESSIONS: &str = "session/session.db";

/// 合成账号、连到它的服务和假模型服务。
struct World {
    hub: ServiceHub,
    fixture: Fixture,
    fake: FakeModel,
    _root: TestDir,
}

impl World {
    /// Bob 和 Carol 各有一条在 `at` 发来的消息，都在名单里；提问带聊天记录，Bob 的还带朋友圈。
    /// 账号没有朋友圈的数据库；设置由 `tweak` 修改。
    fn new(tag: &str, at: i64, tweak: impl FnOnce(&mut crate::config::ProfileConfig)) -> Self {
        let root = TestDir::new(&format!("weflow-insight-unreadable-{tag}"));
        let fixture = Fixture::new(&root.path().join("data"), ME);
        fixture.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new(BOB, 1, "Bob"),
                ContactSpec::new(CAROL, 1, "Carol"),
            ],
            &[],
        );
        let sessions = [BOB, CAROL].map(|id| SessionSpec {
            username: id,
            summary: "hi",
            last_timestamp: at,
            unread: 1,
            last_msg_type: 1,
            ..Default::default()
        });
        fixture.session_db(&sessions);
        for (n, id) in [(0, BOB), (1, CAROL)] {
            fixture.message_shard(n, &[(id, vec![MsgSpec::text(1, id, at, "hi")])]);
        }
        let fake = FakeModel::start().unwrap();
        let ctx = AppContext {
            home_dir: root.path().join("home"),
            config_path: root.path().join("home/config.json"),
            version: "test".into(),
        };
        std::fs::create_dir_all(&ctx.home_dir).unwrap();
        let mut config = ConfigStore::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
        profile.decrypt_key = Some(fixture.key_hex());
        profile.wxid = Some(ME.into());
        profile.ai_model_api_format = Some("openai".into());
        profile.ai_model_api_base_url = Some(fake.openai_base_url());
        profile.ai_model_api_key = Some(KEY.into());
        profile.ai_model_api_model = Some("fake-chat".into());
        profile.ai_insight_enabled = Some(true);
        for (key, value) in [
            ("ai_insight_filter_mode", json!("whitelist")),
            ("ai_insight_filter_list", json!([BOB, CAROL])),
            ("ai_insight_allow_context", json!(true)),
            ("ai_insight_allow_moments_context", json!(true)),
            (
                "ai_insight_moments_bindings",
                json!({ BOB: { "enabled": true } }),
            ),
        ] {
            profile.extra.insert(key.into(), value);
        }
        tweak(profile);
        captured::start();
        Self {
            hub: ServiceHub::new(ctx, config),
            fixture,
            fake,
            _root: root,
        }
    }

    /// 弄坏 `rel` 处除第一页以外的每一页，返回原来的内容。
    fn damage(&self, rel: &str) -> Vec<u8> {
        self.fixture.damage(rel, |page| page > 1)
    }

    fn restore(&self, rel: &str, whole: &[u8]) {
        self.fixture.overwrite(rel, whole);
    }

    /// 向模型提过的问题。
    fn asked(&self) -> Vec<String> {
        let requests = self.fake.requests();
        let question = |body: Value| body["messages"][1]["content"].as_str().unwrap().to_string();
        requests
            .iter()
            .map(|r| question(r.json().unwrap()))
            .collect()
    }
}

/// 有一条警告，以 `start` 开头，写明原因。
#[track_caller]
fn assert_warned(start: &str) {
    let warnings = captured::take();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with(start) && warnings[0].contains("HMAC check failed"),
        "{warnings:?}"
    );
}

#[track_caller]
fn assert_not_warned() {
    let warnings = captured::take();
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// 几天前的时间：这之后没有消息的会话算静默。
fn silent() -> i64 {
    chrono::Utc::now().timestamp() - 10 * 86_400
}

/// 引擎启动（即现在）之后的时间：测试和引擎用的是同一个时钟。
fn later() -> i64 {
    chrono::Utc::now().timestamp() + 600
}

/// 要带的聊天记录读不出来时不向模型提问，触发的一方得到原因；读出来之后照常提问。
/// 没有开启发送聊天记录时不读它，照常提问。
#[tokio::test]
async fn a_chat_that_cannot_be_read_is_not_asked_about() {
    let world = World::new("chat", silent(), |_| {});
    let whole = world.damage(BOB_DB);
    for _ in 0..2 {
        let err = world.hub.insight_trigger_session(BOB).await.unwrap_err();
        assert!(
            err.message.starts_with(
                "Reading the chat history of \"Bob\" failed, so the model was not asked: "
            ) && err.message.contains("HMAC check failed"),
            "{}",
            err.message
        );
    }
    assert!(world.asked().is_empty());
    let all = RecordFilters::default();
    assert_eq!(world.hub.insight_list_records(&all).total, 0);
    world.restore(BOB_DB, &whole);
    world.hub.insight_trigger_session(BOB).await.unwrap();
    let asked = world.asked();
    assert!(asked[0].contains("Recent chat history"), "{asked:?}");

    let world = World::new("chat-off", silent(), |p| {
        p.extra
            .insert("ai_insight_allow_context".into(), json!(false));
    });
    world.damage(BOB_DB);
    world.hub.insight_trigger_session(BOB).await.unwrap();
    assert_eq!(world.asked().len(), 1);
}

/// 静默扫描中读不出聊天记录的会话不提问，同一个原因只警告一次，之后的扫描也不再重复；读出来之后照常写见解。
#[tokio::test]
async fn a_silence_scan_warns_once_of_the_chats_it_cannot_read() {
    let world = World::new("silence", silent(), |_| {});
    let bob = world.damage(BOB_DB);
    let chat = "insight: Reading the chat history of ";
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 1);
    assert_warned(&format!("{chat}\"Bob\" failed"));
    assert_eq!(world.asked().len(), 1, "Carol's chat was asked about");
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 0);
    assert_not_warned();
    world.restore(BOB_DB, &bob);
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 1);
    assert_not_warned();

    // 两个会话在同一个库里
    let both = World::new("silence-both", silent(), |_| {});
    let said = |id| (id, vec![MsgSpec::text(1, id, silent(), "hi")]);
    both.fixture.message_shard(0, &[said(BOB), said(CAROL)]);
    both.fixture.message_shard(1, &[]);
    both.damage(BOB_DB);
    for _ in 0..2 {
        assert_eq!(both.hub.insight_silence_scan(&mut |_| {}).await, 0);
    }
    assert_eq!(captured::take().len(), 1);
    assert!(both.asked().is_empty());
}

/// 绑定的朋友圈读不出来时照样提问，不带朋友圈，给出警告；同一个原因连续出现时只警告一次。
/// 账号没有朋友圈的数据库时不警告。
#[tokio::test]
async fn moments_that_cannot_be_read_are_left_out_with_a_warning() {
    let world = World::new("moments", silent(), |_| {});
    world.hub.insight_trigger_session(BOB).await.unwrap();
    assert_not_warned();

    world.fixture.sns_db(&[SnsPostSpec {
        tid: 1,
        user: BOB,
        create_time: 1_700_000_000,
        desc: "a walk",
        kind: 1,
        media: 0,
        likes: &[],
        extra: "",
    }]);
    let moments =
        "insight: Reading the Moments of \"Bob\" failed, so the model is asked without them: ";
    for _ in 0..2 {
        let whole = world.damage(SNS_DB);
        for _ in 0..2 {
            world.hub.insight_trigger_session(BOB).await.unwrap();
        }
        assert_warned(moments);
        let asked = world.asked();
        let last = asked.last().unwrap();
        assert!(
            last.contains("Recent chat history") && !last.contains("a walk"),
            "{last}"
        );
        world.restore(SNS_DB, &whole);
        world.hub.insight_trigger_session(BOB).await.unwrap();
        assert_not_warned();
        let asked = world.asked();
        assert!(asked.last().unwrap().contains("a walk"), "{asked:?}");
    }
    assert_eq!(world.asked().len(), 7);
}

/// 读不出会话列表时，静默扫描和活动分析跳过这一轮，不用以前的列表，一共警告一次；读出来之后照常检查。
/// 不指定会话的触发报告原因。
#[tokio::test]
async fn a_chat_list_that_cannot_be_read_skips_the_check() {
    let blacklist = |p: &mut crate::config::ProfileConfig| {
        for (key, value) in [
            ("ai_insight_filter_mode", json!("blacklist")),
            ("ai_insight_filter_list", json!([])),
        ] {
            p.extra.insert(key.into(), value);
        }
    };
    let world = World::new("list-silence", silent(), |_| {});
    // 先读到过一次列表
    world.hub.insight_trigger_session(BOB).await.unwrap();
    let whole = world.damage(SESSIONS);
    for _ in 0..2 {
        assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 0);
    }
    assert_warned("insight: Reading the chat list failed, so this check is skipped: ");
    let err = world.hub.insight_trigger_test().await.unwrap_err();
    assert!(
        err.message.starts_with("Reading the chat list failed: ")
            && err.message.contains("HMAC check failed"),
        "{}",
        err.message
    );
    assert_eq!(world.asked().len(), 1);
    world.restore(SESSIONS, &whole);
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 2);
    assert_not_warned();

    let world = World::new("list-activity", later(), blacklist);
    let whole = world.damage(SESSIONS);
    let mut written = Vec::new();
    for _ in 0..3 {
        let mut keep = |r: &ins::InsightRecord| written.push(r.session_id.clone());
        world.hub.insight_analyze_activity(&mut keep).await;
    }
    assert!(written.is_empty() && world.asked().is_empty());
    assert_warned("insight: Reading the chat list failed, so this check is skipped: ");
    world.restore(SESSIONS, &whole);
    for _ in 0..2 {
        let mut keep = |r: &ins::InsightRecord| written.push(r.session_id.clone());
        world.hub.insight_analyze_activity(&mut keep).await;
    }
    written.sort();
    assert_eq!(written, [BOB, CAROL]);
    assert_not_warned();
}

/// 读不出联系人时，会话列表只缺引擎不选的企业微信和公众号的会话（#1615）：静默扫描和活动分析照常检查，
/// 列表给出一次警告；读出来之后不重复写。
#[tokio::test]
async fn chats_are_checked_when_the_contacts_cannot_be_read() {
    let blacklist = |p: &mut crate::config::ProfileConfig| {
        for (key, value) in [
            ("ai_insight_filter_mode", json!("blacklist")),
            ("ai_insight_filter_list", json!([])),
        ] {
            p.extra.insert(key.into(), value);
        }
    };
    let contacts = "contact/contact.db";
    let world = World::new("contacts-silence", silent(), blacklist);
    let whole = world.damage(contacts);
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 2);
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 0);
    assert_warned("Reading the contacts failed; ");
    world.fixture.overwrite(contacts, &whole);
    assert_eq!(world.hub.insight_silence_scan(&mut |_| {}).await, 0);
    assert_not_warned();

    let world = World::new("contacts-activity", later(), blacklist);
    let whole = world.damage(contacts);
    let mut written = Vec::new();
    for round in 0..4 {
        if round == 2 {
            world.fixture.overwrite(contacts, &whole);
        }
        let mut keep = |r: &ins::InsightRecord| written.push(r.session_id.clone());
        world.hub.insight_analyze_activity(&mut keep).await;
    }
    written.sort();
    assert_eq!(written, [BOB, CAROL]);
    assert_warned("Reading the contacts failed; ");
}

/// 名单中读不出来的会话跳过，接着检查其余的，同一个原因只警告一次，别的库读不出来时另外警告；
/// 读出来之后它的新消息照常触发见解。
#[tokio::test]
async fn a_listed_chat_that_cannot_be_read_is_passed_over() {
    let world = World::new("listed", later(), |p| {
        p.extra
            .insert("ai_insight_cooldown_minutes".into(), json!(0));
    });
    let whole = world.damage(BOB_DB);
    let mut written = Vec::new();
    for _ in 0..3 {
        let mut keep = |r: &ins::InsightRecord| written.push(r.session_id.clone());
        world.hub.insight_analyze_activity(&mut keep).await;
    }
    assert_eq!(written, [CAROL]);
    assert_warned("insight: Reading the messages of \"Bob\" failed, so it is skipped this time: ");
    world.damage(CAROL_DB);
    world.restore(BOB_DB, &whole);
    for _ in 0..2 {
        let mut keep = |r: &ins::InsightRecord| written.push(r.session_id.clone());
        world.hub.insight_analyze_activity(&mut keep).await;
    }
    assert_eq!(written, [CAROL, BOB]);
    assert_warned(
        "insight: Reading the messages of \"Carol\" failed, so it is skipped this time: ",
    );
}
