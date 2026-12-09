//! 消息搜索、媒体扫描、语音数据（`media_*.db`）、微信的媒体索引中图片和视频的位置（`hardlink.db`），
//! 以及表情的查找（`emoticon.db`）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::ToSql;
use serde_json::{json, Value};

use crate::anomaly::or_absent;
use crate::db::{is_plain_name, Account};
use crate::msg_row::{self, range_sql, MsgRow, SortKey, UNSEQUENCED_SQL};

/// 微信的媒体索引。
const HARDLINK_DB: &str = "hardlink/hardlink.db";
/// 微信的消息全文索引。
const FTS_DB: &str = "message/message_fts.db";

/// [`Account::search_messages`] 或 [`Account::scan_media_stream`] 找到的一条消息，以及它所在的会话。
#[derive(Clone, Debug, PartialEq)]
pub struct SessionRow {
    /// 会话的用户名。
    pub session_id: String,
    /// 消息本身。
    pub row: MsgRow,
}

/// [`Account::voice_data_batch`] 请求的一条语音消息，各项同 [`Account::voice_data`] 的参数。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceRequest {
    /// 消息的时间（秒）。
    pub create_time: i64,
    /// 消息的本地 ID。
    pub local_id: i64,
    /// 消息的服务器 ID；不知道时为 0。
    pub svr_id: i64,
    /// 这条语音可能属于的聊天的用户名；为空时接受任何聊天。
    pub candidates: Vec<String>,
}

/// 图片消息的 `local_type`。
const IMAGE: i64 = 3;
/// 视频消息的 `local_type`。
const VIDEO: i64 = 43;
/// 语音消息的 `local_type`。微信的索引不收录语音，搜索按在微信里转出的文字（#1719）扫描匹配。
const VOICE: i64 = 34;
/// 按 `create_time` 匹配语音行时允许的时钟误差（秒）。
const VOICE_TIME_WINDOW: i64 = 5;

fn int(row: &Value, key: &str) -> i64 {
    row.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn text(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn sort_key(row: &Value) -> SortKey {
    msg_row::sort_key(
        int(row, "sort_seq"),
        int(row, "create_time"),
        int(row, "local_id"),
    )
}

/// 按「最新在前，相同时按找到的先后」排序的前 `k` 行（即对全部行做稳定的最新在前排序后排在最前的几行），
/// 不保存其余的行。
struct Newest<T = Value> {
    k: usize,
    found: usize,
    heap: std::collections::BinaryHeap<Ranked<T>>,
}

struct Ranked<T> {
    key: SortKey,
    seq: usize,
    row: T,
}

impl<T> Ranked<T> {
    /// 排序使堆顶是排在最后的行。
    fn rank(&self, other: &Self) -> std::cmp::Ordering {
        msg_row::newest_first(&(self.key, self.seq), &(other.key, other.seq))
    }
}

impl<T> PartialEq for Ranked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.rank(other).is_eq()
    }
}
impl<T> Eq for Ranked<T> {}
impl<T> PartialOrd for Ranked<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Ranked<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank(other)
    }
}

impl Newest {
    fn push(&mut self, row: Value) {
        self.push_keyed(sort_key(&row), row);
    }
}

impl<T> Newest<T> {
    fn new(k: usize) -> Self {
        Self {
            k,
            found: 0,
            heap: Default::default(),
        }
    }

    /// 加入 `row`，按 `key`（`(sort_seq, create_time, local_id)`，与 [`sort_key`] 读出的一样）排位置。
    fn push_keyed(&mut self, key: SortKey, row: T) {
        let seq = self.found;
        self.found += 1;
        if self.k == 0 {
            return;
        }
        self.heap.push(Ranked { key, seq, row });
        if self.heap.len() > self.k {
            self.heap.pop();
        }
    }

    /// 已保存 `k` 行时排在最后的那一行的键：键比它小的行不可能进入前 `k` 行。
    fn last_kept(&self) -> Option<SortKey> {
        (self.k > 0 && self.heap.len() == self.k).then(|| self.heap.peek().map(|r| r.key))?
    }

    /// 加入另一个 `Newest` 保存的行，如同按它们被找到的先后接在已加入的行之后加到这里。
    /// 它丢掉的行在这里也进不了前 `k` 行。
    fn absorb(&mut self, other: Newest<T>) {
        let base = self.found;
        self.found += other.found;
        for mut r in other.heap.into_vec() {
            r.seq += base;
            self.heap.push(r);
            if self.heap.len() > self.k {
                self.heap.pop();
            }
        }
    }

    /// 保存的行，排在前面的在前。
    fn into_rows(self) -> Vec<T> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|r| r.row)
            .collect()
    }
}

/// 微信自己的消息全文索引 `message/message_fts.db`。它的 FTS5 表用微信的分词器（`mmftstokenizer`），
/// 所以只用 `LIKE` 读取这些表背后普通的 `_content` 表。
struct FtsIndex {
    path: PathBuf,
    /// 每张 `_content` 表，以及其中依次存放（文字、`local_id`、`sort_seq`、会话、`create_time`）的列名（`c0`…）。
    tables: Vec<(String, [String; 5])>,
    /// 行号就是索引中 `session_id` 的那张表。
    users: String,
}

/// 各张消息表里索引没有收录的 app 消息（#1676）：先列出全部 app 消息的 `(local_id, sort_seq)`，
/// 读索引时去掉索引里有的。索引上限以下只扫描剩下的这些，不把每条 app 消息都解压一遍（#1705）。
struct Unindexed {
    /// 按表在 `tables` 中的位置
    keys: Vec<HashSet<(i64, i64)>>,
    /// 每个会话的各张表在 `tables` 中的位置
    tables_of: HashMap<String, Vec<usize>>,
}

impl Unindexed {
    /// 会话 `session` 的各张表的位置。
    fn tables_of(&self, session: &str) -> Vec<usize> {
        self.tables_of.get(session).cloned().unwrap_or_default()
    }

    /// 索引收录了 `(local_id, sort_seq)` 这条消息，它在 `tables`（一个会话的各张表）中的某一张里。
    /// 消息存在哪个库里索引不知道，所以从每张表里去掉。
    fn held(&mut self, tables: &[usize], key: (i64, i64)) {
        for &at in tables {
            self.keys[at].remove(&key);
        }
    }

    /// 第 `at` 张表里索引没有收录的 app 消息的 `local_id`，用逗号隔开；没有时为 `None`。
    fn local_ids(&self, at: usize) -> Option<String> {
        let keys = self.keys.get(at).filter(|k| !k.is_empty())?;
        Some(
            keys.iter()
                .map(|(id, _)| id.to_string())
                .collect::<Vec<_>>()
                .join(","),
        )
    }
}

/// `create table` 语句中的列名，或者 `using fts5(…)` 参数中的列名，按顺序。
/// `tokenize = '…'` 这样的选项和表的约束不算。
fn declared_columns(sql: &str) -> Vec<String> {
    let (Some(open), Some(close)) = (sql.find('('), sql.rfind(')')) else {
        return Vec::new();
    };
    sql[open + 1..close]
        .split(',')
        .filter_map(|part| {
            let part = part.trim();
            if part.contains('=') {
                return None;
            }
            let name = part
                .split_whitespace()
                .next()?
                .trim_matches(|c| matches!(c, '"' | '`' | '[' | ']' | '\''))
                .to_ascii_lowercase();
            let constraint = ["primary", "unique", "check", "foreign", "constraint"];
            (!constraint.contains(&name.as_str())).then_some(name)
        })
        .collect()
}

/// 微信的索引为一条消息保存的文字（就消息本身能推断的而言）：文字消息的文字，去掉别人在群里发的消息开头的
/// `sender:\n`；app 消息（链接、文件、引用等）的 `<title>`。
pub(crate) fn indexed_text(local_type: i64, content: &str, group: bool) -> String {
    if local_type != 1 {
        return crate::quote::title_text(content).unwrap_or_default();
    }
    match content.split_once(":\n") {
        Some((sender, text))
            if group && !sender.is_empty() && !sender.contains(char::is_whitespace) =>
        {
            text.to_string()
        }
        _ => content.to_string(),
    }
}

/// [`Account::search_messages`] 的一个结果在哪里：扫描到的写成所在的表和 `local_id`，
/// 来自微信索引的写成会话、`local_id` 和 `sort_seq`。
fn place(r: &Value) -> String {
    match r.get("_session").and_then(Value::as_str) {
        Some(sid) => format!("{sid}\n{}\n{}", int(r, "local_id"), int(r, "sort_seq")),
        None => format!("{}\n{}", int(r, "_table"), int(r, "local_id")),
    }
}

/// 一个结果可能所在的表：扫描到的是它自己的表，来自索引的是它所在会话的各张表。
fn tables_of(r: &Value, tables: &[(String, crate::msg::MsgTable)]) -> Vec<usize> {
    match r.get("_session").and_then(Value::as_str) {
        Some(sid) => (0..tables.len())
            .filter(|&at| tables[at].0 == sid)
            .collect(),
        None => usize::try_from(int(r, "_table")).into_iter().collect(),
    }
}

/// 搜索在转向微信的索引之前，从最新的消息开始读一个会话的多少：总共的行数，平均分给它的各张消息表。
/// 常见的词远在此前就能凑满一页；哪里都找不到的词最多也只多花这么多。
///
/// 只按行数停、不看时间：同样的数据和参数每次给出同样的结果，与机器的快慢无关（#1543）。
/// 索引里 app 消息的文字在标题之后还有一段，只出现在这段文字里的词只能在停下的位置以下搜到。
const NEWEST_FIRST_ROWS: usize = 2000;

/// 从最新的消息开始读（[`NEWEST_FIRST_ROWS`]）时，一张消息表停止读取的行数。
#[derive(Clone, Copy)]
struct Budget {
    rows: usize,
}

impl Budget {
    const NONE: Budget = Budget { rows: usize::MAX };

    /// 会话有 `tables` 张消息表时，每张分到的行数。
    fn newest_first(tables: usize) -> Self {
        #[cfg(test)]
        let total = TEST_NEWEST_FIRST_ROWS.with(std::cell::Cell::get);
        #[cfg(not(test))]
        let total = NEWEST_FIRST_ROWS;
        Budget {
            rows: total / tables.max(1),
        }
    }

    fn spent(&self, rows: usize) -> bool {
        rows >= self.rows
    }
}

#[cfg(test)]
thread_local! {
    /// 这个线程上运行的测试所用的 [`NEWEST_FIRST_ROWS`]。
    static TEST_NEWEST_FIRST_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(NEWEST_FIRST_ROWS) };
}

/// 文字消息和任意子类型的 app 消息（`(kind << 32) | 49`）：微信的索引收录的就是这些。每个比较各带一个 `+`，
/// 让 SQLite 用 `sort_seq` 索引而不是类型索引。搜索另外扫描语音（[`VOICE`]）。
const SEARCHABLE_SQL: &str = "(+m.local_type = 1 or (+m.local_type & 4294967295) = 49)";

/// 列出一张消息表里全部 app 消息的 `local_id` 和 `sort_seq`。用到的列都在 `(local_type, sort_seq)` 索引里
/// （`local_id` 是行号），所以 SQLite 只读这个索引，不读消息本身。app 消息的类型是 `49`，或者 `kind` 不为 0、
/// 大于 2³² 的 `(kind << 32) | 49`：两段各按范围查找，不读文字、图片等小于 2³² 的类型的那部分索引。
fn app_keys_sql(table: &str) -> String {
    format!(
        "select local_id, sort_seq from \"{table}\" where local_type = 49 union all \
         select local_id, sort_seq from \"{table}\" where local_type > 4294967295 \
         and (local_type & 4294967295) = 49"
    )
}

