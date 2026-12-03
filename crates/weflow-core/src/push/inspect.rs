//! 查看一个会话：读取新消息，挑出要推送的消息和撤回提示，放进推送事件。

use std::collections::HashSet;

use serde_json::Value;

use super::{
    extract_revoked_message_id, is_revoke_system_message, Baseline, PushEngine, PushResult,
    Session, Step, Visit,
};
use crate::chat_msg::ChatMessage;
use crate::error::AppResult;
use crate::read_failures::or_absent;

/// 读新消息时从基线时间往前多读的秒数，覆盖时间戳的边界。
const LOOKBACK_SECONDS: i64 = 2;
/// 有基线的会话一次读取的新消息条数。
const NEW_MESSAGES_READ: i32 = 1_000;
/// 没有基线的会话（推送开始后才出现的会话）读取的最新消息条数。
const NEW_SESSION_READ: usize = 200;
/// 没有基线的会话最多推送的条数：对方发的最新消息，条数与未读数相同。
const NEW_SESSION_PUSH_LIMIT: i64 = 100;

/// 查看会话时它所处的阶段，决定与基线同一秒的消息怎样处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// 没有基线：会话在推送开始后才出现，只推送对方发的最新几条未读消息。
    New,
    /// 有基线，引擎还没查看过这个会话：分不清与基线同一秒的消息是不是新的，按未读数的配额推送。
    Unprimed,
    /// 有基线，查看过：与基线同一秒、还没见过的消息也是新消息。
    Primed,
}

/// 查看一个会话时，由上一次的基线和未读数的增量得出的阶段、读取的起点和未读数的配额。
#[derive(Clone, Copy, Debug)]
struct Inspection {
    stage: Stage,
    /// 上一次基线的时间，不小于 0；没有基线时为 0。
    prev_ts: i64,
    /// 未读数从基线起增加的条数（[`Visit::arrived`]），没有基线时从 0 起。
    arrived: i64,
    /// 有基线时同 `arrived`，即这一轮应该读到的对方新消息数；没有基线时为 0。
    expected_incoming: i64,
}

impl Inspection {
    /// 查看一个会话时的阶段和配额：`previous` 是上一次的基线，`arrived` 是未读数从那时起增加的条数，
    /// `primed` 为引擎是否查看过这个会话。
    fn new(previous: Option<&Baseline>, arrived: i64, primed: bool) -> Self {
        let Some(previous) = previous else {
            return Self {
                stage: Stage::New,
                prev_ts: 0,
                arrived,
                expected_incoming: 0,
            };
        };
        Self {
            stage: if primed {
                Stage::Primed
            } else {
                Stage::Unprimed
            },
            prev_ts: previous.last_timestamp.max(0),
            arrived,
            expected_incoming: arrived,
        }
    }

    /// 有基线时读新消息的起点：基线时间往前 [`LOOKBACK_SECONDS`]。
    fn since(&self) -> i64 {
        (self.prev_ts - LOOKBACK_SECONDS).max(0)
    }

    /// 没有基线时要推送的消息的键：`fetched` 中对方发的最新几条，条数与未读数（`arrived`）相同，
    /// 最多 [`NEW_SESSION_PUSH_LIMIT`] 条；有基线时为空。
    fn unread_keys<'m>(&self, fetched: &'m [ChatMessage]) -> HashSet<&'m str> {
        if self.stage != Stage::New {
            return HashSet::new();
        }
        let take = usize::try_from(self.arrived.min(NEW_SESSION_PUSH_LIMIT)).unwrap_or(0);
        fetched
            .iter()
            .rev()
            .filter(|m| m.is_send != 1)
            .map(|m| m.message_key.trim())
            .filter(|k| !k.is_empty())
            .take(take)
            .collect()
    }

    /// 时间为 `create_time` 的对方消息是否算作这一轮读到的新消息，用来与未读数的增量比较。
    fn counts_as_incoming(&self, create_time: i64) -> bool {
        match self.stage {
            Stage::New => true,
            Stage::Unprimed => create_time > self.prev_ts,
            Stage::Primed => create_time >= self.prev_ts,
        }
    }

    /// 时间为 `create_time` 的候选是否占用未读数的配额：引擎还没查看过会话时，只有基线之后的才占用。
    fn takes_quota(&self, create_time: i64) -> bool {
        self.stage != Stage::Unprimed || create_time > self.prev_ts
    }

    /// 读到 `observed_incoming` 条对方的新消息时是否要下一轮再查：比未读数的增量少。
    fn retry(&self, observed_incoming: i64) -> bool {
        self.expected_incoming > 0 && observed_incoming < self.expected_incoming
    }
}

