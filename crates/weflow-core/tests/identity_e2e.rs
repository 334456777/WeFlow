//! 账号自己的 id 或好友的 id 以 `_` 加 4 个字符结尾、形似账号目录名时（#1559、#1589），
//! 各处仍分得清哪个是账号自己、哪个是好友。

mod common;

use std::path::PathBuf;

use serde_json::Value;
use weflow_core::api::ApiMediaOptions;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::services::{Freshness, MessageExportRequest, ServiceHub};
use weflow_core::video::PosterFormat;
use weflow_native::fixture::{
    ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, TestDir, T0,
};

const ROOM: &str = "team@chatroom";
/// 账号自己和第一个好友的群。
const PAIR: &str = "pair@chatroom";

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
    /// 第二个好友说了 1 句，群昵称为 `Second in team`。自己和第一个好友还有一个群 [`PAIR`]，
    /// 其中一条消息的发送者只写在内容里。会话列表里还有与两个好友、与自己的单聊，
    /// 与第一个好友的单聊中有自己付给他的转账，没有写明方向：一条由自己发出，一条由他发出；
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
                ContactSpec::new(PAIR, 2, "Pair"),
            ],
            &[
                RoomSpec {
                    username: ROOM,
                    owner: "",
                    members: &[
                        (own, "Own in team"),
                        (first, ""),
                        (second, "Second in team"),
                    ],
                },
                RoomSpec {
                    username: PAIR,
                    owner: "",
                    members: &[(own, ""), (first, "")],
                },
            ],
        );
        let session = |username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[
            session(ROOM),
            session(PAIR),
            session(first),
            session(second),
            session(own),
        ]);
        let said = (1..)
            .zip([own, first, own, second, first, own])
            .map(|(i, who)| MsgSpec::text(i, who, T0 + i, &format!("{who}:\nhello {i}")))
            .collect();
        let chat = |who| vec![MsgSpec::text(1, who, T0, "hi")];
        let transfer = |id, sender| {
            let xml = format!(
                "<msg><appmsg><title>微信转账</title><type>2000</type><wcpayinfo><feedesc>￥1.00</feedesc>\
                 <payer_username>{own}</payer_username><receiver_username>{first}</receiver_username>\
                 </wcpayinfo></appmsg></msg>"
            );
            MsgSpec::text(id, sender, T0 + id, &xml).of_type(49)
        };
        let mut paid = chat(first);
        paid.extend([transfer(2, own), transfer(3, first)]);
        let named_in_text = MsgSpec::text(2, "", T0 + 2, &format!("{first}:\nhello"));
        f.message_shard(
            0,
            &[
                (ROOM, said),
                (
                    PAIR,
                    vec![MsgSpec::text(1, own, T0 + 1, "hi"), named_in_text],
                ),
                (first, paid),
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

/// 把整个会话 `session` 导出成 `format`。
fn export_of(session: &str, format: &str) -> MessageExportRequest {
    MessageExportRequest {
        session_id: session.into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    }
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
            hub.export_messages(&export_of(ROOM, "arkme-json"), &out)
                .unwrap();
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
                .filter(|u| !u.ends_with("@chatroom"))
                .collect();
            assert_eq!(sorted(contacts), friends, "{case}");
            assert_eq!(hub.chat_tab_counts().unwrap().private, 2, "{case}");
            let moments = hub.sns_export_stats(Freshness::Fresh).unwrap();
            assert_eq!(moments.total_posts, 4, "{case}");
            assert_eq!(moments.my_posts, Some(2), "{case}");
            assert_eq!(hub.owner().wxid(), account.own, "{case}");
        });
    }
}

/// 聊天窗口与数据库层（导出、统计都用它的判断）一样分得清哪些消息是自己发的；发送者只写在内容里时也一样。
#[test]
fn the_chat_window_tells_the_messages_of_the_account_from_ids_like_it() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, _root, hub| {
            let [first, second] = account.friends;
            for session in [ROOM, PAIR, first, second, account.own] {
                let messages = hub.chat_latest_messages(session, 20).unwrap();
                assert!(!messages.is_empty(), "{case} {session}");
                for m in messages {
                    let sender = m.sender_username.unwrap();
                    let own = sender == account.own;
                    assert_eq!(m.is_send, i64::from(own), "{case} {session} {sender}");
                    let row = hub.chat_message_by_id(session, m.local_id, None).unwrap();
                    assert_eq!(row.is_send, own, "{case} {session} {sender}");
                }
            }
        });
    }
}

