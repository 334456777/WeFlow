//! 反复进行的读取（会话列表、消息推送的每一轮、见解的每次检查）读不出来时：账号里没有要读的数据按没有处理，
//! 其他原因的失败给出警告，同一个原因连续出现时只提示一次（#1612）。

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use crate::error::AppResult;
use crate::message::xml::rx;

/// 服务读到的 `result`：账号里没有要读的数据（数据库文件、表或列不存在）时为默认值，其他失败照样是错误，
/// 不当作没有（#1534、#1591）。直接读数据库层的用 `services::identity::read_or_absent`。
///
/// # Errors
///
/// 读不出来时是 `result` 的错误。
pub(crate) fn or_absent<T: Default>(result: AppResult<T>) -> AppResult<T> {
    match result {
        Err(e) if e.missing => Ok(T::default()),
        read => read,
    }
}

/// 现在读不出来的各处：步骤 `S` 和原因，以及因它读不出来的会话。
#[derive(Debug)]
pub(crate) struct ReadFailures<S>(HashMap<(S, String), HashSet<String>>);

impl<S> Default for ReadFailures<S> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

/// `why` 说的原因，不分是哪一页：一个库的多页损坏时，每个会话读到的是不同的页。
fn cause(why: &str) -> String {
    rx(r"\bpage \d+").replace_all(why, "page").into_owned()
}

impl<S: Copy + Eq + Hash> ReadFailures<S> {
    /// 记下步骤 `step` 读不出会话 `session`，原因是 `why`。
    /// 返回是否要提示：这一步现在没有会话因为同一个原因读不出来。
    pub(crate) fn failed(&mut self, step: S, session: &str, why: &str) -> bool {
        let key = (step, cause(why));
        let told = self.0.contains_key(&key);
        // 这个会话之前可能因为别的原因读不出来
        self.read(step, session);
        self.0.entry(key).or_default().insert(session.to_string());
        !told
    }

    /// 记下步骤 `step` 读出了会话 `session`：再读不出来时重新提示。
    pub(crate) fn read(&mut self, step: S, session: &str) {
        self.0.retain(|(at, _), sessions| {
            if *at == step {
                sessions.remove(session);
            }
            !sessions.is_empty()
        });
    }

    /// 记下步骤 `step` 读了一遍：读不出来的会话和原因是 `failed`，其余的都读出来了。
    /// 返回要提示的原因：其中上一遍没有的，各一次。
    pub(crate) fn read_all_but<'w>(
        &mut self,
        step: S,
        failed: impl IntoIterator<Item = (&'w str, &'w str)>,
    ) -> Vec<&'w str> {
        let mut now: HashMap<(S, String), HashSet<String>> = HashMap::new();
        let mut untold = Vec::new();
        for (session, why) in failed {
            let key = (step, cause(why));
            let told = self.0.contains_key(&key) || now.contains_key(&key);
            now.entry(key).or_default().insert(session.to_string());
            if !told {
                untold.push(why);
            }
        }
        self.0.retain(|(at, _), _| *at != step);
        self.0.extend(now);
        untold
    }

    /// 只留下 `listed` 认得的会话：不在了的会话不会再读。
    pub(crate) fn retain(&mut self, listed: impl Fn(&str) -> bool) {
        self.0.retain(|_, sessions| {
            sessions.retain(|s| listed(s));
            !sessions.is_empty()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;

    /// 同一步的同一个原因只在第一次提示，不论是哪个会话、哪一页；因它读不出来的会话都读出来之后再出现才再提示。
    /// 别的步骤、别的原因各自提示。
    #[test]
    fn a_reason_is_told_once_until_everything_it_stopped_is_read() {
        let mut failures = ReadFailures::default();
        let page = |db: &str, n: u32| format!("{db}: HMAC check failed for page {n}");
        assert!(failures.failed("messages", "a", &page("message_0.db", 7)));
        assert!(!failures.failed("messages", "a", &page("message_0.db", 7)));
        assert!(!failures.failed("messages", "b", &page("message_0.db", 12)));
        assert!(failures.failed("messages", "c", &page("message_1.db", 12)));
        assert!(failures.failed("recalls", "a", &page("message_0.db", 7)));
        failures.read("messages", "a");
        assert!(!failures.failed("messages", "a", &page("message_0.db", 7)));
        failures.read("messages", "a");
        failures.read("messages", "b");
        assert!(!failures.failed("recalls", "a", &page("message_0.db", 7)));
        assert!(failures.failed("messages", "a", &page("message_0.db", 7)));

        // 换了原因时提示新的原因；换回去又是重新出现
        assert!(failures.failed("messages", "a", "disk I/O error"));
        assert!(failures.failed("messages", "a", &page("message_0.db", 7)));
        // 不在了的会话不再算读不出来
        failures.retain(|s| s != "a");
        assert!(failures.failed("messages", "b", &page("message_0.db", 7)));
        assert!(!failures.failed("messages", "c", &page("message_1.db", 12)));
    }

    /// 一个库有多页损坏时，不论界面是哪种语言，都算同一个原因（#1631）。
    #[test]
    fn a_damaged_database_is_one_reason_in_either_language() {
        let english = |n: u32| {
            format!(
                "db/a.db is damaged or incomplete: HMAC check failed for page {n}: \
                 wrong key, or the page is corrupt: disk I/O error"
            )
        };
        let chinese = |n: u32| crate::messages_zh::translate(&english(n)).unwrap();
        let mut failures = ReadFailures::default();
        assert!(failures.failed("messages", "a", &english(7)));
        assert!(!failures.failed("messages", "b", &english(12)));
        assert!(failures.failed("messages", "c", &chinese(7)));
        assert!(!failures.failed("messages", "d", &chinese(12)));
    }

    /// 一遍读完，每个原因只在上一遍没有时提示一次，不论这一遍是哪几个会话、按什么顺序；别的步骤不受影响。
    #[test]
    fn a_pass_tells_the_reasons_the_last_one_did_not_have() {
        let mut failures = ReadFailures::default();
        let (io, hmac) = ("disk I/O error", "HMAC check failed for page 7");
        assert!(failures.failed("other", "a", io));
        assert_eq!(
            failures.read_all_but("step", [("a", hmac), ("b", "HMAC check failed for page 9")]),
            [hmac]
        );
        assert_eq!(
            failures.read_all_but("step", [("a", io), ("b", hmac)]),
            [io]
        );
        assert!(failures
            .read_all_but("step", [("b", io), ("c", hmac)])
            .is_empty());
        assert!(failures.read_all_but("step", []).is_empty());
        assert_eq!(failures.read_all_but("step", [("a", io)]), [io]);
        assert!(!failures.failed("other", "b", io));
    }

    /// 账号里没有的数据按没有处理，其他失败照样是错误。
    #[test]
    fn only_what_the_account_lacks_is_read_as_nothing() {
        let native = |why: &'static str| AppError::from_native(anyhow::anyhow!(why));
        let absent: AppResult<Vec<u8>> = Err(native("no such table: SnsTimeLine"));
        assert!(or_absent(absent).unwrap().is_empty());
        let broken: AppResult<Vec<u8>> = Err(native("disk I/O error"));
        assert_eq!(or_absent(broken).unwrap_err().message, "disk I/O error");
        assert_eq!(or_absent(Ok(vec![1])).unwrap(), [1]);
    }
}
