//! 消息类型：把微信的 `local_type` 换算成导出用的类型码和类型名。

use super::appmsg::{
    app_message_kind_in, app_type, is_known_app_type, own_row, row_kept_in, row_of_kind, AppType,
};
use super::media::is_voice_line;
use super::shape::xml_shape;
use super::xml::MsgXml;

/// `local_type` 是否为微信的系统消息：类型的低 32 位为 10000 或 10002（撤回提示等）。
/// 聊天窗口、摘要、导出和推送都按它判断，不另写一份（#1430）。
pub(crate) fn is_system_type(local_type: i64) -> bool {
    matches!(local_type & 0xFFFF_FFFF, 10000 | 10002)
}

/// 消息表 `m` 中是 [`is_system_type`] 的行的 SQL 条件。
pub(crate) const SYSTEM_ROW: &str = "((m.local_type & 4294967295) IN (10000, 10002))";

/// 消息在导出中的类型。类型名和类型码一次判出（[`message_type_in`]），说的总是同一种消息（#1553）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MessageType {
    /// 类型名（json、excel、sql 的「类型」列）。
    name: &'static str,
    /// 类型码（ChatLab 的 `type`）。
    code: i64,
}

impl MessageType {
    /// 可读的系统消息。
    const SYSTEM: Self = Self::new("系统消息", 80);
    /// 种类判不出来、也没有保存表中的 `<type>` 的 app 消息。
    const LINK: Self = Self::new("链接消息", 7);
    /// 不认识的类型。
    const OTHER: Self = Self::new("其他消息", 99);

    const fn new(name: &'static str, code: i64) -> Self {
        Self { name, code }
    }
}

impl From<AppType> for MessageType {
    fn from(row: AppType) -> Self {
        Self::new(row.name, row.chatlab)
    }
}

/// `local_type` 是否为名片：42 是微信的名片，66、67 是企业微信的名片（#1712）。三者的内容都是一个带属性的 `<msg>`，
/// 用户名、昵称和头像都在它的属性里。聊天窗口、导出和统计都按它判断，不另写 42（#1263）。
pub(crate) fn is_card_type(local_type: i64) -> bool {
    matches!(local_type, 42 | 66 | 67)
}

/// 类型表：不是 app 消息的 `local_type` 的类型；表中没有时为 `None`。
fn listed_type(local_type: i64) -> Option<MessageType> {
    Some(match local_type {
        1 => MessageType::new("文本消息", 0),
        3 => MessageType::new("图片消息", 1),
        34 => MessageType::new("语音消息", 2),
        t if is_card_type(t) => MessageType::new("名片消息", 27),
        43 => MessageType::new("视频消息", 3),
        47 => MessageType::new("动画表情", 5),
        48 => MessageType::new("位置消息", 8),
        50 => MessageType::new("通话消息", 23),
        t if is_system_type(t) => MessageType::SYSTEM,
        _ => return None,
    })
}

/// `local_type` 是否在类型表中（文字、图片、系统消息等）。这样的消息是什么只由 `local_type` 决定：内容里的
/// `<appmsg>`、`<type>`、`<refermsg>` 和 `<sysmsg>` 是文字里写着的，或者属于它所在的一组图片、它回复的消息
/// （#1549、#1553）。app 消息（低 32 位为 49）和不认识的 `local_type` 才看内容。
pub(crate) fn is_listed_type(local_type: i64) -> bool {
    listed_type(local_type).is_some()
}

/// 消息在导出中的类型码（ChatLab 的 `type`），见 [`message_type_in`]。
pub fn convert_message_type_in(local_type: i64, x: &MsgXml<'_>) -> i64 {
    message_type_in(local_type, x).code
}

/// 消息的类型名（导出的「类型」列），见 [`message_type_in`]。
pub fn message_type_name_in(local_type: i64, x: &MsgXml<'_>) -> &'static str {
    message_type_in(local_type, x).name
}

/// 消息在导出中的类型：类型表中的 `local_type` 只按它；其余按内容判出（[`told_type_in`]），
/// 判不出的 app 消息是链接，别的是其他消息。
fn message_type_in(local_type: i64, x: &MsgXml<'_>) -> MessageType {
    told_type_in(local_type, x).unwrap_or(if local_type & 0xFFFF_FFFF == 49 {
        MessageType::LINK
    } else {
        MessageType::OTHER
    })
}

/// 不在类型表中的消息（app 消息和不认识的 `local_type`）由内容判出的是什么。类型名和类型码（[`told_type_in`]）、
/// 不认识的 `local_type` 在导出和聊天窗口中的文字都按它写，说的是同一种消息（#1593）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Told {
    /// 可读的系统消息。
    System,
    /// app 消息：自己的 `<type>` 在表中（[`own_row`]），或者判得出种类（[`app_message_kind_in`]）。
    App,
    /// 判不出来。
    Other,
}

/// 不在类型表中的 `local_type`，它的内容 `x` 是什么。
pub(crate) fn told_by_content(local_type: i64, x: &MsgXml<'_>) -> Told {
    if x.readable_system_once(local_type) {
        Told::System
    } else if own_row(x).is_some() || app_message_kind_in(x, local_type).is_some() {
        Told::App
    } else {
        Told::Other
    }
}

