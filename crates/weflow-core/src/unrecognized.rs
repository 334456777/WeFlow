//! 未识别项的登记处（#1532）：读取和导出遇到不认识的消息类型、读不出的内容，或者缺少的表和列时，按形状登记并计数，
//! 每种形状第一次出现时在 stderr 打一行（[`Announce`]）。`weflow db check` 扫描整个账号，用同样的形状列出结果。
//! 认不出、但不列为未识别项的消息（#1712：内容为空的不认识的类型、`<type>` 不在表中的 app 消息）另外登记，
//! 不打这一行，不进报告，只在 `db check --all` 中列出。
//!
//! 只登记形状：`local_type` 和 `<type>` 的值、XML 中出现的标签名和根元素的属性名、内容的形态和文字的字符类别
//! （见 `message::shape`）、缺少的表名和列名（取自 [`weflow_native::schema`] 的清单）、种类和次数。不登记 wxid、
//! 会话名、真实的表名、消息的文字和时间，所以 [`Unrecognized::snapshot`] 的内容可以直接贴到公开的 issue 里；
//! [`report`](mod@report) 由它生成报告。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde_json::json;
use weflow_native::anomaly::{Anomaly, AnomalyObserver};
use weflow_native::schema::{SchemaGap, KNOWN_TABLES};

pub mod report;

use crate::contract::{
    ContentForm, UnrecognizedItem, UnrecognizedKind, UnreportedItem, UnreportedKind,
};
use crate::message::kind::{finding_in, Finding, Unlisted, Unreported};
use crate::message::shape::{content_form, is_shape_tag, is_text_pattern, text_pattern, xml_shape};
use crate::message::xml::MsgXml;
use crate::sync::MutexExt;

/// 每种形状最多记下的标签名数，属性名也是这么多。
const MAX_TAGS: usize = 64;

/// 每种形状最多记下几种文字的样子。
const MAX_PATTERNS: usize = 8;

/// 一种未识别项的形状，即登记时去重的键；顺序就是 [`Unrecognized::snapshot`] 列出的顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    LocalType(i64),
    /// 消息的基本类型（`local_type` 的低 32 位）。
    MessageXml(i64),
    /// 表名。
    MissingTable(&'static str),
    /// 表名和列名。
    MissingColumn(&'static str, &'static str),
    CompressedContent,
    OddCell,
}

impl Shape {
    /// `item` 的形状；缺了这个种类该有的值，或者表名、列名不在 [`KNOWN_TABLES`] 里时为 `None`。
    fn of(item: &UnrecognizedItem) -> Option<Self> {
        let table = || {
            let name = item.table.as_deref()?;
            KNOWN_TABLES.iter().find(|known| known.name == name)
        };
        Some(match item.kind {
            UnrecognizedKind::LocalType => Self::LocalType(item.local_type?),
            UnrecognizedKind::MessageXml => Self::MessageXml(item.local_type?),
            UnrecognizedKind::MissingTable => Self::MissingTable(table()?.name),
            UnrecognizedKind::MissingColumn => {
                let (table, name) = (table()?, item.column.as_deref()?);
                Self::MissingColumn(table.name, table.columns.iter().find(|c| **c == name)?)
            }
            UnrecognizedKind::CompressedContent => Self::CompressedContent,
            UnrecognizedKind::OddCell => Self::OddCell,
        })
    }

    fn item(self, seen: &Seen) -> UnrecognizedItem {
        let (kind, local_type, table, column) = match self {
            Self::LocalType(t) => (UnrecognizedKind::LocalType, Some(t), None, None),
            Self::MessageXml(t) => (UnrecognizedKind::MessageXml, Some(t), None, None),
            Self::MissingTable(table) => (UnrecognizedKind::MissingTable, None, Some(table), None),
            Self::MissingColumn(table, column) => (
                UnrecognizedKind::MissingColumn,
                None,
                Some(table),
                Some(column),
            ),
            Self::CompressedContent => (UnrecognizedKind::CompressedContent, None, None, None),
            Self::OddCell => (UnrecognizedKind::OddCell, None, None, None),
        };
        UnrecognizedItem {
            kind,
            local_type,
            table: table.map(str::to_string),
            column: column.map(str::to_string),
            tags: seen.tags.iter().cloned().collect(),
            attributes: seen.attributes.iter().cloned().collect(),
            forms: seen.forms.iter().copied().collect(),
            text_patterns: seen.patterns.iter().cloned().collect(),
            count: seen.count,
        }
    }
}

