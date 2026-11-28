//! 最常读的几种回答的视图，供人阅读：列表用表格，单项用卡片，消息用聊天记录，统计用条形图。
//!
//! 视图只显示读者需要的内容：写名字而不是 wxid，时间和种类写成文字，每行适合终端的宽度，
//! 下面在 stderr 上用灰色的附注说明省去了什么、怎样看到更多。
//! `--verbose` 按 [`weflow_core::render`] 的方式显示回答的每个字段，`--json` 显示文档本身；
//! 回答不是视图预期的形状时，同样按 [`weflow_core::render`] 的方式显示。

mod chat;
mod layout;
mod lists;
mod messages;
mod stats;
mod when;

use std::collections::HashMap;

use serde_json::Value;
use weflow_core::reads::Read;
use weflow_core::services::ServiceHub;

use crate::cli::Commands;
use crate::commands::analytics::{AnalyticsCommand, AnalyticsSubcommand};
use crate::commands::biz::{BizCommand, BizSubcommand};
use crate::commands::chat::{ChatCommand, ChatSubcommand};
use crate::commands::group::{GroupCommand, GroupSubcommand};
use crate::commands::sns::{SnsCommand, SnsSubcommand};

pub(crate) use layout::{Glyphs, Style};

/// 聊天窗口为各个用户名显示的名字：联系人的备注或昵称、成员的群昵称、群的名字。
/// 不在其中的用户名没有可显示的名字。
pub(crate) type Names = HashMap<String, String>;

/// 视图打印的内容：写到 stdout 的各行，以及写到 stderr 的附注。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    /// 各行，以换行符结尾。
    pub(crate) body: String,
    /// 省去了什么、怎样看到更多，以换行符结尾。
    pub(crate) note: Option<String>,
}

impl Shown {
    /// 由 `lines`（每行都以换行符结尾）和 `note` 组成。
    fn of(lines: Vec<String>, note: Option<String>) -> Self {
        let mut body = lines.join("\n");
        body.push('\n');
        Self { body, note }
    }
}

/// 时间范围（`--start`、`--end`）的两端，保持命令收到的原样。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    start: Option<String>,
    end: Option<String>,
}

impl Span {
    /// 命令的 `--start` 和 `--end`。
    fn of(start: &Option<String>, end: &Option<String>) -> Self {
        Self {
            start: start.clone(),
            end: end.clone(),
        }
    }

    /// 写成文字的范围：`全部时间`、`2026-01-01 ~ 2026-03-31`、`2026-01-01 起` 或 `至 2026-03-31`。
    fn words(&self, style: &Style) -> String {
        match (&self.start, &self.end) {
            (None, None) => style.tr("all time", "全部时间").to_string(),
            (Some(s), Some(e)) => format!("{s} ~ {e}"),
            (Some(s), None) => format!("{}{s}{}", style.tr("from ", ""), style.tr("", " 起")),
            (None, Some(e)) => format!("{}{e}", style.tr("until ", "至 ")),
        }
    }
}

