//! AI 见解提问用的模型接口：按两家的接口文档实现的 OpenAI 的 Chat Completions 或 Anthropic 的 Messages，
//! 与其中一种兼容的服务也接受。发出一个问题（系统提示词和用户的文字），收回回答的文字。
//! 失败时写明服务给出的信息：HTTP 状态码、错误类型和内容，以及请求 ID。限流、服务器错误或连接中断时，
//! 与两家的官方 SDK 一样最多再试两次，等待服务要求的时间。
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use reqwest::header::{HeaderMap, ACCEPT, CONTENT_TYPE, USER_AGENT};
use reqwest::Method;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

mod anthropic;
mod error;
mod openai;
mod retry;

pub use error::{ModelApiError, Request, StatusError};

/// 模型接口的接口格式，即请求和回答的格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum ModelApiFormat {
    /// OpenAI 的 Chat Completions：`POST {base}/chat/completions`，带 `Authorization: Bearer`。
    #[default]
    #[serde(rename = "openai")]
    OpenAi,
    /// Anthropic 的 Messages：`POST {base}/v1/messages`，带 `anthropic-version`，密钥同时放在 `x-api-key` 和
    /// `Authorization: Bearer` 中。
    #[serde(rename = "anthropic")]
    Anthropic,
}

impl ModelApiFormat {
    /// `ai_model_api_format` 可取的名称。
    pub const NAMES: [&'static str; 2] = ["openai", "anthropic"];

    /// 格式的名称，[`Self::NAMES`] 之一。
    pub fn as_str(self) -> &'static str {
        match self {
            ModelApiFormat::OpenAi => "openai",
            ModelApiFormat::Anthropic => "anthropic",
        }
    }

    /// 格式所属服务的官方地址，没有设置基础地址时使用。
    pub fn default_base_url(self) -> &'static str {
        match self {
            ModelApiFormat::OpenAi => openai::DEFAULT_BASE_URL,
            ModelApiFormat::Anthropic => anthropic::DEFAULT_BASE_URL,
        }
    }
}

impl fmt::Display for ModelApiFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 不是 [`ModelApiFormat::NAMES`] 之一的名称。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseFormatError(pub String);

impl fmt::Display for ParseFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown model API format '{}'; use openai or anthropic",
            self.0
        )
    }
}

impl std::error::Error for ParseFormatError {}

impl FromStr for ModelApiFormat {
    type Err = ParseFormatError;

    /// `openai` 或 `anthropic`，不分大小写，可以带首尾空白。
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "openai" => Ok(ModelApiFormat::OpenAi),
            "anthropic" => Ok(ModelApiFormat::Anthropic),
            _ => Err(ParseFormatError(text.trim().to_string())),
        }
    }
}

/// 设置中给出的模型接口。
#[derive(Clone, Default)]
pub struct ModelApi {
    /// 接口格式。
    pub format: ModelApiFormat,
    /// 服务的基础地址；为空时用该格式的官方地址（[`ModelApiFormat::default_base_url`]）。
    pub base_url: String,
    /// 服务的 API Key。
    pub key: String,
    /// 请求的模型。
    pub model: String,
    /// 单次回答的 token 上限，推理模型的推理也计入。
    pub max_tokens: u64,
}

/// 只显示 API Key 是否设置，不显示它的值。
impl fmt::Debug for ModelApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelApi")
            .field("format", &self.format)
            .field("base_url", &self.base_url)
            .field("key", &if self.key.is_empty() { "" } else { "<set>" })
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .finish()
    }
}

/// 提的问题：系统指令和用户的文字。
#[derive(Clone, Copy, Debug)]
pub struct Prompt<'a> {
    /// 系统提示词；为 `None` 时只发送用户的文字。
    pub system: Option<&'a str>,
    /// 用户的文字。
    pub user: &'a str,
}

/// 对 [`Prompt`] 的回答。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// 回答的文字，已去掉首尾空白，不为空。
    pub text: String,
    /// 回答的模型，用服务给出的名称。
    pub model: Option<String>,
    /// 得到这个回答之前重试的次数。
    pub retries: u32,
}

/// 服务提供的一个模型（`GET /v1/models`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    /// 填进 `ai_model_api_model` 的值。
    pub id: String,
    /// 服务显示的名称，服务给出时才有。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// 成功的回答中的内容，之后变成 [`Reply`]。
#[derive(Debug, PartialEq, Eq)]
struct Answer {
    text: String,
    model: Option<String>,
}

