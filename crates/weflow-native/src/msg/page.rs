//! 会话的分页：最新的消息、按偏移的页，以及某条消息之前或之后的页。

use anyhow::{Context, Result};

use super::typed_row_key;
use super::MsgPos;
use super::{Gaps, MsgTable, PageFrom, Shards, Ties};
use crate::db::Account;
use crate::msg_row::{
    newest_first, range_sql, time_seq, Columns, MsgRow, SortKey, TIME_SEQ_SQL, TIME_SQL,
    UNSEQUENCED_SQL,
};

/// 行的排序键（见 [`MsgPos`]）和所在消息库的分片号。
type ShardKey = (SortKey, u32);

/// [`Account::messages`] 在会话中靠后的一页从哪里开始。
pub(super) enum OffsetPosition {
    /// 从这条消息之后开始，它是偏移跳过的最后一条消息。
    At(MsgPos),
    /// 偏移跳过了全部消息。
    Past,
    /// 读到的 `sort_seq` 中有不是按整数存储的值（null 不算）：[`typed_row_key`] 与 SQLite
    /// 对这样的值排序不同，所以按偏移逐行读取这一页，用 SQLite 的顺序（[`newest_rows`](Account::newest_rows)）。
    Unusual,
}

impl Account {
    /// [`newest_rows`](Self::newest_rows) 对一张表的 SQL：先是有 `sort_seq` 的最新 `want`（`?1`）行，
    /// `floor` 为真时只取 `?2` 及之后的；再是没有 `sort_seq` 的最新 `want` 行。
    fn newest_sql(t: &MsgTable, floor: bool) -> String {
        let order = format!("order by m.sort_seq desc, {TIME_SQL} desc, m.local_id desc limit ?1");
        let floor = if floor { "m.sort_seq >= ?2 and " } else { "" };
        let indexed = format!("where {floor}m.sort_seq <> 0 {order}");
        // 没有 sort_seq 的行按发送时间排序（见 [`MsgPos`]），在 sort_seq 索引里不在自己的位置，所以另外读取
        let unsequenced =
            format!("where {UNSEQUENCED_SQL} order by {TIME_SQL} desc, m.local_id desc limit ?1");
        Self::select_both_sql(t, &indexed, &unsequenced)
    }

    /// 跳过 `offset` 条消息的一页从哪里开始：它跳过的最后一条消息的位置。
    ///
    /// [`newest_rows`](Self::newest_rows) 会读的行只按排序键的第一部分排名：它就在 `sort_seq` 索引里，
    /// 不必解密这些行所在的页。只有第一部分与跳过的最后一条或这一页的最后一条相同的行，才读出整个键：
    /// 排序键的其余部分只在这两处可能把一行移过页的边界。
    pub(super) fn offset_position(
        &self,
        tables: &[MsgTable],
        offset: usize,
        limit: usize,
    ) -> Result<OffsetPosition> {
        let want = if limit == 0 {
            -1
        } else {
            i64::try_from(offset + limit).unwrap_or(i64::MAX)
        };
        let mut firsts: Vec<i64> = Vec::new();
        for t in tables {
            let Some(read) = self.first_keys(t, want)? else {
                return Ok(OffsetPosition::Unusual);
            };
            firsts.extend(read);
        }
        firsts.sort_unstable_by(|a, b| b.cmp(a));
        let Some(&first) = firsts.get(offset - 1) else {
            return Ok(OffsetPosition::Past);
        };
        if let Some(&last) = usize::try_from(want).ok().and_then(|w| firsts.get(w - 1)) {
            if last != first && self.tied_keys(tables, last)?.is_none() {
                return Ok(OffsetPosition::Unusual);
            }
        }
        let Some(mut tied) = self.tied_keys(tables, first)? else {
            return Ok(OffsetPosition::Unusual);
        };
        tied.sort_unstable_by(newest_first);
        let above = firsts.partition_point(|&f| f > first);
        // 读出的键相同的行比排名时少：两次读取之间表发生了变化
        let Some(&((sort_seq, create_time, local_id), shard)) = tied.get(offset - 1 - above) else {
            return Ok(OffsetPosition::Unusual);
        };
        Ok(OffsetPosition::At(MsgPos {
            sort_seq,
            create_time,
            local_id,
            shard,
        }))
    }

    /// `t` 中有 `sort_seq` 的最新 `want` 行和没有 `sort_seq` 的最新 `want` 行的排序键第一部分（见 [`MsgPos`]）：
    /// 前者从 `sort_seq` 索引读取，后者由 `create_time` 得出；`want` 为负数时取全部的行。
    /// 有一个不是整数时为 `None`。
    fn first_keys(&self, t: &MsgTable, want: i64) -> Result<Option<Vec<i64>>> {
        let table = &t.table;
        let sequenced = format!(
            "select sort_seq from \"{table}\" where sort_seq <> 0 order by sort_seq desc limit ?1"
        );
        let unsequenced = format!(
            "select {TIME_SQL} from \"{table}\" m where {UNSEQUENCED_SQL} \
             order by {TIME_SQL} desc, m.local_id desc limit ?1"
        );
        self.with_db(&t.db, |conn| {
            // 每次重试都用新的向量：过期的快照不会留下不完整或重复的键。
            let mut firsts = Vec::new();
            for (sql, by_time) in [(&sequenced, false), (&unsequenced, true)] {
                let mut stmt = conn
                    .prepare(sql)
                    .with_context(|| format!("bad query: {sql}"))?;
                let mut rows = stmt.query([want])?;
                while let Some(row) = rows.next()? {
                    let rusqlite::types::ValueRef::Integer(v) = row.get_ref(0)? else {
                        return Ok(None);
                    };
                    firsts.push(if by_time { time_seq(v) } else { v });
                }
            }
            Ok(Some(firsts))
        })
    }

