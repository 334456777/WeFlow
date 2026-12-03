//! 会话里没读出来、留到之后补上的内容（#1612）。

use std::time::{Duration, Instant};

use super::{is_revoke_session_summary, recent_revoke_scan_since, Baseline, Session};

/// 被撤回的消息读不出来时最多等多久，过后推送没有原文的撤回：每一轮都要在整张消息表里找它，不能一直找下去。
const LOOKUP_PATIENCE: Duration = Duration::from_secs(60);

/// 读新消息失败的会话这期间的未读数。
#[derive(Clone, Copy, Debug)]
struct Unread {
    /// 最后看到的未读数（[`Visit::unread`]）。
    last: Option<i64>,
    /// 从基线起每次增加的条数之和；这期间在别处已读、未读数减少时不扣。
    arrived: i64,
}

/// 一个会话没读出来、留到之后补上的内容。
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pending {
    /// 新消息读不出来时有值，这时会话的基线不动。
    unread: Option<Unread>,
    /// 还要扫描的撤回提示的起始时间（Unix 秒）。
    pub(super) revokes_since: Option<i64>,
    /// 第一次读不出被撤回的消息的时间。
    lookups_since: Option<Instant>,
}

/// 一轮检查的时间（Unix 秒）。
#[derive(Clone, Copy, Debug)]
pub(super) struct Round {
    pub(super) now: i64,
    /// 上一次读到会话列表的时间，不晚于 `now`；没有上一次时为 `now`。
    /// 查看由联系人决定列不列出的会话时，不算读不出联系人的那几次。
    pub(super) listed: i64,
}

/// 一轮中查看一个会话：之前没读出来、这一轮要补上的，和这一轮没读出来的。
#[derive(Debug)]
pub(super) struct Visit {
    was: Pending,
    left: Pending,
    pub(super) round: Round,
    /// 会话的未读数；这一轮读不出来时是之前看到的，都没有读出来过时为 `None`。
    pub(super) unread: Option<i64>,
    /// 未读数从基线起增加的条数（[`Unread::arrived`]）；没有基线时从 0 起，基线没有未读数时从第一次读出来起。
    pub(super) arrived: i64,
    /// 扫描撤回提示的起始时间（Unix 秒）；不扫描时为 `None`。
    pub(super) scan_since: Option<i64>,
}

impl Visit {
    /// 在 `round` 查看 `session`：`previous` 是上一次的基线，`was` 是之前没读出来的。
    ///
    /// 有基线的会话未读数减少，或者未读数变了、摘要显示撤回时，扫描撤回提示；未读数与上一次看到的比较，
    /// 上一次没读出来时也是。这一轮未读数读不出来时，不算变了（#1615）。
    pub(super) fn new(
        session: &Session,
        previous: Option<&Baseline>,
        was: Pending,
        round: Round,
    ) -> Self {
        let before = match (was.unread, previous) {
            (Some(seen), _) => seen.last,
            (None, Some(baseline)) => baseline.unread_count,
            (None, None) => Some(0),
        };
        let before = before.or(session.unread_count);
        let unread = session.unread_count.or(before);
        let (now, before) = (unread.unwrap_or(0), before.unwrap_or(0));
        let scans = previous
            .filter(|_| now < before || (now != before && is_revoke_session_summary(session)));
        Self {
            was,
            left: Pending::default(),
            round,
            unread,
            arrived: was
                .unread
                .map_or(0, |seen| seen.arrived)
                .saturating_add((now.max(0) - before.max(0)).max(0)),
            scan_since: scans
                .map(|p| recent_revoke_scan_since(round.listed, p.last_timestamp))
                .into_iter()
                .chain(was.revokes_since)
                .min(),
        }
    }

    /// 没读出会话的新消息：连同这一轮要扫描的撤回提示都留到之后。
    pub(super) fn leave_messages(&mut self) {
        self.left = Pending {
            unread: Some(Unread {
                last: self.unread,
                arrived: self.arrived,
            }),
            revokes_since: self.scan_since,
            lookups_since: self.was.lookups_since,
        };
    }

    /// 从 `since` 起的撤回提示留到之后。
    pub(super) fn leave_revokes(&mut self, since: i64) {
        let earlier = self.left.revokes_since.into_iter().chain([since]).min();
        self.left.revokes_since = earlier;
    }

    /// 没读出 `at` 发出的撤回提示所撤回的消息：把提示留到之后，返回 `true`；
    /// 已经等了 [`LOOKUP_PATIENCE`] 时不再等，返回 `false`。
    pub(super) fn wait_for_original(&mut self, at: i64) -> bool {
        let since = self.was.lookups_since.unwrap_or_else(Instant::now);
        if since.elapsed() >= LOOKUP_PATIENCE {
            return false;
        }
        self.left.lookups_since = Some(since);
        self.leave_revokes(at);
        true
    }

    /// 留到之后的；都读出来了时为 `None`。
    pub(super) fn left(self) -> Option<Pending> {
        let left = self.left;
        (left.unread.is_some() || left.revokes_since.is_some()).then_some(left)
    }
}

#[cfg(test)]
impl Pending {
    /// 如同早 `by` 就没读出被撤回的消息；刚开机、没有那么早的 [`Instant`] 时返回 `false`。
    pub(super) fn age(&mut self, by: Duration) -> bool {
        match self.lookups_since {
            Some(at) => {
                self.lookups_since = at.checked_sub(by);
                self.lookups_since.is_some()
            }
            None => true,
        }
    }
}