/// 显示命令的回答所用的视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum View {
    /// `chat sessions`，最多显示 `limit` 个（0 表示全部）。
    Sessions { limit: usize },
    /// `chat contacts`：按种类分成几个表格的联系人。
    Contacts,
    /// `chat contact`：一个联系人的卡片。
    Contact,
    /// `chat tab-counts`：每类联系人的数量。
    TabCounts,
    /// `chat detail`：会话的详情卡片。
    Detail,
    /// `chat messages`：`session_id` 的一页消息，最多 `limit` 条。
    Messages { session_id: String, limit: i32 },
    /// `chat message`：`session_id` 中的一条消息。
    Message { session_id: String },
    /// `chat search`：跳过 `offset` 条之后，`keyword` 的最多 `limit` 条结果。
    Search {
        keyword: String,
        limit: i32,
        offset: i32,
    },
    /// `group list`：群聊的表格。
    GroupList,
    /// `group members`：`chatroom_id` 的成员，`counts` 时带各自的消息数。
    GroupMembers { chatroom_id: String, counts: bool },
    /// `group ranking`，显示前 `limit` 名（0 表示全部）。
    GroupRanking { limit: usize, span: Span },
    /// `group hours`：群的消息按小时的分布。
    GroupHours { span: Span },
    /// `group media`：群的消息按种类的分布。
    GroupMedia { span: Span },
    /// `group member`：一位成员的统计。
    GroupMember { span: Span },
    /// `group member-messages`：一位成员的一页消息。
    MemberMessages {
        chatroom_id: String,
        username: String,
        limit: usize,
    },
    /// `analytics overall`：私聊的整体统计。
    AnalyticsOverall,
    /// `analytics rankings`，显示前 `limit` 名（0 表示全部）。
    AnalyticsRankings { limit: usize, span: Span },
    /// `analytics time`：私聊的消息的时间分布。
    AnalyticsTime,
    /// `biz accounts`：关注的公众号。
    BizAccounts,
    /// `sns users`：发过朋友圈的人。
    SnsUsers,
    /// `sns stats`：朋友圈的统计。
    SnsStats,
}

impl View {
    /// `command` 的回答所用的视图；按 [`weflow_core::render`] 显示任意回答的方式显示的命令为 `None`。
    pub(crate) fn of(command: &Commands) -> Option<Self> {
        Some(match command {
            Commands::Chat(ChatCommand { command }) => match command {
                ChatSubcommand::Sessions { limit } => Self::Sessions { limit: *limit },
                ChatSubcommand::Contacts { .. } => Self::Contacts,
                ChatSubcommand::Contact { .. } => Self::Contact,
                ChatSubcommand::TabCounts => Self::TabCounts,
                ChatSubcommand::Detail { .. } => Self::Detail,
                ChatSubcommand::Messages(page) => Self::Messages {
                    session_id: page.session_id.clone(),
                    limit: page.limit,
                },
                ChatSubcommand::Message { session_id, .. } => Self::Message {
                    session_id: session_id.clone(),
                },
                ChatSubcommand::Search {
                    keyword,
                    limit,
                    offset,
                    ..
                } => Self::Search {
                    keyword: keyword.clone(),
                    limit: *limit,
                    offset: *offset,
                },
                _ => return None,
            },
            Commands::Group(GroupCommand { command }) => match command {
                GroupSubcommand::List => Self::GroupList,
                GroupSubcommand::Members {
                    chatroom_id,
                    counts,
                } => Self::GroupMembers {
                    chatroom_id: chatroom_id.clone(),
                    counts: *counts,
                },
                GroupSubcommand::Ranking {
                    limit, start, end, ..
                } => Self::GroupRanking {
                    limit: *limit,
                    span: Span::of(start, end),
                },
                GroupSubcommand::Hours { start, end, .. } => Self::GroupHours {
                    span: Span::of(start, end),
                },
                GroupSubcommand::Media { start, end, .. } => Self::GroupMedia {
                    span: Span::of(start, end),
                },
                GroupSubcommand::Member { start, end, .. } => Self::GroupMember {
                    span: Span::of(start, end),
                },
                GroupSubcommand::MemberMessages {
                    chatroom_id,
                    username,
                    limit,
                    ..
                } => Self::MemberMessages {
                    chatroom_id: chatroom_id.clone(),
                    username: username.clone(),
                    limit: *limit,
                },
                _ => return None,
            },
            Commands::Analytics(AnalyticsCommand { command }) => match command {
                AnalyticsSubcommand::Overall => Self::AnalyticsOverall,
                AnalyticsSubcommand::Rankings { limit, start, end } => Self::AnalyticsRankings {
                    limit: *limit,
                    span: Span::of(start, end),
                },
                AnalyticsSubcommand::Time => Self::AnalyticsTime,
                _ => return None,
            },
            Commands::Biz(BizCommand {
                command: BizSubcommand::Accounts,
            }) => Self::BizAccounts,
            Commands::Sns(SnsCommand { command }) => match command {
                SnsSubcommand::Users => Self::SnsUsers,
                SnsSubcommand::Stats { .. } => Self::SnsStats,
                _ => return None,
            },
            _ => return None,
        })
    }

