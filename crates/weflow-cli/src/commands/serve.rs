//! `weflow serve`：命令 API 和 WebUI，带 `--insight` 时还有 AI 见解引擎，在 Windows x64 上还有原图自动下载的钩子；
//! 以及它与 `image auto-download` 共用的白名单。

use std::path::PathBuf;

use clap::Args;

use crate::commands::insight::print_insight;

use super::web::{open_in_browser, query_escape, serve_webui, web_backend};
use crate::serve_api;
use serde_json::{json, Value};
use weflow_core::config::keys::{self, ListenHost};
use weflow_core::error::{AppError, AppResult};
use weflow_core::services::ServiceHub;

#[derive(Args, Debug)]
pub(crate) struct ServeCommand {
    /// Run the AI insight engine
    #[arg(long)]
    insight: bool,
    /// Listen address; default: 127.0.0.1. On a loopback address the command API only answers requests to
    /// localhost, 127.0.0.1 or ::1.
    #[arg(long)]
    host: Option<String>,
    /// Listen port; default: 18108.
    #[arg(long, value_parser = clap::value_parser!(u16).range(keys::SERVE_PORT.min..=keys::SERVE_PORT.max))]
    port: Option<u16>,
    /// Access token for the HTTP API; default: `http_api_token` from the config. Without one the command API
    /// makes one up for each run. An empty one counts as none.
    #[arg(long, env = "WEFLOW_HTTP_TOKEN", hide_env_values = true)]
    api_token: Option<String>,
    /// Tasks the command API runs at once, the `POST` commands such as exports, keys and backups;
    /// more are queued or refused. Default: 1
    #[arg(long, value_parser = clap::value_parser!(u16).range(keys::SERVE_MAX_TASKS.min..=keys::SERVE_MAX_TASKS.max))]
    max_tasks: Option<u16>,
    /// Other commands the command API runs at once; default: the number of CPUs
    #[arg(long, value_parser = clap::value_parser!(u16).range(keys::SERVE_MAX_READS.min..=keys::SERVE_MAX_READS.max))]
    max_reads: Option<u16>,
    /// Requests the command API's /api/ media routes (images, voices, videos and Moments media) serve at once;
    /// more wait in line. Default: the number of CPUs
    #[arg(long, value_parser = clap::value_parser!(u16).range(keys::SERVE_MAX_MEDIA.min..=keys::SERVE_MAX_MEDIA.max))]
    max_media: Option<u16>,
    /// Print a line on stderr for each request of the command API: method, path without the query, status and time
    #[arg(long)]
    log_requests: bool,
    /// Serve the WebUI at /ui/ from this folder of a built WebUI, such as web/dist, for this run only,
    /// instead of the installed one
    #[arg(long, value_name = "DIR")]
    pub(super) ui_dir: Option<PathBuf>,
    /// Do not open the WebUI in the browser when the server starts
    #[arg(long)]
    no_browser: bool,
    /// Show this WebUI version for this run, downloaded first when needed, instead of the one picked with
    /// `weflow web use`
    #[arg(long, value_name = "VERSION", conflicts_with = "ui_dir")]
    pub(super) web_version: Option<String>,
    /// Serve the API alone, without the WebUI
    #[arg(long, conflicts_with_all = ["ui_dir", "web_version"])]
    pub(super) api_only: bool,
}

impl ServeCommand {
    /// 命令行没有给出的选项取配置文件中保存的值（#406）：保存的开关与对应的标志作用相同，
    /// 只能打开、不能关掉命令行给出的标志。
    fn or_saved(mut self, saved: &weflow_core::config::ServeSettings) -> Self {
        self.host = self.host.or_else(|| saved.host.clone());
        self.port = self.port.or(saved.port);
        self.max_tasks = self.max_tasks.or(saved.max_tasks);
        self.max_reads = self.max_reads.or(saved.max_reads);
        self.max_media = self.max_media.or(saved.max_media);
        self.log_requests |= saved.log_requests == Some(true);
        self.insight |= saved.insight == Some(true);
        self.no_browser |= saved.open_browser == Some(false);
        self
    }
}

