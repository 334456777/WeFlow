//! 消息表的统计。
//!
//! 涉及一张表全部消息的统计经 `leaf_scan` 只读需要的几个单元格，在这里计数；扫描读不了的表用分组的 SQL 统计。
//!
//! 日期、小时和星期按本地时间（SQLite 的 `localtime`），与桌面版显示的一致。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use rusqlite::Row;
use serde_json::Value;

use crate::cell::{opt_text_of, text_of};
use crate::db::Account;
use crate::msg::{Gaps, MsgTable, Shards};
use crate::msg_row::{int_sql, range_sql, sent_sql};

const VOICE: i64 = 34;
const IMAGE: i64 = 3;
const VIDEO: i64 = 43;
const EMOJI: i64 = 47;
const CALL: i64 = 50;
/// `(2000 << 32) | 49` 和 `(2001 << 32) | 49`：微信 4 保存的转账和红包 app 消息。统计只读 `local_type`，不读内容，
/// 所以保存成 49、`<type>` 只在 XML 里的 app 消息算作 49，不算转账或红包（#1263）。
const TRANSFER: i64 = 8_589_934_592_049;
const RED_PACKET: i64 = 8_594_229_559_345;

/// 一组消息中最早和最晚的时间（秒）；没有，或者这个时间不是正数时为 `None`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimeRange {
    /// 最早的时间。
    pub first: Option<i64>,
    /// 最晚的时间。
    pub last: Option<i64>,
}

impl TimeRange {
    /// 从 `first` 到 `last` 的时间；不是正数的当作没有。
    pub fn new(first: i64, last: i64) -> Self {
        let positive = |time: i64| (time > 0).then_some(time);
        Self {
            first: positive(first),
            last: positive(last),
        }
    }
}

/// 会话的一张消息表，见 [`Account::message_table_stats`]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableStats {
    /// 表所在的消息库。
    pub db: PathBuf,
    /// 表名，`Msg_<用户名的 MD5>`。
    pub table: String,
    /// 表中的消息数。
    pub count: i64,
    /// 最早和最晚的消息时间；时间为 0 的消息不算最早。
    pub times: TimeRange,
}

/// 一个会话的消息数，见 [`Account::session_totals`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionTotal {
    /// 全部消息数。
    pub total: i64,
    /// 其中账号所有者发出的消息数。
    pub sent: i64,
    /// 最后一条消息的时间（秒）；不知道时为 `None`。
    pub last_time: Option<i64>,
}

impl SessionTotal {
    /// 账号所有者收到的消息数。
    pub fn received(&self) -> i64 {
        self.total - self.sent
    }
}

/// 一个会话按类型的消息数，见 [`Account::session_message_type_stats_batch`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionTypeStats {
    /// 全部消息数。
    pub total: i64,
    /// 语音。
    pub voice: i64,
    /// 图片。
    pub image: i64,
    /// 视频。
    pub video: i64,
    /// 表情。
    pub emoji: i64,
    /// 语音和视频通话。
    pub call: i64,
    /// 转账。
    pub transfer: i64,
    /// 红包。
    pub red_packet: i64,
    /// 最早和最晚的消息时间。
    pub times: TimeRange,
    /// 群聊另有的几项；其他会话为 `None`。
    pub group: Option<GroupTypeStats>,
}

/// [`SessionTypeStats`] 中群聊另有的几项。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupTypeStats {
    /// 账号所有者发出的消息数。
    pub my_messages: i64,
    /// 发过言的人数（`Name2Id` 里查得到的）。
    pub senders: usize,
}

/// 几个会话的消息的统计，见 [`Account::aggregate_stats`]。时间不是正数的消息都不算。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageStats {
    /// 全部消息数。
    pub total: i64,
    /// 其中账号所有者发出的消息数。
    pub sent: i64,
    /// 最早和最晚的消息时间。
    pub times: TimeRange,
    /// 各类型（`local_type`，没有和 0 的算 1）的消息数。
    pub types: BTreeMap<i64, i64>,
    /// 各小时（0 到 23）的消息数，没有消息的小时不列。
    pub hourly: BTreeMap<i64, i64>,
    /// 星期日（0）到星期六（6）的消息数，没有消息的不列。
    pub weekday: BTreeMap<i64, i64>,
    /// 每天（`YYYY-MM-DD`）的消息数；日期读不出来的消息记在空文字下。
    pub daily: BTreeMap<String, i64>,
    /// 每月（`YYYY-MM`）的消息数。
    pub monthly: BTreeMap<String, i64>,
    /// 每个有消息的会话，按请求的顺序。
    pub sessions: Vec<SessionStats>,
}

impl MessageStats {
    /// 账号所有者收到的消息数。
    pub fn received(&self) -> i64 {
        self.total - self.sent
    }
}

/// [`MessageStats`] 中的一个会话。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionStats {
    /// 会话的用户名。
    pub username: String,
    /// 消息数。
    pub count: SessionTotal,
    /// 一年中 1 到 12 月的消息数，范围内各年相加；只有 [`Account::annual_report_stats`] 给出。
    pub months: Option<[i64; 12]>,
}

/// 群的消息的统计，见 [`Account::group_stats`]。时间不是正数的消息都不算。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupStats {
    /// 每个发送者的消息数，以用户名为键；不含没有发送者的消息，以及发送者在 `Name2Id` 里查不到的消息。
    pub senders: BTreeMap<String, i64>,
    /// 各小时（0 到 23）的消息数，没有消息的小时不列。
    pub hourly: BTreeMap<i64, i64>,
    /// 各类型（`local_type`，没有和 0 的算 1）的消息数。
    pub types: BTreeMap<i64, i64>,
}

/// 整数列的一格；不是整数的都算 0。
fn sql_int(v: rusqlite::types::ValueRef<'_>) -> i64 {
    match v {
        rusqlite::types::ValueRef::Integer(i) => i,
        _ => 0,
    }
}

