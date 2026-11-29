//! WeFlow 的命令行 `weflow`，以及它的命令 API `weflow serve`。
//!
//! 本文件是入口：分配器、解析后的命令的分派，以及运行结果的汇总和退出码。
//! 每个子命令在 `commands` 下自己的模块里定义和执行。

use std::process::ExitCode;

#[cfg(feature = "alloc-stats")]
mod alloc_stats;
mod cli;
mod commands;
mod files;
mod help_style;
mod i18n;
mod launch;
mod numbers;
mod reads;
mod serve_api;
mod served;
mod stop;
mod term;
mod views;

use cli::{Cli, Commands, LangArg};
use commands::analytics::handle_analytics;
use commands::backup::handle_backup;
use commands::cache::{handle_cache, CacheCommand, CacheSubcommand};
use commands::chat::handle_chat;
use commands::config::{
    apply_progress_settings, handle_config, warn_if_open_to_others, ConfigCommand, ConfigSubcommand,
};
use commands::db::{handle_db, DbCommand, DbSubcommand};
use commands::export::handle_export;
use commands::group::handle_group;
use commands::image::{AutoDownloadSubcommand, ImageCommand, ImageSubcommand};
use commands::insight::handle_insight;
use commands::key::{handle_key, key_summary, KeyCommand, KeySubcommand};
use commands::report::handle_report;
use commands::serve::{config_whitelist, handle_serve};
use commands::sns::handle_sns;
use commands::video::VideoSubcommand;
use commands::web::handle_web;
use reads::{json_document, read_of};

use serde_json::{json, Value};
use tracing_subscriber::EnvFilter;
use weflow_core::colour::{Paint, Role, Stream};
use weflow_core::config::{AppContext, ConfigStore};
use weflow_core::error::{AppError, AppResult};
use weflow_core::output::success;
use weflow_core::services::ServiceHub;

/// 导出在一个线程上读取行，在另一个线程上释放它们；用系统的分配器（尤其是 glibc）时，
/// 这样跨线程交接的开销比与之并行的解析还大（#14）。
#[cfg(not(feature = "alloc-stats"))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// 同样是 mimalloc，另外为基准测试统计每次分配（#513）。
#[cfg(feature = "alloc-stats")]
#[global_allocator]
static ALLOCATOR: alloc_stats::Counting = alloc_stats::Counting;

/// Windows 上 mimalloc 边用边向系统提交（commit）内存，导出时会一再提交新的页：
/// 在 20 万条消息的群上多出约 40 万次缺页和 1.2 秒的内核时间，足以让 SQL 导出比用系统的分配器还慢。
/// 启动时预留并提交一块 arena，mimalloc 先用它，用完才再向系统要，就没有这些开销；
/// 128 MiB 与 1 GiB 的效果相同（#45）。
#[cfg(windows)]
const RESERVED_ARENA: usize = 128 << 20;

/// 启动时为 mimalloc 预留并提交 [`RESERVED_ARENA`] 大小的 arena。
#[cfg(windows)]
fn reserve_allocator_arena() {
    extern "C" {
        // mimalloc 自己的函数，随 `mimalloc` crate 一起链接进来
        fn mi_reserve_os_memory(
            size: usize,
            commit: bool,
            allow_large: bool,
        ) -> std::os::raw::c_int;
    }
    // 设了 `MIMALLOC_RESERVE_OS_MEMORY` 时，mimalloc 在启动时自己预留 arena（用的是同一个调用）
    if std::env::var_os("MIMALLOC_RESERVE_OS_MEMORY").is_none() {
        // 预留失败时 mimalloc 照常边用边向系统要内存，与不预留时一样
        // SAFETY: 这是 mimalloc 自己的函数，签名与上面的声明一致；它只接受一个大小和两个标志。
        unsafe { mi_reserve_os_memory(RESERVED_ARENA, true, true) };
    }
}

const VERSION: &str = env!("WEFLOW_VERSION");