    /// `tables` 中排序键以 `first` 开头的行的排序键和分片号；有键不是按整数存储时为 `None`（见 [`typed_row_key`]）。
    fn tied_keys(&self, tables: &[MsgTable], first: i64) -> Result<Option<Vec<ShardKey>>> {
        let mut keys = Vec::new();
        for t in tables {
            let table = &t.table;
            let sql = format!(
                "select m.sort_seq, {TIME_SQL}, m.local_id from \"{table}\" m \
                 where m.sort_seq = ?1 and m.sort_seq <> 0 \
                 union all select m.sort_seq, {TIME_SQL}, m.local_id from \"{table}\" m \
                 where {UNSEQUENCED_SQL} and {TIME_SEQ_SQL} = ?1"
            );
            let read = self.with_db(&t.db, |conn| {
                let mut found = Vec::new();
                let mut stmt = conn
                    .prepare(&sql)
                    .with_context(|| format!("bad query: {sql}"))?;
                let mut rows = stmt.query([first])?;
                while let Some(row) = rows.next()? {
                    let Some(key) =
                        typed_row_key(row.get_ref(0)?, row.get_ref(1)?, row.get_ref(2)?)
                    else {
                        return Ok(None);
                    };
                    found.push((key, t.shard));
                }
                Ok(Some(found))
            })?;
            let Some(read) = read else {
                return Ok(None);
            };
            keys.extend(read);
        }
        Ok(Some(keys))
    }

    /// `tables` 中最新在前的一页消息：把这一页和它前面的行全部读出、排序后取出。
    pub(super) fn newest_rows(
        &self,
        tables: &[MsgTable],
        offset: usize,
        limit: usize,
    ) -> Result<Vec<MsgRow>> {
        self.newest_readable(tables, offset, limit, &mut Shards::new(Gaps::Fail))
    }

    /// 同 [`newest_rows`](Self::newest_rows)，由 `shards` 决定缺少要用的表或列的库怎么办。
    pub(super) fn newest_readable(
        &self,
        tables: &[MsgTable],
        offset: usize,
        limit: usize,
        shards: &mut Shards,
    ) -> Result<Vec<MsgRow>> {
        let want = if limit == 0 {
            -1
        } else {
            i64::try_from(offset + limit).unwrap_or(i64::MAX)
        };
        let mut rows: Vec<MsgRow> = Vec::new();
        for t in tables {
            let read = self.newest_of(t, want);
            rows.extend(shards.admit(t.shard, read)?.unwrap_or_default());
        }
        rows.sort_by(MsgRow::newest_first);
        let it = rows.into_iter().skip(offset);
        Ok(if limit == 0 {
            it.collect()
        } else {
            it.take(limit).collect()
        })
    }

    /// `t` 中最新的 `want` 行（为负数时取全部），见 [`newest_rows`](Self::newest_rows)。
    fn newest_of(&self, t: &MsgTable, want: i64) -> Result<Vec<MsgRow>> {
        // 直接这样查询时 SQLite 会给整张表排序（为了连接，它遍历发送者的索引）。
        // 从 sort_seq 索引读出第 `want` 新的 sort_seq，把同样的行限定在这个索引能直接给出的范围里。
        let floor = if want > 0 {
            self.sort_seq_floor(t, want)?
        } else {
            None
        };
        let sql = Self::newest_sql(t, floor.is_some());
        match floor {
            Some(floor) => self.read_rows(t, &sql, &[&want, &floor]),
            None => self.read_rows(t, &sql, &[&want]),
        }
    }

