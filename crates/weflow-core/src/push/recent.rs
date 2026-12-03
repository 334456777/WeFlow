//! 最近处理过的消息，推送据此不重复推送。

use std::collections::HashMap;
use std::time::Instant;

use super::RECENT_TTL;

/// 每个会话最近记下的消息键（或消息 ID）和记下的时间，[`RECENT_TTL`] 之后不算。
#[derive(Debug, Default)]
pub(super) struct Recent(HashMap<String, HashMap<String, Instant>>);

impl Recent {
    /// 记下会话 `session` 的 `key`，从现在起计时。
    pub(super) fn remember(&mut self, session: &str, key: &str) {
        let now = Instant::now();
        match self.0.get_mut(session) {
            Some(keys) => {
                keys.insert(key.to_string(), now);
            }
            None => {
                let keys = HashMap::from([(key.to_string(), now)]);
                self.0.insert(session.to_string(), keys);
            }
        }
    }

    /// 会话 `session` 的 `key` 是否在 [`RECENT_TTL`] 内记下过。
    pub(super) fn has(&self, session: &str, key: &str) -> bool {
        self.0
            .get(session)
            .and_then(|keys| keys.get(key))
            .is_some_and(|at| at.elapsed() < RECENT_TTL)
    }

    /// 删掉早于 [`RECENT_TTL`] 的条目；每轮做一次，[`has`](Self::has) 本来就不看它们。
    pub(super) fn prune(&mut self) {
        let now = Instant::now();
        self.0.retain(|_, keys| {
            keys.retain(|_, at| now.duration_since(*at) <= RECENT_TTL);
            !keys.is_empty()
        });
    }

    /// 会话 `session` 读不出来时，没过期的条目从现在起重新计时：读出来时还认得读不出来之前处理过的消息，
    /// 不论隔了多久。
    pub(super) fn keep(&mut self, session: &str) {
        if let Some(keys) = self.0.get_mut(session) {
            renew(keys);
        }
    }

    /// 对每个会话做 [`keep`](Self::keep)。
    pub(super) fn keep_all(&mut self) {
        self.0.values_mut().for_each(renew);
    }

    /// 记下的会话和键，不论有没有过期。
    #[cfg(test)]
    pub(super) fn keys(&self) -> Vec<(&str, &str)> {
        self.0
            .iter()
            .flat_map(|(session, keys)| keys.keys().map(|k| (session.as_str(), k.as_str())))
            .collect()
    }

    /// 如同每个条目都早 `by` 记下；刚开机、没有那么早的 [`Instant`] 时返回 `false`。
    #[cfg(test)]
    pub(super) fn age(&mut self, by: std::time::Duration) -> bool {
        for at in self.0.values_mut().flat_map(HashMap::values_mut) {
            let Some(earlier) = at.checked_sub(by) else {
                return false;
            };
            *at = earlier;
        }
        true
    }
}

/// `keys` 中没过期的条目从现在起重新计时。
fn renew(keys: &mut HashMap<String, Instant>) {
    let now = Instant::now();
    for at in keys.values_mut() {
        if now.duration_since(*at) < RECENT_TTL {
            *at = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn remembered_keys_expire_before_the_pass_prunes_them() {
        let mut recent = Recent::default();
        recent.remember("a", "old");
        let expired = recent.age(RECENT_TTL + Duration::from_secs(1));
        recent.remember("a", "new");
        assert!(recent.has("a", "new"));
        assert!(!recent.has("a", "missing") && !recent.has("b", "new"));
        if expired {
            assert!(!recent.has("a", "old"));
            recent.prune();
            assert_eq!(recent.keys(), [("a", "new")]);
        }
    }

    /// 重新计时的条目过了原来的期限仍然认得；已经过期的不会重新算数。
    #[test]
    fn kept_keys_outlive_their_time() {
        let mut recent = Recent::default();
        recent.remember("a", "1");
        recent.remember("b", "1");
        if !recent.age(RECENT_TTL - Duration::from_secs(30)) {
            return;
        }
        let young = |recent: &Recent, session: &str| {
            recent.0[session]["1"].elapsed() < RECENT_TTL - Duration::from_secs(60)
        };
        recent.keep("a");
        assert!(young(&recent, "a") && !young(&recent, "b"));
        recent.keep_all();
        assert!(young(&recent, "b"));
        if recent.age(RECENT_TTL) {
            recent.keep_all();
            assert!(!recent.has("a", "1") && !recent.has("b", "1"));
        }
    }
}
