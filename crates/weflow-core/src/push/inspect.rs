//! 查看一个会话：读取新消息，挑出要推送的消息和撤回提示，放进推送事件。

use std::collections::HashSet;

use serde_json::Value;
use weflow_native::msg::Readable;
use weflow_native::msg_row::MsgRow;

use super::{
    extract_revoked_message_id, is_revoke_system_message, revokes_since, Baseline, PushEngine,
    PushResult, Session, Step, Visit, WIDEST_REVOKE_SCAN_LIMIT,
};
use crate::chat_msg::ChatMessage;
use crate::error::AppResult;
use crate::message::kind::SYSTEM_ROW;

/// 读新消息时从基线时间往前多读的秒数，覆盖时间戳的边界。
const LOOKBACK_SECONDS: i64 = 2;
/// 有基线的会话一次读取的新消息条数。
pub(super) const NEW_MESSAGES_READ: i32 = 1_000;
/// 没有基线的会话（推送开始后才出现的会话）读取的最新消息条数。
const NEW_SESSION_READ: usize = 200;
/// 没有基线的会话最多推送的条数：对方发的最新消息，条数与未读数相同。
const NEW_SESSION_PUSH_LIMIT: i64 = 100;

/// 有基线的会话读新消息的起点：基线时间 `baseline` 往前 [`LOOKBACK_SECONDS`]。
pub(super) fn read_since(baseline: i64) -> i64 {
    // 消息游标的起点是 32 位的
    (baseline.max(0) - LOOKBACK_SECONDS).clamp(0, i64::from(i32::MAX))
}

