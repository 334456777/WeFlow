//! `weflow serve` 的命令 API 的访问令牌：配置的，或者为这次运行随机生成的（#808）。

use weflow_core::services::ServiceHub;

use super::ServeCommand;
use crate::serve_api;

/// 命令 API 的访问令牌。
pub(super) enum Token {
    /// 命令行、环境变量（`--api-token`、`WEFLOW_HTTP_TOKEN`）或配置（`http_api_token`）给出的令牌。
    Configured(String),
    /// 没有配置令牌时，命令 API 为这次运行随机生成的令牌。
    Generated(String),
}

impl Token {
    /// `--api-token` 给出的令牌，没有时为配置的 `http_api_token`，都没有时随机生成一个。
    /// 空的令牌当作没有：否则 compose 文件中没有取值的 `WEFLOW_HTTP_TOKEN: ${WEFLOW_HTTP_TOKEN}`
    /// 会让给出空 `access_token` 的任何人通过（#808）。
    pub(super) fn of(command: &ServeCommand, hub: &ServiceHub) -> Self {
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
    pub(super) fn as_str(&self) -> &str {
        match self {
            Self::Configured(token) | Self::Generated(token) => token,
        }
    }

    /// 取出令牌本身。
    pub(super) fn into_string(self) -> String {
        match self {
            Self::Configured(token) | Self::Generated(token) => token,
        }
    }
}
