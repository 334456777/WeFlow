//! `weflow serve` 显示的 WebUI：启动时 `/ui/` 显示什么、网页的地址，以及服务运行时在后台下载想要的版本（#946）。

use serde_json::json;
use weflow_core::error::{AppError, AppResult};

use crate::browser;
use crate::commands::web::web_backend;
use crate::serve_api;

/// 服务启动时 `/ui/` 显示的东西：网页；没有网页、要显示的版本 `fetch` 还在下载时说明正在下载；都没有时为
/// [`Absent`](serve_api::ui::Ui::Absent)。
pub(super) fn ui_at_start(
    page: Option<serve_api::ui::UiDir>,
    fetch: Option<&str>,
) -> serve_api::ui::Ui {
    match (page, fetch) {
        (Some(dir), _) => serve_api::ui::Ui::Page(dir),
        (None, Some(version)) => serve_api::ui::Ui::Pending(serve_api::ui::Pending::Downloading {
            version: version.to_string(),
        }),
        (None, None) => serve_api::ui::Ui::Absent,
    }
}

/// `/ui/` 显示着网页时为 `Some`，其中是它的版本号：`weflow web` 保存的版本才有，`--ui-dir` 的文件夹没有。
pub(super) fn shown_page(ui: &std::sync::RwLock<serve_api::ui::Ui>) -> Option<Option<String>> {
    use weflow_core::sync::RwLockExt;
    // 只取版本号：在这里留下网页的克隆，网页被替换后它仍会占用那个版本（见 `WebStore::hold`）
    ui.read_or_panic()
        .page()
        .map(|ui| ui.version().map(str::to_string))
}

/// 网页的地址，带着令牌：网页为自己的标签页保存令牌，并从地址栏中去掉它。
/// 监听所有地址的服务，在本机仍通过 127.0.0.1 访问。
pub(super) fn page_url(bound: std::net::SocketAddr, token: &str) -> String {
    let at = if bound.ip().is_unspecified() {
        std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), bound.port())
    } else {
        bound
    };
    format!(
        "http://{at}/ui/?token={}",
        weflow_core::percent::encode(token)
    )
}

/// 服务运行时在后台下载的网页版本：下载完成后服务就显示它。
pub(super) struct WebDownload {
    /// 要下载的版本。
    pub(super) version: String,
    /// 保存下载的版本的地方。
    pub(super) store: weflow_core::webui::WebStore,
    /// `/ui/` 显示的东西，下载完成或失败后更新。
    pub(super) ui: std::sync::Arc<std::sync::RwLock<serve_api::ui::Ui>>,
    /// 网页的地址，见 [`page_url`]。
    pub(super) page_url: String,
    /// 启动时已经显示着网页：下载失败时保持不变，下载完成后不再打开浏览器。
    pub(super) had_page: bool,
    /// 下载完成后在浏览器中打开网页。
    pub(super) browse: bool,
}

impl WebDownload {
    /// 在后台下载。终端上用一行显示正在下载，结束时写出下载的结果；下载完成后发出 `webui_ready` 事件，
    /// 失败时发出 `webui_unavailable` 事件。
    pub(super) fn spawn(self) {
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
            // 没有浏览器时，网页的地址已经在上面的事件里
            let _ = browser::open(&self.page_url);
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