/// 搜索在表 `table` 中按 `range`、`cond` 扫描的行：排序键、类型、匹配用的文字（语音为 `packed_info_data`），
/// 关键词为 `needle`（`?1` 是它的 `LIKE` 模式）。`ORDER BY` 由调用方接在后面。
///
/// 纯文字先在 SQL 里筛选，app 消息的 XML 也一样（标题原样写在里面，除非关键词含有 XML 会写成实体的字符），
/// blob（zstd）只能解码之后再筛选。语音只读 `packed_info_data`，不读也不解压它的 XML。
fn scan_sql(table: &str, needle: &str, range: &str, cond: &str) -> String {
    let xml_escaped = if needle.contains(['&', '<', '>', '"', '\'']) {
        " or +m.local_type <> 1"
    } else {
        ""
    };
    format!(
        "select m.sort_seq, m.create_time, m.local_id, m.local_type, \
         case when m.local_type = {VOICE} then null else m.message_content end as message_content, \
         case when m.local_type = {VOICE} then m.packed_info_data end as packed_info_data \
         from \"{table}\" m where ({SEARCHABLE_SQL} and (typeof(m.message_content) = 'blob'{xml_escaped} \
         or m.message_content like ?1 escape '\\') or +m.local_type = {VOICE}){range}{cond}"
    )
}

/// 微信的索引是否收录 `local_type` 的消息：与 [`SEARCHABLE_SQL`] 相同。
#[cfg(any(test, feature = "test-fixtures"))]
pub(crate) fn searchable(local_type: i64) -> bool {
    local_type == 1 || local_type & 0xFFFF_FFFF == 49
}

impl Account {
    /// 这个账号的微信索引；没有，看不到在不在，无法读取，或者结构不是这里认识的样子时为 `None`：
    /// 索引只是让搜索更快，没有它时扫描全部消息，不漏消息。
    fn fts_index(&self) -> Option<FtsIndex> {
        let path = self.existing_db(FTS_DB).ok()??;
        let master = self
            .query(
                &path,
                "select name, coalesce(sql, '') as sql from sqlite_master where type = 'table'",
                &[],
            )
            .ok()?;
        let names: HashSet<String> = master.iter().map(|r| text(r, "name")).collect();
        let (mut tables, mut users) = (Vec::new(), Vec::new());
        for r in &master {
            let (name, sql) = (text(r, "name"), text(r, "sql"));
            let columns = declared_columns(&sql);
            let virtual_table = sql.to_ascii_lowercase().starts_with("create virtual table");
            if virtual_table && name.starts_with("message_fts") {
                let at = |c: &str| columns.iter().position(|x| x == c).map(|i| format!("c{i}"));
                let content = format!("{name}_content");
                if let (Some(t), Some(id), Some(seq), Some(s), Some(time), true) = (
                    at("acontent"),
                    at("message_local_id"),
                    at("sort_seq"),
                    at("session_id"),
                    at("create_time"),
                    names.contains(&content),
                ) {
                    tables.push((content, [t, id, seq, s, time]));
                }
            } else if !virtual_table && columns == ["username"] {
                users.push(name);
            }
        }
        (!tables.is_empty() && users.len() == 1).then(|| FtsIndex {
            path,
            tables,
            users: users.remove(0),
        })
    }

