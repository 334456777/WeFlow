//! 足迹的统计（[`Account::footprint_stats`]）。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::{Msg, GAP, TEXT};
use crate::cell::{int_of, text_of};
use crate::db::Account;
use crate::msg::MsgTable;
use crate::msg_row::range_sql;

/// 足迹：一段时间内账号所有者和谁聊过、回复过谁、在哪里被 @，见 [`Account::footprint_stats`]。时间都是 Unix 秒。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Footprint {
    /// 私聊的人数。
    pub people: FootprintPeople,
    /// 范围内有消息的私聊，最近的在前。
    pub private_sessions: Vec<FootprintSession>,
    /// 各私聊的分段，按开始的时间排列：静默超过一小时后开始新的一段。
    pub private_segments: Vec<FootprintSegment>,
    /// 群里 @ 了账号所有者或所有人的消息，最新的在前。
    pub mentions: Vec<FootprintMention>,
    /// 这些消息所在的群，@ 得多的在前。
    pub mention_groups: Vec<MentionGroup>,
    /// 读取的情况。
    pub diagnostics: FootprintDiagnostics,
}

/// 足迹中私聊的人数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FootprintPeople {
    /// 给账号所有者发过消息的。
    pub inbound: usize,
    /// 其中账号所有者也发过消息的。
    pub replied: usize,
    /// 账号所有者发过消息的。
    pub outbound: usize,
}

impl FootprintPeople {
    /// `replied` 除以 `inbound`；没有人发来消息时为 0。
    pub fn reply_rate(&self) -> f64 {
        if self.inbound == 0 {
            return 0.0;
        }
        #[expect(clippy::cast_precision_loss, reason = "会话的个数，远小于 2^53")]
        let rate = self.replied as f64 / self.inbound as f64;
        rate
    }
}

/// 一个私聊或其中一段里双方的消息。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exchange {
    /// 对方发的消息数。
    pub incoming: i64,
    /// 账号所有者发的消息数。
    pub outgoing: i64,
    /// 对方第一条消息的时间；没有时为 0。
    pub first_incoming: i64,
    /// 在那之后账号所有者第一条消息的时间；没有时为 0。
    pub first_reply: i64,
}

impl Exchange {
    /// 双方是否都发过消息。
    pub fn replied(&self) -> bool {
        self.incoming > 0 && self.outgoing > 0
    }

    fn see(&mut self, m: &Msg) {
        if m.mine {
            self.outgoing += 1;
            if self.first_incoming > 0 && m.time >= self.first_incoming && self.first_reply <= 0 {
                self.first_reply = m.time;
            }
        } else {
            self.incoming += 1;
            if self.first_incoming <= 0 || m.time < self.first_incoming {
                self.first_incoming = m.time;
            }
        }
    }
}

/// 足迹中的一个私聊。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FootprintSession {
    /// 对方的用户名。
    pub username: String,
    /// 范围内双方的消息。
    pub exchange: Exchange,
    /// 最后一条消息的时间。
    pub latest: i64,
    /// 最后一条消息的本地 ID。
    pub latest_local_id: i64,
}

/// 私聊中的一段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootprintSegment {
    /// 对方的用户名。
    pub username: String,
    /// 这一段在这个私聊的各段中的序号，从 1 开始。
    pub index: i64,
    /// 第一条消息的时间。
    pub start: i64,
    /// 最后一条消息的时间。
    pub end: i64,
    /// 这一段双方的消息。
    pub exchange: Exchange,
    /// 第一条消息的本地 ID。
    pub first_local_id: i64,
}

/// 群里 @ 了账号所有者的一条消息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FootprintMention {
    /// 群的用户名。
    pub room: String,
    /// 消息的本地 ID。
    pub local_id: i64,
    /// 发送时间。
    pub create_time: i64,
    /// 发送者的用户名；不知道时为空。
    pub sender: String,
    /// 微信保存的消息文字。
    pub content: String,
    /// 消息的 `source` XML，其中列出了 @ 的人。
    pub source: String,
}

/// 账号所有者被 @ 过的一个群。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionGroup {
    /// 群的用户名。
    pub room: String,
    /// 列出的 @ 的条数。
    pub count: i64,
    /// 其中最后一条的时间。
    pub latest: i64,
}

/// 读取足迹的情况。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FootprintDiagnostics {
    /// 账号的消息库个数。
    pub scanned_dbs: usize,
    /// 读取所用的时间。
    pub elapsed: Duration,
    /// 查看过的私聊数。
    pub private_sessions: usize,
    /// 查看过的群聊数。
    pub group_sessions: usize,
}

