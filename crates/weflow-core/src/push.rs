//! 消息推送：[`PushEngine`] 比较每一轮的会话，找出新消息和撤回；[`PushBroker`] 给事件编号，并向重连的客户端重放。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use tokio::sync::broadcast;
use weflow_native::msg_row::MsgRow;

use crate::chat_msg::{self, ChatMessage};
use crate::config::keys::{self, Setting};
use crate::error::{AppError, AppResult};
use crate::insight::fill;
use crate::locale::tr;
use crate::message::xml::rx;
use crate::read_failures::{or_absent, ReadFailures};
use crate::services::{ServiceHub, SessionList};
use crate::sync::MutexExt;

#[cfg(test)]
mod incomplete;
mod inspect;
#[cfg(test)]
mod model;
mod pending;
mod recent;
#[cfg(test)]
mod repeats;
#[cfg(test)]
mod unreadable;
#[cfg(test)]
mod world;

use inspect::read_since;
use pending::{Pending, Round, Visit};
use recent::Recent;

/// 群昵称缓存的有效时间。
const GROUP_NICKNAME_TTL: Duration = Duration::from_secs(5 * 60);
/// 扫描撤回提示时往前看的秒数；晚于撤回提示这么久以上的消息不会是它撤回的。
const RECENT_REVOKE_SCAN_SECONDS: i64 = 150;
/// 扫描撤回提示时直接查数据库，每个消息表最多读的条数；范围超过 [`RECENT_REVOKE_SCAN_SECONDS`] 时按比例增加。
const DIRECT_REVOKE_SCAN_LIMIT: usize = 20;
/// 按比例增加之后，扫描撤回提示时每个消息表最多读的条数。
const WIDEST_REVOKE_SCAN_LIMIT: usize = 1_000;

/// 会话的基线：上一轮的最后时间和未读数。
#[derive(Clone, Copy, Debug, Default)]
struct Baseline {
    last_timestamp: i64,
    /// 没有读出来过时为 `None`：第一次读出来的未读数没有可比的。
    unread_count: Option<i64>,
}

/// 推送读取数据库的一步，各步的失败分别提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Step {
    /// 会话列表。
    Sessions,
    /// 会话的新消息。
    Messages,
    /// 最近的撤回提示。
    Revokes,
    /// 被撤回的消息。
    Original,
}

impl Step {
    /// 这一步读不出来时的警告，`{message}` 是原因。
    fn warning(self) -> &'static str {
        match self {
            Self::Sessions => tr(
                "push: Reading the chat list failed; new messages are pushed once it can be read: {message}",
                "推送：读取会话列表失败，读出来之后再推送新消息：{message}",
            ),
            Self::Messages | Self::Revokes => tr(
                "push: Reading the messages of a chat failed; its new and recalled messages are pushed once they can be read: {message}",
                "推送：读取会话的消息失败，读出来之后再推送其中的新消息和撤回：{message}",
            ),
            Self::Original => tr(
                "push: Reading a recalled message failed; the recall is pushed without its text if it cannot be read within a minute: {message}",
                "推送：读取被撤回的消息失败，一分钟内读不出来就推送没有原文的撤回：{message}",
            ),
        }
    }
}

/// 查看一个会话的结果：读到的最新消息时间，以及是否要下一轮再查（未读数增加了，却没读到那么多新消息）。
#[derive(Default)]
struct PushResult {
    max_fetched_timestamp: i64,
    retry: bool,
}

/// 推送用到的会话列表字段。
#[derive(Clone, Debug)]
struct Session {
    username: String,
    /// 读不出来时为 `None`。
    last_timestamp: Option<i64>,
    /// 读不出来时为 `None`。
    unread_count: Option<i64>,
    last_msg_type: i64,
    summary: String,
    display_name: String,
    avatar_url: Option<String>,
    last_sender_display_name: Option<String>,
}

impl Session {
    /// `list` 中的 `s`。
    fn from_listed(s: &crate::contract::Session, list: &SessionList) -> Self {
        Self {
            username: s.username.trim().to_string(),
            last_timestamp: list.last_timestamp(s),
            unread_count: list.unread_count(s),
            last_msg_type: s.last_msg_type,
            summary: s.summary.clone(),
            display_name: s.display_name.clone(),
            avatar_url: s.avatar_url.clone().filter(|a| !a.is_empty()),
            last_sender_display_name: s.last_sender_display_name.clone().filter(|a| !a.is_empty()),
        }
    }
}

/// 一轮读到的会话列表。
struct Listed {
    sessions: Vec<Session>,
    /// 读不出联系人，可能没有列出 [`SessionList::depends_on_contacts`] 的会话。
    may_lack_chats: bool,
}

impl From<SessionList> for Listed {
    fn from(list: SessionList) -> Self {
        let sessions = list.sessions.iter();
        Self {
            sessions: sessions.map(|s| Session::from_listed(s, &list)).collect(),
            may_lack_chats: list.may_lack_chats(),
        }
    }
}

/// 推送比较消息 ID 时的写法：去掉首尾空白，数字去掉正负号和前导零；为 0 时为空。
fn normalize_id_token(value: &str) -> String {
    let raw = value.trim();
    if raw.is_empty() {
        return String::new();
    }
    let numeric = if rx(r"^-?\d+$").is_match(raw) {
        let t = raw.trim_start_matches('-').trim_start_matches('0');
        if t.is_empty() {
            "0".to_string()
        } else {
            t.to_string()
        }
    } else {
        raw.to_string()
    };
    if numeric == "0" {
        String::new()
    } else {
        numeric
    }
}

/// `xml`（先解开实体转义）中第一个 `<tag>` 元素的文字，去掉 CDATA 标记和首尾空白；没有时为空。
fn push_xml_value(xml: &str, tag: &str) -> String {
    let decoded = xml
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let re = rx(&format!(r"(?is)<{0}>(.*?)</{0}>", regex::escape(tag)));
    re.captures(&decoded)
        .map(|c| {
            c[1].replace("<![CDATA[", "")
                .replace("]]>", "")
                .trim()
                .to_string()
        })
        .unwrap_or_default()
}

/// `m` 是否是微信的系统消息（基础类型，即类型的低 32 位，为 10000 或 10002）：撤回提示只可能是这种消息，
/// 只是提到撤回的文字或引用回复不算（#1146）。
fn is_system_notice(m: &ChatMessage) -> bool {
    crate::message::kind::is_system_type(m.local_type)
}

/// `m` 是否是撤回的提示：含 `<revokemsg>` 或 `<replacemsg>` 元素，或者文字中有「撤回」的系统消息。
fn is_revoke_system_message(m: &ChatMessage) -> bool {
    if !is_system_notice(m) {
        return false;
    }
    let content = format!("{}\n{}", m.raw_content, m.parsed_content);
    // 数据库里的撤回提示可能没有 `<sysmsg>` 外壳，英文微信的提示是 "… recalled a message"，所以按元素判断
    let revoke_element = content.contains("<revokemsg") || content.contains("<replacemsg");
    // 如「撤回了一条消息」「尝试撤回此消息」
    revoke_element || content.contains("撤回")
}

/// `m` 是否是账号自己撤回消息的提示，这种提示不推送。
fn is_self_revoke(m: &ChatMessage) -> bool {
    is_system_notice(m) && format!("{}\n{}", m.raw_content, m.parsed_content).contains("你撤回")
}

/// 会话摘要是否显示一次撤回：最后一条消息的类型为 10002，或者摘要中有「撤回了一条消息」「尝试撤回此消息」。
fn is_revoke_session_summary(s: &Session) -> bool {
    s.last_msg_type == 10002
        || s.summary.trim().contains("撤回了一条消息")
        || s.summary.trim().contains("尝试撤回此消息")
}

/// 扫描最近撤回提示的起始时间：上一次读到会话列表的时间 `listed` 和基线时间 `baseline` 中较晚的，
/// 再往前 [`RECENT_REVOKE_SCAN_SECONDS`] 秒：摘要显示的撤回发生在上一次读到会话列表之后，离现在可能很久（系统休眠过）。
fn recent_revoke_scan_since(listed: i64, baseline: i64) -> i64 {
    listed
        .max(baseline)
        .saturating_sub(RECENT_REVOKE_SCAN_SECONDS)
        .max(0)
}

/// 能标识 `m` 的各个 ID（服务器 ID、本地 ID 和 XML 中写的消息 ID），按 [`normalize_id_token`] 的写法。
fn message_id_tokens(m: &ChatMessage) -> HashSet<String> {
    let mut tokens = HashSet::new();
    let mut add = |v: &str| {
        let n = normalize_id_token(v);
        if !n.is_empty() {
            tokens.insert(n);
        }
    };
    add(&m.server_id_raw);
    add(&m.server_id.to_string());
    add(&m.local_id.to_string());
    for tag in ["newmsgid", "msgid", "oldmsgid", "svrid"] {
        add(&push_xml_value(&m.raw_content, tag));
    }
    tokens
}

/// 撤回提示 `m` 在 XML 中写的被撤回消息的 ID；没有写时为 `None`。
/// 提示自己的服务器 ID 不算：用它去找会找到别的消息（#1146）。
fn extract_revoked_message_id(m: &ChatMessage) -> Option<String> {
    let content = if !m.raw_content.is_empty() {
        &m.raw_content
    } else {
        &m.parsed_content
    };
    ["newmsgid", "msgid", "oldmsgid", "svrid"]
        .into_iter()
        .map(|tag| normalize_id_token(&push_xml_value(content, tag)))
        .find(|c| !c.is_empty())
}

/// 推送中显示的 `m` 的文字（[`chat_msg::summary_line`]）。
fn message_display_content(m: &ChatMessage) -> Option<String> {
    chat_msg::summary_line(m)
}

/// 推送事件中的会话类型：群为 `group`，公众号（`gh_` 开头）为 `official`，其他为 `other`。
fn session_type(session_id: &str) -> &'static str {
    if session_id.ends_with("@chatroom") {
        "group"
    } else if session_id.starts_with("gh_") {
        "official"
    } else {
        // 桌面版拿数字的 `type` 与 'friend'、'official' 比较，永远不相等，所以私聊也是 `other`
        "other"
    }
}

/// 找出新消息和撤回的引擎：保存上一轮的会话、最近处理过的消息和没读出来的会话。
pub struct PushEngine {
    hub: ServiceHub,
    baseline: HashMap<String, Baseline>,
    /// 上一次读到会话列表的时间（Unix 秒）。
    listed_at: Option<i64>,
    /// 读不出联系人、会话列表可能缺少会话时，在那之前读到会话列表的时间（Unix 秒）；
    /// 推送开始时就读不出来的，是开始的时间。
    lacking_since: Option<i64>,
    /// 读到过的消息的键，不论推送了没有。
    seen: Recent,
    /// 推送过的撤回提示的键。与 `seen` 分开：提示可能写在被撤回的那一行上，键与那条消息相同。
    pushed_revokes: Recent,
    /// 被撤回的消息的 ID，时间是撤回提示的。
    recently_revoked: Recent,
    seen_primed: HashSet<String>,
    /// 上一轮没读出来的会话。
    pending: HashMap<String, Pending>,
    /// 读不出来、警告过的。
    failures: ReadFailures<Step>,
    group_nicknames: HashMap<String, (HashMap<String, String>, Instant)>,
    baseline_ready: bool,
}

