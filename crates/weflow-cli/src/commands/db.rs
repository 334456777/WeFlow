//! `weflow db`：微信的数据目录、其中的账号、连接测试，以及检查账号中有没有不认识的内容和它们的报告。

use clap::{Args, Subcommand};

use serde::Deserialize;
use serde_json::{json, Value};
use weflow_core::colour::{Paint, Role};
use weflow_core::contract::{
    DbCheck, UnrecognizedItem, UnrecognizedKind, UnrecognizedSummary, UnreportedItem,
};
use weflow_core::error::AppResult;
use weflow_core::locale::tr;
use weflow_core::services::ServiceHub;
use weflow_core::unrecognized::report::report_here;
use weflow_core::unrecognized::{describe, describe_unreported, form_names, text_patterns};

use crate::unrecognized::{report_text, summary_of, Link};
use crate::VERSION;

#[derive(Args, Debug)]
pub(crate) struct DbCommand {
    #[command(subcommand)]
    pub(crate) command: DbSubcommand,
}

#[derive(Subcommand, Debug)]
pub(crate) enum DbSubcommand {
    /// Find WeChat data directories on this computer
    Detect,
    /// Scan a folder for WeChat account directories
    Scan {
        /// Folder to scan
        root: String,
    },
    /// Open the configured database with the key and show a short summary
    Test,
    /// Scan the whole account for message types and tables WeFlow does not recognize; the result has no chat data
    Check(CheckArgs),
    /// What a running `weflow serve` has met that WeFlow does not recognize, with its report; asked through the
    /// command API. In a terminal, use `db check`
    Unrecognized,
    /// Show the wxid of each account in the WeChat data directory, the value `config set wxid` takes
    Wxid {
        /// WeChat data directory; default: `db_path` from the config, else the usual locations
        root: Option<String>,
    },
}

#[derive(Args, Debug)]
pub(crate) struct CheckArgs {
    /// Also write a report of what is not recognized, for a GitHub issue, and a link that opens a new issue filled in
    /// with it; in a terminal, asks whether to open the link instead of writing it. Nothing is sent
    #[arg(long)]
    pub(crate) report: bool,
    /// Also list the messages that are not recognized but left out of what is reported: messages of an unknown type
    /// with empty content, and app messages of an unknown app type, shown as links. Cannot be used with `--report`
    #[arg(long, conflicts_with = "report")]
    pub(crate) all: bool,
}

/// 运行 `db` 中不是读取的子命令（`db scan`、`db check`、`db unrecognized`）；其余的由 `read_of` 作为读取运行。
pub(crate) fn handle_db(command: &DbCommand, hub: &ServiceHub) -> AppResult<Value> {
    match &command.command {
        DbSubcommand::Scan { root } => Ok(json!(hub.db_scan(root))),
        DbSubcommand::Check(args) => Ok(json!(check(args, hub)?)),
        DbSubcommand::Unrecognized => Ok(json!(summary_of(hub.unrecognized()))),
        DbSubcommand::Detect | DbSubcommand::Test | DbSubcommand::Wxid { .. } => {
            unreachable!("a read")
        }
    }
}

/// `db check`：要求了全部时留下不列为未识别项的消息，要求了报告时附上报告；报告只含未识别项。
fn check(args: &CheckArgs, hub: &ServiceHub) -> AppResult<DbCheck> {
    let mut checked = hub.db_check()?;
    if !args.all {
        checked.unreported.clear();
    }
    if args.report {
        checked.report = report_here(&checked.items, VERSION);
    }
    Ok(checked)
}

/// `db check` 给人看的回答：读了多少，再逐项列出未识别项和次数，有标签名的在下一行列出，
/// 然后是要求了全部时不列为未识别项的消息，最后是要求的报告；回答读不出时为 `None`。
pub(crate) fn check_summary(data: &Value, paint: Paint) -> Option<String> {
    let check = DbCheck::deserialize(data).ok()?;
    let mut out = weflow_core::render::field(
        tr("Messages read:", "读取的消息："),
        &check.messages.to_string(),
        paint,
    );
    out.push_str(&weflow_core::render::field(
        tr("Message tables:", "消息表："),
        &check.tables.to_string(),
        paint,
    ));
    if check.items.is_empty() {
        out.push_str(&paint.paint(
            Role::Success,
            tr("Everything was recognized.", "没有不认识的内容。"),
        ));
        out.push('\n');
        out.push_str(&unreported_text(&check.unreported, paint));
        return Some(out);
    }
    out.push_str(&items_text(&check.items, paint));
    out.push_str(&unreported_text(&check.unreported, paint));
    if let Some(report) = &check.report {
        out.push_str(&report_text(report, Link::of_run(), paint));
    }
    Some(out)
}

