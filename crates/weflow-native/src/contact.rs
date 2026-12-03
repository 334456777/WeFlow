//! 基于 `contact.db` 的联系人、显示名、头像和群成员。
//!
//! 表的结构（在真实账号上核对过）：`contact.id == name2id.rowid`，`chat_room.id` 是群的联系人 ID，
//! `chatroom_member(room_id, member_id)` 把 `chat_room.id` 和成员的联系人 ID 关联起来，`chat_room.owner`
//! 是群主的用户名。每个成员的群昵称保存在类似 protobuf 的 `chat_room.ext_buffer` 里。

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context as _, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Row, ToSql};
use serde_json::Value;

use crate::anomaly::Anomaly;
use crate::db::{blob_to_string, Account};
use crate::schema::{missing_columns, CONTACT};

/// 不是个人的账号，不计入 `private` 的数量。
const NOT_PRIVATE: &[&str] = &["medianote", "floatbottle", "qmessage", "qqmail", "fmessage"];
/// 找一个联系人时依次查的表。
const CONTACT_TABLES: [&str; 2] = ["contact", "stranger"];
/// 每次 `IN (...)` 查询的行数（远低于 SQLite 的变量个数上限）。
const CHUNK: usize = 400;

/// `contact` 或 `stranger` 的一行：联系人是谁，叫什么名字。
///
/// 没有这一列，或者这一格是 `NULL` 或数时，文字为空。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contact {
    /// 用户名（wxid、`…@chatroom`、`gh_…` 等）。
    pub username: String,
    /// 微信的 `local_type`：好友为 1，曾经的好友为 0 并带拼音；没有这一列，或者这一格不是整数时为 `None`。
    pub local_type: Option<i64>,
    /// 账号所有者给联系人的备注。
    pub remark: String,
    /// 联系人给自己起的昵称；群聊为群名。
    pub nick_name: String,
    /// 微信号。
    pub alias: String,
    /// 加密的用户名（如 `v3_…@stranger`）。
    pub encrypt_username: String,
}

impl Contact {
    /// 备注，没有时依次取昵称、微信号；都为空时为 `None`。
    pub fn display_name(&self) -> Option<&str> {
        [&self.remark, &self.nick_name, &self.alias]
            .into_iter()
            .find(|name| !name.is_empty())
            .map(String::as_str)
    }

    /// 读列名为 `names` 的结果中一行的函数。
    fn reader(names: &[&str]) -> impl Fn(&Row<'_>) -> rusqlite::Result<Self> {
        let at = |name| position(names, name);
        let (username, local_type) = (at("username"), at("local_type"));
        let (remark, nick_name, alias) = (at("remark"), at("nick_name"), at("alias"));
        let encrypt_username = at("encrypt_username");
        move |row| {
            Ok(Self {
                username: text_at(row, username)?,
                local_type: int_at(row, local_type)?,
                remark: text_at(row, remark)?,
                nick_name: text_at(row, nick_name)?,
                alias: text_at(row, alias)?,
                encrypt_username: text_at(row, encrypt_username)?,
            })
        }
    }
}

/// `contact` 的一行中联系人列表要用的各列。文字为空的规则与 [`Contact`] 相同。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContactDetails {
    /// 联系人是谁，叫什么名字。
    pub contact: Contact,
    /// 昵称的全拼；`local_type` 为 0 的行有全拼时是曾经的好友。
    pub quan_pin: String,
    /// 头像的地址：大头像，没有时为小头像；都没有时为 `None`。
    pub avatar_url: Option<String>,
    /// `description` 列：个性签名。
    pub description: String,
    /// `extra_buffer` 列的 protobuf 字节：签名、地区和标签的 ID；没有时为空。
    pub extra_buffer: Vec<u8>,
}

impl ContactDetails {
    /// 读列名为 `names` 的结果中一行的函数。
    fn reader(names: &[&str]) -> impl Fn(&Row<'_>) -> rusqlite::Result<Self> {
        let contact = Contact::reader(names);
        let avatar = AVATAR_COLUMNS.map(|name| position(names, name));
        let (quan_pin, description) = (position(names, "quan_pin"), position(names, "description"));
        let extra_buffer = position(names, "extra_buffer");
        move |row| {
            Ok(Self {
                contact: contact(row)?,
                quan_pin: text_at(row, quan_pin)?,
                avatar_url: first_text(row, &avatar)?,
                description: text_at(row, description)?,
                extra_buffer: match extra_buffer {
                    Some(column) => bytes_of(row.get_ref(column)?),
                    None => Vec::new(),
                },
            })
        }
    }
}

/// 一个会话在微信的会话列表里的状态，见 [`Account::contact_status`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContactStatus {
    /// 是否折叠进了「折叠的聊天」。
    pub is_folded: bool,
    /// 是否设了消息免打扰。
    pub is_muted: bool,
    /// 是否置顶。
    pub is_pinned: bool,
}

/// 各类联系人的数量，见 [`Account::contact_type_counts`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContactTypeCounts {
    /// 好友。
    pub private: i64,
    /// 群聊。
    pub group: i64,
    /// 公众号。
    pub official: i64,
    /// 曾经的好友。
    pub former_friend: i64,
}