/// `serve --insight` 的后台引擎：轮询新消息（桌面版是响应数据库变化的事件），并按自己的周期运行静默扫描。
/// 每 5 秒检查一次新消息；启动 3 分钟后第一次扫描，之后按 `insight_scan_interval` 的间隔扫描。
fn spawn_insight_engine(hub: ServiceHub, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async move {
            let mut next_scan = std::time::Instant::now() + std::time::Duration::from_secs(3 * 60);
            while !stop.load(Ordering::Relaxed) {
                if hub.insight_enabled() {
                    let notify = hub.insight_notifies();
                    let mut emit = |r: &weflow_core::insight::InsightRecord| {
                        if notify {
                            print_insight(r);
                        }
                    };
                    if std::time::Instant::now() >= next_scan {
                        hub.insight_silence_scan(&mut emit).await;
                        next_scan = std::time::Instant::now() + hub.insight_scan_interval();
                    }
                    hub.insight_analyze_activity(&mut emit).await;
                }
                for _ in 0..50 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        });
    });
}

/// 配置的 `auto_download_whitelist`：去掉每项首尾的空白，略去空的项。
pub(crate) fn config_whitelist(hub: &ServiceHub) -> Vec<String> {
    hub.config_value("auto_download_whitelist")
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `--host`（或 `serve_host`）和端口指定的监听地址，写法见 [`keys::listen_host`]：主机名取它解析出的第一个地址。
/// 写法不对或解析不出地址时返回用法错误。
async fn listen_address(host: &str, port: u16) -> AppResult<std::net::SocketAddr> {
    let shown = host.trim();
    let invalid = |why: String| AppError::usage(format!("invalid listen address {shown}: {why}"));
    match keys::listen_host(host).map_err(|why| invalid(why.to_string()))? {
        ListenHost::Ip(ip) => Ok(std::net::SocketAddr::new(ip, port)),
        ListenHost::Name(name) => tokio::net::lookup_host((name, port))
            .await
            .map_err(|err| invalid(err.to_string()))?
            .next()
            .ok_or_else(|| invalid("the name has no address".into())),
    }
}

/// 在 `--host`（默认 127.0.0.1）和 `--port`（默认 18108）指定的地址上监听：返回监听器和它实际监听的地址，
/// 端口为 0 时由系统选。地址写错或监听不了时返回错误。
async fn bind(
    command: &ServeCommand,
) -> AppResult<(tokio::net::TcpListener, std::net::SocketAddr)> {
    let host = command.host.as_deref().unwrap_or("127.0.0.1");
    let port = command.port.unwrap_or(serve_api::DEFAULT_PORT);
    let addr = listen_address(host, port).await?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|err| AppError::runtime(format!("failed to bind HTTP server: {err}")))?;
    let bound = listener.local_addr().unwrap_or(addr);
    Ok((listener, bound))
}

/// 命令 API 的访问令牌。
enum Token {
    /// 命令行、环境变量（`--api-token`、`WEFLOW_HTTP_TOKEN`）或配置（`http_api_token`）给出的令牌。
    Configured(String),
    /// 没有配置令牌时，命令 API 为这次运行随机生成的令牌。
    Generated(String),
}

impl Token {
    /// `--api-token` 给出的令牌，没有时为配置的 `http_api_token`，都没有时随机生成一个。
    /// 空的令牌当作没有：否则 compose 文件中没有取值的 `WEFLOW_HTTP_TOKEN: ${WEFLOW_HTTP_TOKEN}`
    /// 会让给出空 `access_token` 的任何人通过（#808）。
    fn of(command: &ServeCommand, hub: &ServiceHub) -> Self {
        let given = |token: &str| {
            Some(token.trim())
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        };
        command
            .api_token
            .as_deref()
            .and_then(given)
            .or_else(|| hub.config_value("http_api_token").as_str().and_then(given))
            .map_or_else(
                || Self::Generated(serve_api::http::generate_token()),
                Self::Configured,
            )
    }

    /// 令牌本身。
    fn as_str(&self) -> &str {
        match self {
            Self::Configured(token) | Self::Generated(token) => token,
        }
    }

    /// 取出令牌本身。
    fn into_string(self) -> String {
        match self {
            Self::Configured(token) | Self::Generated(token) => token,
        }
    }
}

