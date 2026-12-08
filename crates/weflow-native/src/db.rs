//! 一个账号的数据库句柄（[`Account`]）：只读打开微信 4.x 的数据库，用纯 Rust 按页解密，用内置的 SQLite 查询。
//!
//! 一个账号是一个 `db_storage` 目录加上原始的数据库密钥。每个数据库文件作为按需解密页的只读 SQLite 快照打开（见
//! [`crate::cipher_vfs`]），文件或它的 `-wal` 在磁盘上变化时重新打开，所以长时间运行的命令（`serve`、消息推送）
//! 能持续看到新消息。明文不写入磁盘。

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use crate::cipher_vfs::{self, CipherFile, Failing};
use crate::sqlcipher;
use crate::zstd_frame::{inflate, ZSTD_MAGIC};

/// 每个连接的 SQLite 页缓存（KiB）：保留查询运行期间会再次读取的页，如 B 树的内部页。无论缓存多大，
/// 遍历整张表的读取每页都只解密一次。
const PAGE_CACHE_KIB: i64 = 16 * 1024;
/// 所有快照共用的 SQLite 堆软上限：超过后页缓存回收最旧的页。
const HEAP_SOFT_LIMIT: i64 = 1024 * 1024 * 1024;
/// 同时保持打开的快照数（最近最少使用的先关闭）。
const MAX_SNAPSHOTS: usize = 32;
/// 读取失败（微信在查询期间改动了文件，或者文件坏了）时，一次查询最多运行的次数，含第一次。
const STALE_RETRIES: usize = 4;

/// 快照的一个连接，以及它的页缓存大小是否已经设置。
struct Conn {
    conn: Connection,
    sized: bool,
}

struct Snapshot {
    /// `file` 上的连接；只有一个，除非账号句柄要求更多（见 [`Account::set_read_connections`]）。
    conns: Vec<Arc<Mutex<Conn>>>,
    file: Arc<CipherFile>,
    key: [u8; 32],
    last_used: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<PathBuf, Snapshot>,
    tick: u64,
}

/// 名称为 `name` 的账号的 id 是不是 `id`（忽略首尾空白和大小写）：名称就是 id，
/// 或者是 id 加上 `_` 和 4 个字符的目录后缀。`name` 是账号目录名，不知道时为配置的 wxid；`id` 为空时不是。
///
/// 只按这一个方向判断：`lily_ab12` 是账号 `lily` 的目录名，而 id `lily_2000` 是另一个人，不是账号 `lily`（#1589）。
/// 消息和联系人里的两个 id 都是裸 wxid，是不是同一个人直接比较是否相等，不用它。
pub fn names_account(name: &str, id: &str) -> bool {
    let (name, id) = (name.trim().as_bytes(), id.trim().as_bytes());
    let Some((head, suffix)) = name.split_at_checked(id.len()) else {
        return false;
    };
    !id.is_empty()
        && head.eq_ignore_ascii_case(id)
        && (suffix.is_empty() || (suffix.len() == 5 && suffix[0] == b'_'))
}

/// `name` 是不是单个的文件名或文件夹名：不为空、不含路径分隔符和盘符的 `:`、不是 `.` 或 `..`。
/// 取自数据库或配置的名字是它时，拼在文件夹后面才不会指到这个文件夹之外。
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// `path` 处有没有文件。
///
/// # Errors
///
/// 看不到它在不在（如没有权限）时返回错误，不当作没有（#1584）。
pub(crate) fn exists(path: &Path) -> Result<bool> {
    path.try_exists()
        .with_context(|| format!("cannot read {}", path.display()))
}

/// 快照用的进程级 SQLite 设置。
fn configure_sqlite() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: 普通的配置调用，任何时候调用都有效。
    ONCE.call_once(|| unsafe {
        rusqlite::ffi::sqlite3_soft_heap_limit64(HEAP_SOFT_LIMIT);
    });
}

/// 进程内所有账号句柄共用解密的快照：服务层每次调用都新建句柄，每次都重新解密大的消息库会占去大部分运行时间。
static SHARED_CACHE: OnceLock<Arc<Mutex<Cache>>> = OnceLock::new();

fn shared_cache() -> Arc<Mutex<Cache>> {
    SHARED_CACHE
        .get_or_init(|| Arc::new(Mutex::new(Cache::default())))
        .clone()
}