impl ModelApi {
    /// 去掉开头的空白、末尾的空白和 `/` 后的基础地址；为空时用该格式的官方地址。
    fn base(&self) -> &str {
        let base = self
            .base_url
            .trim_start()
            .trim_end_matches(|c: char| c == '/' || c.is_whitespace());
        if base.is_empty() {
            self.format.default_base_url()
        } else {
            base
        }
    }

    /// 提问的地址。
    pub fn endpoint(&self) -> String {
        match self.format {
            ModelApiFormat::OpenAi => openai::endpoint(self.base()),
            ModelApiFormat::Anthropic => anthropic::endpoint(self.base()),
        }
    }

    /// 模型列表的地址。
    pub fn models_endpoint(&self) -> String {
        match self.format {
            ModelApiFormat::OpenAi => openai::models_endpoint(self.base()),
            ModelApiFormat::Anthropic => anthropic::models_endpoint(self.base()),
        }
    }

    /// 提出 `prompt`；每个请求最多等待 `timeout`。
    ///
    /// # Errors
    ///
    /// 地址无效，连不上服务或没有按时回答，回答了错误状态码（暂时性的错误先重试），回答不是所选的格式，
    /// 或者回答中没有文字（拒绝回答、在 token 上限处停止、什么也没有）时。
    pub async fn complete(
        &self,
        prompt: &Prompt<'_>,
        timeout: Duration,
    ) -> Result<Reply, ModelApiError> {
        let model = self.model.trim();
        let body = match self.format {
            ModelApiFormat::OpenAi => openai::request(model, prompt, self.max_tokens),
            ModelApiFormat::Anthropic => anthropic::request(model, prompt, self.max_tokens),
        };
        let (text, retries) = self
            .exchange(
                Method::POST,
                &self.endpoint(),
                Some(body.to_string()),
                timeout,
            )
            .await?;
        let value = self.json_of(&text)?;
        let answer = match self.format {
            ModelApiFormat::OpenAi => openai::answer(&value, &text),
            ModelApiFormat::Anthropic => anthropic::answer(&value, &text),
        }?;
        Ok(Reply {
            text: answer.text,
            model: answer.model,
            retries,
        })
    }

    /// 服务提供的模型，顺序与服务列出的相同。
    ///
    /// # Errors
    ///
    /// 与 [`ModelApi::complete`] 相同，另外回答不是模型列表时也返回错误；错误状态码标为 [`Request::Models`]，
    /// 以便把不提供模型列表的服务与写错的地址区分开。
    pub async fn list_models(&self, timeout: Duration) -> Result<Vec<ModelInfo>, ModelApiError> {
        let (text, _) = self
            .exchange(Method::GET, &self.models_endpoint(), None, timeout)
            .await
            .map_err(|err| match err {
                ModelApiError::Status(mut failure) => {
                    failure.request = Request::Models;
                    ModelApiError::Status(failure)
                }
                other => other,
            })?;
        let value = self.json_of(&text)?;
        match self.format {
            ModelApiFormat::OpenAi => openai::models(&value),
            ModelApiFormat::Anthropic => anthropic::models(&value),
        }
        .ok_or_else(|| ModelApiError::unexpected(self.format, &text))
    }

    /// 把回答解析为 JSON；不是 JSON 时返回「回答不是所选格式」的错误。
    fn json_of(&self, text: &str) -> Result<Value, ModelApiError> {
        serde_json::from_str(text).map_err(|_| ModelApiError::unexpected(self.format, text))
    }

    /// 这个格式要发送的请求头（版本和密钥）。
    fn headers(&self) -> Vec<(&'static str, String)> {
        let key = self.key.trim();
        match self.format {
            ModelApiFormat::OpenAi => openai::headers(key),
            ModelApiFormat::Anthropic => anthropic::headers(key),
        }
    }

