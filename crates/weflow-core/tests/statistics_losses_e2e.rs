//! 统计和计数读不出来时怎样（#1591）：读不出的数据库让命令失败，不给出少算的数；账号没有要读的数据库时按没有计；
//! 失败和没有都不留进缓存，数据库读得出来之后数字是对的。
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "测试辅助函数用 panic 让测试失败"
)]

mod common;

use std::cell::Cell;
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use common::damage;
use serde_json::{json, Value};
use weflow_core::error::AppResult;
use weflow_core::services::{Freshness, ServiceHub};
use weflow_native::fixture::{
    ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, TestDir, T0,
};
use weflow_native::sqlcipher::PAGE_SIZE;

const ROOM: &str = "room1@chatroom";
const MESSAGES: &str = "message/message_0.db";
const MOMENTS: &str = "sns/sns.db";
const CONTACTS: &str = "contact/contact.db";
const SESSIONS: &str = "session/session.db";

/// 一个群和两个私聊的账号：Bob 和群的消息在第一个消息库，Amy 的在第二个；朋友圈有 Bob 的两条和自己的一条。
fn account(f: &Fixture) {
    let session = |username| SessionSpec {
        username,
        last_timestamp: T0,
        last_msg_type: 1,
        ..Default::default()
    };
    f.session_db(&["wxid_bob", "wxid_amy", ROOM].map(session));
    f.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me"),
            ContactSpec::new("wxid_bob", 1, "Bob"),
            ContactSpec::new("wxid_amy", 1, "Amy"),
            ContactSpec::new(ROOM, 2, "Room"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: "wxid_bob",
            members: &[("wxid_me", ""), ("wxid_bob", "")],
        }],
    );
    let text = |id, from| MsgSpec::text(id, from, T0 + id, "hello");
    f.message_shard(
        0,
        &[
            (
                "wxid_bob",
                vec![text(1, "wxid_bob"), text(2, "wxid_me"), text(3, "wxid_bob")],
            ),
            (ROOM, vec![text(1, "wxid_bob"), text(2, "wxid_me")]),
        ],
    );
    f.message_shard(1, &[("wxid_amy", vec![text(1, "wxid_amy")])]);
    let post = |tid, user| SnsPostSpec {
        tid,
        user,
        create_time: T0 + tid,
        desc: "post",
        kind: 1,
        media: 0,
        likes: &[],
        extra: "",
    };
    f.sns_db(&[post(1, "wxid_bob"), post(2, "wxid_bob"), post(3, "wxid_me")]);
}

/// 账号 [`account`] 的 hub。
fn hub(tag: &str) -> (TestDir, ServiceHub, Fixture) {
    common::custom_hub(tag, account)
}

/// 账号的一个数据库现在的内容，弄坏之后用 [`restore`](Self::restore) 放回去。
struct Kept<'a> {
    f: &'a Fixture,
    rel: &'a str,
    bytes: Vec<u8>,
    /// 改过这个文件的次数。
    changes: Cell<u64>,
}

impl<'a> Kept<'a> {
    fn of(f: &'a Fixture, rel: &'a str) -> Self {
        Self {
            f,
            rel,
            bytes: std::fs::read(f.db_storage().join(rel)).unwrap(),
            changes: Cell::new(0),
        }
    }

    fn damage(&self) {
        damage(self.f, self.rel);
        self.touch();
    }

    /// 只弄坏第 `n` 页（从 0 数起）。
    fn damage_page(&self, n: usize) {
        let mut bytes = self.bytes.clone();
        bytes[n * PAGE_SIZE + 100] ^= 0xff;
        self.write(&bytes);
    }

    fn restore(&self) {
        self.write(&self.bytes);
    }

    fn write(&self, bytes: &[u8]) {
        std::fs::write(self.f.db_storage().join(self.rel), bytes).unwrap();
        self.touch();
    }

