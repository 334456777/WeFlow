//! 会话消息的游标（[`MessageCursor`]）：游标的键（从行或 `sort_seq` 索引读取）和游标的分页。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard};

use anyhow::{anyhow, Context, Result};

use super::SenderFilter;
use super::KEYS_CHANGED;
use super::{int, sort_keys, Gaps, Key, MsgTable, Order, Readable, Shards};
use crate::db::Account;
use crate::msg_row::{range_sql, sort_key, Columns, MsgRow};

/// 已经发现 `create_time` 不等于 `sort_seq / 1000` 的表：导出游标从表的行读取它们的键。
static EXACT_KEY_TABLES: LazyLock<Mutex<HashSet<(PathBuf, String)>>> =
    LazyLock::new(Mutex::default);

/// 游标列出哪些消息，以及怎样读取它们的键。
enum CursorKeys<'a> {
    /// 全部消息，键从行读取；缺少要用的表或列的消息库怎么办。
    All(Gaps),
    /// 部分发送者的消息（见 [`Account::open_message_cursor_for_senders`]）。
    Senders(SenderFilter<'a>),
    /// 全部消息，键从 `sort_seq` 索引读取（见 [`Account::open_export_cursor`]）。
    Export,
}

#[cfg(test)]
thread_local! {
    /// 这个线程读取了全部键的表的个数（[`Account::table_keys`]）。
    static TABLE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn exact_key_table(t: &MsgTable) -> bool {
    EXACT_KEY_TABLES
        .lock()
        .is_ok_and(|set| set.contains(&(t.db.clone(), t.table.clone())))
}

/// 会话消息的游标：打开时列出范围内的全部消息，内存中只保存它们的排序键，读某一批时才读出行。
///
/// 排序键归游标所有，游标离开作用域时（包括中途返回、提前跳出循环和 panic）随它释放，不需要另外关闭。
///
/// 依次读用 [`next_batch`](Self::next_batch) 或 [`into_batches`](Self::into_batches)；
/// 几个线程同时读时共享游标的引用，用 [`page`](Self::page)。
#[must_use = "a cursor reads nothing until its batches are read"]
pub struct MessageCursor<'a> {
    account: &'a Account,
    tables: Vec<MsgTable>,
    listed: Mutex<Listed>,
    /// 下一次 [`next_batch`](Self::next_batch) 从第几条消息读起。
    pos: usize,
    batch: usize,
    /// 游标的页读取的列。
    columns: Columns,
    range: (i64, i64),
    order: Order,
    /// 缺少要用的表或列的消息库怎么办。
    gaps: Gaps,
    /// 从行重新读取键（[`rekey`](Self::rekey)）期间持有：几个线程的页同时发现同一张表的键不对时，
    /// 等待同一次扫描，而不是各自扫描整张表。
    rekeying: Mutex<()>,
    /// 测试用它的弱引用判断游标是否已经释放。
    #[cfg(test)]
    alive: std::sync::Arc<()>,
}

/// 游标列出的消息；重新读取某张表的键（[`MessageCursor::rekey`]）、跳过某张表（[`MessageCursor::leave_out`]）时改写。
struct Listed {
    keys: Vec<Key>,
    /// 每张表一项：它的键是否来自 `sort_seq` 索引（[`Account::open_export_cursor`]），还要与读到的行核对。
    derived: Vec<bool>,
    /// 跳过的消息库的分片号。
    skipped: BTreeSet<u32>,
}

/// 游标的一批在读取之前的样子，以及它在游标中的位置。
struct Batch {
    keys: Vec<Key>,
    /// 取这批键时的 [`Listed::derived`]。
    derived: Vec<bool>,
    /// 这一批之后的消息从第几条开始。
    end: usize,
    /// 这一批之后还有没有消息。
    more: bool,
}

/// 按一批键读出的行。
struct Fetched {
    /// 按键的顺序。
    rows: Vec<MsgRow>,
    /// 键来自 `sort_seq` 索引（[`Listed::derived`]）、且有某一行的键与列出它时的键不同的表。
    mismatched: Vec<usize>,
    /// 缺少要用的表或列、要跳过的表，它们的行不在 `rows` 中。
    lacking: Vec<usize>,
}

/// 只显示游标的大小和位置，不显示表名和键。
impl std::fmt::Debug for MessageCursor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageCursor")
            .field("tables", &self.tables.len())
            .field("pos", &self.pos)
            .field("batch", &self.batch)
            .field("columns", &self.columns)
            .field("range", &self.range)
            .field("order", &self.order)
            .field("gaps", &self.gaps)
            .finish_non_exhaustive()
    }
}

