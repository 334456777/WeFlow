//! WeFlow 读取的表和其中要用的列（#1532），以及账号的数据库缺少了其中哪些。
//!
//! 微信改了表结构后，缺了列的读取要么失败，要么把这一列当作空值读出。
//! [`Account::schema_gaps`] 按这里的清单找出缺少的表和列（`weflow db check`），
//! `missing_columns` 在 `select *` 的结果里找出缺少的列。
//! 结果只有清单里的名字：会话的消息表写作 `Msg_*`，不写由用户名得出的真实表名。

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::Connection;

use crate::db::Account;

/// 一张 WeFlow 读取的表在哪里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `db_storage` 下的这个数据库（如 `session/session.db`）中的表。
    File(&'static str),
    /// 每个有会话消息表的消息库（`message_<n>.db`、`biz_message_<n>.db`）中的表。
    EachMessageDb,
    /// 每个消息库中各会话的消息表 `Msg_<md5>`。
    MessageTables,
}

/// 一张 WeFlow 读取的表和它要用的列。
#[derive(Clone, Copy, Debug)]
pub struct KnownTable {
    /// 表名；会话的消息表写作 `Msg_*`。
    pub name: &'static str,
    /// 表在哪里。
    pub place: Place,
    /// WeFlow 要用的列。
    pub columns: &'static [&'static str],
}

/// 会话的消息表中读取消息要用的列（见 [`MsgRow`](crate::msg_row::MsgRow)）：发送者由 `real_sender_id` 在
/// `Name2Id` 中查出。
pub const MESSAGE_COLUMNS: &[&str] = &[
    "local_id",
    "server_id",
    "local_type",
    "sort_seq",
    "real_sender_id",
    "create_time",
    "status",
    "source",
    "message_content",
    "compress_content",
    "packed_info_data",
];

/// 会话的消息表。
pub const MESSAGE_TABLES: KnownTable = KnownTable {
    name: "Msg_*",
    place: Place::MessageTables,
    columns: MESSAGE_COLUMNS,
};

/// 消息库中由行号查发送者用户名的表。
pub const NAME2ID: KnownTable = KnownTable {
    name: "Name2Id",
    place: Place::EachMessageDb,
    columns: &["user_name"],
};

/// 会话列表。
pub const SESSION_TABLE: KnownTable = KnownTable {
    name: "SessionTable",
    place: Place::File("session/session.db"),
    columns: &[
        "username",
        "type",
        "unread_count",
        "summary",
        "last_timestamp",
        "sort_timestamp",
        "last_msg_type",
    ],
};

/// 联系人。
pub const CONTACT: KnownTable = KnownTable {
    name: "contact",
    place: Place::File("contact/contact.db"),
    columns: &[
        "id",
        "username",
        "local_type",
        "alias",
        "remark",
        "nick_name",
        "quan_pin",
        "big_head_url",
        "small_head_url",
        "flag",
        "chat_room_notify",
        "description",
        "extra_buffer",
        "encrypt_username",
    ],
};

/// 群。
pub const CHAT_ROOM: KnownTable = KnownTable {
    name: "chat_room",
    place: Place::File("contact/contact.db"),
    columns: &["id", "username", "owner", "ext_buffer"],
};

/// 群的成员。
pub const CHATROOM_MEMBER: KnownTable = KnownTable {
    name: "chatroom_member",
    place: Place::File("contact/contact.db"),
    columns: &["room_id", "member_id"],
};

/// [`Account::schema_gaps`] 检查的表，按检查的顺序。
pub const KNOWN_TABLES: &[KnownTable] = &[
    MESSAGE_TABLES,
    NAME2ID,
    SESSION_TABLE,
    CONTACT,
    CHAT_ROOM,
    CHATROOM_MEMBER,
];

/// 缺少的一张表或一列。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaGap {
    /// 表名，取自 [`KnownTable::name`]。
    pub table: &'static str,
    /// 缺少的列；为 `None` 时整张表都不在。
    pub column: Option<&'static str>,
    /// 缺这一项的表的个数：会话的消息表和每个消息库中的表可能有许多张。
    pub tables: u64,
}

