//! 群聊分析：成员面板、排行、活跃时段、消息种类分布、单个成员的分析和导出。

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use super::session_kind::is_friend;
use super::*;
use crate::chat_msg;
use crate::contract::{
    EmojiCount, GroupChat, GroupExported, GroupHours, GroupMedia, GroupMember, GroupRank,
    MediaCount, MemberAnalytics, MemberMessages, MemberStatistics, PhraseCount, RankedMember,
};
use crate::export_msg::names::{build_trusted_group_nicknames, resolve_group_nickname};
use crate::export_msg::{csv_text_cell, write_csv};
use crate::message::transfer::is_same_wxid;
use crate::message::xml::rx;
use weflow_native::msg::Order;
use weflow_native::msg_row::{Columns, MsgRow};
use weflow_native::wcdb::Databases;

/// `group member-messages` 一页的消息数：`limit` 超出这个范围时为用法错误。
pub const MEMBER_MESSAGES_LIMIT: std::ops::RangeInclusive<usize> = 1..=100;

#[derive(Clone, Debug, Default)]
struct MemberContact {
    remark: String,
    nick_name: String,
    alias: String,
    username: String,
    user_name: String,
    encrypt_username: String,
    encrypt_user_name: String,
    local_type: i64,
}

/// 别人发到群里的消息，微信在正文前加的 `<sender>:` 一行。
const SENDER_LINE: &str = r"(?i)^\s*([a-zA-Z0-9_@-]{4,}):\s*(?:\r?\n|<br\s*/?>)";

/// 文字里写的微信表情，如 `[微笑]`：方括号里的一个短名字，其中没有方括号、标记或空白，
/// 所以 CDATA 段（`<![CDATA[0]]>`）和用方括号括起的备注都不算。
const TEXT_EMOJI: &str = r"\[[^\[\]<>\s]{1,12}\]";

fn pick_str(row: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(v) = row.get(*k).filter(|v| !v.is_null()) {
            let t = match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string().trim().to_string(),
            };
            if !t.is_empty() {
                return t;
            }
        }
    }
    String::new()
}

fn pick_int(row: &Value, keys: &[&str], fallback: i64) -> i64 {
    for k in keys {
        if let Some(v) = row.get(*k) {
            if v.is_null() || v.as_str() == Some("") {
                continue;
            }
            let n = v
                .as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()));
            if let Some(n) = n.filter(|n| n.is_finite()) {
                return crate::num::saturating_i64(n.floor());
            }
        }
    }
    fallback
}

fn non_neg_int(v: &Value) -> i64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n: &f64| n.is_finite())
        .map(|n| crate::num::saturating_i64(n.floor().max(0.0)))
        .unwrap_or(0)
}

pub(crate) fn build_id_candidates(values: &[&str]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in values {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if seen.insert(raw.to_string()) {
            out.push(raw.to_string());
        }
        let cleaned = clean_account_dir_name(raw);
        if !cleaned.is_empty() && cleaned != raw && seen.insert(cleaned.clone()) {
            out.push(cleaned);
        }
    }
    out
}

/// 可以信任的成员群昵称（[`build_trusted_group_nicknames`]），只取 `candidates` 中的；
/// 没有 `candidates` 时取全部成员的。
fn trusted_nicknames(
    entries: &Map<String, Value>,
    candidates: &[String],
) -> HashMap<String, String> {
    let wanted: HashSet<String> = candidates
        .iter()
        .map(|c| c.trim().to_lowercase())
        .filter(|c| !c.is_empty())
        .collect();
    build_trusted_group_nicknames(
        entries
            .iter()
            .filter(|(id, _)| wanted.is_empty() || wanted.contains(&id.trim().to_lowercase()))
            .map(|(id, nick)| (id.clone(), nick.as_str().unwrap_or_default().to_string())),
    )
}

/// 身份 `candidates` 对应的群昵称（[`resolve_group_nickname`]）。
fn resolve_nickname(map: &HashMap<String, String>, candidates: &[String]) -> String {
    let candidates: Vec<&str> = candidates.iter().map(String::as_str).collect();
    resolve_group_nickname(map, &candidates)
}

// ── 找出群主 ──

fn resolve_member_username(candidate: &Value, lookup: &HashMap<String, String>) -> Option<String> {
    let raw = candidate.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(v) = lookup.get(raw) {
        return Some(v.clone());
    }
    let cleaned = clean_account_dir_name(raw);
    if let Some(v) = lookup.get(&cleaned) {
        return Some(v.clone());
    }
    for part in rx(r"[,\s;|]+").split(raw).filter(|p| !p.is_empty()) {
        if let Some(v) = lookup.get(part) {
            return Some(v.clone());
        }
        if let Some(v) = lookup.get(&clean_account_dir_name(part)) {
            return Some(v.clone());
        }
    }
    if (raw.starts_with('{') || raw.starts_with('[')) && raw.len() < 4096 {
        return serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|p| extract_owner(&p, lookup, 0));
    }
    None
}

fn extract_owner(value: &Value, lookup: &HashMap<String, String>, depth: u32) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match value {
        Value::Null => None,
        Value::String(_) => resolve_member_username(value, lookup),
        Value::Array(items) => items
            .iter()
            .find_map(|i| extract_owner(i, lookup, depth + 1)),
        Value::Object(row) => {
            for (key, entry) in row {
                let k = key.to_lowercase();
                if !k.contains("owner") && !k.contains("host") && !k.contains("creator") {
                    continue;
                }
                if let Value::Bool(b) = entry {
                    if *b {
                        if let Some(u) = row.get("username").filter(|u| u.is_string()) {
                            if let Some(owner) = resolve_member_username(u, lookup) {
                                return Some(owner);
                            }
                        }
                    }
                    continue;
                }
                if let Some(owner) = extract_owner(entry, lookup, depth + 1) {
                    return Some(owner);
                }
            }
            None
        }
        _ => None,
    }
}

/// 成员消息导出中一条消息的种类。
///
/// 保存为 `(<type> << 32) | 49` 的 app 消息取它的 `<type>` 在子类型表中的标签（去掉方括号）；
/// 子类型表中没有的 `<type>` 与保存为 49 的一样，写成「链接/文件」（#1263）。
fn simple_type_name(local_type: i64) -> String {
    if local_type & 0xFFFF_FFFF == 49 {
        return crate::message::appmsg::row_kept_in(local_type)
            .map_or("链接/文件".into(), |row| {
                row.tag.trim_matches(['[', ']']).into()
            });
    }
    match local_type {
        1 => "文本".into(),
        3 => "图片".into(),
        34 => "语音".into(),
        42 => "名片".into(),
        43 => "视频".into(),
        47 => "表情".into(),
        48 => "位置".into(),
        50 => "通话".into(),
        10000 => "系统".into(),
        other => format!("类型 {other}"),
    }
}

fn format_unix_time(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    if ts <= 0 {
        return String::new();
    }
    let ms = if ts > 1_000_000_000_000 {
        ts
    } else {
        ts * 1000
    };
    match Local.timestamp_millis_opt(ms).single() {
        Some(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => ts.to_string(),
    }
}

/// 群成员导出或成员消息导出的文件种类，按文件名的扩展名判断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemberTable {
    Csv,
    Xlsx,
}