/// 群聊的一个成员。成员没有 `contact` 的行，或者这一格是 `NULL` 或数时，文字为空。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatroomMember {
    /// 成员的用户名。
    pub username: String,
    /// 成员给自己起的昵称。
    pub nick_name: String,
    /// 账号所有者给成员的备注。
    pub remark: String,
    /// 微信号。
    pub alias: String,
    /// 头像的地址：大头像，没有时为小头像；都没有时为 `None`。
    pub avatar_url: Option<String>,
    /// 是否为群主。
    pub is_owner: bool,
}

/// 头像地址的列，大头像在前。
const AVATAR_COLUMNS: [&str; 2] = ["big_head_url", "small_head_url"];

/// 名为 `name` 的列在列名为 `names` 的结果中的位置；结果没有这一列时为 `None`。
fn position(names: &[&str], name: &str) -> Option<usize> {
    names.iter().position(|n| *n == name)
}

/// 一格中的文字；字节先还原 WCDB 的压缩，不是 UTF-8 时为十六进制。`NULL` 和数为空。
fn text_of(cell: ValueRef<'_>) -> String {
    match cell {
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => blob_to_string(b),
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => String::new(),
    }
}

/// 一格中的整数；其他值为 `None`。
fn int_of(cell: ValueRef<'_>) -> Option<i64> {
    match cell {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Null | ValueRef::Real(_) | ValueRef::Text(_) | ValueRef::Blob(_) => None,
    }
}

/// 一格中的字节，不解压；文字按其中的十六进制解码（[`decode_hex`]），`NULL` 和数为空。
fn bytes_of(cell: ValueRef<'_>) -> Vec<u8> {
    match cell {
        ValueRef::Blob(b) => b.to_vec(),
        ValueRef::Text(t) => std::str::from_utf8(t).map(decode_hex).unwrap_or_default(),
        ValueRef::Null | ValueRef::Integer(_) | ValueRef::Real(_) => Vec::new(),
    }
}

/// `row` 的第 `column` 列的文字（[`text_of`]）；没有这一列时为空。
fn text_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<String> {
    column.map_or(Ok(String::new()), |c| Ok(text_of(row.get_ref(c)?)))
}

/// `row` 的第 `column` 列的整数（[`int_of`]）；没有这一列时为 `None`。
fn int_at(row: &Row<'_>, column: Option<usize>) -> rusqlite::Result<Option<i64>> {
    column.map_or(Ok(None), |c| Ok(int_of(row.get_ref(c)?)))
}

/// `row` 的 `columns` 各列中第一个不为空的文字（[`text_of`]）。
fn first_text(row: &Row<'_>, columns: &[Option<usize>]) -> rusqlite::Result<Option<String>> {
    for column in columns.iter().flatten() {
        let text = text_of(row.get_ref(*column)?);
        if !text.is_empty() {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}

/// `names` 中去掉首尾空白后互不相同、不为空的用户名，保持原来的顺序。
pub fn distinct_usernames(names: &[impl AsRef<str>]) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .iter()
        .map(|name| name.as_ref().trim())
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .map(str::to_string)
        .collect()
}

fn read_varint(buf: &[u8], mut i: usize) -> Option<(usize, usize)> {
    let (mut value, mut shift) = (0usize, 0u32);
    while i < buf.len() && shift <= 28 {
        let b = buf[i];
        value |= ((b & 0x7f) as usize) << shift;
        i += 1;
        if b & 0x80 == 0 {
            return Some((value, i));
        }
        shift += 7;
    }
    None
}

fn is_member_id(id: &str) -> bool {
    let n = id.chars().count();
    if !(4..=80).contains(&n) || id.contains("@chatroom") {
        return false;
    }
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'))
}

/// 从 `chat_room.ext_buffer` 中取出「用户名 → 群昵称」的对应。
///
/// 这段数据是类似 protobuf 的字节流，其中成员的条目形如 `0x0a <len> <username> 0x12 <len> <nickname> ...`；
/// 与桌面版一样按这个形状扫描，不依赖（没有文档的）外层消息结构。
pub(crate) fn parse_group_nicknames(buf: &[u8]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] != 0x0a {
            i += 1;
            continue;
        }
        let Some((id_len, id_start)) = read_varint(buf, i + 1) else {
            i += 1;
            continue;
        };
        let id_end = id_start + id_len;
        if id_len == 0 || id_len > 96 || id_end > buf.len() {
            i += 1;
            continue;
        }
        let id = String::from_utf8_lossy(&buf[id_start..id_end])
            .trim()
            .to_string();
        if !is_member_id(&id) {
            i += 1;
            continue;
        }
        if id_end >= buf.len() || buf[id_end] != 0x12 {
            i = id_end;
            continue;
        }
        let Some((nick_len, nick_start)) = read_varint(buf, id_end + 1) else {
            i = id_end;
            continue;
        };
        let nick_end = nick_start + nick_len;
        if nick_len == 0 || nick_len > 128 || nick_end > buf.len() {
            i = id_end;
            continue;
        }
        let nick: String = String::from_utf8_lossy(&buf[nick_start..nick_end])
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .to_string();
        if !nick.is_empty() {
            out.entry(id).or_insert(nick);
        }
        i = nick_end;
    }
    out
}

impl Account {
    fn contact_db(&self) -> std::path::PathBuf {
        self.db_path("contact/contact.db")
    }

