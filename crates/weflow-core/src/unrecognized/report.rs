//! 未识别项的报告（#1533）：可以贴到公开的 issue 里的 Markdown，以及预填了它的新 issue 的链接。
//!
//! 报告只由未识别项的字段、WeFlow 的版本、系统和架构、正在运行的微信的版本组成；
//! 表名、列名、标签名和属性名写出之前再过一遍 `name`，文字的样子只写像样子的（`text_patterns`）。
//! 这里只生成文字和链接，不访问网络：由用户在浏览器里看过之后自己提交。

use super::{describe, form_names, text_patterns};
use crate::contract::{UnrecognizedItem, UnrecognizedKind, UnrecognizedReport};
use crate::locale::tr;
use crate::percent;

/// WeFlow 的仓库：报告的链接在这里新建 issue。
pub const REPOSITORY: &str = "https://github.com/334456777/WeFlow";

/// 链接的最大长度，按编码后的字节算：GitHub 不接受超过约 8 KB 的地址。
const MAX_URL: usize = 8000;

/// 标题里最多列出几种未识别项。
const TITLE_ITEMS: usize = 3;

/// 微信版本的最大长度；更长的不像是版本。
const MAX_VERSION: usize = 32;

/// 报告里写明的运行环境。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Environment {
    /// WeFlow 的版本。
    pub weflow: String,
    /// 操作系统，如 `windows`。
    pub os: String,
    /// 处理器架构，如 `x86_64`。
    pub arch: String,
    /// 正在运行的微信的版本；微信没有运行，或者读不到它的版本时为 `None`。
    pub wechat: Option<String>,
}

impl Environment {
    /// 这台电脑上 `weflow` 版的 WeFlow 的运行环境。
    pub fn here(weflow: &str) -> Self {
        Self {
            weflow: weflow.to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            wechat: crate::services::running_wechat_version().filter(|v| is_version(v)),
        }
    }
}

/// `text` 是否是由数字和点组成的版本，如 `4.1.7.31`。
fn is_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_VERSION
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// `items` 在这台电脑上的 [`report()`]，WeFlow 的版本是 `weflow`；没有未识别项时为 `None`。
pub fn report_here(items: &[UnrecognizedItem], weflow: &str) -> Option<UnrecognizedReport> {
    // 没有要报告的时不必去找微信的进程
    if items.is_empty() {
        return None;
    }
    report(items, &Environment::here(weflow))
}

/// `items` 的报告；没有未识别项时为 `None`。按程序的语言写。
pub fn report(items: &[UnrecognizedItem], env: &Environment) -> Option<UnrecognizedReport> {
    if items.is_empty() {
        return None;
    }
    let (title, body) = (title(items), body(items, env));
    let (url, truncated) = issue_url(&title, &body, MAX_URL);
    Some(UnrecognizedReport {
        title,
        body,
        url,
        truncated,
    })
}

/// 报告的标题：最多列出 [`TITLE_ITEMS`] 种未识别项。
fn title(items: &[UnrecognizedItem]) -> String {
    let listed: Vec<String> = items.iter().take(TITLE_ITEMS).map(shape).collect();
    let listed = listed.join(tr(", ", "、"));
    let rest = items.len().saturating_sub(TITLE_ITEMS);
    let title = if rest == 0 {
        tr("Unrecognized content: {listed}", "未识别的内容：{listed}")
    } else {
        tr(
            "Unrecognized content: {listed} and {rest} more",
            "未识别的内容：{listed} 等 {all} 种",
        )
    };
    title
        .replace("{listed}", &listed)
        .replace("{rest}", &rest.to_string())
        .replace("{all}", &items.len().to_string())
}

