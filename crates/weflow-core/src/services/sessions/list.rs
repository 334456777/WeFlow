//! 会话列表和它没读出来的部分：会话表以外的读取失败时照样列出能列出的，读不出来的不当作没有，给出警告（#1615）。

use std::collections::BTreeMap;

use weflow_native::contact::Contact;

use super::{is_enterprise_openim, is_special_weixin};
use crate::contract::Session;
use crate::error::{AppError, AppResult};
use crate::insight::fill;
use crate::locale::tr;
use crate::read_failures::ReadFailures;
use crate::services::identity::read_or_absent;
use crate::services::session_kind::is_official;

/// 会话列表在会话表以外要读的一项，各项的失败分别提示。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::services) enum Part {
    /// 联系人：企业微信联系人的类型，以及由联系人列出的会话。
    Contacts,
    /// 公众号的消息表，它的时间和未读数由此得出。
    Times,
    /// 公众号的最新消息，它的未读数和摘要由此得出。
    Unread,
}

impl Part {
    /// 这一项读不出来时的警告，`{message}` 是原因。
    fn warning(self) -> &'static str {
        match self {
            Self::Contacts => tr(
                "Reading the contacts failed; the chat list may lack WeCom chats and official accounts: {message}",
                "读取联系人失败，会话列表可能缺少企业微信和公众号的会话：{message}",
            ),
            Self::Times => tr(
                "Reading the messages of an official account failed; the chat list lacks its time and unread count: {message}",
                "读取公众号的消息失败，会话列表里没有它的时间和未读数：{message}",
            ),
            Self::Unread => tr(
                "Reading the latest messages of an official account failed; the chat list lacks its unread count: {message}",
                "读取公众号的最新消息失败，会话列表里没有它的未读数：{message}",
            ),
        }
    }
}

/// 会话列表，以及它没读出来的部分。
#[derive(Debug, Default)]
pub(crate) struct SessionList {
    /// 列出的会话。
    pub(crate) sessions: Vec<Session>,
    /// 读不出联系人的原因；有的话，可能没有列出 [`depends_on_contacts`](Self::depends_on_contacts) 的会话。
    contacts: Vec<AppError>,
    /// 读不出来的公众号（键是用户名）：哪一项，以及原因。
    accounts: BTreeMap<String, (Part, AppError)>,
}

impl SessionList {
    /// 会话 `username` 是否由联系人决定列不列出：企业微信联系人、公众号和 `weixin…` 账号。
    pub(crate) fn depends_on_contacts(username: &str) -> bool {
        is_official(username) || is_special_weixin(username) || is_enterprise_openim(username)
    }

    /// 会话 `username` 的时间是否由它的消息得出，而不是会话表写的。
    pub(crate) fn times_from_messages(username: &str) -> bool {
        is_official(username)
    }

    /// 读到的联系人 `read`；账号没有时为空，读不出来时记下原因，也为空。
    pub(super) fn contacts(&mut self, read: anyhow::Result<Vec<Contact>>) -> Vec<Contact> {
        read_or_absent(read).unwrap_or_else(|why| {
            self.contacts.push(why);
            Vec::new()
        })
    }

    /// 记下公众号 `username` 的 `part` 因为 `why` 读不出来。
    pub(super) fn unreadable(&mut self, username: &str, part: Part, why: AppError) {
        self.accounts.insert(username.to_string(), (part, why));
    }

    /// 是否读不出联系人：可能没有列出 [`depends_on_contacts`](Self::depends_on_contacts) 的会话。
    pub(crate) fn may_lack_chats(&self) -> bool {
        !self.contacts.is_empty()
    }

    /// 列出的 `session` 的最后时间；读不出来时为 `None`。
    pub(crate) fn last_timestamp(&self, session: &Session) -> Option<i64> {
        let unreadable = self.accounts.get(&session.username);
        (!matches!(unreadable, Some((Part::Times, _)))).then_some(session.last_timestamp)
    }

    /// 列出的 `session` 的未读数；读不出来时为 `None`。
    pub(crate) fn unread_count(&self, session: &Session) -> Option<i64> {
        let known = !self.accounts.contains_key(&session.username);
        known.then_some(session.unread_count)
    }

    /// 列出的会话，一个也不缺。
    ///
    /// # Errors
    ///
    /// 可能缺少会话时返回读不出联系人的错误。
    pub(in crate::services) fn complete(self) -> AppResult<Vec<Session>> {
        match self.contacts.into_iter().next() {
            Some(why) => Err(why),
            None => Ok(self.sessions),
        }
    }

    /// 要给出的警告：`told` 记着之前的列表提示过的原因，连续出现的不再提示。
    pub(super) fn warnings(&self, told: &mut ReadFailures<Part>) -> Vec<String> {
        let contacts = self.contacts.iter();
        let contacts = contacts.map(|why| (Part::Contacts, "", why.message.as_str()));
        let accounts = self.accounts.iter();
        let accounts = accounts.map(|(id, (part, why))| (*part, id.as_str(), why.message.as_str()));
        let unreadable: Vec<(Part, &str, &str)> = contacts.chain(accounts).collect();
        let mut warnings = Vec::new();
        for step in [Part::Contacts, Part::Times, Part::Unread] {
            let failed = unreadable.iter().filter(|(part, ..)| *part == step);
            let causes = told.read_all_but(step, failed.map(|(_, id, why)| (*id, *why)));
            warnings.extend(causes.into_iter().map(|why| {
                let vars = [("message", why.to_string())];
                fill(step.warning(), &vars)
            }));
        }
        warnings
    }
}
