//! 推送开始时已有的消息和撤回不推送，之后到的推送一次，不论它的时间多早（#1620）；之后才出现的会话的历史也不推送。
//! 任意情形的在 `model.rs`。

use std::time::Duration;

use weflow_native::fixture::MsgSpec;

use super::world::{know, recall, text, write, World, BOB, CAROL, CORP, MESSAGES};

/// 两轮之间的一段较长的时间。
const LONG: Duration = Duration::from_secs(11 * 60);
/// [`recall`] 撤回不在会话中的消息时的推送。
const RECALLED: &str = "对方撤回了一条消息，rawid：9999，内容为“未知内容”";
/// 写在被撤回的那一行上的撤回提示的推送。
const RECALLED_OVER: &str = "对方撤回了一条消息";

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 写在 `m` 那一行上的撤回提示：本地 ID 和时间不变。
fn recalled_over(m: &MsgSpec) -> MsgSpec {
    let notice = text(
        m.local_id,
        m.sender,
        m.create_time,
        "\"Bob\" 撤回了一条消息",
    );
    notice.of_type(10000)
}

/// 几轮都不推送，最后一轮隔了很久。
#[track_caller]
fn assert_quiet(world: &mut World, case: &str) {
    for pause in [Duration::ZERO, Duration::from_secs(1), LONG] {
        assert!(world.age(pause));
        let pushed = world.round();
        assert!(pushed.is_empty(), "{case}: {pushed:?}");
    }
}

/// 推送开始时会话最后几秒里就有的撤回提示不推送：单独的一行、写在原消息那一行上、后面还有一条消息，不论是多久以前的；
/// 之后到的消息照常推送。
#[test]
fn recalls_that_were_there_at_the_start_are_not_pushed() {
    for (n, ago) in [5, 100, 1_000_000].into_iter().enumerate() {
        let at = now() - ago;
        let said = text(2, BOB, at, "said");
        for (m, last) in [
            vec![recall(2, at, 9_999)],
            vec![recalled_over(&said)],
            vec![recall(2, at, 9_999), text(3, BOB, at + 1, "after")],
            vec![said, recall(3, at, 1_002), recall(4, at, 9_999)],
        ]
        .into_iter()
        .enumerate()
        {
            let case = format!("{n}-{m}");
            let mut all = vec![text(1, BOB, at - 30, "old")];
            all.extend(last);
            let mut world = World::new(&format!("there-{case}"), &[(BOB, 0, all.clone())], |_| {});
            assert_quiet(&mut world, &case);
            all.push(text(9, BOB, at + 2, "news"));
            write(&world.fixture, &[(BOB, 1, all)]);
            assert_eq!(world.round(), ["news"], "{case}");
            assert_quiet(&mut world, &case);
        }
    }
}

/// 推送开始时就有的撤回提示，之后未读数减少（在别处已读、又有消息被撤回）时扫描到的也不推送，只推送之后的那次撤回。
#[test]
fn a_scan_does_not_push_the_recalls_that_were_there() {
    let at = now() - 10;
    let last = text(9, BOB, at, "last");
    let said = text(3, BOB, at - 80, "said");
    let all = [recall(2, at - 100, 9_999), said.clone(), last];
    for recalled in [false, true] {
        for round_before in [false, true] {
            let case = format!("{recalled}-{round_before}");
            let mut world = World::new(
                &format!("scan-there-{case}"),
                &[(BOB, 3, all.to_vec())],
                |_| {},
            );
            if round_before {
                assert!(world.round().is_empty(), "{case}");
            }
            let mut later = all.to_vec();
            if recalled {
                later[1] = recalled_over(&said);
            }
            write(&world.fixture, &[(BOB, 1, later)]);
            let want: &[&str] = if recalled { &[RECALLED_OVER] } else { &[] };
            assert_eq!(world.round(), want, "{case}");
            assert_quiet(&mut world, &case);
        }
    }
}