#[tokio::main]
async fn main() -> ExitCode {
    // 在 `main` 返回时最后丢弃：这时的计数涵盖整个命令
    #[cfg(feature = "alloc-stats")]
    let _alloc_report = alloc_stats::Report;
    #[cfg(windows)]
    reserve_allocator_arena();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let Cli {
        json,
        progress,
        verbose,
        ascii,
        command,
    } = i18n::parse(launch::args());
    // 由 `serve` 运行的命令从 stdin 取得服务已经派生出的页密钥（见 `serve_api::child::spawn`）
    if std::env::var_os(served::KEYS_ON_STDIN).is_some() {
        let mut stdin = std::io::stdin();
        let mut keys = Vec::new();
        if !std::io::IsTerminal::is_terminal(&stdin)
            && std::io::Read::read_to_end(&mut stdin, &mut keys).is_ok()
        {
            weflow_core::page_keys::import_keys(&keys);
        }
    }
    weflow_core::output::set_json_output(json);
    let progress = if progress {
        weflow_core::output::ProgressMode::Ndjson
    } else {
        weflow_core::output::ProgressMode::Auto
    };
    weflow_core::output::set_progress_mode(progress);
    let summary = Summary::of(&command);
    let view = if json || verbose {
        None
    } else {
        views::View::of(&command)
    };
    let outcome = run(command, progress, view.as_ref()).await;
    // 在 `sudo` 下运行时，把 root 写出的配置和缓存文件交还给调用者（#855）
    weflow_core::sudo_caller::hand_back();
    weflow_core::output::finish_progress();
    if json {
        let (doc, exit) = json_document(outcome.map(|answer| answer.data));
        return answered(weflow_core::output::print(&format!("{doc}\n")), exit);
    }
    let glyphs = if ascii {
        views::Glyphs::Ascii
    } else {
        views::Glyphs::Unicode
    };
    match outcome {
        Ok(Answer { data, names }) => answered(
            print_response(&success(data), summary, view.as_ref(), &names, glyphs),
            0,
        ),
        Err(err) => {
            print_failure(&err);
            ExitCode::from(exit_status(err.exit_code))
        }
    }
}

/// 命令的回答，以及它的视图为其中的用户名显示的名字。
struct Answer {
    data: Value,
    names: views::Names,
}

impl From<Value> for Answer {
    fn from(data: Value) -> Self {
        Self {
            data,
            names: views::Names::new(),
        }
    }
}

/// 运行 `command`；要用 `view` 显示的读取按视图的需要读取，并查出视图要显示的名字。
async fn run(
    command: Commands,
    progress: weflow_core::output::ProgressMode,
    view: Option<&views::View>,
) -> AppResult<Answer> {
    let ctx = AppContext::new(VERSION)?;
    let config =
        ConfigStore::load(&ctx.config_path).map_err(|err| AppError::config(format!("{err:#}")))?;

    apply_progress_settings(&config, progress);
    if matches!(
        command,
        Commands::Config(ConfigCommand {
            command: ConfigSubcommand::Path
        }) | Commands::Db(DbCommand {
            command: DbSubcommand::Test
        })
    ) {
        warn_if_open_to_others(&ctx);
    }

    match read_of(command) {
        Ok(read) => {
            let hub = ServiceHub::new(ctx, config);
            let Some(view) = view else {
                return read.run(&hub).map(Answer::from);
            };
            let data = view.read(read).run(&hub)?;
            let names = view.names(&hub, &data);
            Ok(Answer { data, names })
        }
        Err(command) => run_command(command, ctx, config).await.map(Answer::from),
    }
}

