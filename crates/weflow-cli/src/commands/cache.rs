//! `weflow cache`：WeFlow 的缓存占了多少空间，以及清理缓存（先确认，或用 `--dry-run` 只列出不删除）。

use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::summary::CacheShown;
use crate::term::{align_columns, ask_yes, can_ask, format_bytes};
use serde_json::{json, Value};
use weflow_core::colour::{Paint, Role, Stream};
use weflow_core::config::{AppContext, ConfigStore};
use weflow_core::contract::{CachePart, PlannedRemoval, RemovalPlan};
use weflow_core::error::{AppError, AppResult};
use weflow_core::render::labelled;
use weflow_core::services::ServiceHub;

#[derive(Args, Debug)]
pub(crate) struct CacheCommand {
    #[command(subcommand)]
    pub(crate) command: CacheSubcommand,
}

#[derive(Subcommand, Debug)]
pub(crate) enum CacheSubcommand {
    /// Show each part of the cache: the option of `cache clear` that removes it, its size and where it is
    List,
    /// Remove the chosen parts of the cache; shows what goes and asks for y first
    Clear(CacheClearArgs),
    /// Remove WeFlow's data of the current account and take the account out of this profile
    ///
    /// The account's cached images, voices, stickers, Moments, analytics, group hints and key fingerprints are
    /// removed, with its AI insight records, then db_path, wxid, decrypt_key and the image keys of the profile. Shows
    /// what goes and asks for y first. WeChat's own files are never touched.
    ClearAccount {
        /// Folder of exports; files and folders named after the account are removed too. Repeat for several
        #[arg(long = "exports-dir")]
        exports_dir: Vec<PathBuf>,
        /// Do not ask before removing
        #[arg(short = 'y', long)]
        yes: bool,
        /// Only list what would be removed, with its size; remove nothing
        #[arg(long, conflicts_with = "yes")]
        dry_run: bool,
    },
}

#[derive(Args, Debug)]
pub(crate) struct CacheClearArgs {
    /// Decrypted images
    #[arg(long)]
    images: bool,
    /// Decoded voice messages
    #[arg(long)]
    voices: bool,
    /// Stickers
    #[arg(long)]
    emojis: bool,
    /// Images and videos of Moments
    #[arg(long)]
    sns: bool,
    /// The analytics aggregate earlier versions kept
    #[arg(long)]
    analytics: bool,
    /// Files `serve` returns for `?return=file`, and the desktop app's `api-media` and `push-avatar-files`
    #[arg(long)]
    api: bool,
    /// Fingerprints of keys that worked; the next command checks the key again
    #[arg(long)]
    keys: bool,
    /// Runtime directories earlier versions unpacked, and the ffmpeg builds they installed in ffmpeg/
    #[arg(long)]
    runtime: bool,
    /// WebUI versions downloaded by `weflow web` and `serve`; the ones running servers show are kept
    #[arg(long)]
    web: bool,
    /// Every part above
    #[arg(long)]
    all: bool,
    /// Do not ask before removing
    #[arg(short = 'y', long)]
    yes: bool,
    /// Only list what would be removed, with its size; remove nothing
    #[arg(long, conflicts_with = "yes")]
    dry_run: bool,
}

impl CacheClearArgs {
    /// 选中的缓存部分，按 `CachePart::ALL` 的顺序排列；`--all` 选中全部。
    fn parts(&self) -> Vec<CachePart> {
        // 顺序与 `CachePart::ALL` 一致
        let chosen = [
            self.images,
            self.voices,
            self.emojis,
            self.sns,
            self.analytics,
            self.api,
            self.keys,
            self.runtime,
            self.web,
        ];
        CachePart::ALL
            .into_iter()
            .zip(chosen)
            .filter(|&(_, on)| on || self.all)
            .map(|(part, _)| part)
            .collect()
    }
}