impl Account {
    /// 打开一个游标，范围是 `[begin, end]`（秒；`0` 表示不限），它的页读取 `columns`。内存中只保存排序键。
    ///
    /// 没有时间范围（两端都不限）时列出会话的每一条消息，`create_time` 缺失或是负数的也在内（#1534、#1599）；
    /// 有时间范围时不知道它们在不在范围内，不列出。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn open_message_cursor(
        &self,
        session_id: &str,
        batch: i32,
        order: Order,
        begin: i32,
        end: i32,
        columns: Columns,
    ) -> Result<MessageCursor<'_>> {
        self.open_cursor(
            session_id,
            batch,
            order,
            (begin, end),
            columns,
            CursorKeys::All(Gaps::Fail),
        )
    }

    /// 同 [`open_message_cursor`](Self::open_message_cursor)，跳过缺少要用的表或列的消息库（[`Gaps::Skip`]）：
    /// 依次读出的消息与没有这些库的账号的相同（最后可能多一批空的），跳过了哪些见 [`MessageCursor::skipped`]。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn open_readable_cursor(
        &self,
        session_id: &str,
        batch: i32,
        order: Order,
        begin: i32,
        end: i32,
        columns: Columns,
    ) -> Result<MessageCursor<'_>> {
        self.open_cursor(
            session_id,
            batch,
            order,
            (begin, end),
            columns,
            CursorKeys::All(Gaps::Skip),
        )
    }

    /// 导出用的游标：最早的在前，读取除 `source` 以外的整行，导出用不到 `source`。
    ///
    /// 列出的消息和分页方式与 [`open_message_cursor`](Self::open_message_cursor) 相同。没有时间范围时，收集键只读
    /// `sort_seq` 索引，不读表的每一行，并把 `create_time` 当作 `sort_seq / 1000`，因为微信的 `sort_seq` 就是毫秒的
    /// `create_time` 加一个计数。读到的每一页都用行核对这一点：某张表不符合时，从表的行重新读取它的键，
    /// 并记住这张表留给之后的导出；重读改变了分页时，[`KEYS_CHANGED`] 通知导出从头开始（#39）。
    /// 有时间范围的游标读取准确的 `create_time` 作键：由索引推出的时间可能把范围内的行整个排除在外，
    /// 读到的页里就没有它，也就发现不了它的键不对。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn open_export_cursor(
        &self,
        session_id: &str,
        batch: i32,
        begin: i32,
        end: i32,
    ) -> Result<MessageCursor<'_>> {
        self.open_cursor(
            session_id,
            batch,
            Order::OldestFirst,
            (begin, end),
            Columns::NoSource,
            CursorKeys::Export,
        )
    }

    /// 与 `range` = `(begin, end)` 的 [`open_message_cursor`](Self::open_message_cursor) 相同，但只列出发送者被
    /// `senders.0` 接受的消息（`senders.1` 为真时再加上账号所有者自己的消息）。
    /// 发送者无法从 `Name2Id` 查出的消息总是保留，让按文字开头的前缀判断发送者的调用方仍能看到它们。
    /// 这样按成员扫描大群时只读这个成员的行。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn open_message_cursor_for_senders(
        &self,
        session_id: &str,
        batch: i32,
        order: Order,
        range: (i32, i32),
        columns: Columns,
        senders: SenderFilter<'_>,
    ) -> Result<MessageCursor<'_>> {
        self.open_cursor(
            session_id,
            batch,
            order,
            range,
            columns,
            CursorKeys::Senders(senders),
        )
    }

    fn open_cursor(
        &self,
        session_id: &str,
        batch: i32,
        order: Order,
        (begin, end): (i32, i32),
        columns: Columns,
        listed: CursorKeys<'_>,
    ) -> Result<MessageCursor<'_>> {
        let (senders, derive, gaps) = match listed {
            CursorKeys::All(gaps) => (None, false, gaps),
            CursorKeys::Senders(s) => (Some(s), false, Gaps::Fail),
            CursorKeys::Export => (None, true, Gaps::Fail),
        };
        let mut shards = Shards::new(gaps);
        let tables = self.tables_of_session(session_id, &mut shards)?;
        let (begin, end) = (i64::from(begin.max(0)), i64::from(end.max(0)));
        let mut keys: Vec<Key> = Vec::new();
        let mut derived: Vec<bool> = Vec::with_capacity(tables.len());
        let range = (begin, end);
        for (idx, t) in tables.iter().enumerate() {
            if derive && range == (0, 0) && !exact_key_table(t) {
                keys.extend(self.index_keys(t, idx)?);
                derived.push(true);
                continue;
            }
            derived.push(false);
            let who = match senders {
                None => String::new(),
                Some((ok, include_mine)) => {
                    let names =
                        self.query(&t.db, "select rowid as id, user_name from Name2Id", &[])?;
                    let wanted: Vec<String> = names
                        .iter()
                        .filter(|r| {
                            let name = r["user_name"].as_str().unwrap_or("");
                            ok(name) || (include_mine && self.is_me(name))
                        })
                        .map(|r| int(r, "id").to_string())
                        .collect();
                    let known = if wanted.is_empty() {
                        String::new()
                    } else {
                        format!("real_sender_id in ({}) or ", wanted.join(","))
                    };
                    // `Name2Id` 里没有的发送者之后由内容判断，所以也保留。
                    // 每一项都能由 SQLite 从发送者索引（微信的 `<table>_SENDERID`）直接回答：
                    // 未知的发送者取这个索引里不同的发送者，不逐行读表（#576）
                    format!(
                        " and ({known}real_sender_id is null or real_sender_id in (select distinct real_sender_id \
                         from \"{table}\" where real_sender_id not in (select rowid from Name2Id)))",
                        table = t.table
                    )
                }
            };
            let read = self.table_keys(t, idx, range, &who);
            keys.extend(shards.admit(t.shard, read)?.unwrap_or_default());
        }
        sort_keys(&mut keys, order);
        let Readable {
            found: keys,
            skipped,
        } = shards.into_readable(keys);
        Ok(MessageCursor {
            account: self,
            tables,
            listed: Mutex::new(Listed {
                keys,
                derived,
                skipped,
            }),
            pos: 0,
            batch: usize::try_from(batch.max(1)).unwrap_or(1),
            columns,
            range: (begin, end),
            order,
            gaps,
            rekeying: Mutex::default(),
            #[cfg(test)]
            alive: std::sync::Arc::default(),
        })
    }

    /// 从行读取 `t` 中 `create_time` 在 `range` 之内的键（`who` 是附加的 `where` 条件）；
    /// `range` 两端都不限（0）时列出每一行，不论有没有 `create_time`。
    fn table_keys(
        &self,
        t: &MsgTable,
        idx: usize,
        range: (i64, i64),
        who: &str,
    ) -> Result<Vec<Key>> {
        #[cfg(test)]
        TABLE_SCANS.with(|n| n.set(n.get() + 1));
        let sql = format!(
            "select sort_seq, create_time, local_id from \"{}\" where true{}{who}",
            t.table,
            range_sql("create_time", range.0, range.1)
        );
        self.collect_keys(t, idx, &sql, false)
    }

    /// 只从 `sort_seq` 索引读出 `t` 中每条消息的键（与不带范围的 [`table_keys`](Self::table_keys) 列出的相同；
    /// `local_id` 是 rowid，所以这个索引覆盖了查询），`create_time` 取 `sort_seq / 1000`。
    /// `sort_seq` 不反映时间（0、负数或没有）的行从表中读取，与 [`typed_row_key`](super::typed_row_key) 的做法一致。
    fn index_keys(&self, t: &MsgTable, idx: usize) -> Result<Vec<Key>> {
        let sql = format!(
            "select sort_seq, local_id from \"{}\" where sort_seq > 0",
            t.table
        );
        let mut keys = self.collect_keys(t, idx, &sql, true)?;
        let rest = format!(
            "select sort_seq, create_time, local_id from \"{}\" where sort_seq is null or sort_seq <= 0",
            t.table
        );
        keys.extend(self.collect_keys(t, idx, &rest, false)?);
        Ok(keys)
    }

    fn collect_keys(
        &self,
        t: &MsgTable,
        idx: usize,
        sql: &str,
        from_index: bool,
    ) -> Result<Vec<Key>> {
        self.with_db(&t.db, |conn| {
            // 每次重试都用新的向量：过期的快照不会留下不完整或重复的键。
            let mut keys = Vec::new();
            let mut stmt = conn
                .prepare(sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                // 与 int() 一致：只有 SQLite 的整数算数，null 和其他存储类型都算作 0。
                let integer = |column: usize| -> rusqlite::Result<i64> {
                    Ok(match row.get_ref(column)? {
                        rusqlite::types::ValueRef::Integer(i) => i,
                        _ => 0,
                    })
                };
                let seq = integer(0)?;
                let key = if from_index {
                    (seq, seq / 1000, integer(1)?, idx)
                } else {
                    let (seq, create, local_id) = sort_key(seq, integer(1)?, integer(2)?);
                    (seq, create, local_id, idx)
                };
                keys.push(key);
            }
            Ok(keys)
        })
    }
}

impl<'a> MessageCursor<'a> {
    /// 游标的消息数。跳过消息库的游标（[`Account::open_readable_cursor`]）读到那个库之前，其中的消息算在内。
    ///
    /// # Errors
    ///
    /// 游标的锁已中毒。
    pub fn message_count(&self) -> Result<usize> {
        Ok(self.listed()?.keys.len())
    }

    /// 打开和到目前为止的读取中跳过的消息库的分片号；游标里没有它的消息的库看不出缺不缺。
    ///
    /// # Errors
    ///
    /// 游标的锁已中毒。
    pub fn skipped(&self) -> Result<BTreeSet<u32>> {
        Ok(self.listed()?.skipped.clone())
    }

    /// 每批的条数（至少为 1）：按游标的顺序，每批取这么多条消息。
    pub fn batch_size(&self) -> usize {
        self.batch
    }

    /// 下一批行，以及后面是否还有。
    ///
    /// # Errors
    ///
    /// 游标的锁已中毒，某个消息库无法读取，或者导出游标重读键后分页改变（[`KEYS_CHANGED`]）。
    pub fn next_batch(&mut self) -> Result<(Vec<MsgRow>, bool)> {
        loop {
            let batch = self.batch_from(self.pos)?;
            let fetched = self.rows_for_keys(&batch.keys, &batch.derived, self.gaps)?;
            if fetched.lacking.is_empty() {
                self.pos = batch.end;
                return Ok((self.checked(fetched)?, batch.more));
            }
            // 每次至少去掉一张表还没读的全部消息，所以不会一直重取
            self.leave_out(&fetched.lacking)?;
        }
    }