/// 在足迹里从不算作「人」的账号。
const NOT_PEOPLE: &[&str] = &[
    "weixin",
    "medianote",
    "floatbottle",
    "qmessage",
    "qqmail",
    "fmessage",
    "notifymessage",
    "newsapp",
    "brandsessionholder",
    "brandservicesessionholder",
    "opencustomerservicemsg",
    "notification_messages",
    "userexperience_alarm",
    "helper_folders",
    "@helper_folders",
];

impl Account {
    /// 消息的 `source` XML 中 `<atuserlist>` 是否列出了账号所有者（或所有人）。
    fn mentions_me(&self, source: &str) -> bool {
        let lower = source.to_ascii_lowercase();
        let Some(start) = lower.find("<atuserlist") else {
            return false;
        };
        let Some(open_end) = lower[start..].find('>') else {
            return false;
        };
        let body_start = start + open_end + 1;
        let Some(len) = lower[body_start..].find("</atuserlist>") else {
            return false;
        };
        let body = &source[body_start..body_start + len];
        let body = body
            .trim()
            .trim_start_matches("<![CDATA[")
            .trim_end_matches("]]>");
        body.split(',')
            .map(|t| t.trim().trim_start_matches('@'))
            .any(|t| t.eq_ignore_ascii_case("notify@all") || self.is_me(t))
    }

    /// `begin` 到 `end`（秒，不是正数时不限）之间的足迹。统计会话列表中的全部群聊和私聊，
    /// 私聊不含公众号（`gh_` 开头）和微信的系统会话（`NOT_PEOPLE`）。
    ///
    /// # Errors
    ///
    /// 读取会话列表或某个消息库失败（打开、解密或查询失败）。
    pub fn footprint_stats(&self, begin: i64, end: i64) -> Result<Footprint> {
        let started = Instant::now();
        let (begin, end) = (begin.max(0), end.max(0));
        let (mut private_ids, mut group_ids) = (Vec::new(), Vec::new());
        for u in crate::msg::session_usernames(self)? {
            if u.ends_with("@chatroom") {
                group_ids.push(u);
            } else if !u.starts_with("gh_") && !NOT_PEOPLE.contains(&u.as_str()) {
                private_ids.push(u);
            }
        }

        // 私聊
        let mut sessions: Vec<FootprintSession> = Vec::new();
        let mut segments: Vec<FootprintSegment> = Vec::new();
        let private_tables = self.message_tables_of(&private_ids)?;
        let mine = self.my_ids_of(private_tables.iter().flatten())?;
        for (username, tables) in private_ids.iter().zip(&private_tables) {
            let msgs = self.conversation(tables, &mine, begin, end)?;
            if !msgs.is_empty() {
                let (session, its_segments) = private_chat(username, &msgs);
                sessions.push(session);
                segments.extend(its_segments);
            }
        }
        sessions.sort_by(|a, b| {
            b.latest
                .cmp(&a.latest)
                .then_with(|| a.username.cmp(&b.username))
        });
        segments.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then_with(|| a.username.cmp(&b.username))
                .then(a.index.cmp(&b.index))
        });

        // 群里的 @
        let mut mentions: Vec<FootprintMention> = Vec::new();
        for (room, tables) in group_ids.iter().zip(self.message_tables_of(&group_ids)?) {
            for t in tables {
                mentions.extend(self.mentions_in(room, &t, begin, end)?);
            }
        }
        mentions.sort_by(|a, b| {
            b.create_time
                .cmp(&a.create_time)
                .then(b.local_id.cmp(&a.local_id))
        });

        let count = |counted: fn(&Exchange) -> bool| {
            let sessions = sessions.iter();
            sessions.filter(|s| counted(&s.exchange)).count()
        };
        let people = FootprintPeople {
            inbound: count(|e| e.incoming > 0),
            replied: count(Exchange::replied),
            outbound: count(|e| e.outgoing > 0),
        };
        Ok(Footprint {
            people,
            private_sessions: sessions,
            private_segments: segments,
            mention_groups: mention_groups(&mentions),
            mentions,
            diagnostics: FootprintDiagnostics {
                scanned_dbs: self.message_dbs()?.len(),
                elapsed: started.elapsed(),
                private_sessions: private_ids.len(),
                group_sessions: group_ids.len(),
            },
        })
    }

    /// 群 `room` 的一张表在 `begin` 到 `end` 之间 @ 了账号所有者或所有人的消息。
    fn mentions_in(
        &self,
        room: &str,
        t: &MsgTable,
        begin: i64,
        end: i64,
    ) -> Result<Vec<FootprintMention>> {
        let range = range_sql("m.create_time", begin, end);
        let sql = format!(
            "select m.local_id as local_id, m.create_time as create_time, m.message_content as message_content, m.source as source, \
             n.user_name as sender_username from \"{}\" m left join Name2Id n on n.rowid = m.real_sender_id \
             where m.local_type = {TEXT}{range} and (typeof(m.source) = 'blob' or m.source like '%atuserlist%')",
            t.table
        );
        self.with_db(&t.db, |conn| {
            let mut stmt = conn
                .prepare(&sql)
                .with_context(|| format!("bad query: {sql}"))?;
            let mut rows = stmt.query([])?;
            let mut found = Vec::new();
            // 边读边匹配：压缩的 source 只有解码后才能检查，这样的行占大多数
            while let Some(row) = rows.next()? {
                let content = text_of(row.get_ref(2)?);
                if !content.contains(['@', '\u{ff20}']) {
                    continue;
                }
                let source = text_of(row.get_ref(3)?);
                if self.mentions_me(&source) {
                    found.push(FootprintMention {
                        room: room.to_string(),
                        local_id: int_of(row.get_ref(0)?).unwrap_or(0),
                        create_time: int_of(row.get_ref(1)?).unwrap_or(0),
                        sender: text_of(row.get_ref(4)?),
                        content,
                        source,
                    });
                }
            }
            Ok(found)
        })
    }
}