/// [`message_type_in`] 判出的类型：类型表中的 `local_type` 的那一行；可读的系统消息；app 消息按内容取的一行
/// （[`app_row`]），没有时取 `local_type` 保存的 `<type>` 的一行（#1263）。都没有时为 `None`。
fn told_type_in(local_type: i64, x: &MsgXml<'_>) -> Option<MessageType> {
    if let Some(listed) = listed_type(local_type) {
        return Some(listed);
    }
    let row = match told_by_content(local_type, x) {
        Told::System => return Some(MessageType::SYSTEM),
        Told::App => app_row(local_type, x),
        Told::Other => None,
    };
    row.or_else(|| row_kept_in(local_type))
        .map(MessageType::from)
}

/// app 消息自己的 `<type>` 在表中的那一行（#1180）；表中没有这个 `<type>` 时，
/// 取 [`app_message_kind_in`] 判出的种类的那一行，与聊天窗口和 `json` 导出的叫法一致（#1263）。
fn app_row(local_type: i64, x: &MsgXml<'_>) -> Option<AppType> {
    own_row(x)
        .map(|(_, row)| row)
        .or_else(|| app_message_kind_in(x, local_type).and_then(row_of_kind))
}

/// 内容是 `<msg>` 的类型（图片、语音、名片、视频、表情和位置），它们的字段都从这段 XML 读出。
const XML_TYPES: [i64; 8] = [3, 34, 42, 43, 47, 48, 66, 67];

/// 一条消息没有认出来的是什么（#1532）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unlisted {
    /// `local_type` 不在类型表中，内容也没有让它归入别的类型。
    LocalType,
    /// 内容应当是 XML，却没有字段所在的元素，或者读不出 app 消息的 `<type>`，字段都读作空。
    Xml,
}

/// 认不出、但不列为未识别项的消息（#1712）：不进报告，只在 `db check --all` 中列出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unreported {
    /// `local_type` 不在类型表中，内容为空或只有空白：没有内容可读，看不出它是什么。
    Empty,
    /// app 消息的这个 `<type>` 不在 app 消息类型表中，种类也判不出来：按链接显示，写它的标题。
    AppType(i64),
}

/// 一条消息有什么没有认出来。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Finding {
    /// 列为未识别项。
    Unlisted(Unlisted),
    /// 不列为未识别项。
    Unreported(Unreported),
}

/// `local_type` 的消息没有认出来的是什么；都认得时为 `None`。不列为未识别项的（见 [`Unreported`]）也是 `None`。
#[cfg(test)]
pub(crate) fn unlisted_in(local_type: i64, x: &MsgXml<'_>) -> Option<Unlisted> {
    match finding_in(local_type, x)? {
        Finding::Unlisted(unlisted) => Some(unlisted),
        Finding::Unreported(_) => None,
    }
}

/// `local_type` 的消息有什么没有认出来；都认得时为 `None`。
///
/// 类型表中的类型不看文字里写了什么：文字消息里粘贴的 XML 不是微信的新类型。类型表中内容为 XML 的类型，
/// 内容为空或只有空白的算认得：它们的字段可以存在别的列里。
pub(crate) fn finding_in(local_type: i64, x: &MsgXml<'_>) -> Option<Finding> {
    let empty = x.content().trim().is_empty();
    if local_type & 0xFFFF_FFFF == 49 {
        return app_finding_in(local_type, x, empty);
    }
    if !is_listed_type(local_type) {
        if told_type_in(local_type, x).is_some() {
            return None;
        }
        return Some(if empty {
            Finding::Unreported(Unreported::Empty)
        } else {
            Finding::Unlisted(Unlisted::LocalType)
        });
    }
    let reads = empty
        || !XML_TYPES.contains(&local_type)
        || has_msg_xml(x)
        || (local_type == 34 && is_voice_line(x.own()));
    (!reads).then_some(Finding::Unlisted(Unlisted::Xml))
}

/// 内容中是否有 `<msg>` 或 `<appmsg>`（可能转义过一次）。
fn has_msg_xml(x: &MsgXml<'_>) -> bool {
    let has = |xml: &str| xml.contains("<msg") || xml.contains("<appmsg");
    has(x.content()) || has(x.once())
}

