//! `weflow serve` 开始运行时的 `server_started` 事件。

use serde_json::{json, Value};

use super::token::Token;

/// 服务开始运行时的 `server_started` 事件的内容。
pub(super) struct Started<'a> {
    /// 实际监听的地址。
    pub(super) bound: std::net::SocketAddr,
    /// 命令 API 的访问令牌。
    pub(super) token: &'a Token,
    /// 是否运行见解引擎（`--insight`）。
    pub(super) insight: bool,
    /// 原图自动下载的钩子是否已经装进微信。
    pub(super) image_auto_download: bool,
    /// 网页的地址，见 [`page_url`](super::webui::page_url)。
    pub(super) page_url: &'a str,
    /// 显示着的网页，见 [`shown_page`](super::webui::shown_page)。
    pub(super) shown: &'a Option<Option<String>>,
    /// 在后台下载的网页版本。
    pub(super) downloading: Option<&'a str>,
}

impl Started<'_> {
    /// 事件本身：令牌是随机生成的时写出令牌；显示着网页时写出它的地址，以及有版本号时的版本号。
    pub(super) fn event(&self) -> Value {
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