/// 只显示跟踪的会话数和基线是否就绪；`hub` 中有配置和其中的密钥，不显示。
impl std::fmt::Debug for PushEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushEngine")
            .field("sessions", &self.baseline.len())
            .field("baseline_ready", &self.baseline_ready)
            .finish_non_exhaustive()
    }
}

/// 推送中的头像地址：去掉首尾空白，为空时为 `None`。
fn normalize_avatar(avatar: Option<String>) -> Option<String> {
    avatar
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
}

impl PushEngine {
    /// `hub` 打开的账号的引擎，还没有见过任何会话。
    pub fn new(hub: ServiceHub) -> Self {
        Self {
            hub,
            baseline: HashMap::new(),
            listed_at: None,
            lacking_since: None,
            seen: Recent::default(),
            pushed_revokes: Recent::default(),
            recently_revoked: Recent::default(),
            seen_primed: HashSet::new(),
            pending: HashMap::new(),
            failures: ReadFailures::default(),
            group_nicknames: HashMap::new(),
            baseline_ready: false,
        }
    }

    /// 按 `message_push_filter_mode` 和 `message_push_filter_list` 判断是否推送这个会话：`whitelist` 只推送名单中的，
    /// `blacklist` 不推送名单中的，其他取值推送全部。
    fn filter_allows(&self, session_id: &str) -> bool {
        let filter = keys::MESSAGE_PUSH_FILTER_MODE;
        let mode = filter.read(&self.hub.config_value(filter.name));
        if mode != "whitelist" && mode != "blacklist" {
            return true;
        }
        let listed = self
            .hub
            .config_value("message_push_filter_list")
            .as_array()
            .is_some_and(|l| {
                l.iter()
                    .any(|i| i.as_str().map(str::trim) == Some(session_id))
            });
        if mode == "whitelist" {
            listed
        } else {
            !listed
        }
    }

    /// 当前的会话列表；读不出来时为 `None`，给出警告（账号还没有配置好或没有会话表时不警告）。
    fn sessions(&mut self) -> Option<Listed> {
        match self.hub.session_list() {
            Ok(list) => {
                self.failures.read(Step::Sessions, "");
                Some(list.into())
            }
            Err(e) => {
                if e.code != "config_error" && !e.missing {
                    self.warn(Step::Sessions, "", &e);
                }
                None
            }
        }
    }

    /// 步骤 `step` 读不出会话 `session`（原因 `why`）时给出警告：同一个原因连续出现时只提示一次（[`ReadFailures`]）。
    fn warn(&mut self, step: Step, session: &str, why: &AppError) {
        if self.failures.failed(step, session, &why.message) {
            let vars = [("message", why.message.clone())];
            crate::output::warn(&fill(step.warning(), &vars));
        }
    }

    /// 同 [`Self::warn`]，不推送的会话不警告。
    fn warn_of_chat(&mut self, step: Step, session: &str, why: &AppError) {
        if self.filter_allows(session) {
            self.warn(step, session, why);
        }
    }

    /// 以在 `now`（Unix 秒）读到的 `list` 为基线。
    fn start(&mut self, list: &Listed, now: i64) {
        self.listed_at = Some(now);
        self.lacking_since = list.may_lack_chats.then_some(now);
        self.set_baseline(&list.sessions, now);
        self.baseline_ready = true;
    }

    /// 以 `sessions` 为基线：每个会话取它的最后时间与上一次基线中较晚的；第一次出现、又没有最后时间
    /// （或读不出来）的会话用现在的时间 `now`。
    fn set_baseline(&mut self, sessions: &[Session], now: i64) {
        let previous = std::mem::take(&mut self.baseline);
        for s in sessions {
            if s.username.is_empty() {
                continue;
            }
            let prev = previous.get(&s.username);
            let last = s.last_timestamp.unwrap_or(0);
            let initial = if last > 0 { last } else { now };
            self.baseline.insert(
                s.username.clone(),
                Baseline {
                    last_timestamp: last
                        .max(prev.map_or(0, |p| p.last_timestamp))
                        .max(if prev.is_some() { 0 } else { initial }),
                    unread_count: s.unread_count,
                },
            );
        }
    }

    /// 给没有基线、却不是在上一轮之后才有的会话补上基线，它在那之后的消息才是新消息：之前因为读不出联系人没有列出的，
    /// 从那时（[`lacking_since`](Self::lacking_since)）起；读不出时间或未读数的，从上一次读到会话列表起。
    /// 没有基线就读过、没读出来的不补。
    fn add_baselines(&mut self, sessions: &[Session], round: Round) {
        for s in sessions {
            let id = &s.username;
            if id.is_empty() || self.baseline.contains_key(id) || self.pending.contains_key(id) {
                continue;
            }
            let unknown = s.last_timestamp.is_none() || s.unread_count.is_none();
            let since = match self.lacking_since {
                Some(since) if SessionList::depends_on_contacts(id) => since,
                _ if unknown => round.listed,
                _ => continue,
            };
            let baseline = Baseline {
                last_timestamp: since,
                unread_count: None,
            };
            self.baseline.insert(id.clone(), baseline);
        }
    }

    /// 读取会话列表作为基线，之后的新消息从这里算起；读不了时返回 `false`。
    pub fn bootstrap(&mut self) -> bool {
        match self.sessions() {
            Some(list) => {
                self.start(&list, chrono::Utc::now().timestamp());
                true
            }
            None => false,
        }
    }

    /// 摘要的变化是否说明要查看这个会话的新消息：没有基线时要有未读数和最后时间；有基线时最后时间变新、未读数变化，
    /// 或者摘要显示撤回，读不出时间或未读数时也查看，不知道它们变了没有。折叠的会话夹（`placeholder_foldgroup`）不看。
    fn should_inspect(&self, prev: Option<&Baseline>, s: &Session) -> bool {
        if s.username.is_empty() || s.username.to_lowercase().contains("placeholder_foldgroup") {
            return false;
        }
        let (last, unread) = (s.last_timestamp, s.unread_count);
        let Some(prev) = prev else {
            return unread.is_some_and(|n| n > 0) && last.is_some_and(|t| t > 0);
        };
        if is_revoke_session_summary(s) && last.is_some_and(|t| t >= prev.last_timestamp) {
            return true;
        }
        last.is_none_or(|t| t > prev.last_timestamp)
            || unread.is_none_or(|n| prev.unread_count != Some(n))
    }

    /// 摘要没变时扫描是否也读这个会话的最新消息：每个会话（包括私聊）都读。摘要可能漏掉消息，
    /// 例如正在阅读的聊天中与上一条同一秒到的消息，既不改变最后时间，也不改变未读数。
    fn should_scan_message_backed(prev: Option<&Baseline>, s: &Session) -> bool {
        if s.username.is_empty() || s.username.to_lowercase().contains("placeholder_foldgroup") {
            return false;
        }
        prev.is_some() || s.last_timestamp.is_some_and(|t| t > 0)
    }

    /// 一轮检查，返回要广播的事件内容。`scan_message_backed` 时，摘要没变的会话也读最新消息。
    ///
    /// 读不出来的会话留到下一轮补上，别的会话照常推送。
    pub fn flush(&mut self, scan_message_backed: bool) -> Vec<Value> {
        self.flush_at(scan_message_backed, chrono::Utc::now().timestamp())
    }

    /// 在时间 `now`（Unix 秒）的 [`Self::flush`]。
    fn flush_at(&mut self, scan_message_backed: bool, now: i64) -> Vec<Value> {
        let mut out = Vec::new();
        let Some(list) = self.sessions() else {
            return out;
        };
        if !self.baseline_ready {
            self.start(&list, now);
            return out;
        }
        let Listed {
            sessions,
            may_lack_chats,
        } = list;
        let listed = self.listed_at.replace(now).unwrap_or(now);
        let round = Round {
            now,
            // 系统时间往回调过时，上一次可能比现在晚
            listed: listed.min(now),
        };
        if may_lack_chats {
            self.lacking_since.get_or_insert(round.listed);
        }
        self.add_baselines(&sessions, round);
        self.forget_out_of_reach();
        let previous = self.baseline.clone();
        let mut candidate_ids: HashSet<String> = HashSet::new();
        let candidates: Vec<&Session> = sessions
            .iter()
            .filter(|s| {
                let prev = previous.get(&s.username);
                self.should_inspect(prev, s)
                    || self.pending.contains_key(&s.username)
                    || (scan_message_backed && Self::should_scan_message_backed(prev, s))
            })
            .collect();
        for s in candidates {
            if !s.username.is_empty() {
                candidate_ids.insert(s.username.clone());
            }
            let prev = previous
                .get(&s.username)
                .or_else(|| self.baseline.get(&s.username))
                .copied();
            let was = self.pending.remove(&s.username).unwrap_or_default();
            let mut visit = Visit::new(s, prev.as_ref(), was, self.round_of(s, round));
            match self.push_session_messages(s, prev.as_ref(), &mut visit, &mut out) {
                Ok(result) => {
                    let prev = previous.get(&s.username);
                    self.update_inspected_baseline(s, prev, &result, visit.unread);
                }
                // 基线不动，读出来之后从那里读起
                Err(e) => {
                    self.warn_of_chat(Step::Messages, &s.username, &e);
                    visit.leave_messages();
                }
            }
            if let Some(left) = visit.left() {
                self.pending.insert(s.username.clone(), left);
            }
        }
        for s in &sessions {
            if s.username.is_empty() || candidate_ids.contains(&s.username) {
                continue;
            }
            let prev = previous.get(&s.username);
            let last = s.last_timestamp.unwrap_or(0);
            self.baseline.insert(
                s.username.clone(),
                Baseline {
                    last_timestamp: last.max(prev.map_or(0, |p| p.last_timestamp)),
                    unread_count: s.unread_count.or(prev.and_then(|p| p.unread_count)),
                },
            );
        }
        let listed: HashSet<&str> = sessions.iter().map(|s| s.username.as_str()).collect();
        // 读不出联系人时没有列出的，不知道还在不在
        let may_be_listed = |id: &str| {
            listed.contains(id) || (may_lack_chats && SessionList::depends_on_contacts(id))
        };
        self.pending.retain(|id, _| may_be_listed(id));
        self.failures.retain(may_be_listed);
        if !may_lack_chats {
            self.lacking_since = None;
        }
        out
    }