/// 启动原图自动下载的钩子：Windows x64 上除非 `serve_image_auto_download` 为 false，否则启动；
/// 其他平台上跳过，返回 `None`。挂钩失败时发出警告，仍返回它：命令 API 由它报告钩子的状态。
fn start_auto_download(hub: &ServiceHub) -> Option<weflow_core::image_download::ImageAutoDownload> {
    let enabled = weflow_core::image_download::supported()
        && hub.serve_settings().image_auto_download.unwrap_or(true);
    if !enabled {
        return None;
    }
    let svc = weflow_core::image_download::ImageAutoDownload::new();
    if let Err(error) = svc.start(config_whitelist(hub)) {
        weflow_core::output::warn(&format!(
            "{}\n{}",
            weflow_core::locale::tr("image auto download not started", "原图自动下载未启动"),
            weflow_core::render::reason_line(&weflow_core::locale::localize(error))
        ));
    }
    Some(svc)
}

/// 删除已经停止的服务在 `files_root` 下留下的返回文件，它们不再需要；
/// 用同一个 WeFlow 文件夹运行的另一个服务保留它自己的文件（#815）。删不掉的逐个发出警告。
fn remove_stale_files(files_root: &std::path::Path) {
    let (_, failed) = weflow_core::serve_files::remove_unheld(files_root);
    for failure in failed {
        weflow_core::output::warn(&format!(
            "{}{failure}",
            weflow_core::locale::tr("cannot clear ", "无法清除 ")
        ));
    }
}

/// 在 `files_root` 下为本服务建立存放返回文件的文件夹：一直持有到服务停止，然后连同其中的文件一起删除。
/// 建不成时发出警告，返回 `None`，返回的文件直接放在 `files_root` 下。
fn hold_files(files_root: &std::path::Path) -> Option<weflow_core::serve_files::ServeFiles> {
    weflow_core::serve_files::ServeFiles::hold(files_root)
        .map_err(|err| {
            weflow_core::output::warn(&format!(
                "{}{}\n{}",
                weflow_core::locale::tr(
                    "cannot make a folder of this server's own for returned files in ",
                    "无法为本服务建立存放返回文件的文件夹："
                ),
                files_root.display(),
                weflow_core::render::reason_line(&err.to_string())
            ));
        })
        .ok()
}

/// 服务启动时 `/ui/` 显示的东西：网页；没有网页、要显示的版本 `fetch` 还在下载时说明正在下载；都没有时为
/// [`Absent`](serve_api::ui::Ui::Absent)。
fn ui_at_start(page: Option<serve_api::ui::UiDir>, fetch: Option<&str>) -> serve_api::ui::Ui {
    match (page, fetch) {
        (Some(dir), _) => serve_api::ui::Ui::Page(dir),
        (None, Some(version)) => serve_api::ui::Ui::Pending(serve_api::ui::Pending::Downloading {
            version: version.to_string(),
        }),
        (None, None) => serve_api::ui::Ui::Absent,
    }
}

/// `/ui/` 显示着网页时为 `Some`，其中是它的版本号：`weflow web` 保存的版本才有，`--ui-dir` 的文件夹没有。
fn shown_page(ui: &std::sync::RwLock<serve_api::ui::Ui>) -> Option<Option<String>> {
    use weflow_core::sync::RwLockExt;
    // 只取版本号：在这里留下网页的克隆，网页被替换后它仍会占用那个版本（见 `WebStore::hold`）
    ui.read_or_panic()
        .page()
        .map(|ui| ui.version().map(str::to_string))
}

/// 网页的地址，带着令牌：网页为自己的标签页保存令牌，并从地址栏中去掉它。
/// 监听所有地址的服务，在本机仍通过 127.0.0.1 访问。
fn page_url(bound: std::net::SocketAddr, token: &str) -> String {
    let at = if bound.ip().is_unspecified() {
        std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), bound.port())
    } else {
        bound
    };
    format!("http://{at}/ui/?token={}", query_escape(token))
}

/// 服务开始运行时的 `server_started` 事件的内容。
struct Started<'a> {
    /// 实际监听的地址。
    bound: std::net::SocketAddr,
    /// 命令 API 的访问令牌。
    token: &'a Token,
    /// 是否运行见解引擎（`--insight`）。
    insight: bool,
    /// 原图自动下载的钩子是否已经装进微信。
    image_auto_download: bool,
    /// 网页的地址，见 [`page_url`]。
    page_url: &'a str,
    /// 显示着的网页，见 [`shown_page`]。
    shown: &'a Option<Option<String>>,
    /// 在后台下载的网页版本。
    downloading: Option<&'a str>,
}