    /// 在 `contact.db` 上执行 `sql`，每一行用 `reader` 按结果的列名建的函数读出。
    fn contact_query<T, R>(
        &self,
        sql: &str,
        params: &[&dyn ToSql],
        reader: impl Fn(&[&str]) -> R,
    ) -> Result<Vec<T>>
    where
        R: Fn(&Row<'_>) -> rusqlite::Result<T>,
    {
        self.with_db(&self.contact_db(), |conn| {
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

    /// 给定用户名的联系人行（`contact` 里没有的再从 `stranger` 里找）：用户名，
    /// 以及用 `reader` 按列名建的函数从这一行读出的值。
    fn contact_rows<T, R>(
        &self,
        usernames: &[String],
        reader: impl Fn(&[&str]) -> R,
    ) -> Result<Vec<(String, T)>>
    where
        R: Fn(&Row<'_>) -> rusqlite::Result<T>,
    {
        let named = |names: &[&str]| {
            let (username, read) = (position(names, "username"), reader(names));
            move |row: &Row<'_>| Ok((text_at(row, username)?, read(row)?))
        };
        let mut rows: Vec<(String, T)> = Vec::new();
        for table in CONTACT_TABLES {
            let found: HashSet<&str> = rows.iter().map(|(u, _)| u.as_str()).collect();
            let wanted: Vec<&String> = usernames
                .iter()
                .filter(|u| !found.contains(u.as_str()))
                .collect();
            for chunk in wanted.chunks(CHUNK) {
                let sql = format!(
                    "select * from {table} where username in ({})",
                    placeholders(chunk.len())
                );
                let params: Vec<&dyn ToSql> = chunk.iter().map(|u| *u as &dyn ToSql).collect();
                rows.extend(self.contact_query(&sql, &params, named)?);
            }
        }
        Ok(rows)
    }

    /// 给定用户名的联系人各自的 `columns` 中第一个不为空的文字，以用户名为键；都为空的不列出。
    fn first_texts<const N: usize>(
        &self,
        usernames: &[String],
        columns: [&str; N],
    ) -> Result<HashMap<String, String>> {
        let rows = self.contact_rows(usernames, |names| {
            let columns = columns.map(|name| position(names, name));
            move |row: &Row<'_>| first_text(row, &columns)
        })?;
        Ok(rows
            .into_iter()
            .filter_map(|(username, text)| Some((username, text?)))
            .collect())
    }

    /// `contact` 的全部行。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contacts(&self) -> Result<Vec<ContactDetails>> {
        self.contact_query("select * from contact", &[], |names| {
            // 缺的列读作空值，查询不会失败，所以在这里报告
            for column in missing_columns(&CONTACT, names.iter().copied()) {
                self.observe(Anomaly::MissingColumn(CONTACT.name, column));
            }
            ContactDetails::reader(names)
        })
    }

    /// `contact` 的全部行，保持微信保存的原样：每行是以列名为键的 JSON 对象，列和列的先后随微信的版本而不同。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn raw_contacts(&self) -> Result<Vec<Value>> {
        self.query(&self.contact_db(), "select * from contact", &[])
    }

    /// `contact` 中 `username` 含有 `gh_`、含有不区分 ASCII 大小写的 `weixin` 或 `@openim`，或者不是文字的行，
    /// 按表中的顺序：包括全部公众号、`weixin…` 和 `@openim` 联系人，以及其他由调用方区分的行。
    /// 只读出这些行，不像 [`contacts`](Self::contacts) 那样读出每个联系人。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contacts_maybe_special(&self) -> Result<Vec<Contact>> {
        self.contact_query(
            "select * from contact where typeof(username) <> 'text' or instr(username, 'gh_') > 0 \
             or instr(lower(username), 'weixin') > 0 or instr(lower(username), '@openim') > 0",
            &[],
            Contact::reader,
        )
    }

    /// 给定用户名的联系人行；列表为空时返回全部联系人。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contacts_compact(&self, usernames: &[String]) -> Result<Vec<Contact>> {
        if usernames.is_empty() {
            return self.contact_query("select * from contact", &[], Contact::reader);
        }
        let rows = self.contact_rows(usernames, Contact::reader)?;
        Ok(rows.into_iter().map(|(_, contact)| contact).collect())
    }

    /// 一个联系人的行；不认识这个用户名时为 `None`。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contact(&self, username: &str) -> Result<Option<Contact>> {
        let rows = self.contact_rows(&[username.to_string()], Contact::reader)?;
        Ok(rows.into_iter().next().map(|(_, contact)| contact))
    }

    /// 一个联系人的行，保持微信保存的原样（见 [`raw_contacts`](Self::raw_contacts)）；
    /// 不认识这个用户名时为 `None`。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn raw_contact(&self, username: &str) -> Result<Option<Value>> {
        for table in CONTACT_TABLES {
            let sql = format!("select * from {table} where username = ?1");
            let rows = self.query(&self.contact_db(), &sql, &[&username])?;
            if let Some(row) = rows.into_iter().next() {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    /// 各类联系人的数量。账号自己的行按好友保存（`local_type` 为 1），不计入（#1079）。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contact_type_counts(&self) -> Result<ContactTypeCounts> {
        let rows = self.contact_query(
            "select username, local_type, quan_pin from contact",
            &[],
            |_| {
                |row: &Row<'_>| {
                    Ok((
                        text_of(row.get_ref(0)?),
                        int_of(row.get_ref(1)?).unwrap_or(0),
                        !text_of(row.get_ref(2)?).is_empty(),
                    ))
                }
            },
        )?;
        let mut counts = ContactTypeCounts::default();
        for (username, local_type, has_quan_pin) in rows {
            if username.is_empty() || self.is_me(&username) {
                continue;
            }
            if username.ends_with("@chatroom") {
                counts.group += 1;
            } else if username.starts_with("gh_") {
                counts.official += 1;
            } else if local_type == 1 && !NOT_PRIVATE.contains(&username.as_str()) {
                counts.private += 1;
            } else if local_type == 0 && has_quan_pin {
                counts.former_friend += 1;
            }
        }
        Ok(counts)
    }

