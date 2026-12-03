//! 读取账号时遇到的、与读取的代码预期不同的数据（[`Anomaly`]，#1532），交给账号句柄的观察者
//! （[`Account::set_anomaly_observer`]）。

use std::path::Path;
use std::sync::Arc;

use crate::db::Account;
use crate::schema::{KnownTable, Place, KNOWN_TABLES};

/// 一处与预期不同的数据，只说明是哪一种，不含数据本身。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anomaly {
    /// 查询用到的表不存在；表名取自 [`KNOWN_TABLES`]。
    MissingTable(&'static str),
    /// 查询用到的列不存在：（表名，列名），取自 [`KNOWN_TABLES`]。
    MissingColumn(&'static str, &'static str),
    /// 消息的一个单元格以 zstd 帧开头，却解压不出来，按原样的字节读成文字。
    CompressedContent,
    /// 消息的一个整数列中存了其他类型的值，读作缺失。
    OddCell,
}

/// 收到每一处 [`Anomaly`] 的函数。在读取的线程上、占着数据库连接时调用，不能再读这个账号的数据库。
pub type AnomalyObserver = Arc<dyn Fn(Anomaly) + Send + Sync>;

/// SQLite 报告缺少列、缺少表时错误信息的开头，后面是它的名字。
const NO_COLUMN: &str = "no such column: ";
const NO_TABLE: &str = "no such table: ";

/// `error` 是否因为要读的数据库文件、表或列不存在：账号里没有这些数据，与读不出来不同（#1534）。
/// 表和列的缺少另外登记为 [`Anomaly`]。
pub fn is_missing(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let absent = cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
        let message = cause.to_string();
        absent || message.contains(NO_TABLE) || message.contains(NO_COLUMN)
    })
}

/// `read` 的结果；账号里没有要读的数据（[`is_missing`]）时为默认值，其他失败照样是错误（#1534）。
pub(crate) fn or_absent<T: Default>(read: anyhow::Result<T>) -> anyhow::Result<T> {
    match read {
        Err(e) if is_missing(&e) => Ok(T::default()),
        read => read,
    }
}

/// `message`（SQLite 的错误信息）中 `prefix` 之后的名字，去掉 `m.` 这样的表别名。
fn name_after<'m>(message: &'m str, prefix: &str) -> Option<&'m str> {
    let rest = message.split_once(prefix)?.1;
    let name = rest
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.')))
        .next()?;
    name.rsplit('.').next().filter(|n| !n.is_empty())
}

impl Account {
    /// 以后读取时遇到的每一处 [`Anomaly`] 都交给 `observer`。
    pub fn set_anomaly_observer(&mut self, observer: AnomalyObserver) {
        self.anomaly_observer = Some(observer);
    }

    /// 把 `anomaly` 交给观察者。
    pub(crate) fn observe(&self, anomaly: Anomaly) {
        if let Some(observer) = &self.anomaly_observer {
            observer(anomaly);
        }
    }

    /// 在 `path` 上的查询失败：是因为缺少 [`KNOWN_TABLES`] 中的表或列时交给观察者，其他原因不管。
    pub(crate) fn observe_failure(&self, path: &Path, error: &anyhow::Error) {
        if self.anomaly_observer.is_none() {
            return;
        }
        let here = || KNOWN_TABLES.iter().filter(|known| self.holds(path, known));
        for cause in error.chain() {
            let message = cause.to_string();
            if let Some(name) = name_after(&message, NO_COLUMN) {
                let found = here().find_map(|known| {
                    let column = known
                        .columns
                        .iter()
                        .find(|c| c.eq_ignore_ascii_case(name))?;
                    Some((known.name, *column))
                });
                if let Some((table, column)) = found {
                    return self.observe(Anomaly::MissingColumn(table, column));
                }
            }
            if let Some(name) = name_after(&message, NO_TABLE) {
                if let Some(known) = here().find(|k| k.name.eq_ignore_ascii_case(name)) {
                    return self.observe(Anomaly::MissingTable(known.name));
                }
            }
        }
    }