/// 与 `username` 的私聊中按时间顺序的消息：整个私聊，以及静默超过 [`GAP`] 后重新开始的各段。
fn private_chat(username: &str, msgs: &[Msg]) -> (FootprintSession, Vec<FootprintSegment>) {
    let mut session = FootprintSession {
        username: username.to_string(),
        ..FootprintSession::default()
    };
    let mut segments: Vec<FootprintSegment> = Vec::new();
    let mut current: Option<FootprintSegment> = None;
    let (mut index, mut last_time) = (0, 0);
    for m in msgs {
        if last_time > 0 && m.time - last_time > GAP {
            segments.extend(current.take());
        }
        let segment = current.get_or_insert_with(|| {
            index += 1;
            FootprintSegment {
                username: username.to_string(),
                index,
                start: m.time,
                end: m.time,
                exchange: Exchange::default(),
                first_local_id: m.local_id,
            }
        });
        session.exchange.see(m);
        segment.exchange.see(m);
        segment.end = m.time;
        if session.latest <= 0
            || m.time > session.latest
            || (m.time == session.latest && m.local_id > session.latest_local_id)
        {
            (session.latest, session.latest_local_id) = (m.time, m.local_id);
        }
        last_time = m.time;
    }
    segments.extend(current);
    (session, segments)
}