/// 表 `table` 的列名（小写）；没有这张表时为 `None`。
pub(crate) fn columns_of(conn: &Connection, table: &str) -> Result<Option<HashSet<String>>> {
    let mut stmt = conn.prepare("select name from pragma_table_info(?1)")?;
    let names = stmt
        .query_map([table], |r| r.get::<_, String>(0))?
        .map(|name| name.map(|n| n.to_ascii_lowercase()))
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    Ok((!names.is_empty()).then_some(names))
}

/// 一个消息库中每张会话消息表的列名（小写），不带表名。
fn message_table_columns(conn: &Connection) -> Result<Vec<HashSet<String>>> {
    let mut stmt = conn.prepare(
        "select m.name, p.name from sqlite_master m join pragma_table_info(m.name) p \
         where m.type = 'table' and m.name like 'Msg\\_%' escape '\\'",
    )?;
    let mut tables: HashMap<String, HashSet<String>> = HashMap::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let (table, column): (String, String) = (row.get(0)?, row.get(1)?);
        tables
            .entry(table)
            .or_default()
            .insert(column.to_ascii_lowercase());
    }
    Ok(tables.into_values().collect())
}

/// 把一张表（列名为 `columns`，没有这张表时为 `None`）缺的项计入 `gaps`。
fn tally(gaps: &mut Vec<SchemaGap>, known: &KnownTable, columns: Option<&HashSet<String>>) {
    let missing: Vec<Option<&'static str>> = match columns {
        None => vec![None],
        Some(have) => known
            .columns
            .iter()
            .filter(|c| !have.contains(**c))
            .map(|c| Some(*c))
            .collect(),
    };
    for column in missing {
        match gaps
            .iter_mut()
            .find(|g| g.table == known.name && g.column == column)
        {
            Some(gap) => gap.tables += 1,
            None => gaps.push(SchemaGap {
                table: known.name,
                column,
                tables: 1,
            }),
        }
    }
}

/// 缺少的项在 [`KNOWN_TABLES`] 中的位置：先按表，同一张表里整张表缺少的在前，其余按列的顺序。
fn gap_order(gap: &SchemaGap) -> (usize, usize) {
    let table = KNOWN_TABLES.iter().position(|k| k.name == gap.table);
    let column = gap.column.map_or(0, |c| {
        table
            .and_then(|t| KNOWN_TABLES[t].columns.iter().position(|k| *k == c))
            .map_or(usize::MAX, |i| i + 1)
    });
    (table.unwrap_or(usize::MAX), column)
}

impl Account {
    /// [`KNOWN_TABLES`] 中账号的数据库缺少的表和列，按清单的顺序；什么都不缺时为空。
    /// 不存在的数据库文件（如没有 `contact.db`）不检查；[`Place::EachMessageDb`] 的表只为读会话的消息表而用，
    /// 只在有会话消息表的消息库里检查（账号没有公众号消息时，`biz_message_0.db` 里两者都没有，#1726）。
    ///
    /// # Errors
    ///
    /// 列不出消息库，或者某个要检查的数据库无法打开、解密或读出表结构。
    pub fn schema_gaps(&self) -> Result<Vec<SchemaGap>> {
        let mut gaps = Vec::new();
        let shards = self.message_dbs()?;
        let message_tables = shards
            .iter()
            .map(|db| self.with_db(db, message_table_columns))
            .collect::<Result<Vec<_>>>()?;
        for known in KNOWN_TABLES {
            match known.place {
                Place::File(rel) => {
                    let Some(path) = self.existing_db(rel)? else {
                        continue;
                    };
                    let columns = self.with_db(&path, |c| columns_of(c, known.name))?;
                    tally(&mut gaps, known, columns.as_ref());
                }
                Place::EachMessageDb => {
                    for (db, tables) in shards.iter().zip(&message_tables) {
                        if tables.is_empty() {
                            continue;
                        }
                        let columns = self.with_db(db, |c| columns_of(c, known.name))?;
                        tally(&mut gaps, known, columns.as_ref());
                    }
                }
                Place::MessageTables => {
                    for columns in message_tables.iter().flatten() {
                        tally(&mut gaps, known, Some(columns));
                    }
                }
            }
        }
        gaps.sort_by_key(gap_order);
        Ok(gaps)
    }
}

