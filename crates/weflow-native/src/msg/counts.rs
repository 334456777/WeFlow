//! 消息的数量：每个会话的、每天的，以及有消息的日期。

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use rusqlite::Row;

use super::{Gaps, MsgTable, Shards};
use crate::cell::{int_of, opt_text_of};
use crate::db::Account;
use crate::msg_row::sent_sql;

/// 一刻钟的秒数：换算消息的本地日期时的步长。
const QUARTER: i64 = 900;

impl Account {
    /// 会话的各个消息表的行数之和，最多为 `i32::MAX`；读取时不在了的消息库或表跳过（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn message_count(&self, session_id: &str) -> Result<i32> {
        let mut shards = Shards::new(Gaps::Skip);
        let tables = self.tables_of_session(session_id, &mut shards)?;
        self.count_rows(&tables, &mut shards)
    }

    /// `session_ids` 中每个会话的 [`Self::message_count`]，以会话的用户名为键。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn session_message_counts(&self, session_ids: &[String]) -> Result<HashMap<String, i32>> {
        let mut shards = Shards::new(Gaps::Fail);
        session_ids
            .iter()
            .zip(self.message_tables_of(session_ids)?)
            .map(|(id, tables)| Ok((id.clone(), self.count_rows(&tables, &mut shards)?)))
            .collect()
    }

    /// `tables` 的行数之和，最多为 `i32::MAX`；由 `shards` 决定不在了的表怎么办。
    fn count_rows(&self, tables: &[MsgTable], shards: &mut Shards) -> Result<i32> {
        let counts = shards.read_each(tables, |t| {
            let sql = format!("select count(*) as n from \"{}\"", t.table);
            self.query_as(&t.db, &sql, &[], |_| |row: &Row<'_>| row.get::<_, i64>(0))
        })?;
        let total: i64 = counts.into_iter().flatten().sum();
        Ok(i32::try_from(total).unwrap_or(i32::MAX))
    }

    /// 按本地时间每天的消息数，以日期 `YYYY-MM-DD` 为键；没有消息的日期不列出。
    ///
    /// 只读取每条消息的时间：经 `leaf_scan` 读取，它只解密每页中存放时间的字节；它读不了的表改用 SQL 统计。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败），包括扫描到的页的 HMAC 校验失败。
    pub fn session_message_date_counts(&self, session_id: &str) -> Result<BTreeMap<String, i64>> {
        self.date_counts(session_id, Gaps::Fail)
    }

    /// [`session_message_date_counts`](Self::session_message_date_counts)，由 `gaps` 决定缺少表或列的库怎么办。
    fn date_counts(&self, session_id: &str, gaps: Gaps) -> Result<BTreeMap<String, i64>> {
        let mut shards = Shards::new(gaps);
        let tables = self.tables_of_session(session_id, &mut shards)?;
        let each = shards.read_each(&tables, |t| match self.date_counts_by_scan(t)? {
            Some(days) => Ok(days),
            None => self.date_counts_by_sql(t),
        })?;
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        for (d, n) in each.into_iter().flatten() {
            *counts.entry(d).or_default() += n;
        }
        Ok(counts)
    }

    /// 用 `leaf_scan` 读出的时间，按本地日期统计一张表中时间为正的消息：先按一刻钟计数，每一刻钟的本地日期再由
    /// SQLite 的 `localtime` 给出（现今每个时区与 UTC 都相差整数个一刻钟，时区的切换也在一刻钟的整点）。
    /// 扫描读不了这张表时为 `None`。
    fn date_counts_by_scan(&self, t: &MsgTable) -> Result<Option<Vec<(String, i64)>>> {
        let parts = self.read_db(
            &t.db,
            |conn| crate::leaf_scan::target(conn, &t.table, &["create_time"]),
            |file, target| {
                let Some((root, columns)) = target else {
                    return Ok(None);
                };
                crate::leaf_scan::int_columns(
                    file,
                    root,
                    &columns,
                    HashMap::<i64, i64>::new,
                    |quarters, cells| {
                        if let Some(time) = cells[0].filter(|&time| time > 0) {
                            *quarters.entry(time / QUARTER).or_default() += 1;
                        }
                    },
                )
            },
        )?;
        let Some(parts) = parts else {
            return Ok(None);
        };
        let mut quarters: HashMap<i64, i64> = HashMap::new();
        for part in parts {
            for (q, n) in part {
                *quarters.entry(q).or_default() += n;
            }
        }
        let list = serde_json::to_string(&quarters.keys().collect::<Vec<_>>())?;
        let sql = format!(
            "select value, date(value * {QUARTER}, 'unixepoch', 'localtime') from json_each(?1)"
        );
        self.with_db(&t.db, |conn| {
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query([&list])?;
            let mut days: HashMap<String, i64> = HashMap::new();
            while let Some(r) = rows.next()? {
                if let (rusqlite::types::ValueRef::Integer(q), Some(d)) =
                    (r.get_ref(0)?, r.get_ref(1)?.as_str_or_null()?)
                {
                    *days.entry(d.to_string()).or_default() +=
                        quarters.get(&q).copied().unwrap_or(0);
                }
            }
            Ok(Some(days.into_iter().collect()))
        })
    }

    /// 用 SQL 做 [`date_counts_by_scan`](Self::date_counts_by_scan) 的统计，用于扫描读不了的表。
    fn date_counts_by_sql(&self, t: &MsgTable) -> Result<Vec<(String, i64)>> {
        let sql = format!(
            "select date(q * {QUARTER}, 'unixepoch', 'localtime') as d, sum(n) as n from \
             (select create_time / {QUARTER} as q, count(*) as n from \"{}\" where {} group by q) \
             group by d",
            t.table,
            sent_sql("create_time")
        );
        let days = self.query_as(&t.db, &sql, &[], |_| {
            |row: &Row<'_>| {
                let count = int_of(row.get_ref(1)?).unwrap_or(0);
                Ok(opt_text_of(row.get_ref(0)?).map(|day| (day, count)))
            }
        })?;
        Ok(days.into_iter().flatten().collect())
    }

    /// 至少有一条消息的日期 `YYYY-MM-DD`，按日期升序；没有时间的列的消息库跳过（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 同 [`session_message_date_counts`](Self::session_message_date_counts)。
    pub fn message_dates(&self, session_id: &str) -> Result<Vec<String>> {
        let counts = self.date_counts(session_id, Gaps::Skip)?;
        Ok(counts.into_keys().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::hex;
    use crate::fixture::TestDir;
    use crate::msg::table_name_for;
    use crate::msg::tests::{account, keyed_account, shard, CIPHER, T0};
    use crate::sqlcipher::testutil::{
        encrypt_db, encrypt_page, encrypted_wal_header, plain_connection, plain_db_with,
        plain_image, push_wal_frame, KEY,
    };
    use crate::sqlcipher::PAGE_SIZE;
    use rusqlite::Connection;

    /// 消息表 `t`：微信的几列，`create_time` 没有类型。
    const MESSAGES: &str = "create table \"t\"(local_id integer primary key, server_id integer, local_type integer,
        sort_seq integer, real_sender_id integer, create_time, status integer, message_content text);";

    /// 只有一个数据库、一个会话（`session`）的账号：`sql` 在 `Name2Id` 之外建表并写入行，其中会话的消息表写作 `"t"`；
    /// 加密后的文件写入磁盘之前先交给 `damage`。
    fn table_account(
        tag: &str,
        session: &str,
        sql: &str,
        damage: impl FnOnce(&[u8], &mut Vec<u8>),
    ) -> (TestDir, Account) {
        let dir = TestDir::new(&format!("weflow-scan-{tag}"));
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let sql = sql.replace("\"t\"", &format!("\"{}\"", table_name_for(session)));
        let plain = plain_db_with(move |c: &Connection| {
            c.execute_batch(&format!(
                "create table Name2Id(user_name text primary key, is_session integer); {sql}"
            ))
            .unwrap();
        });
        let mut file = encrypt_db(&plain, &CIPHER);
        damage(&plain, &mut file);
        std::fs::write(dir.join("message/message_0.db"), file).unwrap();
        let acct = Account::new(dir.path(), &hex(&KEY)).unwrap();
        (dir, acct)
    }

    /// `wxid_bob` 的消息表是 [`MESSAGES`]、行由 `fill` 写入的 [`table_account`]。
    fn scanned_account(
        tag: &str,
        fill: &str,
        damage: impl FnOnce(&[u8], &mut Vec<u8>),
    ) -> (TestDir, Account) {
        table_account(tag, "wxid_bob", &format!("{MESSAGES} {fill}"), damage)
    }

    /// `plain` 中最后一个表的叶子页的页号：消息按 `local_id` 的顺序写入，最新的消息在这一页。
    fn last_leaf(plain: &[u8]) -> u32 {
        let index = (1..plain.len() / PAGE_SIZE)
            .rev()
            .find(|&i| plain[i * PAGE_SIZE] == 13)
            .expect("a table leaf page");
        u32::try_from(index + 1).unwrap()
    }

    /// `wxid_bob` 的消息分在两处的账号：主文件是 `before` 写入后的状态（上一次 checkpoint），之后 `after`
    /// 改写的页和新分配的页只在 WAL 里，作为一个已提交的事务。`damaged` 对 WAL 之后状态的明文和页号返回真时，
    /// 这一页在 WAL 中的副本被改动一个字节，HMAC 对不上（帧的校验和照改动后的字节计算，所以这一帧仍被采用）。
    /// 还返回 WAL 之后状态的明文。
    fn wal_account(
        tag: &str,
        before: &str,
        after: &str,
        damaged: impl Fn(&[u8], u32) -> bool,
    ) -> (TestDir, Account, Vec<u8>) {
        let dir = TestDir::new(&format!("weflow-scan-{tag}"));
        std::fs::create_dir_all(dir.join("message")).unwrap();
        let table = format!("\"{}\"", table_name_for("wxid_bob"));
        let conn = plain_connection();
        conn.execute_batch(
            &format!("create table Name2Id(user_name text primary key, is_session integer); {MESSAGES} {before}")
                .replace("\"t\"", &table),
        )
        .unwrap();
        let old = plain_image(&conn);
        conn.execute_batch(&after.replace("\"t\"", &table)).unwrap();
        let new = plain_image(&conn);
        std::fs::write(dir.join("message/message_0.db"), encrypt_db(&old, &CIPHER)).unwrap();
        let pages = u32::try_from(new.len() / PAGE_SIZE).unwrap();
        let page = |pgno: u32| (pgno as usize - 1) * PAGE_SIZE..pgno as usize * PAGE_SIZE;
        let changed: Vec<u32> = (1..=pages)
            .filter(|&pgno| old.get(page(pgno)) != new.get(page(pgno)))
            .collect();
        let mut wal = encrypted_wal_header((7, 8));
        for (i, &pgno) in changed.iter().enumerate() {
            let mut enc = encrypt_page(&CIPHER, pgno, &new[page(pgno)], [0x33; 16]);
            if damaged(&new, pgno) {
                enc[1000] ^= 0x20;
            }
            let commit = if i + 1 == changed.len() { pages } else { 0 };
            push_wal_frame(&mut wal, pgno, commit, (7, 8), &enc);
        }
        std::fs::write(dir.join("message/message_0.db-wal"), wal).unwrap();
        let acct = Account::new(dir.path(), &hex(&KEY)).unwrap();
        (dir, acct, new)
    }

    /// 上一次 checkpoint 之后写入的 3000 条消息，以及改了发送时间的 100 条旧消息。
    const NEWER_ROWS: &str =
        "with recursive n(i) as (select 6001 union all select i + 1 from n where i < 9000)
        insert into \"t\"(local_id, local_type, sort_seq, create_time, message_content)
        select i, 1, i * 1000, 1735000000 + i * 600, printf('new %d', i) from n;
        update \"t\" set create_time = 1736000000 where local_id between 100 and 199;";

    /// 跨一年多的 6000 行：B 树有好几层，每 40 行中有一行的文字长到要用溢出页，有的行时间为 null、0 或负数。
    const MANY_ROWS: &str =
        "with recursive n(i) as (select 1 union all select i + 1 from n where i < 6000)
        insert into \"t\"(local_id, local_type, sort_seq, create_time, message_content)
        select i, 1, i * 1000,
               case when i % 97 = 0 then null when i % 89 = 0 then 0 when i % 83 = 0 then -5
                    else 1700000000 + (i * 7919) % 34000000 end,
               case when i % 40 = 0 then printf('%.6000c', 'x') else printf('m%d', i) end
        from n;";

    fn sorted(mut days: Vec<(String, i64)>) -> Vec<(String, i64)> {
        days.sort();
        days
    }

    #[test]
    fn date_counts_from_the_leaf_scan_are_those_of_sql() {
        let (_dir, acct) = scanned_account("many", MANY_ROWS, |_, _| {});
        let t = &acct.message_tables("wxid_bob").unwrap()[0];
        let scanned = acct
            .date_counts_by_scan(t)
            .unwrap()
            .expect("the scan reads the table");
        assert!(scanned.len() > 300, "{} days", scanned.len());
        assert_eq!(sorted(scanned), sorted(acct.date_counts_by_sql(t).unwrap()));
    }

    #[test]
    fn statistics_from_the_leaf_scan_are_those_of_sql() {
        // 发送者有账号所有者、其他人、未知的和没有的；类型有 null、0 和其他值
        let fill = format!(
            "{MANY_ROWS}
             insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_bob'), (3, 'wxid_carol');
             update \"t\" set real_sender_id = case when local_id % 11 = 0 then null else local_id % 5 end,
                 local_type = case when local_id % 13 = 0 then null when local_id % 17 = 0 then 0
                                   else 1 + local_id % 4 end;"
        );
        let (_dir, acct) = scanned_account("stats", &fill, |_, _| {});
        let acct = acct.with_my_wxid(Some("wxid_me".into()));
        let ids = vec!["wxid_bob".to_string()];
        let read = |acct: &Account| {
            let (b, e) = (1_705_000_000, 1_720_000_000);
            (
                acct.aggregate_stats(&ids, 0, 0).unwrap(),
                acct.annual_report_stats(&ids, b, e).unwrap(),
                acct.session_totals(&ids, b, e).unwrap(),
                acct.available_years(&ids).unwrap(),
                acct.group_stats("wxid_bob", 0, e, Gaps::Fail).unwrap(),
            )
        };
        let scanned = read(&acct);
        assert!(scanned.0.total > 5000);
        assert!(scanned.0.sent > 0);
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(true));
        let by_sql = read(&acct);
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(false));
        assert_eq!(scanned, by_sql);
    }

    #[test]
    fn annual_extras_from_the_leaf_scan_are_those_of_sql() {
        // 账号所有者的文字：重复的短语、前后有空格的、长的、在溢出页上的、像压缩数据的 blob、null；
        // 其他人的文字和其他类型的消息；缺少类型的行
        let fill = format!(
            "{MANY_ROWS}
             insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_bob');
             update \"t\" set real_sender_id = case when local_id % 3 = 0 then 2 else 1 end,
                 local_type = case when local_id % 13 = 0 then null when local_id % 7 = 0 then 3 else 1 end,
                 sort_seq = case when local_id % 19 = 0 then 0 else sort_seq end;
             update \"t\" set message_content = case
                 when local_id % 40 = 0 then message_content
                 when local_id % 41 = 0 then printf('%.300c', 'y')
                 when local_id % 43 = 0 then '   p' || (local_id % 5) || '   '
                 when local_id % 47 = 0 then x'6869'
                 when local_id % 53 = 0 then null
                 else 'p' || (local_id % 37) end;"
        );
        let (_dir, acct) = scanned_account("extras", &fill, |_, _| {});
        let acct = acct.with_my_wxid(Some("wxid_me".into()));
        let ids = vec!["wxid_bob".to_string()];
        let read = |acct: &Account| {
            (
                acct.annual_report_extras(&ids, 0, 0, 1_701_000_000, 1_701_086_399)
                    .unwrap(),
                acct.annual_report_extras(&ids, 1_705_000_000, 1_720_000_000, 0, 0)
                    .unwrap(),
            )
        };
        let scanned = read(&acct);
        assert!(!scanned.0.phrases.is_empty());
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(true));
        let by_sql = read(&acct);
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(false));
        assert_eq!(scanned, by_sql);
    }

    #[test]
    fn a_time_that_is_not_an_integer_is_counted_through_sql() {
        for (tag, time) in [
            ("text", "'1700000000'"),
            ("real", "1700000000.5"),
            ("blob", "x'31'"),
        ] {
            let fill =
                format!("{MANY_ROWS} update \"t\" set create_time = {time} where local_id = 3000;");
            let (_dir, acct) = scanned_account(tag, &fill, |_, _| {});
            let t = &acct.message_tables("wxid_bob").unwrap()[0];
            assert!(acct.date_counts_by_scan(t).unwrap().is_none(), "{tag}");
            let counts = acct.session_message_date_counts("wxid_bob").unwrap();
            let by_sql: BTreeMap<String, i64> =
                acct.date_counts_by_sql(t).unwrap().into_iter().collect();
            assert_eq!(counts, by_sql, "{tag}");
        }
    }

    /// 发送时间不是整数的消息没有发送时间，哪一种统计都不算它们：与账号里没有它们时相同（#1645）。
    #[test]
    fn messages_whose_send_time_is_not_an_integer_are_in_no_statistics() {
        let whole = "insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_bob'), (3, 'wxid_carol');
            insert into \"t\"(local_id, local_type, sort_seq, real_sender_id, create_time, message_content)
            values (1, 1, 1700000000000, 2, 1700000000, 'a'), (2, 3, 1700000060000, 1, 1700000060, 'b'),
                   (3, 1, 1700090000000, 1, 1700090000, 'c'), (4, 1, 0, 2, 0, 'd'), (5, 1, 0, 2, -9, 'e');";
        let odd = "insert into \"t\"(local_id, local_type, sort_seq, real_sender_id, create_time, message_content)
            values (11, 34, 1800000000000, 3, 'x', 'f'), (12, 34, 1800000000000, 3, 1600000000.5, 'g'),
                   (13, 34, 1800000000000, 3, x'31', 'h'), (14, 1, 1800000000000, 1, '1800000000', 'i');";
        for session in ["wxid_bob", "room@chatroom"] {
            let ids = vec![session.to_string()];
            let account = |tag: &str, sql: &str| {
                let sql = format!("{MESSAGES} {sql}");
                let (dir, acct) = table_account(tag, session, &sql, |_, _| {});
                (dir, acct.with_my_wxid(Some("wxid_me".into())))
            };
            let read = |acct: &Account, (begin, end): (i64, i64)| {
                (
                    (
                        acct.aggregate_stats(&ids, begin, end).unwrap(),
                        acct.annual_report_stats(&ids, begin, end).unwrap(),
                        acct.session_totals(&ids, begin, end).unwrap(),
                        acct.session_message_type_stats_batch(&ids, begin, end)
                            .unwrap(),
                        acct.group_stats(session, begin, end, Gaps::Fail).unwrap(),
                    ),
                    (
                        acct.annual_report_extras(&ids, begin, end, 0, 0).unwrap(),
                        acct.dual_report_stats(session, begin, end).unwrap(),
                        acct.available_years(&ids).unwrap(),
                        acct.session_message_date_counts(session).unwrap(),
                        acct.message_table_stats(session).unwrap()[0].times,
                    ),
                )
            };
            let (_whole_dir, whole_acct) = account("whole-times", whole);
            let (_odd_dir, odd_acct) = account("odd-times", &format!("{whole} {odd}"));
            for range in [
                (0, 0),
                (1, 0),
                (0, 1_900_000_000),
                (1_500_000_000, 1_900_000_000),
            ] {
                let want = read(&whole_acct, range);
                assert_eq!(want.0 .0.total, 3, "{range:?}");
                assert_eq!(read(&odd_acct, range), want, "{session} {range:?}");
            }
        }
    }

    #[test]
    fn a_leaf_page_damaged_on_disk_fails_the_date_counts() {
        // 文件中最后一个表叶页属于这个会话：它的行是最后写入的
        let (_dir, acct) = scanned_account("damaged", MANY_ROWS, |plain, file| {
            // 改动页内远在扫描所解密的单元格开头字节之后的一个字节
            file[(last_leaf(plain) as usize - 1) * PAGE_SIZE + 3000] ^= 0x40;
        });
        let err = acct.session_message_date_counts("wxid_bob").unwrap_err();
        assert!(format!("{err:#}").contains("HMAC"), "{err:#}");
    }

    /// 扫描读不了的几种消息表：时间列是后加的（加列之前写入、之后没再改过的行里没有它）、时间列排在长文字之后
    /// （长文字的行把它存进了溢出页）、没有 rowid 的表。按日期的统计改用 SQL，结果与 SQL 的相同，
    /// 后加的列取它的默认值。
    #[test]
    fn tables_the_scan_cannot_read_are_counted_through_sql() {
        let numbers =
            "with recursive n(i) as (select 1 union all select i + 1 from n where i < 3000)";
        let shapes = [
            (
                "added-column",
                format!(
                    "create table \"t\"(local_id integer primary key, local_type integer, sort_seq integer,
                         real_sender_id integer, message_content text);
                     {numbers} insert into \"t\"(local_id, local_type, message_content) select i, 1, printf('m%d', i) from n;
                     alter table \"t\" add column create_time integer default 1700000000;
                     update \"t\" set create_time = 1700000000 + local_id * 7919 where local_id % 3 = 0;"
                ),
            ),
            (
                "time-in-overflow",
                format!(
                    "create table \"t\"(local_id integer primary key, local_type integer, message_content text,
                         create_time integer);
                     {numbers} insert into \"t\" select i, 1,
                         case when i % 50 = 0 then printf('%.6000c', 'x') else printf('m%d', i) end,
                         1700000000 + i * 7919 from n;"
                ),
            ),
            (
                "without-rowid",
                format!(
                    "create table \"t\"(local_id integer primary key, local_type integer, create_time integer,
                         message_content text) without rowid;
                     {numbers} insert into \"t\" select i, 1, 1700000000 + i * 7919, printf('m%d', i) from n;"
                ),
            ),
        ];
        for (tag, sql) in &shapes {
            let (_dir, acct) = table_account(tag, "wxid_bob", sql, |_, _| {});
            let t = &acct.message_tables("wxid_bob").unwrap()[0];
            assert!(acct.date_counts_by_scan(t).unwrap().is_none(), "{tag}");
            let by_sql: BTreeMap<String, i64> =
                acct.date_counts_by_sql(t).unwrap().into_iter().collect();
            let counts = acct.session_message_date_counts("wxid_bob").unwrap();
            assert_eq!(counts, by_sql, "{tag}");
            assert_eq!(counts.values().sum::<i64>(), 3000, "{tag}");
        }
    }

    /// 上一次 checkpoint 之后的消息只在 WAL 里（改写的页和新分配的页）：叶子页扫描读的是这些页在 WAL 中的副本，
    /// 按日期的统计与直接读 WAL 之后状态的明文得到的相同。
    #[test]
    fn date_counts_read_the_pages_still_in_the_wal() {
        let (_dir, acct, newer) = wal_account("wal", MANY_ROWS, NEWER_ROWS, |_, _| false);
        let t = &acct.message_tables("wxid_bob").unwrap()[0];
        let scanned = acct
            .date_counts_by_scan(t)
            .unwrap()
            .expect("the scan reads the table");
        let mut plain = Connection::open_in_memory().unwrap();
        plain
            .deserialize_read_exact(rusqlite::MAIN_DB, &newer[..], newer.len(), true)
            .unwrap();
        let sql = format!(
            "select date(create_time, 'unixepoch', 'localtime'), count(*) from \"{}\"
             where create_time > 0 group by 1",
            t.table
        );
        let want: Vec<(String, i64)> = plain
            .prepare(&sql)
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(
            want.iter().any(|(day, _)| day.starts_with("2025")),
            "the messages only in the WAL are from 2025"
        );
        assert_eq!(sorted(scanned), sorted(want));
    }

    /// WAL 中新消息所在的叶子页 HMAC 对不上：扫描到这一页时校验失败，按日期的统计报告这个错误和页号。
    #[test]
    fn a_wal_page_that_fails_its_hmac_fails_the_date_counts() {
        let (_dir, acct, newer) =
            wal_account("wal-damaged", MANY_ROWS, NEWER_ROWS, |plain, pgno| {
                pgno == last_leaf(plain)
            });
        let leaf = last_leaf(&newer);
        let err = acct.session_message_date_counts("wxid_bob").unwrap_err();
        assert!(
            format!("{err:#}").contains(&format!("HMAC check failed for page {leaf}")),
            "{err:#}"
        );
    }

    /// 群聊的按类型统计（`session_message_type_stats_batch`）经叶子页扫描和经 SQL 得到的相同，有时间范围时也一样：
    /// 消息数按类型分开，群的发送者只算 `Name2Id` 里查得到的。
    #[test]
    fn type_statistics_of_a_group_from_the_leaf_scan_are_those_of_sql() {
        // 发送者：账号所有者、两个成员、`Name2Id` 里没有的 4 和 0、没有发送者；类型含转账、红包和空值
        let fill = format!(
            "{MANY_ROWS}
             insert into Name2Id(rowid, user_name) values (1, 'wxid_me'), (2, 'wxid_bob'), (3, 'wxid_carol');
             update \"t\" set real_sender_id = case when local_id % 11 = 0 then null else local_id % 5 end,
                 local_type = case local_id % 10 when 0 then null when 1 then 3 when 2 then 34 when 3 then 43
                     when 4 then 47 when 5 then 50 when 6 then (2000 << 32) | 49 when 7 then (2001 << 32) | 49
                     when 8 then 49 else 1 end;"
        );
        let (_dir, acct) = table_account(
            "group-types",
            "room@chatroom",
            &format!("{MESSAGES} {fill}"),
            |_, _| {},
        );
        let acct = acct.with_my_wxid(Some("wxid_me".into()));
        let ids = vec!["room@chatroom".to_string()];
        let read = |acct: &Account| {
            (
                acct.session_message_type_stats_batch(&ids, 0, 0).unwrap(),
                acct.session_message_type_stats_batch(&ids, 1_705_000_000, 1_720_000_000)
                    .unwrap(),
            )
        };
        let scanned = read(&acct);
        let room = scanned.0["room@chatroom"];
        let group = room.group.unwrap();
        assert_eq!(group.senders, 3, "{room:?}");
        for n in [
            room.image,
            room.voice,
            room.transfer,
            room.red_packet,
            group.my_messages,
        ] {
            assert!(n > 0, "{room:?}");
        }
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(true));
        let by_sql = read(&acct);
        crate::leaf_scan::SQL_ONLY.with(|off| off.set(false));
        assert_eq!(scanned, by_sql);
    }

    #[test]
    fn dates_and_counts() {
        let (_dir, acct) = account("dates");
        let counts = acct.session_message_date_counts("wxid_bob").unwrap();
        assert_eq!(counts.len(), 5);
        assert!(counts.values().all(|n| *n == 1));
        let dates = acct.message_dates("wxid_bob").unwrap();
        assert_eq!(dates.len(), 5);
        assert!(
            dates.windows(2).all(|w| w[0] < w[1]),
            "ascending: {dates:?}"
        );
        assert_eq!(
            acct.session_message_counts(&["wxid_bob".into(), "x".into()])
                .unwrap(),
            HashMap::from([("wxid_bob".to_string(), 5), ("x".to_string(), 0)])
        );
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(24))]

        /// 任意会话每天的消息数加起来是全部（有时间的）消息，每天的数是本地日期为这一天的消息数，
        /// 列出的日期按先后排列、恰好是有消息的那些；消息总数把没有时间的也算在内。
        #[test]
        fn any_days_add_up_to_the_messages(
            shards in proptest::collection::vec(
                proptest::collection::vec(
                    proptest::prop_oneof![
                        3 => T0 - 400_000..T0 + 400_000,
                        1 => 1..4_000_000_000_i64,
                        1 => proptest::strategy::Just(0_i64),
                    ],
                    0..20,
                ),
                1..=3,
            ),
        ) {
            let rows: Vec<Vec<(i64, String, String)>> = shards
                .iter()
                .map(|times| (1i64..).zip(times).map(|(id, t)| (id, "0".into(), t.to_string())).collect())
                .collect();
            let (_dir, acct) = keyed_account("any-days", &rows);
            let sqlite = Connection::open_in_memory().unwrap();
            let mut want: BTreeMap<String, i64> = BTreeMap::new();
            for time in shards.iter().flatten().filter(|t| **t > 0) {
                let day: String = sqlite
                    .query_row("select date(?1, 'unixepoch', 'localtime')", [time], |r| r.get(0))
                    .unwrap();
                *want.entry(day).or_default() += 1;
            }
            let days: Vec<String> = want.keys().cloned().collect();
            proptest::prop_assert_eq!(acct.message_dates("wxid_bob").unwrap(), days);
            proptest::prop_assert_eq!(acct.session_message_date_counts("wxid_bob").unwrap(), want);
            let total: usize = shards.iter().map(Vec::len).sum();
            proptest::prop_assert_eq!(usize::try_from(acct.message_count("wxid_bob").unwrap()).unwrap(), total);
        }
    }

    #[test]
    fn days_are_counted_as_the_local_date_of_each_message() {
        let dir = TestDir::new("weflow-msg-days");
        std::fs::create_dir_all(dir.join("message")).unwrap();
        // 十天里每 6 分 13 秒一条消息，每个午夜前后的一刻钟里都有消息
        let texts: Vec<String> = (0..2400).map(|k| format!("m{k}")).collect();
        let msgs: Vec<(i64, i64, i64, i64, &str)> = texts
            .iter()
            .enumerate()
            .map(|(k, t)| {
                let k = i64::try_from(k).unwrap();
                (k + 1, k * 373 - 7, 1, 1, t.as_str())
            })
            .collect();
        std::fs::write(
            dir.join("message/message_0.db"),
            encrypt_db(&shard(&msgs, None), &CIPHER),
        )
        .unwrap();
        let acct = Account::new(dir.path(), &hex(&KEY)).unwrap();
        let sqlite = Connection::open_in_memory().unwrap();
        let mut want: BTreeMap<String, i64> = BTreeMap::new();
        for (_, offset, ..) in &msgs {
            let day: String = sqlite
                .query_row(
                    "select date(?1, 'unixepoch', 'localtime')",
                    [T0 + offset],
                    |r| r.get(0),
                )
                .unwrap();
            *want.entry(day).or_default() += 1;
        }
        assert!(want.len() >= 10);
        assert_eq!(acct.session_message_date_counts("wxid_bob").unwrap(), want);
    }
}