    /// 这个视图用的读取，由命令的读取 `read` 改成：消息和联系人按聊天窗口的显示解析；
    /// 视图自己截到上限的列表整个读出，视图才能说出一共有多少。
    pub(crate) fn read(&self, read: Read) -> Read {
        match (self, read) {
            (Self::Sessions { .. }, Read::ChatSessions { .. }) => Read::ChatSessions { limit: 0 },
            (Self::Contacts, Read::ChatContacts { .. }) => Read::ChatContacts { parsed: true },
            (Self::Messages { .. }, Read::ChatMessages(mut page)) => {
                page.parsed = true;
                Read::ChatMessages(page)
            }
            (
                Self::Message { .. },
                Read::ChatMessage {
                    session_id,
                    local_id,
                    server_id,
                    create_time,
                    ..
                },
            ) => Read::ChatMessage {
                session_id,
                local_id,
                server_id,
                create_time,
                parsed: true,
            },
            (
                Self::Search { .. },
                Read::ChatSearch {
                    keyword,
                    session,
                    limit,
                    offset,
                    start,
                    end,
                    ..
                },
            ) => Read::ChatSearch {
                keyword,
                session,
                limit,
                offset,
                start,
                end,
                parsed: true,
            },
            (Self::AnalyticsRankings { .. }, Read::AnalyticsRankings { start, end, .. }) => {
                Read::AnalyticsRankings {
                    limit: 0,
                    start,
                    end,
                }
            }
            (
                Self::GroupRanking { .. },
                Read::GroupRanking {
                    chatroom_id,
                    start,
                    end,
                    ..
                },
            ) => Read::GroupRanking {
                chatroom_id,
                limit: 0,
                start,
                end,
            },
            (_, read) => read,
        }
    }