/// `table` 中不在 `names`（查询结果的列名，不分大小写）里的列。
pub(crate) fn missing_columns<'n>(
    table: &KnownTable,
    names: impl Iterator<Item = &'n str> + Clone,
) -> Vec<&'static str> {
    table
        .columns
        .iter()
        .filter(|c| !names.clone().any(|n| n.eq_ignore_ascii_case(c)))
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, MsgSpec, SessionSpec, TestDir, T0};

    /// 消息表要用的列就是读消息时选出的那些列，再加上查发送者用的 `real_sender_id`。
    #[test]
    fn the_message_columns_are_those_a_row_is_read_from() {
        let selected = crate::msg_row::MsgRow::columns(crate::msg_row::Columns::All);
        for column in MESSAGE_COLUMNS {
            assert!(
                *column == "real_sender_id" || selected.contains(&format!("m.{column}")),
                "{column} is not read"
            );
        }
        for part in selected.split(',').map(str::trim) {
            if let Some(column) = part.strip_prefix("m.") {
                assert!(MESSAGE_COLUMNS.contains(&column), "{column} is not listed");
            }
        }
    }

    #[test]
    fn a_complete_account_lacks_nothing() {
        let root = TestDir::new("weflow-schema-complete");
        let f = Fixture::standard(&root);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        assert_eq!(acct.schema_gaps().unwrap(), Vec::new());
    }

    /// 缺列的消息表按列计数，不论它在哪个分片；缺列的表名不出现在结果里。
    #[test]
    fn missing_columns_and_tables_are_counted_by_name() {
        let root = TestDir::new("weflow-schema-gaps");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            ..Default::default()
        }]);
        let spec = |text| vec![MsgSpec::text(1, "wxid_bob", T0, text)];
        f.message_shard(0, &[("wxid_bob", spec("a"))]);
        f.message_shard_lacking(
            1,
            &[("wxid_bob", spec("b")), ("wxid_carol", spec("c"))],
            &["status", "packed_info_data"],
        );
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let gaps = acct.schema_gaps().unwrap();
        let gap = |table, column, tables| SchemaGap {
            table,
            column,
            tables,
        };
        assert_eq!(
            gaps,
            [
                gap("Msg_*", Some("status"), 2),
                gap("Msg_*", Some("packed_info_data"), 2),
            ]
        );
    }

    /// 没有会话消息表的消息库（账号没有公众号消息时的 `biz_message_0.db`）用不到 `Name2Id`，缺了它不算缺少；
    /// 有会话消息表的库缺了它仍算（#1726）。
    #[test]
    fn only_a_message_db_with_message_tables_needs_name2id() {
        let root = TestDir::new("weflow-schema-name2id");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            ..Default::default()
        }]);
        let spec = |text| vec![MsgSpec::text(1, "wxid_bob", T0, text)];
        f.message_shard(0, &[("wxid_bob", spec("a"))]);
        f.biz_message_db_lacking(0, &[], &["Name2Id"]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        assert_eq!(acct.schema_gaps().unwrap(), Vec::new());

        f.message_shard_lacking(1, &[("wxid_carol", spec("c"))], &["Name2Id"]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        assert_eq!(
            acct.schema_gaps().unwrap(),
            [SchemaGap {
                table: "Name2Id",
                column: None,
                tables: 1,
            }]
        );
    }

    #[test]
    fn a_result_lacks_the_columns_it_has_no_name_for() {
        let names = ["username", "TYPE", "summary"];
        assert_eq!(
            missing_columns(&SESSION_TABLE, names.into_iter()),
            [
                "unread_count",
                "last_timestamp",
                "sort_timestamp",
                "last_msg_type"
            ]
        );
    }
}