/// 用密钥以只读方式打开的一个微信账号的数据库：数据库层的每个查询都是它的方法。
pub struct Account {
    db_storage: PathBuf,
    raw_key: [u8; 32],
    cache: Arc<Mutex<Cache>>,
    /// 账号所有者的名称（账号目录名，或者裸 wxid），用来判断哪些消息是用户自己发的。
    my_wxid: Option<String>,
    /// 这个句柄的查询在一个快照上最多使用的连接数（见 [`Account::set_read_connections`]）。
    read_connections: std::sync::atomic::AtomicUsize,
    /// 因快照过期而重新执行的查询数（见 [`Account::stale_reruns`]）。
    stale_reruns: std::sync::atomic::AtomicUsize,
    /// 收到读取时遇到的 [`Anomaly`](crate::anomaly::Anomaly)（见 [`Account::set_anomaly_observer`]）。
    pub(crate) anomaly_observer: Option<crate::anomaly::AnomalyObserver>,
}

/// 只显示数据库所在的位置，不显示密钥。
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("db_storage", &self.db_storage)
            .finish_non_exhaustive()
    }
}

/// 存放二进制内容（protobuf 之类）的 BLOB 列：一律输出为小写十六进制。
const HEX_BLOB_COLUMNS: &[&str] = &[
    "packed_info_data",
    "extra_buffer",
    "ext_buffer",
    "reserved0",
    "voice_data",
];

/// 把一个 SQLite 值转成 JSON。`HEX_BLOB_COLUMNS` 中的二进制列输出为十六进制，不解压；
/// 其他 BLOB 是 zstd 帧时先解压（WCDB 压缩了部分文本列），结果是合法的 UTF-8 时输出文本，否则输出十六进制。
/// TEXT 列按 UTF-8 解码，非法字节被替换。
pub(crate) fn value_to_json(column: &str, v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) if HEX_BLOB_COLUMNS.contains(&column) => Value::String(hex(b)),
        ValueRef::Blob(b) => Value::String(blob_to_string(b)),
    }
}

/// `bytes` 的小写十六进制。
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0xf) as usize] as char);
    }
    out
}

/// 还原 WCDB 压缩存储的 BLOB：zstd 帧经 [`inflate`] 解压（与消息的内容列相同），
/// 其他内容（或解压失败的帧）原样返回。
pub(crate) fn inflate_blob(b: &[u8]) -> Cow<'_, [u8]> {
    if b.starts_with(&ZSTD_MAGIC) {
        if let Some(v) = inflate(b) {
            return Cow::Owned(v);
        }
    }
    Cow::Borrowed(b)
}

/// BLOB 的文本形式：先解压 zstd 帧，是合法的 UTF-8 时为文本，否则为小写十六进制。
pub(crate) fn blob_to_string(b: &[u8]) -> String {
    let bytes = inflate_blob(b);
    match std::str::from_utf8(&bytes) {
        Ok(s) => s.to_string(),
        Err(_) => hex(&bytes),
    }
}

impl Account {
    /// 打开账号：`db_storage` 是 `<account>/db_storage`，
    /// `hex_key` 是 `weflow key db` 输出的 64 个十六进制字符的密钥。
    ///
    /// # Errors
    ///
    /// `db_storage` 不是目录，或者 `hex_key` 不是合法的密钥时返回错误。
    pub fn new(db_storage: impl Into<PathBuf>, hex_key: &str) -> Result<Self> {
        let db_storage = db_storage.into();
        if !db_storage.is_dir() {
            return Err(anyhow!("db_storage not found: {}", db_storage.display()));
        }
        Ok(Self {
            db_storage,
            raw_key: sqlcipher::parse_key(hex_key)?,
            cache: shared_cache(),
            my_wxid: None,
            read_connections: std::sync::atomic::AtomicUsize::new(1),
            stale_reruns: Default::default(),
            anomaly_observer: None,
        })
    }

    /// 设置数据库快照为这个句柄的查询最多打开几个连接（至少一个）。一个连接上的查询逐个执行；连接更多时，
    /// 读同一个数据库的多个线程（并行导出）可以同时进行。每个连接各有自己的页缓存，所以内存随连接数增长。
    /// 多出的连接留在快照上，供以后的查询使用。
    pub fn set_read_connections(&self, n: usize) {
        self.read_connections
            .store(n.max(1), std::sync::atomic::Ordering::Relaxed);
    }