/// 用一次查询得出每一刻钟（`create_time / 900`）开始时刻的本地 `%H`、`%w` 和 `%Y-%m-%d`，
/// 与 SQLite 的 `localtime` 给出的一致。
fn local_quarters(
    conn: &rusqlite::Connection,
    quarters: &BTreeSet<i64>,
) -> Result<HashMap<i64, (i64, i64, String)>> {
    let list = serde_json::to_string(&quarters.iter().collect::<Vec<_>>())?;
    let local_q = |expr: &str| local(expr).replace("create_time", "value * 900");
    let sql = format!(
        "select value, {h}, {w}, {d} from json_each(?1)",
        h = local_q("%H"),
        w = local_q("%w"),
        d = local_q("%Y-%m-%d"),
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([list])?;
    let mut out = HashMap::with_capacity(quarters.len());
    while let Some(r) = rows.next()? {
        let text = |i: usize| -> Result<String> {
            Ok(r.get_ref(i)?.as_str_or_null()?.unwrap_or("").to_string())
        };
        out.insert(
            sql_int(r.get_ref(0)?),
            (
                text(1)?.parse().unwrap_or(0),
                text(2)?.parse().unwrap_or(0),
                text(3)?,
            ),
        );
    }
    Ok(out)
}

/// 一组消息的发送者名称、类型、本地小时和数量（见 [`Account::sender_groups`]）。
type SenderGroup = (Option<String>, i64, i64, i64);

/// 一条消息的类型、所在的一刻钟（`create_time / 900`）和是否由账号所有者发送。
type QuarterKey = (i64, i64, bool);

/// 统计要读的一条消息的单元格。
#[derive(Clone, Copy)]
struct Msg {
    /// 类型：`coalesce(nullif(local_type, 0), 1)`。
    kind: i64,
    time: i64,
    /// 发送者：`real_sender_id`。
    sender: Option<i64>,
}

// 表中每条消息一个，按值传给累加器：固定它的大小，只在有意时改变（#505）
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Msg>() == 32);

/// 一项统计同时读取的表的最大数目。
const TABLE_THREADS: usize = 8;