    /// 视图为 `data` 中的用户名显示的名字，在 `hub` 上查找；视图里没有要显示名字的用户名时为空。
    pub(crate) fn names(&self, hub: &ServiceHub, data: &Value) -> Names {
        let usernames = |items: &mut dyn Iterator<Item = &Value>, key: &str| -> Vec<String> {
            let mut seen: Vec<String> = Vec::new();
            for name in items.filter_map(|item| item[key].as_str()) {
                if !name.is_empty() && !seen.iter().any(|s| s == name) {
                    seen.push(name.to_string());
                }
            }
            seen
        };
        match self {
            Self::Messages { session_id, .. } | Self::Message { session_id } => {
                let items: Vec<&Value> = match data {
                    Value::Array(items) => items.iter().collect(),
                    other => vec![other],
                };
                let mut wanted = usernames(&mut items.iter().copied(), "senderUsername");
                wanted.push(session_id.clone());
                hub.names_in_chat(Some(session_id), &wanted)
            }
            Self::Search { .. } => {
                let items = data.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut wanted = usernames(&mut items.iter(), "senderUsername");
                wanted.extend(usernames(&mut items.iter(), "_session_id"));
                hub.names_in_chat(None, &wanted)
            }
            Self::MemberMessages {
                chatroom_id,
                username,
                ..
            } => hub.names_in_chat(Some(chatroom_id), &[username.clone(), chatroom_id.clone()]),
            Self::GroupMembers { chatroom_id, .. } => {
                hub.names_in_chat(None, std::slice::from_ref(chatroom_id))
            }
            Self::SnsUsers => {
                let wanted: Vec<String> = data["usernames"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                hub.names_in_chat(None, &wanted)
            }
            _ => Names::new(),
        }
    }

    /// 用这个视图显示 `data`；`data` 不是视图预期的形状时为 `None`。
    pub(crate) fn render(&self, data: &Value, names: &Names, style: &Style) -> Option<Shown> {
        match self {
            Self::Sessions { limit } => chat::sessions(data, *limit, style),
            Self::Contacts => chat::contacts(data, style),
            Self::Contact => chat::contact(data, style),
            Self::TabCounts => chat::tab_counts(data, style),
            Self::Detail => chat::detail(data, style),
            Self::Messages { session_id, limit } => {
                messages::page(data, session_id, *limit, names, style)
            }
            Self::Message { session_id } => messages::one(data, session_id, names, style),
            Self::Search {
                keyword,
                limit,
                offset,
            } => messages::search(data, keyword, *limit, *offset, names, style),
            Self::MemberMessages {
                chatroom_id,
                username,
                limit,
            } => messages::member(data, chatroom_id, username, *limit, names, style),
            Self::GroupList => lists::groups(data, style),
            Self::GroupMembers {
                chatroom_id,
                counts,
            } => lists::members(data, chatroom_id, *counts, names, style),
            Self::GroupRanking { limit, span } => stats::group_ranking(data, *limit, span, style),
            Self::GroupHours { span } => stats::group_hours(data, span, style),
            Self::GroupMedia { span } => stats::group_media(data, span, style),
            Self::GroupMember { span } => stats::group_member(data, span, style),
            Self::AnalyticsOverall => stats::overall(data, style),
            Self::AnalyticsRankings { limit, span } => stats::rankings(data, *limit, span, style),
            Self::AnalyticsTime => stats::time(data, style),
            Self::BizAccounts => lists::biz_accounts(data, style),
            Self::SnsUsers => lists::sns_users(data, names, style),
            Self::SnsStats => lists::sns_stats(data, style),
        }
    }
}

/// `value[key]` 的文字，去掉首尾的空白；没有或不是文字时为空。
fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value[key].as_str().unwrap_or("").trim()
}

/// `value[key]` 的数；没有或不是整数时为 0。
fn number(value: &Value, key: &str) -> i64 {
    value[key].as_i64().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// 命令行 `args`（从程序名开始）的视图。
    fn view(args: &[&str]) -> Option<View> {
        View::of(&crate::cli::Cli::try_parse_from(args).unwrap().command)
    }

    #[test]
    fn the_commands_people_read_have_a_view_and_the_others_do_not() {
        assert_eq!(
            view(&["weflow", "chat", "sessions", "--limit", "30"]),
            Some(View::Sessions { limit: 30 })
        );
        assert_eq!(
            view(&["weflow", "chat", "messages", "a@chatroom"]),
            Some(View::Messages {
                session_id: "a@chatroom".into(),
                limit: 50
            })
        );
        assert_eq!(
            view(&["weflow", "analytics", "time"]),
            Some(View::AnalyticsTime)
        );
        assert_eq!(view(&["weflow", "config", "path"]), None);
        assert_eq!(view(&["weflow", "chat", "dates", "x"]), None);
    }

    #[test]
    fn a_view_reads_messages_parsed_and_lists_whole() {
        let page = weflow_core::reads::MessagePage {
            session_id: "x".into(),
            limit: 10,
            offset: 0,
            before: None,
            after: None,
            since: None,
            parsed: false,
        };
        let messages = View::Messages {
            session_id: "x".into(),
            limit: 10,
        };
        let Read::ChatMessages(read) = messages.read(Read::ChatMessages(page)) else {
            panic!("a page of messages");
        };
        assert!(read.parsed);
        assert_eq!(
            View::Sessions { limit: 30 }.read(Read::ChatSessions { limit: 30 }),
            Read::ChatSessions { limit: 0 }
        );
        // 视图不改动其他种类的读取
        assert_eq!(
            View::Contacts.read(Read::ChatTabCounts),
            Read::ChatTabCounts
        );
    }
}
