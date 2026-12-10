//! 图片、视频、文件和位置：文件名、MD5，以及它们的 XML 中的信息。
//!
//! 参数 `own` 都是消息自己的 XML（[`MsgXml::own`]）：它引用的消息也可能是图片、视频等（#1627）。

use super::emoji::{normalize_md5, percent_decode};
use super::xml::{
    extract_xml_attribute, extract_xml_value, last_hex_token, rx, strip_cdata, xml_attr_or_text,
    xml_text, MsgXml,
};
use crate::sns::parse_float;

/// 从 `<imgname>`、CDN 地址这类值中取出图片 `.dat` 文件名的十六进制部分（小写）：先找 `<hex>[.t].dat`；
/// 没有时去掉查询串、目录和扩展名，在 `_` 前面的部分中取 16～64 位的十六进制。取不出时为 `None`。
pub(super) fn normalize_image_dat_name_token(value: &str) -> Option<String> {
    let mut text = value.trim().to_string();
    if text.is_empty() {
        return None;
    }
    text = text.replace("&amp;", "&");
    text = percent_decode(&text);
    if let Some(name) = hex_dat_name(&text) {
        return Some(name);
    }
    let no_query = text.split(['?', '#']).next().unwrap_or("").to_string();
    let base = rx(r"^.*[\\/]").replace(&no_query, "").to_string();
    // 下面的正则要有 `.dat` 才能匹配；只有这几个字母的 ASCII 大小写折叠成它们，所以先按 ASCII 查一遍不会漏掉
    let base = if crate::xml::find_ci(&base, 0, ".dat").is_some() {
        rx(r"(?i)\.(?:t\.)?dat$").replace(&base, "").to_string()
    } else {
        base
    };
    let base = base.trim().to_string();
    if base.is_empty() {
        return None;
    }
    let cdn_token = if base.contains('_') {
        base.split('_').next().unwrap_or("").to_string()
    } else {
        base
    };
    // 相当于 `^[a-fA-F0-9]{16,64}$`
    if (16..=64).contains(&cdn_token.len()) && cdn_token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(cdn_token.to_lowercase());
    }
    if let Some(t) = last_hex_token(&cdn_token, 32, 32) {
        return Some(t.to_lowercase());
    }
    last_hex_token(&cdn_token, 16, 64).map(|t| t.to_lowercase())
}

/// 图片消息的 XML 中 `.dat` 文件的名字：取元素 `<imgname>`、`<cdnmidimgurl>`、`<cdnthumburl>` 和 `<img>`
/// 的同名属性中第一个不为空的，再按 [`normalize_image_dat_name_token`] 取出。
pub(crate) fn extract_image_dat_name(own: &str) -> Option<String> {
    if own.is_empty() {
        return None;
    }
    let candidates = [
        extract_xml_value(own, "imgname"),
        extract_xml_value(own, "cdnmidimgurl"),
        extract_xml_value(own, "cdnthumburl"),
        extract_xml_attribute(own, "img", "imgname"),
        extract_xml_attribute(own, "img", "cdnmidimgurl"),
        extract_xml_attribute(own, "img", "cdnthumburl"),
    ];
    let pick = candidates
        .into_iter()
        .find(|c| !c.is_empty())
        .unwrap_or_default();
    normalize_image_dat_name_token(&pick)
}

