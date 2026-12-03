//! 足迹的统计（[`Account::footprint_stats`]）。

use std::collections::HashMap;
use std::time::Instant;

use anyhow::Result;
use serde_json::{json, Map, Value};

use super::{int, range_sql, text, GAP, TEXT};
use crate::db::Account;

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

    /// 足迹的统计：`{ summary, private_sessions, private_segments, mentions, mention_groups, diagnostics }`。
    ///
    /// `options` 中可以给出 `beginTimestamp`、`endTimestamp`（秒，0 表示不限）。统计会话列表中的全部群聊和私聊，
    /// 私聊不含公众号（`gh_` 开头）和微信的系统会话（`NOT_PEOPLE`）。
    ///
    /// # Errors
    ///
    /// 读取会话列表或某个消息库失败（打开、解密或查询失败）。
    pub fn footprint_stats(&self, options: &Value) -> Result<Value> {
        let started = Instant::now();
        let num = |key: &str| options.get(key).and_then(Value::as_i64).unwrap_or(0).max(0);
        let (begin, end) = (num("beginTimestamp"), num("endTimestamp"));
        let (mut private_ids, mut group_ids) = (Vec::new(), Vec::new());
        for u in crate::msg::session_usernames(self)? {
            if u.ends_with("@chatroom") {
                group_ids.push(u);
            } else if !u.starts_with("gh_") && !NOT_PEOPLE.contains(&u.as_str()) {
                private_ids.push(u);
            }
        }

        // 私聊
        let mut sessions: Vec<Value> = Vec::new();
        let mut segments: Vec<Value> = Vec::new();
        let private_tables = self.message_tables_of(&private_ids)?;
        let mine = self.my_ids_of(private_tables.iter().flatten())?;
        for (sid, tables) in private_ids.iter().zip(&private_tables) {
            let msgs = self.conversation(tables, &mine, begin, end)?;
            if msgs.is_empty() {
                continue;
            }
            let (mut inc, mut out, mut first_in, mut first_reply) = (0i64, 0i64, 0i64, 0i64);
            let (mut latest, mut anchor) = (0i64, 0i64);
            let mut seg: Option<Segment> = None;
            let mut seg_no = 0i64;
            let mut last_ts = 0i64;
            for m in &msgs {
                if last_ts > 0 && m.time - last_ts > GAP {
                    if let Some(s) = seg.take() {
                        segments.push(s.finish(sid));
                    }
                }
                let s = seg.get_or_insert_with(|| {
                    seg_no += 1;
                    Segment::new(seg_no, m.time, m.local_id)
                });
                if m.mine {
                    out += 1;
                    if first_in > 0 && m.time >= first_in && first_reply <= 0 {
                        first_reply = m.time;
                    }
                    s.out += 1;
                    if s.first_in > 0 && m.time >= s.first_in && s.first_reply <= 0 {
                        s.first_reply = m.time;
                    }
                } else {
                    inc += 1;
                    if first_in <= 0 || m.time < first_in {
                        first_in = m.time;
                    }
                    s.inc += 1;
                    if s.first_in <= 0 || m.time < s.first_in {
                        s.first_in = m.time;
                    }
                }
                if latest <= 0 || m.time > latest || (m.time == latest && m.local_id > anchor) {
                    (latest, anchor) = (m.time, m.local_id);
                }
                s.end = m.time;
                last_ts = m.time;
            }
            if let Some(s) = seg.take() {
                segments.push(s.finish(sid));
            }
            sessions.push(json!({
                "session_id": sid, "incoming_count": inc, "outgoing_count": out, "replied": inc > 0 && out > 0,
                "first_incoming_ts": first_in, "first_reply_ts": first_reply, "latest_ts": latest,
                "anchor_local_id": anchor
            }));
        }
        sessions.sort_by(|a, b| {
            int(b, "latest_ts")
                .cmp(&int(a, "latest_ts"))
                .then(text(a, "session_id").cmp(&text(b, "session_id")))
        });
        segments.sort_by(|a, b| {
            int(a, "start_ts")
                .cmp(&int(b, "start_ts"))
                .then(text(a, "session_id").cmp(&text(b, "session_id")))
                .then(int(a, "segment_index").cmp(&int(b, "segment_index")))
        });

        // 群里的 @
        let range = range_sql(begin, end);
        let mut mentions: Vec<Value> = Vec::new();
        for (sid, tables) in group_ids.iter().zip(self.message_tables_of(&group_ids)?) {
            for t in tables {
                let sql = format!(
                    "select m.local_id as local_id, m.create_time as create_time, m.message_content as message_content, m.source as source, \
                     n.user_name as sender_username from \"{}\" m left join Name2Id n on n.rowid = m.real_sender_id \
                     where m.local_type = {TEXT}{range} and (typeof(m.source) = 'blob' or m.source like '%atuserlist%')",
                    t.table
                );
                // 边读边匹配：压缩的 source 只有解码后才能检查，这样的行占大多数
                let found = std::cell::RefCell::new(Vec::new());
                self.query_each(&t.db, &sql, &[], || found.borrow_mut().clear(), |r| {
                    let content = text(&r, "message_content");
                    if (content.contains('@') || content.contains('\u{ff20}')) && self.mentions_me(&text(&r, "source")) {
                        found.borrow_mut().push(json!({
                            "session_id": sid, "local_id": int(&r, "local_id"), "create_time": int(&r, "create_time"),
                            "sender_username": text(&r, "sender_username"), "message_content": content, "source": text(&r, "source")
                        }));
                    }
                })?;
                mentions.extend(found.into_inner());
            }
        }
        mentions.sort_by(|a, b| {
            int(b, "create_time")
                .cmp(&int(a, "create_time"))
                .then(int(b, "local_id").cmp(&int(a, "local_id")))
        });
        let mut groups: HashMap<String, (i64, i64)> = HashMap::new();
        for m in &mentions {
            let g = groups.entry(text(m, "session_id")).or_default();
            g.0 += 1;
            g.1 = g.1.max(int(m, "create_time"));
        }
        let mut mention_groups: Vec<(String, i64, i64)> =
            groups.into_iter().map(|(s, (c, l))| (s, c, l)).collect();
        mention_groups.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));

        let inbound = sessions
            .iter()
            .filter(|s| int(s, "incoming_count") > 0)
            .count();
        let replied = sessions.iter().filter(|s| s["replied"] == true).count();
        let outbound = sessions
            .iter()
            .filter(|s| int(s, "outgoing_count") > 0)
            .count();
        #[expect(clippy::cast_precision_loss, reason = "会话的个数，远小于 2^53")]
        let reply_rate = if inbound > 0 {
            replied as f64 / inbound as f64
        } else {
            0.0
        };
        Ok(json!({
            "summary": {
                "private_inbound_people": inbound, "private_replied_people": replied, "private_outbound_people": outbound,
                "private_reply_rate": reply_rate,
                "mention_count": mentions.len(), "mention_group_count": mention_groups.len()
            },
            "private_sessions": sessions, "private_segments": segments, "mentions": mentions,
            "mention_groups": mention_groups.into_iter().map(|(s, c, l)| json!({ "session_id": s, "count": c, "latest_ts": l })).collect::<Vec<_>>(),
            "diagnostics": {
                "scanned_dbs": self.message_dbs()?.len(), "elapsed_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "private_session_count": private_ids.len(), "group_session_count": group_ids.len()
            }
        }))
    }
}

