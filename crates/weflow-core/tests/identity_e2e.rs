//! 账号自己的 id 或好友的 id 以 `_` 加 4 个字符结尾、形似账号目录名时（#1559），
//! 各处仍分得清哪个是账号自己、哪个是好友。

mod common;

use serde_json::Value;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{Freshness, MessageExportRequest, ServiceHub};
use weflow_native::fixture::{
    ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, TestDir, T0,
};

const ROOM: &str = "team@chatroom";

/// 一个账号：它的 id，以及与它相似的两个好友的 id；账号目录名是它的 id 加上 `_ab12`。
struct Account {
    own: &'static str,
    friends: [&'static str; 2],
}

const ACCOUNTS: [Account; 2] = [
    Account {
        own: "lily_1998",
        friends: ["lily_2000", "lily"],
    },
    Account {
        own: "lily",
        friends: ["lily_2000", "lily_1998"],
    },
];

impl Account {
    /// 微信给账号的目录名。
    fn folder(&self) -> String {
        format!("{}_ab12", self.own)
    }

    /// 配置的 wxid 为 `configured`、数据目录为账号目录的上一级时的 hub。
    ///
    /// 三个人同在群里：自己说了 3 句，群昵称为 `Own in team`；第一个好友说了 2 句，没有群昵称；
    /// 第二个好友说了 1 句，群昵称为 `Second in team`。会话列表里还有与两个好友、与自己的单聊；
    /// 朋友圈里有自己的 2 条动态和两个好友的各 1 条。
    fn hub(&self, configured: &str) -> (TestDir, ServiceHub) {
        let (own, [first, second]) = (self.own, self.friends);
        let root = common::temp_dir("identity");
        let f = Fixture::new(&root.join("data"), &self.folder());
        f.contact_db(
            &[
                ContactSpec::new(own, 1, "Own"),
                ContactSpec::new(first, 1, "First"),
                ContactSpec::new(second, 1, "Second"),
                ContactSpec::new(ROOM, 2, "Team"),
            ],
            &[RoomSpec {
                username: ROOM,
                owner: "",
                members: &[
                    (own, "Own in team"),
                    (first, ""),
                    (second, "Second in team"),
                ],
            }],
        );
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[session(ROOM), session(first), session(second), session(own)]);
        let said = (1..)
            .zip([own, first, own, second, first, own])
            .map(|(i, who)| MsgSpec::text(i, who, T0 + i, &format!("{who}:\nhello {i}")))
            .collect();
        let chat = |who| vec![MsgSpec::text(1, who, T0, "hi")];
        f.message_shard(
            0,
            &[
                (ROOM, said),
                (first, chat(first)),
                (second, chat(second)),
                (own, chat(own)),
            ],
        );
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
        f.sns_db(&[post(1, own), post(2, first), post(3, own), post(4, second)]);
        let hub =
            common::hub_for_account(&root, &f.account_dir, &f.key_hex(), configured, |profile| {
                profile.db_path = Some(f.root.to_string_lossy().into_owned());
            });
        (root, hub)
    }

    /// 对档案中 wxid 的两种写法（账号目录名和 id）各运行一次 `check`。
    fn configured_either_way(&self, check: impl Fn(&str, &TestDir, &ServiceHub)) {
        for configured in [self.folder().as_str(), self.own] {
            let (root, hub) = self.hub(configured);
            check(
                &format!("{} configured as {configured}", self.own),
                &root,
                &hub,
            );
        }
    }

    /// 三个人的（id，是否是好友，群昵称，消息数），按 id 排列。
    fn expected(&self) -> Vec<(String, bool, String, i64)> {
        let [first, second] = self.friends;
        sorted(vec![
            (self.own.into(), false, "Own in team".into(), 3),
            (first.into(), true, String::new(), 2),
            (second.into(), true, "Second in team".into(), 1),
        ])
    }
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

/// 成员面板：自己不是好友，形似自己的两个 id 是好友，各自的群昵称和消息数不混在一起；群提示是自己的消息数。
#[test]
fn the_members_panel_tells_the_account_from_ids_like_it() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, _root, hub| {
            let (panel, _) = hub.group_members_panel(ROOM, true).unwrap();
            let members = panel
                .into_iter()
                .map(|m| (m.username, m.is_friend, m.group_nickname, m.message_count))
                .collect();
            assert_eq!(sorted(members), account.expected(), "{case}");
            assert_eq!(hub.group_hint(ROOM).unwrap().count, Some(3), "{case}");
        });
    }
}

