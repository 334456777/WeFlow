//! 推送的模型：任意的消息、撤回、轮次间隔和读取失败之下，每一轮推送的正好是这一轮第一次读到的消息和撤回（#1616）。
//!
//! 引擎查看过每个会话之后，模型里的消息和撤回才发生，而且都看得到：单独的一行不早于读新消息的起点；
//! 写在更早的消息上的撤回提示在那条消息发出两分钟内，未读数随之减少，从上一轮到这一轮没有别的变化。
//! 读不出联系人时列表里没有企业微信的会话和公众号，读不出公众号的消息库时列表里没有公众号的时间和未读数（#1615）。
//! 公众号的未读数由消息得出，模型不管它，它的消息只在读得到的地方被撤回。
//! 消息的服务器 ID 与会话中别的消息的本地 ID 相同，有的消息是引用别的消息的回复（#1622）。
//! 没有基线的会话、被撤回的消息读不出来、一次读满、没有列出期间更早的消息被撤回的情形在单元测试里。

use std::collections::{BTreeSet, HashSet};
use std::time::{Duration, SystemTime};

use proptest::prelude::*;
use weflow_native::fixture::MsgSpec;

use super::world::{know, recall, text, World, BOB, CAROL, CORP, ME, NEWS};
use super::world::{list, write, CONTACTS, CORP_MESSAGES, MESSAGES, NEWS_MESSAGES, SESSIONS};
use super::*;

/// 各个会话。
const CHATS: [&str; 4] = [BOB, CAROL, CORP, NEWS];
/// 各个数据库。
const DATABASES: [&str; 5] = [MESSAGES, CORP_MESSAGES, NEWS_MESSAGES, SESSIONS, CONTACTS];
/// 每个会话最多用的本地 ID 数。
const IDS: i64 = 400;

/// 本地 ID 为 `local_id` 的消息的服务器 ID：同一个会话中另一条消息的本地 ID。
fn server_id(local_id: i64) -> i64 {
    local_id + 7
}

/// 两轮之间一个会话中发生的一件事。`ahead` 是新的一行比读新消息的起点晚多少秒（不晚于现在）。
#[derive(Clone, Copy, Debug)]
enum Event {
    /// 来了一条消息：`own` 为自己发的，`unread` 为未读数随之增加（否则会话正开着），
    /// `recalled` 为撤回提示先到的那条消息（有的话），`quotes` 为引用第几条消息的回复。
    Message {
        ahead: i64,
        own: bool,
        unread: bool,
        recalled: bool,
        quotes: Option<usize>,
    },
    /// 来了一条撤回提示，撤回的是第 `of` 条消息，`early` 时是还没到的消息。
    Recall { ahead: i64, of: usize, early: bool },
    /// 第 `of` 条消息被撤回，提示写在它的那一行上。
    RecallOver { of: usize },
    /// 在别处读过了：未读数清零。
    Read,
    /// 从会话列表中消失，或者回到列表中。
    Hide,
}

/// 隔 `gap` 秒后的一轮，之前发生了 `events`（会话和事件）。
#[derive(Clone, Debug)]
struct Step {
    gap: i64,
    events: Vec<(usize, Event)>,
    /// 这一轮读不出来的数据库。
    failing: Option<&'static str>,
}

fn event() -> impl Strategy<Value = Event> {
    let ahead = || prop_oneof![4 => 0..6_i64, 1 => 0..400_i64];
    let of = 0..64_usize;
    let quotes = proptest::option::weighted(0.3, of.clone());
    let message = (ahead(), 0..4, any::<bool>(), any::<bool>(), quotes);
    prop_oneof![
        6 => message.prop_map(|(ahead, sender, unread, recalled, quotes)| Event::Message {
            ahead,
            own: sender == 0,
            unread,
            recalled,
            quotes,
        }),
        3 => (ahead(), of.clone(), any::<bool>())
            .prop_map(|(ahead, of, early)| Event::Recall { ahead, of, early }),
        3 => of.prop_map(|of| Event::RecallOver { of }),
        1 => Just(Event::Read),
        1 => Just(Event::Hide),
    ]
}