    /// 紧挨着某条消息（见 [`MsgPos`]）的一页消息，最新的在前：取比它早的 `limit` 条，或者比它新、离它最近的
    /// `limit` 条（仍然最新的在前）；`limit == 0` 表示全部。每张表都经 `sort_seq` 索引从这个位置开始读，
    /// 所以长会话中靠后的一页与第一页的代价相同。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn messages_from(
        &self,
        session_id: &str,
        limit: i32,
        from: PageFrom,
    ) -> Result<Vec<MsgRow>> {
        self.page_from(&self.message_tables(session_id)?, limit, from)
    }

    /// 在一个会话的消息表上做 [`messages_from`](Self::messages_from)。
    pub(super) fn page_from(
        &self,
        tables: &[MsgTable],
        limit: i32,
        from: PageFrom,
    ) -> Result<Vec<MsgRow>> {
        let want = if limit <= 0 { -1 } else { i64::from(limit) };
        let (pos, older) = match from {
            PageFrom::Before(p) => (p, true),
            PageFrom::After(p) => (p, false),
        };
        let dir = if older { "desc" } else { "asc" };
        let mut rows: Vec<MsgRow> = Vec::new();
        for t in tables {
            // 键与这个位置相同的行，只在读取方向上排在这个位置所在数据库之后的数据库里，才算越过了它
            let cmp = match (older, t.shard > pos.shard, t.shard < pos.shard) {
                (true, true, _) => "<=",
                (true, false, _) => "<",
                (false, _, true) => ">=",
                (false, _, false) => ">",
            };
            let bound = if older { "<=" } else { ">=" };
            // 有 sort_seq 的行经它的索引读取；少数没有 sort_seq 的行按发送时间排序
            let indexed = format!(
                "where m.sort_seq {bound} ?1 and m.sort_seq <> 0 \
                 and (m.sort_seq, {TIME_SQL}, m.local_id) {cmp} (?1, ?2, ?3) \
                 order by m.sort_seq {dir}, {TIME_SQL} {dir}, m.local_id {dir} limit ?4"
            );
            let unsequenced = format!(
                "where {UNSEQUENCED_SQL} \
                 and ({TIME_SEQ_SQL}, {TIME_SQL}, m.local_id) {cmp} (?1, ?2, ?3) \
                 order by {TIME_SQL} {dir}, m.local_id {dir} limit ?4"
            );
            let page = self.read_rows(
                t,
                &Self::select_both_sql(t, &indexed, &unsequenced),
                &[&pos.sort_seq, &pos.create_time, &pos.local_id, &want],
            )?;
            rows.extend(page);
        }
        rows.sort_by(MsgRow::newest_first);
        if !older {
            // 离这个位置最近的较新的行在末尾
            // `want` 为负数时保留全部的行
            let skip = usize::try_from(want).map_or(0, |want| rows.len().saturating_sub(want));
            rows.drain(..skip);
        } else if let Ok(want) = usize::try_from(want) {
            rows.truncate(want);
        }
        // `sort_seq` 存成其他类型的行在索引里的位置与它的排序键（`sort_seq` 读作缺失）不同，不一定在这一侧：
        // 实数混在整数中间，每翻一页都要读完整个索引才找得到它们，所以不另外处理（#1645）
        debug_assert!(rows.iter().filter(|r| !r.unreadable).all(|r| {
            let k = r.key();
            if older {
                k < pos.key() || (k == pos.key() && r.shard > pos.shard)
            } else {
                k > pos.key() || (k == pos.key() && r.shard < pos.shard)
            }
        }));
        Ok(rows)
    }

    /// `tables`（一个会话的表，来自 [`message_tables_by_name`](Self::message_tables_by_name)）中类型为
    /// `local_types` 之一的消息，按聊天窗口的顺序最新在前，最多 `limit` 条（为负数时取全部）。
    /// 只取列在 `before` 之后的更早的消息（排序位置相同的按它的 [`Ties`]；为 `None` 时不限），
    /// 发送时间在 `range` 的两个 Unix 秒之间（含两端，0 表示不限；给了任何一端都不取时间缺失或为负的），
    /// 并且在聊天窗口的顺序中不早于 `floor`（即排序键的第一部分不小于它，0 和负数也是界限；为 `None` 时不限）。
    /// 每张表一条语句，每种类型一个部分，所以 `(local_type, sort_seq)` 索引按顺序给出每部分的行，
    /// 读到 `limit` 条就停止（#178）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn typed_before(
        &self,
        tables: &[MsgTable],
        local_types: &[i64],
        before: Option<(MsgPos, Ties)>,
        range: (i64, i64),
        floor: Option<i64>,
        limit: i64,
    ) -> Result<Vec<MsgRow>> {
        let (pos, ties) = before.unwrap_or((
            MsgPos {
                sort_seq: i64::MAX,
                create_time: i64::MAX,
                local_id: i64::MAX,
                shard: 0,
            },
            Ties::None,
        ));
        // 不限时仍带着下界的条件：每个排序位置都不小于 i64::MIN，查询计划与限定时的相同
        let floor = floor.unwrap_or(i64::MIN);
        let sent = range_sql("m.create_time", range.0, range.1);
        let cmp = match ties {
            Ties::All => "<=",
            Ties::None => "<",
        };
        let mut rows: Vec<MsgRow> = Vec::new();
        for t in tables {
            if local_types.is_empty() {
                continue;
            }
            let table = &t.table;
            // 每种类型一个部分，各自按顺序读索引；少数没有 sort_seq 的行合成一个部分，包含所有类型；
            // 发送者在外层只连接一次（每个部分的查询计划都要花时间）
            let mut parts: Vec<String> = local_types
                .iter()
                .map(|lt| {
                    format!(
                        "select * from (select * from \"{table}\" m where m.local_type = {lt} \
                         and m.sort_seq <= ?1 and m.sort_seq >= ?5 and m.sort_seq <> 0 \
                         and (m.sort_seq, {TIME_SQL}, m.local_id) {cmp} (?1, ?2, ?3){sent} \
                         order by m.sort_seq desc, {TIME_SQL} desc, m.local_id desc limit ?4)"
                    )
                })
                .collect();
            let types = local_types
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!(
                "select * from (select * from \"{table}\" m where m.local_type in ({types}) \
                 and {UNSEQUENCED_SQL} and {TIME_SEQ_SQL} >= ?5 \
                 and ({TIME_SEQ_SQL}, {TIME_SQL}, m.local_id) {cmp} (?1, ?2, ?3){sent} \
                 order by {TIME_SQL} desc, m.local_id desc limit ?4)"
            ));
            let sql = format!(
                "select {} from ({}) m left join Name2Id n on n.rowid = m.real_sender_id",
                MsgRow::columns(Columns::All),
                parts.join(" union all ")
            );
            let page = self.read_rows(
                t,
                &sql,
                &[
                    &pos.sort_seq,
                    &pos.create_time,
                    &pos.local_id,
                    &limit,
                    &floor,
                ],
            )?;
            rows.extend(page);
        }
        rows.sort_by(MsgRow::newest_first);
        if let Ok(limit) = usize::try_from(limit) {
            rows.truncate(limit);
        }
        Ok(rows)
    }

    /// 有 `sort_seq` 的行里最新的 `n` 行的 `sort_seq` 都不小于它：表中第 `n` 大的 `sort_seq`，它不是正数时为
    /// `i64::MIN`。表的行数不到 `n`，或者那一行没有 `sort_seq` 时为 `None`（这时只有完整排序才准确）。
    fn sort_seq_floor(&self, t: &MsgTable, n: i64) -> Result<Option<i64>> {
        let sql = format!(
            "select sort_seq from \"{}\" order by sort_seq desc limit 1 offset ?1",
            t.table
        );
        let rows = self.query(&t.db, &sql, &[&(n - 1)])?;
        let nth = rows.first().and_then(|r| r["sort_seq"].as_i64());
        // 第 n 大的不是正数时，没有 sort_seq（0）的行排在负的前面，也算在了这 n 行里
        Ok(nth.map(|seq| if seq > 0 { seq } else { i64::MIN }))
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "测试用的值已知放得下，或者本来就要回绕"
)]
mod tests {
    use super::*;
    use crate::db::hex;
    use crate::fixture::TestDir;
    use crate::msg::tests::{keyed_account, texts, CIPHER, T0};
    use crate::msg::{table_name_for, Order};
    use crate::sqlcipher::testutil::{encrypt_db, plain_db_with, KEY};
    use proptest::strategy::Strategy;
    use rusqlite::{params, Connection};