/// 查看会话时它所处的阶段，决定与基线同一秒的消息怎样处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// 没有基线：会话在推送开始后才出现，只推送对方发的最新几条未读消息。
    New,
    /// 有基线，引擎还没读过这个会话（推送开始时读不出来，或者没有列出）：分不清与基线同一秒的消息是不是新的，
    /// 按未读数的配额推送。
    Unprimed,
    /// 有基线，推送开始时或之后读过：还没见过的消息都是新消息，不论它的时间。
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

    /// 没有基线的会话跳过了一些消息库时的阶段：读到的最新几条不一定是未读的，从上一次读到会话列表的时间 `listed` 起算，
    /// 那之前它没有新消息。不与未读数的增量 `arrived` 比较：未读的可能在跳过的库里。
    fn of_part(listed: i64, arrived: i64) -> Self {
        Self {
            stage: Stage::Unprimed,
            prev_ts: listed.max(0),
            arrived,
            expected_incoming: 0,
        }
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
        if let Some(orig) =
            extract_revoked_message_id(m).and_then(|id| PushEngine::find_revoked_in(fetched, &id))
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
    /// 推送开始时读一遍 `sessions` 各自最后的消息，以后不推送它们：每一轮都会读到的最后几秒的消息，
    /// 以及扫描会读到的撤回提示（#1620）。读不出来的会话给出警告，之后按 [`Stage::Unprimed`] 处理。
    /// `now` 是推送开始的时间（Unix 秒）。
    pub(super) fn note_existing(&mut self, sessions: &[Session], now: i64) {
        for session in sessions {
            let id = &session.username;
            let baseline = self.baseline.get(id).copied();
            let Some(baseline) = baseline else { continue };
            if !Self::should_scan_message_backed(Some(&baseline), session) {
                continue;
            }
            match self.existing_rows(id, baseline.last_timestamp, None) {
                Ok(existing) => {
                    self.failures.read(Step::Messages, id);
                    let messages = self.messages_of(id, existing.found);
                    self.note_revokes(id, &messages);
                    self.mark_seen(id, &messages);
                    self.note_lacking_at_start(id, &existing.skipped, now);
                }
                Err(e) => self.warn_of_chat(Step::Messages, id, &e),
            }
        }
    }

    /// 会话 `session_id` 中不晚于基线时间 `baseline` 的、之后还会读到的消息：[`read_since`] 起的全部，
    /// 以及 [`revokes_since`] 起的系统消息。晚于基线的是读取会话列表之后到的，不算已有的。
    /// 给出 `only` 时只读这个分片号的消息库。
    ///
    /// # Errors
    ///
    /// 同 [`Self::rows_where`]。
    pub(super) fn existing_rows(
        &self,
        session_id: &str,
        baseline: i64,
        only: Option<u32>,
    ) -> AppResult<Readable<Vec<MsgRow>>> {
        let last = read_since(baseline);
        let condition =
            format!("m.create_time <= {baseline} AND (m.create_time >= {last} OR {SYSTEM_ROW})");
        let since = revokes_since(baseline);
        let limit = WIDEST_REVOKE_SCAN_LIMIT;
        self.rows_where(session_id, since, &condition, limit, only)
    }

    /// 记下会话 `session_id` 的 `messages` 中的撤回提示，以后不推送它们，也不推送它们撤回的、之后才到的消息。
    pub(super) fn note_revokes<'m>(
        &mut self,
        session_id: &str,
        messages: impl IntoIterator<Item = &'m ChatMessage>,
    ) {
        for m in messages {
            let key = m.message_key.trim();
            if key.is_empty() || !is_revoke_system_message(m) {
                continue;
            }
            self.known_revokes.remember(session_id, key, m.create_time);
            let revoked_id = extract_revoked_message_id(m);
            self.remember_revoked_tokens(session_id, None, revoked_id.as_deref(), m);
        }
    }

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
        let Readable {
            found: mut fetched,
            skipped,
        } = self.fetch_new_messages(&session.username, &inspection)?;
        if inspection.stage == Stage::New && !skipped.is_empty() {
            inspection = Inspection::of_part(visit.round.listed, visit.arrived);
        }
        if fetched.len() >= usize::try_from(NEW_MESSAGES_READ).unwrap_or(usize::MAX) {
            // 读满了：未读的还有在后面的，读到的条数不能与未读数的增量比较；下一轮接着往后读
            inspection.expected_incoming = 0;
        }
        let since = read_since(inspection.prev_ts);
        let missed = self.catch_up(&session.username, &skipped, since)?;
        fetched.splice(0..0, missed);
        self.note_lacking(&session.username, &skipped, inspection.prev_ts);
        self.failures.read(Step::Messages, &session.username);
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
        if inspection.stage != Stage::Primed {
            // 其余的撤回提示是会话以前的
            let picked: HashSet<&str> = batch.iter().map(|m| m.message_key.as_str()).collect();
            let past = fetched.iter();
            let past = past.filter(|m| !picked.contains(m.message_key.as_str()));
            self.note_revokes(&session.username, past);
        }
        Ok(PushResult {
            max_fetched_timestamp: max_fetched.max(max_pushed),
            retry,
        })
    }

    /// 这一轮读的消息：有基线时读 [`read_since`] 之后的，没有基线时读最新的 [`NEW_SESSION_READ`] 条；
    /// 缺少要用的表或列的消息库跳过。
    ///
    /// # Errors
    ///
    /// 读不出来时返回数据库层的错误。
    fn fetch_new_messages(
        &self,
        session_id: &str,
        inspection: &Inspection,
    ) -> AppResult<Readable<Vec<ChatMessage>>> {
        if inspection.stage == Stage::New {
            // 它的历史都早于推送开始，只有未读的消息算新消息；账号自己发消息会清零未读数，
            // 所以未读的就是对方发的最新几条（#1229）
            self.hub.latest_messages(session_id, NEW_SESSION_READ)
        } else {
            self.hub.new_messages(
                session_id,
                read_since(inspection.prev_ts),
                NEW_MESSAGES_READ,
            )
        }
    }

    /// 挑出 `session` 的 `fetched` 中要推送的消息。
    fn pick<'m>(
        &self,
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
                continue;
            }
            if m.is_send != 1 && inspection.counts_as_incoming(m.create_time) {
                picked.observed_incoming += 1;
            }
            match self.classify(session, inspection, m, key) {
                Pick::Candidate => picked.candidates.push(m),
                Pick::SameSecond => picked.same_second.push(m),
                Pick::Skip => {}
            }
        }
        picked
    }

    /// 按消息的时间、是否见过（`seen`）和这次撤回是否处理过（`known_revokes`）决定怎样处理 `session` 中键为 `key`
    /// 的消息 `m`。
    fn classify(
        &self,
        session: &Session,
        inspection: &Inspection,
        m: &ChatMessage,
        key: &str,
    ) -> Pick {
        let (id, at) = (&session.username, m.create_time);
        let known = if is_revoke_system_message(m) {
            // 账号自己撤回的由 `build_revoke_payload` 认出；提示的 `is_send` 看不出是谁撤回的
            self.known_revokes.knows(id, key, at)
        } else {
            self.seen.knows(id, key, at) || m.is_send == 1
        };
        let unprimed = inspection.stage == Stage::Unprimed;
        if known || (unprimed && m.create_time < inspection.prev_ts) {
            return Pick::Skip;
        }
        if unprimed && m.create_time == inspection.prev_ts {
            return Pick::SameSecond;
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
            if !revoke
                && (suppressed.contains(&key)
                    || self.is_recently_revoked_original(&session.username, m))
            {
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

    /// 会话过滤（[`Self::filter_allows`]）允许时推送消息 `m` 的事件 `payload`：放进 `out`，`m` 是撤回提示时记下推送过，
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
        if is_revoke_system_message(m) {
            self.known_revokes
                .remember(session_id, m.message_key.trim(), m.create_time);
        }
        self.bump_baseline(session_id, m);
        true
    }

    /// 记下 `fetched` 中的消息（不论推送了没有）都见过、会话 `session_id` 查看过（之后按 [`Stage::Primed`] 处理）。
    pub(super) fn mark_seen(&mut self, session_id: &str, fetched: &[ChatMessage]) {
        for m in fetched {
            let k = m.message_key.trim();
            if !k.is_empty() {
                self.seen.remember(session_id, k, m.create_time);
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
        let now = visit.round.now;
        let revokes = match self.recent_revoke_messages(&session.username, since, now) {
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
            let key = m.message_key.trim();
            let known = self
                .known_revokes
                .knows(&session.username, key, m.create_time);
            if key.is_empty() || !is_revoke_system_message(m) || known {
                continue;
            }
            let Some(payload) = self.build_revoke_payload(session, m, &merged, visit) else {
                continue;
            };
            if self.emit(&session.username, m, payload, out) {
                max_pushed = max_pushed.max(m.create_time);
            }
        }
        max_pushed
    }
}
