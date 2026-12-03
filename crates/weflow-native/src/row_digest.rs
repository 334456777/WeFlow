//! 游标读出的消息行的摘要：探针用它核对几种游标读出的消息相同，包括读取的列不同的游标（#1592）。

use sha2::{Digest, Sha256};

use crate::msg_row::MsgRow;

/// 按顺序加入的行的条数和摘要（SHA-256）：少一行、顺序不同或内容不同，结果就不同。
///
/// 只算 [`Columns::All`](crate::msg_row::Columns::All) 和
/// [`Columns::NoSource`](crate::msg_row::Columns::NoSource) 都读的内容，两种游标读出的同样的行结果相同。
#[derive(Clone, Debug, Default)]
pub struct RowDigest {
    rows: usize,
    hash: Sha256,
}

impl RowDigest {
    /// 加入 `row`，排在已加入的行之后。
    pub fn add(&mut self, row: &MsgRow) {
        // 列出每一项：`MsgRow` 加了一项时，在这里决定它算不算
        let MsgRow {
            local_id,
            server_id,
            local_type,
            sort_seq,
            create_time,
            status,
            sender,
            is_send,
            content,
            source: _,
            packed_info,
            shard,
            // 读了 `source` 的行，`source` 读不出来时它也为真
            unreadable: _,
        } = row;
        self.rows += 1;
        self.hash.update(format!(
            "{:?}",
            (
                local_id,
                server_id,
                local_type,
                sort_seq,
                create_time,
                status,
                sender,
                is_send,
                content,
                packed_info,
                shard,
            )
        ));
    }

    /// 加入的行的条数，和摘要的小写十六进制。
    #[must_use]
    pub fn finish(self) -> (usize, String) {
        (self.rows, crate::db::hex(&self.hash.finalize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Account;
    use crate::fixture::{Fixture, MsgSpec, TestDir, T0};
    use crate::msg::{MessageCursor, Order};
    use crate::msg_row::Columns;

    const SESSION: &str = "wxid_bob";

    fn digest(rows: &[MsgRow]) -> (usize, String) {
        let mut digest = RowDigest::default();
        for row in rows {
            digest.add(row);
        }
        digest.finish()
    }

    fn every_row(cursor: MessageCursor<'_>) -> Vec<MsgRow> {
        cursor
            .into_batches()
            .flat_map(|batch| batch.unwrap())
            .collect()
    }

    fn exact(account: &Account, begin: i32, end: i32) -> Vec<MsgRow> {
        let cursor = account
            .open_message_cursor(SESSION, 2, Order::OldestFirst, begin, end, Columns::All)
            .unwrap();
        every_row(cursor)
    }

    fn export(account: &Account, begin: i32, end: i32) -> Vec<MsgRow> {
        every_row(account.open_export_cursor(SESSION, 2, begin, end).unwrap())
    }

    /// 两个分片的会话：`source` 有的为空、有的不为空，内容有的压缩，有一条的 `sort_seq` 与时间不符。
    fn account(tag: &str) -> (TestDir, Account) {
        let root = TestDir::new(&format!("weflow-row-digest-{tag}"));
        let f = Fixture::new(&root, "wxid_me_ab12");
        f.message_shard(
            0,
            &[(
                SESSION,
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "hello"),
                    MsgSpec::text(2, "wxid_me", T0 + 1, "with source")
                        .with_source("<msgsource/>")
                        .with_packed_info(&[0, 1, 0xff]),
                    MsgSpec::text(3, "wxid_bob", T0 + 2, "compressed").compressed(),
                ],
            )],
        );
        f.message_shard(
            1,
            &[(
                SESSION,
                vec![
                    MsgSpec::text(1, "wxid_bob", T0 + 100, "off the rule")
                        .with_sort_seq((T0 + 50) * 1000),
                    MsgSpec::text(2, "", T0 + 200, "no sender"),
                ],
            )],
        );
        let account = Account::new(f.db_storage(), &f.key_hex()).unwrap();
        (root, account)
    }

    /// 精确游标读 `source`，导出游标不读：读出的同样的消息摘要相同，有没有时间范围都是。
    #[test]
    fn cursors_with_and_without_the_source_have_the_same_digest() {
        let (_dir, account) = account("columns");
        let all = exact(&account, 0, 0);
        assert!(all.iter().all(|row| row.source.is_some()));
        assert_eq!(digest(&all).0, 5);
        let at = i32::try_from(T0 + 100).unwrap();
        for (begin, end) in [(0, 0), (at, at)] {
            let exported = export(&account, begin, end);
            assert!(exported.iter().all(|row| row.source.is_none()));
            let range = exact(&account, begin, end);
            assert!(!range.is_empty());
            assert_eq!(digest(&exported), digest(&range), "range {begin}..{end}");
        }
    }

    /// 按发送者的游标与从导出游标的行里挑出的这些发送者（和没有发送者）的消息摘要相同。
    #[test]
    fn a_cursor_of_senders_has_the_digest_of_their_rows() {
        let (_dir, account) = account("senders");
        let mut want = export(&account, 0, 0);
        want.retain(|row| matches!(row.sender.as_deref(), None | Some("wxid_bob")));
        let cursor = account
            .open_message_cursor_for_senders(
                SESSION,
                2,
                Order::OldestFirst,
                (0, 0),
                Columns::All,
                (&|name| name == "wxid_bob", false),
            )
            .unwrap();
        assert_eq!(digest(&every_row(cursor)), digest(&want));
    }

    /// `source` 解压不出来时，只有读它的行标记 `unreadable`。
    #[test]
    fn an_unreadable_source_does_not_change_the_digest() {
        let row = MsgRow {
            content: "x".into(),
            ..Default::default()
        };
        let with_source = MsgRow {
            source: Some("?".into()),
            unreadable: true,
            ..row.clone()
        };
        assert_eq!(digest(&[row]), digest(&[with_source]));
    }

    /// 少一行、换了顺序、重复一行，以及 `source` 之外任何一项内容不同，摘要都不同。
    #[test]
    fn missing_reordered_or_changed_rows_have_another_digest() {
        let (_dir, account) = account("changed");
        let rows = export(&account, 0, 0);
        let want = digest(&rows);
        for missing in 0..rows.len() {
            let mut fewer = rows.clone();
            fewer.remove(missing);
            assert_ne!(digest(&fewer).1, want.1, "row {missing} is missing");
        }
        for first in 1..rows.len() {
            let mut reordered = rows.clone();
            reordered.swap(first - 1, first);
            assert_ne!(digest(&reordered).1, want.1, "row {first} comes earlier");
        }
        let mut repeated = rows.clone();
        repeated.push(rows[0].clone());
        assert_ne!(digest(&repeated).1, want.1);

        type Change = fn(&mut MsgRow);
        let changes: [(&str, Change); 11] = [
            ("local_id", |row| row.local_id += 1),
            ("server_id", |row| row.server_id = None),
            ("local_type", |row| row.local_type = 3),
            ("sort_seq", |row| row.sort_seq = None),
            ("create_time", |row| row.create_time = Some(T0 - 1)),
            ("status", |row| row.status = Some(9)),
            ("sender", |row| row.sender = Some("wxid_eve".into())),
            ("is_send", |row| row.is_send = !row.is_send),
            ("content", |row| row.content.push('!')),
            ("packed_info", |row| row.packed_info = Some(vec![7])),
            ("shard", |row| row.shard += 1),
        ];
        for (field, change) in changes {
            let mut changed = rows.clone();
            change(&mut changed[1]);
            assert_ne!(digest(&changed).1, want.1, "{field} differs");
        }
    }
}