/// 在至多 [`TABLE_THREADS`] 个线程上对 `items` 的每一项运行 `f`（每张表的叶页扫描大部分时间花在 HMAC 上，
/// 而大多数会话太小，不值得再把一张表分给几个线程），结果按 `items` 的顺序排列；出错时返回按这个顺序的第一个错误。
pub(crate) fn each_table<I: Sync, T: Send>(
    items: &[I],
    f: impl Fn(&I) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let cpus = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = items.len().min(TABLE_THREADS).min(cpus);
    if threads <= 1 {
        return items.iter().map(&f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (f, next) = (&f, &next);
    let mut done: Vec<(usize, Result<T>)> = std::thread::scope(|s| {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(move || {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        out.push((i, f(item)));
                    }
                    out
                })
            })
            .collect();
        running
            .into_iter()
            .flat_map(|h| {
                h.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// 在 [`TypeCounts::kinds`] 中逐个计数的消息类型，按它在总数之后的顺序。
const COUNTED_KINDS: [i64; 7] = [VOICE, IMAGE, VIDEO, EMOJI, CALL, TRANSFER, RED_PACKET];

/// 一张表或一个会话的全部表中的消息，按导出窗口的统计方式计数。
#[derive(Default)]
struct TypeCounts {
    /// 先是总数，然后是 [`COUNTED_KINDS`] 中每种类型的数量。
    kinds: [i64; 8],
    /// 最早的 `create_time`（`0` 表示没有消息）。
    first: i64,
    last: i64,
    /// 账号所有者发送的消息数。
    mine: i64,
}

impl TypeCounts {
    fn add(&mut self, other: &Self) {
        for (slot, n) in self.kinds.iter_mut().zip(other.kinds) {
            *slot += n;
        }
        if other.first > 0 && (self.first == 0 || other.first < self.first) {
            self.first = other.first;
        }
        self.last = self.last.max(other.last);
        self.mine += other.mine;
    }
}

/// 把 `Name2Id` 读成发送者行号到名称的映射；`user_name` 是主键，所以一个行号只对应一个发送者。
fn sender_names(conn: &rusqlite::Connection) -> Result<HashMap<i64, String>> {
    let mut names = HashMap::new();
    let mut stmt = conn.prepare("select rowid, user_name from Name2Id")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let (rusqlite::types::ValueRef::Integer(id), Some(name)) =
            (r.get_ref(0)?, r.get_ref(1)?.as_str_or_null()?)
        {
            names.insert(id, name.to_string());
        }
    }
    Ok(names)
}

/// [`Account::my_ids`] 给出的列表中的发送者行号。
pub(crate) fn id_set(list: &str) -> HashSet<i64> {
    list.split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect()
}

/// 消息数，以及其中最早和最晚的 `create_time`。
struct Tally {
    count: i64,
    first: i64,
    last: i64,
}

/// 一张表中类型、本地小时、星期、日期都相同，发送方（是否由账号所有者发送）也相同的一组消息。
struct TimeGroup {
    kind: i64,
    /// 本地时间的 `%H`、`%w` 和 `%Y-%m-%d`。
    hour: i64,
    weekday: i64,
    day: String,
    /// 是否由账号所有者发送。
    mine: bool,
    count: i64,
    /// 最早和最晚的 `create_time`。
    first: i64,
    last: i64,
}

fn local(expr: &str) -> String {
    format!("strftime('{expr}', create_time, 'unixepoch', 'localtime')")
}

impl Account {
    /// 用叶页扫描读取 `t` 中时间为正、在 `begin..=end`（0 表示不限）之内的每条消息：
    /// 扫描的每个线程把消息计入自己的累加器（`start`、`each`），`finish` 拿到全部累加器和一个数据库连接。
    /// 扫描读不了这张表时为 `None`。
    fn scan_messages<A: Send, T>(
        &self,
        t: &MsgTable,
        (begin, end): (i64, i64),
        start: impl Fn() -> A + Sync,
        each: impl Fn(&mut A, Msg) + Sync,
        finish: impl Fn(&rusqlite::Connection, &[A]) -> Result<T>,
    ) -> Result<Option<T>> {
        let parts = self.read_db(
            &t.db,
            |conn| {
                crate::leaf_scan::target(
                    conn,
                    &t.table,
                    &["local_type", "create_time", "real_sender_id"],
                )
            },
            |file, target| {
                let Some((root, columns)) = target else {
                    return Ok(None);
                };
                crate::leaf_scan::int_columns(file, root, &columns, &start, |acc, cells| {
                    let Some(time) = cells[1] else { return };
                    if time <= 0 || (begin > 0 && time < begin) || (end > 0 && time > end) {
                        return;
                    }
                    let kind = match cells[0] {
                        None | Some(0) => 1,
                        Some(kind) => kind,
                    };
                    each(
                        acc,
                        Msg {
                            kind,
                            time,
                            sender: cells[2],
                        },
                    );
                })
            },
        )?;
        match parts {
            Some(parts) => self.with_db(&t.db, |conn| finish(conn, &parts)).map(Some),
            None => Ok(None),
        }
    }

    /// 账号所有者在一个分片的 `Name2Id` 中的行号，写成 SQL 列表字面量的内容（用逗号分隔）。
    pub(crate) fn my_ids(&self, db: &Path) -> Result<String> {
        let names = self.query_as(
            db,
            "select rowid as id, user_name from Name2Id",
            &[],
            |_| |row: &Row<'_>| Ok((sql_int(row.get_ref(0)?), text_of(row.get_ref(1)?))),
        )?;
        let ids: Vec<String> = names
            .iter()
            .filter(|(_, name)| self.is_me(name))
            .map(|(id, _)| id.to_string())
            .collect();
        Ok(ids.join(","))
    }

    /// `tables` 所在的每个数据库的 [`my_ids`](Self::my_ids)，每个数据库只读一次，而不是每张表读一次。
    pub(crate) fn my_ids_of<'t>(
        &self,
        tables: impl IntoIterator<Item = &'t MsgTable>,
    ) -> Result<HashMap<PathBuf, String>> {
        let mine = self.my_ids_in(tables, Gaps::Fail)?;
        Ok(mine
            .into_iter()
            .filter_map(|(db, ids)| Some((db, ids?)))
            .collect())
    }

    /// 同 [`my_ids_of`](Self::my_ids_of)，由 `gaps` 决定没有可用的 `Name2Id` 的数据库怎么办；跳过的为 `None`。
    fn my_ids_in<'t>(
        &self,
        tables: impl IntoIterator<Item = &'t MsgTable>,
        gaps: Gaps,
    ) -> Result<HashMap<PathBuf, Option<String>>> {
        let mut mine = HashMap::new();
        for t in tables {
            if !mine.contains_key(&t.db) {
                mine.insert(t.db.clone(), gaps.admit(self.my_ids(&t.db))?);
            }
        }
        Ok(mine)
    }

    /// `session_ids` 这些会话的消息的统计。`begin`、`end` 为秒，0 表示不限。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn aggregate_stats(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
    ) -> Result<MessageStats> {
        self.aggregate_inner(session_ids, begin, end, false)
    }

    /// 只取 [`aggregate_stats`](Self::aggregate_stats) 的 `sessions`，数字相同：每张表计一次数，
    /// 不做其余各项需要的按类型和时间分组。以会话的用户名为键，没有消息的会话不列出。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn session_totals(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
    ) -> Result<HashMap<String, SessionTotal>> {
        let range = range_sql("create_time", begin, end);
        let mut sessions = HashMap::new();
        let tables = self.message_tables_of(session_ids)?;
        let mine = self.my_ids_of(tables.iter().flatten())?;
        let every: Vec<&MsgTable> = tables.iter().flatten().collect();
        let counted = each_table(&every, |t| -> Result<(i64, i64, i64)> {
            let t = *t;
            let ids = id_set(&mine[&t.db]);
            let scanned = self.scan_messages(
                t,
                (begin, end),
                || (0i64, 0i64, 0i64),
                |(n, s, mx), m| {
                    *n += 1;
                    *s += i64::from(m.sender.is_some_and(|id| ids.contains(&id)));
                    *mx = (*mx).max(m.time);
                },
                |_, parts| {
                    Ok(parts
                        .iter()
                        .fold((0, 0, 0), |(n, s, mx), p| (n + p.0, s + p.1, mx.max(p.2))))
                },
            )?;
            let (n, s, mx) = match scanned {
                Some(counts) => counts,
                None => {
                    let sql = format!(
                        "select count(*) as n, sum(real_sender_id in ({mine})) as s, max(create_time) as mx \
                             from \"{table}\" where {timed}{range}",
                        mine = mine[&t.db],
                        table = t.table,
                        timed = sent_sql("create_time"),
                    );
                    let counts = self.query_as(&t.db, &sql, &[], |_| {
                        |row: &Row<'_>| {
                            Ok((
                                sql_int(row.get_ref(0)?),
                                sql_int(row.get_ref(1)?),
                                sql_int(row.get_ref(2)?),
                            ))
                        }
                    })?;
                    counts.into_iter().next().unwrap_or_default()
                }
            };
            Ok((n, s, mx))
        })?;
        let mut counted = counted.into_iter();
        for (sid, ts) in session_ids.iter().zip(&tables) {
            let (mut total, mut sent, mut last) = (0i64, 0i64, 0i64);
            for (n, s, mx) in counted.by_ref().take(ts.len()) {
                total += n;
                sent += s;
                last = last.max(mx);
            }
            if total > 0 {
                let last_time = (last > 0).then_some(last);
                let counts = SessionTotal {
                    total,
                    sent,
                    last_time,
                };
                sessions.insert(sid.clone(), counts);
            }
        }
        Ok(sessions)
    }

    /// [`aggregate_stats`](Self::aggregate_stats) 再给每个会话加上一年中每个月的消息数
    /// （[`months`](SessionStats::months)），年度报告按它给好友排名。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn annual_report_stats(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
    ) -> Result<MessageStats> {
        self.aggregate_inner(session_ids, begin, end, true)
    }

    fn aggregate_inner(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
        per_session_months: bool,
    ) -> Result<MessageStats> {
        let mut stats = MessageStats::default();
        let (mut first, mut last) = (0i64, 0i64);
        let tables = self.message_tables_of(session_ids)?;
        let mine_of = self.my_ids_of(tables.iter().flatten())?;
        let every: Vec<&MsgTable> = tables.iter().flatten().collect();
        let grouped = each_table(&every, |t| {
            self.time_groups(t, &mine_of[&t.db], (begin, end))
        })?;
        let mut grouped = grouped.into_iter();
        for (sid, ts) in session_ids.iter().zip(&tables) {
            let (mut s_total, mut s_sent, mut s_last) = (0i64, 0i64, 0i64);
            let mut months = [0i64; 12];
            for g in grouped.by_ref().take(ts.len()).flatten() {
                let n = g.count;
                s_total += n;
                if g.mine {
                    s_sent += n;
                }
                if first == 0 || g.first < first {
                    first = g.first;
                }
                last = last.max(g.last);
                s_last = s_last.max(g.last);
                *stats.types.entry(g.kind).or_default() += n;
                *stats.hourly.entry(g.hour).or_default() += n;
                *stats.weekday.entry(g.weekday).or_default() += n;
                if g.day.len() >= 7 {
                    *stats.monthly.entry(g.day[..7].to_string()).or_default() += n;
                    let month = g.day[5..7].parse::<usize>().ok();
                    if let Some(slot) = month.and_then(|m| months.get_mut(m.checked_sub(1)?)) {
                        *slot += n;
                    }
                }
                *stats.daily.entry(g.day).or_default() += n;
            }
            if s_total > 0 {
                stats.total += s_total;
                stats.sent += s_sent;
                stats.sessions.push(SessionStats {
                    username: sid.clone(),
                    count: SessionTotal {
                        total: s_total,
                        sent: s_sent,
                        last_time: (s_last > 0).then_some(s_last),
                    },
                    months: per_session_months.then_some(months),
                });
            }
        }
        stats.times = TimeRange::new(first, last);
        Ok(stats)
    }

    /// 一张表的消息按类型、本地小时、星期、日期以及是否由账号所有者发送分组。
    ///
    /// 消息经叶页扫描读出，在这里按类型、一刻钟（`create_time / 900`）和发送方分组。每一刻钟的本地小时、
    /// 星期和日期再用一次查询由 SQLite 的 `localtime` 给出，所以与逐条消息用 `strftime` 得到的相同：
    /// 现在使用的每个 UTC 偏移都是整数个一刻钟，切换也在一刻钟的整点，所以同一刻钟内的本地小时、星期和日期都相同。
    /// 扫描读不了的表用 SQL 分组。
    fn time_groups(&self, t: &MsgTable, mine: &str, range: (i64, i64)) -> Result<Vec<TimeGroup>> {
        let ids = id_set(mine);
        let scanned = self.scan_messages(
            t,
            range,
            HashMap::<QuarterKey, Tally>::new,
            |groups, m| {
                let side = m.sender.is_some_and(|id| ids.contains(&id));
                let g = groups.entry((m.kind, m.time / 900, side)).or_insert(Tally {
                    count: 0,
                    first: m.time,
                    last: m.time,
                });
                g.count += 1;
                g.first = g.first.min(m.time);
                g.last = g.last.max(m.time);
            },
            |conn, parts| {
                let mut groups: HashMap<QuarterKey, Tally> = HashMap::new();
                for (&key, tally) in parts.iter().flatten() {
                    let g = groups.entry(key).or_insert(Tally {
                        count: 0,
                        first: tally.first,
                        last: tally.last,
                    });
                    g.count += tally.count;
                    g.first = g.first.min(tally.first);
                    g.last = g.last.max(tally.last);
                }
                let quarters: BTreeSet<i64> = groups.keys().map(|k| k.1).collect();
                let local = local_quarters(conn, &quarters)?;
                Ok(groups
                    .into_iter()
                    .map(|((kind, q, mine), Tally { count, first, last })| {
                        let (hour, weekday, day) = local.get(&q).cloned().unwrap_or_default();
                        TimeGroup {
                            kind,
                            hour,
                            weekday,
                            day,
                            mine,
                            count,
                            first,
                            last,
                        }
                    })
                    .collect())
            },
        )?;
        match scanned {
            Some(groups) => Ok(groups),
            None => {
                let range = range_sql("create_time", range.0, range.1);
                self.time_groups_by_sql(t, mine, &range)
            }
        }
    }

    /// 叶页扫描读不了的表的 [`time_groups`](Self::time_groups)：
    /// 用 SQL 分组，单元格按 SQLite 自己的比较和运算规则处理。
    fn time_groups_by_sql(&self, t: &MsgTable, mine: &str, range: &str) -> Result<Vec<TimeGroup>> {
        let local_q = |expr: &str| local(expr).replace("create_time", "q");
        let sql = format!(
            "select t, {h} as h, {w} as w, {d} as d, s, n, mn, mx from ( \
             select coalesce(nullif(local_type, 0), 1) as t, create_time / 900 * 900 as q, \
             (real_sender_id in ({mine})) as s, count(*) as n, min(create_time) as mn, max(create_time) as mx \
             from \"{table}\" where {timed}{range} group by t, create_time / 900, s)",
            h = local_q("%H"),
            w = local_q("%w"),
            d = local_q("%Y-%m-%d"),
            table = t.table,
            timed = sent_sql("create_time"),
        );
        self.with_db(&t.db, |conn| {
            let mut stmt = conn
                .prepare(&sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let mut rows = stmt.query([])?;
            let mut groups: Vec<TimeGroup> = Vec::new();
            while let Some(r) = rows.next()? {
                let text = |i: usize| -> Result<String> {
                    Ok(r.get_ref(i)?.as_str_or_null()?.unwrap_or("").to_string())
                };
                groups.push(TimeGroup {
                    kind: sql_int(r.get_ref(0)?),
                    hour: text(1)?.parse().unwrap_or(0),
                    weekday: text(2)?.parse().unwrap_or(0),
                    day: text(3)?,
                    mine: sql_int(r.get_ref(4)?) == 1,
                    count: sql_int(r.get_ref(5)?),
                    first: sql_int(r.get_ref(6)?),
                    last: sql_int(r.get_ref(7)?),
                });
            }
            Ok(groups)
        })
    }

    /// 会话在每个分片中的表各一项：路径、表名、行数，以及最早和最晚的消息时间；
    /// 没有时间的列的表不列出（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn message_table_stats(&self, session_id: &str) -> Result<Vec<TableStats>> {
        let tables = self.tables_of_session(session_id, &mut Shards::new(Gaps::Skip))?;
        self.tables_stats(&tables)
    }

    /// `session_ids` 中每个会话的 [`message_table_stats`](Self::message_table_stats)，顺序与 `session_ids` 相同。
    /// 各会话的表在一次列出的全部分片的表中查找（`message_tables_of`），而不是为每个会话查一遍每个分片的表结构；
    /// 每个会话的各项合起来是一个结果，所以一个会话的表读不了时，其他会话的结果不受影响。
    ///
    /// # Errors
    ///
    /// 某个分片的表列不出来时整个调用失败。
    pub fn message_table_stats_of(
        &self,
        session_ids: &[String],
    ) -> Result<Vec<Result<Vec<TableStats>>>> {
        Ok(self
            .tables_of_sessions(session_ids, Gaps::Skip)?
            .iter()
            .map(|tables| self.tables_stats(tables))
            .collect())
    }

    /// `tables` 的 [`message_table_stats`](Self::message_table_stats)。
    fn tables_stats(&self, tables: &[MsgTable]) -> Result<Vec<TableStats>> {
        Shards::new(Gaps::Skip).read_each(tables, |t| {
            let (count, times) = self.table_extent(&t.db, &t.table)?;
            Ok(TableStats {
                db: t.db.clone(),
                table: t.table.clone(),
                count,
                times,
            })
        })
    }

    /// 数据库 `db` 中消息表 `table` 的消息数，以及最早和最晚的时间；不是整数的时间是缺失的。
    fn table_extent(&self, db: &Path, table: &str) -> Result<(i64, TimeRange)> {
        // 每一行都判断类型会慢不少，而时间一般全是整数：最早或最晚的不是整数时，再只从整数中取
        if let Some(extent) = self.extent_by(db, table, "create_time")? {
            return Ok(extent);
        }
        let time = format!("iif({}, create_time, null)", int_sql("create_time"));
        Ok(self.extent_by(db, table, &time)?.unwrap_or_default())
    }

    /// 时间取自 SQL 表达式 `time` 的 [`table_extent`](Self::table_extent)；最早或最晚的时间不是整数时为 `None`。
    fn extent_by(&self, db: &Path, table: &str, time: &str) -> Result<Option<(i64, TimeRange)>> {
        use rusqlite::types::ValueRef;
        let sql = format!(
            "select count(*) as n, min(nullif({time}, 0)) as mn, max({time}) as mx from \"{table}\""
        );
        let rows = self.query_as(db, &sql, &[], |_| {
            |row: &Row<'_>| {
                let (first, last) = (row.get_ref(1)?, row.get_ref(2)?);
                let integer = |v| matches!(v, ValueRef::Integer(_) | ValueRef::Null);
                if !integer(first) || !integer(last) {
                    return Ok(None);
                }
                let times = TimeRange::new(sql_int(first), sql_int(last));
                Ok(Some((sql_int(row.get_ref(0)?), times)))
            }
        })?;
        Ok(rows.into_iter().next().unwrap_or_default())
    }

    /// 一张消息表最早和最晚的消息时间；时间为 0 的消息不算最早。
    ///
    /// # Errors
    ///
    /// `db` 不在账号的 `db_storage` 之内（为空时取第一个消息库，没有消息库也会失败），
    /// `table` 含有字母、数字和下划线以外的字符，或者读取失败（打开、解密或查询失败）。
    pub fn message_table_time_range(&self, db: &str, table: &str) -> Result<TimeRange> {
        let path = self.resolve_db_path("message", Some(db))?;
        check_ident(table)?;
        Ok(self.table_extent(&path, table)?.1)
    }

    /// 这些会话中任一会话有消息的年份（本地时间，降序）；没有时间的列的表跳过（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn available_years(&self, session_ids: &[String]) -> Result<Vec<i64>> {
        let tables = self.tables_of_sessions(session_ids, Gaps::Skip)?;
        let every: Vec<&MsgTable> = tables.iter().flatten().collect();
        let found = each_table(&every, |t| Gaps::Skip.admit(self.years_of(t)))?;
        let years: BTreeSet<i64> = found.into_iter().flatten().flatten().collect();
        Ok(years.into_iter().rev().collect())
    }

    /// 一张表有消息的年份，可能重复，顺序不定。
    fn years_of(&self, t: &MsgTable) -> Result<Vec<i64>> {
        // 有消息的每一刻钟的本地年份（见 `time_groups`）
        let scanned = self.scan_messages(
            t,
            (0, 0),
            BTreeSet::<i64>::new,
            |quarters, m| {
                quarters.insert(m.time / 900);
            },
            |conn, parts| {
                let quarters: BTreeSet<i64> = parts.iter().flatten().copied().collect();
                Ok(local_quarters(conn, &quarters)?
                    .into_values()
                    .filter_map(|(_, _, day)| day.get(..4)?.parse::<i64>().ok())
                    .collect::<Vec<_>>())
            },
        )?;
        match scanned {
            Some(found) => Ok(found),
            None => {
                let sql = format!(
                    "select distinct cast({} as integer) as y from \"{}\" where {}",
                    local("%Y"),
                    t.table,
                    sent_sql("create_time")
                );
                self.query_as(&t.db, &sql, &[], |_| {
                    |row: &Row<'_>| Ok(sql_int(row.get_ref(0)?))
                })
            }
        }
    }

    /// 每个会话按类型的消息数，以及最早和最晚的时间，以会话的用户名为键；群聊另有自己的消息数和发言的人数。
    /// `begin`、`end` 为秒，0 表示不限。缺少要用的表或列的消息库跳过（[`Gaps::Skip`]）。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn session_message_type_stats_batch(
        &self,
        session_ids: &[String],
        begin: i64,
        end: i64,
    ) -> Result<HashMap<String, SessionTypeStats>> {
        let mut out = HashMap::new();
        let mut shards = Shards::new(Gaps::Skip);
        let tables = self.tables_of_sessions(session_ids, Gaps::Skip)?;
        let mine = self.my_ids_in(tables.iter().flatten(), Gaps::Skip)?;
        for (sid, tables) in session_ids.iter().zip(&tables) {
            let is_group = sid.ends_with("@chatroom");
            let mut all = TypeCounts::default();
            let mut senders: BTreeSet<String> = BTreeSet::new();
            let each = shards.read_each(tables, |t| {
                // 不知道哪些是账号所有者发的库整个跳过
                let Some(mine) = &mine[&t.db] else {
                    return Ok(None);
                };
                let counted = self.type_counts(t, mine, (begin, end), is_group)?;
                Ok(Some(counted))
            })?;
            for (counts, names) in each.into_iter().flatten() {
                all.add(&counts);
                senders.extend(names);
            }
            let [total, voice, image, video, emoji, call, transfer, red_packet] = all.kinds;
            let stats = SessionTypeStats {
                total,
                voice,
                image,
                video,
                emoji,
                call,
                transfer,
                red_packet,
                times: TimeRange::new(all.first, all.last),
                group: is_group.then_some(GroupTypeStats {
                    my_messages: all.mine,
                    senders: senders.len(),
                }),
            };
            out.insert(sid.clone(), stats);
        }
        Ok(out)
    }

    /// 一张表的 [`TypeCounts`]，`named` 为真时还有它的发送者的名称（来自 `Name2Id`），叶页扫描只读一遍表。
    /// 扫描读不了的表用 SQL 统计。
    fn type_counts(
        &self,
        t: &MsgTable,
        mine: &str,
        range: (i64, i64),
        named: bool,
    ) -> Result<(TypeCounts, Vec<String>)> {
        let ids = id_set(mine);
        let scanned = self.scan_messages(
            t,
            range,
            || (TypeCounts::default(), HashSet::<i64>::new()),
            |(counts, senders), m| {
                counts.kinds[0] += 1;
                if let Some(slot) = COUNTED_KINDS.iter().position(|&kind| kind == m.kind) {
                    counts.kinds[slot + 1] += 1;
                }
                counts.first = if counts.first == 0 {
                    m.time
                } else {
                    counts.first.min(m.time)
                };
                counts.last = counts.last.max(m.time);
                if let Some(id) = m.sender {
                    counts.mine += i64::from(ids.contains(&id));
                    senders.insert(id);
                }
            },
            |conn, parts| {
                let mut all = TypeCounts::default();
                for (counts, _) in parts {
                    all.add(counts);
                }
                let names = if named {
                    let known = sender_names(conn)?;
                    let senders: HashSet<i64> =
                        parts.iter().flat_map(|(_, s)| s.iter().copied()).collect();
                    senders
                        .iter()
                        .filter_map(|id| known.get(id).cloned())
                        .collect()
                } else {
                    Vec::new()
                };
                Ok((all, names))
            },
        )?;
        if let Some(counted) = scanned {
            return Ok(counted);
        }
        let sent = range_sql("create_time", range.0, range.1);
        let sql = format!(
            "select count(*) as total, coalesce(sum(local_type = {VOICE}), 0) as voice, coalesce(sum(local_type = {IMAGE}), 0) as image, \
             coalesce(sum(local_type = {VIDEO}), 0) as video, coalesce(sum(local_type = {EMOJI}), 0) as emoji, \
             coalesce(sum(local_type = {CALL}), 0) as call, coalesce(sum(local_type = {TRANSFER}), 0) as transfer, \
             coalesce(sum(local_type = {RED_PACKET}), 0) as red, min(create_time) as mn, max(create_time) as mx, \
             coalesce(sum(real_sender_id in ({mine})), 0) as mine from \"{table}\" where {timed}{sent}",
            table = t.table,
            timed = sent_sql("create_time")
        );
        let rows = self.query_as(&t.db, &sql, &[], |_| {
            |row: &Row<'_>| {
                let int = |column: usize| row.get_ref(column).map(sql_int);
                let mut counts = TypeCounts {
                    first: int(8)?,
                    last: int(9)?,
                    mine: int(10)?,
                    ..TypeCounts::default()
                };
                for (column, slot) in counts.kinds.iter_mut().enumerate() {
                    *slot = int(column)?;
                }
                Ok(counts)
            }
        })?;
        let counts = rows.into_iter().next().unwrap_or_default();
        let names = if named {
            self.named_senders(t, range)?
        } else {
            Vec::new()
        };
        Ok((counts, names))
    }

    /// 一张表中每个发送者的用户名；略过 `Name2Id` 里没有的发送者。
    fn named_senders(&self, t: &MsgTable, range: (i64, i64)) -> Result<Vec<String>> {
        let sql = format!(
            "select n.user_name from \"{}\" m join Name2Id n on n.rowid = m.real_sender_id \
             where {}{} group by n.user_name",
            t.table,
            sent_sql("m.create_time"),
            range_sql("m.create_time", range.0, range.1)
        );
        let names = self.query_as(&t.db, &sql, &[], |_| {
            |row: &Row<'_>| Ok(opt_text_of(row.get_ref(0)?))
        })?;
        Ok(names.into_iter().flatten().collect())
    }

    /// 一遍读完一张表，按发送者名称（`Name2Id` 里没有的发送者为 `None`）、类型和本地小时统计消息：
    /// 经叶页扫描读取、在这里分组，每一刻钟只换算一次小时（见 [`time_groups`](Self::time_groups)）。
    /// 扫描读不了的表用 SQL 分组。
    fn sender_groups(&self, t: &MsgTable, range: (i64, i64)) -> Result<Vec<SenderGroup>> {
        let scanned = self.scan_messages(
            t,
            range,
            HashMap::<(Option<i64>, i64, i64), i64>::new,
            |counts, m| {
                *counts.entry((m.sender, m.kind, m.time / 900)).or_default() += 1;
            },
            |conn, parts| {
                let mut counts: HashMap<(Option<i64>, i64, i64), i64> = HashMap::new();
                for (&key, &n) in parts.iter().flatten() {
                    *counts.entry(key).or_default() += n;
                }
                let names = sender_names(conn)?;
                let quarters: BTreeSet<i64> = counts.keys().map(|k| k.2).collect();
                let local = local_quarters(conn, &quarters)?;
                Ok(counts
                    .into_iter()
                    .map(|((sender, kind, q), n)| {
                        let name = sender.and_then(|id| names.get(&id).cloned());
                        (name, kind, local.get(&q).map_or(0, |l| l.0), n)
                    })
                    .collect())
            },
        )?;
        if let Some(groups) = scanned {
            return Ok(groups);
        }
        let range = range_sql("m.create_time", range.0, range.1);
        let sql = format!(
            "select n.user_name as u, coalesce(nullif(m.local_type, 0), 1) as t, {h} as h, count(*) as n \
             from \"{table}\" m left join Name2Id n on n.rowid = m.real_sender_id \
             where {timed}{range} group by m.real_sender_id, t, h",
            h = local("%H").replace("create_time", "m.create_time"),
            table = t.table,
            timed = sent_sql("m.create_time"),
        );
        self.query_as(&t.db, &sql, &[], |_| {
            |row: &Row<'_>| {
                let hour = opt_text_of(row.get_ref(2)?);
                Ok((
                    opt_text_of(row.get_ref(0)?),
                    sql_int(row.get_ref(1)?),
                    hour.and_then(|h| h.parse().ok()).unwrap_or(0),
                    sql_int(row.get_ref(3)?),
                ))
            }
        })
    }

    /// 群的统计：每个发送者的消息数（按用户名合并，同一发送者在不同分片中的行号不同）、按小时的分布和按类型的数量。
    /// 由 `gaps` 决定缺少要用的表或列的消息库怎么办。
    ///
    /// # Errors
    ///
    /// 某个消息库无法读取（打开、解密或查询失败）。
    pub fn group_stats(
        &self,
        chatroom_id: &str,
        begin: i64,
        end: i64,
        gaps: Gaps,
    ) -> Result<GroupStats> {
        let mut shards = Shards::new(gaps);
        let tables = self.tables_of_session(chatroom_id, &mut shards)?;
        let each = shards.read_each(&tables, |t| self.sender_groups(t, (begin, end)))?;
        let mut stats = GroupStats::default();
        for (name, kind, hour, n) in each.into_iter().flatten() {
            if let Some(name) = name {
                *stats.senders.entry(name).or_default() += n;
            }
            *stats.types.entry(kind).or_default() += n;
            *stats.hourly.entry(hour).or_default() += n;
        }
        Ok(stats)
    }

    // ── 只读的原始查询 ──

    /// `kind` 的默认数据库；给出 `path`（绝对路径或相对于 `db_storage` 的路径）时取它，它必须在 `db_storage` 之内。
    fn resolve_db_path(&self, kind: &str, path: Option<&str>) -> Result<PathBuf> {
        let root = self.db_storage().to_path_buf();
        match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => {
                let candidate = if Path::new(p).is_absolute() {
                    PathBuf::from(p)
                } else {
                    root.join(p)
                };
                let inside = candidate.starts_with(&root)
                    && !candidate
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir));
                if !inside {
                    bail!("database path is outside the account's db_storage: {p}");
                }
                Ok(candidate)
            }
            None => match kind {
                "session" => Ok(root.join("session/session.db")),
                "contact" => Ok(root.join("contact/contact.db")),
                "sns" => Ok(root.join("sns/sns.db")),
                "emoticon" => Ok(root.join("emoticon/emoticon.db")),
                "hardlink" => Ok(root.join("hardlink/hardlink.db")),
                "head_image" => Ok(root.join("head_image/head_image.db")),
                "message" => self
                    .message_dbs()?
                    .into_iter()
                    .next()
                    .ok_or_else(|| anyhow!("no message database found")),
                other => bail!("unknown database kind: {other}"),
            },
        }
    }

    /// 运行一条只读语句，把读出的行作为 JSON 对象返回。
    ///
    /// # Errors
    ///
    /// `path` 不在 `db_storage` 之内，没给 `path` 时 `kind` 未知或者没有消息库，或者读取失败（打开、解密、
    /// 语句出错，包括写数据库的语句）。
    pub fn exec_query(&self, kind: &str, path: Option<&str>, sql: &str) -> Result<Value> {
        let db = self.resolve_db_path(kind, path)?;
        Ok(Value::Array(self.query(&db, sql, &[])?))
    }
}

