//! `weflow db`：微信的数据目录、其中的账号、连接测试，以及检查账号中有没有不认识的内容。

use clap::{Args, Subcommand};

use serde::Deserialize;
use serde_json::{json, Value};
use weflow_core::colour::{Paint, Role};
use weflow_core::contract::{DbCheck, UnrecognizedItem, UnrecognizedKind};
use weflow_core::error::AppResult;
use weflow_core::locale::tr;
use weflow_core::services::ServiceHub;
use weflow_core::unrecognized::describe;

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
    Check,
    /// Show the wxid of each account in the WeChat data directory, the value `config set wxid` takes
    Wxid {
        /// WeChat data directory; default: `db_path` from the config, else the usual locations
        root: Option<String>,
    },
}

/// 运行 `db` 中不是读取的子命令（`db scan`、`db check`）；其余的由 `read_of` 作为读取运行。
pub(crate) fn handle_db(command: &DbCommand, hub: &ServiceHub) -> AppResult<Value> {
    match &command.command {
        DbSubcommand::Scan { root } => Ok(json!(hub.db_scan(root))),
        DbSubcommand::Check => Ok(json!(hub.db_check()?)),
        DbSubcommand::Detect | DbSubcommand::Test | DbSubcommand::Wxid { .. } => {
            unreachable!("a read")
        }
    }
}

/// `db check` 给人看的回答：读了多少，再逐项列出未识别项和次数，有标签名的在下一行列出；回答读不出时为 `None`。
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
        return Some(out);
    }
    out.push_str(&paint.paint(Role::Strong, tr("Not recognized:", "不认识的：")));
    out.push('\n');
    for item in &check.items {
        let count = counted(item).replace("{n}", &item.count.to_string());
        out.push_str(&format!(
            "  {}{}\n",
            describe(item),
            paint.paint(Role::Muted, &count)
        ));
        if !item.tags.is_empty() {
            out.push_str(&format!(
                "    {}\n",
                paint.paint(Role::Muted, &item.tags.join(" "))
            ));
        }
    }
    Some(out)
}

/// 未识别项的次数和它数的是什么，`{n}` 是次数。
fn counted(item: &UnrecognizedItem) -> &'static str {
    match item.kind {
        UnrecognizedKind::LocalType | UnrecognizedKind::AppType | UnrecognizedKind::MessageXml => {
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