/// 报告的正文：运行环境，以及每种未识别项一行的表格。
fn body(items: &[UnrecognizedItem], env: &Environment) -> String {
    let mut out = format!(
        "{}\n\n- WeFlow{colon}{}\n- {}{colon}{} {}\n",
        tr(
            "WeFlow did not recognize the content below. The report holds its shape and how often it was met, \
             and no messages, accounts, conversations, times or paths.",
            "WeFlow 没有认出下面的内容。报告里只有它们的形状和次数，没有消息、账号、会话、时间和路径。",
        ),
        env.weflow,
        tr("System", "系统"),
        env.os,
        env.arch,
        colon = tr(": ", "："),
    );
    if let Some(wechat) = &env.wechat {
        out.push_str(&format!(
            "- {}{}{wechat}\n",
            tr("WeChat", "微信"),
            tr(": ", "：")
        ));
    }
    out.push_str(tr(
        "\n| Shape | Meaning | Count | Content | Tags |\n",
        "\n| 形状 | 说明 | 次数 | 内容 | 标签 |\n",
    ));
    out.push_str("| --- | --- | ---: | --- | --- |\n");
    for item in items {
        // 根元素的属性名前加 `@`，排在标签名之后
        let names = |names: &[String], mark: &'static str| {
            names
                .iter()
                .map(|n| name(n))
                .filter(|n| !n.is_empty())
                .map(move |n| format!("`{mark}{n}`"))
                .collect::<Vec<_>>()
        };
        let mut tags = names(&item.tags, "");
        tags.extend(names(&item.attributes, "@"));
        let content = std::iter::once(form_names(item))
            .chain(text_patterns(item).map(|p| format!("`{p}`")))
            .collect::<Vec<_>>();
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} |\n",
            shape(item),
            describe(&named(item)),
            item.count,
            content.join(" "),
            tags.join(" ")
        ));
    }
    out
}

/// 未识别项的种类和值，与语言无关，如 `localType 12345`、`missingColumn Msg_* status`。
fn shape(item: &UnrecognizedItem) -> String {
    let kind = match item.kind {
        UnrecognizedKind::LocalType => "localType",
        UnrecognizedKind::AppType => "appType",
        UnrecognizedKind::MessageXml => "messageXml",
        UnrecognizedKind::MissingTable => "missingTable",
        UnrecognizedKind::MissingColumn => "missingColumn",
        UnrecognizedKind::CompressedContent => "compressedContent",
        UnrecognizedKind::OddCell => "oddCell",
    };
    let values = [
        item.local_type.map(|t| t.to_string()),
        item.app_type.map(|t| t.to_string()),
        item.table.as_deref().map(name),
        item.column.as_deref().map(name),
    ];
    std::iter::once(kind.to_string())
        .chain(values.into_iter().flatten())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `item`，其中的表名和列名过了一遍 [`name`]。
fn named(item: &UnrecognizedItem) -> UnrecognizedItem {
    UnrecognizedItem {
        table: item.table.as_deref().map(name),
        column: item.column.as_deref().map(name),
        ..item.clone()
    }
}

/// `text` 中表名、列名和标签名会用到的字符：ASCII 的字母和数字，以及 `_-.:*`。
/// 这些字符都不会打断 Markdown 的表格和代码。
fn name(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '*'))
        .collect()
}

/// 预填了标题和正文的新 issue 的链接，最长 `max` 字节；放不下整个正文时只带上开头的几行和一句说明，第二项为真。
fn issue_url(title: &str, body: &str, max: usize) -> (String, bool) {
    let head = format!(
        "{REPOSITORY}/issues/new?title={}&body=",
        percent::encode(title)
    );
    let whole = percent::encode(body);
    if head.len() + whole.len() <= max {
        return (head + &whole, false);
    }
    let note = percent::encode(&format!(
        "\n{}\n",
        tr(
            "(The link cannot hold the whole report, and the rest was left out: \
             replace all of this with the full report.)",
            "（链接放不下完整的报告，后面的部分没有带上：请用完整的报告替换这里的全部内容。）",
        )
    ));
    let room = max.saturating_sub(head.len() + note.len());
    let kept = percent::encode(fitting(body, room));
    (head + &kept + &note, true)
}

