//! 消息类型：把微信的 `local_type` 换算成导出用的类型码和类型名。

use super::appmsg::{
    app_message_kind_in, app_type, is_known_app_type, row_kept_in, row_of_kind, AppType,
};
use super::shape::xml_shape;
use super::xml::{extract_app_message_type, normalize_app_message_content, MsgXml};

/// `local_type` 是否为微信的系统消息：类型的低 32 位为 10000 或 10002（撤回提示等）。
/// 聊天窗口、摘要、导出和推送都按它判断，不另写一份（#1430）。
pub(crate) fn is_system_type(local_type: i64) -> bool {
    matches!(local_type & 0xFFFF_FFFF, 10000 | 10002)
}

/// 消息在导出中的类型码（ChatLab 的 `type`）：可读的系统消息为 80；app 消息取 [`MsgXml`] 给出的 `<type>`
/// 或种类在表中的那一行；其余按 `local_type`。
pub fn convert_message_type_in(local_type: i64, x: &MsgXml<'_>) -> i64 {
    type_code_in(local_type, x).unwrap_or_else(|fallback| match fallback {
        Fallback::Link => 7,
        Fallback::Other => 99,
    })
}

/// 没有判出类型码的消息归入的类型。
enum Fallback {
    /// 链接（7）。
    Link,
    /// 其他消息（99）。
    Other,
}

/// [`convert_message_type_in`] 判出的类型码；没有判出时为归入的类型。
fn type_code_in(local_type: i64, x: &MsgXml<'_>) -> Result<i64, Fallback> {
    let normalized = x.once();
    if x.readable_system_twice(local_type) {
        return Ok(80);
    }
    let xml_type_raw = x.app_type_twice();
    let xml_type: Option<i64> = xml_type_raw.parse().ok();
    // 只有 app 消息（`local_type` 为 49、带 `<appmsg>`，或 XML 中有非零的 `<type>`）按 XML 的子类型归类。只有
    // `<msg>` 不算：图片、语音、视频、通话和表情消息的 XML 都是 `<msg>…`，把它们当作 app 消息时，它们在 ChatLab
    // 导出中都会成为链接（桌面版的导出有同样的判断）。
    let looks_app = local_type == 49 || normalized.contains("<appmsg");
    if looks_app || xml_type.is_some_and(|t| t != 0) {
        // 取 app 消息类型表中的那一行（#1180），没有时取 XML 判出的种类的那一行（#1263）；都没有的 app 消息算链接
        return app_row(local_type, x)
            .map(|row| row.chatlab)
            .ok_or(Fallback::Link);
    }
    // XML 没有写出类型的 app 消息：按 `local_type` 高位保存的 `<type>`；
    // 表中没有这个 `<type>` 时与存为 49 的一样（#1263）
    if local_type & 0xFFFF_FFFF == 49 {
        return row_kept_in(local_type)
            .map(|row| row.chatlab)
            .ok_or(Fallback::Link);
    }
    listed_type_code(local_type).ok_or(Fallback::Other)
}

/// 不是 app 消息的 `local_type` 在类型表中的类型码；表中没有时为 `None`。
fn listed_type_code(local_type: i64) -> Option<i64> {
    Some(match local_type {
        1 => 0,
        3 => 1,
        34 => 2,
        43 => 3,
        47 => 5,
        48 => 8,
        42 => 27,
        50 => 23,
        t if is_system_type(t) => 80,
        _ => return None,
    })
}

/// 内容是 `<msg>` 的类型（图片、语音、名片、视频、表情和位置），它们的字段都从这段 XML 读出。
const XML_TYPES: [i64; 6] = [3, 34, 42, 43, 47, 48];

/// 一条消息没有认出来的是什么（#1532）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unlisted {
    /// `local_type` 不在类型表中，内容也没有让它归入别的类型。
    LocalType,
    /// app 消息的这个 `<type>` 不在 app 消息类型表中，种类也判不出来。
    AppType(i64),
    /// 内容应当是 XML，却没有字段所在的元素，或者读不出 app 消息的 `<type>`，字段都读作空。
    Xml,
}