/// `weflow cache …`；`clear-account` 还会修改档案，所以在建立共用的 `ServiceHub` 之前运行。
pub(crate) fn handle_cache(
    command: &CacheCommand,
    ctx: &AppContext,
    config: &mut ConfigStore,
) -> AppResult<Value> {
    use weflow_core::contract::{CacheCleared, Cancelled};
    use weflow_core::locale::tr;
    use weflow_core::services::disk_usage;

    let hub = &ServiceHub::new(ctx.clone(), config.clone());
    match &command.command {
        CacheSubcommand::List => unreachable!("a read"),
        CacheSubcommand::Clear(args) => {
            let parts = args.parts();
            if parts.is_empty() {
                let options: Vec<String> = CachePart::ALL
                    .iter()
                    .map(|p| format!("--{}", p.name()))
                    .chain(["--all".to_string()])
                    .collect();
                return Err(AppError::usage(format!(
                    "choose what to clear: {}\n`weflow cache list` shows each part.",
                    options.join(", ")
                )));
            }
            let targets: Vec<RemovalTarget> = parts
                .iter()
                .flat_map(|&part| {
                    hub.cache_part_paths(part)
                        .into_iter()
                        .filter(|p| p.exists())
                        .map(move |path| RemovalTarget {
                            label: cache_part_label(part),
                            bytes: hub.cache_path_usage(&path).0,
                            path,
                        })
                })
                .collect();
            if args.dry_run {
                return Ok(json!(removal_plan(targets, &[])));
            }
            if targets.is_empty() {
                return Ok(json!(CacheCleared {
                    removed_paths: Vec::new(),
                    freed_bytes: 0,
                    warnings: Vec::new(),
                }));
            }
            if !confirm_removal(tr("About to remove:", "将要清理："), &targets, args.yes)? {
                return Ok(json!(Cancelled { cancelled: true }));
            }
            Ok(json!(hub.cache_clear(&parts)))
        }
        CacheSubcommand::ClearAccount {
            exports_dir,
            yes,
            dry_run,
        } => {
            let targets: Vec<RemovalTarget> = hub
                .account_data_paths(exports_dir)?
                .into_iter()
                .map(|path| RemovalTarget {
                    label: "",
                    bytes: disk_usage(&path).0,
                    path,
                })
                .collect();
            if *dry_run {
                return Ok(json!(removal_plan(targets, &ACCOUNT_KEYS)));
            }
            let heading = tr(
                "About to remove these files and take the account out of the profile: db_path, wxid, decrypt_key and the image keys go.",
                "将要删除以下文件，并把当前账号移出配置档案：db_path、wxid、decrypt_key 和图片密钥会被删除。",
            );
            if !confirm_removal(heading, &targets, *yes)? {
                return Ok(json!(Cancelled { cancelled: true }));
            }
            let result = hub.clear_current_account_data(exports_dir)?;
            // 把账号移出这个档案
            ConfigStore::update(&ctx.config_path, |config| {
                for key in ACCOUNT_KEYS {
                    config.unset_key(None, key)?;
                }
                Ok(())
            })?;
            Ok(json!(result))
        }
    }
}

/// `cache clear-account` 从档案中去掉的键。
const ACCOUNT_KEYS: [&str; 5] = [
    "db_path",
    "wxid",
    "decrypt_key",
    "image_xor_key",
    "image_aes_key",
];

/// `--dry-run`（#215）：`cache clear` / `cache clear-account` 将会删除的内容和将会去掉的档案键，
/// 供网页在删除之前先询问用户。
fn removal_plan(targets: Vec<RemovalTarget>, keys: &[&str]) -> RemovalPlan {
    RemovalPlan {
        dry_run: true,
        bytes: targets.iter().map(|t| t.bytes).sum(),
        paths: targets
            .into_iter()
            .map(|t| PlannedRemoval {
                path: t.path,
                bytes: t.bytes,
            })
            .collect(),
        profile_keys: keys.iter().map(|k| k.to_string()).collect(),
    }
}

/// `cache clear` / `cache clear-account` 将要删除的一个文件或文件夹。
struct RemovalTarget {
    /// 所属缓存部分的名字；`clear-account` 的为空。
    label: &'static str,
    bytes: u64,
    path: PathBuf,
}

/// 缓存部分在终端上显示的名字。
fn cache_part_label(part: CachePart) -> &'static str {
    use weflow_core::locale::tr;
    match part {
        CachePart::Images => tr("images", "图片"),
        CachePart::Voices => tr("voices", "语音"),
        CachePart::Emojis => tr("stickers", "表情"),
        CachePart::Sns => tr("Moments", "朋友圈"),
        CachePart::Analytics => tr("analytics", "统计"),
        CachePart::Api => tr("HTTP API", "API 导出"),
        CachePart::Keys => tr("key fingerprints", "密钥指纹"),
        CachePart::Runtime => tr("old runtime files", "旧运行时文件"),
        CachePart::Web => tr("WebUI versions", "网页版本"),
    }
}

/// 在 stderr 上的 `heading` 下面列出 `targets` 并要求输入 `y`：只有 `y` 或 `yes` 才继续，
/// 其他回答（包括直接按 Enter）都算不同意。`yes` 跳过提问；没有可以提问的终端时必须给出 `yes`，否则返回用法错误。
fn confirm_removal(heading: &str, targets: &[RemovalTarget], yes: bool) -> AppResult<bool> {
    use weflow_core::locale::tr;

    if yes {
        return Ok(true);
    }
    if !can_ask() {
        return Err(AppError::usage("this removes files; add --yes to confirm"));
    }
    let paint = Paint::of(Stream::Stderr);
    let mut text = format!("{}\n", paint.paint(Role::Strong, heading));
    if targets.is_empty() {
        text.push_str(&format!(
            "  {}\n",
            paint.paint(Role::Muted, tr("No files.", "没有文件。"))
        ));
    }
    let rows: Vec<Vec<String>> = targets
        .iter()
        .map(|t| {
            vec![
                t.label.to_string(),
                format_bytes(t.bytes),
                t.path.display().to_string(),
            ]
        })
        .collect();
    for line in align_columns(&rows) {
        text.push_str(&format!("  {line}\n"));
    }
    text.push_str(tr(
        "Remove them? Type y to confirm, anything else cancels: ",
        "确认清理？输入 y 确认，其他输入取消：",
    ));
    ask_yes(&text)
}

