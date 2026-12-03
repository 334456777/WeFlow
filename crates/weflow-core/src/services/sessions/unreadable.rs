//! 读不出联系人或公众号的消息时的会话列表（#1615）：能列出的照样列出，读不出来的给出警告；
//! 账号没有这些数据时不警告。

use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, TestDir};

use super::*;
use crate::config::{AppContext, ConfigStore};
use crate::output::captured;

const ME: &str = "wxid_me_ab12";
const BOB: &str = "wxid_bob";
/// 企业微信联系人。
const CORP: &str = "corp@openim";
/// 消息在 `biz_message_0.db` 的公众号。
const NEWS: &str = "gh_news";
/// 同上，排在 [`NEWS`] 后面的另一个。
const POST: &str = "gh_post";
const CONTACTS: &str = "contact/contact.db";
const BIZ: &str = "message/biz_message_0.db";
const SESSIONS: &str = "session/session.db";

/// 警告的开头。
const NO_CONTACTS: &str =
    "Reading the contacts failed; the chat list may lack WeCom chats and official accounts: ";
const NO_TIMES: &str = "Reading the messages of an official account failed; the chat list lacks its time and unread count: ";
const NO_UNREAD: &str = "Reading the latest messages of an official account failed; the chat list lacks its unread count: ";

/// 合成账号和连到它的服务。
struct World {
    hub: ServiceHub,
    fixture: Fixture,
    _root: TestDir,
}

impl World {
    /// 会话表中有 Bob 和 `openim`；联系人中有 Bob、[`CORP`] 和两个公众号，公众号的消息是 `news` 和 `post`。
    fn new(tag: &str, openim: &[&str], news: Vec<MsgSpec>, post: Vec<MsgSpec>) -> Self {
        let root = TestDir::new(&format!("weflow-sessions-unreadable-{tag}"));
        let fixture = Fixture::new(&root.path().join("data"), ME);
        fixture.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new(BOB, 1, "Bob"),
                ContactSpec::new(CORP, 5, "Corp"),
                ContactSpec::new(NEWS, 1, "News"),
                ContactSpec::new(POST, 1, "Post"),
            ],
            &[],
        );
        let session = |username, last_timestamp| SessionSpec {
            username,
            summary: "hi",
            last_timestamp,
            unread: 2,
            last_msg_type: 1,
            ..Default::default()
        };
        let mut sessions = vec![session(BOB, 1_700_000_000)];
        sessions.extend(openim.iter().map(|id| session(id, 1_600_000_000)));
        fixture.session_db(&sessions);
        fixture.message_shard(0, &[(BOB, vec![])]);
        fixture.biz_message_db(0, &[(NEWS, news), (POST, post)]);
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
        captured::start();
        Self {
            hub: ServiceHub::new(ctx, config),
            fixture,
            _root: root,
        }
    }

    /// 弄坏 `rel` 处除第一页以外的每一页，返回原来的内容。
    fn damage(&self, rel: &str) -> Vec<u8> {
        self.fixture.damage(rel, |page| page > 1)
    }

    /// 列表中的各项：用户名、最后的时间、未读数和摘要。
    fn list(&self) -> Vec<(String, i64, i64, String)> {
        let sessions = self.hub.chat_sessions_list().unwrap();
        sessions
            .into_iter()
            .map(|s| (s.username, s.last_timestamp, s.unread_count, s.summary))
            .collect()
    }

    /// 列表中的用户名。
    fn names(&self) -> Vec<String> {
        self.list().into_iter().map(|s| s.0).collect()
    }
}