/// 认不出、但不列为未识别项的一种消息的形状（#1712），见 [`Unreported`]；顺序就是
/// [`Unrecognized::unreported`] 列出的顺序。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Quiet {
    /// 消息的 `local_type`。
    EmptyContent(i64),
    /// app 消息的 `<type>`。
    AppType(i64),
}

impl Quiet {
    fn item(self, seen: &Seen) -> UnreportedItem {
        let (kind, local_type, app_type) = match self {
            Self::EmptyContent(t) => (UnreportedKind::EmptyContent, Some(t), None),
            Self::AppType(t) => (UnreportedKind::AppType, None, Some(t)),
        };
        UnreportedItem {
            kind,
            local_type,
            app_type,
            tags: seen.tags.iter().cloned().collect(),
            count: seen.count,
        }
    }
}

/// 一种形状遇到的次数，以及见过的标签名、根元素的属性名、内容的形态和文字的样子。
#[derive(Debug, Default)]
struct Seen {
    count: u64,
    tags: BTreeSet<String>,
    attributes: BTreeSet<String>,
    forms: BTreeSet<ContentForm>,
    patterns: BTreeSet<String>,
}

impl Seen {
    /// 遇到 `count` 次，没有标签名和内容的样子。
    fn times(count: u64) -> Self {
        Self {
            count,
            ..Self::default()
        }
    }

    /// 把 `other` 并进来：次数相加，标签名和属性名各最多留 [`MAX_TAGS`] 个，文字的样子最多留 [`MAX_PATTERNS`] 种。
    fn add(&mut self, other: Self) {
        self.count = self.count.saturating_add(other.count);
        add_capped(&mut self.tags, other.tags, MAX_TAGS);
        add_capped(&mut self.attributes, other.attributes, MAX_TAGS);
        add_capped(&mut self.patterns, other.patterns, MAX_PATTERNS);
        self.forms.extend(other.forms);
    }
}

/// 把 `new` 中 `set` 没有的加进去，加到 `set` 有 `cap` 项为止。
fn add_capped(set: &mut BTreeSet<String>, new: BTreeSet<String>, cap: usize) {
    let room = cap.saturating_sub(set.len());
    let new: Vec<String> = new
        .into_iter()
        .filter(|name| !set.contains(name))
        .take(room)
        .collect();
    set.extend(new);
}

/// 第一次遇到某种形状时是否在 stderr 打一行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Announce {
    /// 打一行：带 `--json` 时是 `unrecognized` 事件，否则是给人看的一行。
    Stderr,
    /// 不打，结果另外列出（如 `db check`）。
    Quiet,
}

/// 未识别项的登记处，可以在线程之间共用。认不出、但不列为未识别项的消息另外登记，不打 stderr 的那一行。
#[derive(Debug)]
pub struct Unrecognized {
    seen: Mutex<BTreeMap<Shape, Seen>>,
    quiet: Mutex<BTreeMap<Quiet, Seen>>,
    announce: Announce,
}

impl Default for Unrecognized {
    /// 第一次遇到某种形状时在 stderr 打一行的空登记处。
    fn default() -> Self {
        Self::new(Announce::Stderr)
    }
}

impl Unrecognized {
    /// 空的登记处。
    pub fn new(announce: Announce) -> Self {
        Self {
            seen: Mutex::default(),
            quiet: Mutex::default(),
            announce,
        }
    }

    /// 当前登记的全部未识别项，按种类和值排列。
    pub fn snapshot(&self) -> Vec<UnrecognizedItem> {
        self.seen
            .lock_or_panic()
            .iter()
            .map(|(shape, seen)| shape.item(seen))
            .collect()
    }

    /// 当前登记的认不出、但不列为未识别项的消息，按种类和值排列。
    pub fn unreported(&self) -> Vec<UnreportedItem> {
        self.quiet
            .lock_or_panic()
            .iter()
            .map(|(shape, seen)| shape.item(seen))
            .collect()
    }

    /// 是否还没有登记任何未识别项；不列为未识别项的消息不算。
    pub fn is_empty(&self) -> bool {
        self.seen.lock_or_panic().is_empty()
    }