    #[test]
    fn newest_pages_are_exact_when_sort_seq_ties_cross_the_page_boundary() {
        let dir = TestDir::new("weflow-msg-ties");
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let table = table_name_for("wxid_bob");
        // 60 行：sort_seq 只有 6 个不同的值（每个 10 行），有的行没有 sort_seq；create_time 不全相同
        let plain = plain_db_with(move |c: &Connection| {
            c.execute_batch("create table Name2Id(user_name text primary key, is_session integer)")
                .unwrap();
            c.execute_batch(&format!(
                "create table \"{table}\"(local_id integer primary key autoincrement, server_id integer, local_type integer, \
                 sort_seq integer, real_sender_id integer, create_time integer, status integer, compress_content, \
                 message_content, source text, packed_info_data blob)"
            ))
            .unwrap();
            c.execute_batch(&format!(
                "create index \"{table}_SORTSEQ\" on \"{table}\"(sort_seq)"
            ))
            .unwrap();
            for i in 0..60i64 {
                let seq: Option<i64> = if i % 13 == 0 {
                    None
                } else {
                    Some((i % 6) * 1000)
                };
                c.execute(
                    &format!("insert into \"{table}\"(local_id, local_type, sort_seq, real_sender_id, create_time, message_content) values (?1, 1, ?2, 1, ?3, ?4)"),
                    params![i + 1, seq, T0 + (i * 7) % 11, format!("m{i}")],
                )
                .unwrap();
            }
        });
        std::fs::write(
            dir.join("message/message_0.db"),
            encrypt_db(&plain, &CIPHER),
        )
        .unwrap();
        let acct = Account::new(dir.path(), &hex(&KEY)).unwrap();
        // 参照：全部的行按键排序后再取这一页。没有 sort_seq（null 或 0）的行按 create_time * 1000 排，
        // 所以在这里是最新的行
        let t = acct.message_tables("wxid_bob").unwrap().remove(0);
        let reference = |limit: i32, offset: i32| -> Vec<String> {
            let sql = Account::select_sql(&t, "");
            let mut rows = acct.read_rows(&t, &sql, &[]).unwrap();
            rows.sort_by_key(|r| std::cmp::Reverse(r.key()));
            let page: Vec<MsgRow> = rows
                .into_iter()
                .skip(offset as usize)
                .take(limit as usize)
                .collect();
            texts(&page)
        };
        assert_eq!(acct.messages("wxid_bob", 0, 0).unwrap().len(), 60);
        for (limit, offset) in [
            (1, 0),
            (5, 0),
            (10, 0),
            (7, 3),
            (10, 10),
            (25, 30),
            (40, 15),
            (50, 5),
            (100, 0),
        ] {
            let page = texts(&acct.messages("wxid_bob", limit, offset).unwrap());
            assert_eq!(
                page,
                reference(limit, offset),
                "limit {limit} offset {offset}"
            );
            assert_eq!(
                page.len(),
                (limit as usize).min(60 - (offset as usize).min(60))
            );
        }

        // 从游标往两个方向翻页，经过相同的键和没有 sort_seq 的行时，列出的顺序也相同
        let all = acct.messages("wxid_bob", 0, 0).unwrap();
        let pos = |row: &MsgRow| {
            let create_time = row.create_time.unwrap();
            MsgPos {
                sort_seq: row
                    .sort_seq
                    .filter(|s| *s != 0)
                    .unwrap_or(create_time * 1000),
                create_time,
                local_id: row.local_id,
                shard: row.shard,
            }
        };
        assert!(all.iter().all(|r| r.pos() == pos(r)));
        let mut back = texts(&acct.messages("wxid_bob", 7, 0).unwrap());
        while back.len() < 60 {
            let last = &all[back.len() - 1];
            let page = acct
                .messages_from("wxid_bob", 7, PageFrom::Before(pos(last)))
                .unwrap();
            assert!(!page.is_empty(), "stuck at {}", back.len());
            back.extend(texts(&page));
        }
        assert_eq!(back, reference(60, 0));
        assert!(acct
            .messages_from("wxid_bob", 7, PageFrom::Before(pos(&all[59])))
            .unwrap()
            .is_empty());
        for at in [1, 9, 30, 59] {
            // 列在第 `at` 行之前的 7 行
            let page = acct
                .messages_from("wxid_bob", 7, PageFrom::After(pos(&all[at])))
                .unwrap();
            let from = at.saturating_sub(7);
            assert_eq!(
                texts(&page),
                reference((at - from) as i32, from as i32),
                "after row {at}"
            );
        }
        assert_eq!(MsgPos::parse(&pos(&all[3]).token()), Some(pos(&all[3])));
        assert_eq!(MsgPos::parse("1.2.3"), None);
        assert_eq!(MsgPos::parse("1.2.3.4.5"), None);
    }