/// `mentions` 所在的群，@ 得多的在前。
fn mention_groups(mentions: &[FootprintMention]) -> Vec<MentionGroup> {
    let mut groups: HashMap<&str, (i64, i64)> = HashMap::new();
    for m in mentions {
        let g = groups.entry(&m.room).or_default();
        g.0 += 1;
        g.1 = g.1.max(m.create_time);
    }
    let mut groups: Vec<MentionGroup> = groups
        .into_iter()
        .map(|(room, (count, latest))| MentionGroup {
            room: room.to_string(),
            count,
            latest,
        })
        .collect();
    groups.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then(b.latest.cmp(&a.latest))
            .then_with(|| a.room.cmp(&b.room))
    });
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{MsgSpec, TestDir, DAY, T0};
    use crate::report::tests::{session, world};

    fn footprint() -> (TestDir, Account) {
        let at = |who: &str| format!("<msgsource><atuserlist>{who}</atuserlist></msgsource>");
        world(
            "footprint",
            &[
                "wxid_pal",
                "wxid_lone",
                "wxid_quiet",
                "gh_x",
                "medianote",
                "g1@chatroom",
                "g2@chatroom",
            ]
            .map(session),
            &[
                (
                    "wxid_pal",
                    vec![
                        MsgSpec::text(1, "wxid_pal", T0, "a"),
                        MsgSpec::text(2, "wxid_me", T0 + 60, "b"),
                        MsgSpec::text(3, "wxid_pal", T0 + DAY, "c"),
                        MsgSpec::text(4, "wxid_me", T0 + DAY + 30, "d"),
                        MsgSpec::text(5, "wxid_pal", T0 + 3 * DAY, "e"),
                    ],
                ),
                (
                    "wxid_lone",
                    vec![
                        MsgSpec::text(1, "wxid_lone", T0 + 5, "x"),
                        MsgSpec::text(2, "wxid_lone", T0 + 6, "y"),
                    ],
                ),
                (
                    "wxid_quiet",
                    vec![MsgSpec::text(1, "wxid_me", T0 + 70, "hello?")],
                ),
                (
                    "g1@chatroom",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0 + 10, "wxid_bob:\n@Me hello")
                            .with_source(&at("wxid_me")),
                        MsgSpec::text(2, "wxid_bob", T0 + 20, "wxid_bob:\n@Carol hi")
                            .with_source(&at("wxid_carol")),
                        MsgSpec::text(3, "wxid_quiet", T0 + 100, "wxid_quiet:\n@all meeting")
                            .with_source(&at("notify@all")),
                        MsgSpec::text(4, "wxid_bob", T0 + 150, "no at sign here")
                            .with_source(&at("wxid_me")),
                        MsgSpec::text(5, "wxid_bob", T0 + 200, "wxid_bob:\n@Me again")
                            .with_source(&at("wxid_me_ab12,wxid_carol")),
                    ],
                ),
                (
                    "g2@chatroom",
                    vec![MsgSpec::text(1, "wxid_bob", T0 + 50, "@Me there")
                        .with_source(&at("wxid_me"))],
                ),
            ],
        )
    }

    /// 足迹中各私聊的用户名。
    fn people(footprint: &Footprint) -> Vec<&str> {
        let sessions = footprint.private_sessions.iter();
        sessions.map(|s| s.username.as_str()).collect()
    }

    #[test]
    fn footprint_private_sessions_summary_and_segments() {
        let v = footprint().1.footprint_stats(0, 0).unwrap();
        let ids = people(&v);
        assert_eq!(
            ids,
            ["wxid_pal", "wxid_quiet", "wxid_lone"],
            "people only, newest activity first; gh_/medianote are not people"
        );
        let pal = &v.private_sessions[0];
        assert_eq!(
            (
                pal.exchange.incoming,
                pal.exchange.outgoing,
                pal.exchange.replied()
            ),
            (3, 2, true)
        );
        assert_eq!(
            (
                pal.exchange.first_incoming,
                pal.exchange.first_reply,
                pal.latest
            ),
            (T0, T0 + 60, T0 + 3 * DAY)
        );
        assert_eq!(pal.latest_local_id, 5);
        assert!(!v.private_sessions[2].exchange.replied());
        let counted = FootprintPeople {
            inbound: 2,
            replied: 1,
            outbound: 2,
        };
        assert_eq!(v.people, counted);
        assert!((v.people.reply_rate() - 0.5).abs() < f64::EPSILON);

        let segs: Vec<&FootprintSegment> = v
            .private_segments
            .iter()
            .filter(|s| s.username == "wxid_pal")
            .collect();
        assert_eq!(segs.len(), 3, "gaps of more than an hour split the chat");
        let messages = |s: &FootprintSegment| s.exchange.incoming + s.exchange.outgoing;
        assert_eq!(
            (
                messages(segs[0]),
                segs[0].end - segs[0].start,
                segs[0].exchange.replied()
            ),
            (2, 60, true)
        );
        assert_eq!(
            (messages(segs[2]), segs[2].exchange.replied(), segs[2].index),
            (1, false, 3)
        );
        assert_eq!(segs[1].first_local_id, 3);
    }

    #[test]
    fn footprint_mentions_use_the_atuserlist_and_count_at_all() {
        let v = footprint().1.footprint_stats(0, 0).unwrap();
        let got: Vec<(&str, i64)> = v
            .mentions
            .iter()
            .map(|m| (m.room.as_str(), m.local_id))
            .collect();
        // 最新的在前；@Carol 不是我；`no at sign here` 的文字里没有 @
        assert_eq!(
            got,
            [
                ("g1@chatroom", 5),
                ("g1@chatroom", 3),
                ("g2@chatroom", 1),
                ("g1@chatroom", 1)
            ]
        );
        assert_eq!(v.mentions[0].sender, "wxid_bob");
        assert_eq!((v.mentions.len(), v.mention_groups.len()), (4, 2));
        let group = |room: &str, count, latest| MentionGroup {
            room: room.to_string(),
            count,
            latest,
        };
        assert_eq!(
            v.mention_groups,
            [
                group("g1@chatroom", 3, T0 + 200),
                group("g2@chatroom", 1, T0 + 50)
            ]
        );
    }

    #[test]
    fn footprint_counts_only_the_range() {
        let (_dir, a) = footprint();
        let v = a.footprint_stats(T0 + 60, T0 + 150).unwrap();
        // 在 [T0+60, T0+150] 之内只有 g1#3（T0+100 的 @all）是 @；g2#1（T0+50）在范围之前
        assert_eq!(v.mentions.len(), 1);
        // pal（我在 T0+60 的回复）和 quiet（T0+70）在范围内有消息，lone 的消息都在范围之前
        assert_eq!(people(&v), ["wxid_quiet", "wxid_pal"]);
    }

    /// 给了时间范围的任何一端，时间为负的 @ 都不计，两端都不限时计入（#1633）。
    #[test]
    fn a_footprint_with_one_end_of_a_range_leaves_out_mentions_sent_before_the_epoch() {
        let mention = |id, at| {
            MsgSpec::text(
                id,
                "wxid_bob",
                at,
                "wxid_bob:
@Me hello",
            )
            .with_source("<msgsource><atuserlist>wxid_me</atuserlist></msgsource>")
        };
        let (_dir, a) = world(
            "footprint-one-end",
            &["g1@chatroom"].map(session),
            &[("g1@chatroom", vec![mention(1, T0), mention(2, -5)])],
        );
        for ((begin, end), want) in [
            ((0, 0), &[1, 2][..]),
            ((0, T0 + DAY), &[1]),
            ((1, 0), &[1]),
            ((0, T0 - 1), &[]),
        ] {
            let mentions = a.footprint_stats(begin, end).unwrap().mentions;
            let ids: Vec<i64> = mentions.iter().map(|m| m.local_id).collect();
            assert_eq!(ids, want, "{begin} to {end}");
        }
    }

    #[test]
    fn mention_parsing_edge_cases() {
        let (_dir, a) = account_for_mentions();
        assert!(a.mentions_me(
            "<msgsource><atuserlist><![CDATA[wxid_me, wxid_x]]></atuserlist></msgsource>"
        ));
        assert!(a.mentions_me("<ATUSERLIST>@wxid_me</ATUSERLIST>"));
        assert!(a.mentions_me("<atuserlist>notify@all</atuserlist>"));
        assert!(!a.mentions_me("<atuserlist>wxid_other</atuserlist>"));
        assert!(!a.mentions_me("<msgsource><other/></msgsource>"));
        assert!(!a.mentions_me(""));
        assert!(!a.mentions_me("<atuserlist>wxid_me"), "unterminated list");
    }

    /// 任意 @ 列表里有账号自己（写成裸 wxid 或账号目录名，大小写、空白和 `@` 不影响）或所有人时才算提到了自己，
    /// 与列表的先后、放不放在 CDATA 里无关。
    #[test]
    fn any_mention_list_names_the_owner_or_does_not() {
        // 只用账号的名称，所有用例共用这个测试建的账号，测试结束时删除它的目录（#1744）
        let (_dir, account) = account_for_mentions();
        let lists = (
            proptest::collection::vec("wxid_(x|me2|m|me_2000)", 0..4),
            proptest::option::of(proptest::sample::select(
                &[
                    "wxid_me",
                    "WXID_ME",
                    " @wxid_me",
                    "notify@all",
                    "wxid_me_ab12",
                ][..],
            )),
            proptest::num::usize::ANY,
            proptest::bool::ANY,
        );
        let mut runner = proptest::test_runner::TestRunner::new(crate::property_cases(256));
        let checked = runner.run(&lists, |(others, me, at, cdata)| {
            let mut list = others;
            if let Some(me) = me {
                list.insert(at % (list.len() + 1), me.to_string());
            }
            let list = list.join(", ");
            let list = if cdata {
                format!("<![CDATA[{list}]]>")
            } else {
                list
            };
            let source = format!(
                "<msgsource><atuserlist>{list}</atuserlist><silence>0</silence></msgsource>"
            );
            proptest::prop_assert_eq!(account.mentions_me(&source), me.is_some(), "{}", source);
            Ok(())
        });
        if let Err(failure) = checked {
            panic!("{failure}");
        }
    }

    fn account_for_mentions() -> (TestDir, Account) {
        let (dir, acct) = world("mentions", &[], &[]);
        (dir, acct.with_my_wxid(Some("wxid_me_ab12".into())))
    }
}