/// `body` 编码后不超过 `room` 字节的开头：取整行，连第一行都放不下时取整个字符。
fn fitting(body: &str, room: usize) -> &str {
    let mut used = 0;
    let end = body
        .char_indices()
        .find(|(_, c)| {
            used += percent::encode(c.encode_utf8(&mut [0; 4])).len();
            used > room
        })
        .map_or(body.len(), |(at, _)| at);
    let kept = &body[..end];
    kept.rfind('\n').map_or(kept, |at| &kept[..=at])
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::contract::ContentForm;

    fn item(kind: UnrecognizedKind) -> UnrecognizedItem {
        UnrecognizedItem {
            kind,
            local_type: None,
            app_type: None,
            table: None,
            column: None,
            tags: Vec::new(),
            attributes: Vec::new(),
            forms: Vec::new(),
            text_patterns: Vec::new(),
            count: 1,
        }
    }

    fn local_type(value: i64) -> UnrecognizedItem {
        UnrecognizedItem {
            local_type: Some(value),
            tags: ["msg", "newkind"].map(String::from).to_vec(),
            forms: vec![ContentForm::Empty, ContentForm::Markup],
            count: 2,
            ..item(UnrecognizedKind::LocalType)
        }
    }

    fn column() -> UnrecognizedItem {
        UnrecognizedItem {
            table: Some("Msg_*".into()),
            column: Some("status".into()),
            ..item(UnrecognizedKind::MissingColumn)
        }
    }

    fn env() -> Environment {
        Environment {
            weflow: "8.1.0".into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            wechat: Some("4.1.7.31".into()),
        }
    }

    /// 链接中的标题和正文，解码之后。
    fn filled(url: &str) -> (String, String) {
        let query = url
            .strip_prefix("https://github.com/334456777/WeFlow/issues/new?title=")
            .unwrap();
        let (title, body) = query.split_once("&body=").unwrap();
        let text = |encoded| String::from_utf8(percent::decode(encoded).unwrap()).unwrap();
        (text(title), text(body))
    }

    #[test]
    fn the_report_is_a_table_of_the_shapes() {
        let report = report(&[local_type(12345), column()], &env()).unwrap();
        assert_eq!(
            report.title,
            "Unrecognized content: localType 12345, missingColumn Msg_* status"
        );
        assert_eq!(
            report.body,
            "WeFlow did not recognize the content below. The report holds its shape and how often it was met, \
             and no messages, accounts, conversations, times or paths.\n\
             \n\
             - WeFlow: 8.1.0\n\
             - System: windows x86_64\n\
             - WeChat: 4.1.7.31\n\
             \n\
             | Shape | Meaning | Count | Content | Tags |\n\
             | --- | --- | ---: | --- | --- |\n\
             | `localType 12345` | message type 12345, shown as \"other\" | 2 | empty, markup | `msg` `newkind` |\n\
             | `missingColumn Msg_* status` | table Msg_* has no column status | 1 |  |  |\n"
        );
        assert!(!report.truncated);
        assert_eq!(filled(&report.url), (report.title, report.body));
    }

    /// 根元素的属性名加 `@` 排在标签名之后，文字的样子写在内容的形态之后（#1712）；
    /// 属性名同样去掉名字里不该有的字符，不像样子的样子不写。
    #[test]
    fn attributes_and_text_patterns_are_listed_with_tags_and_forms() {
        let card = UnrecognizedItem {
            local_type: Some(65),
            tags: vec!["msg".into()],
            attributes: ["nickname", "user|name", "会话"].map(String::from).to_vec(),
            forms: vec![ContentForm::Markup],
            ..item(UnrecognizedKind::LocalType)
        };
        let voice = UnrecognizedItem {
            local_type: Some(34),
            forms: vec![ContentForm::Text],
            text_patterns: ["9:9", "a_a:9:9", "secret words", "a|b"]
                .map(String::from)
                .to_vec(),
            ..item(UnrecognizedKind::MessageXml)
        };
        let body = report(&[card, voice], &env()).unwrap().body;
        let rows: Vec<&str> = body.lines().rev().take(2).collect();
        assert_eq!(
            rows,
            [
                "| `messageXml 34` | messages of type 34 whose XML cannot be read, shown without their fields | 1 \
                 | text `9:9` `a_a:9:9` |  |",
                "| `localType 65` | message type 65, shown as \"other\" | 1 | markup | `msg` `@nickname` `@username` |",
            ]
        );
    }

    #[test]
    fn nothing_unrecognized_has_no_report() {
        assert_eq!(report(&[], &env()), None);
    }

    /// 读不到微信的版本时不写它；不像版本的文字（可能带着别的东西）不算版本。
    #[test]
    fn the_wechat_version_is_left_out_when_unknown() {
        let without = Environment {
            wechat: None,
            ..env()
        };
        let body = report(&[column()], &without).unwrap().body;
        assert!(!body.contains("WeChat:"), "{body}");
        for (text, version) in [
            ("4.1.7.31", true),
            ("", false),
            ("4.1.7 beta", false),
            ("C:\\Users\\somebody", false),
            ("1.1111111111111111111111111111111111", false),
        ] {
            assert_eq!(is_version(text), version, "{text}");
        }
        let here = Environment::here("8.1.0");
        assert_eq!(here.weflow, "8.1.0");
        assert!(here.wechat.is_none_or(|v| is_version(&v)));
    }

    /// 标题最多列出几种，其余的只写个数。
    #[test]
    fn a_long_list_is_cut_short_in_the_title() {
        let items: Vec<UnrecognizedItem> = (1..=5).map(local_type).collect();
        assert_eq!(
            report(&items, &env()).unwrap().title,
            "Unrecognized content: localType 1, localType 2, localType 3 and 2 more"
        );
        let body = report(&items, &env()).unwrap().body;
        assert_eq!(body.matches("| `localType ").count(), 5);
    }

    /// 名字里不该有的字符不写出来：表格不会被打断，别处来的文字也带不进报告。
    #[test]
    fn names_keep_only_the_characters_of_names() {
        let hostile = UnrecognizedItem {
            table: Some("Msg_*|\n机密 a@b".into()),
            column: Some("sta`tus".into()),
            tags: ["a|b", "会话", "x\ny", "ns:tag-1.2"]
                .map(String::from)
                .to_vec(),
            ..item(UnrecognizedKind::MissingColumn)
        };
        let report = report(&[hostile], &env()).unwrap();
        let row = report.body.lines().last().unwrap();
        assert_eq!(
            row,
            "| `missingColumn Msg_*ab status` | table Msg_*ab has no column status | 1 |  | `ab` `xy` `ns:tag-1.2` |"
        );
        assert!(!report.url.contains("%E4%BC%9A"), "{}", report.url);
    }

    /// 放不下整个正文时，链接里是开头的整行和一句说明；报告本身不截断。
    #[test]
    fn a_long_report_is_cut_at_a_line_in_the_link() {
        let items: Vec<UnrecognizedItem> = (1..=200).map(local_type).collect();
        let report = report(&items, &env()).unwrap();
        assert!(report.truncated);
        assert!(report.url.len() <= MAX_URL, "{}", report.url.len());
        // 空出来的不到一行和一句说明
        assert!(report.url.len() > MAX_URL - 400, "{}", report.url.len());
        assert_eq!(report.body.matches("| `localType ").count(), 200);
        let (title, body) = filled(&report.url);
        assert_eq!(title, report.title);
        let (kept, note) = body.rsplit_once("|\n\n").unwrap();
        assert!(note.contains("replace all of this with the full report"));
        assert!(report.body.starts_with(&format!("{kept}|\n")), "{body}");
    }

    #[test]
    fn a_line_that_does_not_fit_is_cut_at_a_character() {
        assert_eq!(fitting("一二三", 9 * 2 + 8), "一二");
        assert_eq!(fitting("ab\ncd", 4), "ab");
        assert_eq!(fitting("ab\ncd", 6), "ab\n");
        assert_eq!(fitting("ab", 0), "");
        assert_eq!(fitting("ab\n", 100), "ab\n");
    }

    proptest! {
        #![proptest_config(crate::property_cases(128))]

        /// 不论标题和正文里有什么，链接都不超过上限，解码得回标题，以及整个正文，
        /// 或者正文的开头加上一句说明；不会断在一个字符或一个转义中间。
        #[test]
        fn any_report_fits_in_the_link(
            title in "\\PC{0,20}",
            body in "(?s)[\\PC\n]{0,400}",
            max in 1200usize..3000,
        ) {
            let (url, truncated) = issue_url(&title, &body, max);
            prop_assert!(url.len() <= max, "{} > {}", url.len(), max);
            prop_assert!(url.is_ascii());
            let (got_title, got_body) = filled(&url);
            prop_assert_eq!(got_title, title);
            if truncated {
                let (kept, _) = got_body.rsplit_once("\n(The link cannot hold").unwrap();
                prop_assert!(body.starts_with(kept), "{:?}", kept);
            } else {
                prop_assert_eq!(got_body, body);
            }
        }
    }
}
