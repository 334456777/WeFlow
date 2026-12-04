//! 会话的消息分在两个消息库里、其中一个缺少要用的表或列时的推送（#1643）：另一个库照常推送；
//! 缺的库中途读得到或读不到时，不推送推送开始前就有的，也不漏掉之后到的。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use weflow_native::fixture::MsgSpec;

use super::world::{know, list, recall, text, World, BOB, NEWS};
use crate::output::captured;

/// 会话中的消息：第 `n` 个库（`message_<n>`，公众号的是 `biz_message_<n>`）里的，以及那个库缺少的一项。
#[derive(Clone, Debug, Default)]
struct Shards {
    messages: [Vec<MsgSpec>; 2],
    lacking: [Option<&'static str>; 2],
}

impl Shards {
    fn new(messages: [Vec<MsgSpec>; 2], lacking: [Option<&'static str>; 2]) -> Self {
        Self { messages, lacking }
    }

    /// 写成 Bob 的两个消息库和会话列表，未读数是 `unread`。
    fn write(&self, world: &World, unread: i64) {
        let mut all = self.messages.concat();
        all.sort_by_key(|m| m.create_time);
        list(&world.fixture, &[(BOB, unread, all)]);
        self.write_dbs(world);
    }

    /// 只写成 Bob 的两个消息库。
    fn write_dbs(&self, world: &World) {
        for (n, (messages, lacking)) in (0..).zip(self.messages.iter().zip(&self.lacking)) {
            let chat = (BOB, messages.clone());
            world
                .fixture
                .message_shard_lacking(n, &[chat], lacking.as_slice());
        }
        touch(world);
    }

    /// 写成 [`NEWS`] 的两个消息库。
    fn write_news(&self, world: &World) {
        for (n, (messages, lacking)) in (0..).zip(self.messages.iter().zip(&self.lacking)) {
            let chat = (NEWS, messages.clone());
            world
                .fixture
                .biz_message_db_lacking(n, &[chat], lacking.as_slice());
        }
        touch(world);
    }
}

/// 写过的次数。
static WRITES: AtomicU64 = AtomicU64::new(0);

/// 让账号的数据库的修改时间与之前的都不同：数据库层按大小和修改时间判断文件变没变，
/// 而紧接着的两次写入，文件系统记的时间可能相同。
fn touch(world: &World) {
    let nth = WRITES.fetch_add(1, Ordering::Relaxed) + 1;
    let modified = SystemTime::now() + Duration::from_secs(10 * nth);
    let dir = world.fixture.db_storage();
    for part in ["session", "message"] {
        for entry in std::fs::read_dir(dir.join(part)).unwrap() {
            let path = entry.unwrap().path();
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(modified).unwrap();
        }
    }
}

/// 几轮都不推送。
#[track_caller]
fn assert_quiet(world: &mut World, case: &str) {
    for pause in [0, 1, 400] {
        world.now += pause;
        let pushed = world.round();
        assert!(pushed.is_empty(), "{case}: {pushed:?}");
    }
}

/// 会让推送读不到一个库的各项。
const ITEMS: [&str; 4] = ["Name2Id", "create_time", "sort_seq", "status"];

/// 旧库一直缺列时，新库里的消息照常推送，各推送一次，与最后一条同一秒、早一两秒的也是；不警告。
#[test]
fn the_other_database_is_pushed_as_usual() {
    for item in ITEMS {
        for lacking in 0..2 {
            let whole = 1 - lacking;
            let case = format!("{item}-{lacking}");
            let mut shards = Shards::default();
            let mut world = World::new(&format!("partial-other-{case}"), &[], |_| {});
            let at = world.now - 60;
            shards.lacking[lacking] = Some(item);
            shards.messages[lacking] = vec![text(1, BOB, at - 500, "older"), text(2, BOB, at, "x")];
            shards.messages[whole] = vec![text(1, BOB, at - 1, "old"), text(2, BOB, at, "old")];
            shards.write(&world, 0);
            world.restart();
            captured::take();
            assert_quiet(&mut world, &case);
            for (n, (after, said)) in [(5, "one"), (5, "two"), (4, "three"), (6, "four")]
                .into_iter()
                .enumerate()
            {
                let id = 10 + i64::try_from(n).unwrap();
                shards.messages[whole].push(text(id, BOB, at + after, said));
                shards.write(&world, i64::from(n % 2 == 0));
                assert_eq!(world.round(), [said], "{case}");
                assert_quiet(&mut world, &case);
            }
            assert!(captured::take().is_empty(), "{case}");
        }
    }
}

/// 推送开始时缺列的库里已有的消息和撤回，读得到之后不推送；缺列期间到的推送一次，不论未读数变了没有。
#[test]
fn what_a_database_had_is_not_pushed_once_it_can_be_read() {
    for item in ITEMS {
        for unread in 0..2 {
            let case = format!("{item}-{unread}");
            let mut world = World::new(&format!("partial-had-{case}"), &[], |_| {});
            let at = world.now - 60;
            let had = vec![
                text(1, BOB, at - 400, "old"),
                recall(2, at - 100, 9_999),
                text(3, BOB, at - 1, "before last"),
                recall(4, at - 1, 8_888),
                text(5, BOB, at, "last"),
            ];
            let other = vec![text(1, BOB, at - 900, "older")];
            let mut shards = Shards::new([other, had], [None, Some(item)]);
            shards.write(&world, 0);
            world.restart();
            assert_quiet(&mut world, &case);
            shards.messages[1].push(text(6, BOB, at + 5, "while it lacked"));
            shards.messages[1].push(recall(7, at + 6, 7_777));
            shards.write(&world, unread);
            assert_quiet(&mut world, &case);
            shards.lacking[1] = None;
            shards.write(&world, unread);
            let recalled = "对方撤回了一条消息，rawid：7777，内容为“未知内容”";
            assert_eq!(world.round(), ["while it lacked", recalled], "{case}");
            // 在别处读过了：扫描撤回提示
            shards.write(&world, 0);
            assert_quiet(&mut world, &case);
            shards.messages[1].push(text(8, BOB, at + 70, "news"));
            shards.write(&world, 1);
            assert_eq!(world.round(), ["news"], "{case}");
            assert_quiet(&mut world, &case);
        }
    }
}

/// 缺列期间另一个库的消息把会话推进到了后面：缺列期间到的消息读得到之后仍推送一次，一次补不完的接着补。
#[test]
fn messages_behind_the_other_database_are_still_pushed() {
    for (missed, rounds) in [(1, 1), (2_500, 3)] {
        let mut world = World::new(&format!("partial-behind-{missed}"), &[], |_| {});
        let at = world.now - 60;
        let old = |id| text(id, BOB, at, "old");
        let mut shards = Shards::new([vec![old(1)], vec![old(1)]], [None, Some("Name2Id")]);
        shards.write(&world, 0);
        world.restart();
        for n in 0..missed {
            let said = format!("missed {n}");
            shards.messages[1].push(text(10 + n, BOB, at + 10 + n / 3, &said));
        }
        let last = at + 10 + missed;
        world.now = last + 100;
        for (id, after) in [(2, 20), (3, 40), (4, 60)] {
            shards.messages[0].push(text(id, BOB, last + after, "other"));
            // 聊天正开着，未读数不变
            shards.write(&world, 0);
            assert_eq!(world.round(), ["other"]);
        }
        shards.lacking[1] = None;
        shards.write(&world, 0);
        let mut pushed = Vec::new();
        for _ in 0..rounds {
            let round = world.round();
            assert!(!round.is_empty());
            pushed.extend(round);
        }
        let want: Vec<String> = (0..missed).map(|n| format!("missed {n}")).collect();
        assert_eq!(pushed, want);
        assert_quiet(&mut world, "behind");
        assert!(world.engine.lacking.is_empty());
    }
}

/// 读到过的库中途缺列，之后又读得到：推送过的不再推送，缺列期间到的推送一次。
#[test]
fn a_database_that_lacks_something_for_a_while_is_pushed_once() {
    for item in ITEMS {
        for gone in 0..2 {
            let case = format!("{item}-{gone}");
            let mut world = World::new(&format!("partial-while-{case}"), &[], |_| {});
            let at = world.now - 60;
            let old = vec![text(1, BOB, at, "old")];
            let mut shards = Shards::new([old.clone(), old], [None, None]);
            shards.write(&world, 0);
            world.restart();
            shards.messages[gone].push(text(2, BOB, at + 5, "before"));
            shards.messages[gone].push(recall(3, at + 5, 9_999));
            // 未读数比读到的多：下一轮再查，基线不动
            shards.write(&world, 9);
            assert_eq!(world.round().len(), 2, "{case}");
            shards.lacking[gone] = Some(item);
            shards.write(&world, 9);
            assert_quiet(&mut world, &case);
            shards.messages[gone].push(text(4, BOB, at + 10, "while it lacked"));
            shards.messages[1 - gone].push(text(5, BOB, at + 20, "other"));
            shards.write(&world, 0);
            assert_eq!(world.round(), ["other"], "{case}");
            assert_quiet(&mut world, &case);
            shards.lacking[gone] = None;
            shards.write(&world, 0);
            assert_eq!(world.round(), ["while it lacked"], "{case}");
            assert_quiet(&mut world, &case);
        }
    }
}

/// 推送开始之后才出现的会话跳过了一个库：读得到的库里的旧消息不当作未读的推送，从上一次读到会话列表起算；
/// 跳过的库读得到之后，也只推送那之后的。
#[test]
fn the_history_of_a_chat_that_appears_is_not_pushed() {
    for (lacking, item) in [(0, "Name2Id"), (1, "status")] {
        let case = format!("{lacking}");
        let mut world = World::new(&format!("partial-appears-{case}"), &[], |_| {});
        let start = world.now;
        let history = |from: i64| (1..20).map(move |id| text(id, BOB, start - from + id, "old"));
        let mut shards = Shards::new(
            [history(9_000).collect(), history(5_000).collect()],
            [None, None],
        );
        shards.lacking[lacking] = Some(item);
        // 会话不在列表里，只有消息
        shards.write_dbs(&world);
        world.restart();
        world.now += 10;
        assert!(world.round().is_empty());
        world.now += 10;
        shards.messages[lacking].push(text(30, BOB, start + 15, "in the skipped"));
        shards.write(&world, 3);
        assert_quiet(&mut world, &case);
        shards.messages[1 - lacking].push(text(31, BOB, start + 40, "in the other"));
        shards.write(&world, 4);
        assert_eq!(world.round(), ["in the other"], "{case}");
        assert_quiet(&mut world, &case);
        shards.lacking[lacking] = None;
        shards.write(&world, 4);
        assert_eq!(world.round(), ["in the skipped"], "{case}");
        assert_quiet(&mut world, &case);
    }
}

/// 公众号的最后时间由消息得出：推送开始时新的库缺列，列出的是旧库的时间，读得到之后不推送新库的历史。
#[test]
fn the_history_of_an_official_account_is_not_pushed() {
    for item in ITEMS {
        let mut world = World::new(&format!("partial-news-{item}"), &[], |_| {});
        know(&world.fixture, &[NEWS]);
        let start = world.now;
        let article = |id: i64, at: i64| text(id, NEWS, at, &format!("article {id}"));
        let older = vec![article(1, start - 900_000)];
        let history = (1..30).map(|id| article(id, start - 5_000 + id)).collect();
        let mut shards = Shards::new([older, history], [None, Some(item)]);
        shards.write_news(&world);
        world.restart();
        assert_quiet(&mut world, item);
        let arrived = world.now + 10;
        world.now += 20;
        shards.messages[1].push(article(40, arrived));
        shards.write_news(&world);
        assert_quiet(&mut world, item);
        shards.lacking[1] = None;
        shards.write_news(&world);
        assert_eq!(world.round(), ["article 40"], "{item}");
        assert_quiet(&mut world, item);
    }
}

/// 两轮之间发生的：`gap` 秒之后，各库缺少什么，到了哪些消息（在哪个库、未读数增加没有），是否在别处读过。
#[derive(Clone, Debug)]
struct Step {
    gap: i64,
    lacking: [Option<&'static str>; 2],
    arrivals: Vec<(usize, bool)>,
    read: bool,
}

fn step() -> impl Strategy<Value = Step> {
    let lacking = || proptest::option::weighted(0.4, proptest::sample::select(&ITEMS[..]));
    let arrivals = proptest::collection::vec((0..2_usize, any::<bool>()), 0..4);
    let gap = prop_oneof![3 => 10..40_i64, 1 => 600..4_000_i64];
    (gap, [lacking(), lacking()], arrivals, any::<bool>()).prop_map(
        |(gap, lacking, arrivals, read)| Step {
            gap,
            lacking,
            arrivals,
            read,
        },
    )
}

proptest! {
    #![proptest_config(crate::property_cases(24))]

    /// 任意时候任意一个库缺少任意一项：推送开始前就有的消息不推送，之后到的在读得到它的第一轮推送，各推送一次。
    #[test]
    fn any_gap_neither_repeats_nor_loses_a_message(
        past in proptest::collection::vec((0..2_usize, 0..400_i64), 0..6),
        starting in [
            proptest::option::weighted(0.4, proptest::sample::select(&ITEMS[..])),
            proptest::option::weighted(0.4, proptest::sample::select(&ITEMS[..])),
        ],
        steps in proptest::collection::vec(step(), 1..7),
    ) {
        let mut world = World::new("partial-any", &[], |_| {});
        let mut shards = Shards::new([Vec::new(), Vec::new()], starting);
        let mut id = 0;
        for (n, ago) in past {
            id += 1;
            shards.messages[n].push(text(id, BOB, world.now - ago, "old"));
        }
        // 两个库里都有会话的表，列表里有这个会话
        id += 1;
        shards.messages[0].push(text(id, BOB, world.now - 500, "old"));
        shards.write(&world, 0);
        world.restart();
        let mut unread = 0;
        let mut waiting: [Vec<String>; 2] = Default::default();
        let end = Step {
            gap: 10,
            lacking: [None, None],
            arrivals: Vec::new(),
            read: false,
        };
        for step in steps.into_iter().chain([end]) {
            world.now += step.gap;
            shards.lacking = step.lacking;
            if step.read {
                unread = 0;
            }
            for (k, &(n, counted)) in (1..).zip(&step.arrivals) {
                id += 1;
                let said = format!("news {id}");
                // 依次到的，各早于这一轮
                let at = world.now - 5 + k;
                shards.messages[n].push(text(id, BOB, at, &said));
                waiting[n].push(said);
                unread += i64::from(counted);
            }
            shards.write(&world, unread);
            let mut want = Vec::new();
            for (waiting, lacking) in waiting.iter_mut().zip(&shards.lacking) {
                if lacking.is_none() {
                    want.append(waiting);
                }
            }
            let mut pushed = world.round();
            pushed.sort();
            want.sort();
            prop_assert_eq!(pushed, want, "{:?}", shards);
        }
        prop_assert!(world.round().is_empty());
        prop_assert!(world.engine.lacking.is_empty());
    }
}
