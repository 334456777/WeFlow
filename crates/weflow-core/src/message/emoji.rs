//! 表情：地址、MD5 和描述，以及地址的百分号解码。

use super::xml::{extract_xml_value, rx, xml_attr_or_text, MsgXml};

/// 去掉首尾空白、转成小写的 32 位十六进制 MD5；不是时为 `None`。
pub(super) fn normalize_md5(value: &str) -> Option<String> {
    let md5 = value.trim().to_lowercase();
    if md5.len() == 32 && md5.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(md5)
    } else {
        None
    }
}

/// 找 MD5 的最后退路：优先取 `emoji`、`sticker`、`md5` 这几个词后面不远处的 32 位十六进制（取最靠前的词），
/// 没有时取全文中第一段连续的 32 位十六进制。
pub(super) fn extract_loose_hex_md5(content: &str) -> Option<String> {
    // 下面两个模式都以连续的 32 位十六进制结尾：没有这样一段时两者都不匹配，用到这条退路的消息多数如此，
    // 扫一遍字节就能确定，不必逐个关键词搜索
    let first = first_hex32(content)?;
    // 相当于 `(?i)(?:emoji|sticker|md5)[^a-fA-F0-9]{0,32}([a-fA-F0-9]{32})`：取后面有 MD5 的最靠前的关键词
    let keyed = ["emoji", "sticker", "md5"]
        .into_iter()
        .filter_map(|key| {
            crate::xml::find_all_ci(content, 0, key)
                .find_map(|p| hex32_after_gap(content, p + key.len()).map(|hex| (p, hex)))
        })
        .min_by_key(|(p, _)| *p);
    if let Some((_, hex)) = keyed {
        return normalize_md5(hex);
    }
    normalize_md5(first)
}

/// `h` 从 `i` 开始是否有 `n` 位十六进制数字。
fn hex_at(h: &[u8], i: usize, n: usize) -> bool {
    h.get(i..i + n)
        .is_some_and(|w| w.iter().all(u8::is_ascii_hexdigit))
}

/// 从 `i` 开始匹配 `[^a-fA-F0-9]{0,32}([a-fA-F0-9]{32})`，返回其中的 32 位十六进制。
fn hex32_after_gap(s: &str, i: usize) -> Option<&str> {
    let (_, (offset, _)) = s[i..]
        .char_indices()
        .enumerate()
        .take(33)
        .find(|(_, (_, c))| c.is_ascii_hexdigit())?;
    let start = i + offset;
    hex_at(s.as_bytes(), start, 32).then(|| &s[start..start + 32])
}

/// `([a-fA-F0-9]{32})`：第一段连续的 32 位十六进制数字。
///
/// 连续 32 位的一段必定覆盖两个相邻的 16 的倍数位置，所以只看这些位置上的字节，直到相邻的两个都是十六进制数字，
/// 再量出它们所在的一段有多长。下一对位置从这一段之后开始看，所以第一个够长的一段就是文中的第一段。
fn first_hex32(s: &str) -> Option<&str> {
    const STEP: usize = 16;
    let h = s.as_bytes();
    let hex = |i: usize| h.get(i).is_some_and(u8::is_ascii_hexdigit);
    let mut at = 0;
    while at + STEP < h.len() {
        if !(hex(at) && hex(at + STEP)) {
            at += STEP;
            continue;
        }
        let start = (0..at).rev().take_while(|&i| hex(i)).last().unwrap_or(at);
        let end = (at..h.len()).find(|&i| !hex(i)).unwrap_or(h.len());
        if end - start >= 32 {
            return Some(&s[start..start + 32]);
        }
        // 下一对要看的位置在这一段之后
        at = end.next_multiple_of(STEP);
    }
    None
}

/// 逐个字节查找的 [`first_hex32`]，测试用它对照。
#[cfg(test)]
fn first_hex32_each(s: &str) -> Option<&str> {
    let mut run = 0;
    for (i, b) in s.bytes().enumerate() {
        run = if b.is_ascii_hexdigit() { run + 1 } else { 0 };
        if run == 32 {
            return Some(&s[i + 1 - 32..=i]);
        }
    }
    None
}

