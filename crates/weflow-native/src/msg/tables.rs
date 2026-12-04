//! 消息库和会话在其中的表、读取这些表的 SQL，以及读出的行。

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use rusqlite::OptionalExtension;

use super::is_message_db;
use super::page::OffsetPosition;
use super::{table_name_for, Gaps, MsgTable, PageFrom, Readable, Shards};
use crate::db::Account;
use crate::msg_row::{int_sql, Columns, MsgRow, RowContext};

impl Account {
    /// `message/` 下的消息库，按编号升序：先是 `message_<n>.db`，然后是 `biz_message_<n>.db`。
    /// 没有 `message/` 时为空。
    ///
    /// # Errors
    ///
    /// 列不出 `message/` 中的文件。
    pub fn message_dbs(&self) -> Result<Vec<PathBuf>> {
        Ok(self.numbered_message_dbs()?.1)
    }

    /// 消息库的分片号（见 [`shard_name`](super::shard_name)）和路径（[`message_dbs`](Self::message_dbs)），
    /// 两者一一对应。
    fn numbered_message_dbs(&self) -> Result<(Vec<u32>, Vec<PathBuf>)> {
        Ok(self.numbered_files(is_message_db)?.into_iter().unzip())
    }

    /// `message/` 中的文件，按 `number` 由文件名得出的编号升序；文件名没有编号的不要，没有 `message/` 时为空。
    /// 列到一半失败同样是错误：少列一个分片，它的消息就整个不见了（#1534）。
    pub(crate) fn numbered_files(
        &self,
        number: impl Fn(&str) -> Option<u32>,
    ) -> Result<Vec<(u32, PathBuf)>> {
        let dir = self.db_path("message");
        let unlisted = || format!("cannot list {}", dir.display());
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(unlisted),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.with_context(unlisted)?;
            if let Some(n) = entry.file_name().to_str().and_then(&number) {
                found.push((n, entry.path()));
            }
        }
        found.sort();
        Ok(found)
    }

    /// 含有 `session_id` 的表的全部分片，最早的分片在前。
    ///
    /// # Errors
    ///
    /// 列不出消息库，或者某个分片的表结构读不出来时返回错误（微信改动了数据库时，以 `with_db` 重读之后为准）：
    /// 只有能读出、但没有这张表的分片才被略过。
    pub fn message_tables(&self, session_id: &str) -> Result<Vec<MsgTable>> {
        self.tables_of_session(session_id, &mut Shards::new(Gaps::Fail))
    }

    /// 同 [`message_tables`](Self::message_tables)，由 `shards` 决定列出之后不在了的分片怎么办。
    pub(crate) fn tables_of_session(
        &self,
        session_id: &str,
        shards: &mut Shards,
    ) -> Result<Vec<MsgTable>> {
        let table = table_name_for(session_id);
        let mut out = Vec::new();
        let (numbers, dbs) = self.numbered_message_dbs()?;
        self.prefetch(&dbs);
        for (shard, db) in numbers.into_iter().zip(dbs) {
            let hit = self.with_db(&db, |c| {
                Ok(c.query_row(
                    "select 1 from sqlite_master where type='table' and name=?1",
                    [&table],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
            });
            if shards.admit(shard, hit)?.unwrap_or(false) {
                out.push(MsgTable {
                    db,
                    table: table.clone(),
                    shard,
                });
            }
        }
        Ok(out)
    }

    /// 从一张消息表读取 [`MsgRow`] 各列的 `select` 语句，发送者从 `Name2Id` 查出。
    pub(crate) fn select_sql(t: &MsgTable, tail: &str) -> String {
        Self::select_sql_of(t, tail, Columns::All)
    }

    /// 读取 `which` 指定的列的 [`select_sql`](Self::select_sql)。
    pub(super) fn select_sql_of(t: &MsgTable, tail: &str, which: Columns) -> String {
        format!(
            "select {} from \"{}\" m left join Name2Id n on n.rowid = m.real_sender_id {tail}",
            MsgRow::columns(which),
            t.table
        )
    }

    /// 把 `indexed`（有 `sort_seq` 的行）和 `unsequenced`（没有 `sort_seq` 的行）两个
    /// [`select_sql`](Self::select_sql) 的结果按先后合成一条语句：每张表多一条语句就要多准备一次。
    pub(super) fn select_both_sql(t: &MsgTable, indexed: &str, unsequenced: &str) -> String {
        format!(
            "select * from ({}) union all select * from ({})",
            Self::select_sql(t, indexed),
            Self::select_sql(t, unsequenced)
        )
    }

    /// 在 `t` 上运行 `sql` 读出的行，`sql` 的 select 列表须是 [`MsgRow::columns`]。
    pub(crate) fn read_rows(
        &self,
        t: &MsgTable,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<MsgRow>> {
        let out = std::cell::RefCell::new(Vec::new());
        self.read_rows_each(
            t,
            sql,
            params,
            || out.borrow_mut().clear(),
            |row| out.borrow_mut().push(row),
        )?;
        Ok(out.into_inner())
    }

    /// 逐行交给 `each` 的 [`read_rows`](Self::read_rows)。查询在新的快照上重读时（见 `with_db`）从头开始：
    /// 每次尝试之前都先运行 `start`。
    pub(crate) fn read_rows_each(
        &self,
        t: &MsgTable,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
        mut start: impl FnMut(),
        mut each: impl FnMut(MsgRow),
    ) -> Result<()> {
        let is_me = |sender: &str| self.is_me(sender);
        let observe = |anomaly| self.observe(anomaly);
        let ctx = RowContext {
            table: t,
            is_me: &is_me,
            observe: &observe,
        };
        self.with_db(&t.db, |conn| {
            start();
            let mut stmt = conn
                .prepare(sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let mut rows = stmt.query(params)?;
            while let Some(row) = rows.next()? {
                each(MsgRow::read(row, &ctx)?);
            }
            Ok(())
        })
    }

    /// 逐行读出消息表 `t` 的全部消息，按表中存放的顺序交给 `each`，不读 `source` 和 `packed_info_data`。
    /// 表中缺少的列（见 [`MESSAGE_COLUMNS`](crate::schema::MESSAGE_COLUMNS)）读作空，没有 `Name2Id` 时不查发送者，
    /// 所以表结构不全的表也能读完。查询在新的快照上重读时从头开始：每次尝试之前都先运行 `start`。
    ///
    /// # Errors
    ///
    /// 所在的消息库无法打开、解密或查询。
    pub fn each_message(
        &self,
        t: &MsgTable,
        start: impl FnMut(),
        each: impl FnMut(MsgRow),
    ) -> Result<()> {
        let sql = self.with_db(&t.db, |c| whole_table_sql(c, t))?;
        self.read_rows_each(t, &sql, &[], start, each)
    }

    /// `session_id` 在 `since` 及之后发送、`condition`（消息表为 `m` 的 SQL 条件）保留的消息，每张表内最早的在前：
    /// 每张表最多 `limit` 条，各表依次排列。不知道什么时候发送的（时间缺失、为负或不是整数）都不取，
    /// 缺少要用的表或列的消息库跳过（[`Gaps::Skip`]）。给出 `only` 时只读这个分片号的库。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败），包括 `condition` 不是有效的 SQL。
    pub fn messages_where(
        &self,
        session_id: &str,
        since: i64,
        condition: &str,
        limit: usize,
        only: Option<u32>,
    ) -> Result<Readable<Vec<MsgRow>>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let tail = format!(
            "where m.create_time >= ?1 and ({condition}) and {} \
             order by m.create_time asc, m.sort_seq asc, m.local_id asc limit ?2",
            int_sql("m.create_time")
        );
        let mut shards = Shards::new(Gaps::Skip);
        let mut tables = self.tables_of_session(session_id, &mut shards)?;
        tables.retain(|t| only.is_none_or(|shard| t.shard == shard));
        let found = shards.read_each(&tables, |t| {
            let sql = Self::select_sql(t, &tail);
            self.read_rows(t, &sql, &[&since.max(0), &limit])
        })?;
        Ok(shards.into_readable(found.into_iter().flatten().collect()))
    }

    /// 合并全部分片后最新在前的一页消息：跳过 `offset` 条，最多取 `limit` 条（`limit` 不大于 0 时取全部）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn messages(&self, session_id: &str, limit: i32, offset: i32) -> Result<Vec<MsgRow>> {
        let (offset, limit) = (
            usize::try_from(offset).unwrap_or(0),
            usize::try_from(limit).unwrap_or(0),
        );
        let tables = self.message_tables(session_id)?;
        if offset > 0 {
            // 长会话中靠后的一页：逐行读完它前面的行，代价与偏移成正比（#486），
            // 所以只凭排序键找出它跳过的最后一条消息，再从那里往后翻页。
            match self.offset_position(&tables, offset, limit)? {
                OffsetPosition::At(pos) => {
                    return self.page_from(
                        &tables,
                        i32::try_from(limit).unwrap_or(i32::MAX),
                        PageFrom::Before(pos),
                    );
                }
                OffsetPosition::Past => return Ok(Vec::new()),
                OffsetPosition::Unusual => {}
            }
        }
        self.newest_rows(&tables, offset, limit)
    }

    /// 最新的 `limit` 条消息，最新的在前，与 [`messages`](Self::messages) 的第一页相同；
    /// 缺少要用的表或列的消息库跳过（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn latest_messages(&self, session_id: &str, limit: usize) -> Result<Readable<Vec<MsgRow>>> {
        let mut shards = Shards::new(Gaps::Skip);
        let tables = self.tables_of_session(session_id, &mut shards)?;
        let found = self.newest_readable(&tables, 0, limit, &mut shards)?;
        Ok(shards.into_readable(found))
    }

    /// `session_ids` 中每个会话的 [`message_tables`](Self::message_tables)，顺序与 `session_ids` 相同。
    /// 多个会话在一次列出的全部分片的表中查找（[`message_tables_by_name`](Self::message_tables_by_name)），
    /// 每个分片的表结构只读一次，不是每个会话读一次。
    pub(crate) fn message_tables_of(&self, session_ids: &[String]) -> Result<Vec<Vec<MsgTable>>> {
        self.tables_of_sessions(session_ids, Gaps::Fail)
    }

    /// 同 [`message_tables_of`](Self::message_tables_of)，由 `gaps` 决定列出之后不在了的分片怎么办。
    pub(crate) fn tables_of_sessions(
        &self,
        session_ids: &[String],
        gaps: Gaps,
    ) -> Result<Vec<Vec<MsgTable>>> {
        let mut shards = Shards::new(gaps);
        match session_ids {
            [] => Ok(Vec::new()),
            [one] => Ok(vec![self.tables_of_session(one, &mut shards)?]),
            many => {
                let by_name = self.tables_by_name(&mut shards)?;
                Ok(many
                    .iter()
                    .map(|sid| {
                        by_name
                            .get(&table_name_for(sid))
                            .cloned()
                            .unwrap_or_default()
                    })
                    .collect())
            }
        }
    }

    /// 账号的全部消息表，按表名（会话的 [`table_name_for`]）分组，最早的分片在前：每个数据库只读一次，
    /// 用于跨会话的列表（#178）。
    ///
    /// # Errors
    ///
    /// 列不出消息库，或者某个分片的表结构读不出来。
    pub fn message_tables_by_name(&self) -> Result<HashMap<String, Vec<MsgTable>>> {
        self.tables_by_name(&mut Shards::new(Gaps::Fail))
    }

    /// 同 [`message_tables_by_name`](Self::message_tables_by_name)，由 `shards` 决定列出之后不在了的分片怎么办。
    fn tables_by_name(&self, shards: &mut Shards) -> Result<HashMap<String, Vec<MsgTable>>> {
        let (numbers, dbs) = self.numbered_message_dbs()?;
        self.prefetch(&dbs);
        let mut out: HashMap<String, Vec<MsgTable>> = HashMap::new();
        for (shard, db) in numbers.into_iter().zip(dbs) {
            let names = self.with_db(&db, |c| {
                let mut stmt = c.prepare(
                    "select name from sqlite_master where type = 'table' and name like 'Msg\\_%' escape '\\'",
                )?;
                let names = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(names)
            });
            for table in shards.admit(shard, names)?.unwrap_or_default() {
                out.entry(table.clone()).or_default().push(MsgTable {
                    db: db.clone(),
                    table,
                    shard,
                });
            }
        }
        Ok(out)
    }
}