    /// 查看 `s` 的一轮：会话列表之前因为读不出联系人而可能缺少它时，上一次是在那之前。
    fn round_of(&self, s: &Session, round: Round) -> Round {
        let since = self
            .lacking_since
            .filter(|_| SessionList::depends_on_contacts(&s.username));
        Round {
            listed: since.map_or(round.listed, |since| since.min(round.listed)),
            ..round
        }
    }

    /// 忘掉从这一轮起不会再读到的消息。会话的基线只往后走，所以早于读新消息的起点（[`read_since`]）的不会再读到；
    /// 撤回提示还要早于扫描的起点，它不早于基线往前 [`RECENT_REVOKE_SCAN_SECONDS`] 秒和留着要扫描的。
    /// 没有基线的会话都不忘。
    fn forget_out_of_reach(&mut self) {
        let (baseline, pending) = (&self.baseline, &self.pending);
        let reach = |id: &str, since: fn(i64) -> i64| {
            baseline.get(id).map_or(0, |b| since(b.last_timestamp))
        };
        self.seen.forget_before(|id| reach(id, read_since));
        let scanned = |id: &str| {
            let left = pending.get(id).and_then(|p| p.revokes_since);
            let since = reach(id, |baseline| recent_revoke_scan_since(baseline, baseline));
            left.map_or(since, |left| left.min(since))
        };
        self.pushed_revokes.forget_before(scanned);
        self.recently_revoked.forget_before(scanned);
    }

    /// 查看过会话之后更新它的基线：要下一轮再查时保留上一次的基线，否则取上一次、当前和读到的最新时间中最晚的，
    /// 以及未读数 `unread`（[`Visit::unread`]）。
    fn update_inspected_baseline(
        &mut self,
        s: &Session,
        prev: Option<&Baseline>,
        result: &PushResult,
        unread: Option<i64>,
    ) {
        if s.username.is_empty() {
            return;
        }
        let prev_ts = prev.map_or(0, |p| p.last_timestamp);
        let current = self
            .baseline
            .get(&s.username)
            .copied()
            .or(prev.copied())
            .unwrap_or_default();
        let next_ts = if result.retry {
            prev_ts
        } else {
            prev_ts
                .max(current.last_timestamp)
                .max(result.max_fetched_timestamp)
        };
        self.baseline.insert(
            s.username.clone(),
            Baseline {
                last_timestamp: next_ts,
                unread_count: if result.retry {
                    prev.and_then(|p| p.unread_count)
                } else {
                    unread
                },
            },
        );
    }

    /// 推送了 `m` 之后，把会话的基线时间推进到它的时间。
    fn bump_baseline(&mut self, session_id: &str, m: &ChatMessage) {
        let key = session_id.trim();
        if key.is_empty() || m.create_time <= 0 {
            return;
        }
        let cur = self.baseline.get(key).copied().unwrap_or_default();
        if m.create_time > cur.last_timestamp {
            self.baseline.insert(
                key.to_string(),
                Baseline {
                    last_timestamp: m.create_time,
                    ..cur
                },
            );
        }
    }

    /// `session_id` 中在 `since` 及之后发出、符合 `condition`（对消息表 `m` 的 SQL 条件）的消息，
    /// 每个消息表最多 `limit` 条，按聊天窗口的顺序从旧到新；账号没有要读的表或列时为空。
    ///
    /// # Errors
    ///
    /// 读不出来时返回数据库层的错误。
    fn messages_where(
        &self,
        session_id: &str,
        since: i64,
        condition: &str,
        limit: usize,
    ) -> AppResult<Vec<ChatMessage>> {
        let wcdb = self.hub.open_wcdb_pub()?;
        let mut rows = or_absent(
            wcdb.messages_where(session_id, since, condition, limit)
                .map_err(AppError::from_native),
        )?;
        rows.sort_by(MsgRow::oldest_first);
        Ok(chat_msg::map_msg_rows(
            rows,
            session_id,
            &self.hub.my_wxid_pub(),
        ))
    }

    /// `since` 到现在（`now`）的撤回提示，每个消息表最多 [`DIRECT_REVOKE_SCAN_LIMIT`] 条，范围更大时更多。
    ///
    /// # Errors
    ///
    /// 同 [`Self::messages_where`]。
    fn recent_revoke_messages(
        &self,
        session_id: &str,
        since: i64,
        now: i64,
    ) -> AppResult<Vec<ChatMessage>> {
        let span = now - since + RECENT_REVOKE_SCAN_SECONDS - 1;
        let spans = usize::try_from(span / RECENT_REVOKE_SCAN_SECONDS).unwrap_or(0);
        let limit = DIRECT_REVOKE_SCAN_LIMIT
            .saturating_mul(spans)
            .clamp(DIRECT_REVOKE_SCAN_LIMIT, WIDEST_REVOKE_SCAN_LIMIT);
        let mut msgs = self.messages_where(
            session_id,
            since,
            "m.local_type IN (10000, 10002) OR m.message_content LIKE '%撤回%' \
             OR m.message_content LIKE '%revokemsg%' OR m.message_content LIKE '%<replacemsg%' \
             OR m.compress_content LIKE '%撤回%' OR m.compress_content LIKE '%revokemsg%'",
            limit,
        )?;
        msgs.retain(is_revoke_system_message);
        Ok(msgs)
    }

    /// `since` 之后的消息，每个消息表最多 [`DIRECT_REVOKE_SCAN_LIMIT`] 的 4 倍条，用来找被撤回的消息。
    ///
    /// # Errors
    ///
    /// 同 [`Self::messages_where`]。
    fn recent_context_messages(&self, session_id: &str, since: i64) -> AppResult<Vec<ChatMessage>> {
        self.messages_where(session_id, since, "1", DIRECT_REVOKE_SCAN_LIMIT * 4)
    }

    /// 在数据库中按服务器 ID 查找被撤回的消息，不包括撤回提示 `revoke` 本身和其他系统消息。
    ///
    /// # Errors
    ///
    /// 同 [`Self::messages_where`]。
    fn find_by_server_id_direct(
        &self,
        session_id: &str,
        revoke: &ChatMessage,
        server_id: &str,
    ) -> AppResult<Option<ChatMessage>> {
        let id = normalize_id_token(server_id);
        if id.is_empty() {
            return Ok(None);
        }
        let pred = if id.chars().all(|c| c.is_ascii_digit()) {
            format!("(m.server_id = {id} OR CAST(m.server_id AS TEXT) = '{id}')")
        } else {
            format!("CAST(m.server_id AS TEXT) = '{}'", id.replace('\'', "''"))
        };
        let local_filter = if revoke.local_id > 0 {
            format!("AND m.local_id <> {}", revoke.local_id)
        } else {
            String::new()
        };
        let found = self.messages_where(
            session_id,
            0,
            &format!("{pred} {local_filter} AND m.local_type NOT IN (10000, 10002)"),
            1,
        )?;
        Ok(found.into_iter().find(|m| !is_revoke_system_message(m)))
    }