    /// 把数据库层遇到的 [`Anomaly`] 登记到 `registry` 的观察者，见
    /// [`Wcdb::set_anomaly_observer`](weflow_native::wcdb::Wcdb::set_anomaly_observer)。
    pub(crate) fn observer(registry: &Arc<Self>) -> AnomalyObserver {
        let registry = Arc::clone(registry);
        Arc::new(move |anomaly| {
            let shape = match anomaly {
                Anomaly::MissingTable(table) => Shape::MissingTable(table),
                Anomaly::MissingColumn(table, column) => Shape::MissingColumn(table, column),
                Anomaly::CompressedContent => Shape::CompressedContent,
                Anomaly::OddCell => Shape::OddCell,
            };
            registry.note(shape, Seen::times(1));
        })
    }

    /// 一条消息有没有认出来的（见 [`finding_in`]）时登记它，返回列为未识别项的是什么。
    pub(crate) fn note_message(&self, local_type: i64, x: &MsgXml<'_>) -> Option<Unlisted> {
        let unlisted = match finding_in(local_type, x)? {
            Finding::Unlisted(unlisted) => unlisted,
            Finding::Unreported(unreported) => {
                self.note_quiet(local_type, unreported, x);
                return None;
            }
        };
        let shape = match unlisted {
            Unlisted::LocalType => Shape::LocalType(local_type),
            Unlisted::Xml => Shape::MessageXml(local_type & 0xFFFF_FFFF),
        };
        let (tags, attributes) = xml_shape(x.content())
            .map(|shape| (shape.tags, shape.attributes))
            .unwrap_or_default();
        self.note(
            shape,
            Seen {
                count: 1,
                tags,
                attributes,
                forms: BTreeSet::from([content_form(x.content())]),
                patterns: text_pattern(x.content()).into_iter().collect(),
            },
        );
        Some(unlisted)
    }

    /// 登记一条认不出、但不列为未识别项的消息，记下次数和 app 消息的标签名。
    fn note_quiet(&self, local_type: i64, unreported: Unreported, x: &MsgXml<'_>) {
        let (shape, tags) = match unreported {
            Unreported::Empty => (Quiet::EmptyContent(local_type), BTreeSet::new()),
            Unreported::AppType(t) => (
                Quiet::AppType(t),
                xml_shape(x.content())
                    .map(|shape| shape.tags)
                    .unwrap_or_default(),
            ),
        };
        let found = Seen {
            count: 1,
            tags,
            ..Seen::default()
        };
        self.quiet
            .lock_or_panic()
            .entry(shape)
            .or_default()
            .add(found);
    }

    /// 登记账号的数据库缺少的一张表或一列，次数为缺它的表数。
    pub(crate) fn note_gap(&self, gap: &SchemaGap) {
        let shape = match gap.column {
            Some(column) => Shape::MissingColumn(gap.table, column),
            None => Shape::MissingTable(gap.table),
        };
        self.note(shape, Seen::times(gap.tables));
    }

    /// 把 `other` 登记的全部项移到这里，不打 stderr 的那一行。
    pub(crate) fn absorb(&self, other: &Self) {
        let theirs = std::mem::take(&mut *other.seen.lock_or_panic());
        let mut seen = self.seen.lock_or_panic();
        for (shape, their) in theirs {
            seen.entry(shape).or_default().add(their);
        }
        drop(seen);
        let theirs = std::mem::take(&mut *other.quiet.lock_or_panic());
        let mut quiet = self.quiet.lock_or_panic();
        for (shape, their) in theirs {
            quiet.entry(shape).or_default().add(their);
        }
    }

    /// 把别的进程登记的 `items`（它的 [`snapshot`](Self::snapshot)）并入这里，不打 stderr 的那一行。
    /// 与自己登记的一样只留下形状：不认识的表名、列名，不像标签名的标签和属性名，以及不像文字的样子的样子不要。
    pub fn take_in(&self, items: &[UnrecognizedItem]) {
        let mut seen = self.seen.lock_or_panic();
        for item in items {
            let Some(shape) = Shape::of(item) else {
                continue;
            };
            let names = |names: &[String]| -> BTreeSet<String> {
                names
                    .iter()
                    .filter(|name| is_shape_tag(name))
                    .cloned()
                    .collect()
            };
            let patterns = item.text_patterns.iter().filter(|p| is_text_pattern(p));
            seen.entry(shape).or_default().add(Seen {
                count: item.count,
                tags: names(&item.tags),
                attributes: names(&item.attributes),
                forms: item.forms.iter().copied().collect(),
                patterns: patterns.cloned().collect(),
            });
        }
    }