    /// 一批一批地读到后面没有了为止，即依次调用 [`next_batch`](Self::next_batch)：一条消息也没有时同样有一批，是空的；
    /// 读某一批失败时返回错误，之后不再读。
    ///
    /// 迭代器拥有游标，丢弃迭代器时游标一起释放。
    pub fn into_batches(mut self) -> impl Iterator<Item = Result<Vec<MsgRow>>> + 'a {
        let mut more = true;
        std::iter::from_fn(move || {
            if !more {
                return None;
            }
            let batch = self.next_batch();
            more = matches!(batch, Ok((_, true)));
            Some(batch.map(|(rows, _)| rows))
        })
    }

    /// 游标的第 `page` 批（即第 `page + 1` 次调用 [`next_batch`](Self::next_batch) 返回的行），
    /// 不移动游标：几个线程可以同时读同一个游标的不同批。超出末尾时为空。
    ///
    /// # Errors
    ///
    /// 同 [`next_batch`](Self::next_batch)；消息库缺少要用的表或列总是错误，
    /// 因为跳过它会改变别的线程已经读过的批的位置。
    pub fn page(&self, page: usize) -> Result<Vec<MsgRow>> {
        let batch = self.batch_from(page.saturating_mul(self.batch))?;
        self.checked(self.rows_for_keys(&batch.keys, &batch.derived, Gaps::Fail)?)
    }

    fn listed(&self) -> Result<MutexGuard<'_, Listed>> {
        self.listed
            .lock()
            .map_err(|_| anyhow!("cursor lock poisoned"))
    }

    /// 从第 `start` 条消息开始的一批。
    fn batch_from(&self, start: usize) -> Result<Batch> {
        let listed = self.listed()?;
        let start = start.min(listed.keys.len());
        let end = start.saturating_add(self.batch).min(listed.keys.len());
        Ok(Batch {
            keys: listed.keys[start..end].to_vec(),
            derived: listed.derived.clone(),
            end,
            more: end < listed.keys.len(),
        })
    }

    /// `fetched` 的行。读到的行表明某些表的键与实际不符时重新读取这些表的键。
    fn checked(&self, fetched: Fetched) -> Result<Vec<MsgRow>> {
        if !fetched.mismatched.is_empty() {
            self.rekey(&fetched.mismatched)?;
        }
        Ok(fetched.rows)
    }

    /// 去掉 `lacking`（表的序号）中各表还没读的消息。已经读过的留着：少了它们，后面的消息的位置就变了。
    fn leave_out(&self, lacking: &[usize]) -> Result<()> {
        let mut listed = self.listed()?;
        let unread = self.pos.min(listed.keys.len());
        let mut later = listed.keys.split_off(unread);
        later.retain(|key| !lacking.contains(&key.3));
        listed.keys.extend(later);
        let shards = lacking.iter().map(|&idx| self.tables[idx].shard);
        listed.skipped.extend(shards);
        Ok(())
    }

    /// 某一页的行表明 `fix`（表的序号）中各表从 `sort_seq` 索引得到的键与实际不符：从这些表的行重新读取键，
    /// 并记住这些表；其他表保留原来的键，仍然继续核对。重读改变了分页时返回 [`KEYS_CHANGED`]。
    fn rekey(&self, fix: &[usize]) -> Result<()> {
        let _one_at_a_time = self
            .rekeying
            .lock()
            .map_err(|_| anyhow!("rekey lock poisoned"))?;
        // 等待期间别的页已经修正过的表不再处理
        let fix: Vec<usize> = {
            let listed = self.listed()?;
            let derived = |idx: &usize| listed.derived[*idx];
            fix.iter().copied().filter(derived).collect()
        };
        if fix.is_empty() {
            return Ok(());
        }
        if let Ok(mut set) = EXACT_KEY_TABLES.lock() {
            for &idx in &fix {
                let t = &self.tables[idx];
                set.insert((t.db.clone(), t.table.clone()));
            }
        }
        let mut exact: Vec<(usize, Vec<Key>)> = Vec::with_capacity(fix.len());
        for &idx in &fix {
            let t = &self.tables[idx];
            // 键来自索引的游标没有时间范围
            exact.push((idx, self.account.table_keys(t, idx, (0, 0), "")?));
        }
        let mut listed = self.listed()?;
        // 行是从可能比游标更新的快照读出的：之后微信新加的行不加入，被删除的行保留原来的键（哪一页都读不到它），
        // 与打开游标时读取键的结果一致。所以只有索引给错的顺序才会改变分页。
        for (idx, table) in &mut exact {
            let before: HashMap<i64, Key> = listed
                .keys
                .iter()
                .filter(|k| k.3 == *idx)
                .map(|k| (k.2, *k))
                .collect();
            table.retain(|k| before.contains_key(&k.2));
            let found: HashSet<i64> = table.iter().map(|k| k.2).collect();
            table.extend(
                before
                    .iter()
                    .filter(|(local, _)| !found.contains(local))
                    .map(|(_, k)| *k),
            );
        }
        let mut keys: Vec<Key> = listed
            .keys
            .iter()
            .filter(|k| !exact.iter().any(|(idx, _)| *idx == k.3))
            .copied()
            .collect();
        for (idx, table) in exact {
            keys.extend(table);
            listed.derived[idx] = false;
        }
        sort_keys(&mut keys, self.order);
        let same_pages = listed.keys.len() == keys.len()
            && listed
                .keys
                .iter()
                .zip(&keys)
                .all(|(a, b)| (a.2, a.3) == (b.2, b.3));
        listed.keys = keys;
        if same_pages {
            Ok(())
        } else {
            Err(anyhow!(KEYS_CHANGED))
        }
    }

    /// 按 `keys` 读出的行（`derived` 见 [`Listed::derived`]），由 `gaps` 决定缺少要用的表或列的表怎么办。
    fn rows_for_keys(&self, keys: &[Key], derived: &[bool], gaps: Gaps) -> Result<Fetched> {
        let listed: HashMap<(usize, i64), (i64, i64)> = keys
            .iter()
            .filter(|k| derived.get(k.3).copied().unwrap_or(false))
            .map(|&(seq, create, local, idx)| ((idx, local), (seq, create)))
            .collect();
        let mut mismatched: Vec<usize> = Vec::new();
        let mut lacking: Vec<usize> = Vec::new();
        let mut by_shard: HashMap<usize, Vec<i64>> = HashMap::new();
        for (_, _, local, idx) in keys {
            by_shard.entry(*idx).or_default().push(*local);
        }
        let mut fetched: HashMap<(usize, i64), MsgRow> = HashMap::new();
        for (idx, ids) in by_shard {
            let t = &self.tables[idx];
            let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let tail = format!("where m.local_id in ({list})");
            let sql = Account::select_sql_of(t, &tail, self.columns);
            let Some(read) = gaps.admit(self.account.read_rows(t, &sql, &[]))? else {
                lacking.push(idx);
                continue;
            };
            for r in read {
                let (seq, create, local) = r.key();
                if listed
                    .get(&(idx, local))
                    .is_some_and(|k| *k != (seq, create))
                    && !mismatched.contains(&idx)
                {
                    mismatched.push(idx);
                }
                fetched.insert((idx, local), r);
            }
        }
        let rows = keys
            .iter()
            .filter_map(|(_, _, local, idx)| fetched.remove(&(*idx, *local)))
            .collect();
        Ok(Fetched {
            rows,
            mismatched,
            lacking,
        })
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试用的值已知放得下，或者本来就要回绕"
)]
mod tests {
    use super::*;
    use crate::fixture::TestDir;
    use crate::msg::table_name_for;
    use crate::msg::tests::{account, keyed_account, texts, CIPHER, DAY, T0};
    use crate::sqlcipher::testutil::{encrypt_db, plain_db_with, KEY};
    use std::sync::{Arc, Weak};

