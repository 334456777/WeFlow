//! 要看引擎内部的推送测试共用的合成账号。

use std::time::Duration;

use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, TestDir};

use super::*;
use crate::output::captured;

pub(super) const ME: &str = "wxid_me_ab12";
pub(super) const BOB: &str = "wxid_bob";
pub(super) const CAROL: &str = "wxid_carol";
/// 企业微信联系人：它的会话按联系人的类型列出。
pub(super) const CORP: &str = "corp@openim";
/// 公众号：会话表里没有它，它的会话由联系人列出，时间和未读数由消息得出。
pub(super) const NEWS: &str = "gh_news";
/// 其他会话所在的消息库。
pub(super) const MESSAGES: &str = "message/message_0.db";
/// [`CORP`] 所在的消息库。
pub(super) const CORP_MESSAGES: &str = "message/message_1.db";
/// [`NEWS`] 所在的消息库。
pub(super) const NEWS_MESSAGES: &str = "message/biz_message_0.db";
pub(super) const SESSIONS: &str = "session/session.db";
pub(super) const CONTACTS: &str = "contact/contact.db";

/// 合成账号和推送它的引擎。
pub(super) struct World {
    pub(super) engine: PushEngine,
    pub(super) fixture: Fixture,
    /// 下一轮的时间（Unix 秒）。
    pub(super) now: i64,
    pub(super) root: TestDir,
}

impl World {
    /// 写有 `chats`（会话、未读数、消息）的账号，引擎以它为基线；配置由 `tweak` 修改。
    pub(super) fn new(
        tag: &str,
        chats: &[(&'static str, i64, Vec<MsgSpec>)],
        tweak: impl FnOnce(&mut crate::config::ConfigStore),
    ) -> Self {
        let root = TestDir::new(&format!("weflow-push-{tag}"));
        let fixture = Fixture::new(&root.path().join("data"), ME);
        let ids: Vec<&str> = chats.iter().map(|chat| chat.0).collect();
        know(&fixture, &ids);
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
            now: chrono::Utc::now().timestamp(),
            root,
        }
    }

    /// 换一个刚启动的引擎，以账号现在的内容为基线。
    pub(super) fn restart(&mut self) {
        self.engine = PushEngine::new(self.engine.hub.clone());
        assert!(self.engine.bootstrap());
    }

    /// 弄坏 `rel` 处除第一页以外的每一页，返回原来的内容。
    pub(super) fn damage(&self, rel: &str) -> Vec<u8> {
        self.fixture.damage(rel, |page| page > 1)
    }

    pub(super) fn restore(&self, rel: &str, whole: &[u8]) {
        self.fixture.overwrite(rel, whole);
    }

    /// 一轮推送的内容。
    pub(super) fn round(&mut self) -> Vec<String> {
        let pushed = self.engine.flush_at(true, self.now);
        let contents = pushed.iter().map(|p| p["content"].as_str().unwrap());
        contents.map(str::to_string).collect()
    }

    /// 如同过去了 `by`；刚开机、没有那么早的 [`Instant`] 时返回 `false`。
    pub(super) fn age(&mut self, by: Duration) -> bool {
        self.now += i64::try_from(by.as_secs()).unwrap();
        let mut aged = true;
        for pending in self.engine.pending.values_mut() {
            aged &= pending.age(by);
        }
        aged
    }
}

/// 写入联系人：账号自己、Bob、Carol，以及 `ids` 中的企业微信联系人和公众号。
pub(super) fn know(f: &Fixture, ids: &[&str]) {
    let mut contacts = vec![
        ContactSpec::new(ME, 1, "Me"),
        ContactSpec::new(BOB, 1, "Bob"),
        ContactSpec::new(CAROL, 1, "Carol"),
    ];
    for (id, local_type, name) in [(CORP, 5, "Corp"), (NEWS, 1, "News")] {
        if ids.contains(&id) {
            contacts.push(ContactSpec::new(id, local_type, name));
        }
    }
    f.contact_db(&contacts, &[]);
}

/// 写入会话列表和各会话的消息。
pub(super) fn write(f: &Fixture, chats: &[(&'static str, i64, Vec<MsgSpec>)]) {
    list(f, chats);
    let mut others = Vec::new();
    for (id, _, messages) in chats {
        let chat = (*id, messages.clone());
        match *id {
            CORP => f.message_shard(1, &[chat]),
            NEWS => f.biz_message_db(0, &[chat]),
            _ => others.push(chat),
        }
    }
    f.message_shard(0, &others);
}

/// 写入会话列表，[`NEWS`] 不在其中。
pub(super) fn list(f: &Fixture, chats: &[(&'static str, i64, Vec<MsgSpec>)]) {
    let sessions: Vec<SessionSpec<'_>> = chats
        .iter()
        .filter(|chat| chat.0 != NEWS)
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
}

pub(super) fn text(id: i64, sender: &'static str, at: i64, content: &str) -> MsgSpec {
    MsgSpec::text(id, sender, at, content)
}

/// Bob 撤回了服务器 ID 为 `server_id` 的消息的提示。
pub(super) fn recall(id: i64, at: i64, server_id: i64) -> MsgSpec {
    let xml = format!(
        "<sysmsg type=\"revokemsg\"><revokemsg><newmsgid>{server_id}</newmsgid></revokemsg></sysmsg>"
    );
    text(id, BOB, at, &xml).of_type(10002)
}