/// 一条读到的消息怎样处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    /// 推送。
    Candidate,
    /// 与基线同一秒的对方消息，在未读数的配额内推送。
    SameSecond,
    /// 不推送，记为见过。
    Seen,
    /// 不推送。
    Skip,
}

/// 从一批读到的消息中挑出的推送候选。
#[derive(Debug, Default)]
struct Picked<'m> {
    /// [`Pick::Candidate`] 的消息，按读到的顺序。
    candidates: Vec<&'m ChatMessage>,
    /// [`Pick::SameSecond`] 的消息，按读到的顺序。
    same_second: Vec<&'m ChatMessage>,
    /// 读到的对方新消息数（[`Inspection::counts_as_incoming`]）。
    observed_incoming: i64,
}

impl<'m> Picked<'m> {
    /// 要推送的一批消息：配额内的同一秒的消息（其中最后几条）在前，其余候选在后。
    /// 配额只在引擎还没查看过会话时有，是未读数的增量减去占用配额的候选数。
    fn into_batch(self, inspection: &Inspection) -> Vec<&'m ChatMessage> {
        let future_incoming = crate::num::count_i64(
            self.candidates
                .iter()
                .filter(|m| inspection.takes_quota(m.create_time))
                .count(),
        );
        let allowance = if inspection.stage == Stage::Unprimed {
            usize::try_from(inspection.expected_incoming - future_incoming).unwrap_or(0)
        } else {
            0
        };
        let selected_same: Vec<&ChatMessage> = if allowance > 0 {
            self.same_second
                .iter()
                .rev()
                .take(allowance)
                .rev()
                .copied()
                .collect()
        } else {
            Vec::new()
        };
        selected_same.into_iter().chain(self.candidates).collect()
    }
}

/// `batch` 中被同一批里的撤回提示撤回的普通消息的键，这些消息不推送；被撤回的消息在 `fetched` 中找。
fn revoked_in_batch(batch: &[&ChatMessage], fetched: &[ChatMessage]) -> HashSet<String> {
    let push_keys: HashSet<&str> = batch
        .iter()
        .map(|m| m.message_key.trim())
        .filter(|k| !k.is_empty())
        .collect();
    let mut suppressed: HashSet<String> = HashSet::new();
    for m in batch {
        if !is_revoke_system_message(m) {
            continue;
        }
        if let Some(orig) = extract_revoked_message_id(m)
            .and_then(|id| PushEngine::find_revoked_in(fetched, m, &id))
        {
            let k = orig.message_key.trim();
            if !k.is_empty() && push_keys.contains(k) {
                suppressed.insert(k.to_string());
            }
        }
    }
    suppressed
}

/// `fetched` 和扫描到的撤回提示 `revokes` 合在一起，键相同的只留第一条，用来找被撤回的消息。
fn merge_by_key(fetched: &[ChatMessage], revokes: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut merged: Vec<ChatMessage> = Vec::new();
    let mut keys = HashSet::new();
    for m in fetched.iter().chain(revokes.iter()) {
        let k = m.message_key.trim().to_string();
        if !k.is_empty() && !keys.insert(k) {
            continue;
        }
        merged.push(m.clone());
    }
    merged
}