    /// 给定用户名的显示名，以用户名为键：依次取备注、昵称、微信号，都没有时为用户名本身。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn display_names(&self, usernames: &[String]) -> Result<HashMap<String, String>> {
        let mut names = self.first_texts(usernames, ["remark", "nick_name", "alias"])?;
        for u in usernames {
            names.entry(u.clone()).or_insert_with(|| u.clone());
        }
        Ok(names)
    }

    /// 微信在本机为 `username` 保存的头像（`head_image/head_image.db`）：
    /// 图片的字节；没有头像或没有这个数据库时为 `None`。
    ///
    /// # Errors
    ///
    /// 无法读取 `head_image.db`（打开、解密或查询失败）。
    pub fn head_image(&self, username: &str) -> Result<Option<Vec<u8>>> {
        let db = self.db_path("head_image/head_image.db");
        if username.is_empty() || !db.is_file() {
            return Ok(None);
        }
        self.with_db(&db, |conn| {
            let mut stmt =
                conn.prepare("select image_buffer from head_image where username = ?1")?;
            let mut rows = stmt.query([username])?;
            while let Some(row) = rows.next()? {
                // 按存储的字节取图片（zstd 帧先解压）；文字单元格按其中的十六进制解码
                let bytes = match row.get_ref(0)? {
                    ValueRef::Blob(b) => crate::db::inflate_blob(b).into_owned(),
                    cell => bytes_of(cell),
                };
                if !bytes.is_empty() {
                    return Ok(Some(bytes));
                }
            }
            Ok(None)
        })
    }

    /// 有头像地址的联系人的头像地址（优先取大头像），以用户名为键。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn avatar_urls(&self, usernames: &[String]) -> Result<HashMap<String, String>> {
        self.first_texts(usernames, AVATAR_COLUMNS)
    }

    /// 设了微信号的联系人的微信号，以用户名为键。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contact_alias_map(&self, usernames: &[String]) -> Result<HashMap<String, String>> {
        self.first_texts(usernames, ["alias"])
    }

    /// 各联系人的折叠、免打扰和置顶状态，以用户名为键；不认识的用户名不列出。
    ///
    /// 微信把它们保存在 `contact.flag` 的位里（折叠的群聊：第 28 位；免打扰的单聊：第 9 位；任何会话的置顶：
    /// 第 11 位，#885），群聊的免打扰还保存在 `chat_room_notify` 里（1 表示关闭通知）。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn contact_status(&self, usernames: &[String]) -> Result<HashMap<String, ContactStatus>> {
        let rows = self.contact_rows(usernames, |names| {
            let (flag, notify) = (position(names, "flag"), position(names, "chat_room_notify"));
            move |row: &Row<'_>| {
                let flag = int_at(row, flag)?.unwrap_or(0);
                Ok(ContactStatus {
                    is_folded: flag & (1 << 28) != 0,
                    is_muted: int_at(row, notify)? == Some(1) || flag & (1 << 9) != 0,
                    is_pinned: flag & (1 << 11) != 0,
                })
            }
        })?;
        Ok(rows.into_iter().collect())
    }

    /// 群 `chatroom_id` 在 `chat_room` 中的 `columns` 各列，用 `read` 读出；不认识这个群时为 `None`。
    fn room<T>(
        &self,
        chatroom_id: &str,
        columns: &str,
        read: impl Fn(&Row<'_>) -> rusqlite::Result<T> + Copy,
    ) -> Result<Option<T>> {
        let sql = format!("select {columns} from chat_room where username = ?1");
        let rows = self.contact_query(&sql, &[&chatroom_id], |_| read)?;
        Ok(rows.into_iter().next())
    }

    /// 群的成员，按加入的先后；不认识的群为空。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn group_members(&self, chatroom_id: &str) -> Result<Vec<ChatroomMember>> {
        let room = self.room(chatroom_id, "id, owner", |row| {
            Ok((
                int_of(row.get_ref(0)?).unwrap_or(0),
                text_of(row.get_ref(1)?),
            ))
        })?;
        let Some((room_id, owner)) = room else {
            return Ok(Vec::new());
        };
        let owner = owner.as_str();
        self.contact_query(
            "select n.username, c.nick_name, c.remark, c.alias, \
             coalesce(nullif(c.big_head_url, ''), c.small_head_url) \
             from chatroom_member m join name2id n on n.rowid = m.member_id \
             left join contact c on c.id = m.member_id where m.room_id = ?1 order by m.rowid",
            &[&room_id],
            |_| {
                move |row: &Row<'_>| {
                    let username = text_of(row.get_ref(0)?);
                    Ok(ChatroomMember {
                        nick_name: text_of(row.get_ref(1)?),
                        remark: text_of(row.get_ref(2)?),
                        alias: text_of(row.get_ref(3)?),
                        avatar_url: first_text(row, &[Some(4)])?,
                        is_owner: !owner.is_empty() && username == owner,
                        username,
                    })
                }
            },
        )
    }

    /// `chatroom_member` 中这个群的成员数；不认识的群为 0。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn group_member_count(&self, chatroom_id: &str) -> Result<i64> {
        let room = self.room(chatroom_id, "id", |row| Ok(int_of(row.get_ref(0)?)))?;
        let Some(room_id) = room else {
            return Ok(0);
        };
        let counts = self.contact_query(
            "select count(*) from chatroom_member where room_id = ?1",
            &[&room_id.unwrap_or(0)],
            |_| |row: &Row<'_>| row.get(0),
        )?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    /// 每个给定的群的成员数，以群的用户名为键；不认识的群为 0。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn group_member_counts(&self, chatroom_ids: &[String]) -> Result<HashMap<String, i64>> {
        chatroom_ids
            .iter()
            .map(|id| Ok((id.clone(), self.group_member_count(id)?)))
            .collect()
    }

    /// 从群的 `ext_buffer` 解析出的群昵称，以成员的用户名为键；不认识的群为空。
    ///
    /// # Errors
    ///
    /// 无法读取 `contact.db`（打开、解密或查询失败）。
    pub fn group_nicknames(&self, chatroom_id: &str) -> Result<BTreeMap<String, String>> {
        let buffer = self.room(chatroom_id, "ext_buffer", |row| {
            Ok(bytes_of(row.get_ref(0)?))
        })?;
        Ok(parse_group_nicknames(&buffer.unwrap_or_default()))
    }
}