impl MemberTable {
    /// `out` 所指的种类：`.csv` 或 `.xlsx`，不区分大小写。
    ///
    /// # Errors
    /// 其他扩展名或没有扩展名时返回用法错误（#1136），在读数据库之前就报告。
    fn of(out: &Path) -> AppResult<Self> {
        let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("csv") {
            Ok(Self::Csv)
        } else if ext.eq_ignore_ascii_case("xlsx") {
            Ok(Self::Xlsx)
        } else {
            Err(AppError::usage(format!(
                "{} is neither a .csv nor an .xlsx file; use one of those extensions",
                out.display()
            )))
        }
    }
}

fn worksheet_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '*' | '?' | ':' | '\\' | '/' | '[' | ']') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let limited: String = cleaned.trim().chars().take(31).collect();
    if limited.is_empty() {
        "Sheet1".into()
    } else {
        limited
    }
}

impl ServiceHub {
    fn wrap_native<T>(&self, r: anyhow::Result<T>) -> AppResult<T> {
        r.map_err(|e| AppError::native(format!("{e:#}")))
    }

    fn members_of(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
    ) -> AppResult<Vec<Value>> {
        let raw = self.wrap_native(wcdb.group_members(chatroom_id))?;
        // 接受数组本身，也接受 `{ "members": [...] }`
        Ok(raw
            .as_array()
            .cloned()
            .or_else(|| raw.get("members").and_then(Value::as_array).cloned())
            .unwrap_or_default())
    }

    fn detect_group_owner(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
        members: &[Value],
    ) -> Option<String> {
        let mut lookup: HashMap<String, String> = HashMap::new();
        for m in members {
            let username = pick_str(m, &["username"]);
            if username.is_empty() {
                continue;
            }
            lookup.insert(clean_account_dir_name(&username), username.clone());
            lookup.insert(username.clone(), username);
        }
        if lookup.is_empty() {
            return None;
        }
        for m in members {
            if let Some(o) = extract_owner(m, &lookup, 0) {
                return Some(o);
            }
        }
        if let Ok(contact) = wcdb.contact(chatroom_id) {
            if contact.is_object() {
                if let Some(o) = extract_owner(&contact, &lookup, 0) {
                    return Some(o);
                }
            }
        }
        if let Ok(ext) = wcdb.chat_room_ext_buffer(chatroom_id) {
            let buf = pick_str(&ext, &["ext_buffer"]);
            if !buf.is_empty() {
                if let Some(o) = extract_owner(&json!({ "ext_buffer": buf }), &lookup, 0) {
                    return Some(o);
                }
            }
        }
        None
    }