/// 推送开始之后才到的，不论引擎查看过会话没有、未读数增加没有，都推送一次：与最后一条同一秒、早一两秒的消息和撤回提示，
/// 以及写在旧行上的撤回。
#[test]
fn what_comes_after_the_start_is_pushed_whatever_its_time() {
    let at = now() - 60;
    let old = [
        text(1, BOB, at - 1, "one"),
        recall(2, at, 8_888),
        text(3, BOB, at, "two"),
    ];
    for (n, (later, want)) in [
        (vec![text(9, BOB, at, "news")], vec!["news"]),
        (vec![text(9, BOB, at - 2, "news")], vec!["news"]),
        (vec![recall(9, at, 9_999)], vec![RECALLED]),
        (vec![recall(9, at - 2, 9_999)], vec![RECALLED]),
        (vec![recalled_over(&old[0])], vec![RECALLED_OVER]),
        (vec![recalled_over(&old[2])], vec![RECALLED_OVER]),
        (
            vec![recalled_over(&old[2]), text(9, BOB, at, "news")],
            vec![RECALLED_OVER, "news"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for unread in [0, 1] {
            for round_before in [false, true] {
                let case = format!("{n}-{unread}-{round_before}");
                let mut world =
                    World::new(&format!("after-{case}"), &[(BOB, 0, old.to_vec())], |_| {});
                if round_before {
                    assert!(world.round().is_empty(), "{case}");
                }
                let kept = old
                    .iter()
                    .filter(|m| !later.iter().any(|l| l.local_id == m.local_id));
                let mut all: Vec<MsgSpec> = kept.chain(&later).cloned().collect();
                all.sort_by_key(|m| m.local_id);
                write(&world.fixture, &[(BOB, unread, all)]);
                let mut pushed = world.round();
                pushed.sort();
                let mut want = want.clone();
                want.sort_unstable();
                assert_eq!(pushed, want, "{case}");
                assert_quiet(&mut world, &case);
            }
        }
    }
}

/// 推送开始时已有的消息的时间在 2038 年之后（超出 32 位）时，每一轮都读到它们，也不推送。
#[test]
fn messages_dated_past_32_bits_before_the_start_are_not_pushed() {
    let mut all = vec![
        text(1, BOB, 3_000_000_000, "one"),
        recall(2, 3_500_000_000, 9_999),
        text(3, BOB, 4_000_000_000, "two"),
    ];
    let mut world = World::new("far-before", &[(BOB, 0, all.clone())], |_| {});
    assert_quiet(&mut world, "far");
    all.push(text(4, BOB, 3_600_000_000, "news"));
    write(&world.fixture, &[(BOB, 1, all)]);
    assert_eq!(world.round(), ["news"]);
    assert_quiet(&mut world, "far");
}

/// 推送开始时撤回提示已经有了、被撤回的消息还没到：它之后到了也不推送。
#[test]
fn a_message_recalled_before_the_start_is_not_pushed_when_it_comes() {
    let at = now() - 60;
    let old = vec![text(1, BOB, at - 30, "old"), recall(2, at, 1_005)];
    let mut world = World::new("recalled-before", &[(BOB, 0, old.clone())], |_| {});
    let late = [text(5, BOB, at, "recalled"), text(6, BOB, at + 1, "news")];
    write(&world.fixture, &[(BOB, 2, [&old[..], &late].concat())]);
    assert_eq!(world.round(), ["news"]);
    assert_quiet(&mut world, "recalled before");
}

/// 推送开始后才出现的会话：历史末尾的撤回提示不推送，之后扫描到的也不推送；未读的推送一次。
#[test]
fn the_recalls_in_the_past_of_a_new_chat_are_not_pushed() {
    let at = now() - 60;
    let carol = (CAROL, 0, vec![text(99, CAROL, at - 3_000, "carol")]);
    let past = |last: &[MsgSpec]| {
        let first = [text(1, BOB, at - 40, "old"), recall(2, at - 30, 8_888)];
        [&first, last].concat()
    };
    for (n, (last, unread, want)) in [
        (vec![recall(3, at, 9_999)], 0, vec![]),
        (vec![recall(3, at, 9_999)], 1, vec![RECALLED]),
        (
            vec![recall(3, at, 9_999), text(4, BOB, at + 1, "news")],
            1,
            vec!["news"],
        ),
        (
            vec![recall(3, at, 9_999), text(4, BOB, at + 1, "news")],
            2,
            vec![RECALLED, "news"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for read_elsewhere in [false, true] {
            let case = format!("{n}-{read_elsewhere}");
            let mut world = World::new(
                &format!("new-past-{case}"),
                std::slice::from_ref(&carol),
                |_| {},
            );
            assert!(world.round().is_empty(), "{case}");
            write(&world.fixture, &[carol.clone(), (BOB, unread, past(&last))]);
            assert_eq!(world.round(), want, "{case}");
            if read_elsewhere {
                write(&world.fixture, &[carol.clone(), (BOB, 0, past(&last))]);
            }
            assert_quiet(&mut world, &case);
            let more = [past(&last), vec![recall(9, at, 9_999)]].concat();
            write(&world.fixture, &[carol.clone(), (BOB, 0, more)]);
            assert_eq!(world.round(), [RECALLED], "{case}");
        }
    }
}

/// 推送开始时读不出来的会话，读出来之后，开始之前的撤回不推送，之后的消息和撤回推送；
/// 列表里没有列出的会话（读不出联系人）也一样。
#[test]
fn a_chat_unreadable_at_the_start_does_not_push_its_old_recalls() {
    let at = now() - 60;
    for later in [false, true] {
        let case = format!("later {later}");
        let bob = vec![text(1, BOB, at - 1, "old"), recall(2, at, 9_999)];
        let corp = vec![text(3, CORP, at - 1, "old"), recall(4, at, 8_888)];
        let chats =
            |bob: &[MsgSpec], corp: &[MsgSpec]| [(BOB, 0, bob.to_vec()), (CORP, 0, corp.to_vec())];
        let mut world = World::new(
            &format!("unreadable-start-{later}"),
            &chats(&bob, &corp),
            |_| {},
        );
        let messages = world.damage(MESSAGES);
        let contacts = world.damage(super::world::CONTACTS);
        world.restart();
        assert_quiet(&mut world, &case);
        let (mut want, mut more) = (Vec::new(), [bob, corp]);
        if later {
            let after = world.now + 5;
            more[0].push(text(5, BOB, after, "bob"));
            more[1].push(recall(6, after, 7_777));
            write(&world.fixture, &chats(&more[0], &more[1]));
            know(&world.fixture, &[CORP]);
            world.now = after + 5;
            want = vec![
                "bob".to_string(),
                "对方撤回了一条消息，rawid：7777，内容为“未知内容”".into(),
            ];
        } else {
            world.restore(MESSAGES, &messages);
            world.restore(super::world::CONTACTS, &contacts);
        }
        assert_eq!(world.round(), want, "{case}");
        assert_quiet(&mut world, &case);
    }
}