impl PushEngine {
    /// 读取会话的新消息，把要推送的事件放进 `out`。有基线时读基线时间（往前多读 [`LOOKBACK_SECONDS`]）之后的消息；
    /// 没有基线时只推送对方发的最新几条未读消息。`visit` 要扫描时另外扫描最近的撤回提示；没读出来的撤回记在其中。
    ///
    /// # Errors
    ///
    /// 读不出新消息时返回数据库层的错误，这时什么也没有推送。
    pub(super) fn push_session_messages(
        &mut self,
        session: &Session,
        previous: Option<&Baseline>,
        visit: &mut Visit,
        out: &mut Vec<Value>,
    ) -> AppResult<PushResult> {
        let primed = self.seen_primed.contains(&session.username);
        let mut inspection = Inspection::new(previous, visit.arrived, primed);
        let fetched = self.fetch_new_messages(&session.username, &inspection)?;
        self.failures.read(Step::Messages, &session.username);
        if fetched.len() >= usize::try_from(NEW_MESSAGES_READ).unwrap_or(usize::MAX) {
            // 读满了：未读的还有在后面的，读到的条数不能与未读数的增量比较；下一轮接着往后读
            inspection.expected_incoming = 0;
        }
        if fetched.is_empty() && visit.scan_since.is_none() {
            return Ok(PushResult {
                max_fetched_timestamp: inspection.prev_ts,
                retry: inspection.retry(0),
            });
        }
        let max_fetched = fetched
            .iter()
            .map(|m| m.create_time)
            .filter(|t| *t > inspection.prev_ts)
            .max()
            .unwrap_or(inspection.prev_ts);
        let picked = self.pick(session, &inspection, &fetched);
        let retry = inspection.retry(picked.observed_incoming);
        let batch = picked.into_batch(&inspection);
        self.push_batch(session, &batch, &fetched, visit, out);
        self.mark_seen(&session.username, &fetched);
        let max_pushed = match visit.scan_since {
            Some(since) => self.push_recent_revokes(session, since, &fetched, visit, out),
            None => 0,
        };
        Ok(PushResult {
            max_fetched_timestamp: max_fetched.max(max_pushed),
            retry,
        })
    }

    /// 这一轮读的消息：有基线时读 [`Inspection::since`] 之后的，没有基线时读最新的 [`NEW_SESSION_READ`] 条；
    /// 账号没有要读的表或列时为空。
    ///
    /// # Errors
    ///
    /// 读不出来时返回数据库层的错误。
    fn fetch_new_messages(
        &self,
        session_id: &str,
        inspection: &Inspection,
    ) -> AppResult<Vec<ChatMessage>> {
        or_absent(if inspection.stage == Stage::New {
            // 它的历史都早于推送开始，只有未读的消息算新消息；账号自己发消息会清零未读数，
            // 所以未读的就是对方发的最新几条（#1229）
            self.hub.chat_latest_messages(session_id, NEW_SESSION_READ)
        } else {
            self.hub
                .chat_new_messages(session_id, inspection.since(), NEW_MESSAGES_READ)
        })
    }