    /// 让修改时间与之前的都不同：相隔太近的两次写入，文件系统记的时间可能相同，数据库层就看不出文件变了。
    fn touch(&self) {
        self.changes.set(self.changes.get() + 1);
        let path = self.f.db_storage().join(self.rel);
        let file = std::fs::File::options().write(true).open(path).unwrap();
        let later = Duration::from_secs(60 * self.changes.get());
        file.set_modified(SystemTime::now() + later).unwrap();
    }
}

fn remove(f: &Fixture, rel: &str) {
    std::fs::remove_file(f.db_storage().join(rel)).unwrap();
}

fn value<T: serde::Serialize>(result: AppResult<T>) -> AppResult<Value> {
    result.map(|v| json!(v))
}

/// 一项统计的名字和它的结果。
type Counted = (&'static str, AppResult<Value>);

/// 读消息的统计和计数，各自的结果。
fn message_counts(hub: &ServiceHub) -> Vec<Counted> {
    let strs = |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() };
    let ids = strs(&["wxid_bob", "wxid_amy", ROOM]);
    vec![
        ("overall", value(hub.analytics_overall_statistics())),
        ("rankings", value(hub.analytics_contact_rankings(0, 0, 0))),
        ("time", value(hub.analytics_time_distribution())),
        (
            "export-stats",
            value(hub.chat_export_stats(&ids, 0, 0, false)),
        ),
        (
            "export-stats with relations",
            value(hub.chat_export_stats(&ids, 0, 0, true)),
        ),
        ("counts", value(hub.chat_counts(&ids))),
        (
            "members",
            value(hub.group_members_panel(ROOM, true).map(|panel| panel.0)),
        ),
        ("ranking", value(hub.group_message_ranking(ROOM, 0, 0, 0))),
        ("hours", value(hub.group_active_hours(ROOM, 0, 0))),
        ("media", value(hub.group_media_stats(ROOM, 0, 0))),
        (
            "member",
            value(hub.group_member_analytics(ROOM, "wxid_bob", 0, 0)),
        ),
        ("detail", value(hub.chat_detail("wxid_bob"))),
        ("detail --fast", value(hub.chat_detail_fast("wxid_bob"))),
        ("detail --extra", value(hub.chat_detail_extra("wxid_bob"))),
        ("dates", value(hub.chat_dates("wxid_bob"))),
        ("date-counts", value(hub.chat_date_counts("wxid_bob"))),
    ]
}

/// 朋友圈的统计，`--prefer-cache` 的在前。
fn moment_counts(hub: &ServiceHub) -> Vec<Counted> {
    vec![
        (
            "stats --prefer-cache",
            value(hub.sns_export_stats(Freshness::Cached)),
        ),
        ("stats", value(hub.sns_export_stats(Freshness::Fresh))),
        (
            "post-counts --prefer-cache",
            value(hub.sns_user_post_counts(Freshness::Cached)),
        ),
        (
            "post-counts",
            value(hub.sns_user_post_counts(Freshness::Fresh)),
        ),
        (
            "post-counts --user",
            value(hub.sns_user_post_stats("wxid_bob")),
        ),
    ]
}

/// 每一项都成功，写成（名字，结果）。
fn read(counted: Vec<Counted>) -> Vec<(&'static str, Value)> {
    counted
        .into_iter()
        .map(|(what, result)| match result {
            Ok(value) => (what, value),
            Err(e) => panic!("{what}: {e}"),
        })
        .collect()
}

/// 每一项都是读数据库失败的错误。
fn assert_unread(counted: Vec<Counted>) {
    for (what, result) in counted {
        let err = result.expect_err(what);
        assert_eq!(err.code, "native_error", "{what}: {}", err.message);
    }
}

// ── 消息 ──

#[test]
fn counts_of_messages_that_cannot_be_read_fail() {
    let (_root, hub, f) = hub("messages");
    let whole = read(message_counts(&hub));
    let kept = Kept::of(&f, MESSAGES);
    kept.damage();
    assert_unread(message_counts(&hub));
    // 不带消息数的成员面板不读消息
    let (members, _) = hub.group_members_panel(ROOM, false).unwrap();
    assert_eq!(members.len(), 2);
    kept.restore();
    assert_eq!(read(message_counts(&hub)), whole);
}