/// 行的 `packed_info` 中图片 `.dat` 文件的名字（小写）：把其中可打印的字节当作文字，取 `<hex>[.t].dat` 的名字，
/// 没有时取第一段至少 16 位的十六进制数字。
pub(crate) fn dat_name_in_packed_info(bytes: &[u8]) -> Option<String> {
    let text: String = bytes
        .iter()
        .map(|b| {
            if (0x20..=0x7e).contains(b) {
                *b as char
            } else {
                ' '
            }
        })
        .collect();
    if let Some(name) = hex_dat_name(&text) {
        return Some(name);
    }
    // 相当于 `([0-9a-fA-F]{16,})`：第一段至少 16 位的十六进制数字
    let h = text.as_bytes();
    let mut i = 0;
    while i < h.len() {
        let run = h[i..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
        if run >= 16 {
            return Some(text[i..i + run].to_lowercase());
        }
        i += run.max(1);
    }
    None
}

/// `(?i)([0-9a-fA-F]{8,})(?:\.t)?\.dat`：`text` 中 `.dat` 文件名的十六进制部分，转成小写。
fn hex_dat_name(text: &str) -> Option<String> {
    // 正则要有 `.dat` 才能匹配；只有这几个字母的 ASCII 大小写折叠成它们，所以先按 ASCII 查一遍不会漏掉
    crate::xml::find_ci(text, 0, ".dat")?;
    rx(r"(?i)([0-9a-fA-F]{8,})(?:\.t)?\.dat")
        .captures(text)
        .map(|c| c[1].to_lowercase())
}

/// `<tag>` 的属性 `names` 中第一个是 MD5 的（[`normalize_md5`]，按完整的属性名读）；都不是时为 `None`。
fn md5_attribute(own: &str, tag: &str, names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(|name| crate::xml::exact_attribute(own, tag, name))
        .find_map(normalize_md5)
}

/// 第一个是 MD5（[`normalize_md5`]）的 `<name>` 元素；都不是时为 `None`。
fn md5_element(own: &str, name: &str) -> Option<String> {
    crate::xml::tag_inners(own, name).find_map(|inner| normalize_md5(&strip_cdata(inner)))
}

/// 图片消息的 MD5（32 位十六进制，小写）：`<img>` 的 `md5` 属性，没有时取 `<md5>` 元素。
/// 聊天窗口、导出和查找文件都用它（#1626）。
pub(crate) fn image_md5(own: &str) -> Option<String> {
    md5_attribute(own, "img", &["md5"]).or_else(|| md5_element(own, "md5"))
}

/// 视频消息的 MD5（32 位十六进制，小写）：`<videomsg>` 的 `md5` 属性，没有时（自己发的视频）取 `rawmd5` 属性，
/// 再没有时取 `<md5>` 元素。聊天窗口、导出和查找文件都用它（#1626）。
pub(crate) fn video_md5(own: &str) -> Option<String> {
    md5_attribute(own, "videomsg", &["md5", "rawmd5"]).or_else(|| md5_element(own, "md5"))
}

/// app 消息带的文件的 MD5（32 位十六进制，小写）：`<md5>` 元素，没有时取 `<filemd5>`，再没有时取
/// `<appattach>` 的同名属性。别的 32 位十六进制（密钥、地址、缩略图的 MD5 等）不是它。
/// 聊天窗口、导出和查找文件都用它（#1638）。
pub(crate) fn file_md5(own: &str) -> Option<String> {
    md5_element(own, "md5")
        .or_else(|| md5_element(own, "filemd5"))
        .or_else(|| md5_attribute(own, "appattach", &["md5", "filemd5"]))
}

/// 图片消息的 `<img>` 中写的大小（字节）：属性 `length` 是图片的，`hdlength` 是高清原图的；
/// 没有或不是正整数时为 `None`。
pub(crate) fn written_size(own: &str, attribute: &str) -> Option<u64> {
    let bytes = crate::xml::exact_attribute(own, "img", attribute)?;
    bytes.parse().ok().filter(|n| *n > 0)
}

/// 语音消息的时长（秒）：`<voicemsg>` 的 `voicelength`，单位是毫秒，四舍五入到秒，不到一秒的算一秒；
/// 没有或不是正整数时为 `None`。同一个标签的 `length` 是字节数，不是时长。内容是一行文字的语音
/// （[`is_voice_line`]）取这一行的时长。聊天窗口和 HTML 导出都用它（#1587）。
pub(crate) fn voice_seconds(own: &str) -> Option<i64> {
    let ms = match crate::xml::exact_attribute(own, "voicemsg", "voicelength") {
        Some(length) => length.trim().parse().ok(),
        None => voice_line_ms(own),
    };
    let ms: i64 = ms.filter(|ms| *ms > 0)?;
    Some((ms.saturating_add(500) / 1000).max(1))
}

/// 语音的内容是否为「`[发送者:]时长:标志`」这样一行文字（[`voice_line_ms`]），而不是 XML（#1712）。
pub(crate) fn is_voice_line(own: &str) -> bool {
    voice_line_ms(own).is_some()
}

/// 内容是「`[发送者:]时长:标志`」一行文字的语音中的时长（毫秒）：发送者由 ASCII 字母、数字和 `_-@.` 组成，
/// 后面可以有换行；时长和标志都是十进制的数。不是这个样子时为 `None`。
/// #1712 的报告中，macOS 微信 4.1.8 上的一批语音是这样存放的，群里的发送者后面没有换行。
fn voice_line_ms(text: &str) -> Option<i64> {
    let mut parts = text.trim().rsplitn(3, ':').map(str::trim);
    let (flag, ms, sender) = (parts.next()?, parts.next()?, parts.next());
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'@' | b'.'))
    };
    if !number(flag) || !number(ms) || !sender.is_none_or(name) {
        return None;
    }
    ms.parse().ok()
}