/// 运行不是读取的命令。
async fn run_command(
    command: Commands,
    ctx: AppContext,
    mut config: ConfigStore,
) -> AppResult<Value> {
    let command = match command {
        Commands::Config(command) => return handle_config(command, &ctx, &mut config),
        Commands::Lang { lang } => {
            let code = match lang {
                LangArg::En => "en",
                LangArg::Zh => "zh",
            };
            ConfigStore::update(&ctx.config_path, |config| {
                config.lang = Some(code.to_string());
                Ok(())
            })?;
            return Ok(json!(weflow_core::contract::LangSaved {
                lang: code.to_string()
            }));
        }
        Commands::Cache(command) => return handle_cache(&command, &ctx, &mut config),
        command => command,
    };

    let config_path = ctx.config_path.clone();
    let hub = ServiceHub::new(ctx, config);
    match command {
        Commands::Db(command) => handle_db(&command, &hub),
        Commands::Chat(command) => handle_chat(command, &hub).await,
        Commands::Key(command) => handle_key(&command, &hub, &config_path),
        Commands::Export(command) => handle_export(command, &hub).await,
        Commands::Analytics(command) => handle_analytics(&command, &hub),
        Commands::Group(command) => handle_group(&command, &hub),
        Commands::Report(command) => handle_report(&command, &hub),
        Commands::Sns(command) => handle_sns(command, &hub).await,
        Commands::Insight(command) => handle_insight(command, &hub).await,
        Commands::Image(ImageCommand {
            command: ImageSubcommand::AutoDownload { command },
        }) => match command {
            AutoDownloadSubcommand::Start { whitelist } => {
                let svc = weflow_core::image_download::ImageAutoDownload::new();
                let list = if whitelist.is_empty() {
                    config_whitelist(&hub)
                } else {
                    whitelist
                };
                if !weflow_core::image_download::supported() {
                    return Err(AppError::runtime(
                        "image auto download is only supported on Windows x64",
                    ));
                }
                // 挂钩之前接管停止的请求：之后来的请求都先摘掉钩子再退出（#1390）
                let stop_requested = stop::listen();
                if let Err(reason) = svc.start(list) {
                    // 钩子自己给出的无法挂钩微信的原因
                    return Err(AppError::runtime(reason));
                }
                weflow_core::output::event(
                    json!({ "type": "auto_download_started", "status": svc.status() }),
                );
                let running = weflow_core::status::begin(weflow_core::locale::tr(
                    "Image auto download is running; press Ctrl+C to stop it…",
                    "原图自动下载运行中，按 Ctrl+C 停止…",
                ));
                stop_requested.await;
                svc.stop();
                running.finish(weflow_core::locale::tr("stopped", "已停止"), Role::Success);
                Ok(json!(weflow_core::contract::AutoDownloadStopped {
                    stopped: true
                }))
            }
            // 这个进程没有运行钩子；`serve` 为自己运行的钩子自行回答这个请求
            AutoDownloadSubcommand::Status => {
                Ok(json!(weflow_core::contract::AutoDownloadStatus {
                    is_hooked: false,
                    pid: None,
                    supported: weflow_core::image_download::supported(),
                }))
            }
        },
        Commands::Image(command) => Ok(match &command.command {
            ImageSubcommand::AutoDownload { .. } => unreachable!("handled above"),
            ImageSubcommand::Decrypt { target, force } => {
                json!(hub.image_decrypt(&target.payload(*force)).into_answer()?)
            }
            ImageSubcommand::ResolveCache { target } => {
                json!(hub
                    .image_resolve_cache(&target.payload(false))
                    .into_answer()?)
            }
            ImageSubcommand::ResolveBatch { payloads_json } => {
                let list: Vec<Value> = serde_json::from_str(payloads_json).map_err(|e| {
                    AppError::usage(format!("payloads_json must be a JSON array: {e}"))
                })?;
                let payloads: Vec<_> = list
                    .iter()
                    .map(weflow_core::services::ImagePayload::from_json)
                    .collect();
                json!(hub.image_resolve_cache_batch(&payloads))
            }
        }),
        Commands::Video(command) => match &command.command {
            VideoSubcommand::Info {
                md5,
                no_poster,
                no_data_url,
            } => Ok(json!(hub.video_info(
                md5,
                !*no_poster,
                if *no_data_url {
                    weflow_core::video::PosterFormat::FileUrl
                } else {
                    weflow_core::video::PosterFormat::DataUrl
                },
            )?)),
            VideoSubcommand::ParseMd5 { content } => Ok(json!(weflow_core::contract::VideoMd5 {
                md5: weflow_core::video::parse_video_md5(content),
            })),
        },
        Commands::Serve(command) => handle_serve(command, &hub).await,
        Commands::Web(command) => handle_web(&command, &hub).await,
        Commands::Backup(command) => handle_backup(&command, &hub),
        Commands::Biz(_) => unreachable!("a read"),
        Commands::Cache(_) | Commands::Config(_) | Commands::Lang { .. } => unreachable!(),
    }
}