/// 十六进制字符串表示的字节，不是十六进制的字符对略过；字符串不是 ASCII 或长度为奇数时为空。
fn decode_hex(s: &str) -> Vec<u8> {
    // 先检查 ASCII：每次取两个字节的切片不能切开一个字符
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Vec::new();
    }
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试用的值已知放得下，或者本来就要回绕"
)]
mod tests {
    use super::*;
    use crate::db::hex;
    use crate::fixture::TestDir;
    use crate::sqlcipher::testutil::{encrypt_db, plain_db_with, KEY, SALT};
    use crate::sqlcipher::PageCipher;
    use proptest::strategy::Strategy as _;
    use rusqlite::{params, Connection};

    /// `ext_buffer` 中保存的一个成员条目：字段 1 包着 `0x0a id 0x12 nick 0x18 0`。
    fn entry(id: &str, nick: &str) -> Vec<u8> {
        let mut inner = vec![0x0a, id.len() as u8];
        inner.extend(id.as_bytes());
        inner.extend([0x12, nick.len() as u8]);
        inner.extend(nick.as_bytes());
        inner.extend([0x18, 0x00]);
        let mut out = vec![0x0a, inner.len() as u8];
        out.extend(inner);
        out
    }

    fn account(tag: &str) -> (TestDir, Account) {
        let dir = TestDir::new(&format!("weflow-contact-{tag}"));
        std::fs::create_dir_all(dir.join("contact")).unwrap();
        let mut ext = vec![0x08, 0x01];
        ext.extend(entry("wxid_bob", "Bobby-in-room"));
        ext.extend(entry("wxid_eve", "Eve!"));
        let db = plain_db_with(move |c: &Connection| {
            c.execute_batch(
                "create table contact(id integer primary key, username text, local_type integer, alias text, flag integer, remark text, \
                 nick_name text, quan_pin text, big_head_url text, small_head_url text, chat_room_notify integer, extra_buffer blob);
                 create table stranger(id integer primary key, username text, local_type integer, alias text, flag integer, remark text, \
                 nick_name text, quan_pin text, big_head_url text, small_head_url text, chat_room_notify integer, extra_buffer blob);
                 create table name2id(username text primary key);
                 create table chat_room(id integer primary key, username text, owner text, ext_buffer blob);
                 create table chatroom_member(room_id integer, member_id integer);",
            )
            .unwrap();
            // 各列依次为 (id, username, local_type, alias, flag, remark, nick, quan_pin, big, small, notify)
            type Row = (
                i64,
                &'static str,
                i64,
                &'static str,
                i64,
                &'static str,
                &'static str,
                &'static str,
                &'static str,
                &'static str,
                i64,
            );
            let rows: [Row; 7] = [
                (1, "wxid_me", 1, "", 0, "", "Me", "me", "", "", 0),
                (
                    2,
                    "wxid_bob",
                    1,
                    "bb",
                    0,
                    "Bobby",
                    "Bob",
                    "bob",
                    "http://big",
                    "http://small",
                    0,
                ),
                (
                    3,
                    "wxid_eve",
                    3,
                    "",
                    // 置顶，并且在通讯录里（第 0、1 位），与微信 4.x 保存置顶好友的方式一致
                    (1 << 11) | 0b11,
                    "",
                    "Eve",
                    "eve",
                    "",
                    "http://eve-small",
                    0,
                ),
                (4, "gh_news", 5, "", 0, "", "News", "news", "", "", 0),
                (
                    5,
                    "room1@chatroom",
                    2,
                    "",
                    1 << 28,
                    "",
                    "Room",
                    "room",
                    "",
                    "",
                    1,
                ),
                (6, "medianote", 1, "", 0, "", "Note", "note", "", "", 0),
                (7, "wxid_old", 0, "", 0, "", "Old", "old", "", "", 0),
            ];
            for r in rows {
                c.execute(
                    "insert into contact(id, username, local_type, alias, flag, remark, nick_name, quan_pin, big_head_url, small_head_url, chat_room_notify) values (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                    params![r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10],
                )
                .unwrap();
                c.execute(
                    "insert into name2id(rowid, username) values (?1, ?2)",
                    params![r.0, r.1],
                )
                .unwrap();
            }
            c.execute("insert into chat_room(id, username, owner, ext_buffer) values (5, 'room1@chatroom', 'wxid_bob', ?1)", params![ext]).unwrap();
            c.execute_batch(
                "insert into chatroom_member(room_id, member_id) values (5,1),(5,2),(5,3)",
            )
            .unwrap();
        });
        let cipher = PageCipher::derive(&KEY, &SALT);
        std::fs::write(dir.join("contact/contact.db"), encrypt_db(&db, &cipher)).unwrap();
        let acct = Account::new(dir.path(), &hex(&KEY)).unwrap();
        (dir, acct)
    }

