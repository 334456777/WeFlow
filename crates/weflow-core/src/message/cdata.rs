//! CDATA 里写着的元素是文字：按名字在 XML 中找元素之前，把 CDATA 换成转义过的文字（#1638、#1647）。

use std::borrow::Cow;
use std::ops::Range;

use memchr::{memchr, memchr_iter};

const OPEN: &[u8] = b"<![CDATA[";
const CLOSE: &[u8] = b"]]>";

/// `xml` 中的 CDATA 换成转义过的文字：按名字找元素时只找得到 CDATA 之外的，元素的文字
/// （[`xml_text`](super::xml::xml_text)）不变。里面没有 `<` 的 CDATA 不会被当作元素，原样留下；没有结尾的也原样留下。
pub(crate) fn cdata_as_text(xml: &str) -> Cow<'_, str> {
    cdata_as_text_outside(xml, &[])
}

/// 同 [`cdata_as_text`]，但 `kept` 中的最外层元素原样留下：里面的 XML 可能整个放在 CDATA 里，由读它的地方解开。
/// 写在 CDATA 里的不是这样的元素。
pub(super) fn cdata_as_text_outside<'x>(xml: &'x str, kept: &[&str]) -> Cow<'x, str> {
    // 多数消息没有要换的，只扫这一遍
    match next_with_markup(xml.as_bytes(), 0) {
        Some(first) => escaped_from(xml, kept, first),
        None => Cow::Borrowed(xml),
    }
}

/// [`cdata_as_text_outside`]，`first` 是第一段里面有 `<` 的 CDATA。
#[cold]
fn escaped_from<'x>(xml: &'x str, kept: &[&str], first: Range<usize>) -> Cow<'x, str> {
    let h = xml.as_bytes();
    let mut kept = kept.to_vec();
    let mut out = String::new();
    let mut next = Some(first);
    // `copied` 之前的已经写到 `out`，`at` 之前的已经看过
    let (mut copied, mut at) = (0, 0);
    while let Some(cdata) = next.take() {
        if let Some(element) = first_element_in(xml, at..cdata.start, &mut kept) {
            at = element.end;
            next = if at <= cdata.start {
                Some(cdata)
            } else {
                next_with_markup(h, at)
            };
            continue;
        }
        if copied == 0 {
            out.reserve(xml.len() + xml.len() / 8);
        }
        out.push_str(&xml[copied..cdata.start]);
        let text = cdata.start + OPEN.len()..cdata.end - CLOSE.len();
        push_escaped(&mut out, &xml[text]);
        copied = cdata.end;
        at = cdata.end;
        next = next_with_markup(h, at);
    }
    if copied == 0 {
        return Cow::Borrowed(xml);
    }
    out.push_str(&xml[copied..]);
    Cow::Owned(out)
}

/// `names` 中最先在 `starts` 里开始的最外层元素的范围。有开始标签、之后却没有结束标签的名字从 `names` 中去掉：
/// 再往后也没有完整的元素。
fn first_element_in(
    xml: &str,
    starts: Range<usize>,
    names: &mut Vec<&str>,
) -> Option<Range<usize>> {
    let mut first: Option<Range<usize>> = None;
    names.retain(|name| {
        let Some(open) = crate::xml::open_in(xml, starts.clone(), name) else {
            return true;
        };
        let Some(end) = crate::xml::element_end(xml, open, name) else {
            return false;
        };
        if first.as_ref().is_none_or(|f| open < f.start) {
            first = Some(open..end);
        }
        true
    });
    first
}

/// `from` 及以后第一段里面有 `<` 的 CDATA 的范围，连同 [`OPEN`] 和 [`CLOSE`]；没有结尾的不算。
fn next_with_markup(h: &[u8], mut from: usize) -> Option<Range<usize>> {
    loop {
        let open = from + find_open(&h[from..])?;
        let text = open + OPEN.len();
        let close = text + find_close(&h[text..])?;
        from = close + CLOSE.len();
        if memchr(b'<', &h[text..close]).is_some() {
            return Some(open..from);
        }
    }
}

/// `h` 中第一个 [`OPEN`] 的偏移。没有 CDATA 的消息大多连 `[` 也没有，只找它就够了。
fn find_open(h: &[u8]) -> Option<usize> {
    /// [`OPEN`] 里第一个 `[` 前面的 `<!` 的长度。
    const BEFORE_BRACKET: usize = 2;
    memchr_iter(b'[', h)
        .filter_map(|at| at.checked_sub(BEFORE_BRACKET))
        .find(|&at| h[at..].starts_with(OPEN))
}

