//! 会话的消息分布在几个消息库中、其中有的库缺少要用的表或列时怎样读取（#1643）。

use std::collections::BTreeSet;

use anyhow::Result;

use super::MsgTable;
use crate::anomaly::or_absent;

/// 读取会话时，一个消息库缺少要用的表或列（[`is_missing`](crate::anomaly::is_missing)）怎么办。
///
/// 缺少的表和列都交给观察者（[`Account::set_anomaly_observer`](crate::db::Account::set_anomaly_observer)）；
/// 损坏、密钥不对、被占用等其他失败总是错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gaps {
    /// 读取失败，不给出少了消息的结果。
    Fail,
    /// 跳过这个库，用别的库里的消息；每个库都缺时按没有消息处理。
    Skip,
}

impl Gaps {
    /// 在一个消息库上读取的结果 `read`；要跳过这个库时为 `None`。
    pub(crate) fn admit<T>(self, read: Result<T>) -> Result<Option<T>> {
        let read = read.map(Some);
        match self {
            Self::Fail => read,
            Self::Skip => or_absent(read),
        }
    }
}

/// 从几个消息库读出的内容，以及其中跳过的（[`Gaps::Skip`]）库。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readable<T> {
    /// 从其余的库读出的内容。
    pub found: T,
    /// 跳过的库的分片号（见 [`shard_name`](super::shard_name)）。
    pub skipped: BTreeSet<u32>,
}

impl<T> Readable<T> {
    /// 读出的内容换成 `f` 由它得出的，跳过的不变。
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Readable<U> {
        Readable {
            found: f(self.found),
            skipped: self.skipped,
        }
    }
}

/// 逐个读取消息库：按 [`Gaps`] 处理缺少表或列的库，记下跳过的。
#[derive(Debug)]
pub(crate) struct Shards {
    gaps: Gaps,
    skipped: BTreeSet<u32>,
}

impl Shards {
    pub(crate) fn new(gaps: Gaps) -> Self {
        Self {
            gaps,
            skipped: BTreeSet::new(),
        }
    }

    /// 在分片号为 `shard` 的消息库上读取的结果 `read`；跳过这个库时为 `None`。
    pub(crate) fn admit<T>(&mut self, shard: u32, read: Result<T>) -> Result<Option<T>> {
        let admitted = self.gaps.admit(read)?;
        if admitted.is_none() {
            self.skipped.insert(shard);
        }
        Ok(admitted)
    }

    /// 在 `tables` 的每一张上运行 `read`，没有跳过的结果按 `tables` 的顺序。
    pub(crate) fn read_each<T>(
        &mut self,
        tables: &[MsgTable],
        mut read: impl FnMut(&MsgTable) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut found = Vec::with_capacity(tables.len());
        for t in tables {
            found.extend(self.admit(t.shard, read(t))?);
        }
        Ok(found)
    }