    /// 可能特殊的联系人，就是全部联系人中用户名含有 `gh_`、含有不区分 ASCII 大小写的 `weixin` 或 `@openim`，
    /// 或者不是文字的那些，按表中的顺序。
    #[test]
    fn contacts_that_may_be_special_are_found_among_all() {
        let dir = TestDir::new("weflow-contact-special");
        std::fs::create_dir_all(dir.join("contact")).unwrap();
        let db = plain_db_with(|c: &Connection| {
            c.execute_batch(
                "create table contact(id integer primary key, username, local_type integer, remark text);
                 insert into contact(username, local_type) values ('wxid_a', 1), ('gh_news', 1), ('GH_upper', 1),
                     (' gh_spaced', 1), ('weixin', 1), ('WeiXinTeam', 1), ('a@openim', 5), ('b@kefu.OpenIM', 5),
                     ('room@chatroom', 2), (null, 0), (42, 1), ('wxid_gh_x', 1),
                     ('中文weixin', 1), ('filehelper', 1);",
            )
            .unwrap();
        });
        let cipher = PageCipher::derive(&KEY, &SALT);
        std::fs::write(dir.join("contact/contact.db"), encrypt_db(&db, &cipher)).unwrap();
        let a = Account::new(dir.path(), &hex(&KEY)).unwrap();
        let all = a.contacts_compact(&[]).unwrap();
        let want: Vec<Contact> = all
            .into_iter()
            .filter(|c| {
                let l = c.username.to_ascii_lowercase();
                // 不是文字的用户名读作空
                c.username.is_empty()
                    || c.username.contains("gh_")
                    || l.contains("weixin")
                    || l.contains("@openim")
            })
            .collect();
        assert_eq!(a.contacts_maybe_special().unwrap(), want);
        // `b@kefu.OpenIM` 不含 `@openim`
        assert_eq!(want.len(), 9, "{want:?}");
    }