impl Started<'_> {
    /// 事件本身：令牌是随机生成的时写出令牌；显示着网页时写出它的地址，以及有版本号时的版本号。
    fn event(&self) -> Value {
        let mut started = json!({
            "type": "server_started",
            "url": format!("http://{}", self.bound),
            "tokenConfigured": matches!(self.token, Token::Configured(_)),
            "insight": self.insight,
            "imageAutoDownload": self.image_auto_download
        });
        if let Token::Generated(generated) = self.token {
            started["generatedToken"] = json!(generated);
        }
        started["ui"] = json!(self.shown.is_some());
        if let Some(version) = self.shown {
            started["uiUrl"] = json!(self.page_url);
            if let Some(version) = version {
                started["uiVersion"] = json!(version);
            }
        }
        if let Some(version) = self.downloading {
            started["uiDownloading"] = json!(version);
        }
        started
    }
}

/// 监听在本机以外的地址（`bound`）时发出警告：持有令牌的人可以在这台机器上运行任何 weflow 命令。
fn warn_beyond_this_machine(bound: std::net::SocketAddr) {
    if !bound.ip().is_loopback() {
        weflow_core::output::warn(weflow_core::locale::tr(
            "the command API listens beyond this machine\nAnyone with the token can run any weflow command here.",
            "命令 API 监听在本机以外的地址\n持有令牌的人可以在这台机器上运行任何 weflow 命令。",
        ));
    }
}

/// 服务运行时在后台下载的网页版本：下载完成后服务就显示它。
struct WebDownload {
    /// 要下载的版本。
    version: String,
    /// 保存下载的版本的地方。
    store: weflow_core::webui::WebStore,
    /// `/ui/` 显示的东西，下载完成或失败后更新。
    ui: std::sync::Arc<std::sync::RwLock<serve_api::ui::Ui>>,
    /// 网页的地址，见 [`page_url`]。
    page_url: String,
    /// 启动时已经显示着网页：下载失败时保持不变，下载完成后不再打开浏览器。
    had_page: bool,
    /// 下载完成后在浏览器中打开网页。
    browse: bool,
}

impl WebDownload {
    /// 在后台下载。终端上用一行显示正在下载，结束时写出下载的结果；下载完成后发出 `webui_ready` 事件，
    /// 失败时发出 `webui_unavailable` 事件。
    fn spawn(self) {
        let downloading = weflow_core::status::begin(
            weflow_core::locale::tr("Downloading WebUI {version}…", "正在下载网页 {version}…")
                .replace("{version}", &self.version),
        );
        tokio::spawn(async move {
            match self.install().await {
                Ok(dir) => self.ready(dir, downloading),
                Err(e) => self.failed(&e, downloading),
            }
        });
    }

    /// 下载这个版本，打开下载好的网页。
    async fn install(&self) -> AppResult<serve_api::ui::UiDir> {
        let quiet = |_: u64, _: u64| {};
        let registry = weflow_core::webui::Registry::default_registry()?;
        let meta = weflow_core::webui::install(
            &self.store,
            &registry,
            &self.version,
            web_backend(),
            &quiet,
        )
        .await?;
        serve_api::ui::UiDir::open_version(&self.store, &meta.version).ok_or_else(|| {
            AppError::runtime(format!(
                "cannot open WebUI {} in {}",
                meta.version,
                self.store.dir(&meta.version).display()
            ))
        })
    }

    /// 下载完成：服务改为显示下载的网页；启动时没有网页时在浏览器中打开它。
    fn ready(self, dir: serve_api::ui::UiDir, downloading: weflow_core::status::Pending) {
        use weflow_core::sync::RwLockExt;
        *self.ui.write_or_panic() = serve_api::ui::Ui::Page(dir);
        downloading.finish(
            weflow_core::locale::tr("done", "完成"),
            weflow_core::colour::Role::Success,
        );
        weflow_core::output::event(
            json!({ "type": "webui_ready", "version": self.version, "uiUrl": self.page_url }),
        );
        if self.browse && !self.had_page {
            open_in_browser(&self.page_url);
        }
    }

    /// 下载失败：启动时没有网页时，`/ui/` 说明下载失败的原因。
    fn failed(self, e: &AppError, downloading: weflow_core::status::Pending) {
        use weflow_core::sync::RwLockExt;
        downloading.finish(
            weflow_core::locale::tr("failed", "失败"),
            weflow_core::colour::Role::Error,
        );
        let error = weflow_core::locale::localize(e.message.clone());
        {
            // 下载期间已经显示的网页保持不变
            let mut shown = self.ui.write_or_panic();
            if shown.page().is_none() {
                *shown = serve_api::ui::Ui::Pending(serve_api::ui::Pending::Failed {
                    version: self.version.clone(),
                    error,
                });
            }
        }
        weflow_core::output::event(json!({
            "type": "webui_unavailable", "version": self.version, "error": e.message, "kept": self.had_page,
        }));
    }
}

