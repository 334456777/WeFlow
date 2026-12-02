//! 查看一个会话：读取新消息，挑出要推送的消息和撤回提示，放进推送事件。

use std::collections::HashSet;

use serde_json::Value;

use super::{
    extract_revoked_message_id, is_revoke_system_message, Baseline, PushEngine, PushResult, Session,
};
use crate::chat_msg::ChatMessage;

/// 读新消息时从基线时间往前多读的秒数，覆盖时间戳的边界。
const LOOKBACK_SECONDS: i64 = 2;
/// 没有基线的会话（推送开始后才出现的会话）读取的最新消息条数。
const NEW_SESSION_READ: usize = 200;
/// 没有基线的会话最多推送的条数：对方发的最新消息，条数与未读数相同。
const NEW_SESSION_PUSH_LIMIT: i64 = 100;

impl PushEngine {
    /// 读取会话的新消息，把要推送的事件放进 `out`。有基线时读基线时间（往前多读 [`LOOKBACK_SECONDS`]）之后的消息；
    /// 没有基线时只推送对方发的最新几条未读消息。`scan_recent_revokes` 时另外扫描最近的撤回提示。
    pub(super) fn push_session_messages(
        &mut self,
        session: &Session,
        previous: Option<&Baseline>,
        scan_recent_revokes: bool,
        out: &mut Vec<Value>,
    ) -> PushResult {
        let prev_ts = previous.map_or(0, |p| p.last_timestamp.max(0));
        let prev_unread = previous.map_or(0, |p| p.unread_count.max(0));
        let current_unread = session.unread_count.max(0);
        let expected_incoming = if previous.is_some() {
            (current_unread - prev_unread).max(0)
        } else {
            0
        };
        let since = if previous.is_some() {
            (prev_ts - LOOKBACK_SECONDS).max(0)
        } else {
            0
        };
        let fetched: Vec<ChatMessage> = if previous.is_some() {
            self.hub
                .chat_new_messages(&session.username, since, 1000)
                .unwrap_or_default()
        } else {
            // 它的历史都早于推送开始，只有未读的消息算新消息；账号自己发消息会清零未读数，
            // 所以未读的就是对方发的最新几条（#1229）
            self.hub
                .chat_latest_messages(&session.username, NEW_SESSION_READ)
                .unwrap_or_default()
        };
        let unread_keys: HashSet<&str> = if previous.is_none() {
            let take = usize::try_from(current_unread.min(NEW_SESSION_PUSH_LIMIT)).unwrap_or(0);
            fetched
                .iter()
                .rev()
                .filter(|m| m.is_send != 1)
                .map(|m| m.message_key.trim())
                .filter(|k| !k.is_empty())
                .take(take)
                .collect()
        } else {
            HashSet::new()
        };
        if fetched.is_empty() && !scan_recent_revokes {
            return PushResult {
                max_fetched_timestamp: prev_ts,
                retry: expected_incoming > 0,
            };
        }
        let session_id = session.username.clone();
        let max_fetched = fetched
            .iter()
            .map(|m| m.create_time)
            .filter(|t| *t > prev_ts)
            .max()
            .unwrap_or(prev_ts);
        let seen_primed = self.seen_primed.contains(&session_id);
        let mut same_ts_incoming: Vec<&ChatMessage> = Vec::new();
        let mut candidates: Vec<&ChatMessage> = Vec::new();
        let mut observed_incoming = 0i64;

        for m in &fetched {
            let key = m.message_key.trim();
            if key.is_empty() {
                continue;
            }
            let create_time = m.create_time;
            let seen = Self::is_fresh(&self.seen, key);
            let recent = Self::is_fresh(&self.recent, key);
            let revoke = is_revoke_system_message(m);
            if previous.is_none() && !unread_keys.contains(key) {
                Self::remember(&mut self.seen, key);
                continue;
            }
            if m.is_send != 1
                && (previous.is_none()
                    || create_time > prev_ts
                    || (seen_primed && create_time == prev_ts))
            {
                observed_incoming += 1;
            }
            if previous.is_some() && !seen_primed && create_time < prev_ts {
                if revoke && !recent {
                    candidates.push(m);
                    continue;
                }
                Self::remember(&mut self.seen, key);
                continue;
            }
            if seen || recent {
                if seen && !recent && revoke {
                    candidates.push(m);
                }
                continue;
            }
            if m.is_send == 1 {
                continue;
            }
            if previous.is_some() && !seen_primed && create_time == prev_ts {
                if revoke {
                    candidates.push(m);
                } else {
                    same_ts_incoming.push(m);
                }
                continue;
            }
            candidates.push(m);
        }

        let future_incoming = crate::num::count_i64(
            candidates
                .iter()
                .filter(|m| previous.is_none() || m.create_time > prev_ts || seen_primed)
                .count(),
        );
        let allowance = if previous.is_some() && !seen_primed {
            usize::try_from(expected_incoming - future_incoming).unwrap_or(0)
        } else {
            0
        };
        let selected_same: Vec<&ChatMessage> = if allowance > 0 {
            same_ts_incoming
                .iter()
                .rev()
                .take(allowance)
                .rev()
                .copied()
                .collect()
        } else {
            Vec::new()
        };
        let to_push: Vec<&ChatMessage> = selected_same.into_iter().chain(candidates).collect();

        // 撤回提示也在这一批中的普通消息不推送
        let push_keys: HashSet<&str> = to_push
            .iter()
            .map(|m| m.message_key.trim())
            .filter(|k| !k.is_empty())
            .collect();
        let mut suppressed: HashSet<String> = HashSet::new();
        for m in &to_push {
            if !is_revoke_system_message(m) {
                continue;
            }
            if let Some(orig) =
                extract_revoked_message_id(m).and_then(|id| Self::find_revoked_in(&fetched, m, &id))
            {
                let k = orig.message_key.trim();
                if !k.is_empty() && push_keys.contains(k) {
                    suppressed.insert(k.to_string());
                }
            }
        }
        for m in to_push {
            let key = m.message_key.trim().to_string();
            if key.is_empty() {
                continue;
            }
            let revoke = is_revoke_system_message(m);
            if !revoke && suppressed.contains(&key) {
                Self::remember(&mut self.recent, &key);
                continue;
            }
            if !revoke && self.is_recently_revoked_original(&session.username, m) {
                Self::remember(&mut self.recent, &key);
                Self::remember(&mut self.seen, &key);
                continue;
            }
            let payload = if revoke {
                self.build_revoke_payload(session, m, &fetched)
            } else {
                self.build_payload(session, m)
            };
            let Some(payload) = payload else { continue };
            if !self.filter_allows(payload["sessionId"].as_str().unwrap_or("")) {
                continue;
            }
            out.push(payload);
            Self::remember(&mut self.recent, &key);
            self.bump_baseline(&session.username, m);
        }
        for m in &fetched {
            let k = m.message_key.trim();
            if !k.is_empty() {
                Self::remember(&mut self.seen, k);
            }
        }
        if !session_id.is_empty() {
            self.seen_primed.insert(session_id.clone());
        }

        let mut max_pushed = 0i64;
        if scan_recent_revokes {
            let since = self.recent_revoke_scan_since(session, previous);
            let revokes = self.recent_revoke_messages(&session_id, since);
            if !revokes.is_empty() {
                let mut merged: Vec<ChatMessage> = Vec::new();
                let mut keys = HashSet::new();
                for m in fetched.iter().chain(revokes.iter()) {
                    let k = m.message_key.trim().to_string();
                    if !k.is_empty() && !keys.insert(k) {
                        continue;
                    }
                    merged.push(m.clone());
                }
                for m in &revokes {
                    let key = m.message_key.trim().to_string();
                    if key.is_empty()
                        || !is_revoke_system_message(m)
                        || Self::is_fresh(&self.recent, &key)
                    {
                        continue;
                    }
                    let Some(payload) = self.build_revoke_payload(session, m, &merged) else {
                        continue;
                    };
                    if !self.filter_allows(payload["sessionId"].as_str().unwrap_or("")) {
                        continue;
                    }
                    out.push(payload);
                    Self::remember(&mut self.recent, &key);
                    Self::remember(&mut self.seen, &key);
                    self.bump_baseline(&session_id, m);
                    max_pushed = max_pushed.max(m.create_time);
                }
            }
        }
        PushResult {
            max_fetched_timestamp: max_fetched.max(max_pushed),
            retry: expected_incoming > 0 && observed_incoming < expected_incoming,
        }
    }
}
