//! 未识别项（#1533）：命令结束时的提示、给人看的报告，以及 `serve` 从它运行的命令取回命令遇到的未识别项。

use serde_json::{json, Value};
use weflow_core::colour::{Paint, Role};
use weflow_core::contract::{UnrecognizedItem, UnrecognizedReport, UnrecognizedSummary};
use weflow_core::locale::tr;
use weflow_core::unrecognized::report::report_here;
use weflow_core::unrecognized::Unrecognized;

use crate::VERSION;

/// 命令结束时的提示的事件名。带 `--json` 时事件里有命令遇到的全部未识别项，`serve` 用 [`items_of`] 读出它们。
const SUMMARY_EVENT: &str = "unrecognized_summary";

/// 命令遇到过未识别项时，结束前在 stderr 用一行说明怎样报告；带 `--json` 时是 [`SUMMARY_EVENT`] 事件。
/// 没有未识别项时不输出。
pub(crate) fn hint(registry: &Unrecognized) {
    let items = registry.snapshot();
    if items.is_empty() {
        return;
    }
    let message = tr(
        "Some content was not recognized (kinds: {n}); `weflow db check --report` writes a report of it for a \
         GitHub issue, without chat data",
        "遇到 {n} 种没有认出来的内容；`weflow db check --report` 可以生成提交到 GitHub issue 的报告，不含聊天数据",
    )
    .replace("{n}", &items.len().to_string());
    weflow_core::output::event(json!({
        "type": SUMMARY_EVENT,
        "message": message,
        "items": items,
    }));
}

/// `line`（带 `--json` 运行的命令在 stderr 上的一行）是 [`hint`] 的事件时，其中的未识别项。
pub(crate) fn items_of(line: &str) -> Option<Vec<UnrecognizedItem>> {
    // 先看有没有事件名：其他的行不必当作 JSON 读
    if !line.contains(SUMMARY_EVENT) {
        return None;
    }
    let mut event: Value = serde_json::from_str(line).ok()?;
    if event["type"] != SUMMARY_EVENT {
        return None;
    }
    serde_json::from_value(event["items"].take()).ok()
}

/// `registry` 里的未识别项和它们的报告，即 `db unrecognized` 的回答。
pub(crate) fn summary_of(registry: &Unrecognized) -> UnrecognizedSummary {
    let items = registry.snapshot();
    let report = report_here(&items, VERSION);
    UnrecognizedSummary { items, report }
}

/// 给人看的报告：全文，以及提交它的链接；链接放不下全文时说明要粘贴全文。
pub(crate) fn report_text(report: &UnrecognizedReport, paint: Paint) -> String {
    let heading = |text: &str| format!("\n{}\n\n", paint.paint(Role::Strong, text));
    let mut out = heading(tr(
        "Report, without chat data; read it before you submit it:",
        "报告，不含聊天数据，提交之前可以先看一遍：",
    ));
    out.push_str(&report.body);
    out.push_str(&heading(tr(
        "Link that opens a new GitHub issue filled in with it, for you to submit:",
        "打开后填好报告的 GitHub issue 链接，由你在浏览器里提交：",
    )));
    out.push_str(&report.url);
    out.push('\n');
    if report.truncated {
        out.push_str(&paint.paint(
            Role::Warning,
            tr(
                "The link holds only the start of the report: paste the full report above into the issue.",
                "链接里只放得下报告的开头：请把上面完整的报告粘贴到 issue 里。",
            ),
        ));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只认提示的事件；别的行，包括只是提到事件名的，都不是。
    #[test]
    fn only_the_hint_names_the_items() {
        let line = json!({
            "type": SUMMARY_EVENT,
            "message": "m",
            "items": [{ "kind": "localType", "localType": 12345, "tags": ["msg"], "count": 2 }],
        })
        .to_string();
        let items = items_of(&line).unwrap();
        assert_eq!(
            (items.len(), items[0].local_type, items[0].count),
            (1, Some(12345), 2)
        );
        for other in [
            "",
            "unrecognized_summary",
            r#"{"type":"warning","message":"unrecognized_summary"}"#,
            r#"{"type":"unrecognized_summary","items":"none"}"#,
            r#"{"type":"unrecognized_summary","items":[{"kind":"newKind","count":1}]}"#,
            r#"{"type":"unrecognized","item":{"kind":"localType"}}"#,
        ] {
            assert_eq!(items_of(other), None, "{other}");
        }
    }

    #[test]
    fn a_cut_report_says_to_paste_the_whole() {
        let report = |truncated| UnrecognizedReport {
            title: "title".into(),
            body: "the body\n".into(),
            url: "https://example.com/new".into(),
            truncated,
        };
        let whole = report_text(&report(false), Paint::plain());
        assert!(whole.contains("\nthe body\n"), "{whole}");
        assert!(whole.ends_with("\nhttps://example.com/new\n"), "{whole}");
        let cut = report_text(&report(true), Paint::plain());
        let note = cut.strip_prefix(&whole).unwrap();
        // 测试程序的语言随机器变化
        assert!(
            [
                "The link holds only the start of the report: paste the full report above into the issue.\n",
                "链接里只放得下报告的开头：请把上面完整的报告粘贴到 issue 里。\n",
            ]
            .contains(&note),
            "{note}"
        );
    }
}