    fn member_contact_lookup(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> HashMap<String, MemberContact> {
        let mut lookup: HashMap<String, MemberContact> = HashMap::new();
        let refs: Vec<&str> = usernames.iter().map(String::as_str).collect();
        let candidates = build_id_candidates(&refs);
        for batch in candidates.chunks(200) {
            let Ok(Value::Array(rows)) = wcdb.contacts_compact(batch) else {
                continue;
            };
            for row in rows {
                let c = MemberContact {
                    remark: pick_str(&row, &["remark", "WCDB_CT_remark"]),
                    nick_name: pick_str(&row, &["nick_name", "nickName", "WCDB_CT_nick_name"]),
                    alias: pick_str(&row, &["alias", "WCDB_CT_alias"]),
                    username: pick_str(&row, &["username", "WCDB_CT_username"]),
                    user_name: pick_str(&row, &["user_name", "userName", "WCDB_CT_user_name"]),
                    encrypt_username: pick_str(
                        &row,
                        &[
                            "encrypt_username",
                            "encryptUsername",
                            "WCDB_CT_encrypt_username",
                        ],
                    ),
                    encrypt_user_name: pick_str(
                        &row,
                        &[
                            "encrypt_user_name",
                            "encryptUserName",
                            "WCDB_CT_encrypt_user_name",
                        ],
                    ),
                    local_type: pick_int(
                        &row,
                        &["local_type", "localType", "WCDB_CT_local_type"],
                        0,
                    ),
                };
                for key in build_id_candidates(&[
                    &c.username,
                    &c.user_name,
                    &c.encrypt_username,
                    &c.encrypt_user_name,
                    &c.alias,
                ]) {
                    lookup
                        .entry(key.to_lowercase())
                        .or_insert_with(|| c.clone());
                }
            }
        }
        lookup
    }

    fn message_count_lookup(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
    ) -> HashMap<String, i64> {
        let mut lookup = HashMap::new();
        let (b, e) = normalize_range(0, 0);
        let Ok(data) = wcdb.group_stats(chatroom_id, b, e) else {
            return lookup;
        };
        let Some(senders) = data
            .pointer(&format!(
                "/sessions/{}/senders",
                escape_pointer(chatroom_id)
            ))
            .and_then(Value::as_object)
        else {
            return lookup;
        };
        let id_map = data
            .get("idMap")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (sender_id, raw) in senders {
            let username = id_map
                .get(sender_id)
                .and_then(Value::as_str)
                .unwrap_or(sender_id)
                .trim()
                .to_string();
            if username.is_empty() {
                continue;
            }
            let count = non_neg_int(raw);
            for key in build_id_candidates(&[&username]) {
                let entry = lookup.entry(key.to_lowercase()).or_insert(0);
                if count > *entry {
                    *entry = count;
                }
            }
        }
        lookup
    }

    fn panel_fresh(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
        include_counts: bool,
    ) -> AppResult<Vec<GroupMember>> {
        let members = self.members_of(wcdb, chatroom_id)?;
        if members.is_empty() {
            return Ok(Vec::new());
        }
        let usernames: Vec<String> = members
            .iter()
            .map(|m| pick_str(m, &["username"]))
            .filter(|u| !u.is_empty())
            .collect();
        if usernames.is_empty() {
            return Ok(Vec::new());
        }
        let (names, _) = self.names_and_avatars(wcdb, &usernames);
        let contact_lookup = self.member_contact_lookup(wcdb, &usernames);
        let owner = self.detect_group_owner(wcdb, chatroom_id, &members);
        let counts = if include_counts {
            self.message_count_lookup(wcdb, chatroom_id)
        } else {
            HashMap::new()
        };

        let mut nick_candidates: Vec<String> = Vec::new();
        {
            let mut vals: Vec<&str> = Vec::new();
            let owned: Vec<String> = members
                .iter()
                .map(|m| pick_str(m, &["username"]))
                .chain(members.iter().map(|m| pick_str(m, &["originalName"])))
                .collect();
            vals.extend(owned.iter().map(String::as_str));
            for c in contact_lookup.values() {
                vals.extend([
                    c.username.as_str(),
                    c.user_name.as_str(),
                    c.encrypt_username.as_str(),
                    c.encrypt_user_name.as_str(),
                    c.alias.as_str(),
                ]);
            }
            nick_candidates.extend(build_id_candidates(&vals));
        }
        let nick_map = match wcdb.group_nicknames(chatroom_id) {
            Ok(Value::Object(m)) => trusted_nicknames(&m, &nick_candidates.clone()),
            _ => HashMap::new(),
        };
        let my_wxid = self.my_wxid_cleaned();

        let mut data: Vec<(GroupMember, String)> = Vec::new();
        for member in &members {
            let wxid = pick_str(member, &["username"]);
            if wxid.is_empty() {
                continue;
            }
            let original = pick_str(member, &["originalName"]);
            let contact = build_id_candidates(&[&wxid, &original])
                .iter()
                .find_map(|id| contact_lookup.get(&id.to_lowercase()))
                .cloned();
            let (nickname, remark, alias) = contact
                .as_ref()
                .map(|c| (c.nick_name.clone(), c.remark.clone(), c.alias.clone()))
                .unwrap_or_default();
            let normalized_wxid = clean_account_dir_name(&wxid);
            let c = contact.clone().unwrap_or_default();
            let mut lookup_candidates = build_id_candidates(&[
                &wxid,
                &original,
                &c.username,
                &c.user_name,
                &c.encrypt_username,
                &c.encrypt_user_name,
                &alias,
            ]);
            if normalized_wxid == my_wxid {
                lookup_candidates.push(my_wxid.clone());
            }
            let group_nickname = resolve_nickname(&nick_map, &lookup_candidates);
            let display_name = names
                .get(&wxid)
                .filter(|n| !n.is_empty())
                .cloned()
                .unwrap_or_else(|| wxid.clone());
            let is_friend = is_friend(
                &wxid,
                contact.as_ref().map_or(0, |c| c.local_type),
                &my_wxid,
            );
            let is_owner = owner.as_deref() == Some(wxid.as_str());
            let count = lookup_candidates
                .iter()
                .filter_map(|id| counts.get(&id.to_lowercase()))
                .copied()
                .max()
                .unwrap_or(0);
            let entry = GroupMember {
                username: wxid,
                display_name: display_name.clone(),
                nickname,
                alias,
                remark,
                group_nickname,
                avatar_url: member
                    .get("avatarUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                is_owner,
                is_friend,
                message_count: count,
            };
            data.push((entry, display_name));
        }
        if include_counts && !my_wxid.is_empty() {
            if let Some((m, _)) = data
                .iter()
                .find(|(m, _)| clean_account_dir_name(&m.username) == my_wxid)
            {
                let _ = self.set_group_hint(chatroom_id, m.message_count);
            }
        }
        data.sort_by(|(a, an), (b, bn)| {
            b.is_owner
                .cmp(&a.is_owner)
                .then(b.is_friend.cmp(&a.is_friend))
                .then(b.message_count.cmp(&a.message_count))
                .then_with(|| crate::collate::compare_zh(an, bn))
        });
        Ok(data.into_iter().map(|d| d.0).collect())
    }

    /// 成员面板，以及生成它的时间（Unix 毫秒）。
    ///
    /// 每次调用都重新生成，遍历一遍群消息得到各成员的消息数；带消息数时顺带把自己的消息数保存为群提示。
    ///
    /// # Errors
    ///
    /// `chatroom_id` 为空时返回用法错误；账号没有配置好时返回配置错误，读取数据库失败时返回数据库层的错误。
    pub fn group_members_panel(
        &self,
        chatroom_id: &str,
        include_counts: bool,
    ) -> AppResult<(Vec<GroupMember>, i64)> {
        let chatroom_id = chatroom_id.trim();
        if chatroom_id.is_empty() {
            return Err(AppError::usage("chatroom id must not be empty"));
        }
        let wcdb = self.open_wcdb()?;
        // 面板从联系人中读成员；要消息数时还读消息
        let groups: &[Databases] = if include_counts {
            &[Databases::Contacts, Databases::Messages]
        } else {
            &[Databases::Contacts]
        };
        wcdb.prefetch(groups)
            .map_err(|e| AppError::native(format!("{e:#}")))?;
        let data = self.panel_fresh(&wcdb, chatroom_id, include_counts)?;
        Ok((data, chrono::Utc::now().timestamp_millis()))
    }

    /// 账号所在的群，带名字和成员数（`group list`）；按成员数从多到少排列，成员数相同的按会话列表的顺序。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读不出会话列表时返回数据库层的错误。
    pub fn group_chats(&self) -> AppResult<Vec<GroupChat>> {
        let wcdb = self.open_wcdb()?;
        let sessions = self.wrap_native(wcdb.sessions())?;
        let ids: Vec<String> = sessions
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| pick_str(r, &["username", "user_name", "userName"]))
            .filter(|u| u.contains("@chatroom"))
            .collect();
        let counts = wcdb
            .group_member_counts(&ids)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let book = self.contact_book(&wcdb, &ids);
        let mut groups: Vec<GroupChat> = ids
            .iter()
            .map(|id| {
                let c = book.get(id);
                let display = c
                    .and_then(|c| c.display_name.clone())
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| id.clone());
                GroupChat {
                    username: id.clone(),
                    display_name: display,
                    member_count: counts.get(id).and_then(Value::as_i64).unwrap_or(0),
                    avatar_url: c.and_then(|c| c.avatar_url.clone()),
                }
            })
            .collect();
        groups.sort_by_key(|g| std::cmp::Reverse(g.member_count));
        Ok(groups)
    }

    /// 群成员的完整记录。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读不出成员时返回数据库层的错误。
    pub fn group_members_full(&self, chatroom_id: &str) -> AppResult<Vec<Value>> {
        let wcdb = self.open_wcdb()?;
        self.group_members_full_with(&wcdb, chatroom_id)
    }

