//! 处理过、以后还会读到的消息，推送据此不重复推送（#1616）。

use std::collections::HashMap;

/// 每个会话记下的消息键（或消息 ID），以及那条消息的时间（Unix 秒）。
///
/// 记录不因为记下得久而过期：会话最后的消息每一轮都会读到，两轮之间也可能隔很久（系统休眠）。
/// 再也读不到一条消息时才忘掉它（[`forget_before`](Self::forget_before)），所以每个会话只留着最后一小段时间的记录。
#[derive(Debug, Default)]
pub(super) struct Recent(HashMap<String, HashMap<String, i64>>);

impl Recent {
    /// 记下会话 `session` 的 `key`，它的消息的时间是 `at`。
    pub(super) fn remember(&mut self, session: &str, key: &str, at: i64) {
        if let Some(known) = self.0.get_mut(session).and_then(|keys| keys.get_mut(key)) {
            *known = at;
            return;
        }
        let keys = self.0.entry(session.to_string()).or_default();
        keys.insert(key.to_string(), at);
    }

    /// 会话 `session` 的 `key` 的消息的时间；没有记下时为 `None`。
    pub(super) fn time_of(&self, session: &str, key: &str) -> Option<i64> {
        self.0.get(session)?.get(key).copied()
    }

    /// 会话 `session` 记下的、`of` 选中的键中最晚的时间；没有时为 `None`。
    pub(super) fn latest(&self, session: &str, of: impl Fn(&str) -> bool) -> Option<i64> {
        let keys = self.0.get(session)?.iter();
        keys.filter(|(key, _)| of(key)).map(|(_, at)| *at).max()
    }

    /// 会话 `session` 的 `key` 是否记下过、消息的时间是 `at`。时间也相同才是同一条：消息表重建之后，
    /// 本地 ID 从头编起，另一条消息可以用同一个键（#1635）。
    pub(super) fn knows(&self, session: &str, key: &str, at: i64) -> bool {
        self.time_of(session, key) == Some(at)
    }

    /// 忘掉每个会话 `id` 早于 `since(id)`（不小于 0）的记录。没有时间或时间为负的消息按 0 算：只在从 0 读起时读得到。
    pub(super) fn forget_before(&mut self, since: impl Fn(&str) -> i64) {
        self.0.retain(|session, keys| {
            let since = since(session);
            keys.retain(|_, at| (*at).max(0) >= since);
            !keys.is_empty()
        });
    }

    /// 记下的会话和键。
    #[cfg(test)]
    pub(super) fn keys(&self) -> Vec<(&str, &str)> {
        self.0
            .iter()
            .flat_map(|(session, keys)| keys.keys().map(|k| (session.as_str(), k.as_str())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 记录一直留着，直到它的消息早于所在会话的起点；起点为 0 时全部留着。
    #[test]
    fn a_key_is_known_until_its_message_is_before_the_start() {
        let mut recent = Recent::default();
        for (session, key, at) in [("a", "old", 99), ("a", "new", 100), ("b", "none", -1)] {
            recent.remember(session, key, at);
        }
        recent.forget_before(|_| 0);
        assert_eq!(recent.keys().len(), 3);
        assert_eq!(recent.time_of("a", "old"), Some(99));
        assert_eq!(recent.time_of("b", "new"), None);

        recent.remember("a", "old", 98);
        assert_eq!(recent.time_of("a", "old"), Some(98));
        assert!(recent.knows("a", "old", 98) && !recent.knows("a", "old", 99));
        recent.forget_before(|id| if id == "a" { 99 } else { 0 });
        assert_eq!(recent.time_of("a", "old"), None);
        assert_eq!(recent.time_of("a", "new"), Some(100));
        assert_eq!(recent.time_of("b", "none"), Some(-1));

        recent.forget_before(|_| 101);
        assert!(recent.keys().is_empty());
    }
}