/// 只有一个会话读不出来时，私聊的统计也失败，而不是数其余的会话。
#[test]
fn one_conversation_that_cannot_be_read_fails_the_statistics() {
    let (_root, hub, f) = hub("one");
    Kept::of(&f, "message/message_1.db").damage();
    let all = ["wxid_bob".to_string(), "wxid_amy".to_string()];
    assert_unread(vec![
        ("overall", value(hub.analytics_overall_statistics())),
        ("rankings", value(hub.analytics_contact_rankings(0, 0, 0))),
        ("time", value(hub.analytics_time_distribution())),
        (
            "export-stats",
            value(hub.chat_export_stats(&all, 0, 0, false)),
        ),
    ]);
    let stats = hub.chat_export_stats(&all[..1], 0, 0, false).unwrap();
    assert_eq!(json!(stats)["data"]["wxid_bob"]["totalMessages"], 3);
}

/// 数据库层统计不了而逐批读出消息时，读到一半读不出来同样失败，不给出前面几批的数。
#[test]
fn statistics_that_stop_halfway_fail() {
    let (_root, hub, f) = common::custom_hub("halfway", |f| {
        account(f);
        // 长得要用溢出页：列出消息、按天统计都不读溢出页
        let long = "x".repeat(5000);
        let many = (1..=1200)
            .map(|i| MsgSpec::text(i, "wxid_bob", T0 + i, &long))
            .collect();
        f.message_shard(0, &[("wxid_bob", many)]);
        // Amy 的表没有 `create_time`，数据库层统计不了；她没有消息
        f.db_from(
            "message/message_1.db",
            &format!(
                "create table Name2Id(user_name text primary key, is_session integer);
                 create table \"{}\"(local_id integer primary key, local_type integer, real_sender_id integer);",
                weflow_native::msg::table_name_for("wxid_amy")
            ),
        );
    });
    let total = || Ok(hub.analytics_overall_statistics()?.total_messages);
    assert_eq!(value(total()).unwrap(), 1200);
    let kept = Kept::of(&f, MESSAGES);
    let pages = kept.bytes.len() / PAGE_SIZE;
    let damaged = (pages * 9 / 10..pages).find(|&n| {
        kept.damage_page(n);
        // 弄坏的是后面一条消息的溢出页：消息列得出，内容读不全
        hub.chat_date_counts("wxid_bob").is_ok() && hub.messages("wxid_bob", 0, 0).is_err()
    });
    assert!(damaged.is_some(), "no overflow page among the last pages");
    assert_unread(vec![
        ("overall", value(hub.analytics_overall_statistics())),
        ("rankings", value(hub.analytics_contact_rankings(0, 0, 0))),
        ("time", value(hub.analytics_time_distribution())),
    ]);
}

/// 列不出消息库（`message` 不是目录）时报告，而不是当作没有消息。
#[test]
fn message_databases_that_cannot_be_listed_fail_the_statistics() {
    let (_root, hub, f) = hub("unlisted");
    let dir = f.db_storage().join("message");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, b"not a directory").unwrap();
    assert_unread(message_counts(&hub));
}

/// 读不出消息时，群提示（自己在群里的消息数）不写成 0。
#[test]
fn counts_that_fail_are_not_kept_as_a_group_hint() {
    let (_root, hub, f) = hub("hint");
    let hint = || hub.group_hint(ROOM).unwrap().count;
    let stats = || hub.chat_export_stats(&[ROOM.to_string()], 0, 0, false);
    let kept = Kept::of(&f, MESSAGES);
    kept.damage();
    hub.group_members_panel(ROOM, true).unwrap_err();
    stats().unwrap_err();
    assert_eq!(hint(), None);
    kept.restore();
    hub.group_members_panel(ROOM, true).unwrap();
    assert_eq!(hint(), Some(1));
    kept.damage();
    hub.group_members_panel(ROOM, true).unwrap_err();
    stats().unwrap_err();
    assert_eq!(hint(), Some(1));
}