    /// 在 `messages` 中找撤回提示 `revoke` 撤回的消息，即 ID 为 `revoked_id` 的那一条。
    fn find_revoked_in<'a>(
        messages: &'a [ChatMessage],
        revoke: &ChatMessage,
        revoked_id: &str,
    ) -> Option<&'a ChatMessage> {
        // 只按提示里的 ID 找，找不到时不拿别的消息顶替（#1146、#1358）
        let target = normalize_id_token(revoked_id);
        if target.is_empty() {
            return None;
        }
        messages.iter().find(|m| {
            m.message_key != revoke.message_key
                && !is_revoke_system_message(m)
                && message_id_tokens(m).contains(&target)
        })
    }

    /// 找撤回提示 `revoke` 撤回的、ID 为 `revoked_id` 的原消息：先在 `fetched` 中找，再在数据库中找，
    /// 最后在提示之前 5 分钟内的消息中找。
    ///
    /// # Errors
    ///
    /// 同 [`Self::messages_where`]。
    fn find_revoked_original(
        &mut self,
        session_id: &str,
        revoke: &ChatMessage,
        fetched: &[ChatMessage],
        revoked_id: &str,
    ) -> AppResult<Option<ChatMessage>> {
        if let Some(m) = Self::find_revoked_in(fetched, revoke, revoked_id) {
            return Ok(Some(m.clone()));
        }
        if revoke.create_time <= 0 {
            return Ok(None);
        }
        let mut found = self.find_by_server_id_direct(session_id, revoke, revoked_id)?;
        if found.is_none() {
            let since = (revoke.create_time - 5 * 60).max(0);
            let lookup = self.recent_context_messages(session_id, since)?;
            found = Self::find_revoked_in(&lookup, revoke, revoked_id).cloned();
        }
        self.failures.read(Step::Original, session_id);
        Ok(found)
    }

    /// `m` 是否是最近被撤回的消息：它的某个 ID 记在 `recently_revoked` 中，而且不是撤回很久之后才发的。
    fn is_recently_revoked_original(&self, session_id: &str, m: &ChatMessage) -> bool {
        let prefix = session_id.trim();
        if prefix.is_empty() {
            return false;
        }
        let sent_before = m.create_time.saturating_sub(RECENT_REVOKE_SCAN_SECONDS);
        message_id_tokens(m)
            .iter()
            .filter_map(|t| self.recently_revoked.time_of(prefix, t))
            .any(|revoked_at| sent_before <= revoked_at)
    }

    /// 记下一次撤回涉及的 ID（原消息的、提示中写的和提示自己的服务器 ID），之后读到原消息时不再当新消息推送。
    fn remember_revoked_tokens(
        &mut self,
        session_id: &str,
        original: Option<&ChatMessage>,
        revoked_id: Option<&str>,
        revoke: &ChatMessage,
    ) {
        let prefix = session_id.trim();
        if prefix.is_empty() {
            return;
        }
        let mut tokens: HashSet<String> = HashSet::new();
        let mut add = |v: &str| {
            let n = normalize_id_token(v);
            if !n.is_empty() {
                tokens.insert(n);
            }
        };
        if let Some(o) = original {
            add(&o.server_id_raw);
            add(&o.server_id.to_string());
        }
        if let Some(r) = revoked_id {
            add(r);
        }
        add(&revoke.server_id_raw);
        add(&revoke.server_id.to_string());
        for t in tokens {
            self.recently_revoked
                .remember(prefix, &t, revoke.create_time);
        }
    }

    /// 群 `chatroom_id` 中可信的群昵称，缓存 [`GROUP_NICKNAME_TTL`]。
    /// 读不出来时为空，也不缓存：推送照发，发送者用联系人的名称。
    fn group_nicknames_for(&mut self, chatroom_id: &str) -> HashMap<String, String> {
        if let Some((n, at)) = self.group_nicknames.get(chatroom_id) {
            if at.elapsed() < GROUP_NICKNAME_TTL {
                return n.clone();
            }
        }
        let read = self.hub.open_wcdb_pub().and_then(|wcdb| {
            let nicknames = wcdb.group_nicknames(chatroom_id);
            or_absent(nicknames.map_err(AppError::from_native))
        });
        let Ok(nicks) = read else {
            return HashMap::new();
        };
        let trusted = crate::export_msg::names::build_trusted_group_nicknames(nicks);
        self.group_nicknames
            .insert(chatroom_id.to_string(), (trusted.clone(), Instant::now()));
        trusted
    }

    /// 群消息发送者的显示名：群昵称，其次是联系人的名称，再次是 wxid；
    /// 消息没有发送者时用会话摘要中最后发送者的名称。
    fn resolve_group_source_name(
        &mut self,
        chatroom_id: &str,
        m: &ChatMessage,
        session: &Session,
    ) -> String {
        let sender = m
            .sender_username
            .clone()
            .unwrap_or_default()
            .trim()
            .to_string();
        if sender.is_empty() {
            return session
                .last_sender_display_name
                .clone()
                .unwrap_or_else(|| "未知发送者".into());
        }
        let nicks = self.group_nicknames_for(chatroom_id);
        if let Some(n) = nicks.get(&sender.to_lowercase()).filter(|n| !n.is_empty()) {
            return n.clone();
        }
        self.hub
            .chat_contact_avatar(&sender)
            .map(|c| c.1)
            .filter(|n| !n.is_empty())
            .unwrap_or(sender)
    }

    /// 把 `p` 写成推送事件的 JSON。
    fn payload(&self, p: PushPayload<'_>) -> Value {
        let PushPayload {
            event,
            session_id,
            raw_id,
            avatar,
            group_name,
            source_name,
            content,
            timestamp,
        } = p;
        let mut o = Map::new();
        o.insert("event".into(), json!(event));
        o.insert("sessionId".into(), json!(session_id));
        o.insert("sessionType".into(), json!(session_type(session_id)));
        if let Some(id) = raw_id {
            o.insert("rawid".into(), json!(id));
        }
        if let Some(a) = avatar {
            o.insert("avatarUrl".into(), json!(a));
        }
        if let Some(g) = group_name {
            o.insert("groupName".into(), json!(g));
        }
        o.insert("sourceName".into(), json!(source_name));
        o.insert(
            "content".into(),
            content.map(Value::from).unwrap_or(Value::Null),
        );
        o.insert("timestamp".into(), json!(timestamp));
        Value::Object(o)
    }

    /// 新消息 `m` 的推送事件；会话 ID 或消息键为空时为 `None`。
    fn build_payload(&mut self, session: &Session, m: &ChatMessage) -> Option<Value> {
        let session_id = session.username.trim().to_string();
        if session_id.is_empty() || m.message_key.trim().is_empty() {
            return None;
        }
        let content = message_display_content(m);
        let raw_id = Some(m.server_id_raw.trim().to_string());
        if session_id.ends_with("@chatroom") {
            let info = self.hub.chat_contact_avatar(&session_id);
            let group_name = Some(session.display_name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| info.as_ref().map(|i| i.1.clone()))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| session_id.clone());
            let source = self.resolve_group_source_name(&session_id, m, session);
            let avatar = normalize_avatar(
                session
                    .avatar_url
                    .clone()
                    .or_else(|| info.and_then(|i| i.0)),
            );
            return Some(self.payload(PushPayload {
                event: "message.new",
                session_id: &session_id,
                raw_id,
                avatar,
                group_name: Some(group_name),
                source_name: source,
                content,
                timestamp: m.create_time,
            }));
        }
        let info = self.hub.chat_contact_avatar(&session_id);
        let avatar = normalize_avatar(
            session
                .avatar_url
                .clone()
                .or_else(|| info.as_ref().and_then(|i| i.0.clone())),
        );
        let source = Some(session.display_name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| info.map(|i| i.1))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| session_id.clone());
        Some(self.payload(PushPayload {
            event: "message.new",
            session_id: &session_id,
            raw_id,
            avatar,
            group_name: None,
            source_name: source,
            content,
            timestamp: m.create_time,
        }))
    }

    /// 撤回提示 `m` 的推送事件，内容写明被撤回消息的 ID 和文字，提示里没有这个 ID 时只说有消息被撤回；
    /// 账号自己撤回的不推送（`None`）。被撤回的消息读不出来时也先不推送，提示留到之后（[`Visit::wait_for_original`]）。
    fn build_revoke_payload(
        &mut self,
        session: &Session,
        m: &ChatMessage,
        fetched: &[ChatMessage],
        visit: &mut Visit,
    ) -> Option<Value> {
        let session_id = session.username.trim().to_string();
        if session_id.is_empty() || m.message_key.trim().is_empty() || is_self_revoke(m) {
            return None;
        }
        let revoked_id = extract_revoked_message_id(m);
        let found = match &revoked_id {
            Some(id) => self.find_revoked_original(&session_id, m, fetched, id),
            None => Ok(None),
        };
        let original = match found {
            Ok(original) => original,
            Err(e) => {
                self.warn_of_chat(Step::Original, &session_id, &e);
                if visit.wait_for_original(m.create_time) {
                    return None;
                }
                None
            }
        };
        // 提示里没有被撤回消息的 ID 时，只说有消息被撤回，不带 rawid 和内容（#1358）
        let raw_id = original
            .as_ref()
            .map(|o| normalize_id_token(&o.server_id_raw))
            .filter(|id| !id.is_empty())
            .or_else(|| revoked_id.clone());
        let content = match &raw_id {
            None => "对方撤回了一条消息".to_string(),
            Some(raw_id) => {
                let original_content = match &original {
                    Some(o) => message_display_content(o),
                    None => {
                        let content = if !m.raw_content.is_empty() {
                            &m.raw_content
                        } else {
                            &m.parsed_content
                        };
                        let rep = push_xml_value(content, "replacemsg");
                        (!rep.is_empty() && !rep.contains("撤回了一条消息")).then_some(rep)
                    }
                };
                let safe = original_content
                    .map(|c| c.trim().to_string())
                    .filter(|c| !c.is_empty())
                    .unwrap_or_else(|| "未知内容".into());
                format!("对方撤回了一条消息，rawid：{raw_id}，内容为“{safe}”")
            }
        };
        self.remember_revoked_tokens(&session_id, original.as_ref(), revoked_id.as_deref(), m);
        if session_id.ends_with("@chatroom") {
            let info = self.hub.chat_contact_avatar(&session_id);
            let group_name = Some(session.display_name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| info.as_ref().map(|i| i.1.clone()))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| session_id.clone());
            // 撤回的人先取提示 XML 写明的 `<fromusername>`（与导出的撤回者相同），其次是提示这条消息的发送者，
            // 再次是被撤回的那条消息的发送者；群本身不算，群里标准的撤回提示的 `<session>` 就是群（#1434）。
            // 都没有时 `resolve_group_source_name` 取会话摘要中最后发送者的名称
            let revoker = [
                push_xml_value(&m.raw_content, "fromusername"),
                m.sender_username.clone().unwrap_or_default(),
                original
                    .as_ref()
                    .and_then(|o| o.sender_username.clone())
                    .unwrap_or_default(),
            ]
            .into_iter()
            .map(|s| s.trim().to_string())
            .find(|s| !s.is_empty() && *s != session_id);
            let mut source_msg = m.clone();
            source_msg.sender_username = revoker;
            let source = self.resolve_group_source_name(&session_id, &source_msg, session);
            let avatar = normalize_avatar(
                session
                    .avatar_url
                    .clone()
                    .or_else(|| info.and_then(|i| i.0)),
            );
            return Some(self.payload(PushPayload {
                event: "message.revoke",
                session_id: &session_id,
                raw_id,
                avatar,
                group_name: Some(group_name),
                source_name: source,
                content: Some(content),
                timestamp: m.create_time,
            }));
        }
        let info = self.hub.chat_contact_avatar(&session_id);
        let avatar = normalize_avatar(
            session
                .avatar_url
                .clone()
                .or_else(|| info.as_ref().and_then(|i| i.0.clone())),
        );
        let source = Some(session.display_name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| info.map(|i| i.1))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| session_id.clone());
        Some(self.payload(PushPayload {
            event: "message.revoke",
            session_id: &session_id,
            raw_id,
            avatar,
            group_name: None,
            source_name: source,
            content: Some(content),
            timestamp: m.create_time,
        }))
    }
}

/// 推送事件的各个字段，由 [`PushEngine::payload`] 转成 JSON。
struct PushPayload<'a> {
    event: &'a str,
    session_id: &'a str,
    /// 消息的服务器 ID；撤回提示里没有被撤回消息的 ID 时为 `None`，推送里不带 `rawid`。
    raw_id: Option<String>,
    avatar: Option<String>,
    group_name: Option<String>,
    source_name: String,
    content: Option<String>,
    timestamp: i64,
}

/// 带重放缓冲的 SSE 广播。
///
/// 每个事件分配一个递增的 ID，保留最近 10 分钟、最多 1000 个，可以重放给带 `Last-Event-ID` 重连的客户端。
pub struct PushBroker {
    inner: std::sync::Mutex<BrokerInner>,
    tx: broadcast::Sender<(u64, std::sync::Arc<String>)>,
}

/// 只显示订阅者的数量；缓冲区中是推送过的消息，不显示。
impl std::fmt::Debug for PushBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushBroker")
            .field("receivers", &self.tx.receiver_count())
            .finish_non_exhaustive()
    }
}

/// 最后分配的 ID 和重放缓冲区（ID、SSE 文字、加入的时间）。
struct BrokerInner {
    next_id: u64,
    buffer: std::collections::VecDeque<(u64, std::sync::Arc<String>, Instant)>,
}

/// 重放缓冲区中的事件保留的时间。
const REPLAY_TTL: Duration = Duration::from_secs(10 * 60);
/// 重放缓冲区最多保留的事件数。
const REPLAY_LIMIT: usize = 1000;

impl PushBroker {
    /// ID 从 1 开始的广播。
    pub fn new() -> std::sync::Arc<Self> {
        Self::after(0)
    }

    /// ID 从现在的 Unix 毫秒时间开始：客户端带着上一次运行的 `Last-Event-ID` 连接到重启后的服务时，
    /// 这个 ID 小于本次运行的所有 ID，因此不会漏掉事件。
    pub fn from_now() -> std::sync::Arc<Self> {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        Self::after(millis)
    }

    /// 最后一个 ID 为 `last` 的广播，下一个事件的 ID 是 `last + 1`。
    fn after(last: u64) -> std::sync::Arc<Self> {
        let (tx, _) = broadcast::channel(512);
        std::sync::Arc::new(Self {
            inner: std::sync::Mutex::new(BrokerInner {
                next_id: last,
                buffer: Default::default(),
            }),
            tx,
        })
    }

    /// 删掉缓冲区中早于 [`REPLAY_TTL`] 的事件。
    fn prune(inner: &mut BrokerInner) {
        let now = Instant::now();
        while inner
            .buffer
            .front()
            .is_some_and(|(_, _, at)| now.duration_since(*at) > REPLAY_TTL)
        {
            inner.buffer.pop_front();
        }
    }