/// 成员列表和导出的成员表：每个人的群昵称是他自己的。
#[test]
fn the_member_list_and_its_export_give_each_member_their_own_nickname() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, root, hub| {
            let nicknames: Vec<(String, String)> = account
                .expected()
                .into_iter()
                .map(|(id, _, nickname, _)| (id, nickname))
                .collect();
            let text = |v: &Value| v.as_str().unwrap().to_string();
            let listed = hub
                .group_members_full(ROOM)
                .unwrap()
                .iter()
                .map(|m| (text(&m["username"]), text(&m["groupNickname"])))
                .collect();
            assert_eq!(sorted(listed), nicknames, "{case}");
            let csv = root.join("members.csv");
            hub.group_export_members(ROOM, &csv).unwrap();
            let written = std::fs::read_to_string(&csv).unwrap();
            for (id, nickname) in &nicknames {
                assert!(
                    written.contains(&format!(",{nickname},{id},")),
                    "{case}: no {id} with {nickname:?} in {written}"
                );
            }
        });
    }
}

/// arkme-json 的 `groupMembers`：自己不是好友，形似自己的两个 id 是好友，各有自己的消息数；
/// `senders` 里是三个人的 id。
#[test]
fn arkme_json_tells_the_account_from_ids_like_it() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, root, hub| {
            let out = root.join("arkme.json");
            let req = MessageExportRequest {
                session_id: ROOM.into(),
                format: "arkme-json".into(),
                start: None,
                end: None,
                sender: None,
                display_pref: DisplayPref::Remark,
                excel_compact: false,
            };
            hub.export_messages(&req, &out).unwrap();
            let written: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
            let text = |v: &Value| v.as_str().unwrap_or("").to_string();
            let members = written["groupMembers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| {
                    (
                        text(&m["wxid"]),
                        m["isFriend"].as_bool().unwrap(),
                        text(&m["groupNickname"]),
                        m["messageCount"].as_i64().unwrap(),
                    )
                })
                .collect();
            assert_eq!(sorted(members), account.expected(), "{case}");
            let senders = written["senders"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| text(&s["wxid"]))
                .collect();
            let [first, second] = account.friends;
            assert_eq!(
                sorted(senders),
                sorted(vec![
                    account.own.to_string(),
                    first.to_string(),
                    second.to_string()
                ]),
                "{case}"
            );
        });
    }
}

/// 私聊的统计不算与自己的会话，联系人列表和计数不算自己；形似自己的两个 id 都在其中。自己的动态数不算他们的。
#[test]
fn private_chats_and_contacts_leave_out_the_account_only() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, _root, hub| {
            let friends = sorted(account.friends.map(String::from).to_vec());
            let chats = hub
                .analytics_exclude_candidates()
                .unwrap()
                .into_iter()
                .map(|c| c.username)
                .collect();
            assert_eq!(sorted(chats), friends, "{case}");
            let contacts = hub
                .chat_contacts_parsed()
                .unwrap()
                .into_iter()
                .map(|c| c.username)
                .filter(|u| u != ROOM)
                .collect();
            assert_eq!(sorted(contacts), friends, "{case}");
            assert_eq!(hub.chat_tab_counts().unwrap().private, 2, "{case}");
            let moments = hub.sns_export_stats(Freshness::Fresh).unwrap();
            assert_eq!(moments.total_posts, 4, "{case}");
            assert_eq!(moments.my_posts, Some(2), "{case}");
            assert_eq!(hub.my_wxid_pub(), account.own, "{case}");
        });
    }
}