/// `db unrecognized` 给人看的回答，列法与 `db check` 相同；回答读不出时为 `None`。
pub(crate) fn unrecognized_summary(data: &Value, paint: Paint) -> Option<String> {
    let summary = UnrecognizedSummary::deserialize(data).ok()?;
    if summary.items.is_empty() {
        return Some(format!(
            "{}\n",
            tr(
                "Nothing was met by this process; `weflow db check` scans the whole account.",
                "这个进程没有遇到不认识的内容；用 `weflow db check` 扫描整个账号。",
            )
        ));
    }
    let mut out = items_text(&summary.items, paint);
    if let Some(report) = &summary.report {
        // 这里不问要不要打开，所以总是印出链接
        out.push_str(&report_text(report, Link::Printed, paint));
    }
    Some(out)
}

/// 逐项列出未识别项和次数，下面各一行列出内容的形态（和文字的样子）、标签名和根元素的属性名（有的话）。
fn items_text(items: &[UnrecognizedItem], paint: Paint) -> String {
    let mut out = paint.paint(Role::Strong, tr("Not recognized:", "不认识的："));
    out.push('\n');
    for item in items {
        let count = counted(item).replace("{n}", &item.count.to_string());
        out.push_str(&format!(
            "  {}{}\n",
            describe(item),
            paint.paint(Role::Muted, &count)
        ));
        if !item.forms.is_empty() {
            let mut forms =
                tr("content: {forms}", "内容：{forms}").replace("{forms}", &form_names(item));
            // 样子里可能有逗号和空格，用样子里没有的竖线分开
            let patterns: Vec<&str> = text_patterns(item).collect();
            if !patterns.is_empty() {
                forms.push_str(
                    &tr("; looks like {patterns}", "；样子：{patterns}")
                        .replace("{patterns}", &patterns.join(" | ")),
                );
            }
            out.push_str(&format!("    {}\n", paint.paint(Role::Muted, &forms)));
        }
        let names: Vec<String> = (item.tags.iter().cloned())
            .chain(item.attributes.iter().map(|name| format!("@{name}")))
            .collect();
        if !names.is_empty() {
            out.push_str(&format!(
                "    {}\n",
                paint.paint(Role::Muted, &names.join(" "))
            ));
        }
    }
    out
}

/// 逐项列出不列为未识别项的消息和条数，有标签名的在下一行列出；没有时为空。
fn unreported_text(items: &[UnreportedItem], paint: Paint) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut out = paint.paint(
        Role::Strong,
        tr("Not recognized, not reported:", "认不出、不进报告的："),
    );
    out.push('\n');
    for item in items {
        let count =
            tr("  (messages: {n})", "（消息数：{n}）").replace("{n}", &item.count.to_string());
        out.push_str(&format!(
            "  {}{}\n",
            describe_unreported(item),
            paint.paint(Role::Muted, &count)
        ));
        if !item.tags.is_empty() {
            out.push_str(&format!(
                "    {}\n",
                paint.paint(Role::Muted, &item.tags.join(" "))
            ));
        }
    }
    out
}

/// 未识别项的次数和它数的是什么，`{n}` 是次数。
fn counted(item: &UnrecognizedItem) -> &'static str {
    match item.kind {
        UnrecognizedKind::LocalType | UnrecognizedKind::MessageXml => {
            tr("  (messages: {n})", "（消息数：{n}）")
        }
        UnrecognizedKind::MissingTable | UnrecognizedKind::MissingColumn => {
            tr("  (tables: {n})", "（表数：{n}）")
        }
        UnrecognizedKind::CompressedContent | UnrecognizedKind::OddCell => {
            tr("  (cells: {n})", "（单元格数：{n}）")
        }
    }
}