    /// `path` 处的数据库里是否应当有 `known`。
    fn holds(&self, path: &Path, known: &KnownTable) -> bool {
        match known.place {
            Place::File(rel) => path == self.db_path(rel),
            Place::EachMessageDb | Place::MessageTables => self
                .message_dbs()
                .is_ok_and(|dbs| dbs.iter().any(|db| db == path)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{Fixture, MsgSpec, SessionSpec, TestDir, T0};
    use std::sync::Mutex;

    /// 观察 `f` 的账号，运行 `read`，返回其间遇到的情况。
    fn observed(f: &Fixture, read: impl FnOnce(&Account)) -> Vec<Anomaly> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let into = seen.clone();
        acct.set_anomaly_observer(Arc::new(move |a| into.lock().unwrap().push(a)));
        read(&acct);
        drop(acct);
        Arc::into_inner(seen).unwrap().into_inner().unwrap()
    }

    #[test]
    fn content_that_does_not_inflate_is_observed() {
        let root = TestDir::new("weflow-anomaly-inflate");
        let f = Fixture::new(&root, "wxid_me_ab12");
        let corrupt = [0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x01, 0x02, 0x03];
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "").with_raw_content(&corrupt),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, "whole").compressed(),
                ],
            )],
        );
        let seen = observed(&f, |acct| {
            assert_eq!(acct.messages("wxid_bob", 0, 0).unwrap().len(), 2);
        });
        assert_eq!(seen, [Anomaly::CompressedContent]);
    }

    /// 查询缺少要用的列或表时失败，同时交给观察者；别的失败（SQL 有误）和清单之外的名字不交。
    #[test]
    fn a_query_that_lacks_a_known_column_or_table_is_observed() {
        let root = TestDir::new("weflow-anomaly-columns");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            ..Default::default()
        }]);
        let msgs = vec![MsgSpec::text(1, "wxid_bob", T0, "a")];
        f.message_shard_lacking(0, &[("wxid_bob", msgs)], &["status"]);
        let seen = observed(&f, |acct| {
            assert!(acct.messages("wxid_bob", 0, 0).is_err());
            let session = acct.session_db();
            for sql in [
                "select wxid_secret from SessionTable",
                "select 1 from wxid_secret",
                "select",
            ] {
                assert!(acct.query(&session, sql, &[]).is_err(), "{sql}");
            }
            assert!(acct
                .query(&session, "select * from sessiontable", &[])
                .is_ok());
        });
        assert_eq!(seen, [Anomaly::MissingColumn("Msg_*", "status")]);

        let root = TestDir::new("weflow-anomaly-tables");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.sns_db(&[]);
        std::fs::copy(
            f.db_storage().join("sns/sns.db"),
            f.db_storage().join("session/session.db"),
        )
        .unwrap();
        let seen = observed(&f, |acct| assert!(acct.sessions().is_err()));
        assert_eq!(seen, [Anomaly::MissingTable("SessionTable")]);
    }

    /// `select *` 读联系人时，缺的列读作空值、查询不失败，每次读取各交一次。
    #[test]
    fn a_contact_column_that_reads_as_empty_is_observed() {
        let root = TestDir::new("weflow-anomaly-contact");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.contact_db_from(
            "create table contact(id integer, username text, local_type integer, alias text, remark text, \
             nick_name text, quan_pin text, big_head_url text, small_head_url text, flag integer, \
             chat_room_notify integer, extra_buffer blob, encrypt_username text);
             insert into contact(username, nick_name) values ('wxid_bob', 'Bob'), ('wxid_eve', 'Eve');",
        );
        let seen = observed(&f, |acct| {
            assert_eq!(acct.contacts().unwrap().len(), 2);
        });
        assert_eq!(seen, [Anomaly::MissingColumn("contact", "description")]);
    }

    /// 文件、表、列不存在是缺少数据；读不出来（密钥不对、页损坏）和 SQL 有误不是。
    #[test]
    fn absent_data_is_told_from_data_that_cannot_be_read() {
        let root = TestDir::new("weflow-anomaly-missing");
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            ..Default::default()
        }]);
        let acct = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        let session = acct.session_db();
        let failure = |sql: &str| acct.query(&session, sql, &[]).unwrap_err();
        assert!(is_missing(&acct.contacts().unwrap_err()));
        assert!(is_missing(&failure("select * from SnsTimeLine")));
        assert!(is_missing(&failure("select absent from SessionTable")));
        assert!(!is_missing(&failure("select")));
        let other = Account::new(f.db_storage(), &"00".repeat(32)).unwrap();
        assert!(!is_missing(&other.sessions().unwrap_err()));
        let mut bytes = std::fs::read(&session).unwrap();
        for page in bytes.chunks_mut(crate::sqlcipher::PAGE_SIZE).skip(1) {
            page[100] ^= 0xff;
        }
        std::fs::write(&session, bytes).unwrap();
        assert!(!is_missing(&acct.sessions().unwrap_err()));
    }

    #[test]
    fn the_name_in_the_error_is_without_its_alias() {
        assert_eq!(
            name_after("no such column: m.status in x", NO_COLUMN),
            Some("status")
        );
        assert_eq!(
            name_after("bad: no such table: SessionTable", NO_TABLE),
            Some("SessionTable")
        );
        assert_eq!(name_after("no such column: ", NO_COLUMN), None);
        assert_eq!(name_after("syntax error", NO_COLUMN), None);
    }
}
