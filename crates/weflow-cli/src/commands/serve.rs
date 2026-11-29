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

/// `serve --insight` 的后台引擎：轮询新消息（桌面版是响应数据库变化的事件），并按自己的周期运行沉默扫描。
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

/// `serve` 运行命令 API（通过 HTTP 调用每一条命令，见 `serve_api`），以及可选的见解引擎和原图自动下载服务。
pub(crate) async fn handle_serve(command: ServeCommand, hub: &ServiceHub) -> AppResult<Value> {
    use weflow_core::sync::RwLockExt;
    let command = command.or_saved(hub.serve_settings());
    let (ui, fetch) = serve_webui(&command, hub).await?;
    let ui = match (ui, &fetch) {
        (Some(dir), _) => serve_api::ui::Ui::Page(dir),
        (None, Some(version)) => serve_api::ui::Ui::Pending(serve_api::ui::Pending::Downloading {
            version: version.clone(),
        }),
        (None, None) => serve_api::ui::Ui::Absent,
    };
    let ui = std::sync::Arc::new(std::sync::RwLock::new(ui));

    let cfg_str = |key: &str| {
        hub.config_value(key)
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let host = command.host.unwrap_or_else(|| "127.0.0.1".into());
    let port = command.port.unwrap_or(serve_api::DEFAULT_PORT);
    // 空的令牌当作没有：否则 compose 文件中没有取值的 `WEFLOW_HTTP_TOKEN: ${WEFLOW_HTTP_TOKEN}`
    // 会让给出空 `access_token` 的任何人通过（#808）
    let token = command
        .api_token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| cfg_str("http_api_token"));
    // 没有配置令牌时，命令 API 随机生成一个
    let generated_token = token.is_none().then(serve_api::http::generate_token);
    let addr = listen_address(&host, port).await?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|err| AppError::runtime(format!("failed to bind HTTP server: {err}")))?;
    let bound = listener.local_addr().unwrap_or(addr);
    // 命令 API 用同一个可执行文件运行每个请求
    let exe = std::env::current_exe()
        .map_err(|err| AppError::runtime(format!("cannot locate the weflow executable: {err}")))?;

    // Windows x64 上除非 `serve_image_auto_download` 为 false，否则启动钩子；其他平台上跳过。
    let auto_download_enabled = weflow_core::image_download::supported()
        && hub.serve_settings().image_auto_download.unwrap_or(true);
    let auto_download = if auto_download_enabled {
        let svc = weflow_core::image_download::ImageAutoDownload::new();
        if let Err(error) = svc.start(config_whitelist(hub)) {
            weflow_core::output::warn(&format!(
                "{}\n{}",
                weflow_core::locale::tr("image auto download not started", "原图自动下载未启动"),
                weflow_core::render::reason_line(&weflow_core::locale::localize(error))
            ));
        }
        Some(svc)
    } else {
        None
    };
    let image_auto_download = auto_download
        .as_ref()
        .map(|svc| svc.status()["isHooked"] == true)
        .unwrap_or(false);

    let insight_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if command.insight {
        spawn_insight_engine(hub.clone(), insight_stop.clone());
    }

    // 已经停止的服务返回过的文件不再需要；用同一个 WeFlow 文件夹运行的另一个服务保留它自己的文件（#815）
    let files_root = hub.serve_files_dir();
    let (_, failed) = weflow_core::serve_files::remove_unheld(&files_root);
    for failure in failed {
        weflow_core::output::warn(&format!(
            "{}{failure}",
            weflow_core::locale::tr("cannot clear ", "无法清除 ")
        ));
    }
    // 在建文件夹、说 `server_started` 之前接管停止的请求：之后不论何时请服务退出，它都先清理再退出（#1390）
    let stop_requested = crate::stop::listen();
    // 一直持有到服务停止，然后连同其中的文件一起删除
    let serve_files = weflow_core::serve_files::ServeFiles::hold(&files_root)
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
        .ok();
    let files_dir = serve_files
        .as_ref()
        .map_or_else(|| files_root.clone(), |held| held.dir().to_path_buf());

    let mut started = json!({
        "type": "server_started",
        "url": format!("http://{bound}"),
        "tokenConfigured": token.is_some(),
        "insight": command.insight,
        "imageAutoDownload": image_auto_download
    });
    if let Some(generated) = &generated_token {
        started["generatedToken"] = json!(generated);
    }
    // 网页的地址带着令牌；网页为自己的标签页保存令牌，并从地址栏中去掉它。
    // 监听所有地址的服务，在本机仍通过 127.0.0.1 访问。
    let page_url = {
        let at = if bound.ip().is_unspecified() {
            std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), bound.port())
        } else {
            bound
        };
        let token = token.as_ref().or(generated_token.as_ref());
        format!(
            "http://{at}/ui/{}",
            token
                .map(|t| format!("?token={}", query_escape(t)))
                .unwrap_or_default()
        )
    };
    // 只取版本号：在这里留下网页的克隆，网页被替换后它仍会占用那个版本（见 `WebStore::hold`）
    let shown = ui
        .read_or_panic()
        .page()
        .map(|ui| ui.version().map(str::to_string));
    started["ui"] = json!(shown.is_some());
    if let Some(version) = &shown {
        started["uiUrl"] = json!(page_url);
        if let Some(version) = version {
            started["uiVersion"] = json!(version);
        }
    }
    if let Some(version) = &fetch {
        started["uiDownloading"] = json!(version);
    }
    weflow_core::output::event(started);
    let browse = !command.no_browser && std::io::IsTerminal::is_terminal(&std::io::stderr());
    if shown.is_some() && browse {
        open_in_browser(&page_url);
    }
    if !bound.ip().is_loopback() {
        weflow_core::output::warn(weflow_core::locale::tr(
            "the command API listens beyond this machine\nAnyone with the token can run any weflow command here.",
            "命令 API 监听在本机以外的地址\n持有令牌的人可以在这台机器上运行任何 weflow 命令。",
        ));
    }
    // 想要的版本在服务运行时下载，下载完成后服务就显示它；终端上用一行显示正在下载，结束时写出下载的结果
    if let Some(version) = fetch {
        let (store, ui, page_url, had_page) = (
            hub.web_store(),
            ui.clone(),
            page_url.clone(),
            shown.is_some(),
        );
        let downloading = weflow_core::status::begin(
            weflow_core::locale::tr("Downloading WebUI {version}…", "正在下载网页 {version}…")
                .replace("{version}", &version),
        );
        tokio::spawn(async move {
            use weflow_core::colour::Role;
            use weflow_core::locale::tr;
            let quiet = |_: u64, _: u64| {};
            let installed = match weflow_core::webui::Registry::default_registry() {
                Ok(registry) => {
                    weflow_core::webui::install(&store, &registry, &version, web_backend(), &quiet)
                        .await
                }
                Err(e) => Err(e),
            };
            let opened = installed.and_then(|meta| {
                serve_api::ui::UiDir::open_version(&store, &meta.version).ok_or_else(|| {
                    AppError::runtime(format!(
                        "cannot open WebUI {} in {}",
                        meta.version,
                        store.dir(&meta.version).display()
                    ))
                })
            });
            match opened {
                Ok(dir) => {
                    *ui.write_or_panic() = serve_api::ui::Ui::Page(dir);
                    downloading.finish(tr("done", "完成"), Role::Success);
                    weflow_core::output::event(
                        json!({ "type": "webui_ready", "version": version, "uiUrl": page_url }),
                    );
                    if browse && !had_page {
                        open_in_browser(&page_url);
                    }
                }
                Err(e) => {
                    downloading.finish(tr("failed", "失败"), Role::Error);
                    let error = weflow_core::locale::localize(e.message.clone());
                    {
                        // 下载期间已经显示的网页保持不变
                        let mut shown = ui.write_or_panic();
                        if shown.page().is_none() {
                            *shown = serve_api::ui::Ui::Pending(serve_api::ui::Pending::Failed {
                                version: version.clone(),
                                error,
                            });
                        }
                    }
                    weflow_core::output::event(json!({
                        "type": "webui_unavailable", "version": version, "error": e.message.clone(), "kept": had_page,
                    }));
                }
            }
        });
    }
    let farewell = serve_api::Farewell::default();
    let server = async {
        let stopped = {
            let cfg = serve_api::ApiConfig {
                check_host: bound.ip().is_loopback(),
                exe,
                token: token.or(generated_token).unwrap_or_default(),
                files_dir,
                max_tasks: command.max_tasks.map_or(1, usize::from),
                max_reads: command
                    .max_reads
                    .map_or_else(serve_api::default_max_reads, usize::from),
                max_media: command
                    .max_media
                    .map_or_else(serve_api::default_max_reads, usize::from),
                log_requests: command.log_requests,
                ui,
                web_store: (!command.api_only
                    && command.ui_dir.is_none()
                    && command.web_version.is_none())
                .then(|| hub.web_store()),
                config_path: hub.config_path().to_path_buf(),
                farewell: farewell.clone(),
                insight: command.insight.then(|| hub.clone()),
                image_auto_download: auto_download.clone(),
            };
            serve_api::serve(cfg, listener).await
        };
        stopped.map_err(|err| AppError::runtime(format!("HTTP server stopped: {err}")))
    };
    // 不论哪种请求让服务停止（Ctrl+C、`systemctl stop`、关闭窗口，#810），都从这里退出：
    // 服务被丢弃时作业的进程随之结束，见解引擎和原图自动下载的钩子在下面停止
    let outcome = tokio::select! {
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
    };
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
