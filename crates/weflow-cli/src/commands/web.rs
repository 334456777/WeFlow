//! `weflow web`：本机保存的和已发布的 WebUI 版本、`serve` 显示的版本，以及在浏览器中打开网页。

use clap::{Args, Subcommand};

use super::serve::ServeCommand;
use crate::serve_api;
use serde_json::{json, Value};
use weflow_core::error::{AppError, AppResult};
use weflow_core::services::ServiceHub;
use weflow_core::webui::{WebMeta, WebStore};

#[derive(Args, Debug)]
pub(crate) struct WebCommand {
    #[command(subcommand)]
    command: WebSubcommand,
}

#[derive(Subcommand, Debug)]
enum WebSubcommand {
    /// The WebUI `serve` shows: the version in use, the one picked, the default one of this weflow,
    /// and where they are kept
    Info,
    /// WebUI versions kept on this machine, or with --remote the published ones, and whether they suit this weflow
    List {
        /// List the versions published in the registry instead
        #[arg(long)]
        remote: bool,
    },
    /// Download a WebUI version, check it and keep it
    Install {
        /// WebUI version, such as 0.1.0
        version: String,
    },
    /// Pick the WebUI version `serve` shows; it is downloaded first when needed
    Use {
        /// WebUI version, such as 0.1.0
        version: String,
    },
    /// Download and pick the newest published WebUI version that suits this weflow
    Update,
    /// Remove the WebUI versions kept here that are neither picked nor the default one of this weflow, nor shown by a
    /// running serve
    Prune,
}

/// 这个构建默认使用的 WebUI 版本（构建时 `web/package.json` 中的版本）：二进制里只有版本号，网页本身要下载。
const WEB_VERSION: &str = env!("WEFLOW_WEB_VERSION");

/// WebUI 必须适合的后端：这个命令 API 和这个 weflow。
pub(super) fn web_backend() -> weflow_core::webui::Backend<'static> {
    weflow_core::webui::Backend {
        api_version: serve_api::API_VERSION,
        version: env!("WEFLOW_VERSION"),
    }
}

/// 不带 `--ui-dir` 和 `--web-version` 时 `serve` 要显示的版本：用 `weflow web use` 选定的版本，
/// 没有选定时为这个 weflow 的默认版本。
fn web_wanted(store: &WebStore) -> Option<String> {
    store
        .chosen()
        .or_else(|| (!WEB_VERSION.is_empty()).then(|| WEB_VERSION.to_string()))
}

/// 不带 `--ui-dir` 和 `--web-version` 启动时，`serve` 显示本机保存的哪个版本。
#[derive(Debug, Default)]
struct WebShown {
    /// 服务启动时显示的版本：保存在本机，且适合这个 weflow。
    now: Option<WebMeta>,
    /// 服务运行时在后台下载的版本，下载完成后就显示它。
    fetch: Option<String>,
    /// 为什么不显示想要的版本、应该怎么办，用这次运行的语言写。
    note: Option<String>,
}

impl WebShown {
    /// `serve` 最终显示的版本：后台下载的版本，没有时为启动时显示的版本。
    fn target(&self) -> Option<&str> {
        self.fetch
            .as_deref()
            .or(self.now.as_ref().map(|m| m.version.as_str()))
    }
}

/// 想要的版本保存在本机且适合这个 weflow 时显示它；它还要下载时，先显示本机保存的最新的合适版本。
/// 保存着但不适合的版本（如在这个 weflow 改变 API 之前选定的）让位给本机保存的最新的合适版本，
/// 没有时下载这个 weflow 的默认版本：重新下载保存着的那个版本也没有用。
fn web_shown(store: &WebStore) -> WebShown {
    let Some(wanted) = web_wanted(store) else {
        return WebShown::default();
    };
    let backend = web_backend();
    let newest_suitable = || {
        store.installed().into_iter().find(|m| {
            backend
                .refusal(&m.api_version, &m.min_backend_version)
                .is_none()
        })
    };
    match weflow_core::webui::kept(store, &wanted, backend) {
        Ok(Some(meta)) => WebShown {
            now: Some(meta),
            ..WebShown::default()
        },
        Ok(None) => WebShown {
            now: newest_suitable(),
            fetch: Some(wanted),
            note: None,
        },
        Err(refused) => {
            let now = newest_suitable();
            let fetch = (now.is_none() && !WEB_VERSION.is_empty() && wanted != WEB_VERSION)
                .then(|| WEB_VERSION.to_string());
            let note = format!(
                "{}\n{}",
                weflow_core::locale::localize(refused.message.clone()),
                weflow_core::locale::tr(
                    "Run `weflow web update` to pick the newest WebUI that suits this weflow, or `weflow web use <version>` to pick another.",
                    "运行 `weflow web update` 选用适合这个 weflow 的最新网页，或用 `weflow web use <版本>` 选用其他版本。"
                )
            );
            WebShown {
                now,
                fetch,
                note: Some(note),
            }
        }
    }
}