    /// 各列按列名读取，不论列的先后：没有的列和 `NULL` 读作空，存成字节的文字读作文字，数不读作文字，文字不读作数；
    /// 头像取第一个不为空的；`extra_buffer` 是原来的字节，存成文字的按十六进制解码。
    #[test]
    fn a_row_is_read_by_its_column_names() {
        let dir = TestDir::new("weflow-contact-cells");
        std::fs::create_dir_all(dir.join("contact")).unwrap();
        let db = plain_db_with(|c: &Connection| {
            c.execute_batch(
                "create table contact(small_head_url, local_type, remark, extra_buffer, username, quan_pin, big_head_url);
                 insert into contact values
                     ('http://small', 3, x'e5a487e6b3a8', x'0aff00', 'wxid_a', 'a', ''),
                     ('http://small', '1', 42, '0aff', 'wxid_b', null, 'http://big'),
                     (null, 1.5, null, null, null, 7, null);",
            )
            .unwrap();
        });
        let cipher = PageCipher::derive(&KEY, &SALT);
        std::fs::write(dir.join("contact/contact.db"), encrypt_db(&db, &cipher)).unwrap();
        let rows = Account::new(dir.path(), &hex(&KEY))
            .unwrap()
            .contacts()
            .unwrap();
        let contact = |username: &str, local_type, remark: &str| Contact {
            username: username.into(),
            local_type,
            remark: remark.into(),
            ..Contact::default()
        };
        assert_eq!(
            rows,
            [
                ContactDetails {
                    contact: contact("wxid_a", Some(3), "备注"),
                    quan_pin: "a".into(),
                    avatar_url: Some("http://small".into()),
                    extra_buffer: vec![0x0a, 0xff, 0x00],
                    ..ContactDetails::default()
                },
                ContactDetails {
                    contact: contact("wxid_b", None, ""),
                    avatar_url: Some("http://big".into()),
                    extra_buffer: vec![0x0a, 0xff],
                    ..ContactDetails::default()
                },
                ContactDetails::default(),
            ]
        );
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn texts(entries: &[(&str, &str)]) -> HashMap<String, String> {
        entries
            .iter()
            .map(|(username, text)| (username.to_string(), text.to_string()))
            .collect()
    }

    #[test]
    fn contact_lookups() {
        let (_d, acct) = account("lookup");
        let bob = acct.contact("wxid_bob").unwrap().unwrap();
        assert_eq!(bob.nick_name, "Bob");
        assert_eq!(acct.contact("nobody").unwrap(), None);
        let row = acct.raw_contact("wxid_bob").unwrap().unwrap();
        assert_eq!(row["nick_name"], "Bob");
        assert_eq!(acct.raw_contact("nobody").unwrap(), None);
        let all = acct.contacts().unwrap();
        assert_eq!(all.len(), 7);
        assert_eq!(all[1].contact, bob);
        assert_eq!(acct.raw_contacts().unwrap().len(), 7);
        assert_eq!(acct.contacts_compact(&[]).unwrap().len(), 7);
        let some = acct
            .contacts_compact(&ids(&["wxid_bob", "gh_news", "nobody"]))
            .unwrap();
        assert_eq!(some.len(), 2);
    }

    #[test]
    fn type_counts_follow_the_desktop_rules() {
        let (_d, acct) = account("counts");
        // wxid_me 和 wxid_bob（不算 medianote）、一个群、一个公众号、一个曾经的好友（local_type 为 0 且有拼音）
        assert_eq!(
            acct.contact_type_counts().unwrap(),
            ContactTypeCounts {
                private: 2,
                group: 1,
                official: 1,
                former_friend: 1
            }
        );
    }

    #[test]
    fn names_avatars_aliases_flags_status() {
        let (_d, acct) = account("names");
        let who = ids(&["wxid_bob", "wxid_eve", "nobody"]);
        assert_eq!(
            acct.display_names(&who).unwrap(),
            texts(&[
                ("wxid_bob", "Bobby"),
                ("wxid_eve", "Eve"),
                ("nobody", "nobody")
            ])
        );
        // 优先取大头像，没有时取小头像，都没有时不列出
        assert_eq!(
            acct.avatar_urls(&who).unwrap(),
            texts(&[("wxid_bob", "http://big"), ("wxid_eve", "http://eve-small")])
        );
        assert_eq!(
            acct.contact_alias_map(&who).unwrap(),
            texts(&[("wxid_bob", "bb")])
        );
        let st = acct
            .contact_status(&ids(&["room1@chatroom", "wxid_bob", "wxid_eve"]))
            .unwrap();
        assert_eq!(
            st["room1@chatroom"],
            ContactStatus {
                is_folded: true,
                is_muted: true,
                is_pinned: false
            }
        );
        assert_eq!(st["wxid_bob"], ContactStatus::default());
        // 置顶：flag 的第 11 位，不论旁边还设了哪些位
        assert_eq!(
            st["wxid_eve"],
            ContactStatus {
                is_folded: false,
                is_muted: false,
                is_pinned: true
            }
        );
    }

    #[test]
    fn group_membership_owner_and_nicknames() {
        let (_d, acct) = account("group");
        let members = acct.group_members("room1@chatroom").unwrap();
        let names: Vec<&str> = members.iter().map(|m| m.username.as_str()).collect();
        assert_eq!(names, ["wxid_me", "wxid_bob", "wxid_eve"]);
        assert!(members[1].is_owner);
        assert!(!members[0].is_owner);
        assert_eq!(members[1].remark, "Bobby");
        assert_eq!(acct.group_member_count("room1@chatroom").unwrap(), 3);
        assert_eq!(
            acct.group_member_counts(&ids(&["room1@chatroom", "x@chatroom"]))
                .unwrap(),
            HashMap::from([
                ("room1@chatroom".to_string(), 3),
                ("x@chatroom".to_string(), 0)
            ])
        );
        assert_eq!(
            acct.group_nicknames("room1@chatroom").unwrap(),
            BTreeMap::from([
                ("wxid_bob".to_string(), "Bobby-in-room".to_string()),
                ("wxid_eve".to_string(), "Eve!".to_string())
            ])
        );
        assert!(acct.group_members("x@chatroom").unwrap().is_empty());
        assert!(acct.group_nicknames("x@chatroom").unwrap().is_empty());
    }

    /// `n` 的 protobuf varint。
    fn varint(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while n >= 0x80 {
            out.push((n & 0x7f) as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }

    /// 一个 protobuf 字段：标签、长度和内容。
    fn field(tag: u8, body: &[u8]) -> Vec<u8> {
        [&[tag][..], &varint(body.len()), body].concat()
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意成员列表写成的 `ext_buffer` 读出的正是每个成员的群昵称：没有群昵称、群昵称是空白的不在其中，
        /// 同一个成员取第一次出现的，其余字段不影响。
        #[test]
        fn any_member_list_reads_back(
            members in proptest::collection::vec(
                (
                    "[a-zA-Z][a-zA-Z0-9_.@-]{3,40}",
                    // 最后一种的字节像另一个成员的条目
                    proptest::option::of(
                        "( ?[a-zA-Z0-9中文é🙂]{0,20} ?|[\u{1}\n]{0,3}[a-z]{0,4}|\n\u{6}wxid_z\u{12}\u{1}q)",
                    ),
                    proptest::bool::ANY,
                    proptest::option::of(0..300_u32),
                ),
                0..6,
            ),
            head in proptest::bool::ANY,
        ) {
            let mut buf = if head { vec![0x08, 0x01] } else { Vec::new() };
            let mut want = BTreeMap::new();
            for (id, nick, repeated, flags) in &members {
                let mut inner = field(0x0a, id.as_bytes());
                if let Some(nick) = nick {
                    inner.extend(field(0x12, nick.as_bytes()));
                }
                if let Some(flags) = flags {
                    inner.push(0x18);
                    inner.extend(varint(*flags as usize));
                }
                for _ in 0..1 + usize::from(*repeated) {
                    buf.extend(field(0x0a, &inner));
                }
                let nick: String = nick.iter().flat_map(|n| n.chars()).filter(|c| !c.is_control()).collect();
                if !nick.trim().is_empty() {
                    want.entry(id.clone()).or_insert_with(|| nick.trim().to_string());
                }
            }
            proptest::prop_assert_eq!(parse_group_nicknames(&buf), want, "{:?}", buf);
        }

        /// 任意字节都不会读出不像用户名的成员，也不会读出空的、有首尾空白或控制字符的群昵称。
        #[test]
        fn any_bytes_give_only_members_with_nicknames(
            pieces in proptest::collection::vec(
                proptest::prop_oneof![
                    proptest::collection::vec(proptest::num::u8::ANY, 0..4),
                    proptest::sample::select(&["\n", "\u{12}", "\u{6}wxid_a", "\u{d}room@chatroom", "\u{3}abc", "\u{80}"][..])
                        .prop_map(|piece| piece.as_bytes().to_vec()),
                ],
                0..24,
            ),
        ) {
            for (id, nick) in parse_group_nicknames(&pieces.concat()) {
                proptest::prop_assert!(is_member_id(&id) && !id.contains("@chatroom"), "{:?}", id);
                proptest::prop_assert!(!nick.is_empty() && nick.trim() == nick && !nick.contains(char::is_control), "{:?}", nick);
            }
        }

        /// 任意数写成的 varint 读回的就是它，并指出后面从哪里开始；截断的读不出。
        #[test]
        fn any_varint_reads_back(
            n in 0..1_usize << 35,
            before in proptest::collection::vec(proptest::num::u8::ANY, 0..4),
            after in proptest::collection::vec(proptest::num::u8::ANY, 0..4),
        ) {
            let bytes = varint(n);
            let buf = [&before[..], &bytes, &after].concat();
            proptest::prop_assert_eq!(read_varint(&buf, before.len()), Some((n, before.len() + bytes.len())));
            proptest::prop_assert_eq!(read_varint(&bytes[..bytes.len() - 1], 0), None);
        }

        /// 任意用户名列表去重之后每个恰好一次，去掉空白和空的，先后是第一次出现的先后；再去重一次不变。
        #[test]
        fn any_usernames_are_listed_once(names in proptest::collection::vec(" ?[ab]{0,2} ?", 0..10)) {
            let distinct = distinct_usernames(&names);
            let first = |name: &str| names.iter().position(|n| n.trim() == name);
            proptest::prop_assert!(distinct.windows(2).all(|w| first(&w[0]) < first(&w[1])), "{:?}", distinct);
            for name in &names {
                let name = name.trim();
                proptest::prop_assert_eq!(distinct.iter().any(|d| d == name), !name.is_empty(), "{:?}", name);
            }
            proptest::prop_assert_eq!(distinct_usernames(&distinct), distinct);
        }

        /// 任意字节写成的十六进制读回的就是它，大写小写都一样。
        #[test]
        fn any_hex_reads_back(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..32)) {
            let text = hex(&bytes);
            proptest::prop_assert_eq!(decode_hex(&text), &bytes[..]);
            proptest::prop_assert_eq!(decode_hex(&text.to_uppercase()), bytes);
        }
    }

    #[test]
    fn nickname_parser_is_robust() {
        assert!(parse_group_nicknames(&[]).is_empty());
        assert!(parse_group_nicknames(&[0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]).is_empty());
        // 先是截断的条目，然后是完整的；同一个 ID 取第一次出现的
        let mut buf = vec![0x0a, 0x08, b'w', b'x'];
        buf.extend(entry("wxid_a", "first"));
        buf.extend(entry("wxid_a", "second"));
        let got = parse_group_nicknames(&buf);
        assert_eq!(got.get("wxid_a").map(String::as_str), Some("first"));
        assert_eq!(got.len(), 1);
    }

    #[test]
    fn head_images_come_back_byte_for_byte() {
        use crate::fixture::Fixture;
        let root = TestDir::new("weflow-contact-head-image");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let png: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        // 恰好是 UTF-8 的字节：纯 ASCII 文字，以及含双字节字符的文字
        let ascii: &[u8] = b"hello!";
        let wide: &[u8] = "a\u{e9}b".as_bytes();
        let packed = zstd::stream::encode_all(png, 3).unwrap();
        f.head_image_db(&[
            ("wxid_png", png),
            ("wxid_ascii", ascii),
            ("wxid_wide", wide),
            ("wxid_packed", &packed),
            ("wxid_empty", b""),
        ]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let got = |u: &str| acct.head_image(u).unwrap();
        assert_eq!(got("wxid_png").as_deref(), Some(png));
        assert_eq!(got("wxid_ascii").as_deref(), Some(ascii));
        assert_eq!(got("wxid_wide").as_deref(), Some(wide));
        assert_eq!(
            got("wxid_packed").as_deref(),
            Some(png),
            "a zstd frame inflated"
        );
        assert_eq!(got("wxid_empty"), None);
        assert_eq!(got("nobody"), None);
        assert_eq!(got(""), None);
    }

    #[test]
    fn hex_decoding_leaves_out_what_is_not_hex() {
        assert_eq!(decode_hex("00ff7a"), [0x00, 0xff, 0x7a]);
        assert_eq!(decode_hex("zz01"), [0x01]);
        assert!(decode_hex("abc").is_empty(), "odd length");
        // 含一个双字节字符：共四个字节，但无法按两个字节切开
        assert!(decode_hex("a\u{e9}b").is_empty());
        assert!(decode_hex("\u{e9}\u{e9}").is_empty());
    }

    #[test]
    fn usernames_are_trimmed_and_given_once() {
        assert_eq!(distinct_usernames(&[" a ", "b", "a", ""]), ["a", "b"]);
        assert!(distinct_usernames(&[" ", ""]).is_empty());
    }
}