/// 表情消息自己的 XML（[`MsgXml::own`]）`own` 中的一项：`<emoji>` 的属性 `name`，没有或为空时取 `<name>` 元素；
/// 实体解码一次，去掉首尾空白。都没有时为 `None`。
fn emoji_field(own: &str, name: &str) -> Option<String> {
    let text = xml_attr_or_text(own, "emoji", name);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// 表情消息的地址（`cdnurl`），解码百分号转义；没有时为 `None`。聊天窗口、导出、表情下载和双人报告都用它（#1587）。
pub fn extract_emoji_url(content: &str) -> Option<String> {
    emoji_url(MsgXml::new(content).own())
}

/// 用表情消息自己的 XML（[`MsgXml::own`]）`own` 求 [`extract_emoji_url`]。
pub(crate) fn emoji_url(own: &str) -> Option<String> {
    emoji_field(own, "cdnurl").map(|url| percent_decode(&url))
}

/// 表情消息自己的 XML（[`MsgXml::own`]）`own` 中缩略图的地址（`thumburl`），解码百分号转义；没有时为 `None`。
pub(crate) fn emoji_thumb_url(own: &str) -> Option<String> {
    emoji_field(own, "thumburl").map(|url| percent_decode(&url))
}

/// 表情消息的 MD5（小写）：`md5` 一项；它不是 32 位十六进制时取地址（`cdnurl`）的 `m=`，再按
/// `extract_loose_hex_md5` 在消息自己的 XML 中找，写明是别的东西的不算（#1647）。仍找不到时为 `None`，
/// 这样的表情按地址下载，文件不用 MD5 命名。聊天窗口、导出、表情下载和双人报告都用它（#1587）。
pub fn extract_emoji_md5(content: &str) -> Option<String> {
    emoji_md5(MsgXml::new(content).own())
}

/// 用表情消息自己的 XML（[`MsgXml::own`]）`own` 求 [`extract_emoji_md5`]。
pub(crate) fn emoji_md5(own: &str) -> Option<String> {
    emoji_field(own, "md5")
        .and_then(|md5| normalize_md5(&md5))
        .or_else(|| md5_in_address(&emoji_url(own)?))
        .or_else(|| {
            // 没有像 MD5 的就不用去掉别的东西
            first_hex32(own)?;
            extract_loose_hex_md5(&without_other_hashes(own))
        })
}

/// 表情的地址 `url` 中的 MD5：微信在查询参数 `m` 里写着表情文件的 MD5。
fn md5_in_address(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    query
        .split('&')
        .find_map(|parameter| normalize_md5(parameter.strip_prefix("m=")?))
}

/// 去掉写明是别的东西的十六进制后的 `own`：表情的密钥、缩略图、加密后和另一种格式的文件的地址和 MD5、表情包的编号，
/// 以及地址中的文件标识。
fn without_other_hashes(own: &str) -> std::borrow::Cow<'_, str> {
    rx(
        r#"(?isx)
        \s (?:aeskey|encrypturl|externurl|externmd5|thumburl|tpurl|tpauthkey|productid) \s*=\s* (?:"[^"]*"|'[^']*')
        | <(?:aeskey|encrypturl|externurl|externmd5|thumburl|tpurl|tpauthkey|productid)> .*?
          </(?:aeskey|encrypturl|externurl|externmd5|thumburl|tpurl|tpauthkey|productid)>
        | [?&;](?:filekey|storeid|authkey)=[0-9a-f]+"#,
    )
    .replace_all(own, " ")
}

/// 解码 `s` 中的 `%XX` 转义；解码结果不是 UTF-8 时原样返回 `s`。
pub(crate) fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    String::from_utf8(percent_decode_bytes(s)).unwrap_or_else(|_| s.to_string())
}

/// 把 `%XX` 转义（两位十六进制数字）换成字节，其他内容原样保留。
pub fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Some(byte) = weflow_native::hex::byte(bytes[i + 1], bytes[i + 2]) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// 表情在导出中的文字：`[表情：<描述>]`，没有描述时为 `[表情]`。
pub fn format_emoji_semantic_text(caption: Option<&str>) -> String {
    match caption.map(str::trim).filter(|c| !c.is_empty()) {
        Some(c) => format!("[表情：{c}]"),
        None => "[表情]".into(),
    }
}

/// 以 `<type>` 为 8 的 app 消息发出的表情的 MD5（`<emoticonmd5>`），用来查表情的描述。
pub(super) fn appmsg_emoticon_md5_in(x: &MsgXml<'_>) -> Option<String> {
    // 标签按 ASCII 大小写不敏感匹配；为什么可以先在 `content` 中排除，见 `normalized_may_contain`
    crate::xml::find_ci(x.content(), 0, "emoticonmd5")?;
    if x.app_type_twice() != "8" {
        return None;
    }
    let md5 = extract_xml_value(x.own(), "emoticonmd5").to_ascii_lowercase();
    (md5.len() == 32 && md5.chars().all(|c| c.is_ascii_hexdigit())).then_some(md5)
}