    /// 读出的 `found` 和跳过的库。
    pub(crate) fn into_readable<T>(self, found: T) -> Readable<T> {
        Readable {
            found,
            skipped: self.skipped,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::db::Account;
    use crate::fixture::{Fixture, MsgSpec, TestDir, DAY, T0};
    use crate::msg::{MessageCursor, Order};
    use crate::msg_row::{Columns, MsgRow};
    use crate::stats::{GroupStats, SessionTypeStats, TimeRange};
    use proptest::prelude::*;

    const ROOM: &str = "room1@chatroom";
    const ME: &str = "wxid_me";

    /// 消息库里可能缺少的。`upload_status` 是读取用不到的列。
    const ITEMS: [&str; 12] = [
        "Name2Id",
        "create_time",
        "local_type",
        "real_sender_id",
        "sort_seq",
        "server_id",
        "status",
        "message_content",
        "compress_content",
        "packed_info_data",
        "source",
        "upload_status",
    ];
    /// 由时间得出的统计、按类型和发送者的统计、不含 `source` 和 `packed_info_data` 的行、整行，各要用哪些。
    const TIMES: &[&str] = &["create_time"];
    const COUNTS: &[&str] = ITEMS.split_at(4).0;
    const LITE: &[&str] = ITEMS.split_at(9).0;
    const ROWS: &[&str] = ITEMS.split_at(11).0;

    /// 一个消息库：其中的消息，以及缺少的一项。
    type Shard = (Vec<MsgSpec>, Option<&'static str>);

    /// 各个消息库里 [`ROOM`] 的消息；编号在 `left_out` 中的库不写。
    fn account(shards: &[Shard], left_out: &BTreeSet<u32>) -> (TestDir, Account) {
        let root = TestDir::new("weflow-gaps-any");
        let f = Fixture::new(&root, "wxid_me_ab12");
        for (n, (messages, lacks)) in (0..).zip(shards) {
            if !left_out.contains(&n) {
                f.message_shard_lacking(n, &[(ROOM, messages.clone())], lacks.as_slice());
            }
        }
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        (root, acct.with_my_wxid(Some(ME.into())))
    }

    /// `shards` 中缺少 `needs` 里任何一项的库的编号。
    fn lacking(shards: &[Shard], needs: &[&str]) -> BTreeSet<u32> {
        (0..)
            .zip(shards)
            .filter(|(_, (_, lacks))| lacks.is_some_and(|item| needs.contains(&item)))
            .map(|(n, _)| n)
            .collect()
    }

    /// 只有 `shards` 中一部分库的账号，没有的库相同的只建一次。
    struct Wholes<'s> {
        shards: &'s [Shard],
        made: BTreeMap<BTreeSet<u32>, (TestDir, Account)>,
    }

    impl Wholes<'_> {
        /// 没有缺少 `needs` 里任何一项的库的账号。
        fn of(&mut self, needs: &[&str]) -> &Account {
            let left_out = lacking(self.shards, needs);
            let made = self.made.entry(left_out);
            &made
                .or_insert_with_key(|left_out| account(self.shards, left_out))
                .1
        }
    }

    /// 依次读出的各批，不含空的。
    fn batches(cursor: MessageCursor<'_>) -> Vec<Vec<MsgRow>> {
        let batches = cursor.into_batches().map(Result::unwrap);
        batches.filter(|rows| !rows.is_empty()).collect()
    }

    /// 用游标读出的各批：整行和不含 `source` 等的行。
    fn by_cursor(acct: &Account, range: (i32, i32), columns: Columns) -> Vec<Vec<Vec<MsgRow>>> {
        let (begin, end) = range;
        [Order::OldestFirst, Order::NewestFirst]
            .into_iter()
            .flat_map(|order| [1, 3].map(|batch| (order, batch)))
            .map(|(order, batch)| {
                batches(
                    acct.open_readable_cursor(ROOM, batch, order, begin, end, columns)
                        .unwrap(),
                )
            })
            .collect()
    }

    /// 各张表的统计：库的文件名、消息数和时间。
    fn table_stats(acct: &Account) -> Vec<(String, i64, TimeRange)> {
        let stats = acct.message_table_stats(ROOM).unwrap().into_iter();
        stats
            .map(|t| {
                let db = t.db.file_name().unwrap().to_string_lossy().into_owned();
                (db, t.count, t.times)
            })
            .collect()
    }

    /// 只用到 [`TIMES`] 的。
    type Times = (Vec<String>, Vec<(String, i64, TimeRange)>, Vec<i64>);

    fn times(acct: &Account) -> Times {
        (
            acct.message_dates(ROOM).unwrap(),
            table_stats(acct),
            acct.available_years(&[ROOM.into()]).unwrap(),
        )
    }

    /// 只用到 [`COUNTS`] 的。
    type Counts = (GroupStats, BTreeMap<String, SessionTypeStats>);

    fn counts(acct: &Account) -> Counts {
        let ids = [ROOM.to_string(), "nobody".to_string()];
        let types = acct.session_message_type_stats_batch(&ids, 0, 0).unwrap();
        (
            acct.group_stats(ROOM, 0, 0, Gaps::Skip).unwrap(),
            types.into_iter().collect(),
        )
    }

    /// 用到 [`ROWS`] 的，不含跳过的库。
    fn rows(acct: &Account, range: (i32, i32)) -> Vec<Vec<MsgRow>> {
        let since = i64::from(range.0);
        let mut read = vec![
            acct.latest_messages(ROOM, 4).unwrap().found,
            acct.latest_messages(ROOM, 0).unwrap().found,
            acct.messages_where(ROOM, since, "1", 3, None)
                .unwrap()
                .found,
        ];
        read.extend((1..5).map(|id| {
            acct.messages_by_local_id(ROOM, id, None, Gaps::Skip)
                .unwrap()
        }));
        read
    }

    fn message() -> impl Strategy<Value = MsgSpec> {
        let sender = proptest::sample::select(&[ME, "wxid_bob", "wxid_amy", ""][..]);
        let kind = proptest::sample::select(&[1_i64, 3, 34][..]);
        (1..5_i64, sender, kind, 0..6_i64, 0..3_i64).prop_map(|(id, sender, kind, days, seq)| {
            let at = T0 + days * 100 * DAY;
            MsgSpec::text(id, sender, at, "text")
                .of_type(kind)
                .with_sort_seq(at * 1000 + seq)
        })
    }

    fn shard() -> impl Strategy<Value = Shard> {
        let messages = proptest::collection::vec(message(), 0..5).prop_map(|mut messages| {
            messages.sort_by_key(|m| m.local_id);
            messages.dedup_by_key(|m| m.local_id);
            messages
        });
        let lacks = proptest::option::weighted(0.6, proptest::sample::select(&ITEMS[..]));
        (messages, lacks)
    }

    proptest! {
        #![proptest_config(crate::property_cases(24))]

        /// 任意几个消息库缺少任意一项时，读取的结果与只有其余的库的账号的相同，跳过的正好是缺少要用的那些库；
        /// 每个库都齐时，跳过的读取和不跳过的相同。
        #[test]
        fn any_databases_that_lack_something_are_as_if_they_were_not_there(
            shards in proptest::collection::vec(shard(), 1..=4),
            from in 0..4_i64,
        ) {
            let range = (i32::try_from(T0 + from * 100 * DAY).unwrap(), 0);
            let (_dir, acct) = account(&shards, &BTreeSet::new());
            let mut wholes = Wholes { shards: &shards, made: BTreeMap::new() };
            prop_assert_eq!(times(&acct), times(wholes.of(TIMES)));
            prop_assert_eq!(counts(&acct), counts(wholes.of(COUNTS)));
            prop_assert_eq!(rows(&acct, range), rows(wholes.of(ROWS), range));
            for (columns, needs) in [(Columns::Lite, LITE), (Columns::All, ROWS)] {
                let want = wholes.of(needs);
                for range in [(0, 0), range, (0, range.0)] {
                    prop_assert_eq!(
                        by_cursor(&acct, range, columns),
                        by_cursor(want, range, columns)
                    );
                }
            }

            let lacking = lacking(&shards, ROWS);
            prop_assert_eq!(&acct.latest_messages(ROOM, 4).unwrap().skipped, &lacking);
            let every = acct.messages_where(ROOM, 0, "1", 3, None).unwrap();
            prop_assert_eq!(&every.skipped, &lacking);
            for (n, _) in (0..).zip(&shards) {
                let one = acct.messages_where(ROOM, 0, "1", 3, Some(n)).unwrap();
                let of_shard = every.found.iter().filter(|row| row.shard == n);
                prop_assert_eq!(one.found, of_shard.cloned().collect::<Vec<_>>());
                prop_assert_eq!(one.skipped.contains(&n), lacking.contains(&n));
            }
            let failing = !lacking.is_empty();
            prop_assert_eq!(acct.messages(ROOM, 4, 0).is_err(), failing);
            let mut cursor = acct
                .open_readable_cursor(ROOM, 50, Order::OldestFirst, 0, 0, Columns::All)
                .unwrap();
            cursor.next_batch().unwrap();
            let holding: BTreeSet<u32> = lacking
                .into_iter()
                .filter(|&n| {
                    // 打开时就列不出消息的库，以及里面有消息的库
                    let (messages, lacks) = &shards[n as usize];
                    !messages.is_empty() || matches!(lacks, Some("sort_seq" | "create_time"))
                })
                .collect();
            prop_assert_eq!(cursor.skipped().unwrap(), holding);
            let strict = |order| -> Result<Vec<MsgRow>> {
                let cursor = acct.open_message_cursor(ROOM, 3, order, 0, 0, Columns::All)?;
                Ok(cursor.into_batches().collect::<Result<Vec<_>>>()?.concat())
            };
            if !failing {
                prop_assert_eq!(
                    strict(Order::NewestFirst).unwrap(),
                    acct.latest_messages(ROOM, 0).unwrap().found
                );
            } else if !cursor.skipped().unwrap().is_empty() {
                prop_assert!(strict(Order::NewestFirst).is_err());
            }
        }
    }

    /// 第 `n` 个消息库中的 4 条消息，两个库的时间交错。
    fn interleaved(n: i64) -> Vec<MsgSpec> {
        let text = |id| MsgSpec::text(id, ME, T0 + id * 2 + n, &format!("{n}:{id}"));
        (1..=4).map(text).collect()
    }

    /// 读到一半时一个库缺了列：已经读过的不变，还没读的跳过，另一个库的消息一条不少。
    /// 按页读（几个线程同时读）时不跳过。
    #[test]
    fn a_database_that_lacks_a_column_halfway_leaves_the_rest_in_place() {
        let root = TestDir::new("weflow-gaps-halfway");
        let f = Fixture::new(&root, "wxid_me_ab12");
        for n in 0..2 {
            f.message_shard(n, &[(ROOM, interleaved(n.into()))]);
        }
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let mut cursor = acct
            .open_readable_cursor(ROOM, 3, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        let texts = |rows: Vec<MsgRow>| rows.into_iter().map(|r| r.content).collect::<Vec<_>>();
        let (first, more) = cursor.next_batch().unwrap();
        assert_eq!((texts(first), more), (words("0:1 1:1 0:2"), true));
        let path = "message/message_0.db";
        let whole = std::fs::read(f.db_storage().join(path)).unwrap();
        f.message_shard_lacking(0, &[(ROOM, interleaved(0))], &["status"]);
        let lacking = std::fs::read(f.db_storage().join(path)).unwrap();
        f.overwrite(path, &lacking);
        assert!(cursor.page(0).is_err());
        let (second, more) = cursor.next_batch().unwrap();
        assert_eq!((texts(second), more), (words("1:2 1:3 1:4"), false));
        assert_eq!(cursor.skipped().unwrap(), BTreeSet::from([0]));

        // 又读得出来时，这个游标仍然没有它的消息；新的游标有
        f.overwrite(path, &whole);
        assert!(cursor.next_batch().unwrap().0.is_empty());
        let again = acct
            .open_readable_cursor(ROOM, 8, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        assert_eq!(batches(again)[0].len(), 8);
    }

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    /// 只有缺少表或列（或者文件不在了）才跳过；损坏、没有权限等是错误，别的库缺列也不掩盖它。
    #[test]
    fn only_what_a_database_lacks_is_skipped() {
        let root = TestDir::new("weflow-gaps-damaged");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.message_shard_lacking(0, &[(ROOM, interleaved(0))], &["create_time"]);
        f.message_shard(1, &[(ROOM, interleaved(1))]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let latest = acct.latest_messages(ROOM, 10).unwrap();
        assert_eq!((latest.found.len(), latest.skipped), (4, [0].into()));
        f.damage("message/message_1.db", |page| page > 1);
        assert!(acct.latest_messages(ROOM, 10).is_err());
        assert!(acct.messages_where(ROOM, 0, "1", 10, None).is_err());
        assert!(acct.message_dates(ROOM).is_err());
        assert!(acct.message_table_stats(ROOM).is_err());
        assert!(acct.available_years(&[ROOM.into()]).is_err());
        assert!(acct.group_stats(ROOM, 0, 0, Gaps::Skip).is_err());
        let ids = [ROOM.to_string()];
        assert!(acct.session_message_type_stats_batch(&ids, 0, 0).is_err());
        assert!(acct
            .messages_by_local_id(ROOM, 1, None, Gaps::Skip)
            .is_err());
        assert!(acct
            .open_readable_cursor(ROOM, 8, Order::OldestFirst, 0, 0, Columns::All)
            .and_then(|mut cursor| cursor.next_batch())
            .is_err());
    }
}
