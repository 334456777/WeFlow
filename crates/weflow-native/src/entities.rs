//! 微信写进消息和朋友圈文字里的 XML 实体，以及它们的解码。

use std::borrow::Cow;

/// 以 `after`（`&` 之后的文字）开头的实体代表的字符，以及实体名和 `;` 共占的字节数；`after` 开头不是
/// [`decode_entities`] 认识的实体时为 `None`。实体名不区分 ASCII 大小写。
fn entity_at(after: &[u8]) -> Option<(char, usize)> {
    // 首字母之后是否依次是 `rest`（不区分大小写）和 `;`
    let is = |rest: &[u8]| {
        after
            .get(1..=rest.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(rest))
            && after.get(rest.len() + 1) == Some(&b';')
    };
    let (c, rest): (char, &[u8]) = match after.first()?.to_ascii_lowercase() {
        b'l' => ('<', b"t"),
        b'g' => ('>', b"t"),
        b'a' if is(b"mp") => ('&', b"mp"),
        b'a' => ('\'', b"pos"),
        b'q' => ('"', b"uot"),
        b'#' => ('\'', b"39"),
        _ => return None,
    };
    is(rest).then_some((c, rest.len() + 2))
}

/// 一遍解码微信写的 XML 实体（`&lt;`、`&gt;`、`&amp;`、`&quot;`、`&apos;`、`&#39;`，不区分 ASCII 大小写），
/// 实体解码出的文字不会再次解码：`&amp;lt;` 变成 `&lt;`。`&` 后面不是这些实体时原样保留。没有 `&` 时不复制。
pub fn decode_entities(s: &str) -> Cow<'_, str> {
    let h = s.as_bytes();
    let Some(mut amp) = memchr::memchr(b'&', h) else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len());
    // `kept` 之前的文字已写进 `out`；不是实体开头的 `&` 留在 `kept` 之后的文字里，随后一起写入
    let mut kept = 0;
    loop {
        let mut next = amp + 1;
        if let Some((c, len)) = entity_at(&h[amp + 1..]) {
            out.push_str(&s[kept..amp]);
            out.push(c);
            next += len;
            kept = next;
        }
        match memchr::memchr(b'&', &h[next..]) {
            Some(r) => amp = next + r,
            None => break,
        }
    }
    out.push_str(&s[kept..]);
    Cow::Owned(out)
}