/// 读出 `t` 全部行的 [`MsgRow::columns`]（[`Columns::Lite`]）的语句，表中没有的列选作 `null`，
/// 分片中没有可用的 `Name2Id` 或表中没有 `real_sender_id` 时发送者为 `null`。
fn whole_table_sql(conn: &rusqlite::Connection, t: &MsgTable) -> Result<String> {
    let have = crate::schema::columns_of(conn, &t.table)?.unwrap_or_default();
    let names = crate::schema::columns_of(conn, "Name2Id")?.unwrap_or_default();
    let col = |name: &str| {
        if have.contains(name) {
            format!("m.{name}")
        } else {
            "null".to_string()
        }
    };
    let (sender, join) = if names.contains("user_name") && have.contains("real_sender_id") {
        (
            "n.user_name",
            "left join Name2Id n on n.rowid = m.real_sender_id",
        )
    } else {
        ("null", "")
    };
    Ok(format!(
        "select {}, {}, {}, {}, {}, {}, {}, {}, null, null, {sender} from \"{}\" m {join}",
        col("local_id"),
        col("server_id"),
        col("local_type"),
        col("sort_seq"),
        col("create_time"),
        col("status"),
        col("compress_content"),
        col("message_content"),
        t.table
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::TestDir;
    use crate::msg::shard_name;
    use crate::msg::tests::{account, texts, CIPHER};
    use crate::sqlcipher::testutil::{encrypt_db, plain_db_with, KEY};

    #[test]
    fn biz_message_databases_are_read_with_numbers_of_their_own() {
        let root = TestDir::new("weflow-msg-biz");
        let f = crate::fixture::Fixture::new(&root, "wxid_me_ab12");
        let spec = |text| vec![crate::fixture::MsgSpec::text(1, "gh_a", 100, text)];
        f.message_shard(0, &[("gh_a", spec("plain"))]);
        f.biz_message_db(0, &[("gh_a", spec("biz"))]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        assert_eq!(acct.message_dbs().unwrap().len(), 2);
        assert_eq!(acct.message_tables("gh_a").unwrap().len(), 2);
        let rows = acct.messages("gh_a", 0, 0).unwrap();
        let names: Vec<String> = rows.iter().map(|r| shard_name(r.shard)).collect();
        assert_eq!(rows.len(), 2);
        assert!(names.contains(&"message_0".to_string()), "{names:?}");
        assert!(names.contains(&"biz_message_0".to_string()), "{names:?}");
    }

    #[test]
    fn shards_are_discovered_and_merged_newest_first() {
        let (_dir, acct) = account("merge");
        assert_eq!(
            acct.message_dbs().unwrap().len(),
            2,
            "message_fts.db must not count as a shard"
        );
        assert_eq!(acct.message_tables("wxid_bob").unwrap().len(), 2);
        assert!(acct.message_tables("wxid_nobody").unwrap().is_empty());
        assert_eq!(acct.message_count("wxid_bob").unwrap(), 5);
        assert_eq!(
            texts(&acct.messages("wxid_bob", 3, 0).unwrap()),
            ["voice", "fourth", "third"]
        );
        assert_eq!(
            texts(&acct.messages("wxid_bob", 10, 3).unwrap()),
            ["img", "hello"]
        );
        assert!(acct.messages("wxid_bob", 10, 5).unwrap().is_empty());
    }

    /// 列不出消息库和媒体库是错误，不当作没有；没有 `message/` 的账号没有消息库。
    #[test]
    fn a_message_folder_that_cannot_be_listed_fails_the_lookup() {
        let dir = TestDir::new("weflow-msg-unlisted");
        let acct = Account::new(dir.path(), &crate::db::hex(&KEY)).unwrap();
        assert!(acct.message_dbs().unwrap().is_empty());
        assert!(acct.message_tables("wxid_1").unwrap().is_empty());
        assert_eq!(acct.voice_data(1, 1, 1, &[]).unwrap(), "");
        std::fs::write(dir.join("message"), b"not a folder").unwrap();
        for failed in [
            acct.message_dbs().err(),
            acct.message_tables("wxid_1").err(),
            acct.message_tables_by_name().err(),
            acct.media_dbs().err(),
            acct.voice_data(1, 1, 1, &[]).err(),
            acct.schema_gaps().err(),
        ] {
            let message = format!("{:#}", failed.unwrap());
            assert!(message.contains("cannot list"), "{message}");
        }
    }

    /// 表结构读不出来的分片是错误，不当作没有这个会话的分片：否则导出会悄无声息地漏掉整个数据库。
    #[test]
    fn a_shard_whose_schema_cannot_be_read_fails_the_lookup() {
        let dir = TestDir::new("weflow-msg-unreadable-schema");
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let plain = plain_db_with(|c| {
            // 表足够多，表结构要占第一页之外的页
            for i in 0..300 {
                let table = table_name_for(&format!("wxid_{i}"));
                c.execute_batch(&format!(
                    "create table \"{table}\"(local_id integer primary key, message_content text)"
                ))
                .unwrap();
            }
        });
        let mut enc = encrypt_db(&plain, &CIPHER);
        assert!(enc.len() > 2 * crate::sqlcipher::PAGE_SIZE);
        // 除第一页外每一页的 HMAC 都校验失败，如同写到一半的页
        for page in enc.chunks_mut(crate::sqlcipher::PAGE_SIZE).skip(1) {
            page[100] ^= 0xff;
        }
        std::fs::write(dir.join("message/message_0.db"), &enc).unwrap();
        let acct = Account::new(dir.path(), &crate::db::hex(&KEY)).unwrap();
        assert!(acct.message_tables("wxid_1").is_err());
        assert!(acct.message_tables("wxid_nobody").is_err());
    }

    /// 读一张表的全部消息时，表中缺少的列读作空，其余照常读出。
    #[test]
    fn a_whole_table_is_read_even_without_some_columns() {
        use crate::fixture::{Fixture, MsgSpec, T0};
        let root = TestDir::new("weflow-msg-each");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let msgs = vec![
            MsgSpec::text(1, "wxid_bob", T0, "first"),
            MsgSpec::text(2, "wxid_me", T0 + 1, "second").compressed(),
            MsgSpec::text(3, "", T0 + 2, "<msg/>").of_type(10000),
        ];
        f.message_shard(0, &[("wxid_bob", msgs.clone())]);
        f.message_shard_lacking(1, &[("wxid_bob", msgs)], &["status", "source"]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        for t in acct.message_tables("wxid_bob").unwrap() {
            let rows = std::cell::RefCell::new(Vec::new());
            acct.each_message(
                &t,
                || rows.borrow_mut().clear(),
                |row| rows.borrow_mut().push(row),
            )
            .unwrap();
            let mut rows = rows.into_inner();
            rows.sort_by_key(|r| r.local_id);
            let read: Vec<(i64, &str, Option<&str>)> = rows
                .iter()
                .map(|r| (r.local_type, r.content.as_str(), r.sender.as_deref()))
                .collect();
            assert_eq!(
                read,
                [
                    (1, "first", Some("wxid_bob")),
                    (1, "second", Some("wxid_me")),
                    (10000, "<msg/>", None),
                ],
                "{}",
                shard_name(t.shard)
            );
            let status: Vec<Option<i64>> = rows.iter().map(|r| r.status).collect();
            let want = if t.shard == 0 { Some(2) } else { None };
            assert_eq!(status, [want; 3]);
        }
    }

    #[test]
    fn messages_where_keeps_what_the_condition_does_from_a_time_on() {
        let (_dir, acct) = account("where");
        let all: Vec<MsgRow> = acct.messages("wxid_bob", 0, 0).unwrap();
        let since = all.iter().filter_map(|m| m.create_time).min().unwrap() + 1;
        let kept: Vec<MsgRow> = acct
            .messages_where("wxid_bob", since, "m.local_type = 1", 1000, None)
            .unwrap()
            .found;
        let mut want: Vec<i64> = all
            .iter()
            .filter(|m| m.local_type == 1 && m.create_time.unwrap_or(0) >= since)
            .map(|m| m.local_id)
            .collect();
        let mut got: Vec<i64> = kept.iter().map(|m| m.local_id).collect();
        assert!(!got.is_empty());
        want.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, want);
        // 每张表最多 `limit` 条，取最早的
        let one: Vec<MsgRow> = acct
            .messages_where("wxid_bob", 0, "1", 1, None)
            .unwrap()
            .found;
        let tables = acct.message_tables("wxid_bob").unwrap().len();
        assert!(!one.is_empty() && one.len() <= tables);
    }

    /// 整数列中存了其他类型的单元格读作缺失，并且被计数。
    #[test]
    fn odd_integer_cells_are_absent_and_counted() {
        use crate::fixture::T0;
        use crate::msg_row::odd_cell_count;
        let root = TestDir::new("weflow-odd-cells");
        let fixture = crate::fixture::Fixture::new(&root, "wxid_synthetic_ab12");
        let table = table_name_for("wxid_bob");
        let plain = plain_db_with(|conn| {
            conn.execute_batch(&format!(
                "create table Name2Id(user_name text);
                 insert into Name2Id values ('wxid_bob');
                 create table \"{table}\"(local_id integer primary key, server_id, local_type integer, sort_seq,
                     create_time integer, status integer, real_sender_id integer, compress_content, message_content,
                     source, packed_info_data);
                 insert into \"{table}\"(local_id, server_id, local_type, sort_seq, create_time, real_sender_id,
                     message_content) values (1, 'not a number', 1, 1.5, {T0}, 1, 'odd');"
            ))
            .unwrap();
        });
        std::fs::write(
            fixture.db_storage().join("message/message_0.db"),
            encrypt_db(&plain, &CIPHER),
        )
        .unwrap();
        let acct = Account::new(fixture.db_storage(), &fixture.key_hex()).unwrap();
        let before = odd_cell_count();
        let rows: Vec<MsgRow> = acct.messages("wxid_bob", 0, 0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].server_id, rows[0].sort_seq), (None, None));
        assert_eq!(rows[0].key(), (T0 * 1000, T0, 1));
        assert!(odd_cell_count() >= before + 2);
    }

    #[test]
    fn the_tables_of_several_conversations_are_those_of_each() {
        let (_dir, acct) = account("tables-of");
        let ids: Vec<String> = ["wxid_bob", "wxid_nobody", "wxid_bob"]
            .map(String::from)
            .to_vec();
        let places = |ts: &[MsgTable]| -> Vec<(PathBuf, String, u32)> {
            ts.iter()
                .map(|t| (t.db.clone(), t.table.clone(), t.shard))
                .collect()
        };
        let got = acct.message_tables_of(&ids).unwrap();
        assert_eq!(got.len(), ids.len());
        for (sid, ts) in ids.iter().zip(&got) {
            assert_eq!(
                places(ts),
                places(&acct.message_tables(sid).unwrap()),
                "{sid}"
            );
        }
        assert_eq!(
            got[0].iter().map(|t| t.shard).collect::<Vec<_>>(),
            [0, 1],
            "both shards, oldest first"
        );
        assert_eq!(
            places(&acct.message_tables_of(&ids[..1]).unwrap()[0]),
            places(&got[0])
        );
        assert!(acct.message_tables_of(&[]).unwrap().is_empty());
    }
}