/// `cache list` 显示为加粗表头下的表格；`cache clear` / `clear-account` 用绿色写出清理的结果，路径为灰色。
pub(crate) fn cache_summary(shown: CacheShown, data: &Value, paint: Paint) -> Option<String> {
    use weflow_core::locale::tr;
    let success = |text: &str| paint.paint(Role::Success, text);
    match shown {
        CacheShown::List => {
            let header = [
                tr("Part", "部分"),
                tr("Option", "选项"),
                tr("Size", "大小"),
                tr("Path", "路径"),
            ];
            let mut rows: Vec<Vec<String>> = vec![header.iter().map(|h| h.to_string()).collect()];
            for (part, item) in CachePart::ALL.iter().zip(data.as_array()?) {
                let paths: Vec<String> = item["paths"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                rows.push(vec![
                    cache_part_label(*part).to_string(),
                    format!("--{}", part.name()),
                    format_bytes(item["bytes"].as_u64().unwrap_or(0)),
                    // 每个路径一行，都在表头下方对齐
                    paths.join("\n"),
                ]);
            }
            let mut lines = align_columns(&rows).into_iter();
            let mut out = format!("{}\n", paint.paint(Role::Strong, &lines.next()?));
            lines.for_each(|l| out.push_str(&format!("{l}\n")));
            Some(out)
        }
        CacheShown::Cleared | CacheShown::AccountCleared => {
            if data["dryRun"] == true {
                let paths = data["paths"].as_array()?;
                let mut out = String::from(if paths.is_empty() {
                    tr("Nothing would be removed.\n", "没有需要清理的文件。\n")
                } else {
                    tr("Would remove:\n", "将会清理：\n")
                });
                let rows: Vec<Vec<String>> = paths
                    .iter()
                    .map(|p| {
                        vec![
                            format_bytes(p["bytes"].as_u64().unwrap_or(0)),
                            p["path"].as_str().unwrap_or("").to_string(),
                        ]
                    })
                    .collect();
                for line in align_columns(&rows) {
                    out.push_str(&format!("  {line}\n"));
                }
                return Some(out);
            }
            if data["cancelled"] == true {
                return Some(format!(
                    "{}\n",
                    tr(
                        "Cancelled; nothing was removed.",
                        "已取消，没有删除任何文件。"
                    )
                ));
            }
            let removed: Vec<&str> = data["removedPaths"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let mut out = String::new();
            if removed.is_empty() {
                out.push_str(tr("Nothing to remove.\n", "没有需要清理的文件。\n"));
            } else {
                out.push_str(&format!("{}\n", success(tr("Removed:", "已清理："))));
                removed.iter().for_each(|p| {
                    out.push_str(&format!("  {}\n", paint.paint(Role::Muted, p)));
                });
            }
            if let Some(freed) = data["freedBytes"].as_u64().filter(|&b| b > 0) {
                out.push_str(&format!(
                    "{}\n",
                    success(
                        &tr("Freed {size}", "共释放 {size}")
                            .replace("{size}", &format_bytes(freed))
                    )
                ));
            }
            if shown == CacheShown::AccountCleared {
                out.push_str(&format!(
                    "{}\n",
                    success(tr(
                        "The account was taken out of the profile.",
                        "已把当前账号移出配置档案。",
                    ))
                ));
            }
            for warning in data["warnings"].as_array().into_iter().flatten() {
                out.push_str(&labelled(
                    tr("warning:", "警告："),
                    Role::Warning,
                    warning.as_str().unwrap_or_default(),
                    paint,
                ));
            }
            Some(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn cache_clear_options_pick_their_parts() {
        let parse = |args: &[&str]| {
            let cli = Cli::try_parse_from(["weflow", "cache", "clear"].iter().chain(args)).unwrap();
            match cli.command {
                Commands::Cache(CacheCommand {
                    command: CacheSubcommand::Clear(args),
                }) => args.parts(),
                other => panic!("{other:?}"),
            }
        };
        assert!(parse(&[]).is_empty());
        assert_eq!(
            parse(&["--voices", "--images", "-y"]),
            [CachePart::Images, CachePart::Voices]
        );
        assert_eq!(parse(&["--keys"]), [CachePart::Keys]);
        assert_eq!(parse(&["--runtime"]), [CachePart::Runtime]);
        assert_eq!(parse(&["--all"]), CachePart::ALL);
        assert_eq!(parse(&["--all", "--images"]), CachePart::ALL);
    }
}