/// 没有写明方向的转账：付款和收款的是形似的两个 id 时，照样分得清发送者是哪一方，聊天窗口和导出的文字相同；
/// 双方的名字是各自的，账号自己没有群昵称时是「我」。
#[test]
fn a_transfer_tells_the_account_from_ids_like_it() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, _root, hub| {
            let (own, [first, second]) = (account.own, account.friends);
            for (local_id, want) in [(2, "[转账收款] ￥1.00"), (3, "[转账] ￥1.00")] {
                let row = hub.chat_message_by_id(first, local_id, None).unwrap();
                let parsed = hub.parsed_lookup(row.clone(), first).message;
                assert_eq!(parsed.parsed_content, want, "{case} {local_id}");
                let listed = hub.message_lookup(row, first).message.text;
                assert_eq!(listed.as_deref(), Some(want), "{case} {local_id}");
            }
            for (chat, payer, receiver, want) in [
                (ROOM, own, first, ("Own in team", "First")),
                (ROOM, second, first, ("Second in team", "First")),
                (first, own, first, ("Me", "First")),
                (first, second, own, ("Second", "Me")),
                (first, first, second, ("First", "Second")),
            ] {
                let names = hub.chat_transfer_names(chat, payer, receiver).unwrap();
                let names = (names.payer_name.as_str(), names.receiver_name.as_str());
                assert_eq!(names, want, "{case}: {payer} to {receiver} in {chat}");
            }
        });
    }
}

/// 共同好友和共同群：好友数是群里的好友数，不算自己；共同的群是对方自己在的群，不算形似的 id 在的。
#[test]
fn mutual_friends_and_groups_are_of_the_very_ids() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, _root, hub| {
            let [first, second] = account.friends;
            let ids = [ROOM, PAIR, first, second].map(String::from);
            let stats = hub.chat_export_stats(&ids, 0, 0, true).unwrap().data;
            let friends = |id: &str| stats[id].group_mutual_friends;
            let groups = |id: &str| stats[id].private_mutual_groups;
            assert_eq!(
                [friends(ROOM), friends(PAIR), groups(first), groups(second)],
                [Some(2), Some(1), Some(2), Some(1)],
                "{case}"
            );
        });
    }
}

/// `--sender` 只留这一个人的消息，带不带媒体都一样；给出账号目录名时报错，说明该用的裸 wxid。
#[tokio::test]
async fn a_sender_filter_keeps_the_messages_of_the_very_id() {
    let media = ApiMediaOptions {
        enabled: true,
        ..Default::default()
    };
    for account in &ACCOUNTS {
        for configured in [account.folder().as_str(), account.own] {
            let (root, hub) = account.hub(configured);
            let mut req = export_of(ROOM, "chatlab");
            for (index, (id, _, _, count)) in account.expected().into_iter().enumerate() {
                let case = format!("{} configured as {configured}, --sender {id}", account.own);
                req.sender = Some(id.clone());
                for collect in [false, true] {
                    let out = root.join(format!("sender-{index}-{collect}.json"));
                    let done = if collect {
                        hub.export_messages_with_media(&req, &out, &media).await
                    } else {
                        hub.export_messages(&req, &out)
                    };
                    done.unwrap_or_else(|e| panic!("{case}: {}", e.message));
                    let written: Value =
                        serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
                    let senders: Vec<&str> = written["messages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| m["sender"].as_str().unwrap())
                        .collect();
                    let want = vec![id.as_str(); usize::try_from(count).unwrap()];
                    assert_eq!(senders, want, "{case}");
                }
            }
            req.sender = Some(account.folder());
            let refused = hub
                .export_messages(&req, &root.join("refused.json"))
                .unwrap_err();
            assert_eq!(refused.exit_code, 2, "{configured}");
            let hint = format!(
                "use {}, not the account folder name {}",
                account.own,
                account.folder()
            );
            assert!(refused.message.contains(&hint), "{}", refused.message);
        }
    }
}

/// 一个成员的统计、消息和导出只有他自己的；成员写成账号目录名时是账号自己的。
#[test]
fn a_member_of_a_group_has_only_their_own_messages() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, root, hub| {
            let folder = account.folder();
            let expected = account.expected();
            let mut members: Vec<(&str, i64, &str)> = vec![(&folder, 3, "Own in team")];
            members.extend(
                expected
                    .iter()
                    .map(|(id, _, nickname, count)| (id.as_str(), *count, nickname.as_str())),
            );
            for (member, count, nickname) in members {
                let case = format!("{case}: {member}");
                let stats = hub.group_member_analytics(ROOM, member, 0, 0).unwrap();
                assert_eq!(stats.statistics.total_messages, count, "{case}");
                let page = hub
                    .group_member_messages(ROOM, member, 0, 0, 50, 0)
                    .unwrap();
                let of = if member == folder {
                    account.own
                } else {
                    member
                };
                let senders: Vec<&str> = page
                    .messages
                    .iter()
                    .filter_map(|m| m.sender_username.as_deref())
                    .collect();
                assert_eq!(senders, vec![of; usize::try_from(count).unwrap()], "{case}");
                let csv = root.join("member.csv");
                let exported = hub
                    .group_export_member_messages(ROOM, member, &csv, 0, 0)
                    .unwrap();
                assert_eq!(i64::try_from(exported.count).unwrap(), count, "{case}");
                let written = std::fs::read_to_string(&csv).unwrap();
                assert!(written.contains(nickname), "{case}: {written}");
            }
        });
    }
}