/// 没有消息库的账号没有消息，各项照样成功；在会话列表里而没有消息表的会话同样算没有消息。
#[test]
fn an_account_without_messages_counts_none() {
    let (_root, hub, f) = hub("no-messages");
    let dir = f.db_storage().join("message");
    std::fs::remove_dir_all(&dir).unwrap();
    let counted: HashMap<_, _> = read(message_counts(&hub)).into_iter().collect();
    assert_eq!(counted["overall"]["totalMessages"], 0);
    assert_eq!(counted["rankings"], json!([]));
    assert_eq!(counted["time"]["monthlyDistribution"], json!({}));
    assert_eq!(
        counted["export-stats"]["data"]["wxid_bob"]["totalMessages"],
        0
    );
    assert!(counted["members"]
        .as_array()
        .unwrap()
        .iter()
        .all(|m| m["messageCount"] == 0));
    assert_eq!(counted["detail"]["messageCount"], 0);
    assert_eq!(counted["detail"]["messageTables"], json!([]));
    assert_eq!(counted["dates"]["dates"], json!([]));

    std::fs::create_dir(&dir).unwrap();
    f.message_shard(
        0,
        &[(
            "wxid_bob",
            vec![MsgSpec::text(1, "wxid_bob", T0, "a new one")],
        )],
    );
    let overall = hub.analytics_overall_statistics().unwrap();
    assert_eq!(overall.total_messages, 1);
    let ranked = hub.analytics_contact_rankings(0, 0, 0).unwrap();
    assert_eq!(ranked.len(), 1, "wxid_amy has no table");
}

// ── 联系人和会话 ──

/// 导出统计里群的成员数、共同的群和好友读不出来时失败；不要关系时不读会话和好友。
#[test]
fn the_relations_of_the_export_statistics_fail_when_they_cannot_be_read() {
    let (_root, hub, f) = hub("relations");
    let stats = |ids: &[&str], relations| {
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        value(hub.chat_export_stats(&ids, 0, 0, relations))
    };
    let of = |v: AppResult<Value>, id: &str, field: &str| v.unwrap()["data"][id][field].clone();
    let contacts = Kept::of(&f, CONTACTS);
    contacts.damage();
    assert_unread(vec![
        ("members of a group", stats(&[ROOM], false)),
        ("groups in common", stats(&["wxid_bob"], true)),
        ("groups", value(hub.group_chats())),
    ]);
    let alone = stats(&["wxid_bob"], false);
    assert_eq!(of(alone, "wxid_bob", "totalMessages"), 3);
    contacts.restore();

    Kept::of(&f, SESSIONS).damage();
    assert_unread(vec![("groups in common", stats(&["wxid_bob"], true))]);
    let room = stats(&[ROOM], true);
    assert_eq!(of(room, ROOM, "groupMutualFriends"), 1);
}

/// 群成员的联系人读不出来时（读得出有哪些成员），成员面板失败，不把好友说成不是好友。
#[test]
fn members_whose_contacts_cannot_be_read_fail_the_panel() {
    let (_root, hub, f) = hub("panel-contacts");
    let tables = "contact(id integer primary key, username text, local_type integer, remark text,
            nick_name text, alias text, big_head_url text, small_head_url text)";
    let sql = format!(
        "create table {tables}; create table {};
         insert into contact values (1, 'wxid_me', 1, null, 'Me', null, null, null),
             (2, 'wxid_bob', 1, null, 'Bob', null, null, null);
         create table name2id(username text primary key);
         insert into name2id(rowid, username) values (1, 'wxid_me'), (2, 'wxid_bob'), (3, 'wxid_far');
         create table chat_room(id integer primary key, username text, owner text, ext_buffer blob);
         insert into chat_room values (9, '{ROOM}', 'wxid_bob', null);
         create table chatroom_member(room_id integer, member_id integer);
         insert into chatroom_member values (9, 1), (9, 2), (9, 3);",
        tables.replacen("contact", "stranger", 1)
    );
    f.contact_db_from(&sql);
    let friends = || -> AppResult<Vec<(String, bool)>> {
        let (members, _) = hub.group_members_panel(ROOM, false)?;
        Ok(members
            .into_iter()
            .map(|m| (m.username, m.is_friend))
            .collect())
    };
    let want = [("wxid_bob", true), ("wxid_me", false), ("wxid_far", false)];
    let is = |got: AppResult<Vec<(String, bool)>>| {
        let got = got.unwrap();
        let got: Vec<(&str, bool)> = got.iter().map(|(u, f)| (u.as_str(), *f)).collect();
        assert_eq!(got, want);
    };
    is(friends());
    let kept = Kept::of(&f, CONTACTS);
    // 第 3 页是 `stranger`
    kept.damage_page(2);
    assert_unread(vec![("panel", value(friends()))]);
    kept.restore();
    is(friends());
}

