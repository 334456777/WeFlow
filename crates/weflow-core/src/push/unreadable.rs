//! 读不出来的会话的测试中要看引擎内部的那些：长时间读不出来、被撤回的消息读不出来，以及警告（#1612）。
//! 只用公开接口的在 `tests/push_e2e.rs`。

use std::time::Duration;

use serde_json::json;
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, TestDir};

use super::*;
use crate::output::captured;

const ME: &str = "wxid_me_ab12";
const BOB: &str = "wxid_bob";
const CAROL: &str = "wxid_carol";
/// 会话都在的消息库。
const MESSAGES: &str = "message/message_0.db";
const SESSIONS: &str = "session/session.db";

/// 合成账号和推送它的引擎。
struct World {
    engine: PushEngine,
    fixture: Fixture,
    _root: TestDir,
}

impl World {
    /// 写有 `chats`（会话、未读数、消息）的账号，引擎以它为基线；配置由 `tweak` 修改。
    fn new(
        tag: &str,
        chats: &[(&'static str, i64, Vec<MsgSpec>)],
        tweak: impl FnOnce(&mut crate::config::ConfigStore),
    ) -> Self {
        let root = TestDir::new(&format!("weflow-push-unreadable-{tag}"));
        let fixture = Fixture::new(&root.path().join("data"), ME);
        fixture.contact_db(
            &[
                ContactSpec::new(ME, 1, "Me"),
                ContactSpec::new(BOB, 1, "Bob"),
                ContactSpec::new(CAROL, 1, "Carol"),
            ],
            &[],
        );
        write(&fixture, chats);
        let ctx = crate::config::AppContext {
            home_dir: root.path().join("home"),
            config_path: root.path().join("home/config.json"),
            version: "test".into(),
        };
        std::fs::create_dir_all(&ctx.home_dir).unwrap();
        let mut config = crate::config::ConfigStore::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
        profile.decrypt_key = Some(fixture.key_hex());
        profile.wxid = Some(ME.into());
        tweak(&mut config);
        let mut engine = PushEngine::new(ServiceHub::new(ctx, config));
        captured::start();
        assert!(engine.bootstrap());
        Self {
            engine,
            fixture,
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

    /// 一轮推送的内容。
    fn round(&mut self) -> Vec<String> {
        let pushed = self.engine.flush(true);
        let contents = pushed.iter().map(|p| p["content"].as_str().unwrap());
        contents.map(str::to_string).collect()
    }

    /// 如同引擎记下的都过去了 `by`；刚开机、没有那么早的 [`Instant`] 时返回 `false`。
    fn age(&mut self, by: Duration) -> bool {
        let e = &mut self.engine;
        let mut aged = e.seen.age(by) && e.recent.age(by) && e.recently_revoked.age(by);
        for pending in e.pending.values_mut() {
            aged &= pending.age(by);
        }
        aged
    }
}

/// 写入会话列表和各会话的消息。
fn write(f: &Fixture, chats: &[(&'static str, i64, Vec<MsgSpec>)]) {
    let sessions: Vec<SessionSpec<'_>> = chats
        .iter()
        .map(|(id, unread, messages)| SessionSpec {
            username: id,
            summary: messages.last().map_or("", |m| m.content.as_str()),
            last_timestamp: messages.iter().map(|m| m.create_time).max().unwrap_or(0),
            unread: *unread,
            last_msg_type: messages.last().map_or(1, |m| m.local_type),
            ..Default::default()
        })
        .collect();
    f.session_db(&sessions);
    let messages: Vec<_> = chats.iter().map(|chat| (chat.0, chat.2.clone())).collect();
    f.message_shard(0, &messages);
}

fn text(id: i64, sender: &'static str, at: i64, content: &str) -> MsgSpec {
    MsgSpec::text(id, sender, at, content)
}

/// Bob 撤回了服务器 ID 为 `server_id` 的消息的提示。
fn recall(id: i64, at: i64, server_id: i64) -> MsgSpec {
    let xml = format!(
        "<sysmsg type=\"revokemsg\"><revokemsg><newmsgid>{server_id}</newmsgid></revokemsg></sysmsg>"
    );
    text(id, BOB, at, &xml).of_type(10002)
}

/// 读不出来的时间比去重记录保留的长，读出来之后也不推送之前处理过的：推送过的消息和撤回、推送开始前就有的消息都一样，
/// 会话列表读不出来时也一样。
#[test]
fn what_was_pushed_before_a_long_failure_is_not_pushed_again() {
    let now = chrono::Utc::now().timestamp();
    for (case, rel) in [MESSAGES, SESSIONS].into_iter().enumerate() {
        // Carol 的最后一条在推送开始前就有了
        let carol = (CAROL, 0, vec![text(9, CAROL, now - 60, "old")]);
        let chats = |unread: i64, bob: &[MsgSpec]| vec![(BOB, unread, bob.to_vec()), carol.clone()];
        let old = text(1, BOB, now - 60, "old");
        let mut world = World::new(
            &format!("long-{case}"),
            &chats(0, std::slice::from_ref(&old)),
            |_| {},
        );
        let pushed = [
            old,
            recall(2, now - 20, 9_999),
            text(3, BOB, now - 20, "one"),
        ];
        write(&world.fixture, &chats(2, &pushed));
        assert_eq!(world.round().len(), 2, "{rel}");
        // 之后与它们同一秒又来了一条，恢复之前一直读不出来
        let both = [pushed.as_slice(), &[text(4, BOB, now - 20, "two")]].concat();
        write(&world.fixture, &chats(3, &both));
        let whole = world.damage(rel);
        for _ in 0..4 {
            assert!(world.round().is_empty(), "{rel}");
            if !world.age(RECENT_TTL / 2) {
                return;
            }
        }
        assert!(world.round().is_empty(), "{rel}");
        world.restore(rel, &whole);
        assert_eq!(world.round(), ["two"], "{rel}");
        assert!(world.round().is_empty(), "{rel}: pushed once");
    }
}

/// 未读数减少时没扫描到的撤回，读出来之后从那时起的范围扫描，不论隔了多久；这期间的其他系统消息再多也不会挤掉它。
#[test]
fn a_recall_missed_long_ago_is_still_found() {
    let now = chrono::Utc::now().timestamp();
    let last = text(99, BOB, now - 10, "last");
    let mut world = World::new("recall-long", &[(BOB, 2, vec![last.clone()])], |_| {});
    let notices =
        (1..=60).map(|i| text(i, BOB, now - 1_000 + i, "你们已经是好友了").of_type(10000));
    let mut messages: Vec<MsgSpec> = notices.collect();
    messages.push(recall(70, now - 900, 9_999));
    messages.push(last);
    write(&world.fixture, &[(BOB, 1, messages)]);
    let whole = world.damage(MESSAGES);
    assert!(world.round().is_empty());
    if !world.age(Duration::from_secs(1_000)) {
        return;
    }
    assert!(world.round().is_empty());
    world.restore(MESSAGES, &whole);
    assert_eq!(
        world.round(),
        ["对方撤回了一条消息，rawid：9999，内容为“未知内容”"]
    );
    assert!(world.round().is_empty(), "pushed once");
}

/// 读得出新消息、读不出被撤回的消息时，撤回等读出来了再推送，带上原文；别的新消息照常推送。
/// 一分钟还读不出来就推送没有原文的撤回，以后读出来也不再推送。
#[test]
fn a_recall_waits_a_minute_for_the_message_it_recalls() {
    let start = 1_700_000_000;
    let long = "x".repeat(60_000);
    for patience_runs_out in [false, true] {
        let original = text(1, BOB, start, &long);
        let recalled = original.server_id;
        let old = [original, text(4, BOB, start + 130, "old")];
        let tag = format!("recall-wait-{patience_runs_out}");
        let mut world = World::new(&tag, &[(BOB, 0, old.to_vec())], |_| {});
        assert!(world.round().is_empty());
        let news = [
            recall(2, start + 160, recalled),
            text(3, BOB, start + 170, "news"),
        ];
        let all = [old.as_slice(), &news].concat();
        write(&world.fixture, &[(BOB, 2, all)]);
        // 这些页放着原文的后半截，只有读这一条消息时才读
        let whole = world
            .fixture
            .damage(MESSAGES, |page| (15..18).contains(&page));
        captured::take();

        let got = world.round();
        let warnings = captured::take();
        assert_eq!(got, ["news"], "{warnings:?}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("push: Reading a recalled message failed; "),
            "{warnings:?}"
        );
        assert!(world.round().is_empty());
        if patience_runs_out {
            if !world.age(Duration::from_secs(61)) {
                return;
            }
            let without = format!("对方撤回了一条消息，rawid：{recalled}，内容为“未知内容”");
            assert_eq!(world.round(), [without]);
            world.restore(MESSAGES, &whole);
        } else {
            world.restore(MESSAGES, &whole);
            let with = format!("对方撤回了一条消息，rawid：{recalled}，内容为“{long}”");
            assert_eq!(world.round(), [with]);
        }
        assert!(world.round().is_empty(), "pushed once");
        assert!(captured::take().is_empty(), "the reason is told once");
    }
}

/// 读不出来时的警告：同一个原因在几轮、几个会话中只提示一次，读出来之后再出现才再提示；
/// 不推送的会话不提示，账号还没有配置好时也不提示。
#[test]
fn a_failure_is_warned_of_once_until_it_is_read() {
    let start = 1_700_000_000;
    let chats = [
        (BOB, 0, vec![text(1, BOB, start, "bob")]),
        (CAROL, 0, vec![text(1, CAROL, start, "carol")]),
    ];
    let mut world = World::new("warn", &chats, |_| {});
    for (rel, warned) in [
        (MESSAGES, "push: Reading the messages of a chat failed; "),
        (SESSIONS, "push: Reading the chat list failed; "),
    ] {
        for _ in 0..2 {
            let whole = world.damage(rel);
            for _ in 0..3 {
                assert!(world.round().is_empty());
            }
            let warnings = captured::take();
            assert_eq!(warnings.len(), 1, "{rel}: {warnings:?}");
            assert!(
                warnings[0].starts_with(warned) && warnings[0].contains("HMAC check failed"),
                "{rel}: {warnings:?}"
            );
            world.restore(rel, &whole);
            assert!(world.round().is_empty());
            assert!(captured::take().is_empty(), "{rel}");
        }
    }

    let mut world = World::new("warn-filtered", &chats, |config| {
        for (key, value) in [
            ("message_push_filter_mode", json!("whitelist")),
            ("message_push_filter_list", json!([])),
        ] {
            config.set_key(None, key, value).unwrap();
        }
    });
    world.damage(MESSAGES);
    assert!(world.round().is_empty());
    assert!(captured::take().is_empty());

    let ctx = crate::config::AppContext {
        home_dir: world._root.path().join("home"),
        config_path: world._root.path().join("home/config.json"),
        version: "test".into(),
    };
    let mut unset = PushEngine::new(ServiceHub::new(ctx, crate::config::ConfigStore::default()));
    assert!(!unset.bootstrap());
    assert!(captured::take().is_empty());
}

/// 读不出群昵称时，推送照发，发送者用联系人的名称；读出来之后用群昵称，不等缓存过期。
#[test]
fn group_nicknames_that_could_not_be_read_are_read_again() {
    use weflow_native::fixture::RoomSpec;
    const ROOM: &str = "room1@chatroom";
    let start = 1_700_000_000;
    let said = |id: i64, at: i64| text(id, BOB, at, "wxid_bob:\nhi");
    let mut world = World::new("nicknames", &[(ROOM, 0, vec![said(1, start)])], |_| {});
    world.fixture.contact_db(
        &[
            ContactSpec::new(ME, 1, "Me"),
            ContactSpec::new(BOB, 1, "Bob"),
            ContactSpec::new(ROOM, 2, "Room"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: BOB,
            members: &[(BOB, "Bob in room")],
        }],
    );
    let name = |world: &mut World, last: i64| {
        let messages = (1..=last).map(|id| said(id, start + id)).collect();
        write(&world.fixture, &[(ROOM, last, messages)]);
        world.engine.flush(true)[0]["sourceName"].clone()
    };
    let whole = world.damage("contact/contact.db");
    assert_eq!(name(&mut world, 2), BOB);
    world.restore("contact/contact.db", &whole);
    assert_eq!(name(&mut world, 3), "Bob in room");
}