    /// 登记 `shape`：遇到的次数、见到的标签名和内容的形态在 `found` 里。
    fn note(&self, shape: Shape, found: Seen) {
        let count = found.count;
        let first = {
            let mut seen = self.seen.lock_or_panic();
            let first = !seen.contains_key(&shape);
            seen.entry(shape).or_default().add(found);
            first
        };
        if first && self.announce == Announce::Stderr {
            let item = shape.item(&Seen::times(count));
            crate::output::event(json!({
                "type": "unrecognized",
                "message": describe(&item),
                "item": {
                    "kind": item.kind,
                    "localType": item.local_type,
                    "table": item.table,
                    "column": item.column,
                },
            }));
        }
    }
}

/// 一种未识别项给人看的说明（不含次数和标签名），按程序的语言。
pub fn describe(item: &UnrecognizedItem) -> String {
    use crate::locale::tr;
    let template = match item.kind {
        UnrecognizedKind::LocalType => tr(
            "message type {localType}, shown as \"other\"",
            "消息类型 {localType}，显示为「其他消息」",
        ),
        UnrecognizedKind::MessageXml => tr(
            "messages of type {localType} whose XML cannot be read, shown without their fields",
            "消息类型 {localType} 的 XML 读不出来，各字段显示为空",
        ),
        UnrecognizedKind::MissingTable => tr("table {table} is missing", "缺少表 {table}"),
        UnrecognizedKind::MissingColumn => tr(
            "table {table} has no column {column}",
            "表 {table} 缺少列 {column}",
        ),
        UnrecognizedKind::CompressedContent => tr(
            "compressed content that cannot be decompressed, read as it is stored",
            "压缩的内容解压失败，按原样读出",
        ),
        UnrecognizedKind::OddCell => tr(
            "a value of another type in an integer column, read as missing",
            "整数列中存了其他类型的值，读作缺失",
        ),
    };
    let number = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default();
    template
        .replace("{localType}", &number(item.local_type))
        .replace("{table}", item.table.as_deref().unwrap_or_default())
        .replace("{column}", item.column.as_deref().unwrap_or_default())
}

/// 一种认不出、但不列为未识别项的消息给人看的说明（不含次数和标签名），按程序的语言。
pub fn describe_unreported(item: &UnreportedItem) -> String {
    use crate::locale::tr;
    let template = match item.kind {
        UnreportedKind::EmptyContent => tr(
            "message type {localType} with empty content",
            "消息类型 {localType}，内容为空",
        ),
        UnreportedKind::AppType => tr(
            "app message type {appType}, shown as a link",
            "app 消息类型 {appType}，按链接显示",
        ),
    };
    let number = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default();
    template
        .replace("{localType}", &number(item.local_type))
        .replace("{appType}", &number(item.app_type))
}

/// 一项的内容形态给人看的一串，按程序的语言，如 `binary, text`；没有时为空。
pub fn form_names(item: &UnrecognizedItem) -> String {
    use crate::locale::tr;
    let name = |form| match form {
        ContentForm::Empty => tr("empty", "空"),
        ContentForm::SenderOnly => tr("sender only", "只有发送者"),
        ContentForm::Binary => tr("binary", "二进制"),
        ContentForm::Markup => tr("markup", "标记"),
        ContentForm::Text => tr("text", "文字"),
    };
    let names: Vec<&str> = item.forms.iter().copied().map(name).collect();
    names.join(tr(", ", "、"))
}