fn step() -> impl Strategy<Value = Step> {
    let gap = prop_oneof![3 => 1..40_i64, 1 => 100..200_i64, 2 => 600..4_000_i64];
    let failing = prop_oneof![
        4 => Just(None),
        5 => proptest::sample::select(&DATABASES[..]).prop_map(Some),
    ];
    let events = proptest::collection::vec((0..CHATS.len(), event()), 0..6);
    (gap, events, failing).prop_map(|(gap, events, failing)| Step {
        gap,
        events,
        failing,
    })
}

/// 读不出 `failing` 的一轮里，会话 `id` 在不在会话列表里。
fn lists(failing: Option<&'static str>, id: &str) -> bool {
    match failing {
        Some(SESSIONS) => false,
        Some(CONTACTS) => ![CORP, NEWS].contains(&id),
        _ => true,
    }
}

/// 读不出 `failing` 的一轮里，会话 `id` 的消息读不读得到。
fn reads(failing: Option<&'static str>, id: &str) -> bool {
    let messages = match id {
        CORP => CORP_MESSAGES,
        NEWS => NEWS_MESSAGES,
        _ => MESSAGES,
    };
    lists(failing, id) && failing != Some(messages)
}

/// 一次推送：会话、事件名、消息的服务器 ID（撤回提示里没有写的为空）和时间。
type Pushed = (&'static str, &'static str, String, i64);

/// 一个会话。
#[derive(Default)]
struct Chat {
    rows: Vec<MsgSpec>,
    unread: i64,
    hidden: bool,
    last_id: i64,
    /// 撤回提示先到、自己还没到的消息：本地 ID 和提示的时间。
    expected: Vec<(i64, i64)>,
    /// 引擎读到的撤回提示写明的服务器 ID。
    recalled: HashSet<i64>,
    /// 引擎读过的：本地 ID，以及读的时候是不是撤回提示。
    read: HashSet<(i64, bool)>,
}

fn is_notice(m: &MsgSpec) -> bool {
    m.local_type >= 10_000
}

/// 一条消息，`quoted` 有值时为引用服务器 ID 为它的消息的回复。
fn said(id: i64, sender: &'static str, at: i64, quoted: Option<i64>) -> MsgSpec {
    let mut m = match quoted {
        None => text(id, sender, at, "text"),
        Some(of) => {
            let refer = format!("<refermsg><svrid>{of}</svrid></refermsg>");
            let xml =
                format!("<msg><appmsg><title>text</title><type>57</type>{refer}</appmsg></msg>");
            text(id, sender, at, &xml).of_type(49)
        }
    };
    m.server_id = server_id(id);
    m
}

/// 撤回提示 `m` 写明的被撤回消息的服务器 ID。
fn named(m: &MsgSpec) -> Option<i64> {
    let rest = m.content.split_once("<newmsgid>")?.1;
    rest.split_once('<')?.0.parse().ok()
}

impl Chat {
    fn next_id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    /// 对方发的、没有被撤回提示盖掉的消息中的第 `of` 条。
    fn incoming(&mut self, of: usize) -> Option<&mut MsgSpec> {
        let rows = self.rows.iter_mut();
        let mut rows: Vec<_> = rows.filter(|m| !is_notice(m) && m.sender != ME).collect();
        (!rows.is_empty()).then(|| rows.swap_remove(of % rows.len()))
    }

    /// 读会话 `id` 的一轮应当推送的：第一次读到的对方消息和撤回提示，被撤回的消息除外。
    fn read(&mut self, id: &'static str) -> Vec<Pushed> {
        let Self {
            rows,
            recalled,
            read,
            ..
        } = self;
        let first = rows
            .iter()
            .filter(|m| read.insert((m.local_id, is_notice(m))));
        let first: Vec<&MsgSpec> = first.collect();
        recalled.extend(first.iter().filter_map(|m| named(m)));
        let pushed = first.iter().filter_map(|m| {
            if is_notice(m) {
                let of = named(m).map_or(String::new(), |id| id.to_string());
                Some((id, "message.revoke", of, m.create_time))
            } else {
                let pushes = m.sender != ME && !recalled.contains(&m.server_id);
                pushes.then(|| (id, "message.new", m.server_id.to_string(), m.create_time))
            }
        });
        pushed.collect()
    }
}