/// 一次运行的退出状态：回答的退出码为 `code`，`written` 是把回答写到 stdout 的结果。
/// 写不出回答本身就是一个失败，在 stderr 上报告；没有人再读的输出不算失败（见 `weflow_core::output::print`）。
fn answered(written: std::io::Result<()>, code: u8) -> ExitCode {
    if let Err(err) = written {
        print_failure(&AppError::runtime(format!(
            "{}{err}",
            weflow_core::locale::tr("cannot write the output: ", "无法写出结果：")
        )));
        return ExitCode::from(code.max(1));
    }
    ExitCode::from(code)
}

/// 供人阅读的输出：只有数据本身，不带 `{success, data}` 的外层。依次选用命令自己的措辞、
/// 它的 `view`（视图的附注写到 stderr），都没有时按 `weflow_core::render` 显示任意回答的方式显示。
fn print_response(
    response: &weflow_core::output::CliResponse<Value>,
    summary: Option<Summary>,
    view: Option<&views::View>,
    names: &views::Names,
    glyphs: views::Glyphs,
) -> std::io::Result<()> {
    #[expect(clippy::expect_used, reason = "由 JSON 值和字符串组成的文档总能序列化")]
    let mut value = serde_json::to_value(response).expect("a response serializes");
    weflow_core::locale::localize_json(&mut value);
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    let paint = Paint::of(Stream::Stdout);
    if let Some(text) = summary.and_then(|summary| key_summary(summary, &data, paint)) {
        return weflow_core::output::print(&text);
    }
    let shown = view.and_then(|view| view.render(&data, names, &views::Style::of_run(glyphs)));
    let Some(shown) = shown else {
        return weflow_core::output::print(&weflow_core::render::render(&data, paint));
    };
    weflow_core::output::print(&shown.body)?;
    if let Some(note) = shown.note {
        // 附注写不到 stderr 时，回答本身仍然完整
        let _ = weflow_core::output::eprint(&note);
    }
    Ok(())
}

/// 终端用自己的措辞显示回答的命令，以及用哪种措辞：在命令运行之前选定，因为运行会取走命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Summary {
    /// 在显示「正在运行」的那一行上写出结果后结束的命令（`image auto-download start`）。
    AlreadySaid,
    /// `cache list`、`cache clear` 和 `cache clear-account`。
    Cache(CacheShown),
    /// `config set`、`unset`、`clear` 和 `remove-profile`，成功时不输出：配置文件的路径不是新信息。
    /// 键的拼写与 WeFlow 读取的某个键相近时指出那个键，`remove-profile` 没有确认时说明已取消。
    ConfigSaved,
    /// `db detect`：只列出存在的数据目录。
    DbDetect,
    /// `db wxid`：找到的账号的 wxid。
    DbWxid,
    /// `key` 的子命令。
    Key(KeyShown),
}

/// `cache` 的哪一种回答：缓存的列表，或者清理的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheShown {
    List,
    Cleared,
    /// `cache clear-account`：清理之后还把账号移出了档案。
    AccountCleared,
}

/// `key` 的哪一个子命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyShown {
    Db,
    Image,
    ImageMem,
    Processes,
}

impl Summary {
    /// `command` 的回答用哪种措辞显示；照原样显示时为 `None`。
    fn of(command: &Commands) -> Option<Self> {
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
                DbSubcommand::Detect => Self::DbDetect,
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
}

/// 错误的退出码对应的进程退出状态；0 到 255 以外的退出码记为 1，而不是截断回绕（256 会被当成成功）。
fn exit_status(code: i32) -> u8 {
    u8::try_from(code).unwrap_or(1)
}

/// 在 stderr 上显示错误和它的细节。
fn print_failure(err: &AppError) {
    let details = err.details.as_ref();
    // 写不到 stderr 的失败也没有别处可写
    let _ = weflow_core::output::eprint(&weflow_core::render::render_error(
        &err.message,
        details,
        Paint::of(Stream::Stderr),
    ));
}