    /// 把 `payload` 作为 SSE 事件发给每个订阅者，事件名取它的 `event`（没有或不合规时为 `message.new`），
    /// 带上下一个 ID，并保留以便重放。
    pub fn broadcast(&self, payload: &Value) {
        let name = payload
            .get("event")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| rx(r"^[a-zA-Z0-9._-]+$").is_match(n))
            .unwrap_or("message.new")
            .to_string();
        let mut inner = self.inner.lock_or_panic();
        inner.next_id += 1;
        let id = inner.next_id;
        let body = std::sync::Arc::new(format!(
            "id: {id}\nevent: {name}\ndata: {}\n\n",
            serde_json::to_string(payload).unwrap_or_default()
        ));
        Self::prune(&mut inner);
        inner.buffer.push_back((id, body.clone(), Instant::now()));
        while inner.buffer.len() > REPLAY_LIMIT {
            inner.buffer.pop_front();
        }
        drop(inner);
        let _ = self.tx.send((id, body));
    }

    /// 从现在起的事件的接收端，每个事件是它的 ID 和 SSE 文字。
    pub fn subscribe(&self) -> broadcast::Receiver<(u64, std::sync::Arc<String>)> {
        self.tx.subscribe()
    }

    /// 缓冲区中比 `last_id` 新的事件；`last_id` 为 0 时为全部。
    pub fn replay_since(&self, last_id: u64) -> Vec<(u64, std::sync::Arc<String>)> {
        let mut inner = self.inner.lock_or_panic();
        Self::prune(&mut inner);
        inner
            .buffer
            .iter()
            .filter(|(id, _, _)| last_id == 0 || *id > last_id)
            .map(|(id, body, _)| (*id, body.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, TestDir};

    fn row(local_id: i64, create_time: i64, local_type: i64, content: &str) -> MsgRow {
        MsgRow {
            local_id,
            create_time: Some(create_time),
            local_type,
            content: content.into(),
            ..MsgRow::default()
        }
    }

    fn msg(rows: Vec<MsgRow>) -> Vec<ChatMessage> {
        chat_msg::map_msg_rows(rows, "wxid_bob", "wxid_me")
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意消息 ID 规范化一次就到底，前导零、正负号和空白不影响；0 和空白没有 ID。推送按它判断两条是不是同一条，
        /// 撤回提示里写的 ID 与原消息的服务器 ID 因此对得上，不论提示有没有转义、ID 放不放在 CDATA 里。
        #[test]
        fn any_message_id_is_normalized_once_for_all(
            id in proptest::prop_oneof![proptest::strategy::Just(0_i64), 1..=i64::MAX],
            zeros in "-?0{0,3}",
            space in " {0,2}",
            text in "\\PC{0,8}",
            escaped in proptest::bool::ANY,
            cdata in proptest::bool::ANY,
        ) {
            let want = if id == 0 { String::new() } else { id.to_string() };
            proptest::prop_assert_eq!(&normalize_id_token(&format!("{space}{zeros}{id}{space}")), &want);
            let token = normalize_id_token(&text);
            proptest::prop_assert_eq!(&normalize_id_token(&token), &token);
            let written = if cdata { format!("<![CDATA[{id}]]>") } else { id.to_string() };
            let mut xml = format!(
                "<sysmsg type=\"revokemsg\"><revokemsg><session>a</session><newmsgid>{written}</newmsgid></revokemsg></sysmsg>"
            );
            if escaped {
                xml = crate::message::xml::samples::Form::Named.write(&xml);
            }
            let notice = msg(vec![row(9, 100, 10002, &xml)]).remove(0);
            proptest::prop_assert_eq!(extract_revoked_message_id(&notice).unwrap_or_default(), want.as_str());
            let mut original = msg(vec![row(3, 90, 1, "hi")]).remove(0);
            original.server_id = id;
            original.server_id_raw = id.to_string();
            proptest::prop_assert!(want.is_empty() || message_id_tokens(&original).contains(&want));
        }
    }

    #[test]
    fn revoke_detection_and_original_lookup() {
        let m = msg(vec![
            MsgRow {
                server_id: Some(555),
                sender: Some("wxid_bob".into()),
                ..row(1, 100, 1, "wxid_bob:\nsecret")
            },
            MsgRow {
                sender: Some("wxid_bob".into()),
                ..row(
                    2,
                    101,
                    10002,
                    r#"<sysmsg type="revokemsg"><revokemsg><newmsgid>555</newmsgid><replacemsg><![CDATA["Bob" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"#,
                )
            },
        ]);
        assert!(!is_revoke_system_message(&m[0]));
        assert!(is_revoke_system_message(&m[1]));
        assert_eq!(extract_revoked_message_id(&m[1]).as_deref(), Some("555"));
        let found = PushEngine::find_revoked_in(&m, &m[1], "555").unwrap();
        assert_eq!(found.local_id, 1);
        assert_eq!(message_display_content(found).as_deref(), Some("secret"));
        // 只按 ID 找：别的 ID 和空的 ID 都不拿之前最近的一条对方消息顶替（#1358）
        assert!(PushEngine::find_revoked_in(&m, &m[1], "556").is_none());
        assert!(PushEngine::find_revoked_in(&m, &m[1], "").is_none());
    }

    #[test]
    fn only_system_notices_are_revoke_notices() {
        let quote = "<msg><appmsg><title>刚才谁撤回了一条消息？</title><type>57</type><refermsg><svrid>555</svrid><content>明天几点出发？</content></refermsg></appmsg></msg>";
        let pasted_xml =
            r#"<sysmsg type="revokemsg"><revokemsg><newmsgid>555</newmsgid></revokemsg></sysmsg>"#;
        let texts = msg(vec![
            row(1, 100, 1, "刚才谁撤回了一条消息？"),
            row(2, 100, 1, "你撤回了一条消息吗"),
            row(3, 100, 1, "我看到 revokemsg 了"),
            row(4, 100, 1, "对方尝试撤回此消息"),
            row(5, 100, 1, pasted_xml),
            row(6, 100, 49, quote),
            row(7, 100, 8_589_934_592_049, quote),
        ]);
        for m in &texts {
            assert!(
                !is_revoke_system_message(m),
                "type {} {:?}",
                m.local_type,
                m.raw_content
            );
            assert!(
                !is_self_revoke(m),
                "type {} {:?}",
                m.local_type,
                m.raw_content
            );
        }

        let notices = msg(vec![
            row(
                1,
                100,
                10002,
                r#"<sysmsg type="revokemsg"><revokemsg><newmsgid>555</newmsgid><replacemsg><![CDATA["Bob" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"#,
            ),
            MsgRow {
                server_id: Some(556),
                ..row(2, 100, 10000, "\"Bob\" 撤回了一条消息")
            },
            // 类型的高 32 位是标志位，按基础类型判断
            row(3, 100, (1 << 32) | 10000, "\"Bob\" 撤回了一条消息"),
            row(4, 100, 10000, "你撤回了一条消息"),
            // 没有 `<sysmsg>` 外壳的英文提示
            row(
                5,
                100,
                10002,
                r#"<revokemsg><content>"Bob" recalled a message</content><revoketime>0</revoketime></revokemsg>"#,
            ),
        ]);
        for m in &notices {
            assert!(
                is_revoke_system_message(m),
                "type {} {:?}",
                m.local_type,
                m.raw_content
            );
        }
        assert_eq!(
            extract_revoked_message_id(&notices[0]).as_deref(),
            Some("555")
        );
        assert_eq!(
            extract_revoked_message_id(&notices[1]),
            None,
            "a notice naming no message has no revoked id, not its own server id"
        );
        assert!(!is_self_revoke(&notices[1]));
        assert!(is_self_revoke(&notices[3]));
    }

    #[test]
    fn broker_assigns_ids_and_replays() {
        let b = PushBroker::new();
        let mut rx = b.subscribe();
        b.broadcast(&json!({"event": "message.new", "content": "a"}));
        b.broadcast(&json!({"event": "bad event!", "content": "b"}));
        let first = rx.try_recv().unwrap();
        assert_eq!(first.0, 1);
        assert!(first.1.starts_with("id: 1\nevent: message.new\ndata: {"));
        let all = b.replay_since(0);
        assert_eq!(all.len(), 2);
        assert!(
            all[1].1.contains("event: message.new"),
            "invalid event names fall back to message.new"
        );
        let after = b.replay_since(1);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].0, 2);
    }

    /// 重放缓冲区只保留最近的 1000 个事件；`from_now` 的 ID 从现在的 Unix 毫秒时间接着编，
    /// 比重启之前的任何 ID 都大。
    #[test]
    fn the_replay_buffer_keeps_the_latest_thousand_events() {
        let b = PushBroker::new();
        for i in 0..=REPLAY_LIMIT {
            b.broadcast(&json!({"event": "message.new", "content": i}));
        }
        let all = b.replay_since(0);
        assert_eq!(all.len(), REPLAY_LIMIT);
        assert_eq!((all[0].0, all[REPLAY_LIMIT - 1].0), (2, 1001));
        let data = all[0].1.split_once("data: ").unwrap().1.trim_end();
        assert_eq!(serde_json::from_str::<Value>(data).unwrap()["content"], 1);
        let millis = || {
            let since = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            u64::try_from(since.as_millis()).unwrap()
        };
        let before = millis();
        let restarted = PushBroker::from_now();
        restarted.broadcast(&json!({"event": "message.new"}));
        let id = restarted.replay_since(0)[0].0;
        assert!(id > before && id <= millis() + 1, "{before} {id}");
        assert!(restarted.replay_since(id).is_empty());
    }

    #[test]
    fn display_content_per_type() {
        let m = msg(vec![
            row(1, 1, 3, "<msg/>"),
            row(
                2,
                1,
                49,
                "<msg><appmsg><title>[视频号] T</title><type>5</type><url>http://x</url></appmsg></msg>",
            ),
            row(3, 1, 1, "wxid_a:\nhi"),
        ]);
        assert_eq!(message_display_content(&m[0]).as_deref(), Some("[图片]"));
        assert_eq!(message_display_content(&m[1]).as_deref(), Some("T"));
        assert_eq!(message_display_content(&m[2]).as_deref(), Some("hi"));
    }

    #[test]
    fn a_scan_reads_private_chats_whose_summary_did_not_change() {
        let session = |username: &str| Session {
            username: username.into(),
            last_timestamp: Some(100),
            unread_count: Some(0),
            last_msg_type: 1,
            summary: "hi".into(),
            display_name: String::new(),
            avatar_url: None,
            last_sender_display_name: None,
        };
        let prev = Baseline {
            last_timestamp: 100,
            unread_count: Some(0),
        };
        for username in ["wxid_bob", "bob", "a@chatroom", "gh_x"] {
            assert!(
                PushEngine::should_scan_message_backed(Some(&prev), &session(username)),
                "{username}"
            );
        }
        assert!(!PushEngine::should_scan_message_backed(
            Some(&prev),
            &session("@placeholder_foldgroup")
        ));
        assert!(!PushEngine::should_scan_message_backed(None, &session("")));
    }

    const ME: &str = "wxid_me_ab12";
    const PEER: &str = "wxid_bob";

    /// 合成账号上的引擎，`PEER` 的会话中有 `messages`，基线停在时间 100：
    /// 下一次 [`PushEngine::flush`] 读这之后的消息。
    fn engine_after_100(root: &TestDir, summary: &str, messages: Vec<MsgSpec>) -> PushEngine {
        let unread =
            i64::try_from(messages.iter().filter(|m| m.create_time > 100).count()).unwrap();
        let mut engine = engine_with(root, summary, messages, unread);
        engine.baseline.insert(
            PEER.into(),
            Baseline {
                last_timestamp: 100,
                unread_count: Some(0),
            },
        );
        engine
    }

    /// 合成账号上的引擎，`PEER` 的会话中有 `messages`、显示 `unread` 条未读，没有基线：
    /// 会话在推送开始后才出现。
    fn engine_with(
        root: &TestDir,
        summary: &str,
        messages: Vec<MsgSpec>,
        unread: i64,
    ) -> PushEngine {
        engine_on(
            root,
            |fixture| {
                fixture.contact_db(
                    &[
                        ContactSpec::new(ME, 1, "Me"),
                        ContactSpec::new(PEER, 1, "Bob"),
                    ],
                    &[],
                );
                write_peer(fixture, summary, messages, unread);
            },
            |_| {},
        )
    }

    /// 写入 `PEER` 的会话：会话中有 `messages`，显示 `unread` 条未读，最后时间是其中最晚的。
    /// 重写 [`engine_with`] 建的账号时用 `Fixture::open` 打开它。
    fn write_peer(fixture: &Fixture, summary: &str, messages: Vec<MsgSpec>, unread: i64) {
        let last = messages.iter().map(|m| m.create_time).max().unwrap_or(0);
        fixture.session_db(&[SessionSpec {
            username: PEER,
            summary,
            last_timestamp: last,
            unread,
            last_msg_type: messages.last().map_or(1, |m| m.local_type),
            ..Default::default()
        }]);
        fixture.message_shard(0, &[(PEER, messages)]);
    }

    /// 重写 [`engine_with`] 在 `root` 下建的账号中 `PEER` 的会话，见 [`write_peer`]。
    fn rewrite_peer(root: &TestDir, summary: &str, messages: Vec<MsgSpec>, unread: i64) {
        write_peer(
            &Fixture::open(&root.path().join("data"), ME),
            summary,
            messages,
            unread,
        );
    }

    /// 合成账号上的引擎：账号由 `build` 写入，配置由 `tweak` 修改；基线已就绪，但还没有记下任何会话。
    fn engine_on(
        root: &TestDir,
        build: impl FnOnce(&Fixture),
        tweak: impl FnOnce(&mut crate::config::ConfigStore),
    ) -> PushEngine {
        let fixture = Fixture::new(&root.path().join("data"), ME);
        build(&fixture);
        let ctx = crate::config::AppContext {
            home_dir: root.path().join("home"),
            config_path: root.path().join("home/config.json"),
            version: "test".into(),
        };
        std::fs::create_dir_all(&ctx.home_dir).unwrap();
        let mut config = crate::config::ConfigStore::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
        profile.decrypt_key = Some(fixture.key_hex());
        profile.wxid = Some(ME.into());
        tweak(&mut config);
        let mut engine = PushEngine::new(ServiceHub::new(ctx, config));
        engine.baseline_ready = true;
        engine
    }

    const ROOM: &str = "room1@chatroom";
    const CAROL: &str = "wxid_carol";

    /// 群 `ROOM`（「周末爬山」，有头像）：Bob 的群昵称是「Bob in room」；Carol 没有群昵称，备注是「Caz」；
    /// 账号自己也在群里。会话中有 `messages`，显示 `unread` 条未读，会话表记下的最后发送者的名字是 `last_sender`。
    fn group_world(f: &Fixture, messages: Vec<MsgSpec>, unread: i64, last_sender: &str) {
        let last = messages
            .last()
            .map_or((0, 1), |m| (m.create_time, m.local_type));
        f.session_db(&[SessionSpec {
            username: ROOM,
            summary: "最后一条",
            last_timestamp: last.0,
            unread,
            last_msg_type: last.1,
            last_sender_display_name: last_sender,
            ..Default::default()
        }]);
        f.contact_db(
            &[
                ContactSpec::new(ME, 1, "Me"),
                ContactSpec {
                    remark: "Bobby",
                    ..ContactSpec::new(PEER, 1, "Bob")
                },
                ContactSpec {
                    remark: "Caz",
                    ..ContactSpec::new(CAROL, 1, "Carol")
                },
                ContactSpec {
                    avatar: "https://example.com/room.png",
                    ..ContactSpec::new(ROOM, 2, "周末爬山")
                },
            ],
            &[RoomSpec {
                username: ROOM,
                owner: PEER,
                members: &[(ME, ""), (PEER, "Bob in room"), (CAROL, "")],
            }],
        );
        f.message_shard(0, &[(ROOM, messages)]);
    }

    /// 撤回提示的 XML：`newmsgid` 是被撤回消息的服务器 ID，没有给出时提示里只有 `msgid`（`msgid` 给出时）。
    fn revoke_xml(newmsgid: Option<i64>, msgid: Option<i64>, extra: &str) -> String {
        let id = |tag: &str, v: Option<i64>| {
            v.map(|v| format!("<{tag}>{v}</{tag}>")).unwrap_or_default()
        };
        format!(
            "<sysmsg type=\"revokemsg\"><revokemsg>{extra}{}{}<replacemsg><![CDATA[\"Bob\" 撤回了一条消息]]>\
             </replacemsg></revokemsg></sysmsg>",
            id("msgid", msgid),
            id("newmsgid", newmsgid)
        )
    }

    /// 群里的新消息带群名和发送者：发送者先取群昵称，其次取联系人的备注或昵称，都没有时为 wxid；
    /// 头像是群的头像。看不出发送者的消息取会话表记下的最后发送者的名字。
    #[test]
    fn a_group_message_names_the_group_and_its_sender() {
        let root = TestDir::new("weflow-push-group");
        let messages = vec![
            MsgSpec::text(1, PEER, 100, "wxid_bob:\n上周的照片"),
            MsgSpec::text(2, PEER, 101, "wxid_bob:\n周六几点集合？"),
            MsgSpec::text(3, CAROL, 102, "wxid_carol:\n八点"),
            MsgSpec::text(4, "wxid_ghost", 103, "wxid_ghost:\n我也去"),
            MsgSpec::text(5, "", 104, "带上水"),
        ];
        let mut engine = engine_on(&root, |f| group_world(f, messages, 4, "Dave"), |_| {});
        engine.baseline.insert(
            ROOM.into(),
            Baseline {
                last_timestamp: 100,
                unread_count: Some(0),
            },
        );
        let pushed = engine.flush(false);
        let named: Vec<(&str, &str)> = pushed
            .iter()
            .map(|p| {
                (
                    p["sourceName"].as_str().unwrap(),
                    p["content"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            named,
            [
                ("Bob in room", "周六几点集合？"),
                ("Caz", "八点"),
                ("wxid_ghost", "我也去"),
                ("Dave", "带上水"),
            ]
        );
        for p in &pushed {
            assert_eq!(
                (
                    &p["event"],
                    &p["sessionId"],
                    &p["sessionType"],
                    &p["groupName"],
                    &p["avatarUrl"]
                ),
                (
                    &json!("message.new"),
                    &json!(ROOM),
                    &json!("group"),
                    &json!("周末爬山"),
                    &json!("https://example.com/room.png")
                ),
                "{p}"
            );
        }
        assert_eq!(
            (&pushed[0]["rawid"], &pushed[0]["timestamp"]),
            (&json!("1002"), &json!(101))
        );
        assert!(engine.flush(true).is_empty(), "pushed once");
    }

    /// 会话表没有记下最后发送者的名字时，看不出发送者的群消息的发送者为「未知发送者」。
    #[test]
    fn a_group_message_of_no_known_sender_is_from_someone_unknown() {
        let root = TestDir::new("weflow-push-group-unknown");
        let messages = vec![MsgSpec::text(1, "", 101, "带上水")];
        let mut engine = engine_on(&root, |f| group_world(f, messages, 1, ""), |_| {});
        engine.baseline.insert(
            ROOM.into(),
            Baseline {
                last_timestamp: 100,
                unread_count: Some(0),
            },
        );
        let pushed = engine.flush(false);
        assert_eq!(events(&pushed), [("message.new", "带上水")]);
        assert_eq!(pushed[0]["sourceName"], "未知发送者");
    }

    /// 群里的撤回提示写明撤回的人（`<fromusername>`）时，推送的发送者是他在群里的名字；
    /// 同一批里被撤回的那条消息不再推送，它的文字写在撤回的推送里。
    #[test]
    fn a_group_revoke_names_who_revoked_and_what() {
        let root = TestDir::new("weflow-push-group-revoke");
        let revoked = MsgSpec::text(2, PEER, 101, "wxid_bob:\n周六几点集合？");
        let notice = MsgSpec::text(
            3,
            "",
            102,
            &revoke_xml(
                Some(revoked.server_id),
                None,
                &format!("<fromusername>{PEER}</fromusername><session>{ROOM}</session>"),
            ),
        )
        .of_type(10002);
        let messages = vec![
            MsgSpec::text(1, CAROL, 100, "wxid_carol:\n早"),
            revoked,
            notice,
        ];
        let mut engine = engine_on(&root, |f| group_world(f, messages, 2, ""), |_| {});
        engine.baseline.insert(
            ROOM.into(),
            Baseline {
                last_timestamp: 100,
                unread_count: Some(0),
            },
        );
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1002，内容为“周六几点集合？”"
            )]
        );
        assert_eq!(
            (
                &pushed[0]["sourceName"],
                &pushed[0]["groupName"],
                &pushed[0]["rawid"]
            ),
            (&json!("Bob in room"), &json!("周末爬山"), &json!("1002"))
        );
    }

    /// 群里标准的撤回提示没有 `<fromusername>`，`<session>` 是群本身：推送的发送者按其他群消息的规则取，
    /// 先取提示这条消息的发送者（不是群本身时），其次取被撤回的那条消息的发送者，
    /// 都没有时取会话表记下的最后发送者的名字，不取群名（#1434）。
    #[test]
    fn a_group_revoke_without_fromusername_names_a_member_not_the_group() {
        // 各项依次是提示的发送者、被撤回的消息是否在会话中、推送的发送者
        for (i, (notice_sender, with_original, source)) in [
            (CAROL, true, "Caz"),
            ("", true, "Bob in room"),
            (ROOM, true, "Bob in room"),
            ("", false, "Dave"),
        ]
        .into_iter()
        .enumerate()
        {
            let root = TestDir::new(&format!("weflow-push-group-revoke-session-{i}"));
            let revoked = MsgSpec::text(2, PEER, 101, "wxid_bob:\n周六几点集合？");
            let revoked_id = if with_original {
                revoked.server_id
            } else {
                9_999
            };
            let notice = MsgSpec::text(
                3,
                notice_sender,
                102,
                &revoke_xml(
                    Some(revoked_id),
                    None,
                    &format!("<session>{ROOM}</session>"),
                ),
            )
            .of_type(10002);
            let mut messages = vec![MsgSpec::text(1, CAROL, 100, "wxid_carol:\n早")];
            if with_original {
                messages.push(revoked);
            }
            messages.push(notice);
            let mut engine = engine_on(&root, |f| group_world(f, messages, 2, "Dave"), |_| {});
            engine.baseline.insert(
                ROOM.into(),
                Baseline {
                    last_timestamp: 100,
                    unread_count: Some(0),
                },
            );
            let pushed = engine.flush(false);
            let pushed: Vec<_> = pushed
                .iter()
                .filter(|p| p["event"] == "message.revoke")
                .collect();
            assert_eq!(pushed.len(), 1, "case {i}: {pushed:?}");
            assert_eq!(
                (&pushed[0]["sourceName"], &pushed[0]["groupName"]),
                (&json!(source), &json!("周末爬山")),
                "case {i}: {}",
                pushed[0]
            );
        }
    }

    /// 被撤回的消息早于这一轮读到的消息（推送开始之前收到、之后才撤回）时，按提示中的服务器 ID 在数据库中找到它。
    #[test]
    fn a_revoke_finds_an_older_message_by_its_server_id() {
        let root = TestDir::new("weflow-push-revoke-older");
        let revoked = MsgSpec::text(1, PEER, 40, "早上好");
        let notice = MsgSpec::text(
            3,
            PEER,
            150,
            &revoke_xml(Some(revoked.server_id), Some(1), ""),
        )
        .of_type(10002);
        let messages = vec![revoked, MsgSpec::text(2, PEER, 60, "在吗"), notice];
        let mut engine = engine_after_100(&root, "\"Bob\" 撤回了一条消息", messages);
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1001，内容为“早上好”"
            )]
        );
        assert_eq!(
            (
                &pushed[0]["rawid"],
                &pushed[0]["sourceName"],
                &pushed[0]["sessionType"]
            ),
            (&json!("1001"), &json!("Bob"), &json!("other"))
        );
        assert!(pushed[0].get("groupName").is_none(), "{}", pushed[0]);
    }

    /// 提示中的 ID 不是被撤回消息的服务器 ID（这里是它的本地 ID）时，按服务器 ID 查不到，
    /// 改在提示之前 5 分钟内的消息中按消息的各个 ID 找。
    #[test]
    fn a_revoke_naming_another_id_is_matched_among_the_messages_just_before() {
        let root = TestDir::new("weflow-push-revoke-context");
        let notice = MsgSpec::text(3, PEER, 150, &revoke_xml(None, Some(1), "")).of_type(10002);
        let messages = vec![
            MsgSpec::text(1, PEER, 40, "早上好"),
            MsgSpec::text(2, PEER, 60, "在吗"),
            notice,
        ];
        let mut engine = engine_after_100(&root, "\"Bob\" 撤回了一条消息", messages);
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1001，内容为“早上好”"
            )]
        );
    }

    /// 撤回提示的时间早于基线时，读新消息读不到它：未读数减少、摘要显示撤回时，扫描最近的撤回提示，把它推送出去；
    /// 找不到被撤回的消息时内容为「未知内容」。
    #[test]
    fn a_revoke_older_than_the_baseline_is_found_by_the_scan_when_unread_drops() {
        let root = TestDir::new("weflow-push-revoke-scan");
        let now = chrono::Utc::now().timestamp();
        let notice =
            MsgSpec::text(1, PEER, now - 100, &revoke_xml(Some(9_999), None, "")).of_type(10002);
        let later = MsgSpec::text(2, PEER, now - 50, "还在吗");
        let mut engine = engine_with(&root, "\"Bob\" 撤回了一条消息", vec![notice, later], 1);
        engine.baseline.insert(
            PEER.into(),
            Baseline {
                last_timestamp: now - 50,
                unread_count: Some(2),
            },
        );
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：9999，内容为“未知内容”"
            )]
        );
        assert_eq!(engine.baseline[PEER].unread_count, Some(1));
        assert!(engine.flush(false).is_empty(), "pushed once");
    }

    /// `message_push_filter_mode` 为 `whitelist` 时只推送名单中的会话，为 `blacklist` 时不推送名单中的会话，
    /// 为其他值时推送全部。
    #[test]
    fn the_filter_list_decides_which_chats_are_pushed() {
        for (mode, list, pushed) in [
            ("whitelist", vec![PEER], true),
            ("whitelist", vec![CAROL], false),
            ("whitelist", vec![], false),
            ("blacklist", vec![PEER], false),
            ("blacklist", vec![CAROL], true),
            ("all", vec![PEER], true),
        ] {
            let root = TestDir::new("weflow-push-filter");
            let mut engine = engine_on(
                &root,
                |f| {
                    f.session_db(&[SessionSpec {
                        username: PEER,
                        summary: "新消息",
                        last_timestamp: 101,
                        unread: 1,
                        last_msg_type: 1,
                        ..Default::default()
                    }]);
                    f.contact_db(&[ContactSpec::new(PEER, 1, "Bob")], &[]);
                    f.message_shard(0, &[(PEER, vec![MsgSpec::text(1, PEER, 101, "新消息")])]);
                },
                |config| {
                    config
                        .set_key(None, "message_push_filter_mode", json!(mode))
                        .unwrap();
                    config
                        .set_key(None, "message_push_filter_list", json!(list))
                        .unwrap();
                },
            );
            engine.baseline.insert(
                PEER.into(),
                Baseline {
                    last_timestamp: 100,
                    unread_count: Some(0),
                },
            );
            assert_eq!(!engine.flush(false).is_empty(), pushed, "{mode} {list:?}");
        }
    }

    /// 推送开始时的第一轮只记下每个会话的基线，不推送已有的消息；之后没有变化的会话也不推送。
    /// 引擎的调试输出只有会话数和基线是否就绪，不含配置里的密钥。
    #[test]
    fn the_first_pass_only_takes_the_baseline() {
        let root = TestDir::new("weflow-push-first-pass");
        let messages = vec![
            MsgSpec::text(1, PEER, 1_000, "旧消息"),
            MsgSpec::text(2, PEER, 1_060, "未读的旧消息"),
        ];
        let mut engine = engine_with(&root, "未读的旧消息", messages, 1);
        engine.baseline_ready = false;
        assert!(engine.flush(false).is_empty());
        assert!(engine.baseline_ready);
        assert_eq!(engine.baseline[PEER].last_timestamp, 1_060);
        assert!(engine.flush(true).is_empty());
        let key = Fixture::open(&root.path().join("data"), ME).key_hex();
        for shown in [format!("{engine:?}"), format!("{:?}", engine.hub)] {
            assert!(!shown.contains(&key), "{shown}");
        }
        assert!(format!("{engine:?}").contains("sessions: 1"));
    }

    /// 账号还没有配置好时读不到会话列表：`bootstrap` 返回 `false`，每一轮什么也不推送，基线也不算就绪。
    #[test]
    fn without_an_account_nothing_is_pushed() {
        let root = TestDir::new("weflow-push-no-account");
        let ctx = crate::config::AppContext {
            home_dir: root.path().join("home"),
            config_path: root.path().join("home/config.json"),
            version: "test".into(),
        };
        let mut engine =
            PushEngine::new(ServiceHub::new(ctx, crate::config::ConfigStore::default()));
        assert!(!engine.bootstrap());
        assert!(engine.flush(true).is_empty());
        assert!(!engine.baseline_ready);
    }

    /// 推送开始后才出现的会话，不论历史多长，只按顺序推送对方发的最新几条未读消息；下一轮不再重复推送（#1229）。
    #[test]
    fn a_new_conversation_pushes_only_its_unread_messages() {
        let texts = |pushed: &[Value]| -> Vec<String> {
            events(pushed)
                .iter()
                .map(|(event, content)| format!("{event} {content}"))
                .collect()
        };
        let history = |n: i64| -> Vec<MsgSpec> {
            (1..=n)
                .map(|i| MsgSpec::text(i, PEER, 1_000 + i, &format!("旧消息 {i}")))
                .collect()
        };
        for (name, old, unread) in [("short", 4, 1), ("long", 1_200, 1)] {
            let root = TestDir::new(&format!("weflow-push-new-session-{name}"));
            let mut messages = history(old);
            messages.push(MsgSpec::text(old + 1, PEER, 5_000, "新消息"));
            let mut engine = engine_with(&root, "新消息", messages, unread);
            assert_eq!(
                texts(&engine.flush(false)),
                ["message.new 新消息"],
                "{name}"
            );
            assert!(engine.flush(true).is_empty(), "{name}");
        }

        let root = TestDir::new("weflow-push-new-session-three");
        let mut messages = history(5);
        messages.push(MsgSpec::text(6, ME, 2_000, "我说的"));
        messages.extend((7..=9).map(|i| MsgSpec::text(i, PEER, 3_000 + i, &format!("新消息 {i}"))));
        let mut engine = engine_with(&root, "新消息 9", messages, 3);
        assert_eq!(
            texts(&engine.flush(false)),
            [
                "message.new 新消息 7",
                "message.new 新消息 8",
                "message.new 新消息 9"
            ]
        );
    }

    /// 出现时没有未读消息的会话什么也不推送，扫描读到它时也一样（#1229）。
    #[test]
    fn a_new_conversation_with_nothing_unread_pushes_nothing() {
        let root = TestDir::new("weflow-push-new-session-read");
        let messages = (1..=3)
            .map(|i| MsgSpec::text(i, PEER, 1_000 + i, &format!("旧消息 {i}")))
            .collect();
        let mut engine = engine_with(&root, "旧消息 3", messages, 0);
        assert!(engine.flush(true).is_empty());
    }

    /// 会话第一次查看时，分不清与基线同一秒的对方消息是不是新的：未读数的增量减去更晚的新消息数，
    /// 剩下的配额给同一秒中最后的几条；自己发的和基线之前的消息不推送。
    #[test]
    fn messages_in_the_baseline_second_are_pushed_within_the_unread_quota() {
        // 各项依次是基线之后的消息、推送的文字
        for (i, (later, pushed)) in [
            (vec![], vec!["二", "三"]),
            (vec![MsgSpec::text(6, PEER, 101, "四")], vec!["三", "四"]),
        ]
        .into_iter()
        .enumerate()
        {
            let root = TestDir::new(&format!("weflow-push-same-second-{i}"));
            let mut messages = vec![
                MsgSpec::text(1, PEER, 99, "更早"),
                MsgSpec::text(2, PEER, 100, "一"),
                MsgSpec::text(3, PEER, 100, "二"),
                MsgSpec::text(4, ME, 100, "我说的"),
                MsgSpec::text(5, PEER, 100, "三"),
            ];
            messages.extend(later);
            let mut engine = engine_with(&root, "三", messages, 2);
            engine.baseline.insert(
                PEER.into(),
                Baseline {
                    last_timestamp: 100,
                    unread_count: Some(0),
                },
            );
            let first = engine.flush(false);
            let texts: Vec<&str> = events(&first).iter().map(|e| e.1).collect();
            assert_eq!(texts, pushed, "case {i}");
            assert!(engine.flush(true).is_empty(), "case {i}: pushed once");
        }
    }

    /// 查看过的会话中，与上一条同一秒到的新消息既不改变最后时间，也不改变未读数（正在阅读的聊天）：
    /// 摘要没变时不读，扫描读到它时照常推送。
    #[test]
    fn a_message_in_the_second_of_the_last_pushed_one_is_pushed_by_the_scan() {
        let root = TestDir::new("weflow-push-same-second-primed");
        let first = MsgSpec::text(1, PEER, 101, "一");
        let mut engine = engine_after_100(&root, "一", vec![first.clone()]);
        assert_eq!(events(&engine.flush(false)), [("message.new", "一")]);
        rewrite_peer(
            &root,
            "二",
            vec![first, MsgSpec::text(2, PEER, 101, "二")],
            1,
        );
        assert!(engine.flush(false).is_empty());
        assert_eq!(events(&engine.flush(true)), [("message.new", "二")]);
        assert!(engine.flush(true).is_empty(), "pushed once");
    }

    /// 未读数增加了，却没读到那么多对方的新消息（数据库还没写完）时，推送读到的，基线不动，下一轮再查；
    /// 读到的条数够了，基线才推进到最新的消息和当前的未读数。
    #[test]
    fn a_pass_reading_fewer_messages_than_unread_grew_is_retried() {
        let new = || MsgSpec::text(1, PEER, 101, "新消息");
        let old = MsgSpec::text(1, PEER, 50, "旧消息");
        // 各项依次是会话中的消息、会话显示的未读数、推送的文字、之后的基线（时间、未读数）
        for (i, (message, unread, pushed, baseline)) in [
            (new(), 1, vec!["新消息"], (101, 1)),
            (new(), 3, vec!["新消息"], (100, 0)),
            (old, 1, vec![], (100, 0)),
        ]
        .into_iter()
        .enumerate()
        {
            let root = TestDir::new(&format!("weflow-push-retry-{i}"));
            let mut engine = engine_with(&root, "新消息", vec![message], unread);
            engine.baseline.insert(
                PEER.into(),
                Baseline {
                    last_timestamp: 100,
                    unread_count: Some(0),
                },
            );
            let first = engine.flush(false);
            let texts: Vec<&str> = events(&first).iter().map(|e| e.1).collect();
            assert_eq!(texts, pushed, "case {i}");
            let after = engine.baseline[PEER];
            assert_eq!(
                (after.last_timestamp, after.unread_count.unwrap()),
                baseline,
                "case {i}"
            );
            assert!(engine.flush(false).is_empty(), "case {i}: pushed once");
        }
    }

    fn events(pushed: &[Value]) -> Vec<(&str, &str)> {
        pushed
            .iter()
            .map(|p| {
                (
                    p["event"].as_str().unwrap_or(""),
                    p["content"].as_str().unwrap_or(""),
                )
            })
            .collect()
    }

    #[test]
    fn a_text_mentioning_a_revoke_is_pushed_as_a_new_message() {
        let root = TestDir::new("weflow-push-revoke-text");
        let mut engine = engine_after_100(
            &root,
            "你撤回了一条消息吗",
            vec![
                MsgSpec::text(1, PEER, 100, "明天几点出发？"),
                MsgSpec::text(2, PEER, 101, "刚才谁撤回了一条消息？"),
                MsgSpec::text(3, PEER, 102, "你撤回了一条消息吗"),
            ],
        );
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [
                ("message.new", "刚才谁撤回了一条消息？"),
                ("message.new", "你撤回了一条消息吗"),
            ]
        );
        let revoked = engine.recently_revoked.keys();
        assert!(
            revoked.is_empty(),
            "no message is taken as revoked: {revoked:?}"
        );
    }

    #[test]
    fn a_revoke_notice_is_pushed_with_the_revoked_message() {
        let root = TestDir::new("weflow-push-revoke-notice");
        let revoked = MsgSpec::text(1, PEER, 100, "明天几点出发？");
        let notice = MsgSpec::text(
            2,
            PEER,
            101,
            &format!(
                r#"<sysmsg type="revokemsg"><revokemsg><newmsgid>{}</newmsgid><replacemsg><![CDATA["Bob" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"#,
                revoked.server_id
            ),
        )
        .of_type(10002);
        let mut engine = engine_after_100(&root, "\"Bob\" 撤回了一条消息", vec![revoked, notice]);
        let pushed = engine.flush(false);
        assert_eq!(
            events(&pushed),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1001，内容为“明天几点出发？”"
            )]
        );
    }

    /// 撤回提示里没有被撤回消息的 ID 时，推送只说有消息被撤回，不带 `rawid` 和内容，
    /// 也不拿提示之前最近的一条对方消息顶替（#1358）。
    #[test]
    fn a_revoke_notice_without_an_id_names_no_message() {
        let root = TestDir::new("weflow-push-revoke-no-id");
        let earlier = MsgSpec::text(1, PEER, 100, "明天几点出发？");
        let earlier_id = earlier.server_id.to_string();
        let notice = MsgSpec::text(
            2,
            PEER,
            101,
            r#"<sysmsg type="revokemsg"><revokemsg><replacemsg><![CDATA["Bob" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>"#,
        )
        .of_type(10002);
        let mut engine = engine_after_100(&root, "\"Bob\" 撤回了一条消息", vec![earlier, notice]);
        let pushed = engine.flush(false);
        assert_eq!(events(&pushed), [("message.revoke", "对方撤回了一条消息")]);
        assert!(pushed[0].get("rawid").is_none(), "{}", pushed[0]);
        let revoked = engine.recently_revoked.keys();
        assert!(
            !revoked.contains(&(PEER, earlier_id.as_str())),
            "the earlier message is not taken as revoked: {revoked:?}"
        );
    }

    /// 未读数减少时另外扫描最近的撤回提示：这一轮读到的新消息中已经推送过的撤回提示，扫描到时不再推送。
    #[test]
    fn a_revoke_pushed_with_the_new_messages_is_not_pushed_again_by_the_scan() {
        let root = TestDir::new("weflow-push-revoke-scan-once");
        let now = chrono::Utc::now().timestamp();
        let revoked = MsgSpec::text(1, PEER, now - 30, "明天见");
        let notice = MsgSpec::text(
            2,
            PEER,
            now - 20,
            &revoke_xml(Some(revoked.server_id), None, ""),
        )
        .of_type(10002);
        let mut engine = engine_with(&root, "\"Bob\" 撤回了一条消息", vec![revoked, notice], 2);
        engine.baseline.insert(
            PEER.into(),
            Baseline {
                last_timestamp: now - 60,
                unread_count: Some(3),
            },
        );
        assert_eq!(
            events(&engine.flush(false)),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1001，内容为“明天见”"
            )]
        );
    }

    /// 撤回的推送发出之后才读到被撤回的那条消息时，不把它当作新消息推送；之后的其他消息照常推送。
    #[test]
    fn a_message_read_after_its_revoke_was_pushed_is_not_pushed() {
        let root = TestDir::new("weflow-push-revoked-later");
        let notice = MsgSpec::text(1, PEER, 101, &revoke_xml(Some(1_005), None, "")).of_type(10002);
        let mut engine = engine_after_100(&root, "\"Bob\" 撤回了一条消息", vec![notice.clone()]);
        assert_eq!(
            events(&engine.flush(false)),
            [(
                "message.revoke",
                "对方撤回了一条消息，rawid：1005，内容为“未知内容”"
            )]
        );
        let revoked = MsgSpec::text(5, PEER, 102, "明天见");
        rewrite_peer(&root, "明天见", vec![notice.clone(), revoked.clone()], 2);
        assert!(engine.flush(false).is_empty());
        let later = MsgSpec::text(6, PEER, 103, "还在吗");
        rewrite_peer(&root, "还在吗", vec![notice, revoked, later], 3);
        assert_eq!(events(&engine.flush(false)), [("message.new", "还在吗")]);
    }

    /// 推送的头像地址去掉首尾空白；只有空白或没有时不带头像。
    #[test]
    fn an_avatar_address_is_trimmed_and_a_blank_one_left_out() {
        assert_eq!(
            normalize_avatar(Some(" https://example.com/a.png\n".into())).as_deref(),
            Some("https://example.com/a.png")
        );
        assert_eq!(normalize_avatar(Some(" \t".into())), None);
        assert_eq!(normalize_avatar(None), None);
    }

    #[test]
    fn id_token_normalisation_and_session_types() {
        assert_eq!(normalize_id_token(" 000123 "), "123");
        assert_eq!(normalize_id_token("0"), "");
        assert_eq!(normalize_id_token("-45"), "45");
        assert_eq!(normalize_id_token("abc"), "abc");
        assert_eq!(session_type("a@chatroom"), "group");
        assert_eq!(session_type("gh_x"), "official");
        assert_eq!(session_type("wxid_a"), "other");
    }

    /// 按条件读到的消息按聊天窗口的顺序排：不同的消息库合在一起，没有 `sort_seq`（null 或 0）的按发送时间（#1558）。
    #[test]
    fn messages_read_by_a_condition_come_in_the_order_of_the_chat_window() {
        let root = TestDir::new("weflow-push-order");
        let text = |id: i64, at: i64| MsgSpec::text(id, PEER, at, "x");
        let engine = engine_on(
            &root,
            |f| {
                write_peer(
                    f,
                    "x",
                    vec![
                        text(1, 100).with_sort_seq(100_000),
                        text(2, 101).with_sort_seq(101_000),
                        text(6, 104).with_sort_seq(102_500),
                    ],
                    0,
                );
                f.message_shard(
                    1,
                    &[(
                        PEER,
                        vec![
                            text(3, 101).without_sort_seq(),
                            text(4, 101).with_sort_seq(0),
                            text(5, 102).with_sort_seq(102_900),
                        ],
                    )],
                );
            },
            |_| {},
        );
        let ids: Vec<i64> = engine
            .messages_where(PEER, 0, "1", 10)
            .unwrap()
            .iter()
            .map(|m| m.local_id)
            .collect();
        assert_eq!(ids, [1, 2, 3, 4, 6, 5]);
    }
}
