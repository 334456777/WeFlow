//! 终端用自己的措辞显示回答的命令（`cache`、`config`、`db`、`key` 和 `image auto-download start`）：
//! [`Summary::of`] 在命令运行之前选定措辞，[`Summary::render`] 按它写出回答。

use serde_json::Value;
use weflow_core::colour::{Paint, Role};
use weflow_core::render::{field, labelled};

use crate::cli::Commands;
use crate::commands::cache::{cache_summary, CacheCommand, CacheSubcommand};
use crate::commands::config::{ConfigCommand, ConfigSubcommand};
use crate::commands::db::{check_summary, unrecognized_summary, DbCommand, DbSubcommand};
use crate::commands::image::{AutoDownloadSubcommand, ImageCommand, ImageSubcommand};
use crate::commands::key::{keys_summary, KeyCommand, KeySubcommand};

/// 终端用自己的措辞显示回答的命令，以及用哪种措辞：在命令运行之前选定，因为运行会取走命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Summary {
    /// 在显示「正在运行」的那一行上写出结果后结束的命令（`image auto-download start`）。
    AlreadySaid,
    /// `cache list`、`cache clear` 和 `cache clear-account`。
    Cache(CacheShown),
    /// `config set`、`unset`、`clear` 和 `remove-profile`，成功时不输出：配置文件的路径不是新信息。
    /// 键的拼写与 WeFlow 读取的某个键相近时指出那个键，`remove-profile` 没有确认时说明已取消。
    ConfigSaved,
    /// `db check`：读了多少，以及未识别项。
    DbCheck,
    /// `db detect`：只列出存在的数据目录。
    DbDetect,
    /// `db unrecognized`：未识别项和它们的报告。
    DbUnrecognized,
    /// `db wxid`：找到的账号的 wxid。
    DbWxid,
    /// `key` 的子命令。
    Key(KeyShown),
}

/// `cache` 的哪一种回答：缓存的列表，或者清理的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheShown {
    List,
    Cleared,
    /// `cache clear-account`：清理之后还把账号移出了档案。
    AccountCleared,
}

/// `key` 的哪一个子命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyShown {
    Db,
    Image,
    ImageMem,
    Processes,
}

impl Summary {
    /// `command` 的回答用哪种措辞显示；照原样显示时为 `None`。
    pub(crate) fn of(command: &Commands) -> Option<Self> {
        Some(match command {
            Commands::Cache(CacheCommand { command }) => Self::Cache(match command {
                CacheSubcommand::List => CacheShown::List,
                CacheSubcommand::Clear(_) => CacheShown::Cleared,
                CacheSubcommand::ClearAccount { .. } => CacheShown::AccountCleared,
            }),
            Commands::Config(ConfigCommand {
                command:
                    ConfigSubcommand::Set { .. }
                    | ConfigSubcommand::Unset { .. }
                    | ConfigSubcommand::Clear
                    | ConfigSubcommand::RemoveProfile { .. },
            }) => Self::ConfigSaved,
            Commands::Db(DbCommand { command }) => match command {
                DbSubcommand::Check(_) => Self::DbCheck,
                DbSubcommand::Detect => Self::DbDetect,
                DbSubcommand::Unrecognized => Self::DbUnrecognized,
                DbSubcommand::Wxid { .. } => Self::DbWxid,
                _ => return None,
            },
            Commands::Image(ImageCommand {
                command:
                    ImageSubcommand::AutoDownload {
                        command: AutoDownloadSubcommand::Start { .. },
                    },
            }) => Self::AlreadySaid,
            Commands::Key(KeyCommand { command }) => Self::Key(match command {
                KeySubcommand::Db { .. } => KeyShown::Db,
                KeySubcommand::Image { .. } => KeyShown::Image,
                KeySubcommand::ImageMem { .. } => KeyShown::ImageMem,
                KeySubcommand::Processes => KeyShown::Processes,
            }),
            _ => return None,
        })
    }

    /// 用这种措辞写出命令的回答 `data`；照原样显示时为 `None`。
    pub(crate) fn render(self, data: &Value, paint: Paint) -> Option<String> {
        use weflow_core::locale::tr;
        let field = |name: &str, value: &str| field(name, value, paint);
        match self {
            Self::AlreadySaid => Some(String::new()),
            Self::Cache(shown) => cache_summary(shown, data, paint),
            // 不输出，除非键的拼写与 WeFlow 读取的某个键相近（#813），或者 `remove-profile` 没有确认
            Self::ConfigSaved if data["cancelled"] == true => Some(format!(
                "{}\n",
                tr(
                    "Cancelled; the profile was not removed.",
                    "已取消，没有删除档案。"
                )
            )),
            Self::ConfigSaved => Some(match data["didYouMean"].as_str() {
                Some(known) => labelled(
                    tr("warning:", "警告："),
                    Role::Warning,
                    &tr(
                        "saved, but WeFlow does not read this key\nDid you mean {known}?",
                        "已保存，但 WeFlow 不读取这个键\n是否想写 {known}？",
                    )
                    .replace("{known}", known),
                    paint,
                ),
                None => String::new(),
            }),
            Self::DbCheck => check_summary(data, paint),
            Self::DbUnrecognized => unrecognized_summary(data, paint),
            Self::DbDetect => {
                // 只列出存在的目录，标签写成保存它的设置的名字（`db_path:`）
                let found: Vec<&str> = data["candidates"]
                    .as_array()?
                    .iter()
                    .filter(|c| c["exists"] == true)
                    .filter_map(|c| c["path"].as_str())
                    .collect();
                Some(if found.is_empty() {
                    format!(
                        "{}\n",
                        tr("No WeChat data directory found", "未找到微信数据目录")
                    )
                } else {
                    found.iter().map(|p| field("db_path:", p)).collect()
                })
            }
            Self::DbWxid => {
                let accounts = data["accounts"].as_array()?;
                Some(match accounts.as_slice() {
                    [one] => field("wxid:", one["wxid"].as_str()?),
                    many => many
                        .iter()
                        .map(|a| {
                            field(
                                "wxid:",
                                &format!(
                                    "{}  {}",
                                    a["wxid"].as_str().unwrap_or(""),
                                    paint.paint(Role::Muted, a["path"].as_str().unwrap_or(""))
                                ),
                            )
                        })
                        .collect(),
                })
            }
            Self::Key(shown) => keys_summary(shown, data, paint),
        }
    }
}