/// `serve` 启动时的 WebUI，以及要在后台下载的版本（#148）：带 `--api-only` 时没有网页；带 `--ui-dir` 时是那个文件夹；
/// 带 `--web-version` 时是那个版本（先下载）；否则按 [`web_shown`] 选择，不显示想要的版本时先发出警告。
/// `--ui-dir` 里没有 `index.html` 时返回用法错误，下载 `--web-version` 失败时返回下载的错误。
pub(super) async fn serve_webui(
    command: &ServeCommand,
    hub: &ServiceHub,
) -> AppResult<(Option<serve_api::ui::UiDir>, Option<String>)> {
    use serve_api::ui::UiDir;
    if command.api_only {
        return Ok((None, None));
    }
    if let Some(dir) = &command.ui_dir {
        let ui = UiDir::open(dir).ok_or_else(|| {
            AppError::usage(format!(
                "--ui-dir {}: no index.html there\nPass the folder of a built WebUI, such as web/dist.",
                dir.display()
            ))
        })?;
        return Ok((Some(ui), None));
    }
    let store = hub.web_store();
    if let Some(version) = &command.web_version {
        let registry = weflow_core::webui::Registry::default_registry()?;
        let progress = |done: u64, total: u64| {
            weflow_core::output::progress(
                "web",
                "downloading the WebUI",
                usize::try_from(done).unwrap_or(usize::MAX),
                usize::try_from(total).unwrap_or(usize::MAX),
            );
        };
        let meta =
            weflow_core::webui::install(&store, &registry, version, web_backend(), &progress)
                .await?;
        return Ok((UiDir::open_version(&store, &meta.version), None));
    }
    let shown = web_shown(&store);
    if let Some(note) = &shown.note {
        weflow_core::output::warn(note);
    }
    let ui = shown
        .now
        .and_then(|meta| UiDir::open_version(&store, &meta.version));
    Ok((ui, shown.fetch))
}