    /// 没有 `sort_seq` 的行按 `create_time` 排，损坏的时间换算成毫秒会溢出：按偏移、按位置和按类型的页，
    /// 仍与读出全部的行再排序相同，不重不漏（#1596）。
    #[test]
    fn pages_are_exact_when_the_send_time_does_not_fit_in_milliseconds() {
        let row = |id: i64, seq: &str, create: i64| (id, seq.to_string(), create.to_string());
        let shard = vec![
            row(1, "null", i64::MAX),
            row(2, "0", i64::MAX / 2),
            row(3, "null", i64::MIN + 1),
            row(4, "0", i64::MIN / 2),
            row(5, "null", T0),
            row(6, &(T0 * 1000 + 1).to_string(), T0),
        ];
        // 第二个数据库里有键相同的行
        let (_dir, acct) = keyed_account("overflow", &[shard.clone(), shard]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        let every = acct.newest_rows(&tables, 0, 0).unwrap();
        let contents = |rows: &[MsgRow]| rows.iter().map(|r| r.content.clone()).collect::<Vec<_>>();
        assert_eq!(
            contents(&every),
            ["0:1", "1:1", "0:2", "1:2", "0:6", "1:6", "0:5", "1:5", "0:4", "1:4", "0:3", "1:3"]
        );
        for limit in 0..4 {
            for offset in 0..=12 {
                assert_eq!(
                    acct.messages("wxid_bob", limit as i32, offset as i32)
                        .unwrap(),
                    acct.newest_rows(&tables, offset, limit).unwrap(),
                    "limit {limit} offset {offset}"
                );
            }
        }
        for (at, r) in every.iter().enumerate() {
            let page = |from| acct.messages_from("wxid_bob", 0, from).unwrap();
            assert_eq!(
                page(PageFrom::Before(r.pos()))[..],
                every[at + 1..],
                "before {at}"
            );
            assert_eq!(
                page(PageFrom::After(r.pos()))[..],
                every[..at],
                "after {at}"
            );
            let typed = |ties| {
                acct.typed_before(&tables, &[1], Some((r.pos(), ties)), (0, 0), None, -1)
                    .unwrap()
            };
            let first = |ties| every.partition_point(|e| (e.key(), ties) > (r.key(), false));
            assert_eq!(typed(Ties::None)[..], every[first(true)..], "typed {at}");
            assert_eq!(
                typed(Ties::All)[..],
                every[first(false)..],
                "typed with ties {at}"
            );
        }
    }

    /// 发送时间缺失（null）或不是整数的行按 0 排：最新的一页、按偏移的页、从某条消息翻的页和按类型的页都列出它们，
    /// 顺序与读出全部的行再排序相同，`sort_seq` 相同的和没有 `sort_seq` 的都一样（#1633）。
    #[test]
    fn every_page_lists_the_rows_without_a_send_time_where_the_chat_has_them() {
        let row = |id: i64, seq: &str, create: &str| (id, seq.to_string(), create.to_string());
        let first = vec![
            row(1, "null", "null"),
            row(2, "0", "null"),
            row(3, "null", "-5"),
            row(4, "null", "5"),
            row(5, "null", "'x'"),
            row(6, "7000", "null"),
            row(7, "7000", "7"),
            row(8, "7000", "-7"),
            row(9, "7000", "1.5"),
            row(10, "-3000", "null"),
        ];
        // 第二个数据库里有键相同的行
        let second = vec![
            row(1, "null", "null"),
            row(6, "7000", "null"),
            row(7, "null", "7"),
            row(11, "-3000", "-1"),
        ];
        let (_dir, acct) = keyed_account("no-time", &[first, second]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        let every = acct.newest_rows(&tables, 0, 0).unwrap();
        let mut sorted = every.clone();
        sorted.sort_by(MsgRow::newest_first);
        assert_eq!((every.len(), &every), (14, &sorted));
        let typed = |before: Option<(MsgPos, Ties)>, floor, limit| {
            acct.typed_before(&tables, &[3, 1], before, (0, 0), floor, limit)
                .unwrap()
        };
        for limit in 0..=every.len() {
            for offset in 0..=every.len() {
                let end = if limit == 0 {
                    every.len()
                } else {
                    every.len().min(offset + limit)
                };
                for page in [
                    acct.messages("wxid_bob", limit as i32, offset as i32)
                        .unwrap(),
                    acct.newest_rows(&tables, offset, limit).unwrap(),
                ] {
                    assert_eq!(page, every[offset..end], "limit {limit} offset {offset}");
                }
            }
            if limit > 0 {
                assert_eq!(
                    typed(None, None, limit as i64),
                    every[..limit],
                    "limit {limit}"
                );
            }
        }
        for (at, r) in every.iter().enumerate() {
            let page = |limit, from| acct.messages_from("wxid_bob", limit, from).unwrap();
            for limit in 0..=every.len() {
                let wanted = |len: usize| if limit == 0 { len } else { len.min(limit) };
                let older = &every[at + 1..];
                assert_eq!(
                    page(limit as i32, PageFrom::Before(r.pos())),
                    older[..wanted(older.len())],
                    "{limit} before {at}"
                );
                assert_eq!(
                    page(limit as i32, PageFrom::After(r.pos())),
                    every[at - wanted(at)..at],
                    "{limit} after {at}"
                );
            }
            let first = |ties| every.partition_point(|e| (e.key(), ties) > (r.key(), false));
            assert_eq!(
                typed(Some((r.pos(), Ties::None)), None, -1),
                every[first(true)..],
                "{at}"
            );
            assert_eq!(
                typed(Some((r.pos(), Ties::All)), None, -1),
                every[first(false)..],
                "{at}"
            );
            let floor = r.key().0;
            let down_to = every.partition_point(|e| e.key().0 >= floor);
            assert_eq!(
                typed(None, Some(floor), -1),
                every[..down_to],
                "down to {at}"
            );
        }
    }

    /// 会话里有 `sort_seq` 存成其他类型的行时，从任意一条消息（包括这样的行）翻页照样读得出来：不限条数时，
    /// 别的行按聊天窗口的顺序列出，不重不漏（#1645）。
    #[test]
    fn rows_with_an_odd_sort_seq_do_not_disturb_the_others() {
        for (tag, odd) in [
            ("real", "2500.5"),
            ("negative-real", "-2500.5"),
            ("text", "'x'"),
            ("blob", "x'31'"),
        ] {
            let mut rows: Vec<(i64, String, String)> = (1..=6)
                .map(|i| (i, (i * 1000).to_string(), i.to_string()))
                .collect();
            rows.push((7, "null".to_string(), "4".to_string()));
            // 按发送时间排在最新的、中间的和最旧的
            for (id, time) in [(8, 9), (9, 3), (10, 0)] {
                rows.push((id, odd.to_string(), time.to_string()));
            }
            let (_dir, acct) = keyed_account(&format!("odd-seq-{tag}"), &[rows]);
            let tables = acct.message_tables("wxid_bob").unwrap();
            let plain = |rows: &[MsgRow]| {
                let plain = rows.iter().filter(|r| r.local_id < 8);
                plain.map(MsgRow::key).collect::<Vec<_>>()
            };
            let every = acct.newest_rows(&tables, 0, 0).unwrap();
            assert_eq!(every.len(), 10, "{tag}");
            let listed = plain(&every);
            assert_eq!(listed.len(), 7, "{tag}");
            for r in &every {
                let at = listed.partition_point(|k| *k > r.key());
                let after = listed.partition_point(|k| *k >= r.key());
                for limit in 0..=10 {
                    let older = acct
                        .messages_from("wxid_bob", limit, PageFrom::Before(r.pos()))
                        .unwrap();
                    let newer = acct
                        .messages_from("wxid_bob", limit, PageFrom::After(r.pos()))
                        .unwrap();
                    let (older, newer) = (plain(&older), plain(&newer));
                    if limit == 0 {
                        assert_eq!(older, listed[after..], "{tag} before {}", r.local_id);
                        assert_eq!(newer, listed[..at], "{tag} after {}", r.local_id);
                    }
                    // 有条数的页里，存成其他类型的行会占去别的行的位置，列出的别的行仍在这一侧，顺序不变
                    for (page, side) in [(older, &listed[after..]), (newer, &listed[..at])] {
                        assert!(page.windows(2).all(|w| w[0] > w[1]), "{tag} {limit}");
                        assert!(page.iter().all(|k| side.contains(k)), "{tag} {limit}");
                    }
                }
                let typed = acct
                    .typed_before(&tables, &[1], Some((r.pos(), Ties::None)), (0, 0), None, -1)
                    .unwrap();
                assert_eq!(plain(&typed), listed[after..], "{tag} {}", r.local_id);
            }
        }
    }

    /// 给了时间范围的任何一端，发送时间缺失、为负或不是整数的消息都不列出：按类型的页与游标相同
    /// （#1534、#1633、#1645）。
    #[test]
    fn a_range_with_one_end_leaves_out_the_messages_without_a_usable_time() {
        let row = |id: i64, seq: &str, create: &str| (id, seq.to_string(), create.to_string());
        let shard = vec![
            row(1, "5000", "5"),
            row(2, "null", "null"),
            row(3, "9000", "null"),
            row(4, "null", "-4"),
            row(5, "8000", "-8"),
            row(6, "null", "0"),
            row(7, "0", "7"),
            row(8, "6500", "'x'"),
            row(9, "6000", "5.5"),
            row(10, "null", "x'36'"),
        ];
        let (_dir, acct) = keyed_account("one-end", &[shard]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        let ids = |rows: &[MsgRow]| rows.iter().map(|r| r.local_id).collect::<Vec<_>>();
        for ((begin, end), want) in [
            ((0, 0), &[3, 5, 7, 8, 9, 1, 10, 6, 2, 4][..]),
            ((-9, -9), &[3, 5, 7, 8, 9, 1, 10, 6, 2, 4]),
            ((0, 6), &[1, 6]),
            ((-9, 6), &[1, 6]),
            ((0, 100), &[7, 1, 6]),
            ((1, 0), &[7, 1]),
            ((1, -9), &[7, 1]),
            ((6, 7), &[7]),
        ] {
            let typed = acct
                .typed_before(&tables, &[1], None, (begin, end), None, -1)
                .unwrap();
            assert_eq!(ids(&typed), want, "{begin} to {end}");
            let cursor = acct
                .open_message_cursor(
                    "wxid_bob",
                    50,
                    Order::NewestFirst,
                    begin as i32,
                    end as i32,
                    Columns::All,
                )
                .unwrap();
            assert_eq!(cursor.page(0).unwrap(), typed, "{begin} to {end}");
        }
        let since = |time| {
            ids(&acct
                .messages_where("wxid_bob", time, "1", 50, None)
                .unwrap()
                .found)
        };
        assert_eq!(since(0), [6, 1, 7]);
        assert_eq!(since(6), [7]);
    }

    /// `sort_seq` 为负的行，以及没有 `sort_seq`、发送时间为负的行：不限最早的位置时，按类型的页全部列出它们，
    /// 顺序与聊天窗口的相同；限定了位置时（0 和负的也算）只列出不早于它的（#1599）。
    #[test]
    fn typed_pages_list_the_rows_before_the_epoch_unless_a_floor_leaves_them_out() {
        let row = |id: i64, seq: &str, create: i64| (id, seq.to_string(), create.to_string());
        let first = vec![
            row(1, &(T0 * 1000).to_string(), T0),
            row(2, "-5", T0 + 1),
            row(3, "null", -7),
            row(4, "0", -8),
            row(5, "null", 0),
            row(6, "-7000", -7),
            row(7, "-9000", 3),
        ];
        let second = vec![row(8, "0", -6), row(9, "-6000", -6), row(10, "null", T0)];
        let (_dir, acct) = keyed_account("typed-negative", &[first, second]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        let every = acct.newest_rows(&tables, 0, 0).unwrap();
        assert_eq!(
            every.iter().map(|r| r.local_id).collect::<Vec<_>>(),
            [10, 1, 5, 2, 9, 8, 6, 3, 4, 7]
        );
        let typed = |before: Option<MsgPos>, floor, limit| {
            let before = before.map(|pos| (pos, Ties::None));
            acct.typed_before(&tables, &[3, 1], before, (0, 0), floor, limit)
                .unwrap()
        };
        assert_eq!(typed(None, None, -1), every);
        for (at, r) in every.iter().enumerate() {
            assert_eq!(
                typed(Some(r.pos()), None, -1),
                acct.messages_from("wxid_bob", 0, PageFrom::Before(r.pos()))
                    .unwrap(),
                "before {at}"
            );
            assert_eq!(
                typed(None, Some(r.key().0), -1),
                every
                    .iter()
                    .filter(|e| e.key().0 >= r.key().0)
                    .cloned()
                    .collect::<Vec<_>>(),
                "down to {at}"
            );
        }
        for limit in 1..=10 {
            assert_eq!(typed(None, None, limit as i64)[..], every[..limit]);
        }
        assert_eq!(typed(None, Some(0), -1)[..], every[..3]);
    }

    /// 最新的一页里既有 `sort_seq` 为负的行、又有没有 `sort_seq` 而发送时间更早的行时，也是读出全部的行再排序的开头：
    /// 按 `sort_seq` 索引限定的范围不漏掉负的（#1599）。
    #[test]
    fn the_newest_page_keeps_rows_with_a_negative_sort_seq() {
        let row = |id: i64, seq: &str, create: i64| (id, seq.to_string(), create.to_string());
        let shard = vec![
            row(1, "5", 1),
            row(2, "0", -100),
            row(3, "null", -101),
            row(4, "0", -102),
            row(5, "-5", 2),
            row(6, "-6", 3),
        ];
        let (_dir, acct) = keyed_account("negative-newest", &[shard]);
        let every = acct.messages("wxid_bob", 0, 0).unwrap();
        assert_eq!(
            every.iter().map(|r| r.local_id).collect::<Vec<_>>(),
            [1, 5, 6, 2, 3, 4]
        );
        for limit in 1..=7 {
            assert_eq!(
                acct.messages("wxid_bob", limit as i32, 0).unwrap()[..],
                every[..limit.min(6)],
                "limit {limit}"
            );
        }
    }

    #[test]
    fn offset_pages_are_the_pages_of_reading_every_row() {
        // 同一张表内相同的 sort_seq、没有 sort_seq 的行（null 或 0）、负的 sort_seq，
        // 以及第二个数据库中键与第一个数据库完全相同的行
        let row = |i: i64, salt: i64| -> (i64, String, String) {
            let seq = match i {
                _ if i % 9 == 0 => "null".to_string(),
                _ if i % 11 == 0 => "0".to_string(),
                _ if i % 7 == 0 => "-5".to_string(),
                _ => (T0 * 1000 + (i * salt) % 8 * 1000).to_string(),
            };
            (i, seq, (T0 + (i * 5) % 13).to_string())
        };
        let first: Vec<_> = (1..=40).map(|i| row(i, 1)).collect();
        let second: Vec<_> = (1..=30)
            .map(|i| if i <= 10 { row(i, 1) } else { row(i, 3) })
            .collect();
        let (_dir, acct) = keyed_account("offset", &[first, second]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        assert_eq!(tables.len(), 2);
        for limit in [0, 1, 3, 7, 50] {
            for offset in 0..=72 {
                if offset > 0 {
                    assert!(
                        !matches!(
                            acct.offset_position(&tables, offset, limit).unwrap(),
                            OffsetPosition::Unusual
                        ),
                        "limit {limit} offset {offset}"
                    );
                }
                assert_eq!(
                    acct.messages("wxid_bob", limit as i32, offset as i32)
                        .unwrap(),
                    acct.newest_rows(&tables, offset, limit).unwrap(),
                    "limit {limit} offset {offset}"
                );
            }
        }
    }

    #[test]
    fn offset_pages_over_keys_of_other_types_read_every_row() {
        for (tag, seq, create) in [
            ("numeric-text", "'1.5'", "1"),
            ("real", "1.5", "1"),
            ("text", "'x'", "1"),
            ("blob", "x'31'", "1"),
            ("null-time", "1000", "null"),
        ] {
            let mut rows: Vec<(i64, String, String)> = (1..=6)
                .map(|i| (i, (i * 1000).to_string(), i.to_string()))
                .collect();
            rows.push((7, seq.to_string(), create.to_string()));
            let (_dir, acct) = keyed_account(&format!("unusual-{tag}"), &[rows]);
            let tables = acct.message_tables("wxid_bob").unwrap();
            // 缺失的时间算作 0，不妨碍按排序键找出页的起点
            assert_eq!(
                matches!(
                    acct.offset_position(&tables, 3, 0).unwrap(),
                    OffsetPosition::Unusual
                ),
                tag != "null-time",
                "{tag}"
            );
            for offset in 1..=8 {
                assert_eq!(
                    acct.messages("wxid_bob", 2, offset as i32).unwrap(),
                    acct.newest_rows(&tables, offset, 2).unwrap(),
                    "{tag} offset {offset}"
                );
            }
        }
    }

    /// 页的边界上两行的排序位置相同，其中一行的 `sort_seq` 存成了实数（与另一行的整数相等）：
    /// 只有读出整个键的那一步看得到这个实数，而它与 SQLite 的排序不一定一致，所以这一页改为逐行读取，
    /// 结果与读出全部的行再排序相同。
    #[test]
    fn a_page_ending_on_a_key_also_stored_as_a_real_reads_every_row() {
        let mut rows: Vec<(i64, String, String)> = (1..=6)
            .map(|i| (i, (i * 1000).to_string(), i.to_string()))
            .collect();
        // 相同的值在 `sort_seq` 索引中按 rowid 排列：倒着读索引时 rowid 0 排在整数的那一行之后，
        // 只读排名的那一步读不到它
        rows.push((0, "3000.0".to_string(), "3".to_string()));
        let (_dir, acct) = keyed_account("real-tie", &[rows]);
        let tables = acct.message_tables("wxid_bob").unwrap();
        assert!(matches!(
            acct.offset_position(&tables, 3, 1).unwrap(),
            OffsetPosition::Unusual
        ));
        for offset in 0..=8 {
            assert_eq!(
                acct.messages("wxid_bob", 1, offset).unwrap(),
                acct.newest_rows(&tables, offset as usize, 1).unwrap(),
                "offset {offset}"
            );
        }
    }

    /// 给 [`keyed_account`] 的一个数据库的行：发送时间在 `T0` 之后的 10 秒内，`sort_seq` 是毫秒的发送时间前后两秒以内
    /// （真实账号上见过相差一两秒的），也有没有 `sort_seq` 的行（null 或 0）；每个数据库的本地 ID 都从 1 开始。
    fn jittered_rows() -> impl Strategy<Value = Vec<(i64, String, String)>> {
        use proptest::prelude::*;
        prop::collection::vec((0u8..8, 0i64..10, -2000i64..=2000), 0..25).prop_map(|cells| {
            (1i64..)
                .zip(cells)
                .map(|(id, (kind, time, jitter))| {
                    let create = T0 + time;
                    let seq = match kind {
                        0 => "null".to_string(),
                        1 => "0".to_string(),
                        _ => (create * 1000 + jitter).to_string(),
                    };
                    (id, seq, create.to_string())
                })
                .collect()
        })
    }

    /// 给 [`keyed_account`] 的一个数据库的行：`sort_seq` 有相同的、缺失的（null 或 0）、负的和正的，
    /// `create_time` 也有相同的、缺失的、0 和负的；每个数据库的本地 ID 都从 1 开始，所以彼此重复。
    fn shard_rows() -> impl Strategy<Value = Vec<(i64, String, String)>> {
        use proptest::prelude::*;
        let cell = (0u8..10, 0i64..6, 0i64..9, 0u8..10);
        prop::collection::vec(cell, 0..30).prop_map(|cells| {
            (1i64..)
                .zip(cells)
                .map(|(id, (kind, seq, time, when))| {
                    let create = match when {
                        0 => "null".to_string(),
                        // 早于纪元的行，有 sort_seq 的和没有的排序键也有相同的
                        1 | 2 => (time - 8).to_string(),
                        _ => (T0 + time).to_string(),
                    };
                    let seq = match kind {
                        0 => "null".to_string(),
                        1 => "0".to_string(),
                        2 => ((seq - 6) * 1000).to_string(),
                        _ => (T0 * 1000 + seq * 1000).to_string(),
                    };
                    (id, seq, create)
                })
                .collect()
        })
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(24))]

        /// 任意偏移的任意一页，以及游标读出的每一批，都与读出全部的行再排序得到的结果相同（#502）。
        #[test]
        fn any_page_is_the_page_of_reading_every_row(
            shards in proptest::collection::vec(shard_rows(), 1..=3),
            pages in proptest::collection::vec((0usize..100, 0usize..25), 1..6),
            batch in 1i32..40,
        ) {
            let (_dir, acct) = keyed_account("any-page", &shards);
            let tables = acct.message_tables("wxid_bob").unwrap();
            let every = acct.newest_rows(&tables, 0, 0).unwrap();
            proptest::prop_assert_eq!(every.len(), shards.iter().map(Vec::len).sum::<usize>());
            for (offset, limit) in pages {
                let from = offset.min(every.len());
                let to = if limit == 0 { every.len() } else { (from + limit).min(every.len()) };
                for page in [
                    acct.messages("wxid_bob", limit as i32, offset as i32).unwrap(),
                    acct.newest_rows(&tables, offset, limit).unwrap(),
                ] {
                    proptest::prop_assert_eq!(
                        &page[..],
                        &every[from..to],
                        "offset {} limit {}",
                        offset,
                        limit
                    );
                }
            }
            let cursor = acct.open_message_cursor("wxid_bob", batch, Order::NewestFirst, 0, 0, Columns::All).unwrap();
            let mut read = Vec::new();
            for rows in cursor.into_batches() {
                read.extend(rows.unwrap());
            }
            proptest::prop_assert_eq!(read, every);
        }
    }

    /// 时间范围的一端，秒；0 和负数表示不限。
    fn range_end() -> impl Strategy<Value = i64> {
        proptest::prop_oneof![4 => T0..T0 + 10, 3 => proptest::strategy::Just(0), 1 => -9i64..10]
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(16))]

        /// 任何时刻（[`MsgPos::at_time`]）都把会话的消息分成两段：`Before` 这一刻的页是排在它之前的全部消息，
        /// `After` 的页是排在它之后的全部消息，两段接起来正是全部消息；从这一刻往新的方向一页一页地翻，
        /// 每条更新的消息恰好经过一次（#242）。
        #[test]
        fn any_moment_splits_the_messages_into_the_pages_before_and_after_it(
            shards in proptest::collection::vec(jittered_rows(), 1..=3),
            moment in -1i64..12,
            limit in 1i32..6,
        ) {
            let (_dir, acct) = keyed_account("at-time", &shards);
            let tables = acct.message_tables("wxid_bob").unwrap();
            let every = acct.newest_rows(&tables, 0, 0).unwrap();
            let at = MsgPos::at_time(T0 + moment);
            let (newer, older): (Vec<MsgRow>, Vec<MsgRow>) =
                every.iter().cloned().partition(|r| r.key() > at.key());
            let all = |from| acct.messages_from("wxid_bob", 0, from).unwrap();
            proptest::prop_assert_eq!(&all(PageFrom::After(at)), &newer);
            proptest::prop_assert_eq!(all(PageFrom::Before(at)), older);
            let mut walked: Vec<MsgRow> = Vec::new();
            let mut from = at;
            loop {
                let page = acct
                    .messages_from("wxid_bob", limit, PageFrom::After(from))
                    .unwrap();
                // 页里最新的在前：下一页从这一页最新的那条往后翻
                let Some(newest) = page.first() else { break };
                from = newest.pos();
                walked = page.into_iter().chain(walked).collect();
            }
            proptest::prop_assert_eq!(walked, newer);
        }

        /// 任意一条消息前后的页：不限条数时，`Before` 是列在它后面的全部，`After` 是列在它前面的全部；
        /// 从它往两个方向一页一页地翻，加上它自己正是全部消息，不重不漏，几个数据库中键相同的消息也一样。
        #[test]
        fn any_message_is_between_the_pages_walked_both_ways(
            shards in proptest::collection::vec(shard_rows(), 1..=3),
            at in proptest::num::usize::ANY,
            limit in 1i32..9,
        ) {
            let (_dir, acct) = keyed_account("both-ways", &shards);
            let tables = acct.message_tables("wxid_bob").unwrap();
            let every = acct.newest_rows(&tables, 0, 0).unwrap();
            proptest::prop_assume!(!every.is_empty());
            let at = at % every.len();
            let page = |limit, from| acct.messages_from("wxid_bob", limit, from).unwrap();
            let pos = every[at].pos();
            proptest::prop_assert_eq!(&page(0, PageFrom::Before(pos))[..], &every[at + 1..]);
            proptest::prop_assert_eq!(&page(0, PageFrom::After(pos))[..], &every[..at]);
            let mut older: Vec<MsgRow> = Vec::new();
            let mut newer: Vec<MsgRow> = Vec::new();
            loop {
                let from = older.last().map_or(pos, MsgRow::pos);
                let read = page(limit, PageFrom::Before(from));
                proptest::prop_assert!(read.len() <= limit as usize);
                if read.is_empty() {
                    break;
                }
                older.extend(read);
            }
            loop {
                let from = newer.first().map_or(pos, MsgRow::pos);
                let read = page(limit, PageFrom::After(from));
                proptest::prop_assert!(read.len() <= limit as usize);
                if read.is_empty() {
                    break;
                }
                newer = read.into_iter().chain(newer).collect();
            }
            newer.push(every[at].clone());
            newer.extend(older);
            proptest::prop_assert_eq!(newer, every);
        }

        /// 按类型、时间范围和最早的位置筛选的任意一页，正是全部消息中符合的那些的前几条；一页一页地往前翻，
        /// 每个排序位置恰好经过一次（几个数据库中键相同的是同一条消息）。
        #[test]
        fn any_typed_page_is_the_start_of_the_messages_it_asks_for(
            shards in proptest::collection::vec(
                proptest::prop_oneof![jittered_rows(), shard_rows()],
                1..=3,
            ),
            range in (range_end(), range_end()),
            floor in proptest::option::of(proptest::prop_oneof![
                3 => (T0..T0 + 10).prop_map(|t| t * 1000),
                1 => -8000i64..=0,
            ]),
            limit in 1i64..9,
        ) {
            let (_dir, acct) = keyed_account("typed", &shards);
            let tables = acct.message_tables("wxid_bob").unwrap();
            let (begin, end) = range;
            let mut want = acct.newest_rows(&tables, 0, 0).unwrap();
            want.retain(|r| {
                // 给了任何一端，发送时间缺失或为负的都不列出
                let sent = r.create_time.filter(|&t| t >= 0);
                (begin <= 0 && end <= 0) || sent.is_some_and(|t| t >= begin && (end <= 0 || t <= end))
            });
            let cursor = acct
                .open_message_cursor("wxid_bob", 9, Order::NewestFirst, begin as i32, end as i32, Columns::All)
                .unwrap();
            let batches: Vec<Vec<MsgRow>> = cursor.into_batches().map(|rows| rows.unwrap()).collect();
            proptest::prop_assert_eq!(&batches.concat(), &want);
            want.retain(|r| floor.is_none_or(|floor| r.key().0 >= floor));
            let typed = |types: &[i64], before, limit| {
                acct.typed_before(&tables, types, before, (begin, end), floor, limit).unwrap()
            };
            // 这个账号的消息都是文字
            proptest::prop_assert_eq!(&typed(&[3, 1], None, -1), &want);
            proptest::prop_assert!(typed(&[3], None, -1).is_empty() && typed(&[], None, -1).is_empty());
            let first = typed(&[1], None, limit);
            proptest::prop_assert_eq!(&first[..], &want[..want.len().min(limit as usize)]);
            let mut walked: Vec<(i64, i64, i64)> = Vec::new();
            let mut before = None;
            loop {
                let read = typed(&[1], before, limit);
                let Some(last) = read.last() else { break };
                before = Some((last.pos(), Ties::None));
                walked.extend(read.iter().map(MsgRow::key));
            }
            walked.dedup();
            let mut places: Vec<_> = want.iter().map(MsgRow::key).collect();
            places.dedup();
            proptest::prop_assert_eq!(walked, places);
            // 排在它后面的会话里，键相同的行也在它之后
            if let Some(row) = want.first() {
                proptest::prop_assert_eq!(&typed(&[1], Some((row.pos(), Ties::All)), -1), &want);
            }
        }
    }
}