/// 账号、引擎和会话的模型。
struct Model {
    world: World,
    chats: [Chat; CHATS.len()],
    /// 上一次读到会话列表的时间。
    listed: i64,
    /// 写数据库的次数。
    writes: u64,
}

impl Model {
    fn new(tag: &str) -> Self {
        let start = chrono::Utc::now().timestamp();
        let mut chats: [Chat; CHATS.len()] = Default::default();
        for (i, chat) in chats.iter_mut().enumerate() {
            chat.last_id = i64::try_from(i).unwrap() * IDS;
            let id = chat.next_id();
            chat.rows.push(said(id, CHATS[i], start - 60, None));
            chat.read(CHATS[i]);
        }
        let listed = chats.iter().zip(CHATS);
        let listed: Vec<_> = listed.map(|(c, id)| (id, 0, c.rows.clone())).collect();
        let mut world = World::new(tag, &listed, |_| {});
        assert!(world.round().is_empty());
        Self {
            listed: world.now,
            world,
            chats,
            writes: 0,
        }
    }

    /// 引擎中会话 `i` 的基线。
    fn baseline(&self, i: usize) -> Baseline {
        self.world.engine.baseline[CHATS[i]]
    }

    /// 引擎看过会话 `i` 的上一次变化，没有留下什么：之后的未读数与上一轮的比较。
    fn is_settled(&self, i: usize) -> bool {
        !self.world.engine.pending.contains_key(CHATS[i])
            && self.baseline(i).unread_count == Some(self.chats[i].unread)
    }

    /// 会话 `i` 中发生 `event`。`alone` 时这一轮只发生这一件事，未读数与上一轮的比较；
    /// 返回引擎是否要从未读数的减少看出它。
    fn happen(&mut self, i: usize, event: Event, alone: bool) -> bool {
        let start = read_since(self.baseline(i).last_timestamp);
        let now = self.world.now;
        let at = |ahead: i64| (start + ahead).min(now);
        let listed = self.listed;
        let chat = &mut self.chats[i];
        match event {
            Event::Message {
                ahead,
                own,
                unread,
                recalled,
                quotes,
            } => {
                let mut late = chat.expected.iter();
                let late = late.position(|(_, notice)| recalled && !own && *notice >= start);
                let (id, at) = match late {
                    Some(n) => {
                        let (id, notice) = chat.expected.remove(n);
                        (id, at(ahead).min(notice))
                    }
                    None => (chat.next_id(), at(ahead)),
                };
                let sender = if own { ME } else { CHATS[i] };
                let quoted = quotes.map(|of| chat.rows[of % chat.rows.len()].server_id);
                chat.rows.push(said(id, sender, at, quoted));
                chat.unread += i64::from(unread && !own);
            }
            Event::Recall { ahead, of, early } => {
                let id = chat.next_id();
                let of = match chat.incoming(of) {
                    Some(m) if !early => m.server_id,
                    _ => {
                        let later = chat.next_id();
                        chat.expected.push((later, at(ahead)));
                        server_id(later)
                    }
                };
                chat.rows.push(recall(id, at(ahead), of));
            }
            Event::RecallOver { of } => {
                let drops = alone && chat.unread > 0 && !chat.hidden;
                let Some(m) = chat.incoming(of) else {
                    return false;
                };
                let found = m.create_time >= start;
                if found || (drops && m.create_time >= listed - 120) {
                    m.content = "\"Bob\" 撤回了一条消息".into();
                    m.local_type = 10_000;
                    chat.unread -= i64::from(!found);
                    return !found;
                }
            }
            Event::Read => chat.unread = 0,
            Event::Hide => chat.hidden = !chat.hidden,
        }
        false
    }

    /// 写入联系人、会话列表和消息，每次的修改时间都不同。
    fn write(&mut self) {
        let chats = self.chats.iter().zip(CHATS);
        let chats: Vec<_> = chats
            .map(|(chat, id)| (chat.hidden, (id, chat.unread, chat.rows.clone())))
            .collect();
        let fixture = &self.world.fixture;
        let all: Vec<_> = chats.iter().map(|(_, chat)| chat.clone()).collect();
        write(fixture, &all);
        let listed = chats.into_iter().filter(|(hidden, _)| !hidden);
        let listed: Vec<_> = listed.map(|(_, chat)| chat).collect();
        list(fixture, &listed);
        // 企业微信联系人和公众号在联系人里时就列出
        let ids: Vec<&str> = listed.iter().map(|chat| chat.0).collect();
        know(fixture, &ids);
        self.writes += 1;
        let modified = SystemTime::now() + Duration::from_secs(10 * self.writes);
        for rel in DATABASES {
            let path = fixture.db_storage().join(rel);
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(modified).unwrap();
        }
    }