/// 一遍解码 XML 文字中的实体，解码得到的内容不再参与解码（`&amp;lt;` 得到 `&lt;`）：包括 [`decode_entities`]
/// 认识的实体和数字实体（`&#233;`、`&#xE9;`）。`&` 后面的其他内容原样保留。没有 `&` 时不复制。
pub fn decode_text_entities(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    // 两种实体中最长的是 `&#x10FFFF;`
    const LONGEST: usize = 9;
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let end = after.as_bytes()[..after.len().min(LONGEST)]
            .iter()
            .position(|&b| b == b';');
        let decoded = end.and_then(|end| {
            let name = &after[..end];
            match name.strip_prefix('#') {
                Some(number) => match number.strip_prefix(['x', 'X']) {
                    Some(hex) if hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
                        u32::from_str_radix(hex, 16).ok()
                    }
                    Some(_) => None,
                    None if number.bytes().all(|b| b.is_ascii_digit()) => number.parse().ok(),
                    None => None,
                }
                .and_then(char::from_u32),
                // 认识的名字解码成对应的一个字符，其他的保持原样
                None => match decode_entities(&rest[amp..amp + end + 2]) {
                    Cow::Owned(c) if c.chars().count() == 1 => c.chars().next(),
                    _ => None,
                },
            }
            .map(|c| (c, end))
        });
        rest = match decoded {
            Some((c, end)) => {
                out.push(c);
                &after[end + 1..]
            }
            None => {
                out.push('&');
                after
            }
        };
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// 元素里的原文 `inside` 给人读的文字（#1199）：CDATA 之外的实体解码一次（[`decode_text_entities`]），
/// CDATA 里的原样保留；去掉 CDATA 标记和首尾空白。
pub fn element_text(inside: &str) -> Cow<'_, str> {
    const OPEN: &str = "<![CDATA[";
    const CLOSE: &str = "]]>";
    // 大多数文字没有 CDATA，不必拼接
    if !inside.contains(OPEN) && !inside.contains(CLOSE) {
        return match decode_text_entities(inside) {
            Cow::Borrowed(text) => Cow::Borrowed(text.trim()),
            Cow::Owned(text) => Cow::Owned(text.trim().to_string()),
        };
    }
    let mut text = String::with_capacity(inside.len());
    let mut rest = inside;
    while let Some((before, body)) = rest.split_once(OPEN) {
        text.push_str(&decode_text_entities(&before.replace(CLOSE, "")));
        // 没有结尾的 CDATA 到末尾为止
        let (cdata, after) = body.split_once(CLOSE).unwrap_or((body, ""));
        text.push_str(cdata);
        rest = after;
    }
    text.push_str(&decode_text_entities(&rest.replace(CLOSE, "")));
    Cow::Owned(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 逐个 `&` 解码的参照实现：取 `&` 之后五个字节内第一个 `;` 之前的名称，在表里查找。
    fn decode_entities_each(s: &str) -> String {
        const ENTITIES: [(&str, char); 6] = [
            ("lt", '<'),
            ("gt", '>'),
            ("amp", '&'),
            ("quot", '"'),
            ("apos", '\''),
            ("#39", '\''),
        ];
        let mut out = String::new();
        let mut rest = s;
        while let Some(amp) = rest.find('&') {
            out.push_str(&rest[..amp]);
            let after = &rest[amp + 1..];
            let entity = after.as_bytes()[..after.len().min(5)]
                .iter()
                .position(|&b| b == b';')
                .and_then(|end| {
                    let name = &after[..end];
                    let c = ENTITIES
                        .iter()
                        .find(|(entity, _)| entity.eq_ignore_ascii_case(name))?
                        .1;
                    Some((c, end))
                });
            rest = match entity {
                Some((c, end)) => {
                    out.push(c);
                    &after[end + 1..]
                }
                None => {
                    out.push('&');
                    after
                }
            };
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn decode_entities_decodes_each_entity_once() {
        for (input, want) in [
            ("&amp;lt;b&amp;gt;", "&lt;b&gt;"),
            ("&lt;b&gt;", "<b>"),
            ("&amp;amp;", "&amp;"),
            ("&quot;a&#39;b&apos;", "\"a'b'"),
            ("&AMP;&Lt;", "&<"),
            ("a & b &; &nbsp; &#40; &", "a & b &; &nbsp; &#40; &"),
            ("&&lt;", "&<"),
            ("中&lt;文&amp;", "中<文&"),
            ("&ap;os; &am;p; &l;t; &lt &a", "&ap;os; &am;p; &l;t; &lt &a"),
        ] {
            assert_eq!(decode_entities(input), want, "{input:?}");
        }
        assert!(matches!(decode_entities("no entity"), Cow::Borrowed(_)));
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(1024))]

        /// 由实体、实体的片段、`&`、`;`（各种大小写和顺序）以及多字节字符拼成的任意文字，解码的结果都与逐个 `&`
        /// 解码的结果相同。
        #[test]
        fn any_text_decodes_as_a_and_at_a_time_decodes_it(
            pieces in proptest::collection::vec(
                proptest::sample::select(&[
                    "&", ";", "&lt;", "&GT;", "&Amp;", "&quot;", "&aPOs;", "&#39;", "&#40;", "&nbsp;", "lt", "amp",
                    "pos", "a", "p", "o", "s", "q", "u", "t", "#", "3", "9", "l", "g", "m", "中", " ", "x",
                ][..]),
                0..200,
            ),
        ) {
            let s = pieces.concat();
            proptest::prop_assert_eq!(decode_entities(&s), decode_entities_each(&s));
        }
    }
}