    /// 这个句柄的查询中，因读取期间微信改动了文件而在新快照上重新执行的次数（见 [`with_db`](Self::with_db)）。
    pub fn stale_reruns(&self) -> usize {
        self.stale_reruns.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 设置账号所有者的名称：账号目录名，不知道时为裸 wxid（见 [`Account::is_me`]）。
    pub fn with_my_wxid(mut self, wxid: Option<String>) -> Self {
        self.my_wxid = wxid.map(|w| w.trim().to_string()).filter(|w| !w.is_empty());
        self
    }

    /// `sender` 是否为账号所有者（[`names_account`]）：消息库中保存的是裸 wxid，账号目录名是 `<wxid>_<4 chars>`。
    pub fn is_me(&self, sender: &str) -> bool {
        self.my_wxid
            .as_deref()
            .is_some_and(|me| names_account(me, sender))
    }

    /// 账号的 `db_storage` 目录。
    pub fn db_storage(&self) -> &Path {
        &self.db_storage
    }

    /// `path` 的快照持有的连接数（没有打开时为 0）。
    #[cfg(test)]
    pub(crate) fn snapshot_connections(&self, path: &Path) -> usize {
        self.cache
            .lock()
            .expect("lock poisoned")
            .entries
            .get(path)
            .map_or(0, |s| s.conns.len())
    }

    /// 相对 `db_storage` 给出的数据库（如 `session/session.db`）的绝对路径。
    pub fn db_path(&self, rel: &str) -> PathBuf {
        self.db_storage.join(rel)
    }

    /// [`db_path`](Self::db_path) 处的数据库；账号没有它时为 `None`。
    ///
    /// # Errors
    ///
    /// 看不到它在不在（如没有权限）时返回错误，不当作没有（#1584）。
    pub(crate) fn existing_db(&self, rel: &str) -> Result<Option<PathBuf>> {
        let db = self.db_path(rel);
        Ok(exists(&db)?.then_some(db))
    }

    /// 打开（或刷新）`path` 的快照，在其上运行 `f`。
    ///
    /// `f` 读取期间微信改动了快照下的文件时，`f` 失败，并在新的快照上重新运行；所以 `f` 必须可以重复执行（纯查询，
    /// 或者每次都从头开始输出的查询）。
    ///
    /// # Errors
    ///
    /// 快照无法打开，或者 `f` 返回错误。`STALE_RETRIES` 次运行都因快照过期而失败时，文件没有变的报告它损坏了，
    /// 或者系统读不出来的原因；其余的报告它一直在变化。
    pub fn with_db<T>(
        &self,
        path: &Path,
        mut f: impl FnMut(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.read_db(path, |c| f(c), |_, v| Ok(v))
    }

    /// 分两步的 [`with_db`](Self::with_db)，供自己遍历文件页的读取使用（见 [`crate::leaf_scan`]）：`prepare`
    /// 在快照的连接上运行，然后 `read` 拿 `prepare` 的结果在快照的文件上运行，这期间连接空出来供其他查询使用。
    /// 微信改动了文件时，两步都在新的快照上重新运行。
    pub(crate) fn read_db<P, T>(
        &self,
        path: &Path,
        mut prepare: impl FnMut(&Connection) -> Result<P>,
        mut read: impl FnMut(&CipherFile, P) -> Result<T>,
    ) -> Result<T> {
        let mut attempt = 0;
        // 前面的一次失败：文件从那时起一直没有变的话，失败就不是改写造成的（#1631）
        let mut failing: Option<Failing> = None;
        loop {
            let (conn, file) = self.snapshot(path)?;
            let result = {
                let mut guard = conn
                    .lock()
                    .map_err(|_| anyhow!("database snapshot lock poisoned"))?;
                // 放在闭包里：这个 pragma 会读 schema，所以与 `f` 一样可能遇到过期的快照。
                let mut run = || {
                    if !guard.sized {
                        guard
                            .conn
                            .pragma_update(None, "cache_size", -PAGE_CACHE_KIB)?;
                        guard.sized = true;
                    }
                    prepare(&guard.conn)
                };
                run()
            };
            let result = result.and_then(|prepared| read(&file, prepared));
            match result {
                Err(e) if file.is_stale() || file.changed_since_open() => {
                    self.forget(path, &file);
                    self.stale_reruns
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    attempt += 1;
                    let lasting = failing.as_ref().is_some_and(|f| f.lasts(&file));
                    if attempt >= STALE_RETRIES {
                        let unchanging = file.unchanging_failure().filter(|_| lasting);
                        let why = unchanging.unwrap_or_else(|| {
                            let last = file.read_error().unwrap_or_else(|| e.to_string());
                            let path = path.display();
                            format!("{path} kept changing while it was being read: {last}")
                        });
                        return Err(e.context(why));
                    }
                    // 第一次失败可能只是因为快照是以前打开的，所以第二次失败时还可以重新取
                    if !lasting {
                        failing = (attempt <= 2).then(|| file.failing());
                    }
                }
                Err(e) => {
                    self.observe_failure(path, &e);
                    return Err(e);
                }
                read => return read,
            }
        }
    }

    /// 缓存中 `path` 的快照仍是 `file` 时把它丢弃。
    fn forget(&self, path: &Path, file: &Arc<CipherFile>) {
        if let Ok(mut cache) = self.cache.lock() {
            if cache
                .entries
                .get(path)
                .is_some_and(|s| Arc::ptr_eq(&s.file, file))
            {
                cache.entries.remove(path);
            }
        }
    }

    /// 同时打开 `paths` 中还没打开的快照：每个新文件都要做一次较慢的密钥派生，
    /// 这样需要每个消息分片的命令只等一次派生，而不是一个接一个地等全部。出错时不报告，留给实际的调用报告。
    pub fn prefetch(&self, paths: &[PathBuf]) {
        let missing: Vec<&PathBuf> = {
            let Ok(cache) = self.cache.lock() else { return };
            paths
                .iter()
                .filter(|p| {
                    !cache
                        .entries
                        .get(p.as_path())
                        .is_some_and(|s| s.key == self.raw_key)
                })
                .collect()
        };
        if missing.len() < 2 {
            return;
        }
        std::thread::scope(|s| {
            for p in missing {
                s.spawn(move || {
                    let _ = self.snapshot(p);
                });
            }
        });
    }

    fn snapshot(&self, path: &Path) -> Result<(Arc<Mutex<Conn>>, Arc<CipherFile>)> {
        // 缓存中已经过期的快照：新的打不开时丢弃
        let outdated = {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| anyhow!("snapshot cache lock poisoned"))?;
            cache.tick += 1;
            let tick = cache.tick;
            match cache.entries.get_mut(path) {
                Some(entry) if entry.key == self.raw_key => {
                    // 通过快照持有的句柄查询：不重新打开文件
                    if entry.file.unchanged() && !entry.file.is_stale() {
                        entry.last_used = tick;
                        let file = entry.file.clone();
                        // 先找没有别人持有的连接；没有就在上限内新开一个；否则用最空闲的
                        if let Some(free) = entry.conns.iter().find(|c| Arc::strong_count(c) == 1) {
                            return Ok((free.clone(), file));
                        }
                        let limit = self
                            .read_connections
                            .load(std::sync::atomic::Ordering::Relaxed);
                        if entry.conns.len() >= limit {
                            if let Some(least) =
                                entry.conns.iter().min_by_key(|c| Arc::strong_count(c))
                            {
                                return Ok((least.clone(), file));
                            }
                        }
                        drop(cache);
                        return self.add_connection(path, file, limit);
                    }
                    Some(entry.file.clone())
                }
                _ => None,
            }
        };

        // 打开时不持有缓存的锁，这期间其他文件也可以打开。快照打开文件时取文件戳：
        // 这期间发生的变化会让下一次调用重新打开。
        let (conn, file) = self.open_snapshot(path).inspect_err(|_| {
            if let Some(outdated) = &outdated {
                self.forget(path, outdated);
            }
        })?;
        configure_sqlite();
        let conn = Arc::new(Mutex::new(Conn { conn, sized: false })); // 由 `read_db` 设置页缓存大小
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow!("snapshot cache lock poisoned"))?;
        cache.tick += 1;
        let tick = cache.tick;
        cache.entries.insert(
            path.to_path_buf(),
            Snapshot {
                conns: vec![conn.clone()],
                file: file.clone(),
                key: self.raw_key,
                last_used: tick,
            },
        );
        while cache.entries.len() > MAX_SNAPSHOTS {
            let victim = cache
                .entries
                .iter()
                .filter(|(p, _)| p.as_path() != path)
                .min_by_key(|(_, s)| s.last_used)
                .map(|(p, _)| p.clone());
            match victim {
                Some(p) => cache.entries.remove(&p),
                None => break,
            };
        }
        Ok((conn, file))
    }