/// `weflow web …`：本机保存的和已发布的 WebUI 版本（#148）。
pub(crate) async fn handle_web(command: &WebCommand, hub: &ServiceHub) -> AppResult<Value> {
    use weflow_core::contract::{
        WebChosen, WebInfo, WebInstalled, WebPruned, WebPublished, WebUpdated,
    };
    use weflow_core::webui::{self, Registry};
    let store = hub.web_store();
    let backend = web_backend();
    let chosen = store.chosen();
    let shown = web_shown(&store);
    let in_use = shown.now.as_ref().map(|m| m.version.clone());
    let entry = |m: &WebMeta| WebInstalled {
        version: m.version.clone(),
        api_version: m.api_version.clone(),
        min_backend_version: m.min_backend_version.clone(),
        path: store.dir(&m.version),
        in_use: in_use.as_deref() == Some(m.version.as_str()),
        picked: chosen.as_deref() == Some(m.version.as_str()),
        suits: backend
            .refusal(&m.api_version, &m.min_backend_version)
            .is_none(),
    };
    let progress = |done: u64, total: u64| {
        weflow_core::output::progress(
            "web",
            "downloading the WebUI",
            usize::try_from(done).unwrap_or(usize::MAX),
            usize::try_from(total).unwrap_or(usize::MAX),
        );
    };
    match &command.command {
        WebSubcommand::Info => Ok(json!(WebInfo {
            path: in_use.as_deref().map(|v| store.dir(v)),
            in_use: in_use.clone(),
            picked: chosen.clone(),
            built_in: WEB_VERSION.to_string(),
            wanted: shown.target().map(str::to_string),
            downloaded: shown.fetch.is_none() && shown.now.is_some(),
            store: store.root().to_path_buf(),
            installed: store.installed().into_iter().map(|m| m.version).collect(),
            note: shown.note.clone(),
        })),
        WebSubcommand::List { remote: false } => Ok(json!(store
            .installed()
            .iter()
            .map(entry)
            .collect::<Vec<_>>())),
        WebSubcommand::List { remote: true } => {
            let registry = Registry::default_registry()?;
            let mut out = Vec::new();
            for version in registry.versions().await?.into_iter().take(30) {
                let published = registry.published(&version).await?;
                let refusal = published_refusal(
                    &backend,
                    published.api_version.as_deref(),
                    published.min_backend_version.as_deref(),
                );
                out.push(WebPublished {
                    size: published.size,
                    api_version: published.api_version,
                    min_backend_version: published.min_backend_version,
                    suits: refusal.is_none(),
                    why: refusal,
                    downloaded: store.meta(&version).is_some(),
                    version,
                });
            }
            Ok(json!(out))
        }
        WebSubcommand::Install { version } => {
            let registry = Registry::default_registry()?;
            let meta = webui::install(&store, &registry, version, backend, &progress).await?;
            Ok(json!(entry(&meta)))
        }
        WebSubcommand::Use { version } => {
            let registry = Registry::default_registry()?;
            let meta = webui::install(&store, &registry, version, backend, &progress).await?;
            store.choose(&meta.version)?;
            Ok(json!(WebChosen {
                path: store.dir(&meta.version),
                version: meta.version,
            }))
        }
        WebSubcommand::Update => {
            let registry = Registry::default_registry()?;
            let mut suitable = Vec::new();
            for version in registry.versions().await?.into_iter().take(30) {
                let published = registry.published(&version).await?;
                let refusal = published_refusal(
                    &backend,
                    published.api_version.as_deref(),
                    published.min_backend_version.as_deref(),
                );
                if refusal.is_none() {
                    suitable.push(version);
                }
            }
            // 最新的正式版；还没有正式版时用最新的预发布版
            let newest = suitable
                .iter()
                .find(|v| !v.contains('-'))
                .or(suitable.first())
                .cloned()
                .ok_or_else(|| {
                    AppError::new(
                        "not_found",
                        "no published WebUI version suits this weflow",
                        1,
                    )
                })?;
            let before = shown.target().map(str::to_string);
            let meta = webui::install(&store, &registry, &newest, backend, &progress).await?;
            store.choose(&meta.version)?;
            Ok(json!(WebUpdated {
                path: store.dir(&meta.version),
                version: meta.version,
                before,
            }))
        }
        WebSubcommand::Prune => {
            let (mut removed, mut shown) = (Vec::new(), Vec::new());
            for meta in store.installed() {
                let keep =
                    chosen.as_deref() == Some(meta.version.as_str()) || meta.version == WEB_VERSION;
                if keep {
                    continue;
                }
                match store.remove(&meta.version) {
                    Ok(true) => removed.push(meta.version),
                    Ok(false) => {}
                    // 正在运行的 serve 显示着它：保留到那个 serve 停止
                    Err(e) if e.code == "in_use" => shown.push(meta.version),
                    Err(e) => return Err(e),
                }
            }
            let kept: Vec<String> = store.installed().into_iter().map(|m| m.version).collect();
            Ok(json!(WebPruned {
                removed,
                kept,
                shown
            }))
        }
    }
}

/// 已发布的版本为什么不适合这个 weflow，适合时为 `None`：元数据没有写明需要的 API 或最低的 weflow 版本时，
/// 无法判断是否适合，当作不适合。
fn published_refusal(
    backend: &weflow_core::webui::Backend<'_>,
    api_version: Option<&str>,
    min_backend_version: Option<&str>,
) -> Option<String> {
    match (api_version, min_backend_version) {
        (Some(api), Some(min)) => backend.refusal(api, min).map(weflow_core::locale::localize),
        _ => Some(
            weflow_core::locale::tr(
                "its metadata does not say which API and weflow version it needs",
                "它的元数据没有写明需要的 API 和 weflow 版本",
            )
            .to_string(),
        ),
    }
}

/// 把 `value` 写成 URL 查询参数的值：除了非保留字符（RFC 3986）以外的每个字节都用百分号编码，
/// 带 `+`、`&`、`#` 或 `=` 的令牌才能原样到达网页。
pub(super) fn query_escape(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// 在默认浏览器中打开 `url`，`serve` 用它打开 WebUI；没有浏览器时什么也不做。
pub(super) fn open_in_browser(url: &str) {
    let mut opener = if cfg!(windows) {
        let mut cmd = std::process::Command::new("rundll32");
        cmd.args(["url.dll,FileProtocolHandler", url]);
        cmd
    } else if cfg!(target_os = "macos") {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(url);
        cmd
    } else {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(url);
        cmd
    };
    let spawned = opener
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = spawned {
        // 在另一个线程里等待打开浏览器的进程：它交出地址后就结束，等待它才能回收；
        // 不等待时，在 Unix 上它会在服务运行期间一直是僵尸进程
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}