/// `h` 中第一个 [`CLOSE`] 的偏移。CDATA 大多很短，逐个看 `]` 比准备一次搜索快。
fn find_close(h: &[u8]) -> Option<usize> {
    memchr_iter(b']', h).find(|&at| h[at..].starts_with(CLOSE))
}

/// 把转义过的 `text` 写到 `out`。
fn push_escaped(out: &mut String, text: &str) {
    let mut written = 0;
    for (i, b) in text.bytes().enumerate() {
        let entity = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => continue,
        };
        out.push_str(&text[written..i]);
        out.push_str(entity);
        written = i + 1;
    }
    out.push_str(&text[written..]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::xml::{samples, xml_text};

    #[test]
    fn cdata_that_could_be_taken_for_elements_is_escaped() {
        for (xml, want) in [
            (
                "<a><![CDATA[x <b>1</b> & y]]></a>",
                Some("<a>x &lt;b&gt;1&lt;/b&gt; &amp; y</a>"),
            ),
            ("<a><![CDATA[x & > y]]></a>", None),
            ("<a>x</a>", None),
            ("<a><![CDATA[<b>", None),
            ("<a><![CDATA[]]></a><b><![CDATA[]]></b>", None),
            (
                "<![CDATA[plain]]><![CDATA[<]]>é<![CDATA[plain]]>",
                Some("<![CDATA[plain]]>&lt;é<![CDATA[plain]]>"),
            ),
            ("<![CDATA[<]]><![CDATA[<b>", Some("&lt;<![CDATA[<b>")),
            (
                "<![CDATA[a <![CDATA[ b]]> c]]>",
                Some("a &lt;![CDATA[ b c]]>"),
            ),
        ] {
            assert_eq!(cdata_as_text(xml), want.unwrap_or(xml), "{xml}");
            assert_eq!(
                matches!(cdata_as_text(xml), Cow::Borrowed(_)),
                want.is_none(),
                "{xml}"
            );
        }
    }

    #[test]
    fn an_element_kept_as_it_is_starts_outside_cdata() {
        let record = "<rec><![CDATA[<i>1</i>]]></rec>";
        for (xml, want) in [
            (record.to_string(), record.to_string()),
            (
                format!("<t><![CDATA[<b>]]></t>{record}<t><![CDATA[<c>]]></t>"),
                format!("<t>&lt;b&gt;</t>{record}<t>&lt;c&gt;</t>"),
            ),
            // 写在 CDATA 里的不是元素
            (
                format!("<t><![CDATA[<rec>]]></t>{record}"),
                format!("<t>&lt;rec&gt;</t>{record}"),
            ),
            (
                format!("<t><![CDATA[<rec></rec>]]></t>{record}<u><![CDATA[</rec>]]></u>"),
                format!("<t>&lt;rec&gt;&lt;/rec&gt;</t>{record}<u>&lt;/rec&gt;</u>"),
            ),
            // 没有结束标签的不是
            ("<rec><![CDATA[<i>]]>".into(), "<rec>&lt;i&gt;".into()),
            (
                "<record><![CDATA[<i>]]></record><rec/><t><![CDATA[<i>]]></t><rec></rec>".into(),
                "<record>&lt;i&gt;</record><rec/><t>&lt;i&gt;</t><rec></rec>".into(),
            ),
        ] {
            assert_eq!(cdata_as_text_outside(&xml, &["rec"]), want, "{xml}");
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意文字写成 CDATA：换成文字之后读出的不变，里面写着的元素都找不到，`kept` 的元素原样留下。
        #[test]
        fn any_cdata_reads_the_same_as_text(
            said in samples::text(),
            look in proptest::sample::select(&["", "<url>x</url>", "</title>", "<rec>", "</rec>", "<url>"][..]),
            first in proptest::bool::ANY,
        ) {
            let said = format!("{said}{look}");
            let kept = "<rec><![CDATA[<url>in</url>]]></rec>";
            let title = format!("<title><![CDATA[{said}]]></title>");
            let xml = if first { format!("{kept}{title}") } else { format!("{title}{kept}") };
            let markup = cdata_as_text_outside(&xml, &["rec"]);
            proptest::prop_assert_eq!(xml_text(&markup, "title"), said.trim(), "{}", xml);
            proptest::prop_assert!(markup.contains(kept), "{}", markup);
            let whole = cdata_as_text(&xml);
            proptest::prop_assert_eq!(xml_text(&whole, "title"), said.trim(), "{}", xml);
            proptest::prop_assert_eq!(xml_text(&whole, "url"), "", "{}", xml);
            proptest::prop_assert_eq!(xml_text(&whole, "rec"), "<url>in</url>", "{}", xml);
            // 换过的不用再换
            proptest::prop_assert_eq!(cdata_as_text(&whole).into_owned(), whole.into_owned());
        }
    }
}