/// `local_type` 的消息没有认出来的是什么；都认得时为 `None`。
///
/// 类型表中的类型不看文字里写了什么：文字消息里粘贴的 XML 不是微信的新类型。
pub(crate) fn unlisted_in(local_type: i64, x: &MsgXml<'_>) -> Option<Unlisted> {
    if local_type & 0xFFFF_FFFF == 49 {
        return unlisted_app_in(local_type, x);
    }
    if listed_type_code(local_type).is_none() {
        return type_code_in(local_type, x)
            .is_err()
            .then_some(Unlisted::LocalType);
    }
    let reads = !XML_TYPES.contains(&local_type) || x.content().is_empty() || has_msg_xml(x);
    (!reads).then_some(Unlisted::Xml)
}

/// 内容中是否有 `<msg>` 或 `<appmsg>`（可能转义过一次）。
fn has_msg_xml(x: &MsgXml<'_>) -> bool {
    let has = |xml: &str| xml.contains("<msg") || xml.contains("<appmsg");
    has(x.content()) || has(x.once())
}

/// app 消息（`local_type` 的低 32 位为 49）的 [`unlisted_in`]。
fn unlisted_app_in(local_type: i64, x: &MsgXml<'_>) -> Option<Unlisted> {
    // 微信 4 在高 32 位保存的 `<type>`；存为 49 的没有
    let kept = Some(local_type >> 32).filter(|t| *t != 0);
    let unknown_kept = kept.filter(|t| !is_known_app_type(*t));
    if x.content().is_empty() {
        return unknown_kept.map(Unlisted::AppType);
    }
    if app_type(x.app_type_twice()).is_some() || x.readable_system_twice(local_type) {
        return None;
    }
    // `card` 是判不出种类的 app 消息；引用只凭 `local_type` 就能判出，它的内容仍要是 XML
    if app_message_kind_in(x, local_type).is_some_and(|kind| kind != "card") && has_msg_xml(x) {
        return None;
    }
    // 值取自消息自己的结构或 `local_type`，不取 `app_type_twice`：它只按名字找 `<type>`，会把 CDATA 里写的当作类型
    let unknown = xml_shape(x.content())
        .and_then(|shape| shape.app_type)
        .filter(|t| !is_known_app_type(*t))
        .or(unknown_kept);
    Some(unknown.map_or(Unlisted::Xml, Unlisted::AppType))
}

/// 消息的类型名（导出的「类型」列）：有内容时，可读的系统消息为「系统消息」，app 消息取 [`MsgXml`] 给出的
/// `<type>` 或种类在表中的那一行；其余按 `local_type`。
pub fn message_type_name_in(local_type: i64, x: &MsgXml<'_>) -> &'static str {
    {
        if !x.content().is_empty() {
            if x.readable_system_twice(local_type) {
                return "系统消息";
            }
            // 取 app 消息类型表中的那一行，不论 `local_type` 的高位存了什么（#1180）
            if let Some(row) = app_row(local_type, x) {
                return row.name;
            }
        }
    }
    message_type_name_of(local_type)
}

/// app 消息自己的 `<type>` 在表中的那一行；表中没有这个 `<type>` 时，
/// 取 [`app_message_kind_in`] 判出的种类的那一行，与聊天窗口和 `json` 导出的叫法一致（#1263）。
fn app_row(local_type: i64, x: &MsgXml<'_>) -> Option<AppType> {
    app_type(x.app_type_twice())
        .or_else(|| app_message_kind_in(x, local_type).and_then(row_of_kind))
}

/// 只按 `local_type` 求的类型名：存为 `(<type> << 32) | 49` 的 app 消息取这个 `<type>` 在表中的名称，
/// 表中没有时与存为 49 的一样，为「链接消息」（#1263）。
fn message_type_name_of(local_type: i64) -> &'static str {
    if local_type & 0xFFFF_FFFF == 49 {
        return row_kept_in(local_type).map_or("链接消息", |row| row.name);
    }
    match local_type {
        1 => "文本消息",
        3 => "图片消息",
        34 => "语音消息",
        42 => "名片消息",
        43 => "视频消息",
        47 => "动画表情",
        48 => "位置消息",
        50 => "通话消息",
        t if is_system_type(t) => "系统消息",
        _ => "其他消息",
    }
}