/// 启动的各步准备好、交给命令 API 的东西。
struct Prepared {
    /// 命令 API 用同一个可执行文件运行每个请求。
    exe: PathBuf,
    /// 命令 API 的访问令牌。
    token: Token,
    /// 存放返回文件的文件夹。
    files_dir: PathBuf,
    /// 实际监听的地址。
    bound: std::net::SocketAddr,
    /// `/ui/` 显示的东西。
    ui: std::sync::Arc<std::sync::RwLock<serve_api::ui::Ui>>,
    /// 原图自动下载的钩子。
    auto_download: Option<weflow_core::image_download::ImageAutoDownload>,
}

/// 命令 API 的设置：上限和选项取自 `command`，其余取自启动时准备好的 `prepared`。
fn api_config(
    command: &ServeCommand,
    hub: &ServiceHub,
    prepared: Prepared,
) -> serve_api::ApiConfig {
    serve_api::ApiConfig {
        check_host: prepared.bound.ip().is_loopback(),
        exe: prepared.exe,
        token: prepared.token.into_string(),
        files_dir: prepared.files_dir,
        max_tasks: command.max_tasks.map_or(1, usize::from),
        max_reads: command
            .max_reads
            .map_or_else(serve_api::default_max_reads, usize::from),
        max_media: command
            .max_media
            .map_or_else(serve_api::default_max_reads, usize::from),
        log_requests: command.log_requests,
        ui: prepared.ui,
        web_store: (!command.api_only && command.ui_dir.is_none() && command.web_version.is_none())
            .then(|| hub.web_store()),
        config_path: hub.config_path().to_path_buf(),
        farewell: serve_api::Farewell::default(),
        insight: command.insight.then(|| hub.clone()),
        image_auto_download: prepared.auto_download,
    }
}

/// 运行命令 API，直到它出错停止，或者被要求停止（`stop_requested`）：不论哪种请求让服务停止
/// （Ctrl+C、`systemctl stop`、关闭窗口，#810），都从这里返回，服务被丢弃时作业的进程随之结束。
/// 被 Ctrl+C 中断时返回 `user_interrupt` 错误。
async fn run_until_stopped(
    cfg: serve_api::ApiConfig,
    listener: tokio::net::TcpListener,
    stop_requested: impl std::future::Future<Output = crate::stop::Stop>,
) -> AppResult<()> {
    let farewell = cfg.farewell.clone();
    let server = async {
        serve_api::serve(cfg, listener)
            .await
            .map_err(|err| AppError::runtime(format!("HTTP server stopped: {err}")))
    };
    tokio::select! {
        result = server => result,
        stop = stop_requested => {
            // 打开着的事件流以 `bye` 结束，网页才能分辨服务是停止了还是断开了连接
            farewell.say(std::time::Duration::from_millis(500)).await;
            match stop {
                crate::stop::Stop::Interrupt => {
                    Err(AppError::new("user_interrupt", "interrupted by user", 130))
                }
                // 被要求结束的服务正常退出：`systemctl` 把其他退出码都算作失败
                crate::stop::Stop::End => Ok(()),
            }
        }
    }
}