#[cfg(test)]
mod tests {
    use proptest::strategy::{BoxedStrategy, Strategy};

    use super::*;
    use crate::message::xml::samples;

    /// 由长度在 32 上下的十六进制段、其他 ASCII 字符和多字节字符组成的文字：抽样查找找到的一段与逐个字节查找的相同。
    #[test]
    fn the_first_32_hex_digits_are_found_however_the_text_is_searched() {
        use rand::{rngs::StdRng, RngExt, SeedableRng};
        const OTHER: &[&str] = &["x", "<", " ", "中", "-", "g", "G", "/"];
        let mut rng = StdRng::seed_from_u64(1098);
        let mut found = 0;
        for _ in 0..20_000 {
            let mut s = String::new();
            for _ in 0..rng.random_range(0..12) {
                if rng.random_range(0..3) == 0 {
                    for _ in 0..rng.random_range(1..40) {
                        s.push(char::from(
                            b"0123456789abcdefABCDEF"[rng.random_range(0..22)],
                        ));
                    }
                } else {
                    for _ in 0..rng.random_range(1..20) {
                        s.push_str(OTHER[rng.random_range(0..OTHER.len())]);
                    }
                }
            }
            let want = first_hex32_each(&s);
            assert_eq!(first_hex32(&s), want, "{s:?}");
            found += usize::from(want.is_some());
        }
        assert!(found >= 2000, "{found}");
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意文字按百分号编码（每个字节编码或不编码）之后解码，得到的都是原来的文字；没有 `%XX` 的文字不变。
        #[test]
        fn any_percent_encoding_reads_back(
            parts in proptest::collection::vec(("[ -~é中🙂]", proptest::bool::ANY, proptest::bool::ANY), 0..16),
        ) {
            let mut text = String::new();
            let mut encoded = String::new();
            for (part, encode, upper) in &parts {
                text.push_str(part);
                if *encode || part == "%" {
                    encoded.extend(part.bytes().map(|b| {
                        if *upper { format!("%{b:02X}") } else { format!("%{b:02x}") }
                    }));
                } else {
                    encoded.push_str(part);
                }
            }
            proptest::prop_assert_eq!(percent_decode(&encoded), text.as_str());
            let plain = text.replace('%', "");
            proptest::prop_assert_eq!(percent_decode(&plain), plain.as_str());
        }

        /// 任意表情的地址、缩略图的地址和 MD5，不论各属性按什么顺序、用什么引号、怎样转义，整条有没有转义，
        /// 读出的都是原来的：名字以它们结尾或开头的其他属性、值里写着的属性都不算（#1587）。
        #[test]
        fn any_emoji_reads_back(
            (said, attrs) in samples::attributes(vec![
                ("md5", md5()),
                ("externmd5", md5()),
                ("androidmd5", md5()),
                ("s60v3md5", md5()),
                ("md5sum", md5()),
                ("aeskey", md5()),
                ("cdnurl", address()),
                ("tpcdnurl", address()),
                ("cdnurls", address()),
                ("thumburl", address()),
                ("cdnthumburl", address()),
                ("desc", samples::attribute_text()),
            ]),
            escaped in proptest::bool::ANY,
        ) {
            let mut xml = format!("<msg><emoji{attrs}/></msg>");
            if escaped {
                xml = samples::Form::Named.write(&xml);
            }
            proptest::prop_assert_eq!(extract_emoji_md5(&xml), Some(said["md5"].to_lowercase()), "{}", xml);
            proptest::prop_assert_eq!(extract_emoji_url(&xml), Some(said["cdnurl"].clone()), "{}", xml);
            proptest::prop_assert_eq!(emoji_thumb_url(MsgXml::new(&xml).own()), Some(said["thumburl"].clone()), "{}", xml);
        }
    }

    /// 为空，或者是 `value`。
    fn maybe(value: BoxedStrategy<String>) -> BoxedStrategy<String> {
        proptest::prop_oneof![proptest::strategy::Just(String::new()), value].boxed()
    }

