//! 谁撤回的、是不是撤回：账号自己撤回的不推送，别人撤回的推送一次，不论微信的界面是什么语言（#1621）。
//! 判定的规则在 `message/system.rs`。

use std::time::Duration;

use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec};

use super::world::{recall, text, write, World, BOB, CAROL, ME};

const ROOM: &str = "room1@chatroom";
/// 提示里没有被撤回消息的 ID 时的推送。
const RECALLED: &str = "对方撤回了一条消息";

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 数据库里的撤回提示。
fn stored(notice: &str) -> String {
    format!("<sysmsg type=\"revokemsg\"><revokemsg><content>{notice}</content><revoketime>0</revoketime></revokemsg></sysmsg>")
}

/// 收到的撤回提示：`<session>` 是会话 `session`。
fn received(session: &str, notice: &str) -> String {
    format!(
        "<sysmsg type=\"revokemsg\"><revokemsg><session>{session}</session>\
         <replacemsg><![CDATA[{notice}]]></replacemsg></revokemsg></sysmsg>"
    )
}

/// 会话 `chat` 中只有一条旧消息、引擎查看过一次的账号。
fn world(tag: &str, chat: &'static str, old: &MsgSpec) -> World {
    let mut world = World::new(tag, &[(chat, 0, vec![old.clone()])], |_| {});
    world.fixture.contact_db(
        &[
            ContactSpec::new(ME, 1, "Me"),
            ContactSpec::new(BOB, 1, "Bob"),
            ContactSpec::new(CAROL, 1, "Carol"),
            ContactSpec::new(ROOM, 2, "Room"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: BOB,
            members: &[(ME, ""), (BOB, "你"), (CAROL, "")],
        }],
    );
    assert!(world.round().is_empty());
    world
}

/// 会话 `chat` 中到了 `said`（发送者和内容）这些撤回提示，每秒一条：推送了的那些，每一条推送一次。
fn pushed_of<'s>(
    chat: &'static str,
    said: &'s [(&'static str, String)],
) -> Vec<&'s (&'static str, String)> {
    let at = now() - 3_000;
    let old = text(1, CAROL, at - 30, "old");
    let mut world = world(&format!("said-{}", chat.len()), chat, &old);
    let notices = said.iter().zip(2..);
    let notices = notices.map(|((sender, xml), id)| text(id, sender, at + id, xml).of_type(10_000));
    write(
        &world.fixture,
        &[(chat, 0, std::iter::once(old).chain(notices).collect())],
    );
    let mut times: Vec<i64> = Vec::new();
    for _ in 0..3 {
        for pushed in world.engine.flush_at(true, world.now) {
            assert_eq!(pushed["content"], RECALLED);
            // 写在账号自己的消息上的提示，也不说是账号撤回的
            assert_ne!(pushed["sourceName"], "Me", "{pushed}");
            times.push(pushed["timestamp"].as_i64().unwrap());
        }
    }
    let pushed = times
        .iter()
        .map(|time| &said[usize::try_from(time - at - 2).unwrap()]);
    pushed.collect()
}

/// 账号自己撤回的不推送，这一轮和之后都不推送：提示单独一行的、写在自己那条消息上的、写在群成员的消息上的（群主撤回），
/// 各种界面语言、各种写法。
#[test]
fn what_the_account_recalled_itself_is_not_pushed() {
    let mut said = Vec::new();
    for notice in [
        "你撤回了一条消息",
        "你收回了一則訊息",
        "You recalled a message",
    ] {
        for content in [stored(notice), received(BOB, notice), notice.to_string()] {
            said.extend([ME, BOB, ""].map(|sender| (sender, content.clone())));
        }
        let room = format!("{ROOM}:\n{}", received(ROOM, notice));
        said.push((ROOM, room));
    }
    let by = format!("<fromusername>{ME}</fromusername>");
    // 没有认得的文字：看提示写的撤回者、发送者
    said.push((BOB, format!("<revokemsg>{by}</revokemsg>")));
    said.push((ME, stored("…")));
    for chat in [BOB, ROOM] {
        assert_eq!(pushed_of(chat, &said), [] as [&(&str, String); 0], "{chat}");
    }
}

/// 别人撤回的推送一次：各种界面语言，名字里有「你」的、名字就是自己撤回的提示的，以及写在自己那条消息上的（群主撤回）。
#[test]
fn what_someone_else_recalled_is_pushed_once() {
    let mut said = Vec::new();
    for name in [
        "Bob",
        "你",
        "爱你",
        "你撤回了一条消息",
        "You recalled a message",
    ] {
        for does in [
            "撤回了一条消息",
            "收回了一則訊息",
            "recalled a message",
            "…",
        ] {
            let notice = format!("\"{name}\" {does}");
            for content in [stored(&notice), received(ROOM, &notice)] {
                said.extend([ME, BOB, ""].map(|sender| (sender, content.clone())));
            }
            if does != "…" {
                said.push((BOB, notice));
            }
        }
    }
    said.push((BOB, stored("…")));
    let by = format!("<fromusername>{CAROL}</fromusername>");
    said.push((ME, format!("<revokemsg>{by}</revokemsg>")));
    let all: Vec<_> = said.iter().collect();
    assert_eq!(pushed_of(ROOM, &said), all);
}