    /// `wxid_bob` 的消息分在 `shards` 各个分片里的账号，每次调用用自己的目录。
    fn export_world(tag: &str, shards: &[Vec<crate::fixture::MsgSpec>]) -> (TestDir, Account) {
        use crate::fixture::{Fixture, SessionSpec, T0};
        let root = TestDir::new(&format!("weflow-keys-{tag}"));
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        for (i, msgs) in shards.iter().enumerate() {
            f.message_shard(i as u32, &[("wxid_bob", msgs.clone())]);
        }
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        (root, acct)
    }

    fn cursor_state(cursor: &MessageCursor<'_>) -> (Vec<Key>, Vec<bool>) {
        let listed = cursor.listed().unwrap();
        (listed.keys.clone(), listed.derived.clone())
    }

    fn page_ids(cursor: &MessageCursor<'_>) -> Result<Vec<i64>> {
        let mut ids = Vec::new();
        for page in 0.. {
            let rows = cursor.page(page)?;
            if rows.is_empty() {
                return Ok(ids);
            }
            ids.extend(rows.iter().map(|r| r.local_id));
        }
        unreachable!()
    }

    /// 给 [`keyed_account`] 的一个数据库的行：发送时间在 `T0` 之后的 10 秒内，`sort_seq` 大多与它相符，
    /// 有的差得很远、缺失（null 或 0）或为负。
    fn mostly_regular_rows() -> impl proptest::strategy::Strategy<Value = Vec<(i64, String, String)>>
    {
        use proptest::prelude::*;
        prop::collection::vec((0u8..12, 0i64..10, 0i64..10), 0..16).prop_map(|cells| {
            (1i64..)
                .zip(cells)
                .map(|(id, (kind, time, other))| {
                    let create = T0 + time;
                    let seq = match kind {
                        0 => "null".to_string(),
                        1 => "0".to_string(),
                        2 => "-7".to_string(),
                        3 => ((T0 + other) * 1000).to_string(),
                        _ => (create * 1000 + other).to_string(),
                    };
                    (id, seq, create.to_string())
                })
                .collect()
        })
    }