    /// 可能写着 MD5 的地址。
    fn address_with_md5() -> BoxedStrategy<String> {
        "http://x/[g-z]{1,4}\\?(y=1&)?m=[0-9a-fA-F]{32}(&filekey=[0-9a-f]{40})?".boxed()
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意没有 `md5` 的表情：MD5 取自地址的 `m=`，没有时取别处像 MD5 的；写明是别的东西的从不取（#1647）。
        #[test]
        fn any_emoji_without_its_md5_takes_only_what_may_be_it(
            (said, attrs) in samples::attributes(vec![
                ("md5", maybe("[0-9a-f]{1,31}".boxed())),
                ("cdnurl", maybe(address_with_md5())),
                ("androidmd5", maybe(md5())),
                ("aeskey", maybe(md5())),
                ("externmd5", maybe(md5())),
                ("externurl", maybe(address_with_md5())),
                ("encrypturl", maybe(address_with_md5())),
                ("thumburl", maybe(address_with_md5())),
                ("tpurl", maybe(address_with_md5())),
            ]),
        ) {
            let xml = format!("<msg><emoji{attrs}/></msg>");
            let in_address = said["cdnurl"].split_once("m=").map(|(_, rest)| &rest[..32]);
            let expected = in_address
                .or(Some(said["androidmd5"].as_str()).filter(|md5| !md5.is_empty()))
                .map(str::to_lowercase);
            proptest::prop_assert_eq!(extract_emoji_md5(&xml), expected, "{}", xml);
        }
    }

    /// 任意 MD5，字母有大写也有小写。
    fn md5() -> BoxedStrategy<String> {
        "[0-9a-fA-F]{32}".boxed()
    }

    /// 任意地址，查询串里有 `&` 和单引号。
    fn address() -> BoxedStrategy<String> {
        "http://emoji\\.example/[a-z0-9]{1,8}\\?x=1(&[a-z]=[0-9'])?".boxed()
    }