    /// 挑出 `session` 的 `fetched` 中要推送的消息，同时记下不推送、以后也不用再看的消息（[`Pick::Seen`]）。
    fn pick<'m>(
        &mut self,
        session: &Session,
        inspection: &Inspection,
        fetched: &'m [ChatMessage],
    ) -> Picked<'m> {
        let unread_keys = inspection.unread_keys(fetched);
        let mut picked = Picked::default();
        for m in fetched {
            let key = m.message_key.trim();
            if key.is_empty() {
                continue;
            }
            if inspection.stage == Stage::New && !unread_keys.contains(key) {
                self.seen.remember(&session.username, key);
                continue;
            }
            if m.is_send != 1 && inspection.counts_as_incoming(m.create_time) {
                picked.observed_incoming += 1;
            }
            match self.classify(session, inspection, m, key) {
                Pick::Candidate => picked.candidates.push(m),
                Pick::SameSecond => picked.same_second.push(m),
                Pick::Seen => self.seen.remember(&session.username, key),
                Pick::Skip => {}
            }
        }
        picked
    }

    /// 按消息的时间、是否见过（`seen`）和是否推送过（`recent`）决定怎样处理 `session` 中键为 `key` 的消息 `m`。
    fn classify(
        &self,
        session: &Session,
        inspection: &Inspection,
        m: &ChatMessage,
        key: &str,
    ) -> Pick {
        let seen = self.seen.has(&session.username, key);
        let recent = self.recent.has(&session.username, key);
        let revoke = is_revoke_system_message(m);
        let unprimed = inspection.stage == Stage::Unprimed;
        if unprimed && m.create_time < inspection.prev_ts {
            return if revoke && !recent {
                Pick::Candidate
            } else {
                Pick::Seen
            };
        }
        if seen || recent {
            return if seen && !recent && revoke {
                Pick::Candidate
            } else {
                Pick::Skip
            };
        }
        if m.is_send == 1 {
            return Pick::Skip;
        }
        if unprimed && m.create_time == inspection.prev_ts {
            return if revoke {
                Pick::Candidate
            } else {
                Pick::SameSecond
            };
        }
        Pick::Candidate
    }

    /// 推送 `batch` 中的消息，撤回提示推送为撤回。被同一批里的撤回提示撤回的、最近被撤回的普通消息不推送；
    /// 被撤回的消息在 `fetched` 中找。
    fn push_batch(
        &mut self,
        session: &Session,
        batch: &[&ChatMessage],
        fetched: &[ChatMessage],
        visit: &mut Visit,
        out: &mut Vec<Value>,
    ) {
        let suppressed = revoked_in_batch(batch, fetched);
        for &m in batch {
            let key = m.message_key.trim().to_string();
            if key.is_empty() {
                continue;
            }
            let revoke = is_revoke_system_message(m);
            if !revoke && suppressed.contains(&key) {
                self.recent.remember(&session.username, &key);
                continue;
            }
            if !revoke && self.is_recently_revoked_original(&session.username, m) {
                self.recent.remember(&session.username, &key);
                self.seen.remember(&session.username, &key);
                continue;
            }
            let payload = if revoke {
                self.build_revoke_payload(session, m, fetched, visit)
            } else {
                self.build_payload(session, m)
            };
            let Some(payload) = payload else { continue };
            self.emit(&session.username, m, payload, out);
        }
    }

    /// 会话过滤（[`Self::filter_allows`]）允许时推送消息 `m` 的事件 `payload`：放进 `out`，记下推送过 `m`，
    /// 把会话 `session_id` 的基线推进到它的时间。返回是否推送了。
    fn emit(
        &mut self,
        session_id: &str,
        m: &ChatMessage,
        payload: Value,
        out: &mut Vec<Value>,
    ) -> bool {
        if !self.filter_allows(payload["sessionId"].as_str().unwrap_or("")) {
            return false;
        }
        out.push(payload);
        self.recent.remember(session_id, m.message_key.trim());
        self.bump_baseline(session_id, m);
        true
    }

    /// 记下 `fetched` 中的消息都见过、会话 `session_id` 查看过（之后按 [`Stage::Primed`] 处理）。
    fn mark_seen(&mut self, session_id: &str, fetched: &[ChatMessage]) {
        for m in fetched {
            let k = m.message_key.trim();
            if !k.is_empty() {
                self.seen.remember(session_id, k);
            }
        }
        if !session_id.is_empty() {
            self.seen_primed.insert(session_id.to_string());
        }
    }

    /// 扫描 `since` 之后的撤回提示，推送其中还没推送过的，返回推送的最晚时间（没有推送时为 0）；
    /// 被撤回的消息在 `fetched` 和扫描到的消息中找。读不出来时留到之后再扫描。
    fn push_recent_revokes(
        &mut self,
        session: &Session,
        since: i64,
        fetched: &[ChatMessage],
        visit: &mut Visit,
        out: &mut Vec<Value>,
    ) -> i64 {
        let revokes = match self.recent_revoke_messages(&session.username, since) {
            Ok(revokes) => revokes,
            Err(e) => {
                self.warn_of_chat(Step::Revokes, &session.username, &e);
                visit.leave_revokes(since);
                return 0;
            }
        };
        self.failures.read(Step::Revokes, &session.username);
        if revokes.is_empty() {
            return 0;
        }
        let merged = merge_by_key(fetched, &revokes);
        let mut max_pushed = 0i64;
        for m in &revokes {
            let key = m.message_key.trim().to_string();
            let pushed = self.recent.has(&session.username, &key);
            if key.is_empty() || !is_revoke_system_message(m) || pushed {
                continue;
            }
            let Some(payload) = self.build_revoke_payload(session, m, &merged, visit) else {
                continue;
            };
            if self.emit(&session.username, m, payload, out) {
                self.seen.remember(&session.username, &key);
                max_pushed = max_pushed.max(m.create_time);
            }
        }
        max_pushed
    }
}