/// `serve` 运行命令 API（通过 HTTP 调用每一条命令，见 `serve_api`），以及可选的见解引擎和原图自动下载服务。
pub(crate) async fn handle_serve(command: ServeCommand, hub: &ServiceHub) -> AppResult<Value> {
    let command = command.or_saved(hub.serve_settings());
    let (page, fetch) = serve_webui(&command, hub).await?;
    let ui = std::sync::Arc::new(std::sync::RwLock::new(ui_at_start(page, fetch.as_deref())));
    let token = Token::of(&command, hub);
    let (listener, bound) = bind(&command).await?;
    let exe = std::env::current_exe()
        .map_err(|err| AppError::runtime(format!("cannot locate the weflow executable: {err}")))?;
    let auto_download = start_auto_download(hub);
    let image_auto_download = auto_download
        .as_ref()
        .is_some_and(|svc| svc.status()["isHooked"] == true);
    let insight_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if command.insight {
        spawn_insight_engine(hub.clone(), insight_stop.clone());
    }

    let files_root = hub.serve_files_dir();
    remove_stale_files(&files_root);
    // 在建文件夹、说 `server_started` 之前接管停止的请求：之后不论何时请服务退出，它都先清理再退出（#1390）
    let stop_requested = crate::stop::listen();
    let serve_files = hold_files(&files_root);
    let files_dir = serve_files
        .as_ref()
        .map_or(files_root, |held| held.dir().to_path_buf());

    let page_url = page_url(bound, token.as_str());
    let shown = shown_page(&ui);
    let started = Started {
        bound,
        token: &token,
        insight: command.insight,
        image_auto_download,
        page_url: &page_url,
        shown: &shown,
        downloading: fetch.as_deref(),
    };
    weflow_core::output::event(started.event());
    let browse = !command.no_browser && std::io::IsTerminal::is_terminal(&std::io::stderr());
    if shown.is_some() && browse {
        open_in_browser(&page_url);
    }
    warn_beyond_this_machine(bound);
    if let Some(version) = fetch {
        let download = WebDownload {
            version,
            store: hub.web_store(),
            ui: ui.clone(),
            page_url,
            had_page: shown.is_some(),
            browse,
        };
        download.spawn();
    }

    let prepared = Prepared {
        exe,
        token,
        files_dir,
        bound,
        ui,
        auto_download: auto_download.clone(),
    };
    let outcome = run_until_stopped(
        api_config(&command, hub, prepared),
        listener,
        stop_requested,
    )
    .await;
    // 服务停止后，停止见解引擎和原图自动下载的钩子
    insight_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(svc) = &auto_download {
        svc.stop();
    }
    outcome?;
    Ok(json!({ "stopped": true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    #[tokio::test]
    async fn listen_addresses_are_ips_with_or_without_brackets_or_names() {
        let at = |host: &'static str| listen_address(host, 18108);
        let addr = |text: &str| text.parse::<SocketAddr>().unwrap();
        assert_eq!(at("127.0.0.1").await.unwrap(), addr("127.0.0.1:18108"));
        assert_eq!(at(" 0.0.0.0 ").await.unwrap(), addr("0.0.0.0:18108"));
        assert_eq!(at("::1").await.unwrap(), addr("[::1]:18108"));
        assert_eq!(at("[::1]").await.unwrap(), addr("[::1]:18108"));
        assert_eq!(at("::").await.unwrap(), addr("[::]:18108"));
        // 主机名：取它解析出的第一个地址
        let local = at("localhost").await.unwrap();
        assert!(local.ip().is_loopback(), "{local}");
        assert_eq!(local.port(), 18108);
        for bad in ["", "[::1", "[]", "a/b"] {
            let err = at(bad).await.unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{bad}: {}", err.message);
        }
    }

    /// 原图自动下载的白名单（`serve` 与 `image auto-download start` 共用）：配置文件里的每项去掉首尾的空白，
    /// 略去空的和不是文字的项；没有这个键时为空。
    #[test]
    fn the_whitelist_is_trimmed_and_skips_what_is_not_an_id() {
        use weflow_core::config::{AppContext, ConfigStore};
        let dir = weflow_native::fixture::TestDir::new("weflow-whitelist");
        let hub = |config: ConfigStore| {
            let ctx = AppContext {
                home_dir: dir.to_path_buf(),
                config_path: dir.join("config.json"),
                version: "test".into(),
            };
            ServiceHub::new(ctx, config)
        };
        assert!(config_whitelist(&hub(ConfigStore::default())).is_empty());
        // 手写进配置文件的列表：`config set` 会检查，手写的不会
        let mut config = ConfigStore::default();
        config.profiles.get_mut("default").unwrap().extra.insert(
            "auto_download_whitelist".into(),
            json!([" 123@chatroom ", "", "   ", "wxid_b", 7, null]),
        );
        assert_eq!(config_whitelist(&hub(config)), ["123@chatroom", "wxid_b"]);
    }

    #[test]
    fn api_only_goes_with_no_browser() {
        use clap::Parser;
        #[derive(Parser)]
        struct Line {
            #[command(flatten)]
            serve: ServeCommand,
        }
        let line = Line::try_parse_from(["serve", "--api-only", "--no-browser"]).unwrap();
        assert!(line.serve.api_only && line.serve.no_browser);
        assert!(Line::try_parse_from(["serve", "--api-only", "--ui-dir", "dist"]).is_err());
    }
}