/// app 消息带的文件，各字段与 [`super::ExportMsg`] 的同名字段相同。
pub(super) struct FileMeta {
    pub xml_type: Option<String>,
    pub file_name: Option<String>,
    pub file_size: Option<i64>,
    pub file_ext: Option<String>,
    pub file_md5: Option<String>,
}

/// 从 app 消息的 [`MsgXml`] 中读出它带的文件（[`FileMeta`]）；不像 app 消息或没有 `<type>` 时为 `None`。
pub(super) fn extract_file_app_message_meta_in(x: &MsgXml<'_>) -> Option<FileMeta> {
    let own = x.own();
    if own.is_empty() || (!own.contains("<appmsg") && !own.contains("<msg>")) {
        return None;
    }
    let xml_type = x.app_type_twice().to_string();
    if xml_type.is_empty() {
        return None;
    }
    let first = |keys: &[&str]| {
        keys.iter()
            .map(|k| xml_text(own, k))
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let raw_name = first(&["filename", "title"]);
    let raw_ext = xml_text(own, "fileext");
    let raw_size = first(&["totallen", "datasize", "filesize"]);
    let size = raw_size.trim().parse::<i64>().ok().filter(|n| *n > 0);
    // `xml_text` 已经解码过实体（#1199）
    let non_empty = |s: String| (!s.is_empty()).then_some(s);
    Some(FileMeta {
        xml_type: Some(xml_type),
        file_name: non_empty(raw_name),
        file_size: size,
        file_ext: non_empty(raw_ext),
        file_md5: file_md5(own),
    })
}

/// `<location>` 的坐标（纬度，经度）的原文：`x`、`y` 属性，没有时为 `latitude`、`longitude`，都没有时为空。
/// `x`、`y` 这样短的名字容易是别的属性名的结尾，所以按完整的名字读（#1557）。
fn raw_coordinates(own: &str) -> (&str, &str) {
    let first = |names: [&str; 2]| {
        names
            .into_iter()
            .filter_map(|name| crate::xml::exact_attribute(own, "location", name))
            .find(|value| !value.is_empty())
            .unwrap_or_default()
    };
    (first(["x", "latitude"]), first(["y", "longitude"]))
}

/// `<location>` 的（纬度，经度）：[`raw_coordinates`] 开头的数字（[`parse_float`]），读不出时为 `None`。
/// 聊天窗口和导出都用它（#1626）。
pub(crate) fn coordinates(own: &str) -> (Option<f64>, Option<f64>) {
    let (lat, lng) = raw_coordinates(own);
    (parse_float(lat), parse_float(lng))
}

/// `<location>` 的地点名称（`poiname`）和标签（`label`）：取属性，没有时取同名元素，都没有时为空。
/// 聊天窗口和导出都用它（#1587）。
pub(crate) fn location_names(own: &str) -> (String, String) {
    let read = |name: &str| xml_attr_or_text(own, "location", name);
    (read("poiname"), read("label"))
}

/// 位置消息的（纬度，经度，地点名称，标签）。
type LocationMeta = (Option<f64>, Option<f64>, Option<String>, Option<String>);

/// 位置消息（`local_type` 48）的坐标（[`coordinates`]）、地点名称和标签（[`location_names`]）；
/// 四项都没有时为 `None`。
pub(super) fn extract_location_meta(own: &str, local_type: i64) -> Option<LocationMeta> {
    if own.is_empty() || local_type != 48 {
        return None;
    }
    let (lat, lng) = coordinates(own);
    let (poiname, label) = location_names(own);
    let poi = if poiname.is_empty() {
        None
    } else {
        Some(poiname)
    };
    let lab = if label.is_empty() { None } else { Some(label) };
    if lat.is_none() && lng.is_none() && poi.is_none() && lab.is_none() {
        return None;
    }
    Some((lat, lng, poi, lab))
}

/// 位置消息的文字 `[位置] <地点名称> <标签> (<纬度>,<经度>)`：没有的部分不写，标签与地点名称相同时只写一次；
/// 都没有时为 `[位置]`。
pub(super) fn location_text(own: &str) -> String {
    let (poiname, label) = location_names(own);
    let (lat, lng) = raw_coordinates(own);
    let mut parts: Vec<String> = Vec::new();
    if !poiname.is_empty() {
        parts.push(poiname.clone());
    }
    if !label.is_empty() && label != poiname {
        parts.push(label);
    }
    if !lat.is_empty() && !lng.is_empty() {
        parts.push(format!("({lat},{lng})"));
    }
    if parts.is_empty() {
        "[位置]".into()
    } else {
        format!("[位置] {}", parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use proptest::strategy::{BoxedStrategy, Strategy};

    use super::*;
    use crate::message::parse_message_content;
    use crate::message::xml::samples;

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意位置的坐标、地点名称和标签，不论怎样写，读出的都是原来的；文字依次写出它们，
        /// 标签与地点名称相同时只写一次。名字以它们结尾的其他属性、值里写着的属性都不算（#1587）。
        #[test]
        fn any_location_reads_back(
            at in proptest::option::of((-90.0..90.0_f64, -180.0..180.0_f64)),
            poi in samples::text(),
            label in proptest::option::of(samples::text()),
            form in samples::attribute_form(),
            (said, attrs) in samples::attributes(vec![
                ("poiname", samples::attribute_text()),
                ("label", samples::attribute_text()),
                ("frompoiname", samples::attribute_text()),
                ("sublabel", samples::attribute_text()),
                ("max", samples::attribute_text()),
            ]),
            elements in proptest::bool::ANY,
        ) {
            let point = at.map_or(String::new(), |(x, y)| format!(" x=\"{x}\" y=\"{y}\""));
            let (poi, label, xml) = if elements {
                let label = label.unwrap_or_else(|| poi.clone());
                let (poi_xml, label_xml) = (form.write(&poi), form.write(&label));
                let xml = format!(
                    "<msg><location{point}/><poiname>{poi_xml}</poiname><label>{label_xml}</label></msg>"
                );
                (poi, label, xml)
            } else {
                let xml = format!("<msg><location{attrs}{point}/></msg>");
                (said["poiname"].clone(), said["label"].clone(), xml)
            };
            let some = |t: &str| (!t.is_empty()).then(|| t.to_string());
            let got = extract_location_meta(&xml, 48).unwrap_or_default();
            proptest::prop_assert_eq!(
                got,
                (at.map(|p| p.0), at.map(|p| p.1), some(&poi), some(&label)),
                "{}", xml
            );
            proptest::prop_assert!(extract_location_meta(&xml, 49).is_none());
            let mut want = "[位置]".to_string();
            for part in [some(&poi), some(&label).filter(|l| *l != poi), at.map(|(x, y)| format!("({x},{y})"))] {
                want.extend(part.map(|p| format!(" {p}")));
            }
            proptest::prop_assert_eq!(parse_message_content(&xml, 48, None, None, None), Some(want), "{}", xml);
        }

        /// 任意文件消息的文件名、大小、扩展名和 MD5，不论怎样写、整条有没有转义，读出的都是原来的；
        /// 大小不是正数、MD5 不是 32 位十六进制时没有这一项。
        #[test]
        fn any_file_reads_back(
            name in samples::text(),
            form in samples::form(),
            size in proptest::prop_oneof![-2..3_i64, 0..i64::MAX],
            ext in "[a-z0-9]{0,4}",
            md5 in "([0-9a-fA-F]{32})?",
            escaped in proptest::bool::ANY,
        ) {
            let name = name.replace("]]", "] ]");
            let mut xml = format!(
                "<msg><appmsg><title>{}</title><type>6</type><appattach><totallen>{size}</totallen>\
                 <fileext>{ext}</fileext></appattach><md5>{md5}</md5></appmsg></msg>",
                form.write(&name)
            );
            if escaped {
                xml = samples::Form::Named.write(&xml);
            }
            let some = |t: &str| (!t.is_empty()).then(|| t.to_string());
            let meta = extract_file_app_message_meta_in(&MsgXml::new(&xml)).unwrap();
            proptest::prop_assert_eq!(meta.xml_type.as_deref(), Some("6"));
            proptest::prop_assert_eq!(meta.file_name, some(&name));
            proptest::prop_assert_eq!(meta.file_size, Some(size).filter(|n| *n > 0));
            proptest::prop_assert_eq!(meta.file_ext, some(&ext));
            proptest::prop_assert_eq!(meta.file_md5, some(&md5.to_lowercase()));
        }

        /// 任意语音的时长只取 `voicelength`（毫秒），不论各属性按什么顺序、怎样写：
        /// 名字以它结尾或开头的其他属性都不算（#1587）。
        #[test]
        fn any_voice_length_reads_back(
            (said, attrs) in samples::attributes(vec![
                ("voicelength", number()),
                ("length", number()),
                ("time", number()),
                ("createtime", number()),
                ("playlength", number()),
                ("xvoicelength", number()),
                ("voicelengthms", number()),
                ("clientmsgid", samples::attribute_text()),
            ]),
        ) {
            let xml = format!("<msg><voicemsg{attrs}/></msg>");
            let ms: i64 = said["voicelength"].parse().unwrap();
            proptest::prop_assert_eq!(voice_seconds(&xml), Some(((ms + 500) / 1000).max(1)), "{}", xml);
        }

        /// `packed_info` 的任意位置上的图片文件名都读得出（小写），不论前后是什么字节、带不带 `_t` 一类的扩展名；
        /// 没有文件名时取第一段至少 16 位的十六进制数字。
        #[test]
        fn any_packed_info_gives_the_name_in_it(
            before in proptest::collection::vec(proptest::num::u8::ANY, 0..24),
            name in "[0-9a-fA-F]{16,40}",
            ending in proptest::sample::select(&[".dat", ".t.dat", ".DAT", ""][..]),
            after in proptest::collection::vec(proptest::num::u8::ANY, 0..24),
        ) {
            // 前面的字节里没有别的名字，两端也不与这个名字连成一段
            let before: Vec<u8> = before.into_iter().filter(|b| !b.is_ascii_hexdigit()).collect();
            let after: Vec<u8> = after.into_iter().filter(|b| !b.is_ascii_hexdigit()).collect();
            let bytes = [&before[..], b"\x12\x20", name.as_bytes(), ending.as_bytes(), b"\x1a", &after].concat();
            proptest::prop_assert_eq!(dat_name_in_packed_info(&bytes), Some(name.to_lowercase()));
        }

        /// 任意图片文件名，不论写成什么（带目录、查询串、扩展名，或者转义过的地址），取出的都是其中的十六进制，
        /// 取出的再取一次不变。
        #[test]
        fn any_image_name_is_taken_once_for_all(
            dir in proptest::sample::select(&["", "a/b/", "c:\\x\\", "http://h/p/", "%2Fq%2F"][..]),
            name in "[0-9a-fA-F]{16,64}",
            ending in proptest::sample::select(&[".dat", ".t.dat", "", "_t", "_h.jpg", "?a=1&amp;b=2", "#x"][..]),
        ) {
            let want = Some(name.to_lowercase());
            proptest::prop_assert_eq!(&normalize_image_dat_name_token(&format!("{dir}{name}{ending}")), &want);
            proptest::prop_assert_eq!(normalize_image_dat_name_token(&name.to_lowercase()), want);
        }
    }

    /// 坐标按完整的属性名读：名字以 `x`、`y` 结尾的其他属性不算（#1557）。
    #[test]
    fn coordinates_are_read_by_whole_attribute_names() {
        for xml in [
            r#"<msg><location x="31.2" y="121.4" label="Bund" max="9" poicategory="8"/></msg>"#,
            r#"<msg><location max="9" poicategory="8" label="Bund" y="121.4" x="31.2"/></msg>"#,
            r#"<msg><location latitude="31.2" longitude="121.4" label="Bund" max="9" poicategory="8"/></msg>"#,
        ] {
            assert_eq!(
                extract_location_meta(xml, 48),
                Some((Some(31.2), Some(121.4), None, Some("Bund".into()))),
                "{xml}"
            );
            assert_eq!(location_text(xml), "[位置] Bund (31.2,121.4)", "{xml}");
        }
        let nowhere = r#"<msg><location label="Bund" max="9" poicategory="8"/></msg>"#;
        assert_eq!(
            extract_location_meta(nowhere, 48),
            Some((None, None, None, Some("Bund".into())))
        );
        assert_eq!(location_text(nowhere), "[位置] Bund");
    }

    /// 任意正整数，写成文字。
    fn number() -> BoxedStrategy<String> {
        (1..6_000_000_u64).prop_map(|n| n.to_string()).boxed()
    }

    /// 导出的消息只为语音读转出的文字：其他种类的行带着同样的字节也不读，高 32 位不为 0 的是不认识的类型。
    #[test]
    fn only_a_voice_carries_its_transcript_into_the_export() {
        let export = |local_type, packed_info: Option<Vec<u8>>| {
            let row = weflow_native::msg_row::MsgRow {
                local_type,
                content: "<msg><voicemsg voicelength=\"1000\"/></msg>".into(),
                packed_info,
                ..weflow_native::msg_row::MsgRow::default()
            };
            crate::message::export_msg_of(row, "wxid_bob", &"wxid_me".into()).voice_transcript
        };
        let packed = weflow_native::fixture::voice_packed_info("明天见");
        assert_eq!(export(34, Some(packed.clone())).as_deref(), Some("明天见"));
        assert_eq!(export(34, Some(vec![0x08, 0x01])), None);
        assert_eq!(export(34, None), None);
        for other in [1, 3, 43, 49, (7 << 32) | 34] {
            assert_eq!(export(other, Some(packed.clone())), None, "{other}");
        }
    }

    /// 内容不是 XML、而是「`[发送者:]时长:标志`」一行文字的语音（#1712）：时长是第一个数，单位是毫秒，与 `voicelength`
    /// 一样换算成秒；发送者不论是不是 `wxid_` 开头、后面有没有换行都可以有。不是这个样子的文字没有时长，
    /// 也仍是读不出的语音。
    #[test]
    fn a_voice_written_as_a_line_lasts_its_first_number_in_milliseconds() {
        use crate::message::kind::{unlisted_in, Unlisted};
        for (content, want) in [
            ("3240:0", Some(3)),
            ("3240:0\n", Some(3)),
            ("wxid_bob:3240:0", Some(3)),
            ("wxid_bob:\n60000:1\n", Some(60)),
            ("bob-x1:820:0", Some(1)),
            ("a_b:1500:0", Some(2)),
            ("abc@openim:2000:0", Some(2)),
        ] {
            assert_eq!(
                voice_seconds(MsgXml::new(content).own()),
                want,
                "{content:?}"
            );
            assert_eq!(unlisted_in(34, &MsgXml::new(content)), None, "{content:?}");
        }
        // 样子对，时长为 0：认得，没有时长
        assert_eq!(voice_seconds(MsgXml::new("0:0").own()), None);
        assert_eq!(unlisted_in(34, &MsgXml::new("0:0")), None);
        for content in [
            "3240",
            "3240:",
            ":3240:0",
            "3240:0:1:2",
            "bob x:3240:0",
            "bob:3240:a",
            "bob:-3:0",
            "[语音] 3240:0",
            "hello",
        ] {
            assert_eq!(
                voice_seconds(MsgXml::new(content).own()),
                None,
                "{content:?}"
            );
            assert_eq!(
                unlisted_in(34, &MsgXml::new(content)),
                Some(Unlisted::Xml),
                "{content:?}"
            );
        }
        // 只认语音：别的类型写成这样的文字不算
        assert_eq!(unlisted_in(3, &MsgXml::new("3240:0")), Some(Unlisted::Xml));
    }

    /// 语音的时长是 `<voicemsg>` 的 `voicelength`（毫秒），四舍五入到秒，不到一秒的算一秒；
    /// 字节数、时间等别的属性不算，没有 `voicelength` 时没有时长（#1587）。
    #[test]
    fn a_voice_lasts_its_voicelength_in_milliseconds() {
        for (xml, want) in [
            (
                r#"<msg><voicemsg length="5120" voicelength="3400"/></msg>"#,
                Some(3),
            ),
            (
                r#"<msg><voicemsg createtime="1700000000" voicelength="3500"/></msg>"#,
                Some(4),
            ),
            (
                r"<msg><voicemsg voicelength = '60000' length='99999'/></msg>",
                Some(60),
            ),
            // 一秒左右和不到一秒的
            (r#"<msg><voicemsg voicelength="1000"/></msg>"#, Some(1)),
            (r#"<msg><voicemsg voicelength="820"/></msg>"#, Some(1)),
            (r#"<msg><voicemsg voicelength="300"/></msg>"#, Some(1)),
            (
                r#"<msg><voicemsg voicelength="0" length="5120"/></msg>"#,
                None,
            ),
            (r#"<msg><voicemsg voicelength="-1"/></msg>"#, None),
            (
                r#"<msg><voicemsg voicelength="" length="5120"/></msg>"#,
                None,
            ),
            (
                r#"<msg><voicemsg length="5120" createtime="9"/></msg>"#,
                None,
            ),
            (r#"<msg voicelength="3400"><voicemsg/></msg>"#, None),
            ("", None),
        ] {
            assert_eq!(voice_seconds(xml), want, "{xml}");
            let escaped = samples::Form::Named.write(xml);
            assert_eq!(
                voice_seconds(MsgXml::new(&escaped).own()),
                want,
                "{escaped}"
            );
        }
    }

    /// 图片的大小按完整的属性名读自己的 `<img>`，没有或不是正整数时没有（#1627）。
    #[test]
    fn an_image_s_size_is_its_own() {
        for (xml, normal, hd) in [
            (
                r#"<msg><img cdnthumblength="3" length="10" hdlength='20'/></msg>"#,
                Some(10),
                Some(20),
            ),
            (r#"<msg><img length="0" hdlength=""/></msg>"#, None, None),
            (
                r#"<msg><videomsg length="7"/><img md5="x"/></msg>"#,
                None,
                None,
            ),
        ] {
            assert_eq!(written_size(xml, "length"), normal, "{xml}");
            assert_eq!(written_size(xml, "hdlength"), hd, "{xml}");
        }
    }

    /// 文件的 MD5 按完整的属性名读：缩略图的 `cdnthumbmd5` 不算（#1557）。
    #[test]
    fn the_file_md5_is_read_by_its_whole_attribute_name() {
        let (file, thumb) = ("a".repeat(32), "b".repeat(32));
        for attrs in [
            format!(r#"md5="{file}" cdnthumbmd5="{thumb}""#),
            format!(r#"cdnthumbmd5="{thumb}" md5="{file}""#),
        ] {
            let xml = format!(
                "<msg><appmsg><title>f.pdf</title><type>6</type><appattach {attrs}/></appmsg></msg>"
            );
            let meta = extract_file_app_message_meta_in(&MsgXml::new(&xml)).unwrap();
            assert_eq!(meta.file_md5.as_deref(), Some(file.as_str()), "{xml}");
        }
    }

    /// 文件的 MD5 只取写明是它的：密钥、地址和缩略图等的 32 位十六进制不算，聊天窗口和导出相同（#1638）。
    #[test]
    fn the_file_md5_is_not_another_hex_number() {
        let (file, other) = ("0a".repeat(16), "1B".repeat(16));
        let md5s = |app: &str| {
            let xml =
                format!("<msg><appmsg><title>f.pdf</title><type>6</type>{app}</appmsg></msg>");
            let row = weflow_native::msg_row::MsgRow {
                local_type: 49,
                content: xml,
                ..Default::default()
            };
            let window =
                crate::chat_msg::map_msg_rows(vec![row.clone()], "wxid_bob", &"wxid_me".into())
                    .remove(0);
            let export = crate::message::export_msg_of(row, "wxid_bob", &"wxid_me".into());
            (window.file_md5().map(str::to_string), export.file_md5)
        };
        for app in [
            format!("<appattach><aeskey>{other}</aeskey></appattach><md5></md5>"),
            format!("<appattach><attachid>@cdn_{other}_1</attachid></appattach><md5/>"),
            format!("<appattach><cdnattachurl>{other}{other}</cdnattachurl></appattach>"),
            format!("<appattach><cdnthumbmd5>{other}</cdnthumbmd5></appattach>"),
            format!("<appattach cdnthumbmd5=\"{other}\"/>"),
            format!("<appattach><emoticonmd5>{other}</emoticonmd5></appattach>"),
            format!("<thumburl>https://a.example/{other}</thumburl>"),
            "<md5>abc</md5>".into(),
        ] {
            assert_eq!(md5s(&app), (None, None), "{app}");
        }
        for written in [
            format!("<md5>{file}</md5>"),
            format!("<md5><![CDATA[{}]]></md5>", file.to_uppercase()),
            format!("<md5/><filemd5>{file}</filemd5>"),
            format!("<md5></md5><appattach md5=\"{file}\"/>"),
            format!("<appattach filemd5='{file}'/>"),
        ] {
            let app = format!("<appattach><aeskey>{other}</aeskey></appattach>{written}");
            assert_eq!(
                md5s(&app),
                (Some(file.clone()), Some(file.clone())),
                "{app}"
            );
        }
    }
}