    /// 打开 `path` 的新快照和它的一个连接，不放进缓存。
    ///
    /// 密钥按文件现在的盐取（[`sqlcipher::shared_cipher`]），不沿用缓存的快照的：恢复备份、微信重建数据库之后，
    /// 这个路径上的文件可能已是另一个盐（#1650）。盐没有变时不会再派生一次。
    fn open_snapshot(&self, path: &Path) -> Result<(Connection, Arc<CipherFile>)> {
        let file = Arc::new(CipherFile::open(path, &self.raw_key, None)?);
        Ok((cipher_vfs::open_connection(file.clone())?, file))
    }

    /// 在 `path` 的快照 `file` 上再开一个连接（不用派生密钥：文件已经打开），
    /// 快照的连接少于 `limit` 个时把它留在快照上。
    fn add_connection(
        &self,
        path: &Path,
        file: Arc<CipherFile>,
        limit: usize,
    ) -> Result<(Arc<Mutex<Conn>>, Arc<CipherFile>)> {
        let conn = cipher_vfs::open_connection(file.clone())?;
        let conn = Arc::new(Mutex::new(Conn { conn, sized: false })); // 由 `read_db` 设置页缓存大小
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow!("snapshot cache lock poisoned"))?;
        // 这期间快照可能已被替换：那样这个连接只为请求它的这次查询服务
        if let Some(entry) = cache
            .entries
            .get_mut(path)
            .filter(|e| Arc::ptr_eq(&e.file, &file) && e.conns.len() < limit)
        {
            entry.conns.push(conn.clone());
        }
        Ok((conn, file))
    }

    /// 在 `path` 上执行只读查询，把每一行作为 JSON 对象返回。
    ///
    /// # Errors
    ///
    /// 快照无法打开、SQL 有误或执行失败时返回错误，重新执行的规则见 [`with_db`](Self::with_db)。
    pub fn query(
        &self,
        path: &Path,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Value>> {
        let out = std::cell::RefCell::new(Vec::new());
        self.query_each(
            path,
            sql,
            params,
            || out.borrow_mut().clear(),
            |row| out.borrow_mut().push(row),
        )?;
        Ok(out.into_inner())
    }

    /// 在 `path` 上执行只读查询，每一行用 `reader` 按结果的列名建的函数读出。
    ///
    /// # Errors
    ///
    /// 与 [`query`](Self::query) 相同。
    pub(crate) fn query_as<T, R>(
        &self,
        path: &Path,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
        reader: impl Fn(&[&str]) -> R,
    ) -> Result<Vec<T>>
    where
        R: Fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    {
        self.with_db(path, |conn| {
            let mut stmt = conn
                .prepare(sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let read = reader(&stmt.column_names());
            let mut rows = stmt.query(params)?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(read(row)?);
            }
            Ok(out)
        })
    }

    /// 与 [`query`](Self::query) 相同，但每读到一行就交给 `each`，不收集起来。
    /// `start` 在第一行之前运行；快照过期、从头重新读取各行时再运行一次（见 [`with_db`](Self::with_db)）：
    /// 它必须重置 `each` 累积的内容。
    ///
    /// # Errors
    ///
    /// 与 [`query`](Self::query) 相同。
    pub fn query_each(
        &self,
        path: &Path,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
        start: impl FnMut(),
        mut each: impl FnMut(Value),
    ) -> Result<()> {
        self.query_until(path, sql, params, start, |row| {
            each(row);
            true
        })
    }

    /// 与 [`query_each`](Self::query_each) 相同，但 `each` 返回 `false` 后停止读取。
    ///
    /// # Errors
    ///
    /// 与 [`query`](Self::query) 相同。
    pub fn query_until(
        &self,
        path: &Path,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
        mut start: impl FnMut(),
        mut each: impl FnMut(Value) -> bool,
    ) -> Result<()> {
        self.with_db(path, |conn| {
            start();
            let mut stmt = conn
                .prepare(sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
            let mut rows = stmt.query(params)?;
            while let Some(row) = rows.next()? {
                let mut obj = Map::with_capacity(names.len());
                for (i, name) in names.iter().enumerate() {
                    obj.insert(name.clone(), value_to_json(name, row.get_ref(i)?));
                }
                if !each(Value::Object(obj)) {
                    break;
                }
            }
            Ok(())
        })
    }

    /// 账号的 `db_storage` 下的 `session/session.db`。
    pub fn session_db(&self) -> PathBuf {
        self.db_path("session/session.db")
    }

    /// 检查账号能否读取：解密 `session.db`，读出它的 schema。
    ///
    /// # Errors
    ///
    /// `session.db` 无法打开或解密（如密钥不对）时返回错误。
    pub fn test_connection(&self) -> Result<()> {
        self.with_db(&self.session_db(), |conn| {
            conn.query_row("select count(*) from sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok(())
        })
    }

    /// 聊天页面要读的数据库：会话、联系人（含头像的地址）、微信的媒体索引、微信的搜索索引、消息和语音，
    /// 只列出存在的文件。列不出的消息库不在其中，由实际的读取报告。
    pub fn chat_databases(&self) -> Vec<PathBuf> {
        let mut all: Vec<PathBuf> = [
            "session/session.db",
            "contact/contact.db",
            "hardlink/hardlink.db",
            "message/message_fts.db",
        ]
        .iter()
        .map(|rel| self.db_path(rel))
        .collect();
        all.extend(self.message_dbs().unwrap_or_default());
        all.extend(self.media_dbs().unwrap_or_default());
        all.retain(|p| p.is_file());
        all
    }

    /// 同时打开这些数据库，在读取需要之前派生好它们的密钥（见 [`sqlcipher::shared_cipher`]）；返回打开成功的个数。
    pub fn warm(&self, paths: &[PathBuf]) -> usize {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (next, opened) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let workers = std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .min(paths.len());
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| {
                    while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let schema = self.with_db(path, |conn| {
                            Ok(
                                conn.query_row("select count(*) from sqlite_master", [], |r| {
                                    r.get::<_, i64>(0)
                                })?,
                            )
                        });
                        if schema.is_ok() {
                            opened.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
            }
        });
        opened.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    #[test]
    fn a_blob_is_inflated_only_when_it_holds_whole_zstd_frames() {
        let text = "<msg>引用</msg>".repeat(20);
        let frame = zstd::bulk::compress(text.as_bytes(), 3).unwrap();
        assert_eq!(super::inflate_blob(&frame), text.as_bytes());
        let two_frames = [frame.clone(), frame.clone()].concat();
        assert_eq!(super::inflate_blob(&two_frames), text.repeat(2).as_bytes());
        // 不是 zstd 帧、或者帧坏了的 BLOB 原样返回，不复制
        let broken = [&frame[..frame.len() / 2], b"junk"].concat();
        for kept in [text.as_bytes(), &broken[..], b""] {
            assert!(matches!(super::inflate_blob(kept), Cow::Borrowed(b) if b == kept));
        }
        assert_eq!(super::blob_to_string(&frame), text);
        assert_eq!(super::blob_to_string(&broken), super::hex(&broken));
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意账号目录名都认得账号的 id 和目录名自己，与大小写和首尾空白无关；别的 id 都不是这个账号的，
        /// 不论它是这个 id 加上形似后缀的结尾（#1589），还是这个 id 的开头。
        #[test]
        fn any_account_folder_names_its_id_and_no_other(
            id in "[a-c_é]{1,4}(_[a-c0-9]{4})?",
            other in "[a-c_é]{0,4}(_[a-c0-9]{4})?",
            suffix in "[0-9a-f]{4}",
            another in "[0-9a-f]{4}",
            space in "[ \n]{0,2}",
        ) {
            let names = super::names_account;
            let loud = |text: &str| format!("{space}{}{space}", text.to_ascii_uppercase());
            let folder = format!("{id}_{suffix}");
            for own in [&id, &folder] {
                for (name, own) in [
                    (folder.clone(), own.clone()),
                    (folder.clone(), loud(own)),
                    (loud(&folder), own.clone()),
                ] {
                    proptest::prop_assert!(names(&name, &own), "{} {}", name, own);
                }
            }
            for other in [
                other,
                format!("{id}_{another}"),
                format!("{id}x{suffix}"),
                format!("{folder}_{another}"),
                format!("{folder}x"),
            ] {
                let own = other == id || other == folder;
                proptest::prop_assert_eq!(names(&folder, &other), own, "{} {}", folder, other);
            }
        }

        /// 任意没有后缀的名称只认得它自己，以及它去掉形似后缀的结尾：它恰好以 `_` 加 4 个字符结尾时，
        /// 分不清是 id 还是目录名。
        #[test]
        fn any_account_name_names_itself_and_itself_without_a_suffix(
            name in "[a-c_é]{1,4}(_[a-c0-9]{4})?",
            other in "[a-c_é]{0,4}(_[a-c0-9]{4})?",
            suffix in "[0-9a-f]{4}",
        ) {
            let names = super::names_account;
            proptest::prop_assert!(names(&name, &name), "{}", name);
            let longer = format!("{name}_{suffix}");
            proptest::prop_assert!(!names(&name, &longer), "{} {}", name, longer);
            proptest::prop_assert!(!names("", &name), "{}", name);
            if names(&name, &other) && other != name {
                let (head, tail) = name.split_at(other.len());
                proptest::prop_assert!(!other.is_empty() && head == other, "{} {}", name, other);
                proptest::prop_assert!(tail.len() == 5 && tail.starts_with('_'), "{} {}", name, other);
            }
        }
    }

    #[test]
    fn hex_is_lowercase_two_digits_per_byte() {
        assert_eq!(super::hex(&[]), "");
        assert_eq!(super::hex(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
        let all: Vec<u8> = (0..=255).collect();
        let expected: String = all.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(super::hex(&all), expected);
    }

    #[test]
    fn a_database_written_after_its_snapshot_opened_is_read_anew() {
        use crate::fixture::{Fixture, SessionSpec, TestDir, T0};
        let root = TestDir::new("weflow-snapshot-fresh");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let session = |username: &'static str| SessionSpec {
            username,
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        };
        f.session_db(&[session("wxid_bob")]);
        let acct = super::Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let count = || acct.sessions().unwrap().len();
        assert_eq!(count(), 1);
        assert_eq!(
            count(),
            1,
            "the snapshot is kept while the file is as it was"
        );
        // 之后微信在原文件上写入数据库：在文件系统时钟的同一个刻度内两次大小相同的写入，
        // 无论按路径还是按句柄看都一样，所以合成账号的写入把时间设到第一次写入之后
        f.session_db(&[session("wxid_bob"), session("wxid_carol")]);
        assert_eq!(count(), 2);
    }

    /// 一个数据库文件和读它的账号；`raw_key` 只有一个测试用，所以打开时还没有派生过密钥。
    struct Replaced {
        path: std::path::PathBuf,
        acct: super::Account,
        raw_key: [u8; 32],
        _dir: crate::fixture::TestDir,
    }

    impl Replaced {
        fn new(tag: &str, raw_key: [u8; 32]) -> Self {
            let dir = crate::fixture::TestDir::new(tag);
            let path = dir.join("a.db");
            std::fs::write(&path, b"").unwrap();
            Self {
                acct: super::Account::new(dir.path(), &super::hex(&raw_key)).unwrap(),
                path,
                raw_key,
                _dir: dir,
            }
        }

        /// 把文件的内容换成用 `raw_key` 和 `salt` 加密的、含有 `row` 的数据库，修改时间一定与之前不同。
        fn put(&self, raw_key: &[u8; 32], salt: &[u8; 16], row: &str) {
            use crate::sqlcipher::testutil::{encrypt_db, plain_db};
            let cipher = crate::sqlcipher::PageCipher::derive(raw_key, salt);
            let before = std::fs::metadata(&self.path).unwrap().modified().unwrap();
            std::fs::write(&self.path, encrypt_db(&plain_db(&[row]), &cipher)).unwrap();
            let file = std::fs::File::options()
                .write(true)
                .open(&self.path)
                .unwrap();
            file.set_modified(before + std::time::Duration::from_secs(1))
                .unwrap();
        }

        /// 读出唯一的一行。
        fn read(&self) -> anyhow::Result<String> {
            self.acct.with_db(&self.path, |conn| {
                Ok(conn.query_row("select v from t", [], |r| r.get(0))?)
            })
        }

        /// 缓存的快照用的密钥；没有快照时为 `None`。
        fn cipher(&self) -> Option<std::sync::Arc<crate::sqlcipher::PageCipher>> {
            let cache = self.acct.cache.lock().unwrap();
            Some(cache.entries.get(&self.path)?.file.cipher())
        }
    }

    /// 打开着的数据库被换成盐不同的文件（恢复备份、微信重建了数据库）：读到新的内容（#1650）。
    /// 每个盐只派生一次密钥，盐没有变的改写不再派生。
    #[test]
    fn a_database_replaced_by_one_with_another_salt_is_read() {
        let db = Replaced::new("weflow-snapshot-salt", [0x41; 32]);
        let (one, other) = (b"one salt 16 byte", b"another 16 bytes");
        let shown = |salt: &[u8; 16], row: &str| {
            db.put(&db.raw_key, salt, row);
            assert_eq!(db.read().unwrap(), row);
            db.cipher().unwrap()
        };
        let same = std::sync::Arc::ptr_eq;
        let first = shown(one, "first");
        assert!(same(&first, &shown(one, "written")), "the same salt");
        let second = shown(other, "replaced");
        assert!(!same(&first, &second));
        assert!(same(&second, &shown(other, "written again")));
        assert!(same(&first, &shown(one, "put back")), "derived only once");
    }

    /// 换成用另一把密钥加密的文件时报告密钥不对，不留下旧的快照；换回来又读得到。
    #[test]
    fn a_database_replaced_by_one_of_another_key_is_refused_until_it_is_put_back() {
        let db = Replaced::new("weflow-snapshot-key", [0x42; 32]);
        let salt = b"the first 16 byt";
        db.put(&db.raw_key, salt, "mine");
        assert_eq!(db.read().unwrap(), "mine");
        assert_eq!(db.acct.snapshot_connections(&db.path), 1);
        db.put(&[0x43; 32], b"the other 16 byt", "theirs");
        for _ in 0..2 {
            let why = format!("{:#}", db.read().unwrap_err());
            let start = format!(
                "cannot decrypt {} with the configured database key: ",
                db.path.display()
            );
            assert!(why.starts_with(&start), "{why}");
            assert_eq!(db.acct.snapshot_connections(&db.path), 0);
        }
        db.put(&db.raw_key, salt, "mine again");
        assert_eq!(db.read().unwrap(), "mine again");
    }

    /// 没有的数据库是 `None`；看不到在不在的是错误（这里用系统不接受的文件名）。
    #[test]
    fn a_database_that_cannot_be_looked_for_is_not_taken_as_absent() {
        use crate::fixture::{Fixture, TestDir};
        let root = TestDir::new("weflow-existing-db");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[]);
        let acct = super::Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let session = acct.db_path("session/session.db");
        assert_eq!(
            acct.existing_db("session/session.db").unwrap(),
            Some(session)
        );
        assert_eq!(acct.existing_db("hardlink/hardlink.db").unwrap(), None);
        let unseen = acct.existing_db("hardlink/\0.db").unwrap_err();
        assert!(!crate::anomaly::is_missing(&unseen), "{unseen:#}");
    }

    #[test]
    fn the_databases_of_a_chat_page_open_at_once() {
        use crate::fixture::{Fixture, SessionSpec, TestDir, T0};
        let root = TestDir::new("weflow-warm");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        for shard in 0..2 {
            f.message_shard(shard, &[]);
        }
        let acct = super::Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let all = acct.chat_databases();
        for rel in [
            "session/session.db",
            "message/message_0.db",
            "message/message_1.db",
        ] {
            assert!(all.contains(&acct.db_path(rel)), "{rel} in {all:?}");
        }
        assert!(all.iter().all(|p| p.is_file()));
        assert_eq!(acct.warm(&all), all.len());
        // 打不开的数据库被跳过
        let missing = acct.db_path("message/message_9.db");
        assert_eq!(acct.warm(&[missing]), 0);
    }

    /// 查询进行到一半时数据库被截短（删除大量消息后 checkpoint 让它变小）：从截掉的部分读取失败，
    /// 查询在新的快照上重新执行一次，读到的是变小之后的内容。
    #[test]
    fn a_database_cut_short_during_a_query_is_read_again_from_a_new_snapshot() {
        use crate::fixture::TestDir;
        use crate::sqlcipher::testutil::{encrypt_db, plain_db, KEY, SALT};
        use crate::sqlcipher::PageCipher;
        let dir = TestDir::new("weflow-snapshot-shrunk");
        let path = dir.join("a.db");
        let cipher = PageCipher::derive(&KEY, &SALT);
        let many: Vec<String> = (0..2000)
            .map(|i| format!("{i:05}{}", "z".repeat(300)))
            .collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        std::fs::write(&path, encrypt_db(&plain_db(&refs), &cipher)).unwrap();
        let acct = super::Account::new(dir.path(), &super::hex(&KEY)).unwrap();
        let mut first = true;
        let read = acct
            .with_db(&path, |conn| {
                if std::mem::take(&mut first) {
                    std::fs::write(&path, encrypt_db(&plain_db(&["kept"]), &cipher)).unwrap();
                }
                let mut stmt = conn.prepare("select v from t order by id")?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .unwrap();
        assert_eq!(read, ["kept"]);
        assert_eq!(acct.stale_reruns(), 1);
    }
}