/// app 消息（`local_type` 的低 32 位为 49）的 [`finding_in`]，`empty` 为内容是否为空或只有空白。
fn app_finding_in(local_type: i64, x: &MsgXml<'_>, empty: bool) -> Option<Finding> {
    // 值取自消息自己的结构或 `local_type` 的高 32 位，微信 4 在那里保存 `<type>`；
    // 不取 `app_type_twice`：它只按名字找 `<type>`，没有自己的时取别的元素里的
    let kept = Some(local_type >> 32).filter(|t| *t != 0);
    let unknown_kept = kept.filter(|t| !is_known_app_type(*t));
    if empty {
        return unknown_kept.map(|t| Finding::Unreported(Unreported::AppType(t)));
    }
    if own_row(x).is_some() || x.readable_system_once(local_type) {
        return None;
    }
    // `card` 是判不出种类的 app 消息；引用只凭 `local_type` 就能判出，它的内容仍要是 XML
    if app_message_kind_in(x, local_type).is_some_and(|kind| kind != "card") && has_msg_xml(x) {
        return None;
    }
    let unknown = xml_shape(x.content())
        .and_then(|shape| shape.app_type)
        .filter(|t| !is_known_app_type(*t))
        .or(unknown_kept);
    Some(match unknown {
        Some(t) => Finding::Unreported(Unreported::AppType(t)),
        None => Finding::Unlisted(Unlisted::Xml),
    })
}

/// 消息在导出中是否为系统消息：类型为系统消息的、带自己的 `<sysmsg>` 的，以及拍一拍。
pub(crate) fn is_system_message_in(local_type: i64, x: &MsgXml<'_>) -> bool {
    message_type_in(local_type, x) == MessageType::SYSTEM
}

