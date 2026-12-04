//! 会话跳过的消息库（缺少要用的表或列，#1643）：其余的库照常推送。读得到之后，推送它被跳过期间到的消息，
//! 不推送之前就有的。

use std::collections::{BTreeSet, HashMap};

use weflow_native::msg::shard_name;
use weflow_native::msg_row::MsgRow;

use super::inspect::NEW_MESSAGES_READ;
use super::{PushEngine, SessionList};
use crate::chat_msg::ChatMessage;
use crate::error::AppResult;

/// 各会话跳过的消息库（分片号），以及其中的消息到什么时候（Unix 秒）为止不是新的。
#[derive(Debug, Default)]
pub(super) struct Lacking(HashMap<String, HashMap<u32, i64>>);

impl Lacking {
    /// 会话 `session` 里之前跳过、不在 `skipped` 中的库，按分片号升序，各带其中的消息到什么时候为止不是新的。
    fn returned(&self, session: &str, skipped: &BTreeSet<u32>) -> Vec<(u32, i64)> {
        let lacking = self.0.get(session).into_iter().flatten();
        let mut returned: Vec<(u32, i64)> = lacking
            .filter(|(shard, _)| !skipped.contains(shard))
            .map(|(&shard, &until)| (shard, until))
            .collect();
        returned.sort_unstable();
        returned
    }

    /// 会话 `session` 的库 `shard` 读到了 `rest` 为止，`None` 为读完了。
    fn read(&mut self, session: &str, shard: u32, rest: Option<i64>) {
        let Some(shards) = self.0.get_mut(session) else {
            return;
        };
        match rest {
            Some(until) => shards.insert(shard, until),
            None => shards.remove(&shard),
        };
        if shards.is_empty() {
            self.0.remove(session);
        }
    }

    /// 没有跳过的库。
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl PushEngine {
    /// 记下会话 `session_id` 跳过了 `skipped` 中的库。之前没有跳过的，到 `until` 或引擎读过的它的最后一条为止，
    /// 其中的消息不是新的。
    pub(super) fn note_lacking(&mut self, session_id: &str, skipped: &BTreeSet<u32>, until: i64) {
        for &shard in skipped {
            let shards = self.lacking.0.entry(session_id.to_string()).or_default();
            let seen = &self.seen;
            shards.entry(shard).or_insert_with(|| {
                let of_shard = format!("{}:", shard_name(shard));
                let read = seen.latest(session_id, |key| key.starts_with(&of_shard));
                read.map_or(until, |read| until.max(read))
            });
        }
    }

    /// 推送开始（`now`）时，会话 `session_id` 跳过了 `skipped` 中的库：其中已有的消息不是新的。
    pub(super) fn note_lacking_at_start(
        &mut self,
        session_id: &str,
        skipped: &BTreeSet<u32>,
        now: i64,
    ) {
        if skipped.is_empty() {
            return;
        }
        let Some(baseline) = self.baseline.get_mut(session_id) else {
            return;
        };
        if SessionList::times_from_messages(session_id) {
            // 跳过的库里可能还有比列出的最后时间更晚的消息
            baseline.last_timestamp = baseline.last_timestamp.max(now);
        }
        let until = baseline.last_timestamp;
        self.note_lacking(session_id, skipped, until);
    }

    /// 会话 `session_id` 里之前跳过、这一轮读得到了的库（`skipped` 是这一轮跳过的）：记下其中原来就有的消息，
    /// 以后不推送；返回跳过期间到的、早于 `before`（这一轮读新消息的起点）的消息，从旧到新：
    /// 其余的库有新消息时基线往前走了，读新消息时读不到它们。
    ///
    /// # Errors
    ///
    /// 读不出来时返回数据库层的错误，下一轮再补。
    pub(super) fn catch_up(
        &mut self,
        session_id: &str,
        skipped: &BTreeSet<u32>,
        before: i64,
    ) -> AppResult<Vec<ChatMessage>> {
        let limit = usize::try_from(NEW_MESSAGES_READ).unwrap_or(usize::MAX);
        let mut missed = Vec::new();
        // 读到的库，以及没有读完的读到了什么时候
        let mut read: Vec<(u32, Option<i64>)> = Vec::new();
        for (shard, until) in self.lacking.returned(session_id, skipped) {
            // 仍然缺的库在这里一准备语句就失败，别的库不读，所以每一轮都看一遍也不费什么
            let existing = self.existing_rows(session_id, until, Some(shard))?;
            if existing.skipped.contains(&shard) {
                // 读新消息时没有跳过它，只是因为那个范围里没有它的消息
                continue;
            }
            let condition = format!("m.create_time > {until} AND m.create_time < {before}");
            let after = self.rows_where(session_id, until, &condition, limit, Some(shard))?;
            if after.skipped.contains(&shard) {
                continue;
            }
            let existing = self.messages_of(session_id, existing.found);
            self.note_revokes(session_id, &existing);
            self.mark_seen(session_id, &existing);
            let mut rows = after.found;
            let full = rows.len() >= limit;
            let last = rows.iter().filter_map(|r| r.create_time).max();
            let rest = last.filter(|_| full).map(|last| {
                // 最后一秒的可能没有读全，下一轮一起读；全是同一秒的除外
                let earlier = rows.iter().any(|r| r.create_time < Some(last));
                last - i64::from(earlier)
            });
            if rest.is_some() {
                rows.retain(|r| r.create_time <= rest);
            }
            missed.extend(rows);
            read.push((shard, rest));
        }
        for (shard, rest) in read {
            self.lacking.read(session_id, shard, rest);
        }
        missed.sort_by(MsgRow::oldest_first);
        Ok(self.messages_of(session_id, missed))
    }
}