/// 配置的 id 没有自己的账号目录、只有形似它的 id 的目录时，不用别的账号的：数据库和微信的文件都报告找不到。
/// 配置的密钥打得开那个目录的数据库时，它就是这个账号改过名的目录，照常使用（#1652）。
#[test]
fn the_folder_of_an_id_like_the_account_is_used_only_when_the_key_opens_it() {
    let root = common::temp_dir("identity-lookalike");
    let f = Fixture::new(&root.join("data"), "lily_ab12");
    f.session_db(&[]);
    let hub = |key: Option<&str>| {
        common::hub_for_account(&root, &f.root, "", "lily_1998", |profile| {
            profile.decrypt_key = key.map(String::from);
        })
    };
    let video_info =
        |hub: &ServiceHub| hub.video_info(&"0".repeat(32), false, PosterFormat::FileUrl);
    for key in [None, Some("11".repeat(32))] {
        let hub = hub(key.as_deref());
        let refused = video_info(&hub).unwrap_err();
        assert_eq!(refused.message, "account directory not found", "{key:?}");
        assert!(hub.db_test().is_err(), "{key:?}");
    }
    let refused = hub(Some(&"11".repeat(32))).db_test().unwrap_err();
    assert!(
        refused.message.starts_with("session.db not found under"),
        "{}",
        refused.message
    );

    let hub = hub(Some(&f.key_hex()));
    assert_eq!(hub.db_test().unwrap().account_dir, f.account_dir);
    assert!(!video_info(&hub).unwrap().exists);
}

/// 清除账号时只删自己的文件：缓存和导出目录里以账号的 id 或目录名命名的，以及见解记录；形似的 id 的文件都留下。
#[test]
fn clearing_an_account_keeps_the_files_of_ids_like_it() {
    for account in &ACCOUNTS {
        account.configured_either_way(|case, root, hub| {
            let cache = hub.image_cache_root().parent().unwrap().to_path_buf();
            let exports = root.join("exports");
            let insights = hub.context().home_dir.join("insights");
            let files_of = |id: &str| {
                let folder = format!("{id}_ab12");
                vec![
                    cache.join(format!("Images/{folder}/a.jpg")),
                    cache.join(format!("Voices/{folder}/v.wav")),
                    cache.join(format!("Emojis/{}/e.gif", id.to_uppercase())),
                    cache.join(format!("{id}.json")),
                    cache.join(format!("group_my_message_counts_{id}.json")),
                    insights.join(format!("{id}.json")),
                    insights.join(format!("{id}.json.corrupt-20260101-000000-000")),
                    exports.join(format!("{id}.html")),
                    exports.join(format!("聊天记录 {id}/index.html")),
                    exports.join(format!("{folder}.zip")),
                ]
            };
            let also_of = |id: &str| {
                [
                    cache.join(format!("Voices/{id}_1700000000_1.wav")),
                    cache.join(format!("{id}-moments.json")),
                    exports.join(format!("{id}-2026.json")),
                    exports.join(format!("chat_{id}.html")),
                ]
            };
            let mine = files_of(account.own);
            // 图片的文件夹以会话命名：以账号的 id 命名的可能是别的账号与它聊天的（#1657）
            let session = |id: &str| cache.join(format!("Images/{id}/2026-01/a.jpg"));
            let mut others: Vec<PathBuf> = vec![session(account.own)];
            for id in account.friends {
                others.push(session(id));
                others.extend(files_of(id));
                others.extend(also_of(id));
            }
            for path in mine.iter().chain(&others) {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "x").unwrap();
            }
            let cleared = hub
                .clear_current_account_data(std::slice::from_ref(&exports))
                .unwrap();
            assert!(cleared.warnings.is_empty(), "{case}: {cleared:?}");
            for path in &mine {
                assert!(!path.exists(), "{case}: {} stays", path.display());
            }
            for path in &others {
                assert!(path.exists(), "{case}: {} is gone", path.display());
            }
        });
    }
}