/// 没有联系人数据库的账号：群照样列出，成员数为 0。
#[test]
fn an_account_without_contacts_lists_its_groups() {
    let (_root, hub, f) = hub("no-contacts");
    remove(&f, CONTACTS);
    let groups = hub.group_chats().unwrap();
    assert_eq!((groups.len(), groups[0].member_count), (1, 0));
    let stats = hub.chat_export_stats(&[ROOM.to_string()], 0, 0, true);
    let room = value(stats).unwrap()["data"][ROOM].clone();
    assert_eq!(
        (&room["totalMessages"], &room["groupMemberCount"]),
        (&json!(2), &json!(0))
    );
}

// ── 朋友圈 ──

/// 朋友圈读不出来时统计失败，不给出 0，也不把 0 留给之后的 `--prefer-cache`。
#[test]
fn counts_of_moments_that_cannot_be_read_fail_and_are_not_kept() {
    let (_root, hub, f) = hub("moments");
    let kept = Kept::of(&f, MOMENTS);
    kept.damage();
    assert_unread(moment_counts(&hub));
    kept.restore();
    let stats = json!({ "totalPosts": 3, "totalFriends": 2, "myPosts": 1 });
    let counts = json!({ "wxid_bob": 2, "wxid_me": 1 });
    let whole = [
        ("stats --prefer-cache", stats.clone()),
        ("stats", stats.clone()),
        ("post-counts --prefer-cache", counts.clone()),
        ("post-counts", counts),
        (
            "post-counts --user",
            json!({ "username": "wxid_bob", "totalPosts": 2 }),
        ),
    ];
    assert_eq!(read(moment_counts(&hub)), whole);

    // 读出过之后又读不出来：重新读的失败，不把保存的当作现在的；没有过期的保存结果照样给 `--prefer-cache`
    kept.damage();
    hub.sns_export_stats(Freshness::Fresh).unwrap_err();
    hub.sns_user_post_counts(Freshness::Fresh).unwrap_err();
    let cached = hub.sns_export_stats(Freshness::Cached);
    assert_eq!(value(cached).unwrap(), stats);
    kept.restore();
    assert_eq!(read(moment_counts(&hub)), whole);
}

/// 没有朋友圈数据库的账号没有动态，各项照样成功；数据库出现之后，`--prefer-cache` 给出的是读到的，不是之前的 0。
#[test]
fn an_account_without_moments_counts_none() {
    let (_root, hub, f) = hub("no-moments");
    let kept = Kept::of(&f, MOMENTS);
    remove(&f, MOMENTS);
    let none = json!({ "totalPosts": 0, "totalFriends": 0, "myPosts": 0 });
    let counted: HashMap<_, _> = read(moment_counts(&hub)).into_iter().collect();
    assert_eq!(counted["stats"], none);
    assert_eq!(counted["stats --prefer-cache"], none);
    assert_eq!(counted["post-counts"], json!({}));
    assert_eq!(counted["post-counts --user"]["totalPosts"], 0);
    kept.restore();
    let stats = hub.sns_export_stats(Freshness::Cached).unwrap();
    assert_eq!((stats.total_posts, stats.my_posts), (3, Some(1)));
    let counts = hub.sns_user_post_counts(Freshness::Cached).unwrap();
    assert_eq!(counts["wxid_bob"], 2);
}
