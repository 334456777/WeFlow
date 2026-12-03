//! 每条消息和每次撤回只推送一次，不论两轮之间隔了多久（#1616）。任意情形的在 `model.rs`。

use std::time::Duration;

use weflow_native::fixture::MsgSpec;

use super::world::{recall, text, write, World, BOB};

/// 会话安静或系统休眠的一段时间。
const LONG: Duration = Duration::from_secs(11 * 60);
/// [`recall`] 撤回不在会话中的消息时的推送。
const RECALLED: &str = "对方撤回了一条消息，rawid：9999，内容为“未知内容”";
/// 写在被撤回的那一行上的撤回提示的推送。
const RECALLED_OVER: &str = "对方撤回了一条消息";

/// Bob 的会话中只有 `old`、引擎查看过一次的账号。
fn world(tag: &str, old: &MsgSpec) -> World {
    let mut world = World::new(tag, &[(BOB, 0, vec![old.clone()])], |_| {});
    assert!(world.round().is_empty());
    world
}

/// 写在 `m` 那一行上的撤回提示：本地 ID 和时间不变。
fn recalled_over(m: &MsgSpec) -> MsgSpec {
    text(m.local_id, BOB, m.create_time, "\"Bob\" 撤回了一条消息").of_type(10000)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 会话的最后一条是撤回提示、之后一直没有新消息时，这次撤回只推送一次，不论过了多久、隔多久查一次。
#[test]
fn a_recall_that_stays_the_last_of_its_chat_is_pushed_once() {
    let now = now();
    for rounds in [1, 20] {
        let old = text(1, BOB, now - 60, "old");
        let mut world = world(&format!("recall-once-{rounds}"), &old);
        let all = vec![old, recall(2, now - 20, 9_999)];
        write(&world.fixture, &[(BOB, 0, all)]);
        assert_eq!(world.round(), [RECALLED]);
        for _ in 0..3 * rounds {
            assert!(world.age(LONG / rounds));
            assert!(world.round().is_empty());
        }
    }
}

/// 两轮之间隔了很久（系统休眠）时，会话最后的消息和撤回不再推送一遍；之后与它们同一秒、早一两秒的推送一次。
#[test]
fn nothing_is_pushed_again_after_a_long_pause() {
    let now = now();
    let old = text(1, BOB, now - 60, "old");
    let mut world = world("pause", &old);
    let mut all = vec![
        old,
        text(2, BOB, now - 21, "one"),
        recall(3, now - 20, 9_999),
        text(4, BOB, now - 20, "two"),
    ];
    write(&world.fixture, &[(BOB, 2, all.clone())]);
    assert_eq!(world.round(), ["one", RECALLED, "two"]);
    assert!(world.age(LONG));
    assert!(world.round().is_empty());
    for (id, at, content) in [(5, now - 20, "three"), (6, now - 22, "four")] {
        assert!(world.age(LONG));
        all.push(text(id, BOB, at, content));
        write(&world.fixture, &[(BOB, 2, all.clone())]);
        assert_eq!(world.round(), [content]);
        assert!(world.round().is_empty());
    }
}

/// 会话从列表中消失、很久以后又出现时，之前推送过的不再推送。
#[test]
fn a_chat_that_comes_back_to_the_list_is_not_pushed_again() {
    let now = now();
    let old = text(1, BOB, now - 60, "old");
    let mut world = world("gone", &old);
    let mut all = vec![old, text(2, BOB, now - 20, "one")];
    write(&world.fixture, &[(BOB, 1, all.clone())]);
    assert_eq!(world.round(), ["one"]);
    world.fixture.session_db(&[]);
    for _ in 0..3 {
        assert!(world.age(LONG));
        assert!(world.round().is_empty());
    }
    all.push(text(3, BOB, now - 18, "two"));
    write(&world.fixture, &[(BOB, 2, all)]);
    assert_eq!(world.round(), ["two"]);
}

/// 撤回提示写在被撤回的那一行上（本地 ID 和时间不变）时也推送一次，不论那条消息推送之后过了多久。
#[test]
fn a_recall_written_over_the_message_is_pushed_once() {
    let now = now();
    for (case, pause) in [Duration::ZERO, LONG].into_iter().enumerate() {
        let old = text(1, BOB, now - 60, "old");
        let mut world = world(&format!("recall-over-{case}"), &old);
        let one = text(2, BOB, now - 20, "one");
        write(&world.fixture, &[(BOB, 1, vec![old.clone(), one.clone()])]);
        assert_eq!(world.round(), ["one"], "case {case}");
        assert!(world.age(pause));
        write(&world.fixture, &[(BOB, 0, vec![old, recalled_over(&one)])]);
        assert_eq!(world.round(), [RECALLED_OVER], "case {case}");
        for _ in 0..3 {
            assert!(world.round().is_empty(), "case {case}");
            assert!(world.age(LONG));
        }
    }
}

/// 撤回提示写在早于读新消息的起点的那一行上时，从未读数的减少看出来，扫描从上一次读到会话列表的时间往前找：
/// 两轮之间隔了多久都找得到。
#[test]
fn a_recall_during_a_long_pause_is_found_by_the_scan() {
    let now = now();
    let old = text(1, BOB, now - 60, "old");
    let mut world = world("recall-pause", &old);
    let one = text(2, BOB, now - 50, "one");
    let two = text(3, BOB, now - 10, "two");
    let pushed = vec![old.clone(), one.clone(), two.clone()];
    write(&world.fixture, &[(BOB, 2, pushed)]);
    assert_eq!(world.round(), ["one", "two"]);
    assert!(world.age(LONG));
    let recalled = vec![old, recalled_over(&one), two];
    write(&world.fixture, &[(BOB, 1, recalled)]);
    assert_eq!(world.round(), [RECALLED_OVER]);
    assert!(world.age(LONG));
    assert!(world.round().is_empty());
}

/// 撤回推送了很久之后，引用那条消息的回复照常推送：它是之后发的，不是被撤回的消息。
#[test]
fn a_reply_quoting_a_recalled_message_long_after_is_pushed() {
    let now = now();
    let old = text(1, BOB, now - 4_000, "old");
    let mut world = world("quote", &old);
    let mut all = vec![old, recall(2, now - 3_900, 9_999)];
    write(&world.fixture, &[(BOB, 0, all.clone())]);
    assert_eq!(world.round(), [RECALLED]);
    assert!(world.age(LONG));
    assert!(world.round().is_empty());
    let quote = "<msg><appmsg><title>收到</title><type>57</type><refermsg><svrid>9999</svrid>\
                 <content>明天见</content></refermsg></appmsg></msg>";
    all.push(text(3, BOB, now - 30, quote).of_type(49));
    write(&world.fixture, &[(BOB, 1, all)]);
    assert_eq!(world.round(), ["收到"]);
}

/// 时间在 2038 年之后（超出 32 位）的消息也只推送一次，它们都不早于读新消息的起点。
#[test]
fn messages_dated_past_32_bits_are_pushed_once() {
    let old = text(1, BOB, now() - 60, "old");
    let mut world = world("far", &old);
    let far = [
        text(2, BOB, 3_000_000_000, "one"),
        text(3, BOB, 4_000_000_000, "two"),
    ];
    write(
        &world.fixture,
        &[(BOB, 2, [&[old], far.as_slice()].concat())],
    );
    assert_eq!(world.round(), ["one", "two"]);
    for _ in 0..2 {
        assert!(world.round().is_empty());
    }
}

/// 消息表重建之后本地 ID 从头编起：与之前的消息本地 ID 相同的新消息照常推送。
#[test]
fn a_new_message_under_the_id_of_an_earlier_one_is_pushed() {
    let now = now();
    let old = text(1, BOB, now - 60, "old");
    let mut world = world("id-again", &old);
    write(
        &world.fixture,
        &[(BOB, 1, vec![text(1, BOB, now - 20, "one")])],
    );
    assert_eq!(world.round(), ["one"]);
    assert!(world.round().is_empty());
}

/// 消息表重建之后，与之前推送过的撤回提示本地 ID 相同的撤回提示照常推送一次，不论是读新消息读到的，
/// 还是扫描到的（#1635）。
#[test]
fn a_new_recall_under_the_id_of_an_earlier_one_is_pushed() {
    const AGAIN: &str = "对方撤回了一条消息，rawid：8888，内容为“未知内容”";
    let now = now();
    for (case, at) in [now - 10, now - 60].into_iter().enumerate() {
        let old = text(1, BOB, now - 90, "old");
        let mut world = world(&format!("recall-id-again-{case}"), &old);
        let all = vec![old, recall(2, now - 20, 9_999)];
        write(&world.fixture, &[(BOB, 2, all)]);
        assert_eq!(world.round(), [RECALLED], "case {case}");
        // 早于读新消息的起点的，从未读数的减少看出来
        let rebuilt = vec![recall(2, at, 8_888), text(3, BOB, now - 5, "last")];
        write(&world.fixture, &[(BOB, 1, rebuilt)]);
        let mut pushed = world.round();
        pushed.sort();
        assert_eq!(pushed, ["last", AGAIN], "case {case}");
        for _ in 0..3 {
            assert!(world.round().is_empty(), "case {case}");
            assert!(world.age(Duration::from_secs(30)));
        }
    }
}

/// 时间在 2038 年之后（超出 32 位）的撤回提示也只推送一次，写在被撤回的那一行上的也一样（#1635）。
#[test]
fn a_recall_dated_past_32_bits_is_pushed_once() {
    let old = text(1, BOB, now() - 60, "old");
    let mut world = world("recall-far", &old);
    let one = text(2, BOB, 4_000_000_000, "one");
    let far = recall(3, 3_000_000_000, 9_999);
    let mut all = vec![old, far, one.clone()];
    write(&world.fixture, &[(BOB, 1, all.clone())]);
    assert_eq!(world.round(), [RECALLED, "one"]);
    all[2] = recalled_over(&one);
    write(&world.fixture, &[(BOB, 0, all)]);
    assert_eq!(world.round(), [RECALLED_OVER]);
    for _ in 0..2 {
        assert!(world.round().is_empty());
    }
}