/// 一项的文字的样子（[`UnrecognizedItem::text_patterns`]）；不像样子的不写，写出的都不会打断 Markdown 的表格和代码。
pub fn text_patterns(item: &UnrecognizedItem) -> impl Iterator<Item = &str> {
    item.text_patterns
        .iter()
        .map(String::as_str)
        .filter(|p| is_text_pattern(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `u` 登记的（种类，类型的值，次数）。
    fn kinds(u: &Unrecognized) -> Vec<(UnrecognizedKind, Option<i64>, u64)> {
        u.snapshot()
            .into_iter()
            .map(|i| (i.kind, i.local_type, i.count))
            .collect()
    }

    /// 同一种形状只登记一项，次数累加，标签名合在一起；认识的消息不登记。内容为空的不认识的类型和 `<type>`
    /// 不在表中的 app 消息不列为未识别项，另外登记（#1712）。
    #[test]
    fn shapes_are_counted_once_each() {
        let u = Unrecognized::new(Announce::Quiet);
        assert!(u.is_empty());
        let app = |tag: &str| format!("<msg><appmsg><type>999</type><{tag}/></appmsg></msg>");
        for (local_type, content) in [
            (12345, String::new()),
            (12345, " \n".into()),
            ((17 << 32) | 11000, String::new()),
            (12345, "<msg><x/></msg>".into()),
            (12345, "<msg><y/></msg>".into()),
            (49, app("newone")),
            ((999 << 32) | 49, app("another")),
            ((999 << 32) | 49, String::new()),
            ((5 << 32) | 49, "words".into()),
            (3, "words".into()),
            (1, "hello".into()),
            (49, "<msg><appmsg><type>5</type></appmsg></msg>".into()),
        ] {
            u.note_message(local_type, &MsgXml::new(&content));
        }
        assert_eq!(
            kinds(&u),
            [
                (UnrecognizedKind::LocalType, Some(12345), 2),
                (UnrecognizedKind::MessageXml, Some(3), 1),
                (UnrecognizedKind::MessageXml, Some(49), 1),
            ]
        );
        let items = u.snapshot();
        assert_eq!(items[0].tags, ["msg", "x", "y"]);
        assert!(items[1].tags.is_empty());
        assert!(!u.is_empty());
        let forms: Vec<&[ContentForm]> = items.iter().map(|i| i.forms.as_slice()).collect();
        use ContentForm::{Markup, Text};
        assert_eq!(forms, [&[Markup][..], &[Text], &[Text]]);

        let quiet = u.unreported();
        let shapes: Vec<_> = quiet
            .iter()
            .map(|i| (i.kind, i.local_type, i.app_type, i.count))
            .collect();
        assert_eq!(
            shapes,
            [
                (UnreportedKind::EmptyContent, Some(12345), None, 2),
                (
                    UnreportedKind::EmptyContent,
                    Some((17 << 32) | 11000),
                    None,
                    1
                ),
                (UnreportedKind::AppType, None, Some(999), 3),
            ]
        );
        assert!(quiet[0].tags.is_empty());
        for tag in ["another", "newone"] {
            assert!(
                quiet[2].tags.iter().any(|t| t == tag),
                "{:?}",
                quiet[2].tags
            );
        }
    }

    /// 只登记了不列为未识别项的消息时，登记处仍算空，快照里也没有它们。
    #[test]
    fn unreported_messages_leave_the_registry_empty() {
        let u = Unrecognized::new(Announce::Stderr);
        assert_eq!(u.note_message(12345, &MsgXml::new("")), None);
        assert_eq!(
            u.note_message(
                49,
                &MsgXml::new("<msg><appmsg><type>999</type></appmsg></msg>")
            ),
            None
        );
        assert!(u.is_empty());
        assert!(u.snapshot().is_empty());
        assert_eq!(u.unreported().len(), 2);
    }

    /// 读不出的语音（#1712）记下内容是什么样子，不记下内容本身；缺表和读不出的单元格没有内容的形态。
    #[test]
    fn a_message_is_noted_with_the_form_of_its_content() {
        let u = Arc::new(Unrecognized::new(Announce::Quiet));
        for content in ["wxid_bob:\n", "\u{8}\u{2}\u{12}\u{3}abc", "secret words"] {
            assert_eq!(
                u.note_message(34, &MsgXml::new(content)),
                Some(Unlisted::Xml)
            );
        }
        u.note_gap(&SchemaGap {
            table: "Name2Id",
            column: None,
            tables: 1,
        });
        Unrecognized::observer(&u)(Anomaly::OddCell);
        let items = u.snapshot();
        use ContentForm::{Binary, SenderOnly, Text};
        assert_eq!(items[0].kind, UnrecognizedKind::MessageXml);
        assert_eq!(items[0].forms, [SenderOnly, Binary, Text]);
        assert!(items[1..].iter().all(|i| i.forms.is_empty()));
        let json = serde_json::to_string(&items).unwrap();
        assert!(
            !json.contains("wxid_bob") && !json.contains("secret"),
            "{json}"
        );
        assert!(
            json.contains(r#""forms":["senderOnly","binary","text"]"#),
            "{json}"
        );
    }

    /// 只有一个带属性的根元素的消息记下属性名，文字的消息记下文字的样子（#1712），都不记下值和内容；
    /// 样子最多记 [`MAX_PATTERNS`] 种。
    #[test]
    fn a_message_is_noted_with_its_attributes_and_the_look_of_its_text() {
        let u = Unrecognized::new(Announce::Quiet);
        for content in [
            "<msg username=\"wxid_secret\" nickname=\"秘密\" openimappid=\"3552365301\"/>",
            "wxid_bob:\n<msg username=\"wxid_other\" sex=\"1\"/>",
        ] {
            u.note_message(65, &MsgXml::new(content));
        }
        for content in ["bob_x;3240;0\n", "wxid_bob:\n1200;0\n", "5000;1"] {
            u.note_message(34, &MsgXml::new(content));
        }
        for n in 0..2 * MAX_PATTERNS {
            u.note_message(34, &MsgXml::new(&format!("{}x", "1-".repeat(n))));
        }
        let items = u.snapshot();
        assert_eq!(items[0].local_type, Some(65));
        assert_eq!(items[0].tags, ["msg"]);
        assert_eq!(
            items[0].attributes,
            ["nickname", "openimappid", "sex", "username"]
        );
        assert!(items[0].text_patterns.is_empty());
        assert_eq!(items[1].kind, UnrecognizedKind::MessageXml);
        // 先遇到的几种留下，之后的不再记
        assert_eq!(
            items[1].text_patterns,
            [
                "9-9-9-9-9-a",
                "9-9-9-9-a",
                "9-9-9-a",
                "9-9-a",
                "9-a",
                "9;9",
                "a",
                "a_a;9;9"
            ]
        );
        let json = serde_json::to_string(&items).unwrap();
        for secret in ["wxid_secret", "秘密", "3552365301", "3240", "wxid_bob"] {
            assert!(!json.contains(secret), "{secret} in {json}");
        }
    }

    #[test]
    fn gaps_and_rows_without_columns_are_counted_by_table() {
        let u = Arc::new(Unrecognized::new(Announce::Quiet));
        u.note_gap(&SchemaGap {
            table: "Msg_*",
            column: Some("status"),
            tables: 3,
        });
        u.note_gap(&SchemaGap {
            table: "Name2Id",
            column: None,
            tables: 1,
        });
        let observe = Unrecognized::observer(&u);
        for _ in 0..2 {
            observe(Anomaly::MissingColumn("SessionTable", "last_msg_type"));
        }
        let got: Vec<(UnrecognizedKind, Option<String>, Option<String>, u64)> = u
            .snapshot()
            .into_iter()
            .map(|i| (i.kind, i.table, i.column, i.count))
            .collect();
        let gap = |kind, table: &str, column: Option<&str>, count| {
            let column = column.map(str::to_string);
            (kind, Some(table.to_string()), column, count)
        };
        use UnrecognizedKind::{MissingColumn, MissingTable};
        assert_eq!(
            got,
            [
                gap(MissingTable, "Name2Id", None, 1),
                gap(MissingColumn, "Msg_*", Some("status"), 3),
                gap(MissingColumn, "SessionTable", Some("last_msg_type"), 2),
            ]
        );
    }

    /// 合并进来的项与原有的项相加，被合并的登记处清空。
    #[test]
    fn one_registry_takes_in_another() {
        let ours = Unrecognized::new(Announce::Quiet);
        let theirs = Unrecognized::new(Announce::Quiet);
        ours.note_message(777, &MsgXml::new("<msg><a/></msg>"));
        theirs.note_message(777, &MsgXml::new("<msg><b/></msg>"));
        theirs.note_message(888, &MsgXml::new("words"));
        ours.absorb(&theirs);
        assert_eq!(
            kinds(&ours),
            [
                (UnrecognizedKind::LocalType, Some(777), 2),
                (UnrecognizedKind::LocalType, Some(888), 1),
            ]
        );
        assert_eq!(ours.snapshot()[0].tags, ["a", "b", "msg"]);
        assert!(theirs.is_empty());
    }

    /// 一个登记处的快照并入另一个登记处得到同样的项；不认识的表名、列名，不像标签名的标签，
    /// 以及缺了值的项不要。
    #[test]
    fn a_snapshot_is_taken_in_by_shape_only() {
        let theirs = Arc::new(Unrecognized::new(Announce::Quiet));
        theirs.note_message(777, &MsgXml::new("<msg><a/></msg>"));
        theirs.note_message(49, &MsgXml::new("<msg><appmsg/></msg>"));
        theirs.note_message(3, &MsgXml::new("words"));
        theirs.note_message(3, &MsgXml::new("\u{8}\u{1}"));
        for (table, column) in [("Name2Id", None), ("Msg_*", Some("status"))] {
            theirs.note_gap(&SchemaGap {
                table,
                column,
                tables: 2,
            });
        }
        let observe = Unrecognized::observer(&theirs);
        observe(Anomaly::OddCell);
        observe(Anomaly::CompressedContent);
        let items = theirs.snapshot();
        assert_eq!(items.len(), 7);
        let ours = Unrecognized::new(Announce::Quiet);
        ours.take_in(&items);
        assert_eq!(ours.snapshot(), items);
        ours.take_in(&items);
        assert_eq!(ours.snapshot()[0].count, 2 * items[0].count);

        let hostile = |kind, table: &str, column: &str| UnrecognizedItem {
            kind,
            local_type: None,
            table: Some(table.into()),
            column: Some(column.into()),
            tags: Vec::new(),
            attributes: Vec::new(),
            forms: Vec::new(),
            text_patterns: Vec::new(),
            count: 1,
        };
        let secret = "Msg_0123456789abcdef0123456789abcdef";
        let ours = Unrecognized::new(Announce::Quiet);
        ours.take_in(&[
            hostile(UnrecognizedKind::MissingTable, secret, ""),
            hostile(UnrecognizedKind::MissingColumn, "Msg_*", "wxid_bob"),
            hostile(UnrecognizedKind::LocalType, "", ""),
        ]);
        assert!(ours.is_empty());
        ours.take_in(&[UnrecognizedItem {
            tags: ["msg", "wxid_bob", "会话"].map(String::from).to_vec(),
            attributes: ["nickname", "wxid_bob", "会话"].map(String::from).to_vec(),
            text_patterns: ["9:9", "secret", "9|9", "会话"].map(String::from).to_vec(),
            local_type: Some(777),
            ..hostile(UnrecognizedKind::LocalType, "", "")
        }]);
        let items = ours.snapshot();
        assert_eq!(
            (items[0].tags.as_slice(), &items[0].table),
            (&["msg".to_string()][..], &None)
        );
        assert_eq!(items[0].attributes, ["nickname"]);
        assert_eq!(items[0].text_patterns, ["9:9"]);
    }

    /// 几个线程同时登记，一次也不丢，标签名不超过上限。
    #[test]
    fn threads_share_a_registry() {
        let u = Arc::new(Unrecognized::new(Announce::Quiet));
        std::thread::scope(|s| {
            for thread in 0..4 {
                let observe = Unrecognized::observer(&u);
                let u = &u;
                s.spawn(move || {
                    for i in 0..100 {
                        let (hundreds, tens, ones) = (i / 100, i / 10 % 10, i % 10);
                        let xml = format!("<msg><t{thread}_{hundreds}{tens}{ones}/></msg>");
                        u.note_message(777, &MsgXml::new(&xml));
                        observe(Anomaly::OddCell);
                    }
                });
            }
        });
        assert_eq!(
            kinds(&u),
            [
                (UnrecognizedKind::LocalType, Some(777), 400),
                (UnrecognizedKind::OddCell, None, 400),
            ]
        );
        assert_eq!(u.snapshot()[0].tags.len(), MAX_TAGS);
    }

    #[test]
    fn every_kind_is_described_with_its_values() {
        let item = |kind| UnrecognizedItem {
            kind,
            local_type: Some(12345),
            table: Some("Msg_*".into()),
            column: Some("status".into()),
            tags: Vec::new(),
            attributes: Vec::new(),
            forms: Vec::new(),
            text_patterns: Vec::new(),
            count: 1,
        };
        for (kind, values) in [
            (UnrecognizedKind::LocalType, &["12345"][..]),
            (UnrecognizedKind::MessageXml, &["12345"]),
            (UnrecognizedKind::MissingTable, &["Msg_*"]),
            (UnrecognizedKind::MissingColumn, &["Msg_*", "status"]),
            (UnrecognizedKind::CompressedContent, &[]),
            (UnrecognizedKind::OddCell, &[]),
        ] {
            let text = describe(&item(kind));
            assert!(!text.contains('{'), "{text}");
            for value in values {
                assert!(text.contains(value), "{text}");
            }
        }
    }
}