/// 表名来自本程序自己列出的结果，但会拼进 SQL，所以仍然检查一遍。
fn check_ident(name: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("invalid table name: {name}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, TestDir, DAY, T0};

    fn account(tag: &str) -> (TestDir, Account) {
        let root = TestDir::new(&format!("weflow-stats-{tag}"));
        let f = Fixture::standard(&root);
        let acct = Account::new(f.db_storage(), &f.key_hex())
            .unwrap()
            .with_my_wxid(Some("wxid_me_ab12".into()));
        (root, acct)
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn sum<K>(counts: &BTreeMap<K, i64>) -> i64 {
        counts.values().sum()
    }

    #[test]
    fn aggregate_counts_split_by_direction_type_and_time() {
        let (_dir, a) = account("agg");
        let v = a
            .aggregate_stats(&ids(&["wxid_bob", "room1@chatroom"]), 0, 0)
            .unwrap();
        assert_eq!((v.total, v.sent, v.received()), (8, 3, 5));
        assert_eq!(
            (v.times.first, v.times.last),
            (Some(T0), Some(T0 + 4 * DAY))
        );
        assert_eq!(v.types, BTreeMap::from([(1, 7), (3, 1)]));
        for (key, counts) in [("hourly", sum(&v.hourly)), ("weekday", sum(&v.weekday))] {
            assert_eq!(counts, 8, "{key}");
        }
        for (key, counts) in [("daily", sum(&v.daily)), ("monthly", sum(&v.monthly))] {
            assert_eq!(counts, 8, "{key}");
        }
        assert!(
            v.monthly.keys().all(|k| k.len() == 7 && &k[4..5] == "-"),
            "{:?}",
            v.monthly
        );
        let session = |username: &str| v.sessions.iter().find(|s| s.username == username);
        assert_eq!(
            session("wxid_bob").unwrap().count,
            SessionTotal {
                total: 5,
                sent: 2,
                last_time: Some(T0 + 4 * DAY)
            }
        );
        assert_eq!(session("room1@chatroom").unwrap().count.total, 3);
    }

    #[test]
    fn aggregate_honours_the_time_range_and_unknown_sessions() {
        let (_dir, a) = account("range");
        let v = a
            .aggregate_stats(
                &ids(&["wxid_bob", "room1@chatroom", "nobody"]),
                T0 + DAY,
                T0 + 3 * DAY,
            )
            .unwrap();
        assert_eq!((v.total, v.sent), (3, 1));
        assert!(v.sessions.iter().all(|s| s.username != "nobody"));
        let empty = a.aggregate_stats(&[], 0, 0).unwrap();
        assert_eq!((empty.total, empty.times.first), (0, None));
    }

    #[test]
    fn table_stats_and_time_range_per_shard() {
        let (_dir, a) = account("tables");
        let rows = a.message_table_stats("wxid_bob").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].count, rows[1].count), (3, 2));
        assert_eq!(
            (rows[0].times.first, rows[0].times.last),
            (Some(T0), Some(T0 + DAY))
        );
        assert_eq!(rows[1].times.last, Some(T0 + 4 * DAY));
        let db = rows[1].db.to_str().unwrap();
        let range = a.message_table_time_range(db, &rows[1].table).unwrap();
        assert_eq!(
            range,
            TimeRange {
                first: Some(T0 + 3 * DAY),
                last: Some(T0 + 4 * DAY)
            }
        );
        assert!(a
            .message_table_time_range(db, "x\"; drop table y; --")
            .is_err());
        assert!(a.message_table_stats("nobody").unwrap().is_empty());
    }

    /// 一起查找的多个会话的表，与逐个会话查找的结果相同，按请求的顺序，包括没有消息的会话。
    #[test]
    fn table_stats_of_several_conversations_are_each_ones() {
        let (_dir, a) = account("tables-of");
        let ids = ["wxid_bob", "nobody", "room1@chatroom", "wxid_bob"].map(String::from);
        let together = a.message_table_stats_of(&ids).unwrap();
        assert_eq!(together.len(), ids.len());
        for (id, stats) in ids.iter().zip(together) {
            assert_eq!(stats.unwrap(), a.message_table_stats(id).unwrap(), "{id}");
        }
        assert!(a.message_table_stats_of(&[]).unwrap().is_empty());
    }

    #[test]
    fn years_and_date_count_batches() {
        let (_dir, a) = account("years");
        assert_eq!(
            a.available_years(&ids(&["wxid_bob", "room1@chatroom"]))
                .unwrap(),
            [2023]
        );
        let counts = a.session_message_date_counts("wxid_bob").unwrap();
        assert_eq!(counts.values().sum::<i64>(), 5);
        assert!(a.session_message_date_counts("nobody").unwrap().is_empty());
    }

    #[test]
    fn type_stats_batch_for_private_and_group_sessions() {
        let (_dir, a) = account("types");
        let v = a
            .session_message_type_stats_batch(&ids(&["wxid_bob", "room1@chatroom"]), 0, 0)
            .unwrap();
        let bob = &v["wxid_bob"];
        assert_eq!((bob.total, bob.image, bob.voice), (5, 1, 0));
        assert_eq!(
            (bob.times.first, bob.times.last),
            (Some(T0), Some(T0 + 4 * DAY))
        );
        assert!(bob.group.is_none());
        let group = v["room1@chatroom"].group.unwrap();
        assert_eq!((group.my_messages, group.senders), (1, 3));
        // 时间范围：只取 bob 第 1 到第 3 个 `DAY` 的那一段
        let ranged = a
            .session_message_type_stats_batch(&ids(&["wxid_bob"]), T0 + DAY, T0 + 3 * DAY)
            .unwrap();
        assert_eq!(ranged["wxid_bob"].total, 2);
    }

    /// 转账和红包按 `local_type` 计数，即微信 4 保存的 `(<type> << 32) | 49`；
    /// 保存成 49、`<type>` 只在 XML 里的消息计入消息总数，不算转账或红包（#1263）。
    #[test]
    fn transfers_and_red_packets_are_counted_by_their_local_type() {
        use crate::fixture::{MsgSpec, SessionSpec};
        let root = TestDir::new("weflow-stats-app-kinds");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_pal",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        let app = |id, ty: i64| {
            let xml = format!("<msg><appmsg><title>t</title><type>{ty}</type></appmsg></msg>");
            MsgSpec::text(id, "wxid_pal", T0 + id, &xml)
        };
        f.message_shard(
            0,
            &[(
                "wxid_pal",
                vec![
                    app(1, 2000).of_type(TRANSFER),
                    app(2, 2001).of_type(RED_PACKET),
                    app(3, 2000).of_type(49),
                    app(4, 2001).of_type(49),
                ],
            )],
        );
        let a = Account::new(f.db_storage(), &f.key_hex())
            .unwrap()
            .with_my_wxid(Some("wxid_me_ab12".into()));
        let v = a
            .session_message_type_stats_batch(&ids(&["wxid_pal"]), 0, 0)
            .unwrap();
        let pal = &v["wxid_pal"];
        assert_eq!((pal.total, pal.transfer, pal.red_packet), (4, 1, 1));
    }

    #[test]
    fn group_stats_merge_senders_across_shards_by_username() {
        let (_dir, a) = account("group");
        let v = a.group_stats("room1@chatroom", 0, 0, Gaps::Fail).unwrap();
        let names: Vec<&str> = v.senders.keys().map(String::as_str).collect();
        assert_eq!(names, ["wxid_bob", "wxid_me", "wxid_quiet"]);
        assert_eq!(sum(&v.types), 3);
        assert_eq!(sum(&v.hourly), 3);
        // bob 的私聊在两个分片里都有，但这个群只在分片 0 里
        assert_eq!(
            a.group_stats("room1@chatroom", T0 + DAY, 0, Gaps::Fail)
                .unwrap()
                .senders
                .len(),
            1
        );
    }

    #[test]
    fn exec_query_is_read_only_and_stays_inside_db_storage() {
        let (_dir, a) = account("exec");
        let rows = a
            .exec_query("session", None, "select count(*) as n from SessionTable")
            .unwrap();
        assert_eq!(rows[0]["n"], 3);
        let shard = a.message_dbs().unwrap()[0].to_string_lossy().to_string();
        assert!(
            a.exec_query("message", Some(&shard), "select count(*) as n from Name2Id")
                .unwrap()[0]["n"]
                .as_i64()
                .unwrap()
                > 0
        );
        assert!(
            a.exec_query("message", None, "select 1 as x").is_ok(),
            "default message db is the first shard"
        );
        assert!(a
            .exec_query("session", Some("../../elsewhere.db"), "select 1")
            .is_err());
        assert!(a
            .exec_query("session", Some("/etc/passwd"), "select 1")
            .is_err());
        assert!(a.exec_query("nope", None, "select 1").is_err());
        assert!(
            a.exec_query("session", None, "delete from SessionTable")
                .is_err(),
            "snapshots are read-only"
        );
    }
}
