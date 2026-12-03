//! 会话列表：`session.db` 的 `SessionTable`，每个会话一行。

use std::cell::RefCell;

use anyhow::Result;
use rusqlite::Row;
use serde_json::Value;

use crate::anomaly::Anomaly;
use crate::cell::{number_at, opt_text_at, position, text_at, text_or_number_at};
use crate::db::Account;
use crate::schema::{missing_columns, SESSION_TABLE};

/// 读会话表的语句，最新的在前。
const SESSIONS: &str = "select * from SessionTable order by sort_timestamp desc";

/// `SessionTable` 的一行中要用的各列。
///
/// 没有这一列，或者这一格是 `NULL` 时，文字为空，数为 0；[`Option`] 的字段为 `None`。数存成文字时读作它写的整数，
/// 存成小数时取整数部分，其他内容当作没有。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Session {
    /// 会话的用户名（wxid、`…@chatroom`、`gh_…` 等）；这一格是数时为空。
    pub username: String,
    /// `type` 列。
    pub kind: i64,
    /// 未读数。
    pub unread_count: i64,
    /// 会话列表显示的最后一条消息；这一列没有声明类型，存成数时为它的十进制写法。
    pub summary: String,
    /// 最后一条消息的时间（秒）。
    pub last_timestamp: Option<i64>,
    /// 列表排序所依据的时间（秒）：置顶和取消置顶时微信也改它。
    pub sort_timestamp: i64,
    /// 最后一条消息的类型。
    pub last_msg_type: i64,
    /// 群聊中最后一条消息的发送者；可以是空文字。
    pub last_msg_sender: Option<String>,
    /// 群聊中最后一条消息的发送者的名字；可以是空文字。
    pub last_sender_display_name: Option<String>,
}

impl Session {
    /// 读列名为 `names` 的结果中一行的函数。
    fn reader(names: &[&str]) -> impl Fn(&Row<'_>) -> rusqlite::Result<Self> {
        let at = |name| position(names, name);
        let (username, kind, summary) = (at("username"), at("type"), at("summary"));
        let (unread_count, last_msg_type) = (at("unread_count"), at("last_msg_type"));
        let (last_timestamp, sort_timestamp) = (at("last_timestamp"), at("sort_timestamp"));
        let last_msg_sender = at("last_msg_sender");
        let last_sender_display_name = at("last_sender_display_name");
        move |row| {
            Ok(Self {
                username: text_at(row, username)?,
                kind: number_at(row, kind)?.unwrap_or(0),
                unread_count: number_at(row, unread_count)?.unwrap_or(0),
                summary: text_or_number_at(row, summary)?,
                last_timestamp: number_at(row, last_timestamp)?,
                sort_timestamp: number_at(row, sort_timestamp)?.unwrap_or(0),
                last_msg_type: number_at(row, last_msg_type)?.unwrap_or(0),
                last_msg_sender: opt_text_at(row, last_msg_sender)?,
                last_sender_display_name: opt_text_at(row, last_sender_display_name)?,
            })
        }
    }
}

impl Account {
    /// `SessionTable` 的各行，最新的在前。
    ///
    /// # Errors
    ///
    /// `session.db` 无法读取（打开、解密或查询失败）。
    pub fn sessions(&self) -> Result<Vec<Session>> {
        self.query_as(&self.session_db(), SESSIONS, &[], Session::reader)
    }

    /// 同 [`sessions`](Self::sessions)；有会话时，[`SESSION_TABLE`] 中会话表缺的列（读作空值，查询不会失败）
    /// 另外交给观察者。给要用全部的列的读取用：只要用户名和时间的读取缺了其他列也不受影响。
    ///
    /// # Errors
    ///
    /// 同 [`sessions`](Self::sessions)。
    pub fn sessions_reporting_gaps(&self) -> Result<Vec<Session>> {
        let missing = RefCell::new(Vec::new());
        let sessions = self.query_as(&self.session_db(), SESSIONS, &[], |names| {
            missing.replace(missing_columns(&SESSION_TABLE, names.iter().copied()));
            Session::reader(names)
        })?;
        if !sessions.is_empty() {
            for column in missing.into_inner() {
                self.observe(Anomaly::MissingColumn(SESSION_TABLE.name, column));
            }
        }
        Ok(sessions)
    }

    /// `SessionTable` 的各行，最新的在前，保持微信保存的原样：每行是以列名为键的 JSON 对象，
    /// 列和列的先后随微信的版本而不同。
    ///
    /// # Errors
    ///
    /// 同 [`sessions`](Self::sessions)。
    pub fn raw_sessions(&self) -> Result<Vec<Value>> {
        self.query(&self.session_db(), SESSIONS, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, TestDir};

    /// 各列按列名读取，列的先后不限；没有的列和 `NULL` 当作没有，`last_timestamp` 和两个发送者的列区分没有和空的。
    #[test]
    fn rows_are_read_by_the_names_of_their_columns() {
        let root = TestDir::new("weflow-session-columns");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.db_from(
            "session/session.db",
            "create table SessionTable(last_timestamp integer, summary, unread_count integer, username text primary key,
                 sort_timestamp integer, last_msg_sender text, last_sender_display_name text);
             insert into SessionTable values
                 (0, 'hi', 2, 'wxid_bob', 30, '', null), (null, null, null, 'wxid_amy', 20, null, 'Amy'),
                 (9, 7, '4', null, null, 'wxid_x', '');",
        );
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let bob = Session {
            username: "wxid_bob".to_string(),
            unread_count: 2,
            summary: "hi".to_string(),
            last_timestamp: Some(0),
            sort_timestamp: 30,
            last_msg_sender: Some(String::new()),
            ..Session::default()
        };
        let amy = Session {
            username: "wxid_amy".to_string(),
            sort_timestamp: 20,
            last_sender_display_name: Some("Amy".to_string()),
            ..Session::default()
        };
        let unnamed = Session {
            unread_count: 4,
            summary: "7".to_string(),
            last_timestamp: Some(9),
            last_msg_sender: Some("wxid_x".to_string()),
            last_sender_display_name: Some(String::new()),
            ..Session::default()
        };
        let sessions = acct.sessions().unwrap();
        assert_eq!(sessions, [bob, amy, unnamed]);
        assert_eq!(acct.sessions_reporting_gaps().unwrap(), sessions);
        assert_eq!(
            acct.raw_sessions().unwrap()[1].to_string(),
            r#"{"last_timestamp":null,"summary":null,"unread_count":null,"username":"wxid_amy","sort_timestamp":20,"last_msg_sender":null,"last_sender_display_name":"Amy"}"#
        );
    }
}