/// 配置的名字是自己取名的 id 还是账号目录名，没有账号目录能说明时分不清，清除账号时只删以这个名字命名的：
/// 去掉后缀的名字可能是另一个账号的，它的见解记录不能重新生成（#1657）。
/// 账号目录以配置的名字命名，或者配置的密钥打得开去掉后缀的 id 的目录时，去掉后缀的就是账号的 id，照样删除。
#[test]
fn clearing_an_account_takes_its_stripped_name_only_when_a_folder_tells_it_is_its_id() {
    const CONFIGURED: &str = "lily_1998";
    const STRIPPED: &str = "lily";
    // （数据目录里的账号目录，`db_path` 是不是它自己，配置的密钥打不打得开它，去掉后缀的是不是账号的 id）
    let cases = [
        (None, false, true, false),
        (Some("lily_ab12"), false, false, false),
        (Some("lily_ab12"), false, true, true),
        (Some("lily"), false, false, false),
        (Some("lily"), false, true, true),
        (Some("lily_1998"), false, true, true),
        (Some("LILY_1998"), false, false, true),
        (Some("lily_1998_ab12"), false, true, false),
        (Some("renamed"), true, true, false),
        (Some("lily_1998"), true, true, true),
        (Some("lily_2000"), false, true, true),
        (Some("lily_1998_ab12"), true, true, false),
    ];
    for (folder, is_db_path, opens, both) in cases {
        let case = format!("{folder:?}, db_path itself: {is_db_path}, opened: {opens}");
        let root = common::temp_dir("identity-unsure");
        let data = root.join("data");
        let account = folder.map(|folder| {
            let f = Fixture::new(&data, folder);
            f.session_db(&[]);
            f
        });
        let cache = root.join("cache");
        let key = match &account {
            Some(f) if opens => f.key_hex(),
            _ => "11".repeat(32),
        };
        let hub = common::hub_for_account(&root, &data, &key, CONFIGURED, |profile| {
            profile.cache_path = Some(cache.to_string_lossy().into_owned());
            if let Some(f) = account.as_ref().filter(|_| is_db_path) {
                profile.db_path = Some(f.account_dir.to_string_lossy().into_owned());
            }
        });
        let exports = root.join("exports");
        let home = hub.context().home_dir.clone();
        // 按名字认的，以及名字只会是账号的 id 的
        let named_after = |name: &str| {
            [
                cache.join(format!("{name}.json")),
                cache.join(format!("Voices/{name}/v.wav")),
                cache.join(format!("Emojis/{name}/e.gif")),
                cache.join(format!("group_my_message_counts_{name}.json")),
                exports.join(format!("{name}.html")),
                exports.join(format!("聊天记录 {name}/index.html")),
            ]
        };
        let of_id = |id: &str| {
            [
                home.join(format!("cache/group_my_message_counts_{id}.json")),
                home.join(format!("insights/{id}.json")),
                home.join(format!("insights/{id}.json.corrupt-20260101-000000-000")),
            ]
        };
        let (id, other_id) = if both {
            (STRIPPED, CONFIGURED)
        } else {
            (CONFIGURED, STRIPPED)
        };
        let mut mine: Vec<PathBuf> = named_after(id).into_iter().chain(of_id(id)).collect();
        let mut others: Vec<PathBuf> = of_id(other_id).into();
        if both {
            mine.extend(named_after(CONFIGURED));
        } else {
            others.extend(named_after(STRIPPED));
        }
        for id in ["lily_2000", "lily_1998_2000", "lilyan"] {
            others.extend(named_after(id));
            others.extend(of_id(id));
        }
        // 图片的文件夹以会话命名
        for id in [CONFIGURED, STRIPPED] {
            let session = format!("Images/{id}/2026-01/a.jpg");
            let is_folder_name = both && id == CONFIGURED;
            let of_account = if is_folder_name {
                &mut mine
            } else {
                &mut others
            };
            of_account.push(cache.join(session));
        }
        for path in mine.iter().chain(&others) {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let shown = hub
            .account_data_paths(std::slice::from_ref(&exports))
            .unwrap();
        let cleared = hub
            .clear_current_account_data(std::slice::from_ref(&exports))
            .unwrap();
        assert_eq!(cleared.removed_paths.len(), shown.len(), "{case}");
        assert!(cleared.warnings.is_empty(), "{case}: {cleared:?}");
        for path in &mine {
            assert!(!path.exists(), "{case}: {} stays", path.display());
        }
        for path in &others {
            assert!(path.exists(), "{case}: {} is gone", path.display());
        }
    }
}