    fn group_members_full_with(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
    ) -> AppResult<Vec<Value>> {
        let members = self.members_of(wcdb, chatroom_id)?;
        let usernames: Vec<String> = members
            .iter()
            .map(|m| pick_str(m, &["username"]))
            .filter(|u| !u.is_empty())
            .collect();
        let (names, _) = self.names_and_avatars(wcdb, &usernames);
        let mut contacts: HashMap<String, MemberContact> = HashMap::new();
        for u in &usernames {
            let c = wcdb.contact(u).ok().filter(Value::is_object);
            let mc = match c {
                Some(c) => MemberContact {
                    remark: pick_str(&c, &["remark"]),
                    nick_name: pick_str(&c, &["nickName", "nick_name"]),
                    alias: pick_str(&c, &["alias"]),
                    username: pick_str(&c, &["username"]),
                    user_name: pick_str(&c, &["userName", "user_name"]),
                    encrypt_username: pick_str(&c, &["encryptUsername", "encrypt_username"]),
                    encrypt_user_name: pick_str(&c, &["encryptUserName"]),
                    local_type: 0,
                },
                None => MemberContact::default(),
            };
            contacts.insert(u.clone(), mc);
        }
        let mut vals: Vec<String> = members
            .iter()
            .map(|m| pick_str(m, &["username"]))
            .chain(members.iter().map(|m| pick_str(m, &["originalName"])))
            .collect();
        for c in contacts.values() {
            vals.extend([
                c.username.clone(),
                c.user_name.clone(),
                c.encrypt_username.clone(),
                c.encrypt_user_name.clone(),
                c.alias.clone(),
            ]);
        }
        let refs: Vec<&str> = vals.iter().map(String::as_str).collect();
        let cands = build_id_candidates(&refs);
        let nick_map = match wcdb.group_nicknames(chatroom_id) {
            Ok(Value::Object(m)) => trusted_nicknames(&m, &cands),
            _ => HashMap::new(),
        };
        let my_wxid = self.my_wxid_cleaned();
        let owner = self.detect_group_owner(wcdb, chatroom_id, &members);
        Ok(members
            .iter()
            .map(|m| {
                let wxid = pick_str(m, &["username"]);
                let contact = contacts.get(&wxid).cloned().unwrap_or_default();
                let normalized = clean_account_dir_name(&wxid);
                let mut lookup = build_id_candidates(&[
                    &wxid,
                    &pick_str(m, &["originalName"]),
                    &contact.username,
                    &contact.user_name,
                    &contact.encrypt_username,
                    &contact.encrypt_user_name,
                    &contact.alias,
                ]);
                if normalized == my_wxid {
                    lookup.push(my_wxid.clone());
                }
                let mut o = Map::new();
                o.insert("username".into(), json!(wxid));
                o.insert(
                    "displayName".into(),
                    json!(names
                        .get(&wxid)
                        .filter(|n| !n.is_empty())
                        .cloned()
                        .unwrap_or_else(|| wxid.clone())),
                );
                o.insert("nickname".into(), json!(contact.nick_name));
                o.insert("alias".into(), json!(contact.alias));
                o.insert("remark".into(), json!(contact.remark));
                o.insert(
                    "groupNickname".into(),
                    json!(resolve_nickname(&nick_map, &lookup)),
                );
                if let Some(a) = m.get("avatarUrl").filter(|v| !v.is_null()) {
                    o.insert("avatarUrl".into(), a.clone());
                }
                o.insert(
                    "isOwner".into(),
                    json!(owner.as_deref() == Some(wxid.as_str())),
                );
                Value::Object(o)
            })
            .collect())
    }

    fn group_stats_data(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
        start: i64,
        end: i64,
    ) -> AppResult<Value> {
        let (b, e) = normalize_range(start, end);
        let data = self.wrap_native(wcdb.group_stats(chatroom_id, b, e))?;
        if data.is_null() {
            return Err(AppError::native("group aggregation failed"));
        }
        Ok(data)
    }

    /// `start` 到 `end` 之间群里消息最多的 `limit` 个成员（`group ranking`）；`limit` 为 0 时列出全部。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读取数据库或统计失败时返回数据库层的错误。
    pub fn group_message_ranking(
        &self,
        chatroom_id: &str,
        limit: usize,
        start: i64,
        end: i64,
    ) -> AppResult<Vec<GroupRank>> {
        let wcdb = self.open_wcdb()?;
        // 排行先数消息，再从联系人中取发送者的名字
        wcdb.prefetch(&[Databases::Messages, Databases::Contacts])
            .map_err(|e| AppError::native(format!("{e:#}")))?;
        let d = self.group_stats_data(&wcdb, chatroom_id, start, end)?;
        let Some(senders) = d
            .pointer(&format!(
                "/sessions/{}/senders",
                escape_pointer(chatroom_id)
            ))
            .and_then(Value::as_object)
        else {
            return Ok(Vec::new());
        };
        let id_map = d
            .get("idMap")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut rankings: Vec<(String, i64)> = senders
            .iter()
            .map(|(id, c)| {
                (
                    id_map
                        .get(id)
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_string(),
                    c.as_i64()
                        .unwrap_or_else(|| crate::num::saturating_i64(c.as_f64().unwrap_or(0.0))),
                )
            })
            .collect();
        rankings.sort_by_key(|a| std::cmp::Reverse(a.1));
        if limit > 0 {
            rankings.truncate(limit);
        }
        let names_in: Vec<String> = rankings.iter().map(|r| r.0.clone()).collect();
        let (names, avatars) = self.names_and_avatars(&wcdb, &names_in);
        Ok(rankings
            .into_iter()
            .map(|(username, count)| GroupRank {
                member: RankedMember {
                    display_name: names
                        .get(&username)
                        .filter(|n| !n.is_empty())
                        .cloned()
                        .unwrap_or_else(|| username.clone()),
                    avatar_url: avatars.get(&username).filter(|a| !a.is_empty()).cloned(),
                    username,
                },
                message_count: count,
            })
            .collect())
    }