    /// 在 `ix` 中查找 `sessions` 里的结果（给出 `below` 时只取 `sort_seq` 不大于它且不为 0 的），以
    /// `{sort_seq, create_time, local_id, _session}` 加入 `hits`，并从 `unindexed` 中去掉索引里有的消息；
    /// 返回索引为它认识的每个会话保存的最新 `sort_seq`（文字消息的索引收录到哪里）。
    #[expect(
        clippy::too_many_arguments,
        reason = "一次搜索的各项参数，以及读索引时要填的两样结果"
    )]
    fn search_index(
        &self,
        ix: &FtsIndex,
        sessions: &[String],
        like: &str,
        (begin, end): (i64, i64),
        below: Option<i64>,
        hits: &mut Newest,
        unindexed: &mut Unindexed,
    ) -> Result<HashMap<String, i64>> {
        let wanted: HashSet<&str> = sessions.iter().map(String::as_str).collect();
        let mut ids = HashMap::new();
        for r in self.query(
            &ix.path,
            &format!("select rowid as id, username from \"{}\"", ix.users),
            &[],
        )? {
            let name = text(&r, "username");
            if wanted.contains(name.as_str()) {
                ids.insert(int(&r, "id"), name);
            }
        }
        let mut newest = HashMap::new();
        if ids.is_empty() {
            return Ok(newest);
        }
        let list = ids.keys().map(i64::to_string).collect::<Vec<_>>().join(",");
        // 索引里的每个会话编号对应的消息表
        let tables_of: HashMap<i64, Vec<usize>> = ids
            .iter()
            .map(|(s, name)| (*s, unindexed.tables_of(name)))
            .collect();
        let mut tops = HashMap::<i64, i64>::new();
        for (table, [t, id, seq, s, time]) in &ix.tables {
            let mut range = range_sql(time, begin, end);
            if let Some(below) = below {
                range.push_str(&format!(" and {seq} <= {below} and {seq} <> 0"));
            }
            // 把这些会话的行读一遍，得出每个会话最新的 sort_seq（索引收录到哪里）和索引收录了哪些消息，也找出结果。
            // `like` 里是转成小写的关键词，LIKE 只忽略 ASCII 字母的大小写：它能匹配的，扫描时转成小写的比较也能匹配。
            // 行大致按从新到旧的顺序出来（微信加入它们的顺序），所以保存满一页之后，大部分结果不必构造成行就跳过。
            let sql = format!(
                "select {seq}, {time}, {id}, {s}, ({t} like ?1 escape '\\'{range}) from \"{table}\" \
                 where {s} in ({list}) order by rowid desc"
            );
            let mut found = Newest::new(hits.k);
            let mut table_tops = HashMap::<i64, i64>::new();
            self.with_db(&ix.path, |conn| {
                found = Newest::new(hits.k);
                table_tops.clear();
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query([like])?;
                while let Some(r) = rows.next()? {
                    let [seq, time, local_id, s, hit] = [0, 1, 2, 3, 4]
                        .map(|i| r.get::<_, Option<i64>>(i).ok().flatten().unwrap_or(0));
                    let top = table_tops.entry(s).or_insert(seq);
                    *top = (*top).max(seq);
                    if let Some(at) = tables_of.get(&s) {
                        unindexed.held(at, (local_id, seq));
                    }
                    if hit == 0 {
                        continue;
                    }
                    let key = msg_row::sort_key(seq, time, local_id);
                    // 排名不高于已保存的最后一行、又在它之后找到的行，进不了前 `k` 行
                    if found.last_kept().is_some_and(|last| key <= last) {
                        continue;
                    }
                    if let Some(name) = ids.get(&s) {
                        found.push(json!({
                            "sort_seq": seq,
                            "create_time": time,
                            "local_id": local_id,
                            "_session": name,
                        }));
                    }
                }
                Ok(())
            })?;
            hits.absorb(found);
            for (s, top) in table_tops {
                let all = tops.entry(s).or_insert(top);
                *all = (*all).max(top);
            }
        }
        for (s, top) in tops {
            if let Some(name) = ids.get(&s) {
                newest.insert(name.clone(), top);
            }
        }
        Ok(newest)
    }

    /// 文字中含有 `keyword`（不区分大小写）的消息，最新的在前，从第 `offset` 条起取 `limit` 条；
    /// `limit` 不大于 0 时取 50 条，给出 `session_id` 时只在这个会话里搜索。
    /// 只取 `begin` 到 `end`（秒，不是正数的一端不限）之间发送的；给了任何一端都不取时间缺失或为负的。
    ///
    /// 匹配的文字与微信自己的搜索相同：索引（`message_fts.db`）收录了的消息从索引读取；
    /// 索引还没收录的消息（没有索引时是全部消息）按从消息推断出的同样的文字匹配（`indexed_text`）。
    /// 文字消息的索引收录完整；app 消息不一定，索引上限以下、索引没有收录的 app 消息也会扫描（#1676）。
    /// 语音另外按在微信里转出的文字匹配（`packed_info_data`，#1719）：微信的索引和它自己的搜索都不收录这段文字，
    /// 所以每张表的语音都扫描。
    ///
    /// # Errors
    ///
    /// 读取会话列表或某个消息库失败（打开、解密或查询失败）。微信的索引读不了时不算错误，改为扫描全部消息。
    pub fn search_messages(
        &self,
        keyword: &str,
        session_id: Option<&str>,
        limit: i32,
        offset: i32,
        begin: i64,
        end: i64,
    ) -> Result<Vec<SessionRow>> {
        let needle = keyword.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        // 搜索要读会话列表、每个消息库和索引。在这里一起打开，它们耗时的密钥派生就同时进行，
        // 而不是搜索读到哪个才派生哪个、一个接一个（#1100）；已经打开的不再花时间。
        let mut dbs = vec![self.session_db(), self.db_path(FTS_DB)];
        dbs.extend(self.message_dbs()?);
        dbs.retain(|p| p.is_file());
        self.prefetch(&dbs);
        let sessions: Vec<String> = match session_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => vec![s.to_string()],
            None => crate::msg::session_usernames(self)?,
        };
        let like = format!(
            "%{}%",
            needle
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let (offset, limit) = (
            usize::try_from(offset).unwrap_or(0),
            usize::try_from(limit)
                .ok()
                .filter(|&limit| limit > 0)
                .unwrap_or(50),
        );
        let want = offset + limit;
        let mut tables = Vec::new();
        for (sid, ts) in sessions.iter().zip(self.message_tables_of(&sessions)?) {
            for t in ts {
                tables.push((sid.clone(), t));
            }
        }
        let index = self.fts_index();
        // 已删除但索引里还有的消息、重复的结果不列出：前 `k` 个结果里有这样的结果时，多排一些
        let mut k = want;
        let page: Vec<Value> = loop {
            let ranked = self.search_ranked(
                index.as_ref(),
                &tables,
                &sessions,
                &needle,
                &like,
                (begin, end),
                k,
            )?;
            let gone = self.deleted_hits(&ranked, &tables)?;
            let kept: Vec<Value> = ranked
                .iter()
                .filter(|r| !gone.contains(&place(r)))
                .cloned()
                .collect();
            if gone.is_empty() || kept.len() >= want || ranked.len() < k {
                break kept.into_iter().skip(offset).take(limit).collect();
            }
            k += want - kept.len();
        };

        // 然后读这一页的整行：扫描到的按表读，来自索引的按会话读（索引用 local_id 和 sort_seq 标识消息，
        // 不知道它在哪个数据库）
        let mut wanted: std::collections::BTreeMap<usize, Vec<String>> = Default::default();
        for r in &page {
            for at in tables_of(r, &tables) {
                wanted
                    .entry(at)
                    .or_default()
                    .push(int(r, "local_id").to_string());
            }
        }
        // 每行只读一次，按结果可能给出的两种位置都能找到它
        let mut rows: Vec<Option<SessionRow>> = Vec::new();
        let mut whole = HashMap::new();
        for (at, ids) in wanted {
            let (sid, t) = &tables[at];
            let sql = Self::select_sql(t, &format!("where m.local_id in ({})", ids.join(",")));
            for row in self.read_rows(t, &sql, &[])? {
                let (id, seq) = row.index_key();
                whole.insert(format!("{sid}\n{id}\n{seq}"), rows.len());
                whole.insert(format!("{at}\n{id}"), rows.len());
                rows.push(Some(SessionRow {
                    session_id: sid.clone(),
                    row,
                }));
            }
        }
        Ok(page
            .iter()
            .filter_map(|r| rows.get_mut(*whole.get(&place(r))?)?.take())
            .collect())
    }

    /// `ranked` 中来自索引、不该列出的结果：消息已不在所在会话里，或者同一条消息也扫描到了
    /// （它的 `sort_seq` 不是整数，分不清索引收录到的位置在它之前还是之后，所以两边都有，#1650）。
    fn deleted_hits(
        &self,
        ranked: &[Value],
        tables: &[(String, crate::msg::MsgTable)],
    ) -> Result<HashSet<String>> {
        let mut wanted: std::collections::BTreeMap<usize, Vec<String>> = Default::default();
        let mut gone = HashSet::new();
        let (indexed, scanned): (Vec<&Value>, Vec<&Value>) =
            ranked.iter().partition(|r| r.get("_session").is_some());
        let scanned: HashSet<String> = scanned.into_iter().map(place).collect();
        for r in indexed {
            gone.insert(place(r));
            for at in tables_of(r, tables) {
                wanted
                    .entry(at)
                    .or_default()
                    .push(int(r, "local_id").to_string());
            }
        }
        for (at, ids) in wanted {
            let (sid, t) = &tables[at];
            let sql = format!(
                "select local_id, sort_seq from \"{}\" where local_id in ({})",
                t.table,
                ids.join(",")
            );
            for r in self.query(&t.db, &sql, &[])? {
                let local_id = int(&r, "local_id");
                if !scanned.contains(&format!("{at}\n{local_id}")) {
                    gone.remove(&format!("{sid}\n{local_id}\n{}", int(&r, "sort_seq")));
                }
            }
        }
        Ok(gone)
    }

    /// 最新在前的前 `want` 个结果。来自索引的结果是 `{sort_seq, create_time, local_id, _session}`，
    /// 扫描到的结果给出所在的表（`_table`）。
    ///
    /// 只搜一个会话时，先从最新的消息开始读，与没有索引时的搜索一样；有索引时只读到 [`Budget`] 限定的行数为止，
    /// 常见的词不读索引就能凑满一页。更早的消息从索引读取；app 消息的索引不一定完整，
    /// 索引上限以下、索引没有收录的 app 消息也扫描（#1676），收录了的只按索引里的文字匹配（#1705）。
    #[expect(clippy::too_many_arguments, reason = "一次搜索的各项参数，原样往下传")]
    fn search_ranked(
        &self,
        index: Option<&FtsIndex>,
        tables: &[(String, crate::msg::MsgTable)],
        sessions: &[String],
        needle: &str,
        like: &str,
        (begin, end): (i64, i64),
        want: usize,
    ) -> Result<Vec<Value>> {
        let mut hits = Newest::new(want);
        // line 为 Some 时，sort_seq 大于它的消息（以及没有 sort_seq 的消息）都已读过
        let mut line = None;
        if index.is_none() || sessions.len() == 1 {
            let budget = if index.is_some() {
                Budget::newest_first(tables.len())
            } else {
                Budget::NONE
            };
            let mut cut = None;
            for (at, (sid, t)) in tables.iter().enumerate() {
                let (found, stopped) = self.scan_table(
                    at,
                    sid,
                    t,
                    needle,
                    like,
                    (begin, end),
                    "",
                    (want, None),
                    budget,
                    true,
                )?;
                hits.absorb(found);
                cut = cut.max(stopped);
            }
            let Some(l) = cut else {
                return Ok(hits.into_rows());
            };
            // line 以上的结果已经齐全；line 以下的结果重新查找
            let rows = hits.into_rows();
            let above = |r: &Value| int(r, "sort_seq") == 0 || int(r, "sort_seq") > l;
            if rows.iter().filter(|r| above(r)).count() >= want {
                return Ok(rows.into_iter().filter(above).collect());
            }
            hits = Newest::new(want);
            rows.into_iter().filter(above).for_each(|r| hits.push(r));
            line = Some(l);
        }
        // 索引读不了时不用索引，改为扫描全部消息
        let mut covered = HashMap::new();
        let mut unindexed = None;
        if let Some(ix) = index {
            let mut apps = self.app_messages(tables)?;
            let mut found = Newest::new(want);
            if let Ok(newest) = self.search_index(
                ix,
                sessions,
                like,
                (begin, end),
                line,
                &mut found,
                &mut apps,
            ) {
                covered = newest;
                unindexed = Some(apps);
                hits.absorb(found);
            }
        }
        let below = line.map_or(String::new(), |l| format!(" and m.sort_seq <= {l}"));
        for (at, (sid, t)) in tables.iter().enumerate() {
            let top = covered.get(sid);
            // 索引已收录的、上面已经读过的部分不再读
            let newer = top.map_or(String::new(), |top| format!(" and m.sort_seq > {top}"));
            let mut conds = vec![format!("{newer}{below}")];
            // 文字消息的索引收录完整；app 消息不一定，索引上限以下、索引没有收录的也要扫描（#1676）。
            // `is not 1` 是上一条的反面（`sort_seq` 为空的行也算），两次读到的行不重复
            if let (Some(top), Some(ids)) = (top, unindexed.as_ref().and_then(|u| u.local_ids(at)))
            {
                conds.push(format!(
                    " and m.local_id in ({ids}) and (m.sort_seq > {top}) is not 1{below}"
                ));
            }
            // 索引不收录语音：索引上限以下的语音经类型索引读出，按转出的文字匹配（#1719）
            if let Some(top) = top {
                conds.push(format!(
                    " and m.local_type = {VOICE} and (m.sort_seq > {top}) is not 1{below}"
                ));
            }
            for cond in conds {
                let (found, _) = self.scan_table(
                    at,
                    sid,
                    t,
                    needle,
                    like,
                    (begin, end),
                    &cond,
                    // 已经找到的结果比读到的行新时，这张表不用再往下读
                    (want, hits.last_kept()),
                    Budget::NONE,
                    line.is_none(),
                )?;
                hits.absorb(found);
            }
        }
        Ok(hits.into_rows())
    }

    /// 每张表里全部 app 消息的 `(local_id, sort_seq)`，[`search_index`](Self::search_index) 再去掉索引里有的。
    fn app_messages(&self, tables: &[(String, crate::msg::MsgTable)]) -> Result<Unindexed> {
        let mut tables_of = HashMap::<String, Vec<usize>>::new();
        let mut keys = Vec::with_capacity(tables.len());
        for (at, (sid, t)) in tables.iter().enumerate() {
            tables_of.entry(sid.clone()).or_default().push(at);
            let sql = app_keys_sql(&t.table);
            let mut apps = HashSet::new();
            self.with_db(&t.db, |conn| {
                apps.clear();
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    let [local_id, seq] =
                        [0, 1].map(|i| r.get::<_, Option<i64>>(i).ok().flatten().unwrap_or(0));
                    apps.insert((local_id, seq));
                }
                Ok(())
            })?;
            keys.push(apps);
        }
        Ok(Unindexed { keys, tables_of })
    }

    /// 一张消息表在 `cond` 条件下按 [`indexed_text`]（语音按转出的文字）匹配到的结果：先读有 `sort_seq` 的行，
    /// 最新的在前，最多读到 `budget` 为止；`unsequenced` 为真时再读少数没有 `sort_seq` 的行。
    /// `floor` 是别处已经找到的前 `want` 个结果中最后一个的键：比它旧的行进不了这一页，读到这里就停下。
    /// 预算让读取停下时，还返回第一个没读的行的 `sort_seq`：比它大的行都读过了，不大于它的行没有全部读过。
    #[expect(
        clippy::too_many_arguments,
        reason = "一次搜索的各项参数，以及它在这张表里读到哪里"
    )]
    fn scan_table(
        &self,
        at: usize,
        sid: &str,
        t: &crate::msg::MsgTable,
        needle: &str,
        like: &str,
        (begin, end): (i64, i64),
        cond: &str,
        (want, floor): (usize, Option<SortKey>),
        budget: Budget,
        unsequenced: bool,
    ) -> Result<(Newest, Option<i64>)> {
        let group = sid.ends_with("@chatroom");
        let range = range_sql("m.create_time", begin, end);
        let light = scan_sql(&t.table, needle, &range, cond);
        // 有 sort_seq 的行经它的索引从新到旧读取：保存满一页之后，或者比 `floor` 旧时，sort_seq 更小的行进不了这一页，
        // 它后面的行也一样；少数没有 sort_seq 的行按发送时间排序，另外读取
        let mut table_hits = Newest::new(want);
        let mut stopped = None;
        let mut tails = vec![(
            " and m.sort_seq <> 0 order by m.sort_seq desc".to_string(),
            true,
        )];
        if unsequenced {
            tails.push((format!(" and {UNSEQUENCED_SQL}"), false));
        }
        for (tail, newest_first) in tails {
            let found = std::cell::RefCell::new(Newest::new(want));
            // 已读的行数，以及因预算没读的第一行的 sort_seq
            let read = std::cell::Cell::new((0usize, None));
            self.query_until(
                &t.db,
                &format!("{light}{tail}"),
                &[&like],
                || {
                    *found.borrow_mut() = Newest::new(want);
                    read.set((0, None));
                },
                |mut r| {
                    if newest_first {
                        // `floor` 来自别处的结果，可能比读到的行都新：`sort_seq` 不是整数的行按发送时间排序，
                        // 不在读取的顺序里，不能在它那里停下
                        let below_floor = floor
                            .zip(r.get("sort_seq").and_then(Value::as_i64))
                            .is_some_and(|(floor, seq)| seq < floor.0);
                        if below_floor
                            || found
                                .borrow()
                                .last_kept()
                                .is_some_and(|last| int(&r, "sort_seq") < last.0)
                        {
                            return false;
                        }
                        let (n, _) = read.get();
                        if budget.spent(n) {
                            read.set((n, Some(int(&r, "sort_seq"))));
                            return false;
                        }
                        read.set((n + 1, None));
                    }
                    let kind = int(&r, "local_type");
                    let matched = if kind == VOICE {
                        // `packed_info_data` 读出来是十六进制
                        crate::hex::decode(text(&r, "packed_info_data").as_bytes())
                            .and_then(|bytes| crate::packed_info::voice_transcript(&bytes))
                            .is_some_and(|said| said.to_lowercase().contains(needle))
                    } else {
                        indexed_text(kind, &text(&r, "message_content"), group)
                            .to_lowercase()
                            .contains(needle)
                    };
                    if matched {
                        r["message_content"] = Value::Null;
                        r["packed_info_data"] = Value::Null;
                        r["_table"] = json!(at);
                        found.borrow_mut().push(r);
                    }
                    true
                },
            )?;
            if newest_first {
                stopped = read.get().1;
            }
            table_hits.absorb(found.into_inner());
        }
        Ok((table_hits, stopped))
    }

    /// 跨会话的图片和视频消息，最新的在前；返回这一页，以及后面是否还有。
    ///
    /// `media_type` 为 1 时只取图片，为 2 时只取视频，其他值两者都取。每个会话只给出这些类型最新的
    /// `offset + limit + 1` 行，经 `(local_type, sort_seq)` 索引读取（[`typed_before`](Self::typed_before)），
    /// 所以一页的代价取决于这一页之前的行数，而不是账号里全部的图片和视频。排序键相同的行按 `session_ids`
    /// 的顺序，再按分片的顺序排列。`limit <= 0` 表示取 `offset` 之后的全部行，`begin`、`end` 与
    /// [`typed_before`](Self::typed_before) 的 `range` 相同。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn scan_media_stream(
        &self,
        session_ids: &[String],
        media_type: i32,
        begin: i64,
        end: i64,
        limit: i32,
        offset: i32,
    ) -> Result<(Vec<SessionRow>, bool)> {
        let kinds: &[i64] = match media_type {
            1 => &[IMAGE],
            2 => &[VIDEO],
            _ => &[IMAGE, VIDEO],
        };
        let offset = usize::try_from(offset).unwrap_or(0);
        let page_end = usize::try_from(limit)
            .ok()
            .filter(|&l| l > 0)
            .map(|l| offset.saturating_add(l));
        // 每个会话多取一行，就知道后面是否还有；-1 表示全部读取
        let want = page_end.map_or(-1, |e| {
            i64::try_from(e.saturating_add(1)).unwrap_or(i64::MAX)
        });
        let mut rows: Newest<SessionRow> = Newest::new(page_end.unwrap_or(usize::MAX));
        for (sid, tables) in session_ids.iter().zip(self.message_tables_of(session_ids)?) {
            for row in self.typed_before(&tables, kinds, None, (begin, end), None, want)? {
                rows.push_keyed(
                    row.key(),
                    SessionRow {
                        session_id: sid.clone(),
                        row,
                    },
                );
            }
        }
        let more = page_end.is_some_and(|e| rows.found > e);
        let page: Vec<SessionRow> = rows.into_rows().into_iter().skip(offset).collect();
        Ok((page, more))
    }

    // ── 语音 ──

    /// `message/media_<n>.db` 的各个分片，按编号升序；没有 `message/` 时为空。
    ///
    /// # Errors
    ///
    /// 列不出 `message/` 中的文件。
    pub fn media_dbs(&self) -> Result<Vec<PathBuf>> {
        let found = self.numbered_files(|name| {
            name.to_ascii_lowercase()
                .strip_prefix("media_")?
                .strip_suffix(".db")?
                .parse()
                .ok()
        })?;
        Ok(found.into_iter().map(|(_, path)| path).collect())
    }

    /// 语音数据的小写十六进制（有多个片段时按 `data_index` 的顺序拼接）；没有时为 `""`。
    ///
    /// 匹配顺序：先按服务器 ID 精确匹配，再按 `local_id` 加上相差不超过 5 秒的 `create_time` 匹配。
    /// `candidates` 是这一行可能属于的聊天的用户名（发送者、会话、自己）；列表为空时接受任何聊天。
    /// 依次看各个 `media_<n>.db`，缺少要用的表或列的库里没有语音（#1640）。
    ///
    /// # Errors
    ///
    /// 列不出各个 `media_<n>.db`，或者其中一个无法读取（打开、解密或查询失败）。
    pub fn voice_data(
        &self,
        create_time: i64,
        local_id: i64,
        svr_id: i64,
        candidates: &[String],
    ) -> Result<String> {
        for db in self.media_dbs()? {
            let hex = or_absent(self.voice_in(&db, create_time, local_id, svr_id, candidates))?;
            if !hex.is_empty() {
                return Ok(hex);
            }
        }
        Ok(String::new())
    }

    /// 媒体库 `db` 中的 [`voice_data`](Self::voice_data)。
    fn voice_in(
        &self,
        db: &Path,
        create_time: i64,
        local_id: i64,
        svr_id: i64,
        candidates: &[String],
    ) -> Result<String> {
        let chat_filter = if candidates.is_empty() {
            String::new()
        } else {
            let sql = format!(
                "select rowid as id from Name2Id where user_name in ({})",
                vec!["?"; candidates.len()].join(",")
            );
            let params: Vec<&dyn ToSql> = candidates.iter().map(|c| c as &dyn ToSql).collect();
            let ids: Vec<String> = self
                .query(db, &sql, &params)?
                .iter()
                .map(|r| int(r, "id").to_string())
                .collect();
            if ids.is_empty() {
                return Ok(String::new());
            }
            format!(" and chat_name_id in ({})", ids.join(","))
        };
        let order = " order by cast(data_index as integer), data_index";
        let tiers: [(bool, String, Vec<i64>); 2] = [
            (svr_id > 0, format!("svr_id = ?1{chat_filter}{order}"), vec![svr_id]),
            (
                local_id > 0,
                format!("local_id = ?1 and abs(create_time - ?2) <= {VOICE_TIME_WINDOW}{chat_filter}{order}"),
                vec![local_id, create_time],
            ),
        ];
        for (enabled, cond, args) in tiers {
            if !enabled {
                continue;
            }
            let params: Vec<&dyn ToSql> = args.iter().map(|a| a as &dyn ToSql).collect();
            let rows = self.query(
                db,
                &format!("select voice_data from VoiceInfo where {cond}"),
                &params,
            )?;
            let hex: String = rows.iter().map(|r| text(r, "voice_data")).collect();
            if !hex.is_empty() {
                return Ok(hex);
            }
        }
        Ok(String::new())
    }

    /// `requests` 中每个请求的 [`voice_data`](Self::voice_data)，一一对应、顺序相同；没有找到语音时为 `None`，
    /// 读不出来时是它自己的错误，不影响其他请求。
    pub fn voice_data_batch(&self, requests: &[VoiceRequest]) -> Vec<Result<Option<String>>> {
        requests
            .iter()
            .map(|r| {
                let hex = self.voice_data(r.create_time, r.local_id, r.svr_id, &r.candidates)?;
                Ok((!hex.is_empty()).then_some(hex))
            })
            .collect()
    }

    // ── 微信的媒体索引 `hardlink/hardlink.db` ──

    /// 微信媒体索引列出的全部图片文件，按消息的 md5（小写）分组，每个 md5 下最新的在前，路径相对于账号目录：
    /// `msg/attach/<dir1>/<dir2>/Img/<file name>`。同一张图片的几种版本（缩略图、普通图、原图）共用它的 md5；
    /// 类型为 4 的行不对应文件。没有这个索引的账号列出的是空表。
    ///
    /// 一次读完整张表：微信没有给 md5 建索引，查一个 md5 也要读完整张表。
    ///
    /// # Errors
    ///
    /// 无法读取 `hardlink.db`（打开、解密或查询失败）。
    pub fn image_hardlink_index(&self) -> Result<HashMap<String, Vec<PathBuf>>> {
        let Some(db) = self.existing_db(HARDLINK_DB)? else {
            return Ok(HashMap::new());
        };
        let sql = "select h.md5, h.file_name, a.username as dir1, b.username as dir2 from image_hardlink_info_v4 h \
                   left join dir2id a on a.rowid = h.dir1 left join dir2id b on b.rowid = h.dir2 \
                   where h.type <> 4 order by h.modify_time desc";
        let mut index: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for row in self.query(&db, sql, &[])? {
            let parts = [
                text(&row, "dir1"),
                text(&row, "dir2"),
                text(&row, "file_name"),
            ];
            let md5 = text(&row, "md5").trim().to_ascii_lowercase();
            if md5.is_empty() || !parts.iter().all(|p| is_plain_name(p)) {
                continue;
            }
            let [dir1, dir2, name] = &parts;
            let path: PathBuf = ["msg", "attach", dir1, dir2, "Img", name].iter().collect();
            index.entry(md5).or_default().push(path);
        }
        Ok(index)
    }

    /// 微信媒体索引为一个消息 md5 列出的视频文件，最新的在前，路径相对于账号目录：`msg/video/<dir1>/<file name>`。
    /// 文件名可以与 md5 不同。
    ///
    /// # Errors
    ///
    /// 无法读取 `hardlink.db`（打开、解密或查询失败）。
    pub fn video_hardlinks(&self, md5: &str) -> Result<Vec<PathBuf>> {
        let md5 = md5.trim().to_ascii_lowercase();
        if md5.is_empty() {
            return Ok(Vec::new());
        }
        let Some(db) = self.existing_db(HARDLINK_DB)? else {
            return Ok(Vec::new());
        };
        let sql = "select h.file_name, a.username as dir1 from video_hardlink_info_v4 h \
                   left join dir2id a on a.rowid = h.dir1 \
                   where h.md5 = ?1 order by h.modify_time desc";
        let rows = self.query(&db, sql, &[&md5])?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let (dir1, name) = (text(row, "dir1"), text(row, "file_name"));
                (is_plain_name(&dir1) && is_plain_name(&name))
                    .then(|| ["msg", "video", &dir1, &name].iter().collect())
            })
            .collect())
    }

    /// 微信媒体索引为一个消息 md5 列出的文件（收发的文档、压缩包等），最新的在前，路径相对于账号目录：
    /// `msg/file/<dir1>/<file name>`，`dir1` 是月份（`2024-01`）。
    ///
    /// # Errors
    ///
    /// 无法读取 `hardlink.db`（打开、解密或查询失败）。
    pub fn file_hardlinks(&self, md5: &str) -> Result<Vec<PathBuf>> {
        let md5 = md5.trim().to_ascii_lowercase();
        if md5.is_empty() {
            return Ok(Vec::new());
        }
        let Some(db) = self.existing_db(HARDLINK_DB)? else {
            return Ok(Vec::new());
        };
        let sql = "select h.file_name, a.username as dir1 from file_hardlink_info_v4 h \
                   left join dir2id a on a.rowid = h.dir1 \
                   where h.md5 = ?1 order by h.modify_time desc";
        let rows = self.query(&db, sql, &[&md5])?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let (dir1, name) = (text(row, "dir1"), text(row, "file_name"));
                (is_plain_name(&dir1) && is_plain_name(&name))
                    .then(|| ["msg", "file", &dir1, &name].iter().collect())
            })
            .collect())
    }

    // ── 表情 ──

    fn emoticon_db(&self) -> PathBuf {
        self.db_path("emoticon/emoticon.db")
    }

    /// 按内容的 md5（不区分大小写）查表情的下载地址：依次取 CDN 地址、外部地址、预览图、缩略图。
    ///
    /// # Errors
    ///
    /// 无法读取 `emoticon.db`（打开、解密或查询失败）。
    pub fn emoticon_cdn_url(&self, md5: &str) -> Result<String> {
        let rows = self.query(&self.emoticon_db(), "select cdn_url, extern_url, tp_url, thumb_url from kNonStoreEmoticonTable where lower(md5) = lower(?1)", &[&md5.trim()])?;
        Ok(rows
            .iter()
            .flat_map(|r| {
                ["cdn_url", "extern_url", "tp_url", "thumb_url"]
                    .into_iter()
                    .map(|k| text(r, k))
            })
            .find(|u| !u.is_empty())
            .unwrap_or_default())
    }

    /// 全部表情的说明文字，以小写的 md5 为键：先取用户自己表情的文字，没有时取商店表情包的说明（中文优先）。
    /// 扫描两张表：逐个表情按 `lower(md5) = lower(?)` 查找用不上索引。缺少要用的列或者不在的表里没有说明文字。
    ///
    /// # Errors
    ///
    /// 无法读取 `emoticon.db`（打开、解密或查询失败）。
    pub fn emoticon_captions(&self) -> Result<HashMap<String, String>> {
        let db = self.emoticon_db();
        let mut out = HashMap::new();
        let own = or_absent(self.query(
            &db,
            "select md5, caption from kNonStoreEmoticonTable where caption <> ''",
            &[],
        ))?;
        for r in &own {
            out.entry(text(r, "md5").to_lowercase())
                .or_insert_with(|| text(r, "caption"));
        }
        let store = or_absent(self.query(&db, "select md5_, caption_ from kStoreEmoticonCaptionsTable where caption_ <> '' order by (language_ like 'zh%') desc", &[]))?;
        for r in &store {
            out.entry(text(r, "md5_").to_lowercase())
                .or_insert_with(|| text(r, "caption_"));
        }
        Ok(out)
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
    use crate::fixture::{Fixture, TestDir, DAY, T0};

    fn account(tag: &str) -> (TestDir, Account) {
        let root = TestDir::new(&format!("weflow-media-{tag}"));
        let f = Fixture::standard(&root);
        let acct = Account::new(f.db_storage(), &f.key_hex())
            .unwrap()
            .with_my_wxid(Some("wxid_me_ab12".into()));
        (root, acct)
    }

    fn contents(hits: &[SessionRow]) -> Vec<String> {
        hits.iter()
            .map(|h| h.row.content.trim().to_string())
            .collect()
    }

    #[test]
    fn newest_keeps_what_a_stable_newest_first_sort_puts_first() {
        // 键的取值范围小，相同的键（以及按找到的先后排序）才常见；用固定种子的线性同余生成器（LCG）让结果可以重现
        let mut x: u64 = 42;
        let mut next = |m: u64| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            i64::try_from((x >> 33) % m).unwrap()
        };
        for round in 0..200 {
            let rows: Vec<Value> = (0..usize::try_from(next(60)).unwrap())
                .map(|i| json!({ "sort_seq": next(4) * 1000, "create_time": next(3), "local_id": next(3), "i": i }))
                .collect();
            let mut sorted = rows.clone();
            sorted.sort_by_key(|a| std::cmp::Reverse(sort_key(a)));
            for k in [0usize, 1, 3, 10, 100] {
                let mut top = Newest::new(k);
                rows.iter().cloned().for_each(|r| top.push(r));
                assert_eq!(top.found, rows.len());
                assert_eq!(
                    top.into_rows(),
                    sorted.iter().take(k).cloned().collect::<Vec<_>>(),
                    "round {round} k {k}"
                );
                // 同样的行逐表找到，每张表先单独排名
                let mut merged = Newest::new(k);
                for chunk in rows.chunks(7) {
                    let mut local = Newest::new(k);
                    chunk.iter().cloned().for_each(|r| local.push(r));
                    merged.absorb(local);
                }
                assert_eq!(merged.found, rows.len());
                assert_eq!(
                    merged.into_rows(),
                    sorted.iter().take(k).cloned().collect::<Vec<_>>(),
                    "merged, round {round} k {k}"
                );
            }
        }
    }

    #[test]
    fn search_finds_plain_and_compressed_text_across_sessions() {
        let (_dir, a) = account("search");
        // `later, compressed` 是 zstd 压缩的 blob：解码之后才能找到
        assert_eq!(
            contents(
                &a.search_messages("COMPRESSED", Some("wxid_bob"), 50, 0, 0, 0)
                    .unwrap()
            ),
            ["later, compressed"]
        );
        assert_eq!(
            contents(&a.search_messages("hello", None, 50, 0, 0, 0).unwrap()),
            ["hello"]
        );
        let ok = a.search_messages("ok", None, 50, 0, 0, 0).unwrap();
        assert_eq!(
            contents(&ok),
            ["wxid_quiet:\nok"],
            "group text keeps its sender prefix in the raw row"
        );
        assert_eq!(ok[0].session_id, "room1@chatroom");
        assert_eq!(ok[0].row.sender.as_deref(), Some("wxid_quiet"));
        // 但搜索的文字里不含这个前缀
        assert!(a
            .search_messages("quiet", None, 50, 0, 0, 0)
            .unwrap()
            .is_empty());
        // 图片消息（类型 3）的 XML 从不参与搜索
        assert!(a
            .search_messages("aabbccdd", None, 50, 0, 0, 0)
            .unwrap()
            .is_empty());
        assert!(a
            .search_messages("  ", None, 50, 0, 0, 0)
            .unwrap()
            .is_empty());
        // 关键词里 LIKE 的通配符按字面匹配
        assert!(a
            .search_messages("%", None, 50, 0, 0, 0)
            .unwrap()
            .is_empty());
        assert!(a
            .search_messages("h_llo", None, 50, 0, 0, 0)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn search_orders_pages_and_filters_by_time() {
        let (_dir, a) = account("page");
        let all = a
            .search_messages("e", Some("wxid_bob"), 50, 0, 0, 0)
            .unwrap(); // 含 e 的消息：`hello`、`later, compressed`、`see you`
        assert_eq!(
            contents(&all),
            ["see you", "later, compressed", "hello"],
            "newest first"
        );
        assert_eq!(
            contents(
                &a.search_messages("e", Some("wxid_bob"), 1, 1, 0, 0)
                    .unwrap()
            ),
            ["later, compressed"]
        );
        assert_eq!(
            contents(
                &a.search_messages("e", Some("wxid_bob"), 50, 0, T0 + 3 * DAY, 0)
                    .unwrap()
            ),
            ["see you", "later, compressed"]
        );
        assert!(a
            .search_messages("e", Some("wxid_bob"), 50, 0, 0, T0 - 1)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn search_pages_are_those_of_a_sort_of_every_hit() {
        use crate::fixture::{Fixture, MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-search-ties");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        // 两个数据库；库内和库间都有相同的 sort_seq，还有没有 sort_seq 的行、压缩的文字、app 消息（只按标题匹配），
        // 以及从不参与搜索的类型
        let mut all = Vec::new();
        for shard in 0..2u32 {
            let msgs: Vec<MsgSpec> = (1..=60i64)
                .map(|i| {
                    let fruit = ["apple", "Apple pie", "banana"][(i % 3) as usize];
                    let mut m = MsgSpec::text(
                        i,
                        "wxid_bob",
                        T0 + (i * 7) % 40,
                        &format!("msg {shard}-{i} {fruit}"),
                    )
                    .with_sort_seq(if i % 9 == 0 {
                        0
                    } else {
                        (i % 15) * 1000 + 5
                    });
                    if i % 4 == 0 {
                        m = m.compressed();
                    }
                    if i % 5 == 0 {
                        // 链接消息，它的描述不能被匹配到
                        m = m.of_type((5 << 32) | 49);
                        m.content = format!(
                            "<msg><appmsg><title>{}</title><des>apple pie banana</des></appmsg></msg>",
                            m.content
                        );
                    }
                    if i % 11 == 0 {
                        m = m.of_type(3);
                    }
                    m
                })
                .collect();
            all.extend(msgs.iter().map(|m| (shard, m.clone())));
            f.message_shard(shard, &[("wxid_bob", msgs)]);
        }
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let shown = |m: &MsgSpec| match m.local_type {
            1 => Some(m.content.clone()),
            k if k & 0xffff_ffff == 49 => m
                .content
                .split_once("<title>")
                .and_then(|(_, t)| t.split_once("</title>"))
                .map(|(t, _)| t.to_string()),
            _ => None,
        };
        let expected = |keyword: &str, limit: usize, offset: usize, begin: i64, end: i64| {
            let mut hits: Vec<_> = all
                .iter()
                .filter(|(_, m)| {
                    shown(m).is_some_and(|t| t.to_lowercase().contains(keyword))
                        && (begin == 0 || m.create_time >= begin)
                        && (end == 0 || m.create_time <= end)
                })
                .map(|(shard, m)| {
                    let seq = match m.sort_seq.unwrap() {
                        0 => m.create_time * 1000,
                        s => s,
                    };
                    ((seq, m.create_time, m.local_id), *shard)
                })
                .collect();
            // 最新的在前；相同的键按数据库的顺序
            hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            hits.into_iter()
                .skip(offset)
                .take(limit)
                .map(|((_, _, id), shard)| (format!("message_{shard}"), id))
                .collect::<Vec<_>>()
        };
        for keyword in ["apple", "banana", "pie", "msg", "zzz"] {
            // 在每个位置结束的页，有的结束在一串相同的 sort_seq 中间
            let pages = (1..=14).map(|limit| (limit, 0)).chain([
                (50, 0),
                (5, 5),
                (7, 3),
                (4, 9),
                (1, 30),
                (200, 0),
                (10, 100),
            ]);
            for (limit, offset) in pages {
                for (begin, end) in [(0, 0), (T0 + 10, T0 + 30)] {
                    let got: Vec<(String, i64)> = a
                        .search_messages(
                            &keyword.to_uppercase(),
                            Some("wxid_bob"),
                            limit as i32,
                            offset as i32,
                            begin,
                            end,
                        )
                        .unwrap()
                        .iter()
                        .map(|h| {
                            assert_eq!(h.session_id, "wxid_bob");
                            (format!("message_{}", h.row.shard), h.row.local_id)
                        })
                        .collect();
                    assert_eq!(
                        got,
                        expected(keyword, limit, offset, begin, end),
                        "{keyword} limit {limit} offset {offset} from {begin} to {end}"
                    );
                }
            }
        }
        // 结果带着整行，文字已解码
        let first = &a.search_messages("pie", None, 1, 0, 0, 0).unwrap()[0].row;
        assert!(first.content.ends_with("Apple pie"));
        assert_eq!(first.sender.as_deref(), Some("wxid_bob"));
    }

    /// 索引没有收录的 app 消息在会话的 `sort_seq` 上限以下时也搜得到：文字消息索引收录完整，
    /// app 消息不一定（#1676）。
    #[test]
    fn an_app_message_the_index_does_not_hold_below_its_max_is_found() {
        use crate::fixture::{Fixture, FtsSpec, MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-search-app-gap");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let room = "room9@chatroom";
        f.session_db(&["room9@chatroom", "wxid_bob"].map(|username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }));
        let app = MsgSpec::text(
            1,
            "wxid_alice",
            T0 + 1,
            "wxid_alice:\n<msg><appmsg><title>hidden-file.pdf</title><type>6</type></appmsg></msg>",
        )
        .with_sort_seq(1500)
        .of_type((6 << 32) | 49);
        let indexed = [
            MsgSpec::text(2, "wxid_alice", T0 + 2, "wxid_alice:\nmiddle apple").with_sort_seq(2500),
            MsgSpec::text(3, "wxid_alice", T0 + 3, "wxid_alice:\nnewest apple").with_sort_seq(4000),
        ];
        f.message_shard(
            0,
            &[(room, vec![app, indexed[0].clone(), indexed[1].clone()])],
        );
        // 索引收录了两条文字消息，没有收 1500 处的文件消息
        f.message_fts_db(&[vec![
            FtsSpec {
                text: "middle apple".into(),
                local_id: 2,
                sort_seq: 2500,
                local_type: 1,
                session: room,
                create_time: T0 + 2,
            },
            FtsSpec {
                text: "newest apple".into(),
                local_id: 3,
                sort_seq: 4000,
                local_type: 1,
                session: room,
                create_time: T0 + 3,
            },
        ]]);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        // 同时搜几个会话时不先从最新的消息读：索引上限以下、索引里没有的 app 消息也要扫描到
        let rows = a.search_messages("hidden", None, 10, 0, 0, 0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.local_id, 1);
    }

    /// 索引收录了的 app 消息只按索引里的文字匹配，不再从消息表扫描一次（#1705）；索引里的 `sort_seq` 与消息表的不同、
    /// 对不上的 app 消息照样扫描。
    #[test]
    fn an_app_message_the_index_holds_is_matched_by_the_index_only() {
        use crate::fixture::{Fixture, FtsSpec, MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-search-app-held");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let room = "room9@chatroom";
        f.session_db(&[room, "wxid_bob"].map(|username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }));
        let file = (6 << 32) | 49;
        let app = |local_id: i64, sort_seq: i64, title: &str| {
            MsgSpec::text(
                local_id,
                "wxid_alice",
                T0 + local_id,
                &format!(
                    "wxid_alice:\n<msg><appmsg><title>{title}</title><type>6</type></appmsg></msg>"
                ),
            )
            .with_sort_seq(sort_seq)
            .of_type(file)
        };
        let newest = MsgSpec::text(3, "wxid_alice", T0 + 3, "wxid_alice:\nnewest apple")
            .with_sort_seq(4000)
            .compressed();
        f.message_shard(
            0,
            &[(
                room,
                vec![
                    app(1, 1500, "held-file.pdf"),
                    app(2, 2500, "moved-file.pdf"),
                    newest,
                ],
            )],
        );
        let fts = |text: &str, local_id: i64, sort_seq: i64, local_type: i64| FtsSpec {
            text: text.into(),
            local_id,
            sort_seq,
            local_type,
            session: room,
            create_time: T0 + local_id,
        };
        // 索引里 1500 处的文件消息记着与标题不同的文字，只用来分辨结果来自哪一边；
        // 2500 处的文件消息在索引里的 sort_seq 是 2400，对不上
        f.message_fts_db(&[vec![
            fts("indexed-name.pdf", 1, 1500, file),
            fts("moved-file.pdf", 2, 2400, file),
            fts("newest apple", 3, 4000, 1),
        ]]);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let found = |keyword: &str, session: Option<&str>| -> Vec<i64> {
            a.search_messages(keyword, session, 10, 0, 0, 0)
                .unwrap()
                .iter()
                .map(|h| h.row.local_id)
                .collect()
        };
        // 只搜一个会话时，预算为 0 让读取停在最新的一条（压缩的，SQL 筛不掉）上，
        // 更早的从索引读，再扫描索引没收录的部分
        TEST_NEWEST_FIRST_ROWS.with(|b| b.set(0));
        for session in [None, Some(room)] {
            assert_eq!(found("indexed-name", session), [1], "in {session:?}");
            assert!(found("held-file", session).is_empty(), "in {session:?}");
            assert_eq!(found("moved-file", session), [2], "in {session:?}");
        }
        // 列出 app 消息时只按范围读 `(local_type, sort_seq)` 索引，不读消息本身，也不读其他类型的那部分索引
        let t = &a.message_tables_of(&[room.to_string()]).unwrap()[0][0];
        let plan = a
            .with_db(&t.db, |conn| {
                let mut stmt =
                    conn.prepare(&format!("explain query plan {}", app_keys_sql(&t.table)))?;
                let details = stmt.query_map([], |r| r.get::<_, String>(3))?;
                Ok(details.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap();
        let reads: Vec<&String> = plan
            .iter()
            .filter(|p| p.starts_with("SCAN") || p.starts_with("SEARCH"))
            .collect();
        assert_eq!(reads.len(), 2, "{plan:?}");
        assert!(
            reads
                .iter()
                .all(|p| p.starts_with("SEARCH") && p.contains("COVERING INDEX")),
            "{plan:?}"
        );
        // 索引上限以下的语音按类型索引从新到旧读，不扫描整张表，也不另外排序（#1719）；
        // 上限以上的扫描仍按 `sort_seq` 索引读
        let plan_of = |cond: &str| {
            let sql = format!(
                "explain query plan {} and m.sort_seq <> 0 order by m.sort_seq desc",
                scan_sql(&t.table, "apple", "", cond)
            );
            a.with_db(&t.db, |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let details = stmt.query_map(["%apple%"], |r| r.get::<_, String>(3))?;
                Ok(details.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap()
        };
        let voices = plan_of(&format!(
            " and m.local_type = {VOICE} and (m.sort_seq > 2000) is not 1"
        ));
        assert!(
            matches!(&voices[..], [p] if p.starts_with("SEARCH") && p.contains("_TYPE_SEQ (local_type=?)")),
            "{voices:?}"
        );
        let newer = plan_of(" and m.sort_seq > 2000");
        assert!(
            matches!(&newer[..], [p] if p.starts_with("SEARCH") && p.contains("_SORTSEQ (sort_seq>?)")),
            "{newer:?}"
        );
    }

    #[test]
    fn search_reads_wechats_index_and_scans_what_it_does_not_hold() {
        use crate::fixture::{Fixture, FtsSpec, MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-search-fts");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let room = "room9@chatroom";
        f.session_db(&[room, "wxid_bob"].map(|username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }));
        // 索引收录了群里 sort_seq 不超过这个值的消息，没有更新的，也没有 bob 的
        const INDEXED_UP_TO: i64 = 40_000;
        let mut all = Vec::new();
        let mut groups = vec![Vec::new(), Vec::new()];
        for shard in 0..2u32 {
            let msgs: Vec<MsgSpec> = (1..=25i64)
                .map(|i| {
                    let fruit = ["apple", "Apple pie", "banana"][(i % 3) as usize];
                    // 两个数据库的 sort_seq 增长快慢不同，库间有少数相同的 sort_seq
                    let seq = if shard == 0 { i * 2000 } else { i * 3000 + 1000 };
                    let said = format!("msg {shard}-{i} {fruit}");
                    let mut m =
                        MsgSpec::text(i, "wxid_alice", T0 + seq / 1000, &format!("wxid_alice:\n{said}"))
                            .with_sort_seq(seq);
                    if i % 4 == 0 {
                        m = m.compressed();
                    }
                    if i % 5 == 0 {
                        // 引用消息：标题是它的文字，被引用的消息不算
                        m = m.of_type((57 << 32) | 49);
                        m.content = format!(
                            "wxid_alice:\n<msg><appmsg><title>{said}</title><refermsg><content>banana pie</content>\
                             </refermsg></appmsg></msg>"
                        );
                    }
                    if i % 7 == 0 {
                        // 语音：索引不收录，只按转出的文字匹配，XML 里的词不算；21 没有转过文字（#1719）
                        m = m.of_type(VOICE);
                        m.content = format!(
                            "wxid_alice:\n<msg><voicemsg voicelength=\"1000\" fromusername=\"{fruit}\" /></msg>"
                        );
                        if i != 21 {
                            m = m.with_voice_transcript(&said);
                        }
                    }
                    m
                })
                .collect();
            for m in msgs
                .iter()
                .filter(|m| m.local_type != VOICE && m.sort_seq.unwrap() <= INDEXED_UP_TO)
            {
                let said = m.content.split_once(":\n").unwrap().1;
                // 微信保存去掉发送者后的文字；app 消息保存标题再加一点别的
                let text = match m.local_type {
                    1 => said.to_string(),
                    _ => format!("{} indexed", indexed_text(m.local_type, said, false)),
                };
                // 索引的分组与数据库的编号不对应
                groups[1 - shard as usize].push(FtsSpec {
                    text,
                    local_id: m.local_id,
                    sort_seq: m.sort_seq.unwrap(),
                    local_type: m.local_type,
                    session: room,
                    create_time: m.create_time,
                });
            }
            all.extend(msgs.iter().map(|m| (room, shard, m.clone())));
            let mut sessions = vec![(room, msgs)];
            if shard == 0 {
                let bob: Vec<MsgSpec> = (100..110i64)
                    .map(|i| {
                        let m = MsgSpec::text(i, "wxid_bob", T0 + i, &format!("bob {i} apple"))
                            .with_sort_seq((i - 100) * 4000 + 500);
                        // 索引不认识的会话里的语音
                        match i {
                            105 => m
                                .of_type(VOICE)
                                .with_voice_transcript("bob's voice: banana"),
                            _ => m,
                        }
                    })
                    .collect();
                all.extend(bob.iter().map(|m| ("wxid_bob", 0, m.clone())));
                sessions.push(("wxid_bob", bob));
            }
            f.message_shard(shard, &sessions);
        }
        // 被索引之后又删除的消息
        groups[0].push(FtsSpec {
            text: "deleted apple".into(),
            local_id: 77,
            sort_seq: 39_500,
            local_type: 1,
            session: room,
            create_time: T0 + 39,
        });
        f.message_fts_db(&groups);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();

        let shown = |session: &str, m: &MsgSpec| -> String {
            if m.local_type == VOICE {
                return m
                    .packed_info
                    .as_deref()
                    .and_then(crate::packed_info::voice_transcript)
                    .unwrap_or_default();
            }
            let said = m
                .content
                .split_once(":\n")
                .map_or(m.content.as_str(), |(_, s)| s);
            let fallback = indexed_text(m.local_type, &m.content, session == room);
            match (
                session == room && m.sort_seq.unwrap() <= INDEXED_UP_TO,
                m.local_type,
            ) {
                (true, 1) => said.to_string(),
                (true, _) => format!("{fallback} indexed"),
                (false, _) => fallback,
            }
        };
        let expected = |keyword: &str,
                        session: Option<&str>,
                        limit: usize,
                        offset: usize,
                        begin: i64,
                        end: i64| {
            let mut hits: Vec<_> = all
                .iter()
                .filter(|(s, _, m)| {
                    session.is_none_or(|x| x == *s)
                        && shown(s, m).to_lowercase().contains(keyword)
                        && (begin == 0 || m.create_time >= begin)
                        && (end == 0 || m.create_time <= end)
                })
                .map(|(s, shard, m)| {
                    (
                        m.sort_seq.unwrap(),
                        s.to_string(),
                        format!("message_{shard}"),
                        m.local_id,
                    )
                })
                .collect();
            // 最新的在前：先按 sort_seq，再按 local_id（这里的时间随 sort_seq 增长）
            hits.sort_by_key(|h| std::cmp::Reverse((h.0, h.3)));
            hits.into_iter()
                .skip(offset)
                .take(limit)
                .map(|(_, s, db, id)| (s, db, id))
                .collect::<Vec<_>>()
        };
        // 一个会话先从最新的消息开始读，群的两张表各读到预算的一半为止，然后读索引：预算为 0 时全部由索引给出；
        // 不限预算时搜索一个会话从不读索引。从消息读取时 app 消息只按标题匹配，
        // 所以索引文字中标题之后的词（`indexed`）在一个会话里只能在读取停下的位置以下找到。
        for budget in (0..=12).map(|rows| rows * 2).chain([usize::MAX]) {
            TEST_NEWEST_FIRST_ROWS.with(|b| b.set(budget));
            for keyword in ["apple", "pie", "indexed", "msg", "alice", "banana", "zzz"] {
                for session in [Some(room), None] {
                    if keyword == "indexed" && session.is_some() && budget != 0 {
                        if budget == usize::MAX {
                            assert!(a
                                .search_messages(keyword, session, 50, 0, 0, 0)
                                .unwrap()
                                .is_empty());
                        }
                        continue;
                    }
                    for (limit, offset) in
                        (1..=8)
                            .map(|l| (l, 0))
                            .chain([(5, 5), (3, 10), (50, 0), (10, 40)])
                    {
                        for (begin, end) in [(0, 0), (T0 + 10, T0 + 45)] {
                            let got: Vec<_> = a
                                .search_messages(
                                    &keyword.to_uppercase(),
                                    session,
                                    limit as i32,
                                    offset as i32,
                                    begin,
                                    end,
                                )
                                .unwrap()
                                .iter()
                                .map(|h| {
                                    (
                                        h.session_id.clone(),
                                        format!("message_{}", h.row.shard),
                                        h.row.local_id,
                                    )
                                })
                                .collect();
                            assert_eq!(
                            got,
                            expected(keyword, session, limit, offset, begin, end),
                            "{keyword} in {session:?}, limit {limit} offset {offset}, from {begin} to {end}, \
                             budget {budget}"
                        );
                        }
                    }
                }
            }
        }
        // 与扫描得到的一样是整行
        TEST_NEWEST_FIRST_ROWS.with(|b| b.set(0));
        let first = &a
            .search_messages("indexed", Some(room), 1, 0, 0, 0)
            .unwrap()[0]
            .row;
        assert_eq!(first.sender.as_deref(), Some("wxid_alice"));
        assert!(first.content.contains("<refermsg>"));
    }

    /// 给了时间范围的任何一端，时间为负的消息都不列出，从微信的索引读到的和扫描到的一样（#1534、#1633）。
    #[test]
    fn a_search_range_with_one_end_leaves_out_messages_sent_before_the_epoch() {
        use crate::fixture::{Fixture, FtsSpec, MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-search-one-end");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&["wxid_bob", "wxid_amy"].map(|username| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }));
        let said = |local_id, create_time, sort_seq| {
            MsgSpec::text(local_id, "wxid_bob", create_time, "apple").with_sort_seq(sort_seq)
        };
        // 索引收录到 sort_seq 为 6000 的消息为止
        let indexed = [
            said(1, 5, 5000),
            said(2, -6, 6000),
            said(5, 9, 0),
            said(6, -9, 0),
        ];
        let scanned = [said(3, 7, 7000), said(4, -8, 8000)];
        f.message_shard(0, &[("wxid_bob", [&indexed[..], &scanned].concat())]);
        f.message_fts_db(&[indexed
            .iter()
            .map(|m| FtsSpec {
                text: m.content.clone(),
                local_id: m.local_id,
                sort_seq: m.sort_seq.unwrap(),
                local_type: 1,
                session: "wxid_bob",
                create_time: m.create_time,
            })
            .collect()]);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        for budget in [0, usize::MAX] {
            TEST_NEWEST_FIRST_ROWS.with(|b| b.set(budget));
            for session in [None, Some("wxid_bob")] {
                for ((begin, end), want) in [
                    ((0, 0), &[5, 4, 3, 2, 1, 6][..]),
                    ((-9, -9), &[5, 4, 3, 2, 1, 6]),
                    ((0, 100), &[5, 3, 1]),
                    ((-9, 7), &[3, 1]),
                    ((1, 0), &[5, 3, 1]),
                    ((6, 8), &[3]),
                ] {
                    let found = a
                        .search_messages("apple", session, 50, 0, begin, end)
                        .unwrap();
                    let ids: Vec<i64> = found.iter().map(|hit| hit.row.local_id).collect();
                    assert_eq!(
                        ids, want,
                        "{session:?} from {begin} to {end}, budget {budget}"
                    );
                }
            }
        }
        TEST_NEWEST_FIRST_ROWS.with(|b| b.set(NEWEST_FIRST_ROWS));
    }

    /// 没有索引的账号扫描全部消息；看不到索引在不在、索引读不出来时也扫描全部消息，结果相同（#1650）。
    #[test]
    fn an_index_that_cannot_be_read_is_replaced_by_reading_every_message() {
        use crate::fixture::FtsSpec;
        let root = TestDir::new("weflow-search-unread");
        let f = Fixture::standard(&root);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let found = |session| a.search_messages("later", session, 50, 0, 0, 0);
        let (expected, in_bob) = (found(None).unwrap(), found(Some("wxid_bob")).unwrap());
        assert!(!expected.is_empty() && !in_bob.is_empty());
        let scanned = |why: &str| {
            assert_eq!(found(None).unwrap(), expected, "{why}");
            assert_eq!(found(Some("wxid_bob")).unwrap(), in_bob, "{why}");
        };
        let rel = "message/message_fts.db";
        let index = f.db_storage().join(rel);
        std::fs::create_dir(&index).unwrap();
        scanned("a folder in its place");
        std::fs::remove_dir(&index).unwrap();
        // 绕回自己的符号链接：系统报告不了它在不在
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("message_fts.db", &index).unwrap();
            scanned("a link to itself");
            std::fs::remove_file(&index).unwrap();
        }
        scanned("no index");

        // 索引收录了一条 sort_seq 很旧的消息，其余的仍从消息表扫描
        f.message_fts_db(&[vec![FtsSpec {
            text: "unrelated".into(),
            local_id: 1,
            sort_seq: 1,
            local_type: 1,
            session: "wxid_bob",
            create_time: T0,
        }]]);
        scanned("an index");
        let whole = f.damage(rel, |page| page == 1);
        scanned("a damaged first page");
        f.overwrite(rel, &whole);
        scanned("restored");
        // 读得出有哪些表，读不出表里的行
        f.damage(rel, |page| page > 1);
        scanned("damaged rows");
    }

    /// `sort_seq` 不是整数的消息（读作缺失）既在索引里又从消息表扫描得到时只算一条：
    /// 各页连起来每条消息各一次，不缺不重（#1650）。
    #[test]
    fn a_message_whose_position_is_not_an_integer_is_found_once() {
        use crate::fixture::SessionSpec;
        for odd in ["'x'", "x'31'", "5000.5"] {
            let root = TestDir::new("weflow-search-odd-seq");
            let f = Fixture::new(&root, "wxid_me_ab12");
            f.session_db(&["wxid_bob", "wxid_amy"].map(|username| SessionSpec {
                username,
                summary: "",
                last_timestamp: T0,
                unread: 0,
                last_msg_type: 1,
                ..Default::default()
            }));
            // 第 2 条的 sort_seq 不是整数，第 4 条索引还没收录
            let rows = [(1, "1000", 1), (2, odd, 2), (3, "3000", 3), (4, "4000", 4)];
            let table = crate::msg::table_name_for("wxid_bob");
            let messages = rows.map(|(id, seq, time)| {
                format!("insert into \"{table}\" values ({id}, {id}, {seq}, {time}, 2, 1, 1, null, 'apple', null, null);")
            });
            f.db_from(
                "message/message_0.db",
                &format!(
                    "create table Name2Id(user_name text primary key, is_session integer);
                     insert into Name2Id(rowid, user_name) values (1, 'wxid_bob');
                     create table \"{table}\"(local_id integer primary key, server_id integer, sort_seq integer,
                         create_time integer, status integer, real_sender_id integer, local_type integer,
                         compress_content, message_content, source text, packed_info_data blob);
                     {}",
                    messages.concat()
                ),
            );
            let indexed = rows[..3].iter().map(|(id, seq, time)| {
                format!(
                    "insert into message_fts_v4_0 values ('apple', {id}, {seq}, 1, 1, 0, {time});"
                )
            });
            f.db_from(
                "message/message_fts.db",
                &format!(
                    "create table fts_username_v1(username text primary key);
                     insert into fts_username_v1(rowid, username) values (1, 'wxid_bob');
                     create virtual table message_fts_v4_0 using fts5(acontent, message_local_id unindexed,
                         sort_seq unindexed, local_type unindexed, session_id unindexed, sender_id unindexed,
                         create_time unindexed);
                     {}",
                    indexed.collect::<String>()
                ),
            );
            let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
            for session in [None, Some("wxid_bob")] {
                for limit in 1..=5 {
                    let ids: Vec<i64> = (0..6)
                        .step_by(usize::try_from(limit).unwrap())
                        .flat_map(|offset| {
                            a.search_messages("apple", session, limit, offset, 0, 0)
                                .unwrap()
                        })
                        .map(|hit| hit.row.local_id)
                        .collect();
                    assert_eq!(ids, [4, 3, 2, 1], "{odd} {session:?} {limit} a page");
                }
            }
        }
    }

    #[test]
    fn media_stream_pages_images_and_videos() {
        let (_dir, a) = account("media");
        let ids = vec!["wxid_bob".to_string(), "room1@chatroom".to_string()];
        let (rows, more) = a.scan_media_stream(&ids, 1, 0, 0, 10, 0).unwrap();
        assert_eq!(rows.len(), 1, "one image in the fixture");
        assert_eq!(rows[0].session_id, "wxid_bob");
        assert_eq!(rows[0].row.local_type, 3);
        assert!(!more);
        assert!(
            a.scan_media_stream(&ids, 2, 0, 0, 10, 0)
                .unwrap()
                .0
                .is_empty(),
            "no videos"
        );
        let (both, _) = a.scan_media_stream(&ids, 0, 0, 0, 10, 0).unwrap();
        assert_eq!(both, rows);
        let (page, more) = a.scan_media_stream(&ids, 1, 0, 0, 1, 1).unwrap();
        assert!(page.is_empty() && !more);
    }

    /// `scan_media_stream` 的每一页，都是把全部符合的行稳定地按最新在前排序（会话按请求的顺序，再按分片）后的一段；
    /// 其中有跨会话和跨分片的相同键、没有 `sort_seq` 的行、混入的其他类型，以及时间范围。
    #[test]
    fn media_stream_pages_are_slices_of_every_row_sorted() {
        use crate::fixture::{Fixture, MsgSpec};
        let root = TestDir::new("weflow-media-stream-pages");
        let f = Fixture::new(&root, "wxid_me_ab12");
        // 用固定种子的线性同余生成器（LCG）让结果可以重现；取值范围小，相同的键才常见
        let mut x: u64 = 7;
        let mut next = |m: u64| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            i64::try_from((x >> 33) % m).expect("small")
        };
        let sessions = ["wxid_bob", "room1@chatroom", "wxid_carol"];
        for shard in 0..2u32 {
            let per_session: Vec<(&str, Vec<MsgSpec>)> = sessions
                .iter()
                .map(|&sid| {
                    let msgs = (1..=40)
                        .map(|local_id| {
                            let create_time = T0 + next(6) * 60;
                            let local_type =
                                [IMAGE, VIDEO, 1, 34][usize::try_from(next(4)).expect("small")];
                            let spec = MsgSpec::text(
                                local_id,
                                "wxid_bob",
                                create_time,
                                &format!("{sid}/{shard}/{local_id}"),
                            )
                            .of_type(local_type);
                            // 少数行没有 sort_seq 或者是负数，其余的落在粗的网格上，让不同表的键相同
                            match next(6) {
                                0 => spec.with_sort_seq(0),
                                1 => spec.with_sort_seq(next(3) - 3),
                                _ => spec.with_sort_seq(create_time * 1000 + next(3)),
                            }
                        })
                        .collect();
                    (sid, msgs)
                })
                .collect();
            f.message_shard(shard, &per_session);
        }
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let ids: Vec<String> = sessions.iter().map(|s| (*s).to_string()).collect();

        for (media_type, kinds) in [(1, "3"), (2, "43"), (0, "3,43")] {
            for (begin, end) in [(0, 0), (T0 + 60, T0 + 240)] {
                let mut every: Vec<SessionRow> = Vec::new();
                for (sid, tables) in ids.iter().zip(a.message_tables_of(&ids).unwrap()) {
                    for t in &tables {
                        let sql = Account::select_sql(
                            t,
                            &format!(
                                "where m.local_type in ({kinds}){}",
                                range_sql("m.create_time", begin, end)
                            ),
                        );
                        every.extend(a.read_rows(t, &sql, &[]).unwrap().into_iter().map(|row| {
                            SessionRow {
                                session_id: sid.clone(),
                                row,
                            }
                        }));
                    }
                }
                every.sort_by_key(|p| std::cmp::Reverse(p.row.key()));
                assert!(
                    every.len() > 20,
                    "enough rows to page through: {}",
                    every.len()
                );
                for (limit, offset) in [
                    (1, 0),
                    (5, 0),
                    (5, 3),
                    (7, 14),
                    (50, 0),
                    (3, every.len() - 2),
                    (4, every.len() + 1),
                    (0, 0),
                    (0, 9),
                ] {
                    let (page, more) = a
                        .scan_media_stream(
                            &ids,
                            media_type,
                            begin,
                            end,
                            i32::try_from(limit).unwrap(),
                            i32::try_from(offset).unwrap(),
                        )
                        .unwrap();
                    let want: Vec<&SessionRow> = every
                        .iter()
                        .skip(offset)
                        .take(if limit == 0 { usize::MAX } else { limit })
                        .collect();
                    let got: Vec<&SessionRow> = page.iter().collect();
                    assert_eq!(
                        got, want,
                        "type {media_type}, range ({begin}, {end}), limit {limit}, offset {offset}"
                    );
                    assert_eq!(
                        more,
                        limit > 0 && every.len() > offset + limit,
                        "more: type {media_type}, limit {limit}, offset {offset}"
                    );
                }
            }
        }
    }

    #[test]
    fn voice_is_found_by_server_id_or_by_local_id_and_time_window() {
        let (_dir, a) = account("voice");
        let bob = vec!["wxid_bob".to_string()];
        assert_eq!(
            a.voice_data(T0 + 500, 6, 9_000_000_000_001, &bob).unwrap(),
            "01020304",
            "exact server id"
        );
        assert_eq!(
            a.voice_data(T0 + 500, 6, 0, &bob).unwrap(),
            "01020304",
            "local id + time"
        );
        assert_eq!(
            a.voice_data(T0 + 503, 6, 0, &bob).unwrap(),
            "01020304",
            "within the +-5 s window"
        );
        assert_eq!(
            a.voice_data(T0 + 520, 6, 0, &bob).unwrap(),
            "",
            "outside the window"
        );
        assert_eq!(
            a.voice_data(T0 + 600, 7, 9_000_000_000_002, &bob).unwrap(),
            "aabbcc",
            "fragments are joined in data_index order"
        );
        // 候选列表决定在谁的聊天里查找
        assert_eq!(
            a.voice_data(T0 + 700, 8, 9_000_000_000_003, &bob).unwrap(),
            ""
        );
        assert_eq!(
            a.voice_data(T0 + 700, 8, 9_000_000_000_003, &["wxid_me".to_string()])
                .unwrap(),
            "09"
        );
        assert_eq!(
            a.voice_data(T0 + 700, 8, 9_000_000_000_003, &[]).unwrap(),
            "09",
            "no candidates: any chat"
        );
        assert_eq!(
            a.voice_data(T0, 0, 0, &[]).unwrap(),
            "",
            "no key at all matches nothing"
        );
    }

    #[test]
    fn voice_batch_mixes_hits_and_misses() {
        let (_dir, a) = account("vbatch");
        let request = |create_time, local_id, svr_id, candidates: &[&str]| VoiceRequest {
            create_time,
            local_id,
            svr_id,
            candidates: candidates.iter().map(|c| c.to_string()).collect(),
        };
        let requests = [
            request(T0 + 500, 6, 9_000_000_000_001, &["wxid_bob"]),
            request(T0 + 600, 7, 9_000_000_000_002, &["wxid_bob", "wxid_me"]),
            request(1, 99, 5, &[]),
        ];
        assert_eq!(
            a.voice_data_batch(&requests)
                .into_iter()
                .collect::<Result<Vec<_>>>()
                .unwrap(),
            [
                Some("01020304".to_string()),
                Some("aabbcc".to_string()),
                None
            ]
        );
        assert!(a.voice_data_batch(&[]).is_empty());
    }

    /// 编号在前的媒体库缺少要用的表或列时，接着看后面的库，全部都缺时按没有处理（#1640）；读不出来的仍是错误，
    /// 不知道里面有没有这条语音。
    #[test]
    fn a_media_database_without_voices_does_not_hide_the_others_unless_it_cannot_be_read() {
        use crate::fixture::VoiceSpec;
        let bob = ["wxid_bob".to_string()];
        let voice = VoiceSpec {
            chat: "wxid_bob",
            create_time: T0,
            local_id: 6,
            svr_id: 60,
            data: vec![1, 2],
            index: "0",
        };
        let names = "create table Name2Id(user_name text primary key);
             insert into Name2Id values ('wxid_bob');";
        let voices =
            "create table VoiceInfo(chat_name_id integer, create_time integer, local_id integer,
             svr_id integer, voice_data blob, data_index text default '0');";
        let lacking = [
            ("tables", "create table Other(x);".to_string()),
            ("voices", names.to_string()),
            ("names", voices.to_string()),
            (
                "server-id",
                format!("{names} create table VoiceInfo(chat_name_id integer, local_id integer);"),
            ),
            (
                "user-name",
                format!("create table Name2Id(name text); {voices}"),
            ),
        ];
        for (tag, sql) in lacking {
            let root = TestDir::new(&format!("weflow-media-voice-{tag}"));
            let f = Fixture::new(&root, "wxid_me_ab12");
            f.db_from("message/media_0.db", &sql);
            let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
            let read = || acct.voice_data(T0, 6, 60, &bob);
            assert_eq!(read().unwrap(), "", "{tag}: no other database");
            f.media_db(1, std::slice::from_ref(&voice));
            assert_eq!(read().unwrap(), "0102", "{tag}");
        }

        let root = TestDir::new("weflow-media-voice-damaged");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.media_db(0, &[]);
        f.media_db(1, &[voice]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        assert_eq!(acct.voice_data(T0, 6, 60, &bob).unwrap(), "0102");
        f.damage("message/media_0.db", |page| page > 1);
        let why = format!("{:#}", acct.voice_data(T0, 6, 60, &bob).unwrap_err());
        assert!(why.contains("media_0.db is damaged"), "{why}");
    }

    /// 说明文字的两张表缺一张时照样读另一张，都缺时没有说明文字；读不出来的仍是错误（#1640）。
    #[test]
    fn captions_are_read_from_the_tables_there_are() {
        let own = "create table kNonStoreEmoticonTable(md5 text, caption text);
             insert into kNonStoreEmoticonTable values ('AA', 'own');";
        let store = "create table kStoreEmoticonCaptionsTable(md5_ text, language_ text, caption_ text);
             insert into kStoreEmoticonCaptionsTable values ('aa', 'zh', 'store'), ('BB', 'zh', 'shop');";
        let nothing = "create table Other(x);";
        for (tag, sql, want) in [
            (
                "both",
                format!("{own} {store}"),
                &[("aa", "own"), ("bb", "shop")][..],
            ),
            ("own", own.to_string(), &[("aa", "own")]),
            (
                "store",
                store.to_string(),
                &[("aa", "store"), ("bb", "shop")],
            ),
            ("neither", nothing.to_string(), &[]),
        ] {
            let root = TestDir::new(&format!("weflow-media-captions-{tag}"));
            let f = Fixture::new(&root, "wxid_me_ab12");
            f.db_from("emoticon/emoticon.db", &sql);
            let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
            let want: HashMap<String, String> = want
                .iter()
                .map(|(md5, caption)| (md5.to_string(), caption.to_string()))
                .collect();
            assert_eq!(acct.emoticon_captions().unwrap(), want, "{tag}");
            f.damage("emoticon/emoticon.db", |page| page > 1);
            let read = acct.emoticon_captions();
            assert_eq!(read.is_err(), tag != "neither", "{tag}: {read:?}");
        }
    }

    #[test]
    fn emoticon_urls_and_captions() {
        let (_dir, a) = account("emoji");
        assert_eq!(
            a.emoticon_cdn_url("aabbccddeeff00112233445566778899")
                .unwrap(),
            "http://cdn/e1",
            "md5 is case-insensitive, CDN first"
        );
        assert_eq!(
            a.emoticon_cdn_url("11223344556677889900AABBCCDDEEFF")
                .unwrap(),
            "http://ext/e2",
            "falls back to the external url"
        );
        assert_eq!(
            a.emoticon_cdn_url("ffffffffffffffffffffffffffffffff")
                .unwrap(),
            ""
        );
        let all = a.emoticon_captions().unwrap();
        assert_eq!(
            all.get("aabbccddeeff00112233445566778899")
                .map(String::as_str),
            Some("smile"),
            "keyed by the lower-case md5"
        );
        assert_eq!(
            all.get("deadbeefdeadbeefdeadbeefdeadbeef")
                .map(String::as_str),
            Some("商店表情"),
            "store captions prefer Chinese"
        );
        assert_eq!(all.get("ffffffffffffffffffffffffffffffff"), None);
    }

    #[test]
    fn the_media_index_names_the_files_of_an_md5_newest_first() {
        use crate::fixture::HardlinkSpec;
        use std::path::Path;
        let root = TestDir::new("weflow-media-hardlink");
        let f = Fixture::standard(&root);
        let a = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        // 没有索引：结果为空，也不报错
        assert!(a.image_hardlink_index().unwrap().is_empty());
        assert!(a
            .video_hardlinks("11223344556677889900aabbccddeeff")
            .unwrap()
            .is_empty());

        let (image, video, talker) = (
            "aabbccddeeff00112233445566778899",
            "11223344556677889900aabbccddeeff",
            "d41d8cd98f00b204e9800998ecf8427e",
        );
        f.hardlink_db(&[
            HardlinkSpec::image(
                image,
                "0123456789abcdef0123456789abcdef_t.dat",
                talker,
                "2023-11",
            ),
            HardlinkSpec {
                modify_time: T0 + DAY,
                ..HardlinkSpec::image(
                    image,
                    "0123456789abcdef0123456789abcdef_h.dat",
                    talker,
                    "2023-12",
                )
            },
            // 类型为 4 的行不对应文件
            HardlinkSpec {
                kind: 4,
                ..HardlinkSpec::image(image, "0", talker, "2023-11")
            },
            // 会跑出所在文件夹的文件名不采用
            HardlinkSpec::image(image, "../escape.dat", talker, "2023-11"),
            // 以大写保存的 md5 用小写也能找到
            HardlinkSpec::image(
                "FFEEDDCCBBAA99887766554433221100",
                "ffeeddccbbaa99887766554433221100.dat",
                talker,
                "2023-11",
            ),
            HardlinkSpec::video(video, "ffeeddccbbaa99887766554433221100.mp4", "2023-11"),
        ]);
        let image_path = |month: &str, name: &str| {
            Path::new("msg/attach")
                .join(talker)
                .join(month)
                .join("Img")
                .join(name)
        };
        let index = a.image_hardlink_index().unwrap();
        assert_eq!(
            index[image],
            [
                image_path("2023-12", "0123456789abcdef0123456789abcdef_h.dat"),
                image_path("2023-11", "0123456789abcdef0123456789abcdef_t.dat"),
            ]
        );
        assert_eq!(
            index["ffeeddccbbaa99887766554433221100"],
            [image_path(
                "2023-11",
                "ffeeddccbbaa99887766554433221100.dat"
            )]
        );
        // 每种媒体在各自的表里
        assert_eq!(index.len(), 2);
        assert_eq!(
            a.video_hardlinks(&video.to_uppercase()).unwrap(),
            [Path::new(
                "msg/video/2023-11/ffeeddccbbaa99887766554433221100.mp4"
            )]
        );
        assert!(a.video_hardlinks(image).unwrap().is_empty());
        assert!(a.video_hardlinks(" ").unwrap().is_empty());
    }
}