    /// 表情的 MD5 和地址按完整的属性名读：`externmd5`、`androidmd5` 等写在前面也不算（#1587）。
    #[test]
    fn an_emoji_is_read_by_whole_attribute_names() {
        let (own, other) = ("a".repeat(32), "b".repeat(32));
        for attrs in [
            format!(r#"md5="{own}" androidmd5="{other}" externmd5="{other}""#),
            format!(r#"externmd5="{other}" androidmd5="{other}" md5="{own}""#),
            format!(r#"desc="md5='{other}'" md5="{own}""#),
            format!("md5='{own}' desc='md5=\"{other}\"'"),
        ] {
            let xml = format!("<msg><emoji {attrs}/></msg>");
            assert_eq!(
                extract_emoji_md5(&xml).as_deref(),
                Some(own.as_str()),
                "{xml}"
            );
        }
        let xml = r#"<emoji tpcdnurl="http://t" cdnurl="http://e/a'b" cdnthumburl="http://c" thumburl="http://s"/>"#;
        assert_eq!(extract_emoji_url(xml).as_deref(), Some("http://e/a'b"));
        assert_eq!(
            emoji_thumb_url(MsgXml::new(xml).own()).as_deref(),
            Some("http://s")
        );
    }

    /// 没有 `md5` 属性、或者它不是 32 位十六进制时，取 `<md5>` 元素，再取全文中像 MD5 的一段；都没有时没有 MD5。
    #[test]
    fn an_emoji_without_its_md5_takes_what_looks_like_one() {
        let hex = "0123456789abcdef0123456789ABCDEF";
        let lower = hex.to_lowercase();
        for xml in [
            format!(r#"<msg><emoji md5="" androidmd5="{hex}"/></msg>"#),
            format!(r#"<msg><emoji md5="../x" androidmd5="{hex}"/></msg>"#),
            format!(r#"<msg><emoji md5="0a1b2c" androidmd5="{hex}"/></msg>"#),
            format!("<msg><emoji><md5>{hex}</md5></emoji></msg>"),
            format!("<msg><emoji md5={hex}/></msg>"),
            format!("0:{hex}"),
        ] {
            assert_eq!(
                extract_emoji_md5(&xml).as_deref(),
                Some(lower.as_str()),
                "{xml}"
            );
        }
        for xml in [
            "",
            "<msg><emoji/></msg>",
            r#"<msg><emoji md5="0a1b2c"/></msg>"#,
            r#"<msg><emoji md5="0123456789abcdef"/></msg>"#,
        ] {
            assert_eq!(extract_emoji_md5(xml), None, "{xml}");
        }
    }

    /// 没有 `md5` 时，地址的 `m=` 就是 MD5；写明是别的东西的不是：密钥、别的文件的地址和 MD5，
    /// 以及地址里的文件标识（#1647）。
    #[test]
    fn an_emoji_without_its_md5_takes_the_one_in_its_address() {
        let (own, other) = ("a1".repeat(16), "b2".repeat(16));
        let of = |attrs: &str| extract_emoji_md5(&format!("<msg><emoji {attrs}></emoji></msg>"));
        for attrs in [
            format!(
                r#"md5="" aeskey="{other}" cdnurl="http://e/stodownload?m={own}&amp;filekey=30{other}""#
            ),
            format!(r#"aeskey="{other}" cdnurl="http://e/stodownload?x=1&amp;m={own}""#),
            format!(
                r#"md5="x" externmd5="{other}" cdnurl="http%3a%2f%2fe%2fs%3fm%3d{own}%26bizid%3d1""#
            ),
            format!(r#"cdnurl="http://e/?m={}""#, own.to_uppercase()),
            format!(r#"aeskey="{other}" encrypturl="http://e/?m={other}" androidmd5="{own}""#),
            format!(
                r#"aeskey = '{other}' thumburl="http://e/?m={other}" cdnurl="http://e/{own}/0""#
            ),
        ] {
            assert_eq!(of(&attrs).as_deref(), Some(own.as_str()), "{attrs}");
        }
        for attrs in [
            format!(r#"aeskey="{other}""#),
            format!(r#"md5="" encrypturl="http://e/?m={other}" aeskey="{other}""#),
            format!(
                r#"externurl="http://e/?m={other}" externmd5="{other}" tpurl="http://e/{other}""#
            ),
            format!(r#"thumburl="http://e/?m={other}" productid="p.{other}""#),
            format!(r#"cdnurl="http://e/?filekey=30{other}&amp;storeid={other}""#),
        ] {
            assert_eq!(of(&attrs), None, "{attrs}");
        }
        assert_eq!(
            extract_emoji_md5(&format!(
                "<msg><emoji><aeskey>{other}</aeskey><cdnurl>http://e/?m={own}</cdnurl></emoji></msg>"
            )),
            Some(own)
        );
    }

    /// 属性为空时取同名元素的文字；都没有时没有地址，属性之后的空白和别的文字不是地址。
    #[test]
    fn an_emoji_address_may_be_an_element() {
        let url = "http://e.example/a?x=1&y=2";
        for xml in [
            "<msg><emoji><cdnurl>http://e.example/a?x=1&amp;y=2</cdnurl></emoji></msg>",
            r#"<msg><emoji cdnurl=""/><cdnurl><![CDATA[http://e.example/a?x=1&y=2]]></cdnurl></msg>"#,
        ] {
            assert_eq!(extract_emoji_url(xml).as_deref(), Some(url), "{xml}");
        }
        for xml in [
            "",
            r#"<msg><emoji cdnurl="" thumburl=""></emoji></msg>"#,
            "<msg><emoji cdnurl=\"\">\n</emoji>\n<gameext/></msg>",
            "<msg><emoji cdnurl=\" \"></emoji>text</msg>",
        ] {
            assert_eq!(extract_emoji_url(xml), None, "{xml:?}");
            assert_eq!(emoji_thumb_url(MsgXml::new(xml).own()), None, "{xml:?}");
        }
    }

    #[test]
    fn emoji_text_carries_the_caption() {
        assert_eq!(format_emoji_semantic_text(None), "[表情]");
        assert_eq!(format_emoji_semantic_text(Some("  ")), "[表情]");
        assert_eq!(format_emoji_semantic_text(Some("打call")), "[表情：打call]");
        let xml = "<msg><appmsg><title /><type>8</type><appattach><emoticonmd5>35A036EDED53A8D41C043215C66FFDA3</emoticonmd5></appattach></appmsg></msg>";
        assert_eq!(
            appmsg_emoticon_md5_in(&MsgXml::new(xml)).as_deref(),
            Some("35a036eded53a8d41c043215c66ffda3")
        );
        assert_eq!(
            appmsg_emoticon_md5_in(&MsgXml::new("<msg><appmsg><type>5</type></appmsg></msg>")),
            None
        );
    }

    #[test]
    fn percent_decoding_never_splits_characters() {
        assert_eq!(percent_decode_bytes("%E4%B8%AD%2F"), "中/".as_bytes());
        assert_eq!(
            percent_decode_bytes("%a中"),
            "%a中".as_bytes(),
            "a multi-byte character after % is not a hex digit"
        );
        assert_eq!(percent_decode_bytes("%中x"), "%中x".as_bytes());
        assert_eq!(
            percent_decode_bytes("%+5"),
            b"%+5",
            "a sign is not a hex digit"
        );
        assert_eq!(percent_decode_bytes("a%4"), b"a%4");
        assert_eq!(
            percent_decode("%ff"),
            "%ff",
            "invalid UTF-8 keeps the input"
        );
    }
}
