//! 消息推送遇到读不出来的数据库（#1612）：读不出来的会话留到读出来之后补推，每条只推送一次，别的会话照常推送。
mod common;

use serde_json::Value;
use weflow_core::push::PushEngine;
use weflow_core::services::ServiceHub;
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec, TestDir};

/// 消息在 `message_0.db` 的会话，测试弄坏的是它的消息库。
const BOB: &str = "wxid_bob";
/// 消息在 `message_1.db` 的会话。
const CAROL: &str = "wxid_carol";
/// 测试弄坏的消息库。
const BOB_DB: &str = "message/message_0.db";
/// 推送引擎启动时各会话最后一条消息的时间。
const START: i64 = 1_700_000_000;

/// 会话列表中的一项：会话、未读数和消息。
type Chat = (&'static str, i64, Vec<MsgSpec>);

/// 写入会话列表和各会话的消息：[`BOB`] 的在 `message_0.db`，[`CAROL`] 的在 `message_1.db`。
fn write(f: &Fixture, chats: &[Chat]) {
    let summary = |chat: &Chat| chat.2.last().map_or(String::new(), |m| m.content.clone());
    let summaries: Vec<String> = chats.iter().map(summary).collect();
    let sessions: Vec<SessionSpec<'_>> = chats
        .iter()
        .zip(&summaries)
        .map(|((id, unread, messages), summary)| SessionSpec {
            username: id,
            summary,
            last_timestamp: messages.iter().map(|m| m.create_time).max().unwrap_or(0),
            unread: *unread,
            last_msg_type: messages.last().map_or(1, |m| m.local_type),
            ..Default::default()
        })
        .collect();
    f.session_db(&sessions);
    for (n, id) in [(0, BOB), (1, CAROL)] {
        let messages = chats.iter().find(|chat| chat.0 == id);
        f.message_shard(n, &[(id, messages.map_or(Vec::new(), |m| m.2.clone()))]);
    }
}

/// 写有 `chats` 的账号，以及以它为基线的引擎。
fn account(tag: &str, chats: &[Chat]) -> (TestDir, PushEngine, Fixture) {
    let (root, hub, fixture): (TestDir, ServiceHub, Fixture) = common::custom_hub(tag, |f| {
        f.contact_db(
            &[
                ContactSpec::new("wxid_me", 1, "Me"),
                ContactSpec::new(BOB, 1, "Bob"),
                ContactSpec::new(CAROL, 1, "Carol"),
            ],
            &[],
        );
        write(f, chats);
    });
    let mut engine = PushEngine::new(hub);
    assert!(engine.bootstrap());
    (root, engine, fixture)
}

/// 弄坏 `rel` 处的数据库（同 [`common::damage`]），返回它原来的内容。
fn damage(f: &Fixture, rel: &str) -> Vec<u8> {
    f.damage(rel, |page| page > 1)
}

/// 把 `rel` 处的数据库恢复成 `whole`。
fn restore(f: &Fixture, rel: &str, whole: &[u8]) {
    f.overwrite(rel, whole);
}

/// 一轮推送的事件：事件名和内容。
fn round(engine: &mut PushEngine) -> Vec<String> {
    events(engine, true)
}

/// 同 [`round`]；`scan` 为假时不读摘要没变的会话。
fn events(engine: &mut PushEngine, scan: bool) -> Vec<String> {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    engine
        .flush(scan)
        .iter()
        .map(|p| format!("{} {}", text(&p["event"]), text(&p["content"])))
        .collect()
}

/// Bob 的第 `id` 条消息。
fn bob(id: i64, at: i64, text: &str) -> MsgSpec {
    MsgSpec::text(id, BOB, at, text)
}

/// Carol 的会话：`n` 条消息，都已读。
fn carol(n: i64) -> Chat {
    let text = |i| MsgSpec::text(i, CAROL, START + i, &format!("carol {i}"));
    (CAROL, 0, (1..=n).map(text).collect())
}

/// Bob 撤回了服务器 ID 为 `server_id` 的消息的提示。
fn recall(id: i64, at: i64, server_id: i64) -> MsgSpec {
    let xml = format!(
        "<sysmsg type=\"revokemsg\"><revokemsg><newmsgid>{server_id}</newmsgid>\
         <replacemsg><![CDATA[\"Bob\" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"
    );
    bob(id, at, &xml).of_type(10002)
}

/// 会话的消息库读不出来的几轮不推送它的消息，别的会话照常推送；读出来之后推送这期间的消息，每条一次，
/// 已经推送过的不再推送。未读数增加、没有增加（会话开在电脑上）、在别处已读，以及与基线同一秒的消息都一样。
#[test]
fn messages_of_a_chat_that_could_not_be_read_are_pushed_once_it_can() {
    let old = || bob(1, START, "old");
    // 各项依次是读不出来时的未读数、恢复前一刻的未读数、这期间的消息的时间
    for (case, (while_damaged, at_last, times)) in [
        (2, 2, vec![START + 10, START + 20]),
        (0, 0, vec![START + 10, START + 20]),
        (2, 0, vec![START + 10, START + 20]),
        (1, 1, vec![START]),
        (1, 0, vec![START]),
    ]
    .into_iter()
    .enumerate()
    {
        let (_root, mut engine, f) = account(
            &format!("push-unread-{case}"),
            &[(BOB, 0, vec![old()]), carol(1)],
        );
        let news: Vec<MsgSpec> = times
            .iter()
            .zip(2..)
            .map(|(at, id)| bob(id, *at, &format!("news {id}")))
            .collect();
        let want: Vec<String> = (2..)
            .zip(&news)
            .map(|(id, _)| format!("message.new news {id}"))
            .collect();
        let with =
            |unread: i64, more: &[MsgSpec]| -> Chat { (BOB, unread, [&[old()], more].concat()) };

        write(&f, &[with(while_damaged, &news), carol(2)]);
        damage(&f, BOB_DB);
        assert_eq!(round(&mut engine), ["message.new carol 2"], "case {case}");
        assert!(round(&mut engine).is_empty(), "case {case}");

        write(&f, &[with(at_last, &news), carol(3)]);
        let whole = damage(&f, BOB_DB);
        assert_eq!(round(&mut engine), ["message.new carol 3"], "case {case}");

        restore(&f, BOB_DB, &whole);
        assert_eq!(round(&mut engine), want, "case {case}");
        assert!(round(&mut engine).is_empty(), "case {case}: pushed once");

        // 之后再读不出来一次：已经推送过的不再推送，只补推新的
        let mut more = news.clone();
        more.push(bob(9, START + 30, "latest"));
        write(&f, &[with(at_last, &more), carol(3)]);
        let whole = damage(&f, BOB_DB);
        assert!(round(&mut engine).is_empty(), "case {case}");
        restore(&f, BOB_DB, &whole);
        assert_eq!(round(&mut engine), ["message.new latest"], "case {case}");
        assert!(round(&mut engine).is_empty(), "case {case}: pushed once");
    }
}

/// 推送开始后才出现的会话第一次就读不出来：读出来之后只推送出现以来的未读消息，不把它的历史当作新消息；
/// 这期间在别处已读也一样。
#[test]
fn a_new_chat_that_could_not_be_read_pushes_only_what_was_unread() {
    let history: Vec<MsgSpec> = (1..=5).map(|i| bob(i, START + i, "history")).collect();
    let chat = |unread: i64, news: &[MsgSpec]| -> Chat {
        (BOB, unread, [history.as_slice(), news].concat())
    };
    let news = [bob(6, START + 60, "one"), bob(7, START + 70, "two")];
    let three = [news.as_slice(), &[bob(8, START + 80, "three")]].concat();
    // 各项依次是之后的未读数和消息、推送的文字
    for (case, (later, messages, want)) in [
        (2, news.to_vec(), vec!["one", "two"]),
        (0, news.to_vec(), vec!["one", "two"]),
        (3, three.clone(), vec!["one", "two", "three"]),
        (1, three, vec!["two", "three"]),
    ]
    .into_iter()
    .enumerate()
    {
        let want: Vec<String> = want.iter().map(|t| format!("message.new {t}")).collect();
        for scan in [true, false] {
            let case = format!("{case}-{scan}");
            let (_root, mut engine, f) = account(&format!("push-new-{case}"), &[carol(1)]);
            write(&f, &[chat(2, &news), carol(1)]);
            damage(&f, BOB_DB);
            assert!(events(&mut engine, scan).is_empty(), "case {case}");
            assert!(events(&mut engine, scan).is_empty(), "case {case}");
            write(&f, &[chat(later, &messages), carol(1)]);
            let whole = damage(&f, BOB_DB);
            assert!(events(&mut engine, scan).is_empty(), "case {case}");
            restore(&f, BOB_DB, &whole);
            assert_eq!(events(&mut engine, scan), want, "case {case}");
            assert!(round(&mut engine).is_empty(), "case {case}: pushed once");
        }
    }
}

/// 读不出来期间的消息比一次读取的多时，读出来之后分几轮推送完，不停在第一批。
#[test]
fn a_backlog_longer_than_one_read_is_pushed_in_turns() {
    let old = || bob(1, START, "old");
    let (_root, mut engine, f) = account("push-backlog", &[(BOB, 0, vec![old()]), carol(1)]);
    let mut messages = vec![old()];
    messages.extend((2..=1_501).map(|id| bob(id, START + id, &format!("news {id}"))));
    write(&f, &[(BOB, 1_500, messages), carol(1)]);
    let whole = damage(&f, BOB_DB);
    assert!(round(&mut engine).is_empty());
    restore(&f, BOB_DB, &whole);
    let mut pushed = round(&mut engine);
    assert!(pushed.len() >= 999, "{}", pushed.len());
    pushed.extend(round(&mut engine));
    let want: Vec<String> = (2..=1_501)
        .map(|id| format!("message.new news {id}"))
        .collect();
    assert_eq!(pushed, want);
    assert!(round(&mut engine).is_empty(), "pushed once");
}

/// 未读数减少说明有消息被撤回，这时要扫描最近的撤回提示，却读不出来：读出来之后补推这次撤回，
/// 哪怕未读数已经变了回去。
#[test]
fn a_recall_that_could_not_be_read_is_pushed_once_it_can() {
    let now = chrono::Utc::now().timestamp();
    // 基线在撤回提示之后：读新消息读不到它
    let notice = recall(1, now - 100, 9_999);
    let before = bob(2, now - 50, "before");
    for (case, at_last) in [1, 2].into_iter().enumerate() {
        let (_root, mut engine, f) = account(
            &format!("push-recall-{case}"),
            &[(BOB, 2, vec![before.clone()]), carol(1)],
        );
        let with = |unread: i64, more: &[MsgSpec]| -> Chat {
            let both = [notice.clone(), before.clone()];
            (BOB, unread, [both.as_slice(), more].concat())
        };
        write(&f, &[with(1, &[]), carol(1)]);
        damage(&f, BOB_DB);
        assert!(round(&mut engine).is_empty(), "case {case}");
        let after = [bob(3, now - 10, "after")];
        let more = if at_last == 2 { after.as_slice() } else { &[] };
        write(&f, &[with(at_last, more), carol(1)]);
        let whole = damage(&f, BOB_DB);
        assert!(round(&mut engine).is_empty(), "case {case}");
        restore(&f, BOB_DB, &whole);
        let mut want = vec!["message.new after".to_string()];
        want.truncate(more.len());
        want.push("message.revoke 对方撤回了一条消息，rawid：9999，内容为“未知内容”".into());
        assert_eq!(round(&mut engine), want, "case {case}");
        assert!(round(&mut engine).is_empty(), "case {case}: pushed once");
    }
}

/// 会话列表读不出来的几轮什么也不推送，读出来之后补推。
#[test]
fn messages_are_pushed_once_the_chat_list_can_be_read_again() {
    let (_root, mut engine, f) = account(
        "push-list",
        &[(BOB, 0, vec![bob(1, START, "old")]), carol(1)],
    );
    let news = vec![bob(1, START, "old"), bob(2, START + 10, "news")];
    write(&f, &[(BOB, 1, news), carol(1)]);
    let whole = damage(&f, "session/session.db");
    assert!(round(&mut engine).is_empty());
    assert!(round(&mut engine).is_empty());
    restore(&f, "session/session.db", &whole);
    assert_eq!(round(&mut engine), ["message.new news"]);
    assert!(round(&mut engine).is_empty(), "pushed once");
}