    /// `start` 到 `end` 之间群消息按小时的分布（`group hours`）。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，统计失败时返回数据库层的错误。
    pub fn group_active_hours(
        &self,
        chatroom_id: &str,
        start: i64,
        end: i64,
    ) -> AppResult<GroupHours> {
        let wcdb = self.open_wcdb()?;
        let d = self.group_stats_data(&wcdb, chatroom_id, start, end)?;
        let hourly = d.get("hourly");
        let mut dist = IndexMap::new();
        for i in 0..24 {
            let v = hourly
                .and_then(|h| h.get(i.to_string()).or_else(|| h.get(i)))
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_f64().map(crate::num::saturating_i64))
                })
                .unwrap_or(0);
            dist.insert(i.to_string(), v);
        }
        Ok(GroupHours {
            hourly_distribution: dist,
        })
    }

    /// `start` 到 `end` 之间群消息按种类的分布（`group media`）。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，统计失败时返回数据库层的错误。
    pub fn group_media_stats(
        &self,
        chatroom_id: &str,
        start: i64,
        end: i64,
    ) -> AppResult<GroupMedia> {
        let wcdb = self.open_wcdb()?;
        let d = self.group_stats_data(&wcdb, chatroom_id, start, end)?;
        let raw = d
            .get("typeCounts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let main_types = [1i64, 3, 34, 43, 47, 49];
        // 种类名随服务端的语言（#1389）
        let names = [
            (1, crate::locale::tr("Text", "文本")),
            (3, crate::locale::tr("Image", "图片")),
            (34, crate::locale::tr("Voice", "语音")),
            (43, crate::locale::tr("Video", "视频")),
            (47, crate::locale::tr("Sticker", "表情包")),
            (49, crate::locale::tr("Link/File", "链接/文件")),
        ];
        let mut counts: HashMap<i64, i64> = HashMap::new();
        let mut others = 0i64;
        for (k, c) in raw {
            let t = crate::api::js_parse_int(&k).unwrap_or(0);
            // 保存为 `(<type> << 32) | 49` 的 app 消息按它的 `<type>` 在子类型表中的种类计数（#1263）：
            // 链接和文件算作 49，表情算作 47
            let t = match crate::message::appmsg::row_kept_in(t) {
                Some(row) if matches!(row.kind, Some("link" | "file")) => 49,
                Some(_) if t >> 32 == 8 => 47,
                Some(_) => t,
                // 子类型表中没有的 `<type>` 算作 49
                None if t & 0xFFFF_FFFF == 49 => 49,
                None => t,
            };
            let c = c
                .as_i64()
                .unwrap_or_else(|| crate::num::saturating_i64(c.as_f64().unwrap_or(0.0)));
            if main_types.contains(&t) {
                *counts.entry(t).or_insert(0) += c;
            } else {
                others += c;
            }
        }
        let mut media: Vec<(i64, String, i64)> = names
            .iter()
            .map(|&(t, n)| (t, n.to_string(), counts.get(&t).copied().unwrap_or(0)))
            .filter(|(_, _, c)| *c > 0)
            .collect();
        if others > 0 {
            media.push((-1, crate::locale::tr("Other", "其他").into(), others));
        }
        media.sort_by_key(|a| std::cmp::Reverse(a.2));
        let total: i64 = media.iter().map(|m| m.2).sum();
        Ok(GroupMedia {
            type_counts: media
                .into_iter()
                .map(|(kind, name, count)| MediaCount { kind, name, count })
                .collect(),
            total,
        })
    }

    /// `row` 是谁发的：数据库层标记为自己发的时为账号所有者，否则取它解析出的发送者，
    /// 再没有时取群消息正文开头的 `<sender>:` 一行。
    fn row_sender(&self, row: &MsgRow, my_wxid: &str) -> String {
        if row.is_send && !my_wxid.is_empty() {
            return my_wxid.to_string();
        }
        if let Some(sender) = row.sender.as_deref().map(str::trim) {
            if !sender.is_empty() {
                return sender.to_string();
            }
        }
        rx(SENDER_LINE)
            .captures(row.content.trim())
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default()
    }

    /// 只读 `member` 可能发的消息的游标：只读这个成员的行（以及发送者没有解析出来的行），
    /// 所以在 20 万条消息的群里扫描一个成员，工作量只是这个成员所占的那一份。
    fn member_cursor(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
        member: &str,
        batch: i32,
        order: Order,
        (start, end): (i64, i64),
    ) -> AppResult<i64> {
        let norm = |v: i64| {
            if v <= 0 {
                0
            } else if v > 10_000_000_000 {
                crate::num::saturating_i32(v / 1000)
            } else {
                crate::num::saturating_i32(v)
            }
        };
        let (b, e) = (norm(start), norm(end));
        let ok = |name: &str| is_same_wxid(member, name);
        let mine = is_same_wxid(member, &self.my_wxid_cleaned());
        match wcdb.open_message_cursor_for_senders(
            chatroom_id,
            batch,
            order,
            (b, e),
            Columns::Lite,
            (&ok, mine),
        ) {
            Ok(c) if c != 0 => Ok(c),
            _ => self.wrap_native(wcdb.open_message_cursor_for_senders(
                chatroom_id,
                batch,
                order,
                (b, e),
                Columns::All,
                (&ok, mine),
            )),
        }
    }

    /// `start` 到 `end` 之间一个成员在群里的消息：计数、时段、常用语和表情（`group member`）。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读取数据库失败时返回数据库层的错误。
    pub fn group_member_analytics(
        &self,
        chatroom_id: &str,
        member: &str,
        start: i64,
        end: i64,
    ) -> AppResult<MemberAnalytics> {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        let wcdb = self.open_wcdb()?;
        let (chatroom_id, member) = (chatroom_id.trim(), member.trim());
        let my_wxid = self.my_wxid_cleaned();
        let cursor = self.member_cursor(
            &wcdb,
            chatroom_id,
            member,
            10000,
            Order::OldestFirst,
            (start, end),
        )?;

        let mut match_cache: HashMap<String, bool> = HashMap::new();
        let mut total = 0i64;
        let (mut text, mut image, mut voice, mut video, mut emoji, mut other) =
            (0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
        let (mut first, mut last): (Option<i64>, Option<i64>) = (None, None);
        let mut type_counts: BTreeMap<i64, i64> = BTreeMap::new();
        let mut hourly = [0i64; 24];
        let mut days: HashSet<(i32, u32, u32)> = HashSet::new();
        let mut phrases: HashMap<String, i64> = HashMap::new();
        let mut emojis: HashMap<String, i64> = HashMap::new();
        let mut phrase_order: Vec<String> = Vec::new();
        let mut emoji_order: Vec<String> = Vec::new();

        let result = (|| -> AppResult<()> {
            loop {
                let (rows, has_more) = self.wrap_native(wcdb.fetch_message_batch(cursor))?;
                if rows.is_empty() {
                    break;
                }
                for row in &rows {
                    let sender = if row.is_send {
                        my_wxid.clone()
                    } else {
                        self.row_sender(row, &my_wxid)
                    };
                    if sender.is_empty() {
                        continue;
                    }
                    let key = sender.trim().to_lowercase();
                    let matched = *match_cache
                        .entry(key)
                        .or_insert_with(|| is_same_wxid(member, &sender));
                    if !matched {
                        continue;
                    }
                    let msg_type = row.local_type;
                    let create_time = row.create_time.unwrap_or(0);
                    // 只有写着发送者的那一行才是发送者行（#656）：账号所有者的文字中 `TODO:` 这样的第一行要保留
                    let body = row.content.trim();
                    let content = match rx(SENDER_LINE).captures(body) {
                        Some(line) if line[1].trim().eq_ignore_ascii_case(sender.trim()) => {
                            &body[line[0].len()..]
                        }
                        _ => body,
                    };
                    total += 1;
                    if msg_type == 1 || msg_type == 244813135921 {
                        text += 1;
                        // 引用消息的内容是它的 appmsg 的 XML：说的话在它的标题里（#1092）
                        let said: Cow<'_, str> = if msg_type == 1 {
                            Cow::Borrowed(content.trim())
                        } else {
                            Cow::Owned(weflow_native::quote::reply_text(content))
                        };
                        if !said.is_empty() {
                            if said.chars().count() <= 20 {
                                let e = phrases.entry(said.to_string()).or_insert(0);
                                if *e == 0 {
                                    phrase_order.push(said.to_string());
                                }
                                *e += 1;
                            }
                            for m in rx(TEXT_EMOJI).find_iter(&said) {
                                let e = emojis.entry(m.as_str().to_string()).or_insert(0);
                                if *e == 0 {
                                    emoji_order.push(m.as_str().to_string());
                                }
                                *e += 1;
                            }
                        }
                    } else if msg_type == 3 {
                        image += 1;
                    } else if msg_type == 34 {
                        voice += 1;
                    } else if msg_type == 43 {
                        video += 1;
                    } else if msg_type == 47 {
                        emoji += 1;
                    } else {
                        other += 1;
                    }
                    *type_counts.entry(msg_type).or_insert(0) += 1;
                    if create_time > 0 {
                        first = Some(first.map_or(create_time, |f| f.min(create_time)));
                        last = Some(last.map_or(create_time, |l| l.max(create_time)));
                        if let Some(d) = Local.timestamp_opt(create_time, 0).single() {
                            hourly[d.hour() as usize] += 1;
                            days.insert((d.year(), d.month0(), d.day()));
                        }
                    }
                }
                if !has_more {
                    break;
                }
            }
            Ok(())
        })();
        let _ = wcdb.close_message_cursor(cursor);
        result?;

        let top =
            |counts: &HashMap<String, i64>, order: &[String], n: usize| -> Vec<(String, i64)> {
                let mut v: Vec<(String, i64)> =
                    order.iter().map(|k| (k.clone(), counts[k])).collect();
                v.sort_by_key(|a| std::cmp::Reverse(a.1)); // 稳定排序：次数相同的保持首次出现的顺序，与桌面版一致
                v.truncate(n);
                v
            };
        Ok(MemberAnalytics {
            statistics: MemberStatistics {
                total_messages: total,
                text_messages: text,
                image_messages: image,
                voice_messages: voice,
                video_messages: video,
                emoji_messages: emoji,
                other_messages: other,
                first_message_time: first,
                last_message_time: last,
                active_days: days.len(),
                message_type_counts: type_counts
                    .iter()
                    .map(|(k, v)| (k.to_string(), *v))
                    .collect(),
            },
            time_distribution: hourly
                .iter()
                .enumerate()
                .map(|(i, c)| (i.to_string(), *c))
                .collect(),
            common_phrases: top(&phrases, &phrase_order, 10)
                .into_iter()
                .map(|(phrase, count)| PhraseCount { phrase, count })
                .collect(),
            common_emojis: top(&emojis, &emoji_order, 10)
                .into_iter()
                .map(|(emoji, count)| EmojiCount { emoji, count })
                .collect(),
        })
    }

    fn collect_member_messages(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        chatroom_id: &str,
        member: &str,
        start: i64,
        end: i64,
    ) -> AppResult<Vec<chat_msg::ChatMessage>> {
        let my_wxid = self.my_wxid_cleaned();
        let table_name = weflow_native::msg::table_name_for(chatroom_id);
        let cursor = self.member_cursor(
            wcdb,
            chatroom_id,
            member,
            800,
            Order::OldestFirst,
            (start, end),
        )?;
        let mut out = Vec::new();
        let mut cache: HashMap<String, bool> = HashMap::new();
        let matches = |s: &str, cache: &mut HashMap<String, bool>| -> bool {
            let key = s.trim().to_lowercase();
            if key.is_empty() {
                return false;
            }
            *cache.entry(key).or_insert_with(|| is_same_wxid(member, s))
        };
        let result = (|| -> AppResult<()> {
            loop {
                let (rows, has_more) = self.wrap_native(wcdb.fetch_message_batch(cursor))?;
                if rows.is_empty() {
                    break;
                }
                for row in rows {
                    let sender = self.row_sender(&row, &my_wxid);
                    if !sender.is_empty() && !matches(&sender, &mut cache) {
                        continue;
                    }
                    let msg = chat_msg::map_msg_row(row, &table_name, &my_wxid);
                    if matches(msg.sender_username.as_deref().unwrap_or(""), &mut cache) {
                        out.push(msg);
                    }
                }
                if !has_more {
                    break;
                }
            }
            Ok(())
        })();
        let _ = wcdb.close_message_cursor(cursor);
        result?;
        Ok(out)
    }

    /// 一个成员的消息中的一页，从新到旧。
    ///
    /// # Errors
    ///
    /// 群 ID 或成员 ID 为空，或 `limit` 不在 [`MEMBER_MESSAGES_LIMIT`] 内时返回用法错误；
    /// 账号没有配置好时返回配置错误，读取数据库失败时返回数据库层的错误。
    pub fn group_member_messages(
        &self,
        chatroom_id: &str,
        member: &str,
        start: i64,
        end: i64,
        limit: usize,
        cursor_in: usize,
    ) -> AppResult<MemberMessages> {
        let (chatroom_id, member) = (chatroom_id.trim(), member.trim());
        if chatroom_id.is_empty() {
            return Err(AppError::usage("chatroom id must not be empty"));
        }
        if member.is_empty() {
            return Err(AppError::usage("member id must not be empty"));
        }
        if !MEMBER_MESSAGES_LIMIT.contains(&limit) {
            return Err(AppError::usage(format!(
                "invalid limit {limit}; use {}-{}",
                MEMBER_MESSAGES_LIMIT.start(),
                MEMBER_MESSAGES_LIMIT.end()
            )));
        }
        let wcdb = self.open_wcdb()?;
        let my_wxid = self.my_wxid_cleaned();
        let batch_size = crate::num::saturating_i32((limit * 4).max(240));
        let db_cursor = self.member_cursor(
            &wcdb,
            chatroom_id,
            member,
            batch_size,
            Order::NewestFirst,
            (start.max(0), end.max(0)),
        )?;
        let table_name = weflow_native::msg::table_name_for(chatroom_id);
        let mut matched: Vec<chat_msg::ChatMessage> = Vec::new();
        let mut cache: HashMap<String, bool> = HashMap::new();
        let mut consumed = 0usize;
        let mut cursor = cursor_in;
        let mut has_more = false;
        let result = (|| -> AppResult<()> {
            while matched.len() < limit {
                let (rows, batch_more) = self.wrap_native(wcdb.fetch_message_batch(db_cursor))?;
                if rows.is_empty() {
                    has_more = false;
                    break;
                }
                let mut start_index = 0usize;
                if cursor > consumed {
                    let skip = (cursor - consumed).min(rows.len());
                    consumed += skip;
                    start_index = skip;
                    if start_index >= rows.len() {
                        if !batch_more {
                            has_more = false;
                            break;
                        }
                        continue;
                    }
                }
                let batch_len = rows.len();
                for (index, row) in rows.into_iter().enumerate().skip(start_index) {
                    consumed += 1;
                    let sender = self.row_sender(&row, &my_wxid);
                    let is_match = |s: &str, cache: &mut HashMap<String, bool>| -> bool {
                        let key = s.trim().to_lowercase();
                        !key.is_empty()
                            && *cache.entry(key).or_insert_with(|| is_same_wxid(member, s))
                    };
                    if !sender.is_empty() && !is_match(&sender, &mut cache) {
                        continue;
                    }
                    let msg = chat_msg::map_msg_row(row, &table_name, &my_wxid);
                    if !is_match(msg.sender_username.as_deref().unwrap_or(""), &mut cache) {
                        continue;
                    }
                    matched.push(msg);
                    if matched.len() >= limit {
                        cursor = consumed;
                        has_more = index < batch_len - 1 || batch_more;
                        break;
                    }
                }
                if matched.len() >= limit {
                    break;
                }
                cursor = consumed;
                if !batch_more {
                    has_more = false;
                    break;
                }
            }
            Ok(())
        })();
        let _ = wcdb.close_message_cursor(db_cursor);
        result?;
        Ok(MemberMessages {
            messages: matched,
            has_more,
            next_cursor: cursor,
        })
    }

    /// 按扩展名把一个成员在群里的消息写成 CSV 或 XLSX；
    /// XLSX 中超过 32 000 个字符（一个单元格装不下）的文字截取前 32 000 个。
    ///
    /// # Errors
    /// 群 ID 或成员 ID 为空，或 `out` 不是 `.csv`、`.xlsx` 文件时返回用法错误，在读取任何数据之前报告；
    /// 账号没有配置好时返回配置错误，读取数据库失败时返回数据库层的错误，写文件失败时返回运行时错误。
    pub fn group_export_member_messages(
        &self,
        chatroom_id: &str,
        member: &str,
        out: &Path,
        start: i64,
        end: i64,
    ) -> AppResult<GroupExported> {
        let (chatroom_id, member) = (chatroom_id.trim(), member.trim());
        if chatroom_id.is_empty() {
            return Err(AppError::usage("chatroom id must not be empty"));
        }
        if member.is_empty() {
            return Err(AppError::usage("member id must not be empty"));
        }
        let table = MemberTable::of(out)?;
        let wcdb = self.open_wcdb()?;
        let export_time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let (names, _) =
            self.names_and_avatars(&wcdb, &[chatroom_id.to_string(), member.to_string()]);
        let group_name = names
            .get(chatroom_id)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| chatroom_id.to_string());
        let default_member = names
            .get(member)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| member.to_string());
        let (mut member_display, mut alias, mut remark, mut group_nick) = (
            default_member.clone(),
            String::new(),
            String::new(),
            String::new(),
        );
        if let Ok(members) = self.group_members_full_with(&wcdb, chatroom_id) {
            if let Some(m) = members
                .iter()
                .find(|m| is_same_wxid(m["username"].as_str().unwrap_or(""), member))
            {
                member_display = pick_str(m, &["displayName"]);
                if member_display.is_empty() {
                    member_display = default_member;
                }
                alias = pick_str(m, &["alias"]);
                remark = pick_str(m, &["remark"]);
                group_nick = pick_str(m, &["groupNickname"]);
            }
        }
        let collected =
            self.collect_member_messages(&wcdb, chatroom_id, member, start.max(0), end.max(0))?;
        let records: Vec<[String; 5]> = collected
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let content = {
                    let p = m.parsed_content.trim();
                    if !p.is_empty() {
                        p.to_string()
                    } else {
                        m.raw_content.trim().to_string()
                    }
                };
                [
                    (i + 1).to_string(),
                    format_unix_time(m.create_time),
                    m.sender_username.clone().unwrap_or_default(),
                    simple_type_name(m.local_type),
                    content,
                ]
            })
            .collect();
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                AppError::runtime(format!("failed to create {}: {e}", parent.display()))
            })?;
        }
        let meta = [
            "导出工具",
            "WeFlow",
            "导出版本",
            "0.0.2",
            "平台",
            "wechat",
            "导出时间",
            &export_time,
        ];
        if table == MemberTable::Csv {
            let mut rows: Vec<Vec<String>> = vec![
                vec!["会话信息".into()],
                [
                    "群聊ID",
                    chatroom_id,
                    "",
                    "群聊名称",
                    &group_name,
                    "成员wxid",
                    member,
                    "",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
                [
                    "成员显示名",
                    &member_display,
                    "成员备注",
                    &remark,
                    "群昵称",
                    &group_nick,
                    "微信号",
                    &alias,
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
                meta.iter().map(|s| s.to_string()).collect(),
                ["序号", "时间", "发送者wxid", "消息类型", "内容"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            ];
            rows.extend(records.iter().map(|r| r.to_vec()));
            let lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| csv_text_cell(c))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect();
            write_csv(out, &lines.join("\n")).map_err(|e| AppError::runtime(format!("{e:#}")))?;
        } else {
            use rust_xlsxwriter::{Format, FormatAlign, Workbook};
            let bold = Format::new()
                .set_bold()
                .set_font_name("Calibri")
                .set_font_size(11);
            let wrap = Format::new().set_text_wrap().set_align(FormatAlign::Top);
            let mut wb = Workbook::new();
            let ws = wb.add_worksheet();
            let x = |e: rust_xlsxwriter::XlsxError| AppError::runtime(format!("{e:#}"));
            ws.set_name(worksheet_name("成员消息记录")).map_err(x)?;
            ws.write_with_format(0, 0, "会话信息", &bold).map_err(x)?;
            ws.set_row_height(0, 24).map_err(x)?;
            ws.write_with_format(1, 0, "群聊ID", &bold).map_err(x)?;
            ws.merge_range(1, 1, 1, 2, chatroom_id, &Format::new())
                .map_err(x)?;
            ws.write_with_format(1, 3, "群聊名称", &bold).map_err(x)?;
            ws.write(1, 4, group_name.as_str()).map_err(x)?;
            ws.write_with_format(1, 5, "成员wxid", &bold).map_err(x)?;
            ws.merge_range(1, 6, 1, 7, member, &Format::new())
                .map_err(x)?;
            // xlsx 的行数和列数上限远小于这些整数类型的范围，写入器在它们溢出之前就会报错
            for (i, (label, value)) in (0u16..).zip([
                ("成员显示名", &member_display),
                ("成员备注", &remark),
                ("群昵称", &group_nick),
                ("微信号", &alias),
            ]) {
                ws.write_with_format(2, i * 2, label, &bold).map_err(x)?;
                ws.write(2, i * 2 + 1, value.as_str()).map_err(x)?;
            }
            for (i, pair) in (0u16..).zip(meta.chunks(2)) {
                ws.write_with_format(3, i * 2, pair[0], &bold).map_err(x)?;
                ws.write(3, i * 2 + 1, pair[1]).map_err(x)?;
            }
            for (i, h) in (0u16..).zip(["序号", "时间", "发送者wxid", "消息类型", "内容"])
            {
                ws.write_with_format(4, i, h, &bold).map_err(x)?;
            }
            ws.set_row_height(4, 22).map_err(x)?;
            for (col, w) in (0u16..).zip([10.0, 22.0, 30.0, 16.0, 90.0, 16.0, 20.0, 24.0]) {
                ws.set_column_width(col, w).map_err(x)?;
            }
            for ((row, n), r) in (5u32..).zip(1u32..).zip(records.iter()) {
                ws.write_number_with_format(row, 0, n, &wrap).map_err(x)?;
                for (c, cell) in (0u16..).zip(r.iter()).take(5).skip(1) {
                    ws.write_string_with_format(row, c, crate::export::fit_cell(cell), &wrap)
                        .map_err(x)?;
                }
            }
            wb.save(out).map_err(|e| {
                AppError::runtime(format!("failed to write {}: {e}", out.display()))
            })?;
        }
        Ok(GroupExported {
            count: records.len(),
        })
    }

    /// 把群成员写到 `out`（`group export-members`），按扩展名写成 CSV 或 XLSX。
    ///
    /// # Errors
    /// `out` 不是 `.csv`、`.xlsx` 文件时返回用法错误，在读取任何数据之前报告；账号没有配置好时返回配置错误，
    /// 读不出成员时返回数据库层的错误；群没有成员或写文件失败时返回运行时错误。
    pub fn group_export_members(&self, chatroom_id: &str, out: &Path) -> AppResult<GroupExported> {
        let table = MemberTable::of(out)?;
        let wcdb = self.open_wcdb()?;
        let export_time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let (names, _) = self.names_and_avatars(&wcdb, &[chatroom_id.to_string()]);
        let group_name = names
            .get(chatroom_id)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| chatroom_id.to_string());
        let session_remark = wcdb
            .contact(chatroom_id)
            .ok()
            .map(|c| pick_str(&c, &["remark"]))
            .unwrap_or_default();
        let members = self.members_of(&wcdb, chatroom_id)?;
        if members.is_empty() {
            return Err(AppError::runtime("the group has no members"));
        }
        let usernames: Vec<String> = members
            .iter()
            .map(|m| pick_str(m, &["username"]))
            .filter(|u| !u.is_empty())
            .collect();
        let (display, _) = self.names_and_avatars(&wcdb, &usernames);
        let mut contacts: HashMap<String, MemberContact> = HashMap::new();
        for u in &usernames {
            let mc = match wcdb.contact(u).ok().filter(Value::is_object) {
                Some(c) => MemberContact {
                    remark: pick_str(&c, &["remark"]),
                    nick_name: pick_str(&c, &["nickName", "nick_name"]),
                    alias: pick_str(&c, &["alias"]),
                    username: pick_str(&c, &["username"]),
                    user_name: pick_str(&c, &["userName", "user_name"]),
                    encrypt_username: pick_str(&c, &["encryptUsername", "encrypt_username"]),
                    encrypt_user_name: pick_str(&c, &["encryptUserName"]),
                    local_type: 0,
                },
                None => MemberContact::default(),
            };
            contacts.insert(u.clone(), mc);
        }
        let mut vals: Vec<String> = members
            .iter()
            .map(|m| pick_str(m, &["username"]))
            .chain(members.iter().map(|m| pick_str(m, &["originalName"])))
            .collect();
        for c in contacts.values() {
            vals.extend([
                c.username.clone(),
                c.user_name.clone(),
                c.encrypt_username.clone(),
                c.encrypt_user_name.clone(),
                c.alias.clone(),
            ]);
        }
        let refs: Vec<&str> = vals.iter().map(String::as_str).collect();
        let nick_map = match wcdb.group_nicknames(chatroom_id) {
            Ok(Value::Object(m)) => trusted_nicknames(&m, &build_id_candidates(&refs)),
            _ => HashMap::new(),
        };
        let my_wxid = self.my_wxid_cleaned();
        let mut rows: Vec<[String; 5]> = Vec::new();
        for m in &members {
            let wxid = pick_str(m, &["username"]);
            let c = contacts.get(&wxid).cloned().unwrap_or_default();
            let fallback = display.get(&wxid).cloned().unwrap_or_default();
            let nick = if !c.nick_name.is_empty() {
                c.nick_name.clone()
            } else {
                fallback
            };
            let mut cands = build_id_candidates(&[
                &wxid,
                &pick_str(m, &["originalName"]),
                &c.username,
                &c.user_name,
                &c.encrypt_username,
                &c.encrypt_user_name,
                &c.alias,
            ]);
            if clean_account_dir_name(&wxid) == my_wxid {
                cands.push(my_wxid.clone());
            }
            rows.push([
                nick,
                c.remark.clone(),
                resolve_nickname(&nick_map, &cands),
                wxid,
                c.alias.clone(),
            ]);
        }
        if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                AppError::runtime(format!("failed to create {}: {e}", parent.display()))
            })?;
        }
        let meta = [
            "导出工具",
            "WeFlow",
            "导出版本",
            "0.0.2",
            "平台",
            "wechat",
            "导出时间",
            &export_time,
        ];
        let header = ["微信昵称", "微信备注", "群昵称", "wxid", "微信号"];
        if table == MemberTable::Csv {
            let mut all: Vec<Vec<String>> = vec![
                vec!["会话信息".into()],
                [
                    "微信ID",
                    chatroom_id,
                    "",
                    "昵称",
                    &group_name,
                    "备注",
                    &session_remark,
                    "",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
                meta.iter().map(|s| s.to_string()).collect(),
                header.iter().map(|s| s.to_string()).collect(),
            ];
            all.extend(rows.iter().map(|r| r.to_vec()));
            let lines: Vec<String> = all
                .iter()
                .map(|r| {
                    r.iter()
                        .map(|c| csv_text_cell(c))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect();
            write_csv(out, &lines.join("\n")).map_err(|e| AppError::runtime(format!("{e:#}")))?;
        } else {
            use rust_xlsxwriter::{Format, FormatAlign, Workbook};
            let bold = Format::new()
                .set_bold()
                .set_font_name("Calibri")
                .set_font_size(11);
            let wrap = Format::new().set_text_wrap().set_align(FormatAlign::Top);
            let mut wb = Workbook::new();
            let ws = wb.add_worksheet();
            let x = |e: rust_xlsxwriter::XlsxError| AppError::runtime(format!("{e:#}"));
            ws.set_name(worksheet_name("群成员列表")).map_err(x)?;
            ws.write_with_format(0, 0, "会话信息", &bold).map_err(x)?;
            ws.set_row_height(0, 25).map_err(x)?;
            ws.write_with_format(1, 0, "微信ID", &bold).map_err(x)?;
            ws.merge_range(1, 1, 1, 2, chatroom_id, &Format::new())
                .map_err(x)?;
            ws.write_with_format(1, 3, "昵称", &bold).map_err(x)?;
            ws.write(1, 4, group_name.as_str()).map_err(x)?;
            ws.write_with_format(1, 5, "备注", &bold).map_err(x)?;
            ws.merge_range(1, 6, 1, 7, session_remark.as_str(), &Format::new())
                .map_err(x)?;
            ws.set_row_height(1, 20).map_err(x)?;
            // xlsx 的行数和列数上限远小于这些整数类型的范围，写入器在它们溢出之前就会报错
            for (i, pair) in (0u16..).zip(meta.chunks(2)) {
                ws.write_with_format(2, i * 2, pair[0], &bold).map_err(x)?;
                ws.write(2, i * 2 + 1, pair[1]).map_err(x)?;
            }
            ws.set_row_height(2, 20).map_err(x)?;
            for (i, h) in (0u16..).zip(header.iter()) {
                ws.write_with_format(3, i, *h, &bold).map_err(x)?;
            }
            ws.set_row_height(3, 22).map_err(x)?;
            for (col, w) in (0u16..).zip([28.0, 28.0, 28.0, 36.0, 28.0, 18.0, 24.0, 22.0]) {
                ws.set_column_width(col, w).map_err(x)?;
            }
            for (row, r) in (4u32..).zip(rows.iter()) {
                for (c, cell) in (0u16..).zip(r.iter()).take(5) {
                    ws.write_string_with_format(row, c, crate::export::fit_cell(cell), &wrap)
                        .map_err(x)?;
                }
            }
            wb.save(out).map_err(|e| {
                AppError::runtime(format!("failed to write {}: {e}", out.display()))
            })?;
        }
        Ok(GroupExported {
            count: members.len(),
        })
    }
}

/// 按 JSON 指针（JSON Pointer）的规则转义路径中的一段。
fn escape_pointer(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}
