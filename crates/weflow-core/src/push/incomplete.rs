//! 会话列表读不全时的推送（#1615）：读不出联系人，列表里没有企业微信和公众号的会话；读不出公众号的消息，
//! 列表里没有它的时间和未读数。这期间没有推送的，读出来之后补上，不多推也不漏推。

use std::time::Duration;

use weflow_native::fixture::MsgSpec;

use super::world::{know, recall, text, write, World, BOB, CONTACTS};
use super::world::{CORP, CORP_MESSAGES, NEWS, NEWS_MESSAGES};
use crate::output::captured;

/// 会话、未读数和消息。
type Chat = (&'static str, i64, Vec<MsgSpec>);

/// 弄坏公众号的消息库的哪些页：除第一页以外的每一页；放着发送者的第二页，公众号的时间照样读得出来，未读数读不出来。
const DAMAGES: [fn(usize) -> bool; 2] = [|page| page > 1, |page| page == 2];

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Bob 的会话，只有一条旧消息。
fn bob() -> Chat {
    (BOB, 0, vec![text(1, BOB, 1_700_000_000, "old")])
}

/// 几轮都不推送。
#[track_caller]
fn assert_quiet(world: &mut World, rounds: usize, case: &str) {
    for _ in 0..rounds {
        let pushed = world.round();
        assert!(pushed.is_empty(), "{case}: {pushed:?}");
    }
}

/// 公众号的未读数读不出来，不是变成了 0：读出来之后还是那么多，就没有新消息，不论引擎之前查看过它没有。
/// 这期间到的消息补推一次，与之前的同一秒的也一样。
#[test]
fn an_unread_count_that_could_not_be_read_did_not_change() {
    let at = now() - 60;
    let articles = |texts: &[&str]| -> Chat {
        let ids = texts.iter().zip(1..);
        (NEWS, 0, ids.map(|(t, id)| text(id, NEWS, at, t)).collect())
    };
    let old = ["一", "二", "三"];
    let more = ["一", "二", "三", "四"];
    for (n, damaged) in DAMAGES.into_iter().enumerate() {
        for primed in [false, true] {
            for (later, want) in [(old.as_slice(), vec![]), (more.as_slice(), vec!["四"])] {
                let case = format!("damage {n}, primed {primed}, {} later", later.len());
                let tag = format!("unread-{n}-{primed}-{}", later.len());
                let mut world = World::new(&tag, &[bob(), articles(&old)], |_| {});
                if primed {
                    assert_quiet(&mut world, 1, &case);
                }
                world.fixture.damage(NEWS_MESSAGES, damaged);
                assert_quiet(&mut world, 2, &case);
                write(&world.fixture, &[bob(), articles(later)]);
                let whole = world.fixture.damage(NEWS_MESSAGES, damaged);
                assert_quiet(&mut world, 1, &case);
                world.restore(NEWS_MESSAGES, &whole);
                assert_eq!(world.round(), want, "{case}");
                assert_quiet(&mut world, 2, &case);
            }
        }
    }
}

/// 没有补上的消息和撤回，在会话因为读不出联系人而没有列出时留着；会话真的从列表中消失时不再补上。
#[test]
fn what_a_left_out_chat_still_owes_is_kept() {
    let history: Vec<MsgSpec> = (1..=3)
        .map(|id| text(id, CORP, now() - 9_000 + id, "history"))
        .collect();
    let news = [
        text(4, CORP, now() - 5, "one"),
        text(5, CORP, now() - 4, "two"),
    ];
    for gone in [false, true] {
        let case = format!("gone {gone}");
        // 推送开始后才出现的会话
        let mut world = World::new(&format!("owed-{gone}"), &[bob()], |_| {});
        let chats = |unread: i64| [bob(), (CORP, unread, [&history[..], &news[..]].concat())];
        know(&world.fixture, &[CORP]);
        write(&world.fixture, &chats(2));
        world.damage(CORP_MESSAGES);
        assert_quiet(&mut world, 1, &case);
        if gone {
            know(&world.fixture, &[]);
        } else {
            world.damage(CONTACTS);
        }
        // 这期间在别处已读
        write(&world.fixture, &chats(0));
        let messages = world.damage(CORP_MESSAGES);
        assert_quiet(&mut world, 2, &case);
        world.restore(CORP_MESSAGES, &messages);
        assert_quiet(&mut world, 1, &case);
        know(&world.fixture, &[CORP]);
        let want: &[&str] = if gone { &[] } else { &["one", "two"] };
        assert_eq!(world.round(), want, "{case}");
        assert_quiet(&mut world, 2, &case);
    }
}

/// 一次撤回发生在会话没有列出的期间，或者在那之前没有扫描到：会话列出之后，未读数减少时扫描的范围从最后一次看到它算起，
/// 不论隔了多久。
#[test]
fn a_recall_in_a_left_out_chat_is_found() {
    for scanned_before in [false, true] {
        let case = format!("scanned before {scanned_before}");
        let at = now() - 10;
        let last = text(99, CORP, at, "last");
        let chats = |unread: i64, earlier: &[MsgSpec]| {
            let messages = [earlier, std::slice::from_ref(&last)].concat();
            [bob(), (CORP, unread, messages)]
        };
        let tag = format!("left-out-recall-{scanned_before}");
        let mut world = World::new(&tag, &chats(2, &[]), |_| {});
        assert_quiet(&mut world, 1, &case);
        let contacts = if scanned_before {
            write(&world.fixture, &chats(1, &[recall(70, at - 20, 9_999)]));
            let messages = world.damage(CORP_MESSAGES);
            assert_quiet(&mut world, 1, &case);
            let contacts = world.damage(CONTACTS);
            assert_quiet(&mut world, 1, &case);
            world.restore(CORP_MESSAGES, &messages);
            contacts
        } else {
            let contacts = world.damage(CONTACTS);
            write(&world.fixture, &chats(1, &[recall(70, at - 20, 9_999)]));
            contacts
        };
        for _ in 0..2 {
            assert_quiet(&mut world, 1, &case);
            if !world.age(Duration::from_secs(1_000)) {
                return;
            }
        }
        world.restore(CONTACTS, &contacts);
        let want = ["对方撤回了一条消息，rawid：9999，内容为“未知内容”"];
        assert_eq!(world.round(), want, "{case}");
        assert_quiet(&mut world, 2, &case);
    }
}

/// 开始推送时读不出联系人：之后才列出的会话以开始的时间为基线，推送开始以来的消息，不论现在还有没有未读；
/// 不推送那之前的，哪怕还没读。
#[test]
fn chats_left_out_at_the_start_push_what_came_after_it() {
    let start = now();
    let old = |id: &'static str| text(1, id, start - 60, "old");
    for unread in [0, 3] {
        let case = format!("unread {unread}");
        let mut world = World::new(
            &format!("left-out-{unread}"),
            &[
                bob(),
                (CORP, 1, vec![old(CORP)]),
                (NEWS, 0, vec![old(NEWS)]),
            ],
            |_| {},
        );
        let contacts = world.damage(CONTACTS);
        world.restart();
        assert_quiet(&mut world, 1, &case);
        let later = now() + 60;
        let corp = [
            old(CORP),
            text(2, CORP, later, "corp 1"),
            text(3, CORP, later + 1, "corp 2"),
        ];
        let news = [
            old(NEWS),
            text(2, NEWS, later, "news 1"),
            text(3, NEWS, later + 1, "news 2"),
        ];
        write(
            &world.fixture,
            &[
                bob(),
                (CORP, unread, corp.to_vec()),
                (NEWS, 0, news.to_vec()),
            ],
        );
        world.now = later + 2;
        assert_quiet(&mut world, 2, &case);
        world.restore(CONTACTS, &contacts);
        let mut pushed = world.round();
        pushed.sort();
        assert_eq!(pushed, ["corp 1", "corp 2", "news 1", "news 2"], "{case}");
        assert_quiet(&mut world, 2, &case);
    }
}

/// 开始推送时读不出公众号的时间和未读数：以开始的时间为基线，那之前的消息不推送。
#[test]
fn an_account_unreadable_at_the_start_pushes_what_came_after_it() {
    let start = now();
    let mut articles: Vec<MsgSpec> = (1..=3)
        .map(|id| text(id, NEWS, start - 60, "old"))
        .collect();
    let mut world = World::new("start", &[bob(), (NEWS, 0, articles.clone())], |_| {});
    world.damage(NEWS_MESSAGES);
    world.restart();
    assert_quiet(&mut world, 1, "unreadable");
    let later = now() + 60;
    articles.push(text(4, NEWS, later, "news"));
    write(&world.fixture, &[bob(), (NEWS, 0, articles)]);
    world.now = later + 1;
    assert_eq!(world.round(), ["news"]);
    assert_quiet(&mut world, 2, "readable");
}

/// 推送开始后才列出的公众号，一开始就读不出它的时间和未读数：读出来之后不推送它以前的消息，只推送列出以来的。
#[test]
fn a_new_account_that_could_not_be_read_does_not_push_its_past() {
    for (n, damaged) in DAMAGES.into_iter().enumerate() {
        let case = format!("damage {n}");
        let start = now();
        let past = (1..=5).map(|id| text(id, NEWS, start - 60 + id, "past"));
        let past: Vec<MsgSpec> = past.collect();
        let mut world = World::new(&format!("new-account-{n}"), &[bob()], |_| {});
        assert_quiet(&mut world, 1, &case);
        know(&world.fixture, &[NEWS]);
        write(&world.fixture, &[bob(), (NEWS, 0, past.clone())]);
        world.fixture.damage(NEWS_MESSAGES, damaged);
        assert_quiet(&mut world, 2, &case);
        let later = start + 60;
        let all = [past, vec![text(6, NEWS, later, "news")]].concat();
        write(&world.fixture, &[bob(), (NEWS, 0, all)]);
        world.now = later + 1;
        assert_eq!(world.round(), ["news"], "{case}");
        assert_quiet(&mut world, 2, &case);
    }
}

/// 读不出联系人的期间才有的会话，读出来之后推送那期间的消息，在别处已读也一样；不把更早的当作新消息。
#[test]
fn a_chat_that_appeared_while_left_out_pushes_what_came_meanwhile() {
    let mut world = World::new("appeared", &[bob()], |_| {});
    assert_quiet(&mut world, 1, "before");
    let past = text(1, CORP, world.now - 9_000, "past");
    know(&world.fixture, &[CORP]);
    let chat = |messages: &[MsgSpec]| [bob(), (CORP, 0, messages.to_vec())];
    write(&world.fixture, &chat(std::slice::from_ref(&past)));
    let contacts = world.damage(CONTACTS);
    world.now += 30;
    assert_quiet(&mut world, 2, "left out");
    let news = text(2, CORP, world.now + 30, "news");
    write(&world.fixture, &chat(&[past, news]));
    world.now += 60;
    assert_quiet(&mut world, 2, "left out");
    world.restore(CONTACTS, &contacts);
    assert_eq!(world.round(), ["news"]);
    assert_quiet(&mut world, 2, "listed");
}

/// 读不出联系人的几轮只警告一次，由会话列表给出；Bob 的消息照常推送。
#[test]
fn contacts_that_cannot_be_read_are_warned_of_once() {
    let corp = || (CORP, 0, vec![text(1, CORP, 1_700_000_000, "old")]);
    let mut world = World::new("warn-contacts", &[bob(), corp()], |_| {});
    captured::take();
    world.damage(CONTACTS);
    assert_quiet(&mut world, 3, "unreadable");
    let (id, _, mut messages) = bob();
    messages.push(text(2, BOB, now() - 5, "hi"));
    write(&world.fixture, &[(id, 1, messages), corp()]);
    assert_eq!(world.round(), ["hi"]);
    let warnings = captured::take();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("Reading the contacts failed; "),
        "{warnings:?}"
    );
}