/// 正在构造的私聊的一段。
struct Segment {
    index: i64,
    start: i64,
    end: i64,
    inc: i64,
    out: i64,
    first_in: i64,
    first_reply: i64,
    anchor_local_id: i64,
}

impl Segment {
    fn new(index: i64, start: i64, anchor_local_id: i64) -> Self {
        Self {
            index,
            start,
            end: start,
            inc: 0,
            out: 0,
            first_in: 0,
            first_reply: 0,
            anchor_local_id,
        }
    }

    fn finish(self, session_id: &str) -> Value {
        let mut o = Map::new();
        o.insert("session_id".into(), json!(session_id));
        o.insert("segment_index".into(), json!(self.index));
        o.insert("start_ts".into(), json!(self.start));
        o.insert("end_ts".into(), json!(self.end));
        o.insert("duration_sec".into(), json!((self.end - self.start).max(0)));
        o.insert("incoming_count".into(), json!(self.inc));
        o.insert("outgoing_count".into(), json!(self.out));
        o.insert("message_count".into(), json!(self.inc + self.out));
        o.insert("replied".into(), json!(self.inc > 0 && self.out > 0));
        o.insert("first_incoming_ts".into(), json!(self.first_in));
        o.insert("first_reply_ts".into(), json!(self.first_reply));
        o.insert("anchor_local_id".into(), json!(self.anchor_local_id));
        Value::Object(o)
    }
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