/// 公众号 `id` 在 `at` 的一条消息。
fn article(id: &'static str, n: i64, at: i64, text: &str) -> MsgSpec {
    MsgSpec::text(n, id, at, text)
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

/// 读不出联系人时列出其余的会话，企业微信和公众号的会话不列出；同一个原因连续出现时只警告一次（`hub` 的副本之间也是），
/// 读出来之后再出现才再警告。会话表里有没有企业微信的会话都一样。
#[test]
fn contacts_that_cannot_be_read_leave_out_chats_with_a_warning() {
    for openim in [&[CORP][..], &[]] {
        let tag = format!("contacts-{}", openim.len());
        let world = World::new(&tag, openim, vec![], vec![]);
        let sorted = || {
            let mut names = world.names();
            names.sort_unstable();
            names
        };
        let want = [CORP, NEWS, POST, BOB];
        assert_eq!(sorted(), want);
        assert_not_warned();
        for _ in 0..2 {
            let whole = world.damage(CONTACTS);
            for _ in 0..2 {
                assert_eq!(world.names(), [BOB]);
                assert_eq!(world.hub.clone().chat_sessions_list().unwrap().len(), 1);
            }
            assert_warned(NO_CONTACTS);
            world.fixture.overwrite(CONTACTS, &whole);
            assert_eq!(sorted(), want);
            assert_not_warned();
        }
    }
}

/// 只有企业微信联系人的类型读不出来时给出警告，用与公众号一起读出的类型列出会话表里的会话，
/// 不把它列成没有消息的会话。
#[test]
fn types_that_cannot_be_read_come_with_the_other_contacts() {
    // 联系人表里没有的在 `stranger` 里找
    let world = World::new("types", &[CORP, "stranger@openim"], vec![], vec![]);
    let listed = world.list();
    let corp = |s: &&(String, i64, i64, String)| s.0 == CORP;
    let found = listed.iter().find(corp).unwrap();
    assert_eq!((found.1, found.2), (1_600_000_000, 2));
    assert_not_warned();
    // `stranger` 在第 3 页
    world.fixture.damage(CONTACTS, |page| page == 3);
    assert_eq!(world.list().iter().find(corp), Some(found));
    assert_eq!(world.names().len(), listed.len());
    assert_warned(NO_CONTACTS);
}

/// 公众号的消息表读不出来时照样列出它，没有时间和未读数，排在最后；几个公众号因为同一个原因读不出来时只警告一次。
/// 一个消息库列不出表时，所有公众号都读不出来，同样警告。
#[test]
fn official_accounts_that_cannot_be_read_are_listed_without_their_times() {
    let now = chrono::Utc::now().timestamp();
    let news = vec![article(NEWS, 1, now - 60, "news")];
    let post = vec![article(POST, 1, now - 9_000, "post")];
    let world = World::new("times", &[], news, post);
    let listed = [NEWS, POST, BOB, CORP];
    assert_eq!(world.names(), listed);
    assert_not_warned();
    let every: fn(usize) -> bool = |_| true;
    for damaged in [|page| page > 1, every] {
        let whole = world.fixture.damage(BIZ, damaged);
        for _ in 0..2 {
            let list = world.list();
            assert_eq!(list[0].0, BOB);
            for id in [NEWS, POST] {
                let s = list.iter().find(|s| s.0 == id).unwrap();
                let summary = "View the official account's past messages";
                assert_eq!((s.1, s.2, s.3.as_str()), (0, 0, summary), "{id}");
            }
        }
        assert_warned(NO_TIMES);
        world.fixture.overwrite(BIZ, &whole);
        assert_eq!(world.names(), listed);
        assert_not_warned();
    }
}

/// 公众号的最新消息读不出来时，时间照样读出，没有未读数，摘要仍是查看历史消息的提示，给出警告。
#[test]
fn latest_messages_that_cannot_be_read_leave_out_the_unread_count() {
    let at = chrono::Utc::now().timestamp() - 60;
    let news = vec![article(NEWS, 1, at, &"x".repeat(60_000))];
    let world = World::new("unread", &[], news, vec![]);
    assert_eq!((world.list()[0].1, world.list()[0].2), (at, 1));
    assert_not_warned();
    // 这些页放着这条消息的后半截，只有读它的内容时才读
    let whole = world.fixture.damage(BIZ, |page| (15..18).contains(&page));
    for _ in 0..2 {
        let summary = "View the official account's past messages".to_string();
        assert_eq!(world.list()[0], (NEWS.to_string(), at, 0, summary));
    }
    assert_warned(NO_UNREAD);
    world.fixture.overwrite(BIZ, &whole);
    assert_eq!(world.list()[0].2, 1);
    assert_not_warned();
}

/// 账号没有联系人、公众号的消息库，或者没有要读的表时，按没有处理，不警告；会话表读不出来仍是错误。
#[test]
fn what_the_account_lacks_is_not_warned_of() {
    let now = chrono::Utc::now().timestamp();
    let news = vec![article(NEWS, 1, now, "x")];
    let world = World::new("absent", &[CORP], news, vec![]);
    let storage = world.fixture.db_storage();
    world
        .fixture
        .db_from(CONTACTS, "create table label(label_id_ integer)");
    assert_eq!(world.names(), [BOB]);
    std::fs::remove_file(storage.join(CONTACTS)).unwrap();
    assert_eq!(world.names(), [BOB]);
    assert_not_warned();

    let world = World::new("absent-biz", &[], vec![], vec![]);
    let storage = world.fixture.db_storage();
    std::fs::remove_file(storage.join(BIZ)).unwrap();
    assert_eq!(world.names().len(), 4);
    std::fs::remove_dir_all(storage.join("message")).unwrap();
    assert_eq!(world.names().len(), 4);
    assert_not_warned();

    world.damage(SESSIONS);
    let err = world.hub.chat_sessions_list().unwrap_err();
    assert_eq!(err.code, "native_error");
    assert_not_warned();
}
