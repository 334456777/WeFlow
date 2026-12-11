//! 未识别项（#1532）：`db check` 扫描整个账号，以及聊天窗口读到的消息在 hub 的登记处登记。

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use weflow_native::msg::MsgTable;
use weflow_native::wcdb::Wcdb;

use super::ServiceHub;
use crate::chat_msg::ChatMessage;
use crate::contract::DbCheck;
use crate::error::{AppError, AppResult};
use crate::message::kind::Unlisted;
use crate::message::xml::MsgXml;
use crate::unrecognized::{Announce, Unrecognized};

/// `db check` 同时读取消息表的线程数的上限。
const MAX_WORKERS: usize = 4;

/// `db check` 的读取线程共用的东西。
struct Scan<'a> {
    wcdb: &'a Wcdb,
    tables: &'a [MsgTable],
    /// 下一张要读的表在 `tables` 中的位置。
    next: AtomicUsize,
    /// 读完的表数。
    done: AtomicUsize,
    /// 读过的消息条数。
    messages: AtomicU64,
    /// 有线程读取失败：其余的线程不再领取新的表。
    failed: AtomicBool,
    found: &'a Unrecognized,
}

impl ServiceHub {
    /// 扫描整个账号（`db check`）：检查已知的表是否缺少要用的列，再读过每一条消息，按 `local_type` 和 app 消息的
    /// `<type>` 对照已知的类型，列出不认识的和读不出的；已知的类型不出现在结果里。
    /// 认不出、但不列为未识别项的消息总是列在 `unreported` 里，由调用方决定是否给出。
    /// 结果另外并入 [`unrecognized`](Self::unrecognized)，不打 stderr 的那一行。
    /// 回答里没有报告，由 [`report`](crate::unrecognized::report::report) 另外生成。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误；某个数据库无法打开、解密或读取时返回数据库层的错误。
    pub fn db_check(&self) -> AppResult<DbCheck> {
        let found = Arc::new(Unrecognized::new(Announce::Quiet));
        let mut wcdb = self.open_wcdb()?;
        wcdb.set_anomaly_observer(Unrecognized::observer(&found))
            .map_err(AppError::from_native)?;
        for gap in wcdb.schema_gaps().map_err(AppError::from_native)? {
            found.note_gap(&gap);
        }
        let mut tables: Vec<MsgTable> = wcdb
            .message_tables_by_name()
            .map_err(AppError::from_native)?
            .into_values()
            .flatten()
            .collect();
        // 同一个数据库的表挨在一起读
        tables.sort_by(|a, b| (&a.db, &a.table).cmp(&(&b.db, &b.table)));
        let workers = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(MAX_WORKERS)
            .min(tables.len());
        wcdb.set_read_connections(workers);
        let scan = Scan {
            wcdb: &wcdb,
            tables: &tables,
            next: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            messages: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            found: &found,
        };
        self.emit_progress("check", "scanning messages", 0, tables.len());
        std::thread::scope(|s| {
            let readers: Vec<_> = (0..workers)
                .map(|_| s.spawn(|| self.check_tables(&scan)))
                .collect();
            readers.into_iter().try_for_each(|reader| {
                reader
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
        })?;
        let checked = DbCheck {
            tables: u64::try_from(tables.len()).unwrap_or(u64::MAX),
            messages: scan.messages.load(Ordering::Relaxed),
            items: found.snapshot(),
            unreported: found.unreported(),
            report: None,
        };
        self.unrecognized().absorb(&found);
        Ok(checked)
    }

    /// `db check` 的一个读取线程：不断领取、读完一张消息表，直到没有剩下的表或者有线程失败。
    fn check_tables(&self, scan: &Scan<'_>) -> AppResult<()> {
        while !scan.failed.load(Ordering::Relaxed) {
            let Some(t) = scan.tables.get(scan.next.fetch_add(1, Ordering::Relaxed)) else {
                break;
            };
            // 这张表登记的项和消息条数；`each_message` 从头重读时清零
            let empty = || (Unrecognized::new(Announce::Quiet), 0u64);
            let tally = RefCell::new(empty());
            let read = scan.wcdb.each_message(
                t,
                || *tally.borrow_mut() = empty(),
                |row| {
                    let (found, messages) = &mut *tally.borrow_mut();
                    found.note_message(row.local_type, &MsgXml::new(&row.content));
                    *messages += 1;
                },
            );
            if let Err(e) = read {
                scan.failed.store(true, Ordering::Relaxed);
                return Err(AppError::from_native(e));
            }
            let (found, messages) = tally.into_inner();
            scan.found.absorb(&found);
            scan.messages.fetch_add(messages, Ordering::Relaxed);
            let done = scan.done.fetch_add(1, Ordering::Relaxed) + 1;
            self.emit_progress("check", "scanning messages", done, scan.tables.len());
        }
        Ok(())
    }

    /// 在 [`unrecognized`](Self::unrecognized) 登记读到的聊天消息中没有认出来的，返回没有认出来的是什么。
    pub(super) fn note_chat_message(&self, message: &ChatMessage) -> Option<Unlisted> {
        self.unrecognized
            .note_message(message.local_type, &MsgXml::new(&message.raw_content))
    }
}