    /// 一轮推送的，以及应当推送的。
    fn round(&mut self, failing: Option<&'static str>) -> (Vec<Pushed>, Vec<Pushed>) {
        self.write();
        if let Some(rel) = failing {
            self.world.damage(rel);
        }
        let now = self.world.now;
        let pushed = self.world.engine.flush_at(true, now);
        let find = |known: &[&'static str], value: &Value| {
            let found = known.iter().find(|k| value == **k);
            *found.unwrap_or_else(|| panic!("{value} is none of {known:?}"))
        };
        let mut pushed: Vec<Pushed> = pushed
            .iter()
            .map(|p| {
                let event = find(&["message.new", "message.revoke"], &p["event"]);
                let of = p["rawid"].as_str().unwrap_or("").to_string();
                let at = p["timestamp"].as_i64().unwrap();
                (find(&CHATS, &p["sessionId"]), event, of, at)
            })
            .collect();
        if failing != Some(SESSIONS) {
            self.listed = now;
        }
        let mut want = Vec::new();
        for (chat, id) in self.chats.iter_mut().zip(CHATS) {
            if reads(failing, id) && !chat.hidden {
                want.extend(chat.read(id));
            }
        }
        pushed.sort();
        want.sort();
        (pushed, want)
    }

    /// 发生 `step` 的事，再查一轮。
    fn step(&mut self, step: &Step) -> (Vec<Pushed>, Vec<Pushed>) {
        self.world.now += step.gap;
        let (mut touched, mut done) = (BTreeSet::new(), BTreeSet::new());
        for &(i, event) in &step.events {
            let seen = CHATS[i] != NEWS && lists(step.failing, CHATS[i]);
            let alone = touched.insert(i) && seen && self.is_settled(i);
            // 会话从列表中消失时，引擎不再补上它没读出来的撤回
            let keeps = matches!(event, Event::Hide) && !self.chats[i].hidden && !alone;
            if !keeps && !done.contains(&i) && self.happen(i, event, alone) {
                done.insert(i);
            }
        }
        self.round(step.failing)
    }
}

proptest! {
    #![proptest_config(crate::property_cases(24))]

    /// 任意的消息、撤回（提示单独一行、先于原消息到达、写在被撤回的那一行上）、已读和会话列表的变化，任意的轮次间隔
    /// （可以超过 10 分钟）和读取失败之下，每一轮推送的正好是这一轮第一次读到的：每条消息和每次撤回一次，不重复也不漏。
    /// 之后只留着各会话最后一小段时间的记录。
    #[test]
    fn any_message_or_recall_is_pushed_exactly_once(
        steps in proptest::collection::vec(step(), 1..10),
    ) {
        let mut model = Model::new("model");
        for (n, step) in steps.iter().enumerate() {
            let (pushed, want) = model.step(step);
            prop_assert_eq!(pushed, want, "step {}: {:?}", n, step);
        }
        for chat in &mut model.chats {
            chat.hidden = false;
        }
        for gap in [1, 4_000, 4_000] {
            model.world.now += gap;
            let (pushed, want) = model.round(None);
            prop_assert_eq!(pushed, want, "{} seconds later", gap);
        }
        for (i, chat) in model.chats.iter().enumerate() {
            let last = model.baseline(i).last_timestamp;
            let within = |seconds: i64| {
                let rows = chat.rows.iter();
                rows.filter(|m| m.create_time >= last - seconds).count()
            };
            let kept = |recent: &Recent| recent.keys().iter().filter(|k| k.0 == CHATS[i]).count();
            let engine = &model.world.engine;
            prop_assert!(kept(&engine.seen) <= within(2));
            prop_assert!(kept(&engine.pushed_revokes) <= within(RECENT_REVOKE_SCAN_SECONDS));
        }
    }
}