/// 好友的 id 与账号自己的只差 `_` 加 4 个字符时，他的消息和撤回照常推送（#1589）。
#[test]
fn what_a_friend_with_an_id_like_the_account_sent_and_recalled_is_pushed() {
    const LIKE: &str = "wxid_me_2000";
    let at = now() - 60;
    let old = text(1, LIKE, at - 30, "old");
    let mut world = World::new("like", &[(LIKE, 0, vec![old.clone()])], |_| {});
    assert!(world.round().is_empty());
    let recalled = text(3, LIKE, at + 1, &stored("…")).of_type(10_000);
    let all = vec![old, text(2, LIKE, at, "hello"), recalled];
    write(&world.fixture, &[(LIKE, 2, all)]);
    assert_eq!(world.round(), ["hello", RECALLED]);
    assert!(world.round().is_empty());
}

/// 名字里说到撤回的人入群、改群名等提示不是撤回，按其他提示推送（#1635）。
#[test]
fn a_notice_naming_a_recall_is_not_pushed_as_one() {
    let at = now() - 60;
    let old = text(1, BOB, at - 30, "old");
    let mut world = world("named", ROOM, &old);
    let notices = [
        "\"Bob\"邀请\"撤回大师\"加入了群聊",
        "\"撤回了一条消息\"邀请你加入了群聊",
        "\"Bob\"修改群名为“撤回了一条消息”",
        "你修改群名为“你撤回了一条消息”",
    ];
    let rows = notices.iter().zip(2..);
    let rows = rows.map(|(notice, id)| text(id, BOB, at + id, notice).of_type(10_000));
    let all = std::iter::once(old).chain(rows).collect();
    write(&world.fixture, &[(ROOM, 0, all)]);
    let pushed = world.engine.flush_at(true, world.now);
    let pushed: Vec<_> = pushed
        .iter()
        .map(|p| (p["event"].as_str().unwrap(), p["content"].as_str().unwrap()))
        .collect();
    assert_eq!(pushed, notices.map(|notice| ("message.new", notice)));
    assert!(world.round().is_empty());
}

/// 写在提示里的替换文字不是被撤回的内容，不论是哪种语言。
#[test]
fn the_notice_itself_is_not_what_was_recalled() {
    let at = now() - 60;
    for (n, notice) in [
        "\"Bob\" recalled a message",
        "\"Bob\" 收回了一則訊息",
        "\"Bob\" 撤回了一条成员消息",
    ]
    .into_iter()
    .enumerate()
    {
        let old = text(1, BOB, at - 30, "old");
        let mut world = world(&format!("notice-{n}"), BOB, &old);
        let xml = format!(
            "<revokemsg><newmsgid>9999</newmsgid><replacemsg><![CDATA[{notice}]]></replacemsg></revokemsg>"
        );
        let all = vec![old, text(2, BOB, at, &xml).of_type(10_002)];
        write(&world.fixture, &[(BOB, 0, all)]);
        let want = "对方撤回了一条消息，rawid：9999，内容为“未知内容”";
        assert_eq!(world.round(), [want], "{notice}");
    }
}

/// 会话摘要显示撤回、未读数变了时扫描撤回提示，不论是哪种语言，摘要的类型是不是系统消息都看得出。
#[test]
fn a_recall_the_chat_list_shows_is_scanned_for_in_any_language() {
    for (n, (summary, last_msg_type)) in [
        ("\"Bob\" recalled a message", 1),
        ("\"Bob\" 收回了一則訊息", 1),
        ("\"Bob\" 撤回了一条成员消息", 1),
        ("…", 10_000),
        ("…", (1 << 32) | 10_002),
    ]
    .into_iter()
    .enumerate()
    {
        let at = now();
        let old = text(1, BOB, at - 100, "old");
        let last = text(2, BOB, at - 50, "last");
        let mut world = world(&format!("scan-{n}"), BOB, &old);
        let both = vec![old.clone(), last.clone()];
        write(&world.fixture, &[(BOB, 1, both)]);
        assert_eq!(world.round(), ["last"]);
        // 写在读新消息读不到的那一行上
        let notice = text(1, BOB, at - 100, &stored("\"Bob\" recalled a message")).of_type(10_000);
        world.fixture.message_shard(0, &[(BOB, vec![notice, last])]);
        list(&world.fixture, summary, last_msg_type, at - 50);
        assert_eq!(world.round(), [RECALLED], "{summary} {last_msg_type}");
        assert!(world.round().is_empty(), "{summary} {last_msg_type}");
    }
}

/// 会话列表：Bob 的会话，未读数为 2。
fn list(f: &Fixture, summary: &str, last_msg_type: i64, last_timestamp: i64) {
    f.session_db(&[SessionSpec {
        username: BOB,
        summary,
        last_timestamp,
        unread: 2,
        last_msg_type,
        ..Default::default()
    }]);
}

/// 扫描撤回提示时，提到撤回的文字不占读取的条数。
#[test]
fn texts_about_recalls_do_not_hide_one_from_the_scan() {
    let at = now();
    let old = text(1, BOB, at - 200, "old");
    let mut world = world("scan-texts", BOB, &old);
    let texts = (2..60).map(|id| text(id, BOB, at - 100, "谁撤回了一条消息？"));
    let mut all: Vec<MsgSpec> = std::iter::once(old).chain(texts).collect();
    all.push(text(70, BOB, at - 10, "last"));
    write(&world.fixture, &[(BOB, 2, all.clone())]);
    assert_eq!(world.round().len(), 59);
    all.push(recall(80, at - 50, 9_999));
    let last = all.len() - 2;
    all.swap(last, last + 1);
    write(&world.fixture, &[(BOB, 1, all)]);
    let want = "对方撤回了一条消息，rawid：9999，内容为“未知内容”";
    assert_eq!(world.round(), [want]);
    assert!(world.age(Duration::from_secs(60)));
    assert!(world.round().is_empty());
}