    /// 游标一批一批读出的全部行；批次改变时为错误。
    fn every_batch(cursor: MessageCursor<'_>) -> Result<Vec<MsgRow>> {
        let batches: Vec<Vec<MsgRow>> = cursor.into_batches().collect::<Result<_>>()?;
        Ok(batches.concat())
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(24))]

        /// 任意会话的导出游标，最多重新开始几次（每张表一次），一批一批读出的正是按行排序的全部消息，不重不漏；
        /// 按页号乱序读的与按批读的相同（#39）。
        #[test]
        fn any_export_reads_every_message_once_in_order(
            shards in proptest::collection::vec(mostly_regular_rows(), 1..=3),
            batch in 1i32..7,
        ) {
            let (_dir, acct) = keyed_account("any-export", &shards);
            let exact = || {
                acct.open_message_cursor("wxid_bob", batch, Order::OldestFirst, 0, 0, Columns::NoSource)
                    .unwrap()
            };
            let want = every_batch(exact()).unwrap();
            proptest::prop_assert_eq!(want.len(), shards.iter().map(Vec::len).sum::<usize>());
            let mut restarts = 0;
            let got = loop {
                let cursor = acct.open_export_cursor("wxid_bob", batch, 0, 0).unwrap();
                match every_batch(cursor) {
                    Ok(rows) => break rows,
                    Err(e) => {
                        proptest::prop_assert!(e.to_string().contains(KEYS_CHANGED), "{}", e);
                        restarts += 1;
                        proptest::prop_assert!(restarts <= shards.len(), "still starting over");
                    }
                }
            };
            proptest::prop_assert_eq!(&got, &want);
            let cursor = exact();
            let pages = want.len().div_ceil(cursor.batch_size());
            let mut paged = Vec::new();
            for page in (0..pages).rev() {
                let mut rows = cursor.page(page).unwrap();
                rows.extend(paged);
                paged = rows;
            }
            proptest::prop_assert_eq!(paged, want);
            proptest::prop_assert!(cursor.page(pages).unwrap().is_empty());
        }

        /// 任意时间范围的游标读出的正是全部消息中发送时间在范围之内（含两端）的那些，两个方向都一样，
        /// 导出游标也一样；相同的键在两个方向上都按数据库的编号升序，除此之外互为倒序。
        #[test]
        fn any_range_is_the_messages_sent_in_it(
            shards in proptest::collection::vec(mostly_regular_rows(), 1..=3),
            range in (proptest::option::of(0i64..10), proptest::option::of(0i64..10)),
        ) {
            let (_dir, acct) = keyed_account("any-range", &shards);
            let bound = |t: Option<i64>| t.map_or(0, |t| (T0 + t) as i32);
            let (begin, end) = (bound(range.0), bound(range.1));
            let read = |order, begin, end| {
                let cursor = acct
                    .open_message_cursor("wxid_bob", 5, order, begin, end, Columns::NoSource)
                    .unwrap();
                every_batch(cursor).unwrap()
            };
            let inside = |r: &MsgRow| {
                let time = r.create_time.unwrap();
                time >= i64::from(begin) && (end == 0 || time <= i64::from(end))
            };
            for order in [Order::OldestFirst, Order::NewestFirst] {
                let mut want = read(order, 0, 0);
                want.retain(inside);
                proptest::prop_assert_eq!(read(order, begin, end), want);
            }
            let oldest = read(Order::OldestFirst, begin, end);
            let mut newest = read(Order::NewestFirst, begin, end);
            newest.reverse();
            let keys = |rows: &[MsgRow]| rows.iter().map(MsgRow::key).collect::<Vec<_>>();
            proptest::prop_assert_eq!(keys(&oldest), keys(&newest));
            let shards: Vec<u32> = oldest.iter().map(|r| r.shard).collect();
            newest.sort_by_key(|r| (r.key(), r.shard));
            proptest::prop_assert_eq!(shards, newest.iter().map(|r| r.shard).collect::<Vec<_>>());
            if begin > 0 || end > 0 {
                let cursor = acct.open_export_cursor("wxid_bob", 3, begin, end).unwrap();
                proptest::prop_assert_eq!(every_batch(cursor).unwrap(), oldest);
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(16))]

        /// 任意发送者的游标读出的正是全部消息中由他们发的那些，以及没有发送者的；要账号自己的消息时再加上自己发的。
        #[test]
        fn any_senders_cursor_is_the_messages_they_sent(
            shards in proptest::collection::vec(
                proptest::collection::vec(
                    proptest::sample::select(&["wxid_bob", "wxid_eve", "wxid_me", ""][..]),
                    0..10,
                ),
                1..=2,
            ),
            wanted in proptest::sample::subsequence(vec!["wxid_bob", "wxid_eve", "wxid_me", "wxid_x"], 0..=4),
            mine in proptest::bool::ANY,
        ) {
            use crate::fixture::MsgSpec;
            let shards: Vec<Vec<MsgSpec>> = shards
                .iter()
                .map(|senders| {
                    (1i64..)
                        .zip(senders)
                        .map(|(id, sender)| MsgSpec::text(id, sender, T0 + id * 7 % 11, "x"))
                        .collect()
                })
                .collect();
            let (_dir, acct) = export_world("any-senders", &shards);
            let acct = acct.with_my_wxid(Some("wxid_me".into()));
            let read = |senders: Option<SenderFilter<'_>>| {
                let cursor = match senders {
                    None => acct.open_message_cursor("wxid_bob", 4, Order::OldestFirst, 0, 0, Columns::Lite),
                    Some(s) => acct.open_message_cursor_for_senders(
                        "wxid_bob", 4, Order::OldestFirst, (0, 0), Columns::Lite, s,
                    ),
                }
                .unwrap();
                every_batch(cursor).unwrap()
            };
            let mut want = read(None);
            want.retain(|r| match r.sender.as_deref() {
                None => true,
                Some(sender) => wanted.contains(&sender) || (mine && sender == "wxid_me"),
            });
            let ok = |name: &str| wanted.contains(&name);
            proptest::prop_assert_eq!(read(Some((&ok, mine))), want);
        }
    }

    #[test]
    fn cursor_keys_preserve_null_and_non_integer_fallbacks() {
        let root = TestDir::new("weflow-key-types");
        let fixture = crate::fixture::Fixture::new(&root, "wxid_synthetic_ab12");
        let table = table_name_for("wxid_bob");
        let plain = plain_db_with(|conn| {
            // sort_seq 列没有类型亲和性（affinity）：覆盖 SQLite 的每种存储类型，包括值为整数的 REAL。
            conn.execute_batch(&format!(
                "create table Name2Id(user_name text);
                 insert into Name2Id values ('wxid_bob');
                 create table \"{table}\"(local_id integer primary key, server_id integer, local_type integer,
                     sort_seq, create_time integer, status integer, real_sender_id integer, compress_content,
                     message_content text, source text, packed_info_data blob);
                 create index key_types_sort on \"{table}\"(sort_seq);
                 insert into \"{table}\"(local_id, sort_seq, create_time, real_sender_id, message_content) values
                     (1, {seq}, {T0}, 1, 'integer'),
                     (2, null, {T0}+1, 1, 'null'),
                     (3, 0, {T0}+2, 1, 'zero'),
                     (4, -1, {T0}+3, 1, 'negative'),
                     (5, {seq}.0, {T0}+4, 1, 'real'),
                     (6, 'invalid', {T0}+5, 1, 'text'),
                     (7, x'31', {T0}+6, 1, 'blob');",
                seq = T0 * 1000 + 9,
            ))
            .unwrap();
        });
        std::fs::write(
            fixture.db_storage().join("message/message_0.db"),
            encrypt_db(&plain, &CIPHER),
        )
        .unwrap();
        let acct = Account::new(fixture.db_storage(), &fixture.key_hex()).unwrap();
        let exact = acct
            .open_message_cursor("wxid_bob", 2, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        assert_eq!(
            cursor_state(&exact).0,
            vec![
                (-1, T0 + 3, 4, 0),
                (T0 * 1000 + 9, T0, 1, 0),
                ((T0 + 1) * 1000, T0 + 1, 2, 0),
                ((T0 + 2) * 1000, T0 + 2, 3, 0),
                ((T0 + 4) * 1000, T0 + 4, 5, 0),
                ((T0 + 5) * 1000, T0 + 5, 6, 0),
                ((T0 + 6) * 1000, T0 + 6, 7, 0),
            ]
        );
        let fast = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(
            cursor_state(&fast).0,
            vec![
                (-1, T0 + 3, 4, 0),
                (0, 0, 5, 0),
                (0, 0, 6, 0),
                (0, 0, 7, 0),
                (T0 * 1000 + 9, T0, 1, 0),
                ((T0 + 1) * 1000, T0 + 1, 2, 0),
                ((T0 + 2) * 1000, T0 + 2, 3, 0),
            ]
        );
        assert!(fast.page(0).unwrap_err().to_string().contains(KEYS_CHANGED));
        let again = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(cursor_state(&again).0, cursor_state(&exact).0);
        assert_eq!(page_ids(&again).unwrap(), vec![4, 1, 2, 3, 5, 6, 7]);
    }

    /// 整数列中存了别的类型的行读得出，并且标记出来；解压不出来的内容同样（#1534）。
    #[test]
    fn rows_with_cells_that_cannot_be_read_are_marked() {
        use crate::fixture::{MsgSpec, T0};
        let corrupt = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x01, 0x02, 0x03];
        let (_dir, acct) = export_world(
            "marked",
            &[vec![
                MsgSpec::text(1, "wxid_bob", T0, "whole"),
                MsgSpec::text(2, "wxid_bob", T0 + 1, "").with_raw_content(&corrupt),
            ]],
        );
        let marked = |acct: &Account| -> Vec<(i64, bool)> {
            let cursor = acct.open_export_cursor("wxid_bob", 10, 0, 0).unwrap();
            let rows = cursor.page(0).unwrap();
            rows.iter().map(|r| (r.local_id, r.unreadable)).collect()
        };
        assert_eq!(marked(&acct), [(1, false), (2, true)]);

        let dir = TestDir::new("weflow-keys-odd");
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let table = table_name_for("wxid_bob");
        let plain = plain_db_with(|c| {
            c.execute_batch(&format!(
                "create table Name2Id(user_name text);
                 insert into Name2Id values ('wxid_bob');
                 create table \"{table}\"(local_id integer primary key, server_id, local_type, sort_seq,
                     create_time, status, real_sender_id integer, compress_content, message_content, source,
                     packed_info_data);
                 insert into \"{table}\"(local_id, sort_seq, create_time, status, real_sender_id) values
                     (1, 1000, 1, 2, 1), (2, 2000, 2, 'two', 1), (3, 3000, 3, null, 1);"
            ))
            .unwrap();
        });
        std::fs::write(
            dir.join("message/message_0.db"),
            encrypt_db(&plain, &CIPHER),
        )
        .unwrap();
        let acct = Account::new(dir.path(), &crate::db::hex(&KEY)).unwrap();
        assert_eq!(marked(&acct), [(1, false), (2, true), (3, false)]);
    }

    /// 没有时间范围的游标列出每一条消息：时间缺失或是负数的也在内，不论键来自索引还是行、是不是只要部分发送者的；
    /// 有时间范围时不列出（#1534、#1599）。
    #[test]
    fn a_whole_cursor_lists_messages_without_a_usable_time() {
        let dir = TestDir::new("weflow-keys-no-time");
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let table = table_name_for("wxid_bob");
        let plain = plain_db_with(|c| {
            c.execute_batch(&format!(
                "create table Name2Id(user_name text);
                 insert into Name2Id values ('wxid_bob');
                 create table \"{table}\"(local_id integer primary key, server_id, local_type, sort_seq,
                     create_time, status, real_sender_id integer, compress_content, message_content, source,
                     packed_info_data);
                 create index \"{table}_SEQ\" on \"{table}\"(sort_seq);
                 insert into \"{table}\"(local_id, sort_seq, create_time, real_sender_id) values
                     (1, 5000, 5, 1), (2, null, null, 1), (3, 0, -7, 1), (4, 9000, null, 1),
                     (5, 0, 9223372036854775807, 1);"
            ))
            .unwrap();
        });
        std::fs::write(
            dir.join("message/message_0.db"),
            encrypt_db(&plain, &CIPHER),
        )
        .unwrap();
        let acct = Account::new(dir.path(), &crate::db::hex(&KEY)).unwrap();
        // 第 4 行的时间与 `sort_seq` 不符：第一次读到它时发现，此后这张表的键从行读取
        for derived in [true, false] {
            let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
            assert_eq!(cursor_state(&cursor).1, [derived]);
            assert_eq!(page_ids(&cursor).unwrap(), [3, 2, 1, 4, 5]);
        }
        let bounded = acct.open_export_cursor("wxid_bob", 2, 1, 0).unwrap();
        assert_eq!(page_ids(&bounded).unwrap(), [1, 5]);

        let read = |order, (begin, end), sender: Option<&str>| {
            let is_sender = |name: &str| Some(name) == sender;
            let cursor = match sender {
                None => acct.open_message_cursor("wxid_bob", 2, order, begin, end, Columns::Lite),
                Some(_) => acct.open_message_cursor_for_senders(
                    "wxid_bob",
                    2,
                    order,
                    (begin, end),
                    Columns::Lite,
                    (&is_sender, false),
                ),
            };
            page_ids(&cursor.unwrap()).unwrap()
        };
        for sender in [None, Some("wxid_bob")] {
            assert_eq!(read(Order::OldestFirst, (0, 0), sender), [3, 2, 1, 4, 5]);
            assert_eq!(read(Order::NewestFirst, (0, 0), sender), [5, 4, 1, 2, 3]);
            for (range, want) in [((1, 0), &[1, 5][..]), ((0, 9), &[1]), ((1, 9), &[1])] {
                assert_eq!(read(Order::OldestFirst, range, sender), want, "{range:?}");
            }
        }
        assert!(read(Order::OldestFirst, (0, 0), Some("wxid_eve")).is_empty());
    }

    #[test]
    fn bounded_export_keeps_messages_whose_sort_seq_time_is_outside_the_range() {
        use crate::fixture::{MsgSpec, T0};
        let (_dir, acct) = export_world(
            "range-excludes-derived-key",
            &[vec![
                MsgSpec::text(1, "wxid_bob", T0 + 100, "inside").with_sort_seq(T0 * 1000),
                MsgSpec::text(2, "wxid_bob", T0 + 200, "outside"),
            ]],
        );
        let cursor = acct
            .open_export_cursor("wxid_bob", 2, (T0 + 100) as i32, (T0 + 100) as i32)
            .unwrap();
        assert_eq!(cursor.message_count().unwrap(), 1,
            "the real timestamp is inside the range even though the index-derived timestamp is outside");
        assert_eq!(page_ids(&cursor).unwrap(), vec![1]);
    }

    #[test]
    fn export_cursor_keys_from_the_index_are_the_keys_of_the_rows() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        // 符合微信规则的行（`sort_seq` = 毫秒的 `create_time` + 计数）、相同的 `sort_seq`、没有 `sort_seq` 的行、
        // 本地 ID 重叠的两个分片
        let (_dir, acct) = export_world(
            "rule",
            &[
                vec![
                    text(1, T0).with_sort_seq(T0 * 1000 + 3),
                    text(2, T0 + 2),
                    text(3, T0 + 2),
                    text(4, T0 + 4).with_sort_seq(0),
                    text(5, T0 + 6).with_sort_seq((T0 + 6) * 1000 + 999),
                ],
                vec![text(1, T0 + 1), text(2, T0 + 5), text(3, T0 + 7)],
            ],
        );
        for (begin, end) in [
            (0, 0),
            (T0 + 2, T0 + 5),
            (T0 + 4, 0),
            (0, T0 + 6),
            (T0 + 6, T0 + 6),
        ] {
            let (b, e) = (begin as i32, end as i32);
            let exact = acct
                .open_message_cursor("wxid_bob", 2, Order::OldestFirst, b, e, Columns::All)
                .unwrap();
            let fast = acct.open_export_cursor("wxid_bob", 2, b, e).unwrap();
            let (exact_keys, _) = cursor_state(&exact);
            let (fast_keys, derived) = cursor_state(&fast);
            assert_eq!(fast_keys, exact_keys, "range {begin}..{end}");
            let expected_derived = vec![begin == 0 && end == 0; 2];
            assert_eq!(derived, expected_derived);
            assert_eq!(page_ids(&fast).unwrap(), page_ids(&exact).unwrap());
            assert_eq!(
                cursor_state(&fast).1,
                expected_derived,
                "the rows agreed with the keys"
            );
        }
    }

    #[test]
    fn a_table_another_page_read_again_is_not_read_once_more() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        let (_dir, acct) = export_world(
            "off-once",
            &[vec![
                text(1, T0),
                text(2, T0 + 1).with_sort_seq((T0 + 50) * 1000),
                text(3, T0 + 60),
            ]],
        );
        let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        let scans = || TABLE_SCANS.with(std::cell::Cell::get);
        let before = scans();
        // 两页同时发现这张表不符合规则：第二页等待第一页的扫描
        cursor.rekey(&[0]).unwrap();
        cursor.rekey(&[0]).unwrap();
        assert_eq!(scans() - before, 1, "the table was read once");
        assert_eq!(cursor_state(&cursor).1, vec![false]);
        assert_eq!(page_ids(&cursor).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn a_table_off_the_rule_is_read_again_and_remembered() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        // 消息 2 的 sort_seq 表示 T0 + 50，但它在 T0 + 1 发送：顺序不变。第二个分片符合规则
        let (_dir, acct) = export_world(
            "off",
            &[
                vec![
                    text(1, T0),
                    text(2, T0 + 1).with_sort_seq((T0 + 50) * 1000),
                    text(3, T0 + 60),
                ],
                vec![text(11, T0 + 70), text(12, T0 + 80)],
            ],
        );
        let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(
            page_ids(&cursor).unwrap(),
            vec![1, 2, 3, 11, 12],
            "the pages did not change"
        );
        let (keys, derived) = cursor_state(&cursor);
        assert_eq!(
            derived,
            vec![false, true],
            "only the table off the rule was read again"
        );
        assert_eq!(keys[1], ((T0 + 50) * 1000, T0 + 1, 2, 0));
        let again = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(
            cursor_state(&again).1,
            vec![false, true],
            "the table is remembered"
        );
    }

    /// 按顺序一批一批地读导出游标时，同样用读到的行核对键：不符合规则的表重读键并被记住，顺序没变时照常交出；
    /// 重读改变了分页时通知导出从头开始（#39）。
    #[test]
    fn batches_read_in_order_check_the_keys_too() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        let ids = |rows: &[MsgRow]| rows.iter().map(|r| r.local_id).collect::<Vec<_>>();
        // 消息 2 的 `sort_seq` 表示 `T0 + 50`，但它在 `T0 + 1` 发送：顺序不变
        let (_dir, acct) = export_world(
            "batch-off",
            &[vec![
                text(1, T0),
                text(2, T0 + 1).with_sort_seq((T0 + 50) * 1000),
                text(3, T0 + 60),
            ]],
        );
        let mut cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        let (rows, more) = cursor.next_batch().unwrap();
        assert_eq!((ids(&rows), more), (vec![1, 2], true));
        assert_eq!(
            cursor_state(&cursor).1,
            vec![false],
            "the table was read again"
        );
        let (rows, more) = cursor.next_batch().unwrap();
        assert_eq!((ids(&rows), more), (vec![3], false));

        // `sort_seq` 相同，但消息 2 先发送：按行排是 2、1，按索引排是 1、2
        let seq = (T0 + 1) * 1000;
        let (_moved, acct) = export_world(
            "batch-pages",
            &[vec![
                text(1, T0 + 9).with_sort_seq(seq),
                text(2, T0 + 1).with_sort_seq(seq),
                text(3, T0 + 20),
            ]],
        );
        let mut cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        let err = cursor.next_batch().unwrap_err();
        assert!(err.to_string().contains(KEYS_CHANGED), "{err}");
    }

    #[test]
    fn a_table_off_the_rule_that_changes_the_pages_tells_the_export_to_start_over() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        // sort_seq 相同，但消息 2 先发送：按行排是 2、1，按索引排是 1、2
        let seq = (T0 + 1) * 1000;
        let (_dir, acct) = export_world(
            "pages",
            &[vec![
                text(1, T0 + 9).with_sort_seq(seq),
                text(2, T0 + 1).with_sort_seq(seq),
                text(3, T0 + 20),
            ]],
        );
        let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        let err = page_ids(&cursor).unwrap_err();
        assert!(err.to_string().contains(KEYS_CHANGED), "{err}");
        let again = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(page_ids(&again).unwrap(), vec![2, 1, 3]);
    }

    #[test]
    fn rows_written_after_the_cursor_opened_do_not_change_its_pages() {
        use crate::fixture::{Fixture, MsgSpec, SessionSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        let root = TestDir::new("weflow-keys-newer");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        // 消息 2 不符合规则（读第一页时重读这张表），但按索引排的顺序没有错
        let off = |extra: Vec<MsgSpec>| {
            let mut msgs = vec![
                text(1, T0),
                text(2, T0 + 1).with_sort_seq((T0 + 50) * 1000),
                text(3, T0 + 60),
            ];
            msgs.extend(extra);
            msgs
        };
        f.message_shard(0, &[("wxid_bob", off(vec![]))]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        // 读第一页之前，微信又写了两条消息，其中一条在已列出的消息之间
        f.message_shard(
            0,
            &[("wxid_bob", off(vec![text(4, T0 + 30), text(5, T0 + 90)]))],
        );
        let shard = f.db_storage().join("message/message_0.db");
        std::fs::File::options()
            .write(true)
            .open(&shard)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(3600))
            .unwrap();
        assert_eq!(
            page_ids(&cursor).unwrap(),
            vec![1, 2, 3],
            "the pages are the ones the cursor listed"
        );
        assert_eq!(
            cursor_state(&cursor).1,
            vec![false],
            "the table was read again"
        );
        let again = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        assert_eq!(page_ids(&again).unwrap(), vec![1, 4, 2, 3, 5]);
    }

    /// 不同数据库中相同的键（两个数据库都保存的同一条消息）在两个方向的游标里都按数据库编号升序出现，
    /// 与按偏移的分页一致。
    #[test]
    fn equal_keys_of_two_databases_come_in_database_order_both_ways() {
        let row = vec![(1, "null".to_string(), (T0 + 5).to_string())];
        let (_dir, acct) = keyed_account("equal-keys", &[row.clone(), row]);
        for order in [Order::NewestFirst, Order::OldestFirst] {
            let mut cursor = acct
                .open_message_cursor("wxid_bob", 10, order, 0, 0, Columns::All)
                .unwrap();
            let (rows, _) = cursor.next_batch().unwrap();
            assert_eq!(
                rows.iter().map(|r| r.shard).collect::<Vec<_>>(),
                [0, 1],
                "{order:?}"
            );
        }
        assert_eq!(
            acct.messages("wxid_bob", 2, 0)
                .unwrap()
                .iter()
                .map(|r| r.shard)
                .collect::<Vec<_>>(),
            [0, 1]
        );
    }

    /// 每一列都按类型读出，内容已解压，发送者和是否由账号所有者发送已查出，数据库用分片号表示；
    /// 游标的精简行不含 `source` 和 `packed_info`，导出的行只不含 `source`。
    #[test]
    fn rows_carry_typed_columns_sender_and_inflated_content() {
        let (_dir, acct) = account("rows");
        let acct = acct.with_my_wxid(Some("wxid_me".into()));
        let rows = acct.messages("wxid_bob", 0, 0).unwrap();
        let packed = Some(vec![0u8, 1, 2, 0xff]);
        let row =
            |local_id: i64, day: i64, local_type: i64, sender: &str, content: &str, shard: u32| {
                let create_time = T0 + day * DAY;
                MsgRow {
                    local_id,
                    server_id: Some(day * DAY),
                    local_type,
                    sort_seq: Some(create_time * 1000),
                    create_time: Some(create_time),
                    status: None,
                    sender: Some(sender.to_string()),
                    is_send: sender == "wxid_me",
                    content: content.to_string(),
                    source: Some("<msgsource/>".into()),
                    packed_info: packed.clone(),
                    shard,
                    unreadable: false,
                }
            };
        assert_eq!(
            rows,
            [
                row(2, 4, 34, "wxid_bob", "voice", 1),
                row(1, 3, 1, "wxid_me", "fourth", 1),
                // 以 zstd 压缩的 blob 存储
                row(3, 2, 1, "wxid_bob", "third", 0),
                row(2, 1, 3, "wxid_me", "img", 0),
                row(1, 0, 1, "wxid_bob", "hello", 0),
            ]
        );
        let mut cursor = acct
            .open_message_cursor("wxid_bob", 100, Order::NewestFirst, 0, 0, Columns::Lite)
            .unwrap();
        let (lite, _) = cursor.next_batch().unwrap();
        let unpacked: Vec<MsgRow> = rows
            .iter()
            .cloned()
            .map(|r| MsgRow {
                source: None,
                packed_info: None,
                ..r
            })
            .collect();
        assert_eq!(lite, unpacked);
        // 最早的在前
        let mut export = acct.open_export_cursor("wxid_bob", 100, 0, 0).unwrap();
        let (exported, _) = export.next_batch().unwrap();
        let sourceless: Vec<MsgRow> = rows
            .into_iter()
            .rev()
            .map(|r| MsgRow { source: None, ..r })
            .collect();
        assert_eq!(exported, sourceless);
    }

    #[test]
    fn cursor_walks_all_messages_in_order_across_shards() {
        let (_dir, acct) = account("cursor");
        let mut c = acct
            .open_message_cursor("wxid_bob", 2, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        let mut all = Vec::new();
        let mut batches = 0;
        loop {
            let (rows, more) = c.next_batch().unwrap();
            batches += 1;
            all.extend(texts(&rows));
            if !more {
                break;
            }
        }
        assert_eq!(batches, 3);
        assert_eq!(all, ["hello", "img", "third", "fourth", "voice"]);
    }

    #[test]
    fn batches_go_on_until_nothing_is_left() {
        let (_dir, acct) = account("cursor-batches");
        let open = |session: &str, batch: i32| {
            acct.open_message_cursor(session, batch, Order::OldestFirst, 0, 0, Columns::All)
                .unwrap()
        };
        let batches = |cursor: MessageCursor<'_>| -> Vec<Vec<String>> {
            cursor
                .into_batches()
                .map(|rows| texts(&rows.unwrap()))
                .collect()
        };
        assert_eq!(
            batches(open("wxid_bob", 2)),
            [vec!["hello", "img"], vec!["third", "fourth"], vec!["voice"]]
        );
        // 最后一批正好满时，后面不再多读一批
        assert_eq!(batches(open("wxid_bob", 5)).len(), 1);
        assert_eq!(
            batches(open("wxid_nobody", 2)),
            [Vec::<String>::new()],
            "a cursor without messages has one empty batch"
        );
        let mut cursor = open("wxid_bob", 2);
        cursor.next_batch().unwrap();
        assert_eq!(
            batches(cursor),
            [vec!["third", "fourth"], vec!["voice"]],
            "the batches already read are not read again"
        );
    }

    #[test]
    fn batches_stop_at_the_one_that_failed() {
        use crate::fixture::{MsgSpec, T0};
        let text = |id: i64, at: i64| MsgSpec::text(id, "wxid_bob", at, "x");
        // 读第一批时发现分页变了（见 `batches_read_in_order_check_the_keys_too`），后面还有消息
        let seq = (T0 + 1) * 1000;
        let (_dir, acct) = export_world(
            "batch-error",
            &[vec![
                text(1, T0 + 9).with_sort_seq(seq),
                text(2, T0 + 1).with_sort_seq(seq),
                text(3, T0 + 20),
            ]],
        );
        let cursor = acct.open_export_cursor("wxid_bob", 2, 0, 0).unwrap();
        let read: Vec<Result<Vec<MsgRow>>> = cursor.into_batches().collect();
        assert_eq!(read.len(), 1, "{read:?}");
        let err = read[0].as_ref().unwrap_err();
        assert!(err.to_string().contains(KEYS_CHANGED), "{err}");
    }

    /// 每批两条、共三批的游标，以及游标释放后失效的弱引用。
    fn watched(acct: &Account) -> (MessageCursor<'_>, Weak<()>) {
        let cursor = acct
            .open_message_cursor("wxid_bob", 2, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        let alive = Arc::downgrade(&cursor.alive);
        (cursor, alive)
    }

    #[test]
    fn a_cursor_is_released_at_the_end_of_its_scope() {
        let (_dir, acct) = account("cursor-scope");
        let alive = {
            let (mut cursor, alive) = watched(&acct);
            cursor.next_batch().unwrap();
            cursor.page(1).unwrap();
            assert!(alive.upgrade().is_some(), "still in scope");
            alive
        };
        assert!(alive.upgrade().is_none());
    }

    #[test]
    fn a_cursor_is_released_with_its_batches() {
        let (_dir, acct) = account("cursor-loop");
        let (cursor, alive) = watched(&acct);
        let mut read = 0;
        for rows in cursor.into_batches() {
            assert!(alive.upgrade().is_some(), "still reading");
            read += rows.unwrap().len();
        }
        assert_eq!(read, 5);
        assert!(alive.upgrade().is_none(), "read to the end");

        let (cursor, alive) = watched(&acct);
        let mut batches = 0;
        for rows in cursor.into_batches() {
            batches += 1;
            if rows.unwrap().iter().any(|r| r.local_id == 1) {
                break;
            }
        }
        assert_eq!(batches, 1);
        assert!(alive.upgrade().is_none(), "stopped early");
    }

    #[test]
    fn a_cursor_is_released_when_an_error_is_passed_on() {
        fn fail_midway(mut cursor: MessageCursor<'_>) -> Result<usize> {
            let (rows, _) = cursor.next_batch()?;
            let wanted = rows
                .iter()
                .find(|r| r.content == "voice")
                .context("not in the first batch")?;
            Ok(wanted.content.len() + cursor.page(1)?.len())
        }
        let (_dir, acct) = account("cursor-question-mark");
        let (cursor, alive) = watched(&acct);
        assert!(fail_midway(cursor).is_err());
        assert!(alive.upgrade().is_none());
    }

    #[test]
    fn a_cursor_is_released_by_a_panic() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let (_dir, acct) = account("cursor-panic");
        let (mut cursor, alive) = watched(&acct);
        let outcome = catch_unwind(AssertUnwindSafe(move || {
            cursor.next_batch().unwrap();
            panic!("the caller failed between two batches");
        }));
        assert!(outcome.is_err());
        assert!(alive.upgrade().is_none());

        let (cursor, alive) = watched(&acct);
        let outcome = catch_unwind(AssertUnwindSafe(move || {
            for (n, rows) in cursor.into_batches().enumerate() {
                rows.unwrap();
                assert!(n < 1, "the caller failed at batch {n}");
            }
        }));
        assert!(outcome.is_err());
        assert!(alive.upgrade().is_none());
        // 账号照常可用，之后打开的游标不受影响
        let (cursor, _) = watched(&acct);
        assert_eq!(cursor.into_batches().count(), 3);
    }

    #[test]
    fn threads_share_one_cursor_and_release_it_once() {
        let (_dir, acct) = account("cursor-shared");
        let (cursor, alive) = watched(&acct);
        std::thread::scope(|s| {
            for page in 0..3 {
                let cursor = &cursor;
                s.spawn(move || assert!(!cursor.page(page).unwrap().is_empty()));
            }
        });
        assert_eq!(
            alive.strong_count(),
            1,
            "the threads borrowed the only cursor"
        );
        drop(cursor);
        assert!(alive.upgrade().is_none());
    }

    #[test]
    fn pages_by_number_match_the_batches_and_leave_the_cursor_alone() {
        let (_dir, acct) = account("cursor-pages");
        let mut c = acct
            .open_message_cursor("wxid_bob", 2, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        assert_eq!((c.message_count().unwrap(), c.batch_size()), (5, 2));
        // 乱序、重复和超出末尾的读取
        let page = |i| texts(&c.page(i).unwrap());
        assert_eq!(page(2), ["voice"]);
        assert_eq!(page(0), ["hello", "img"]);
        assert_eq!(page(1), ["third", "fourth"]);
        assert_eq!(page(1), ["third", "fourth"]);
        assert!(page(3).is_empty());
        // 顺序读取仍从开头开始
        let (rows, more) = c.next_batch().unwrap();
        assert_eq!(
            (texts(&rows), more),
            (vec!["hello".to_string(), "img".into()], true)
        );
    }

    #[test]
    fn parallel_page_reads_open_at_most_the_allowed_connections() {
        let (dir, acct) = account("cursor-parallel");
        acct.set_read_connections(3);
        let c = acct
            .open_message_cursor("wxid_bob", 1, Order::OldestFirst, 0, 0, Columns::All)
            .unwrap();
        let expected: Vec<Vec<String>> = (0..5).map(|i| texts(&c.page(i).unwrap())).collect();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for round in 0..20 {
                        let i = round % 5;
                        assert_eq!(texts(&c.page(i).unwrap()), expected[i]);
                    }
                });
            }
        });
        for shard in ["message/message_0.db", "message/message_1.db"] {
            let n = acct.snapshot_connections(&dir.join(shard));
            assert!((1..=3).contains(&n), "{shard}: {n} connections");
        }
    }

    #[test]
    fn cursor_honours_time_range_direction_and_lite() {
        let (_dir, acct) = account("range");
        // [day1, day3]（含两端），最新的在前，精简行
        let (begin, end) = ((T0 + DAY) as i32, (T0 + DAY * 3) as i32);
        let mut c = acct
            .open_message_cursor(
                "wxid_bob",
                10,
                Order::NewestFirst,
                begin,
                end,
                Columns::Lite,
            )
            .unwrap();
        let (rows, more) = c.next_batch().unwrap();
        assert!(!more);
        assert_eq!(texts(&rows), ["fourth", "third", "img"]);
        let first = &rows[0];
        assert!(first.packed_info.is_none() && first.source.is_none());
        assert!(!first.content.is_empty() && first.sender.is_some());
    }

    #[test]
    fn sender_filtered_cursor_reads_only_the_wanted_senders() {
        let (_dir, acct) = account("senders");
        let acct = acct.with_my_wxid(Some("wxid_me".into()));
        let read = |ok: &dyn Fn(&str) -> bool, mine: bool| -> Vec<String> {
            let mut c = acct
                .open_message_cursor_for_senders(
                    "wxid_bob",
                    100,
                    Order::OldestFirst,
                    (0, 0),
                    Columns::Lite,
                    (ok, mine),
                )
                .unwrap();
            let (rows, _) = c.next_batch().unwrap();
            texts(&rows)
        };
        // wxid_bob 写了按时间排的第 1、3、5 条消息，其余的是 wxid_me 写的
        assert_eq!(
            read(&|n| n == "wxid_bob", false),
            ["hello", "third", "voice"]
        );
        assert_eq!(read(&|n| n == "wxid_me", false), ["img", "fourth"]);
        assert_eq!(
            read(&|_| false, true),
            ["img", "fourth"],
            "the owner's own messages can be asked for separately"
        );
        assert_eq!(read(&|n| n == "wxid_bob", true).len(), 5);
        assert!(
            read(&|_| false, false).is_empty(),
            "nobody asked for: nothing read"
        );
        assert_eq!(read(&|_| true, false).len(), 5);
    }
}