/// WeClone 导出的消息类型：图片、表情、视频、语音和位置按 `local_type`，类型（[`message_type_in`]）为文件的 app 消息为
/// `file`，其余为 `text`。
pub fn weclone_type_name_in(local_type: i64, x: &MsgXml<'_>) -> &'static str {
    match local_type {
        3 => "image",
        47 => "sticker",
        43 => "video",
        34 => "voice",
        48 => "location",
        _ if told_type_in(local_type, x) == app_type("6").map(MessageType::from) => "file",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::link::extract_html_link_card;
    use crate::message::quote::is_text_quote_message_in;
    use crate::message::xml::samples::{self, Form};

    /// 较新的 `<type>`：「听一听」的音乐（92）、小程序的卡片（44）和应用分享的一段文字（1），
    /// 不论存为 49 还是 `(<type> << 32) | 49`，种类、类型名、类型码和文字都与同类的消息相同。
    #[test]
    fn newer_app_types_are_read_like_the_messages_they_resemble() {
        let app = |title: &str, ty: i64, inner: &str| {
            format!("<msg><appmsg><title>{title}</title><des>d</des><type>{ty}</type>{inner}</appmsg></msg>")
        };
        let cases = [
            (
                92,
                app("歌", 92, "<url>https://c.y.qq.com/x</url><tingListenItem><listenId>1</listenId></tingListenItem>"),
                ("music", "音乐消息", 7, "[音乐] 歌"),
            ),
            (
                44,
                app("订单", 44, "<weappinfo><pagepath>p</pagepath></weappinfo>"),
                ("miniapp", "小程序消息", 24, "[小程序] 订单"),
            ),
            (
                1,
                app("应用分享的一段文字", 1, "<fromopensdk>1</fromopensdk>"),
                ("text", "文本消息", 0, "应用分享的一段文字"),
            ),
            (1, app("", 1, ""), ("text", "文本消息", 0, "[文本]")),
            // 消息自己的 `<type>` 之前，别的元素里有一个 `<type>`
            (
                92,
                "<msg><appmsg><title>歌</title><tingListenItem><type>1</type></tingListenItem><type>92</type>\
                 </appmsg></msg>"
                    .into(),
                ("music", "音乐消息", 7, "[音乐] 歌"),
            ),
        ];
        for (ty, xml, (kind, name, code, text)) in cases {
            for local_type in [49, (ty << 32) | 49] {
                let x = MsgXml::new(&xml);
                let at = format!("{xml} as {local_type}");
                assert_eq!(app_message_kind_in(&x, local_type), Some(kind), "{at}");
                assert_eq!(message_type_name_in(local_type, &x), name, "{at}");
                assert_eq!(convert_message_type_in(local_type, &x), code, "{at}");
                assert_eq!(
                    crate::message::parse_message_content(&xml, local_type, None, None, None)
                        .as_deref(),
                    Some(text),
                    "{at}"
                );
                assert_eq!(unlisted_in(local_type, &x), None, "{at}");
            }
        }
    }

    /// `<type>` 17 是实时位置共享（#1712）：不论存为 49 还是 `(17 << 32) | 49`，
    /// 种类、类型名、类型码和文字都按表中的这一行，不登记为未识别项；只有 `local_type` 的也按这一行命名。
    #[test]
    fn a_location_share_is_read_by_its_own_row() {
        let xml = "<msg><appmsg><title>我发起了位置共享</title><type>17</type></appmsg>\
                   <fromusername>wxid_bob</fromusername></msg>";
        let kept = (17 << 32) | 49;
        for local_type in [49, kept] {
            let x = MsgXml::new(xml);
            assert_eq!(app_message_kind_in(&x, local_type), Some("location-share"));
            assert_eq!(read(local_type, xml), ("位置共享", 8), "{local_type}");
            assert_eq!(
                crate::message::parse_message_content(xml, local_type, None, None, None).as_deref(),
                Some("[位置共享] 我发起了位置共享"),
                "{local_type}"
            );
            assert_eq!(unlisted_in(local_type, &x), None, "{local_type}");
        }
        assert_eq!(read(kept, ""), ("位置共享", 8));
        assert_eq!(unlisted_in(kept, &MsgXml::new("")), None);
    }

    /// 表中没有的 `<type>` 按 XML 判出的种类命名，与聊天窗口和 `json` 导出一致（#1263）；
    /// 种类在表中没有对应行的（`card`）仍算链接。
    #[test]
    fn a_type_the_table_does_not_know_is_named_by_its_kind() {
        let reply = "<msg><appmsg><title>好</title><type>999</type>\
                     <refermsg><type>1</type><content>hi</content></refermsg></appmsg></msg>";
        assert_eq!(message_type_name_in(49, &MsgXml::new(reply)), "引用消息");
        assert_eq!(convert_message_type_in(49, &MsgXml::new(reply)), 25);
        let finder = "<msg><appmsg><title>直播</title><type>63</type>\
                      <finderUsername>v2_x</finderUsername></appmsg></msg>";
        assert_eq!(message_type_name_in(49, &MsgXml::new(finder)), "视频号消息");
        assert_eq!(convert_message_type_in(49, &MsgXml::new(finder)), 7);
        let card = "<msg><appmsg><title>T</title><type>999</type></appmsg></msg>";
        assert_eq!(message_type_name_in(49, &MsgXml::new(card)), "链接消息");
        assert_eq!(convert_message_type_in(49, &MsgXml::new(card)), 7);
    }

    /// 类型表和 app 消息类型表中的类型、判得出种类的 app 消息、系统消息都认得；内容为空的不认识的类型和
    /// `<type>` 不在表中的 app 消息认不出、但不列为未识别项；其余按没有认出来的是什么区分（#1532、#1712）。
    #[test]
    fn a_message_is_unlisted_by_what_is_not_known_of_it() {
        let app = |inner: &str| format!("<msg><appmsg><title>T</title>{inner}</appmsg></msg>");
        let known: [(i64, String); 20] = [
            // 类型表中内容为 XML 的类型，字段可以存在别的列里
            (34, "\t".into()),
            (1, "hello".into()),
            // 企业微信的名片（#1712）
            (
                66,
                "<msg username=\"a@openim\" nickname=\"n\" openimappid=\"1\"/>".into(),
            ),
            (
                67,
                "wxid_bob:\n<msg username=\"a@openim\" openimdesc=\"d\"/>".into(),
            ),
            // 文字消息里粘贴的 XML
            (1, app("<type>999</type><secret/>")),
            (1, "<type>13800138000</type>".into()),
            (3, "wxid_bob:\n<msg><img md5=\"x\"/></msg>".into()),
            (3, "&lt;msg&gt;&lt;img/&gt;&lt;/msg&gt;".into()),
            (3, String::new()),
            (50, "<voipmsg/>".into()),
            (10000, "notice".into()),
            ((7 << 32) | 10002, "<sysmsg/>".into()),
            (12345, "<sysmsg type=\"x\"></sysmsg>".into()),
            (49, app("<type>5</type>")),
            (49, app("<type>115</type>")),
            (
                49,
                app("<type>999</type><refermsg><type>1</type></refermsg>"),
            ),
            (49, app("<type>999</type><location label=\"here\"/>")),
            (49, String::new()),
            ((57 << 32) | 49, String::new()),
            ((115 << 32) | 49, String::new()),
        ];
        for (local_type, content) in &known {
            assert_eq!(
                finding_in(*local_type, &MsgXml::new(content)),
                None,
                "{local_type}: {content}"
            );
        }
        let unreported: [(i64, String, Unreported); 6] = [
            (12345, String::new(), Unreported::Empty),
            (12345, " \n".into(), Unreported::Empty),
            ((17 << 32) | 11000, String::new(), Unreported::Empty),
            ((999 << 32) | 49, String::new(), Unreported::AppType(999)),
            (49, app("<type>999</type>"), Unreported::AppType(999)),
            ((998 << 32) | 49, "words".into(), Unreported::AppType(998)),
        ];
        for (local_type, content, want) in &unreported {
            let x = MsgXml::new(content);
            assert_eq!(
                finding_in(*local_type, &x),
                Some(Finding::Unreported(*want)),
                "{local_type}: {content}"
            );
            assert_eq!(
                unlisted_in(*local_type, &x),
                None,
                "{local_type}: {content}"
            );
        }
        // 标题里写的类型不是消息的类型
        let spoofed = "<msg><appmsg><title>&lt;type&gt;138001&lt;/type&gt;</title></appmsg></msg>";
        let unlisted: [(i64, String, Unlisted); 9] = [
            ((57 << 32) | 49, "words".into(), Unlisted::Xml),
            ((5 << 32) | 49, "words".into(), Unlisted::Xml),
            (12345, "words".into(), Unlisted::LocalType),
            (12345, app("<type>999</type>"), Unlisted::LocalType),
            // 不在 `<appmsg>` 里的 `<type>` 1 不是应用分享的文字
            (
                12345,
                "<msg><groupinfo><type>1</type></groupinfo></msg>".into(),
                Unlisted::LocalType,
            ),
            ((7 << 32) | 3, "words".into(), Unlisted::LocalType),
            (49, app(""), Unlisted::Xml),
            (49, spoofed.into(), Unlisted::Xml),
            (3, "words".into(), Unlisted::Xml),
        ];
        for (local_type, content, want) in &unlisted {
            assert_eq!(
                finding_in(*local_type, &MsgXml::new(content)),
                Some(Finding::Unlisted(*want)),
                "{local_type}: {content}"
            );
        }
    }

    /// 类型表中的类型：`local_type`、类型名、类型码和 WeClone 的类型。
    const LISTED: [(i64, &str, i64, &str); 13] = [
        (1, "文本消息", 0, "text"),
        (3, "图片消息", 1, "image"),
        (34, "语音消息", 2, "voice"),
        (42, "名片消息", 27, "text"),
        // 企业微信的名片（#1712）
        (66, "名片消息", 27, "text"),
        (67, "名片消息", 27, "text"),
        (43, "视频消息", 3, "video"),
        (47, "动画表情", 5, "sticker"),
        (48, "位置消息", 8, "location"),
        (50, "通话消息", 23, "text"),
        (10000, "系统消息", 80, "text"),
        (10002, "系统消息", 80, "text"),
        ((7 << 32) | 10002, "系统消息", 80, "text"),
    ];

    const LINK: &str =
        "<msg><appmsg><title>a</title><type>5</type><url>https://a</url></appmsg></msg>";
    const FILE: &str = "<msg><appmsg><title>a.pdf</title><type>6</type></appmsg></msg>";
    const NOTICE: &str = "<sysmsg type=\"x\"><plain>p</plain></sysmsg>";

    /// 类型表中的类型是什么只看 `local_type`：文字里写着的、图片和视频的 XML 里带着的标签都不算，
    /// 不论是 app 消息、回复还是系统消息的（#1549、#1553）。
    #[test]
    fn a_listed_type_is_told_by_its_local_type_alone() {
        let reply = "<msg><appmsg><title>好</title><type>57</type><refermsg><type>6</type>\
                     <svrid>9</svrid><content>hi</content></refermsg></appmsg></msg>";
        // 一次发出的几张图片、几段视频
        let group = "<extcommoninfo><groupinfo><type>1</type><id>0a1b</id><count>2</count>\
                     </groupinfo></extcommoninfo>";
        let contents = [
            format!("<msg><img md5=\"a\"/>{group}</msg>"),
            format!("<msg><videomsg md5=\"a\"/>{group}</msg>"),
            "<msg><type>6</type>".into(),
            "看 <refermsg> 标签".into(),
            "<appmsg>".into(),
            "<type>57</type>".into(),
            LINK.into(),
            FILE.into(),
            reply.into(),
            NOTICE.into(),
            format!("wxid_bob:\n{LINK}"),
            Form::Named.write(LINK),
            Form::Named.write(reply),
            Form::Named.write(NOTICE),
        ];
        for content in &contents {
            let x = MsgXml::new(content);
            for (local_type, name, code, weclone) in LISTED {
                let at = format!("{content} as {local_type}");
                assert_eq!(read(local_type, content), (name, code), "{at}");
                assert_eq!(weclone_of(local_type, content), weclone, "{at}");
                assert_eq!(app_message_kind_in(&x, local_type), None, "{at}");
                assert_eq!(
                    x.readable_system_once(local_type),
                    is_system_type(local_type),
                    "{at}"
                );
                assert!(!is_text_quote_message_in(local_type, &x), "{at}");
                assert!(
                    extract_html_link_card(content, local_type).is_none(),
                    "{at}"
                );
                // 只有图片、语音、视频、表情和位置可以是回复
                let replies =
                    matches!(local_type, 3 | 34 | 43 | 47 | 48) && x.once().contains("<svrid>");
                assert_eq!(
                    x.reply_to_message_id(local_type),
                    replies.then(|| "9".into()),
                    "{at}"
                );
            }
        }
    }

    /// 不认识的 `local_type`（包括存了高位的文字、图片等）和存为 49 的 app 消息仍由内容决定。
    #[test]
    fn a_type_that_is_not_listed_is_told_by_its_content() {
        let reply = "<msg><appmsg><title>好</title><refermsg><type>1</type><content>hi</content>\
                     </refermsg></appmsg></msg>";
        let song = "<msg><appmsg><title>t</title><musicurl>https://m</musicurl></appmsg></msg>";
        let types = [
            0,
            2,
            49,
            65,
            12345,
            (7 << 32) | 1,
            (7 << 32) | 42,
            (999 << 32) | 49,
        ];
        for local_type in types {
            for (xml, want) in [
                (LINK, ("链接消息", 7)),
                (FILE, ("文件消息", 4)),
                (reply, ("引用消息", 25)),
                (song, ("音乐消息", 7)),
                (NOTICE, ("系统消息", 80)),
                ("<msg><type>6</type></msg>", ("文件消息", 4)),
            ] {
                for content in [
                    xml.to_string(),
                    format!("wxid_bob:\n{xml}"),
                    Form::Named.write(xml),
                ] {
                    assert_eq!(
                        read(local_type, &content),
                        want,
                        "{content} as {local_type}"
                    );
                }
            }
        }
        assert_eq!(read((7 << 32) | 3, FILE), ("文件消息", 4));
        assert_eq!(read((7 << 32) | 3, "<msg><img/></msg>"), ("其他消息", 99));
        assert_eq!(read(12345, "words"), ("其他消息", 99));
        assert_eq!(read(49, "words"), ("链接消息", 7));
    }

    /// 内容判不出来的 app 消息取 `local_type` 保存的 `<type>`，没有保存的是链接；
    /// 内容判不出来的其他 `local_type` 是其他消息（#1553）。
    #[test]
    fn a_message_its_content_does_not_tell_is_told_by_its_local_type() {
        for xml in [
            "",
            "words",
            "<msg><appmsg><title>t</title></appmsg></msg>",
            "<msg><appmsg><title>t</title><type>0</type></appmsg></msg>",
            "<msg><appmsg><title>t</title><type>999</type></appmsg></msg>",
        ] {
            assert_eq!(read((2000 << 32) | 49, xml), ("转账消息", 99), "{xml}");
            assert_eq!(read((6 << 32) | 49, xml), ("文件消息", 4), "{xml}");
            assert_eq!(read((999 << 32) | 49, xml), ("链接消息", 7), "{xml}");
            assert_eq!(read(49, xml), ("链接消息", 7), "{xml}");
            assert_eq!(read(12345, xml), ("其他消息", 99), "{xml}");
            assert_eq!(weclone_of((6 << 32) | 49, xml), "file", "{xml}");
            assert_eq!(weclone_of((2000 << 32) | 49, xml), "text", "{xml}");
        }
    }

    /// 引用系统消息的回复是引用，不论那条系统消息在 `<refermsg>` 里转义过、写成 CDATA 还是原样放着，
    /// 也不论它是否在被引用的回复里（#1571）。
    #[test]
    fn a_reply_to_a_system_message_is_a_reply() {
        let reply = |title: &str, ty: &str, content: &str| {
            format!(
                "<msg><appmsg><title>{title}</title><type>57</type><refermsg><type>{ty}</type><svrid>9</svrid>\
                 <displayname>Bob</displayname><content>{content}</content></refermsg></appmsg></msg>"
            )
        };
        let notice =
            "<sysmsg type=\"revokemsg\"><revokemsg><replacemsg>\"Bob\" 撤回了一条消息</replacemsg>\
                      </revokemsg></sysmsg>";
        let forms = [
            notice.to_string(),
            format!("room@chatroom:\n{notice}"),
            Form::Cdata.write(notice),
            Form::Named.write(notice),
        ];
        for content in &forms {
            let direct = reply("嗯", "10002", content);
            let nested = reply("好", "49", &direct);
            for xml in [&direct, &nested] {
                for content in [
                    xml.clone(),
                    format!("wxid_a:\n{xml}"),
                    Form::Named.write(xml),
                ] {
                    let x = MsgXml::new(&content);
                    for local_type in [49, (57 << 32) | 49] {
                        assert_eq!(read(local_type, &content), ("引用消息", 25), "{content}");
                        assert_eq!(
                            app_message_kind_in(&x, local_type),
                            Some("quote"),
                            "{content}"
                        );
                        assert!(!x.readable_system_once(local_type), "{content}");
                    }
                }
            }
        }
        // `<sysmsg>` 里带着 `<refermsg>` 的是系统消息
        let notice = "<sysmsg type=\"x\"><refermsg><type>1</type></refermsg></sysmsg>";
        assert_eq!(read(12345, notice), ("系统消息", 80));
    }

    /// 性质测试用的 app 消息中能判出种类的元素，以及别的元素。
    const WORDS: &[&str] = &[
        "<title>t</title>",
        "<finderUsername>v2_x</finderUsername>",
        "<musicurl>https://m</musicurl>",
        "<nativeurl>wxpay://c2cbizmessagehandler/hongbao/x</nativeurl>",
        "<refermsg><type>6</type><content>hi</content></refermsg>",
        "<refermsg><type>10002</type><content><sysmsg>x</sysmsg></content></refermsg>",
        "<location label=\"L\"/>",
        "<url>https://a</url>",
        "&lt;b&gt;",
    ];

    /// 性质测试用的内容的片段，其中没有让一条消息成为 app 消息或系统消息的。
    const PLAIN: &[&str] = &[
        "<msg>",
        "</msg>",
        "<img md5=\"a\"/>",
        "<emoji/>",
        "x",
        "wxid_a:\n",
        "&lt;",
        "&gt;",
        "<title>t</title>",
        "中",
    ];

    /// 性质测试用的让一条消息成为 app 消息或系统消息的片段。
    const TELLING: &[&str] = &[
        "<type>",
        "</type>",
        "<type>1</type>",
        "<type>6</type>",
        "<type>999</type>",
        "<appmsg>",
        "</appmsg>",
        "<refermsg>",
        "</refermsg>",
        "<finderUsername>v2_x</finderUsername>",
        "<sysmsg type=\"x\">",
        "&lt;appmsg&gt;",
        "57",
    ];

    /// 由 [`PLAIN`] 和 [`TELLING`] 的片段组成的内容，可能整条转义过。
    fn any_content() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        let piece = prop_oneof![prop::sample::select(PLAIN), prop::sample::select(TELLING)];
        (prop::collection::vec(piece, 0..10), any::<bool>()).prop_map(|(pieces, escaped)| {
            let content = pieces.concat();
            if escaped {
                Form::Named.write(&content)
            } else {
                content
            }
        })
    }

    /// 一条消息的类型名和类型码。
    fn read(local_type: i64, content: &str) -> (&'static str, i64) {
        let x = MsgXml::new(content);
        (
            message_type_name_in(local_type, &x),
            convert_message_type_in(local_type, &x),
        )
    }

    /// 一条消息在 WeClone 中的类型。
    fn weclone_of(local_type: i64, content: &str) -> &'static str {
        weclone_type_name_in(local_type, &MsgXml::new(content))
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意 app 消息的类型名和类型码取自类型表的同一行：它自己的 `<type>` 的那一行；没有 `<type>` 或表中没有它，
        /// 取种类的那一行；再没有时取 `local_type` 保存的 `<type>` 的那一行，都没有时是链接；
        /// 不论整条消息有没有转义。
        #[test]
        fn any_app_message_is_named_and_coded_by_one_row(
            ty in proptest::option::of(proptest::prop_oneof![0..100_i64, 1990..2010_i64]),
            kept in proptest::option::of(proptest::prop_oneof![1..100_i64, 1990..2010_i64]),
            words in proptest::sample::subsequence(WORDS, 0..=4),
            before in proptest::bool::ANY,
            escaped in proptest::bool::ANY,
        ) {
            let own = ty.map_or(String::new(), |ty| format!("<type>{ty}</type>"));
            let words = words.concat();
            let body = if before { format!("{own}{words}") } else { format!("{words}{own}") };
            let mut xml = format!("<msg><appmsg>{body}</appmsg></msg>");
            if escaped {
                xml = Form::Named.write(&xml);
            }
            let local_type = kept.map_or(49, |kept| (kept << 32) | 49);
            let x = MsgXml::new(&xml);
            let row = ty
                .and_then(|ty| app_type(&ty.to_string()))
                .or_else(|| app_message_kind_in(&x, local_type).and_then(row_of_kind))
                .or_else(|| row_kept_in(local_type));
            let want = row.map_or(("链接消息", 7), |row| (row.name, row.chatlab));
            proptest::prop_assert_eq!(read(local_type, &xml), want, "{} as {}", xml, local_type);
            let weclone = if want.0 == "文件消息" { "file" } else { "text" };
            proptest::prop_assert_eq!(weclone_of(local_type, &xml), weclone, "{} as {}", xml, local_type);
        }

        /// 任意类型表中的类型，不论内容是什么，类型名和类型码只由 `local_type` 决定，与内容为空时相同，
        /// 也没有 app 消息的种类（#1549、#1553）。
        #[test]
        fn any_listed_message_is_named_and_coded_by_its_local_type(
            (local_type, name, code, weclone) in proptest::sample::select(&LISTED[..]),
            content in any_content(),
        ) {
            let want = (name, code);
            proptest::prop_assert_eq!(read(local_type, ""), want);
            proptest::prop_assert_eq!(read(local_type, &content), want, "{}", content);
            proptest::prop_assert_eq!(weclone_of(local_type, &content), weclone, "{}", content);
            let x = MsgXml::new(&content);
            proptest::prop_assert_eq!(app_message_kind_in(&x, local_type), None, "{}", content);
        }

        /// 任意不认识的 `local_type`，内容没有 app 消息和系统消息的标签时是其他消息，带 `<sysmsg>` 的是系统消息。
        #[test]
        fn any_unlisted_message_without_telling_tags_is_another_message(
            base in proptest::prop_oneof![
                proptest::sample::select(&[0_i64, 1, 2, 3, 34, 42, 43, 47, 48, 50, 65][..]),
                0..20_000_i64,
            ],
            high in 0..3000_i64,
            content in proptest::collection::vec(proptest::sample::select(PLAIN), 0..8),
        ) {
            let local_type = (high << 32) | base;
            proptest::prop_assume!(base != 49 && !LISTED.iter().any(|row| row.0 == local_type));
            proptest::prop_assume!(!is_system_type(local_type));
            let want = ("其他消息", 99);
            proptest::prop_assert_eq!(read(local_type, ""), want);
            let content = content.concat();
            proptest::prop_assert_eq!(read(local_type, &content), want, "{}", content);
            let content = format!("wxid_a:\n<sysmsg type=\"x\">{content}</sysmsg>");
            proptest::prop_assert_eq!(read(local_type, &content), ("系统消息", 80), "{}", content);
        }

        /// 任意 `local_type`、任意内容的类型名和类型码说的是同一种消息：同在类型表或 app 消息类型表的一行，
        /// 或者同是其他消息（#1553）。
        #[test]
        fn any_message_is_named_and_coded_as_one_type(
            base in proptest::sample::select(&[0_i64, 1, 2, 3, 34, 42, 43, 47, 48, 49, 50, 66, 10000][..]),
            high in proptest::prop_oneof![
                proptest::strategy::Just(0_i64),
                proptest::sample::select(&[6_i64, 7, 57, 62, 999, 2000][..]),
            ],
            content in any_content(),
        ) {
            let local_type = (high << 32) | base;
            let (name, code) = read(local_type, &content);
            let listed = LISTED.iter().any(|row| (row.1, row.2) == (name, code));
            let app = (1..=2100_i64)
                .filter_map(|ty| app_type(&ty.to_string()))
                .any(|row| (row.name, row.chatlab) == (name, code));
            proptest::prop_assert!(
                listed || app || (name, code) == ("其他消息", 99),
                "{} {}: {} as {}", name, code, content, local_type
            );
        }

        /// 任意回复都是引用，不论引用的是什么、在 `<refermsg>` 里怎样写，也不论它自己的 `<type>` 写在前面还是后面
        /// （#1571）。
        #[test]
        fn any_reply_is_a_quote_whatever_it_quotes(
            quoted in proptest::sample::select(&[
                NOTICE,
                FILE,
                LINK,
                "<msg><img md5=\"a\"/></msg>",
                "hi",
                "看 <sysmsg>",
            ][..]),
            ty in proptest::sample::select(&["1", "3", "49", "10000", "10002", "x"][..]),
            form in proptest::option::of(samples::form()),
            before in proptest::bool::ANY,
            kept in proptest::bool::ANY,
        ) {
            let quoted = form.map_or_else(|| quoted.to_string(), |form| form.write(quoted));
            let refer = format!("<refermsg><type>{ty}</type><content>{quoted}</content></refermsg>");
            let body = if before {
                format!("<type>57</type>{refer}")
            } else {
                format!("{refer}<type>57</type>")
            };
            let xml = format!("<msg><appmsg><title>t</title>{body}</appmsg></msg>");
            let local_type = if kept { (57 << 32) | 49 } else { 49 };
            proptest::prop_assert_eq!(read(local_type, &xml), ("引用消息", 25), "{}", xml);
            proptest::prop_assert_eq!(app_message_kind_in(&MsgXml::new(&xml), local_type), Some("quote"));
        }

        /// 任意消息在 WeClone 导出中的类型：类型表中的只由 `local_type` 决定；
        /// 其余的只有类型为文件的 app 消息是文件，别的都是文字。
        #[test]
        fn any_message_is_a_weclone_file_only_by_its_own_type(
            local_type in proptest::sample::select(
                &[1_i64, 3, 34, 42, 43, 47, 48, 49, 50, 10000, (5 << 32) | 49, (6 << 32) | 49, 12345][..]
            ),
            ty in proptest::sample::select(&["6", "5", "57", "", "66"][..]),
            quoted in proptest::bool::ANY,
        ) {
            let refer = if quoted { "<refermsg><type>6</type></refermsg>" } else { "" };
            let xml = format!("<msg><appmsg>{refer}<type>{ty}</type></appmsg></msg>");
            let want = match local_type {
                1 | 42 | 50 | 10000 => "text",
                3 => "image",
                34 => "voice",
                43 => "video",
                47 => "sticker",
                48 => "location",
                _ if ty == "6" => "file",
                // XML 没有写出表中的 `<type>`，也不是回复：取 `local_type` 保存的
                l if l >> 32 == 6 && matches!(ty, "" | "66") && !quoted => "file",
                _ => "text",
            };
            proptest::prop_assert_eq!(weclone_of(local_type, &xml), want);
            proptest::prop_assert_eq!(weclone_of(local_type, &Form::Named.write(&xml)), want);
        }
    }

    /// 存为 `(<type> << 32) | 49` 的 app 消息，不论 XML 是否写出类型，
    /// 类型码和类型名都取这个 `<type>` 在表中的那一行；表中没有这个 `<type>` 时与存为 49 的相同（#1263）。
    #[test]
    fn an_app_message_is_told_by_the_type_it_is_kept_as() {
        let mut known = 0;
        for ty in 1..=2100_i64 {
            let kept = (ty << 32) | 49;
            let named = format!("<msg><appmsg><title>T</title><type>{ty}</type></appmsg></msg>");
            let row = app_type(&ty.to_string());
            known += usize::from(row.is_some());
            for content in ["", named.as_str()] {
                let x = MsgXml::new(content);
                let want = row.map_or_else(
                    || {
                        (
                            message_type_name_in(49, &x),
                            convert_message_type_in(49, &x),
                        )
                    },
                    |row| (row.name, row.chatlab),
                );
                let read = (
                    message_type_name_in(kept, &x),
                    convert_message_type_in(kept, &x),
                );
                assert_eq!(read, want, "{ty}: {content}");
            }
        }
        assert!(known > 10, "{known} types");
    }
}