/// WeClone 导出的消息类型：文本、图片、表情、视频、语音和位置按 `local_type`，`<type>` 为 6 的 app 消息为
/// `file`，其余为 `text`。
pub fn weclone_type_name(local_type: i64, content: &str) -> &'static str {
    match local_type {
        1 => return "text",
        3 => return "image",
        47 => return "sticker",
        43 => return "video",
        34 => return "voice",
        48 => return "location",
        _ => {}
    }
    let normalized = normalize_app_message_content(content);
    if (local_type == 49 || normalized.contains("<appmsg") || normalized.contains("<msg>"))
        && extract_app_message_type(&normalized) == "6"
    {
        return "file";
    }
    "text"
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// 类型表和 app 消息类型表中的类型、判得出种类的 app 消息、系统消息，以及既没有内容也没有保存 `<type>` 的
    /// app 消息都认得；其余按没有认出来的是什么区分（#1532）。
    #[test]
    fn a_message_is_unlisted_by_what_is_not_known_of_it() {
        let app = |inner: &str| format!("<msg><appmsg><title>T</title>{inner}</appmsg></msg>");
        let known: [(i64, String); 17] = [
            (1, "hello".into()),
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
                unlisted_in(*local_type, &MsgXml::new(content)),
                None,
                "{local_type}: {content}"
            );
        }
        // 标题里写的类型不是消息的类型
        let spoofed = "<msg><appmsg><title>&lt;type&gt;138001&lt;/type&gt;</title></appmsg></msg>";
        let unlisted: [(i64, String, Unlisted); 12] = [
            ((57 << 32) | 49, "words".into(), Unlisted::Xml),
            ((5 << 32) | 49, "words".into(), Unlisted::Xml),
            (12345, String::new(), Unlisted::LocalType),
            (12345, "words".into(), Unlisted::LocalType),
            (12345, app("<type>999</type>"), Unlisted::LocalType),
            ((7 << 32) | 3, "words".into(), Unlisted::LocalType),
            (49, app("<type>999</type>"), Unlisted::AppType(999)),
            ((999 << 32) | 49, String::new(), Unlisted::AppType(999)),
            ((998 << 32) | 49, "words".into(), Unlisted::AppType(998)),
            (49, app(""), Unlisted::Xml),
            (49, spoofed.into(), Unlisted::Xml),
            (3, "words".into(), Unlisted::Xml),
        ];
        for (local_type, content, want) in &unlisted {
            assert_eq!(
                unlisted_in(*local_type, &MsgXml::new(content)),
                Some(*want),
                "{local_type}: {content}"
            );
        }
    }

    /// 性质测试用的 app 消息中能判出种类的元素，以及别的元素。
    const WORDS: &[&str] = &[
        "<title>t</title>",
        "<finderUsername>v2_x</finderUsername>",
        "<musicurl>https://m</musicurl>",
        "<nativeurl>wxpay://c2cbizmessagehandler/hongbao/x</nativeurl>",
        "<refermsg><type>6</type><content>hi</content></refermsg>",
        "<location label=\"L\"/>",
        "<url>https://a</url>",
        "&lt;b&gt;",
    ];

    /// 性质测试用的不是 app 消息的内容的片段。没有 `<type>`、`<appmsg` 和 `<refermsg>`：
    /// 有它们的文字、图片等还会按 app 消息归类（#1549、#1553）。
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

    /// 一条消息的类型名和类型码。
    fn read(local_type: i64, content: &str) -> (&'static str, i64) {
        let x = MsgXml::new(content);
        (
            message_type_name_in(local_type, &x),
            convert_message_type_in(local_type, &x),
        )
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意 app 消息的类型名和类型码取自类型表的同一行：它自己的 `<type>` 的那一行，表中没有时取它的种类的那一行，
        /// 再没有时是链接；不论存为 49 还是 `(<type> << 32) | 49`，也不论整条消息有没有转义。
        #[test]
        fn any_app_message_is_named_and_coded_by_one_row(
            ty in proptest::prop_oneof![1..100_i64, 1990..2010_i64],
            words in proptest::sample::subsequence(WORDS, 0..=4),
            before in proptest::bool::ANY,
            kept in proptest::bool::ANY,
            escaped in proptest::bool::ANY,
        ) {
            let own = format!("<type>{ty}</type>");
            let words = words.concat();
            let body = if before { format!("{own}{words}") } else { format!("{words}{own}") };
            let mut xml = format!("<msg><appmsg>{body}</appmsg></msg>");
            if escaped {
                xml = crate::message::xml::samples::Form::Named.write(&xml);
            }
            let local_type = if kept { (ty << 32) | 49 } else { 49 };
            let row = app_type(&ty.to_string()).or_else(|| {
                crate::message::appmsg::app_message_kind(&xml, local_type).and_then(row_of_kind)
            });
            let want = row.map_or(("链接消息", 7), |row| (row.name, row.chatlab));
            proptest::prop_assert_eq!(read(local_type, &xml), want, "{} as {}", xml, local_type);
        }

        /// 任意不是 app 消息的内容，类型名和类型码只由 `local_type` 决定，与内容为空时相同，两者说的是同一种消息；
        /// 带 `<sysmsg>` 的和类型为系统消息的是系统消息。
        #[test]
        fn any_other_message_is_named_and_coded_by_its_local_type(
            base in proptest::prop_oneof![
                proptest::sample::select(&[1_i64, 3, 34, 42, 43, 47, 48, 50, 10000, 10002, 0, 2, 66][..]),
                0..20_000_i64,
            ],
            high in proptest::prop_oneof![
                3 => proptest::strategy::Just(0_i64),
                1 => 0..3000_i64,
            ],
            content in proptest::collection::vec(proptest::sample::select(PLAIN), 0..8),
            system in proptest::bool::ANY,
        ) {
            proptest::prop_assume!(base != 49);
            const ROWS: [(i64, &str, i64); 8] = [
                (1, "文本消息", 0),
                (3, "图片消息", 1),
                (34, "语音消息", 2),
                (42, "名片消息", 27),
                (43, "视频消息", 3),
                (47, "动画表情", 5),
                (48, "位置消息", 8),
                (50, "通话消息", 23),
            ];
            let local_type = (high << 32) | base;
            let want = if matches!(base, 10000 | 10002) {
                ("系统消息", 80)
            } else {
                ROWS.iter()
                    .find(|row| row.0 == local_type)
                    .map_or(("其他消息", 99), |row| (row.1, row.2))
            };
            proptest::prop_assert_eq!(read(local_type, ""), want);
            let content = content.concat();
            proptest::prop_assert_eq!(read(local_type, &content), want, "{}", content);
            // 图片等可以是回复，被引用的消息的 `<type>` 不是它的
            if crate::message::appmsg::is_non_app_type(local_type) {
                let reply = format!("{content}<refermsg><type>6</type><content>hi</content></refermsg>");
                proptest::prop_assert_eq!(read(local_type, &reply), want, "{}", reply);
            }
            if system {
                let content = format!("wxid_a:\n<sysmsg type=\"x\">{content}</sysmsg>");
                proptest::prop_assert_eq!(read(local_type, &content), ("系统消息", 80), "{}", content);
            }
        }

        /// 任意消息在 WeClone 导出中的类型：图片、语音等只由 `local_type` 决定；
        /// 其余的只有 `<type>` 为 6 的 app 消息是文件，别的都是文字。
        #[test]
        fn any_message_is_a_weclone_file_only_by_its_own_type(
            local_type in proptest::sample::select(&[1_i64, 3, 34, 42, 43, 47, 48, 49, 50, 10000, (6 << 32) | 49][..]),
            ty in proptest::sample::select(&["6", "5", "57", "", "66"][..]),
            quoted in proptest::bool::ANY,
        ) {
            let refer = if quoted { "<refermsg><type>6</type></refermsg>" } else { "" };
            let xml = format!("<msg><appmsg>{refer}<type>{ty}</type></appmsg></msg>");
            let want = match local_type {
                1 => "text",
                3 => "image",
                34 => "voice",
                43 => "video",
                47 => "sticker",
                48 => "location",
                _ if ty == "6" => "file",
                _ => "text",
            };
            proptest::prop_assert_eq!(weclone_type_name(local_type, &xml), want);
            let escaped = crate::message::xml::samples::Form::Named.write(&xml);
            proptest::prop_assert_eq!(weclone_type_name(local_type, &escaped), want);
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