    /// 发送请求并读取成功的回答的正文，暂时性的失败会重试；同时返回重试的次数。
    async fn exchange(
        &self,
        method: Method,
        url: &str,
        body: Option<String>,
        timeout: Duration,
    ) -> Result<(String, u32), ModelApiError> {
        let client = crate::http_client::builder()
            .timeout(timeout)
            .build()
            .map_err(|err| ModelApiError::Network {
                cause: crate::http_client::failure(err),
                retries: 0,
            })?;
        let timed_out = || ModelApiError::Timeout {
            seconds: timeout.as_secs(),
        };
        let mut retries = 0;
        loop {
            let mut request = client
                .request(method.clone(), url)
                .header(ACCEPT, "application/json")
                .header(USER_AGENT, concat!("weflow/", env!("CARGO_PKG_VERSION")));
            for (name, value) in self.headers() {
                request = request.header(name, value);
            }
            if let Some(body) = &body {
                request = request
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.clone());
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(err) if err.is_builder() => {
                    return Err(ModelApiError::InvalidUrl {
                        endpoint: url.to_string(),
                    })
                }
                Err(err) if err.is_timeout() => return Err(timed_out()),
                Err(err) => {
                    let cause = crate::http_client::failure(err);
                    if retries < retry::MAX_RETRIES {
                        tokio::time::sleep(retry::backoff(retries)).await;
                        retries += 1;
                        continue;
                    }
                    return Err(ModelApiError::Network { cause, retries });
                }
            };
            let status = response.status().as_u16();
            let request_id = header_text(response.headers(), self.request_id_header());
            let asked = retry::requested_wait(response.headers());
            let text = response.text().await.map_err(|err| {
                if err.is_timeout() {
                    timed_out()
                } else {
                    ModelApiError::Network {
                        cause: crate::http_client::failure(err),
                        retries,
                    }
                }
            })?;
            if (200..300).contains(&status) {
                return Ok((text, retries));
            }
            let mut failure = StatusError::read(status, &text, request_id);
            failure.retries = retries;
            failure.used_up = retry::used_up(self.format, &failure, asked.is_some());
            if retries < retry::MAX_RETRIES && retry::worth_retrying(&failure) {
                if let Some(pause) = retry::pause(asked, retries) {
                    tokio::time::sleep(pause).await;
                    retries += 1;
                    continue;
                }
            }
            return Err(ModelApiError::Status(Box::new(failure)));
        }
    }

    /// 这个格式放请求 ID 的回答头。
    fn request_id_header(&self) -> &'static str {
        match self.format {
            ModelApiFormat::OpenAi => openai::REQUEST_ID_HEADER,
            ModelApiFormat::Anthropic => anthropic::REQUEST_ID_HEADER,
        }
    }
}

/// 名为 `name` 的回答头的文字，去掉首尾空白；没有、不是文字或为空时为 `None`。
fn header_text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// 字符串字段的文字，去掉首尾空白；缺少、不是字符串或为空时为 `None`。
fn text_of(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(format: ModelApiFormat, base: &str) -> ModelApi {
        ModelApi {
            format,
            base_url: base.into(),
            ..ModelApi::default()
        }
    }

    #[test]
    fn formats_read_their_names() {
        assert_eq!(" OpenAI ".parse(), Ok(ModelApiFormat::OpenAi));
        assert_eq!("anthropic".parse(), Ok(ModelApiFormat::Anthropic));
        assert!("claude".parse::<ModelApiFormat>().is_err());
        for name in ModelApiFormat::NAMES {
            assert_eq!(name.parse::<ModelApiFormat>().unwrap().as_str(), name);
        }
    }

    #[test]
    fn an_empty_base_is_the_service_of_the_format() {
        assert_eq!(
            api(ModelApiFormat::OpenAi, " ").endpoint(),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            api(ModelApiFormat::Anthropic, "").endpoint(),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            api(ModelApiFormat::Anthropic, "").models_endpoint(),
            "https://api.anthropic.com/v1/models?limit=1000"
        );
    }

    /// 基础地址末尾的空白和 `/` 不论怎样交替都去掉，只剩它们时用该格式的官方地址；网页的 `endpointOf` 相同。
    #[test]
    fn whitespace_and_slashes_after_the_base_are_dropped_together() {
        for (base, endpoint) in [
            (
                " https://x.test/v1 / ",
                "https://x.test/v1/chat/completions",
            ),
            ("https://x.test/v1/ /", "https://x.test/v1/chat/completions"),
            (" / / ", "https://api.openai.com/v1/chat/completions"),
        ] {
            assert_eq!(
                api(ModelApiFormat::OpenAi, base).endpoint(),
                endpoint,
                "{base:?}"
            );
        }
    }

    #[test]
    fn the_key_stays_out_of_debug_output() {
        let api = ModelApi {
            key: "sk-secret".into(),
            ..ModelApi::default()
        };
        let shown = format!("{api:?}");
        assert!(
            !shown.contains("sk-secret") && shown.contains("<set>"),
            "{shown}"
        );
    }
}