    #[test]
    fn footprint_private_sessions_summary_and_segments() {
        let v = footprint().1.footprint_stats(&json!({})).unwrap();
        let ids: Vec<&str> = v["private_sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["session_id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["wxid_pal", "wxid_quiet", "wxid_lone"],
            "people only, newest activity first; gh_/medianote are not people"
        );
        let pal = &v["private_sessions"][0];
        assert_eq!(
            (
                pal["incoming_count"].as_i64(),
                pal["outgoing_count"].as_i64(),
                pal["replied"].as_bool()
            ),
            (Some(3), Some(2), Some(true))
        );
        assert_eq!(
            (
                pal["first_incoming_ts"].as_i64(),
                pal["first_reply_ts"].as_i64(),
                pal["latest_ts"].as_i64()
            ),
            (Some(T0), Some(T0 + 60), Some(T0 + 3 * DAY))
        );
        assert_eq!(pal["anchor_local_id"], 5);
        assert_eq!(v["private_sessions"][2]["replied"], false);
        assert_eq!(v["summary"]["private_inbound_people"], 2);
        assert_eq!(v["summary"]["private_replied_people"], 1);
        assert_eq!(v["summary"]["private_outbound_people"], 2);
        assert_eq!(v["summary"]["private_reply_rate"], 0.5);

        let segs: Vec<&Value> = v["private_segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["session_id"] == "wxid_pal")
            .collect();
        assert_eq!(segs.len(), 3, "gaps of more than an hour split the chat");
        assert_eq!(
            (
                segs[0]["message_count"].as_i64(),
                segs[0]["duration_sec"].as_i64(),
                segs[0]["replied"].as_bool()
            ),
            (Some(2), Some(60), Some(true))
        );
        assert_eq!(
            (
                segs[2]["message_count"].as_i64(),
                segs[2]["replied"].as_bool(),
                segs[2]["segment_index"].as_i64()
            ),
            (Some(1), Some(false), Some(3))
        );
        assert_eq!(segs[1]["anchor_local_id"], 3);
    }

    #[test]
    fn footprint_mentions_use_the_atuserlist_and_count_at_all() {
        let v = footprint().1.footprint_stats(&json!({})).unwrap();
        let got: Vec<(String, i64)> = v["mentions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["session_id"].as_str().unwrap().to_string(),
                    m["local_id"].as_i64().unwrap(),
                )
            })
            .collect();
        // 最新的在前；@Carol 不是我；`no at sign here` 的文字里没有 @
        assert_eq!(
            got,
            [
                ("g1@chatroom".into(), 5),
                ("g1@chatroom".into(), 3),
                ("g2@chatroom".into(), 1),
                ("g1@chatroom".into(), 1)
            ]
        );
        assert_eq!(v["mentions"][0]["sender_username"], "wxid_bob");
        assert_eq!(
            (
                v["summary"]["mention_count"].as_i64(),
                v["summary"]["mention_group_count"].as_i64()
            ),
            (Some(4), Some(2))
        );
        assert_eq!(
            v["mention_groups"],
            json!([{"session_id": "g1@chatroom", "count": 3, "latest_ts": T0 + 200}, {"session_id": "g2@chatroom", "count": 1, "latest_ts": T0 + 50}])
        );
    }

    #[test]
    fn footprint_counts_only_the_range() {
        let (_dir, a) = footprint();
        let v = a
            .footprint_stats(&json!({"beginTimestamp": T0 + 60, "endTimestamp": T0 + 150}))
            .unwrap();
        // 在 [T0+60, T0+150] 之内只有 g1#3（T0+100 的 @all）是 @；g2#1（T0+50）在范围之前
        assert_eq!(v["mentions"].as_array().unwrap().len(), 1);
        // pal（我在 T0+60 的回复）和 quiet（T0+70）在范围内有消息，lone 的消息都在范围之前
        let ids: Vec<&str> = v["private_sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["session_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["wxid_quiet", "wxid_pal"]);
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

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意 @ 列表里有账号自己（写成裸 wxid 或账号目录名，大小写、空白和 `@` 不影响）或所有人时才算提到了自己，
        /// 与列表的先后、放不放在 CDATA 里无关。
        #[test]
        fn any_mention_list_names_the_owner_or_does_not(
            others in proptest::collection::vec("wxid_(x|me2|m)", 0..4),
            me in proptest::option::of(proptest::sample::select(&["wxid_me", "WXID_ME", " @wxid_me", "notify@all", "wxid_me_ab12"][..])),
            at in proptest::num::usize::ANY,
            cdata in proptest::bool::ANY,
        ) {
            use std::sync::{LazyLock, Mutex};
            // 只用账号的 wxid，所有用例共用一个账号
            static ACCOUNT: LazyLock<Mutex<(TestDir, Account)>> = LazyLock::new(|| Mutex::new(account_for_mentions()));
            let mut list = others;
            if let Some(me) = me {
                list.insert(at % (list.len() + 1), me.to_string());
            }
            let list = list.join(", ");
            let list = if cdata { format!("<![CDATA[{list}]]>") } else { list };
            let source = format!("<msgsource><atuserlist>{list}</atuserlist><silence>0</silence></msgsource>");
            let account = ACCOUNT.lock().unwrap();
            proptest::prop_assert_eq!(account.1.mentions_me(&source), me.is_some(), "{}", source);
        }
    }

    fn account_for_mentions() -> (TestDir, Account) {
        let (dir, acct) = world("mentions", &[], &[]);
        (dir, acct.with_my_wxid(Some("wxid_me".into())))
    }
}
