//! 用假模型服务（weflow-fake-model）测试模型接口的客户端：两种格式各发出什么、收回什么，
//! 以及接口文档描述的每种失败怎样重试和报告。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]
use std::time::Duration;

use serde_json::Value;
use weflow_core::model_api::{ModelApi, ModelApiError, ModelApiFormat, Prompt};
use weflow_fake_model::{FakeModel, KEY};

const TIMEOUT: Duration = Duration::from_secs(10);

fn api(fake: &FakeModel, format: ModelApiFormat, model: &str) -> ModelApi {
    // 报错按英文比较，不论机器是什么语言
    weflow_core::locale::set(weflow_core::locale::Lang::En);
    ModelApi {
        format,
        base_url: match format {
            ModelApiFormat::OpenAi => fake.openai_base_url(),
            ModelApiFormat::Anthropic => fake.anthropic_base_url(),
        },
        key: KEY.into(),
        model: model.into(),
        max_tokens: 4096,
    }
}

const PROMPT: Prompt<'static> = Prompt {
    system: Some("You are brief."),
    user: "Please reply with the two words \"connection successful\".",
};

fn body(fake: &FakeModel, index: usize) -> Value {
    fake.requests()[index].json().unwrap()
}

#[tokio::test]
async fn openai_chat_completions_go_out_as_documented() {
    let fake = FakeModel::start().unwrap();
    let reply = api(&fake, ModelApiFormat::OpenAi, "fake-chat")
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(reply.text, "connection successful");
    assert_eq!(reply.model.as_deref(), Some("fake-chat"));
    assert_eq!(reply.retries, 0);
    let request = &fake.requests()[0];
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", "/v1/chat/completions")
    );
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert!(request.header("user-agent").unwrap().starts_with("weflow/"));
    let body = body(&fake, 0);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(body["max_completion_tokens"], 4096);
    assert_eq!(body["stream"], false);
    assert!(
        body.get("temperature").is_none() && body.get("max_tokens").is_none(),
        "{body}"
    );
}

#[tokio::test]
async fn anthropic_messages_go_out_as_documented() {
    let fake = FakeModel::start().unwrap();
    let reply = api(&fake, ModelApiFormat::Anthropic, "fake-claude")
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(reply.text, "connection successful");
    let request = &fake.requests()[0];
    assert_eq!(request.path, "/v1/messages");
    assert_eq!(request.header("x-api-key"), Some(KEY));
    assert_eq!(request.header("anthropic-version"), Some("2026-10-21"));
    let body = body(&fake, 0);
    assert_eq!(body["system"], "You are brief.");
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert!(body.get("temperature").is_none(), "{body}");

    // 以 `/v1` 结尾的基础地址只加上 `/messages`
    let mut v1 = api(&fake, ModelApiFormat::Anthropic, "fake-claude");
    v1.base_url = format!("{}/v1/", fake.anthropic_base_url());
    v1.complete(&PROMPT, TIMEOUT).await.unwrap();
    assert_eq!(fake.requests()[1].path, "/v1/messages");
}

#[tokio::test]
async fn reasoning_counts_against_the_token_limit() {
    let fake = FakeModel::start().unwrap();
    for format in [ModelApiFormat::OpenAi, ModelApiFormat::Anthropic] {
        let mut reasoner = api(&fake, format, "fake-reasoner");
        assert!(
            reasoner.complete(&PROMPT, TIMEOUT).await.is_ok(),
            "{format}"
        );
        reasoner.max_tokens = 100;
        let err = reasoner.complete(&PROMPT, TIMEOUT).await.unwrap_err();
        assert_eq!(err, ModelApiError::Truncated, "{format}");
        assert!(err.to_string().contains("ai_model_api_max_tokens"));
    }
}

#[tokio::test]
async fn failures_say_what_the_service_said() {
    let fake = FakeModel::start().unwrap();
    let mut wrong_key = api(&fake, ModelApiFormat::Anthropic, "fake-claude");
    wrong_key.key = "sk-wrong".into();
    let err = wrong_key.complete(&PROMPT, TIMEOUT).await.unwrap_err();
    assert_eq!(err.status(), Some(401));
    let text = err.to_string();
    assert!(
        text.contains("authentication_error") && text.contains("invalid x-api-key"),
        "{text}"
    );
    assert!(
        text.contains("Check the API key") && text.contains("\nRequest id req_fake"),
        "{text}"
    );

    let unknown = api(&fake, ModelApiFormat::OpenAi, "no-such-model");
    let text = unknown
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        text.starts_with("HTTP 404 invalid_request_error, model_not_found:"),
        "{text}"
    );
    assert!(text.contains("the model name"), "{text}");

    // 把 OpenAI 格式的请求发到 Anthropic 格式的地址
    let mut misplaced = api(&fake, ModelApiFormat::OpenAi, "fake-chat");
    misplaced.base_url = fake.anthropic_base_url();
    assert_eq!(
        misplaced
            .complete(&PROMPT, TIMEOUT)
            .await
            .unwrap_err()
            .status(),
        Some(404)
    );

    for format in [ModelApiFormat::OpenAi, ModelApiFormat::Anthropic] {
        let err = api(&fake, format, "fake-refusal")
            .complete(&PROMPT, TIMEOUT)
            .await
            .unwrap_err();
        assert!(
            matches!(err, ModelApiError::Refused { reason: Some(_) }),
            "{format}: {err:?}"
        );
    }
}

/// `fake` 在收到 `before` 个请求之后又收到的请求数。
fn sent_since(fake: &FakeModel, before: usize) -> usize {
    fake.requests().len() - before
}

#[tokio::test]
async fn transient_failures_are_retried_twice() {
    let fake = FakeModel::start().unwrap();
    for (format, model, status) in [
        (ModelApiFormat::OpenAi, "fake-rate-limit", 429),
        (ModelApiFormat::Anthropic, "fake-rate-limit", 429),
        (ModelApiFormat::OpenAi, "fake-overloaded", 503),
        (ModelApiFormat::Anthropic, "fake-overloaded", 529),
        (ModelApiFormat::OpenAi, "fake-server-error", 500),
    ] {
        let before = fake.requests().len();
        let err = api(&fake, format, model)
            .complete(&PROMPT, TIMEOUT)
            .await
            .unwrap_err();
        let ModelApiError::Status(failure) = &err else {
            panic!("{format} {model}: {err:?}");
        };
        assert_eq!(
            (failure.status, failure.retries),
            (status, 2),
            "{format} {model}"
        );
        assert_eq!(sent_since(&fake, before), 3, "{format} {model}");
        // 单独一行，有请求 ID 时在它之后
        let notes = err
            .to_string()
            .lines()
            .last()
            .unwrap_or_default()
            .to_lowercase();
        assert!(notes.contains("tried 2 more times"), "{err}");
    }
    let text = api(&fake, ModelApiFormat::Anthropic, "fake-server-error")
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        text.contains("upstream exploded"),
        "a body that is not JSON is quoted: {text}"
    );

    let reply = api(&fake, ModelApiFormat::OpenAi, "fake-flaky")
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(reply.retries, 1);
}

#[tokio::test]
async fn a_used_up_quota_is_not_retried() {
    let fake = FakeModel::start().unwrap();
    for format in [ModelApiFormat::OpenAi, ModelApiFormat::Anthropic] {
        let before = fake.requests().len();
        let err = api(&fake, format, "fake-quota")
            .complete(&PROMPT, TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(err.status(), Some(429), "{format}");
        assert!(err.to_string().contains("is used up"), "{format}: {err}");
        assert_eq!(sent_since(&fake, before), 1, "{format}");
    }
}

#[tokio::test]
async fn an_unreachable_service_is_retried_then_reported() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    weflow_core::locale::set(weflow_core::locale::Lang::En);
    let api = ModelApi {
        base_url: format!("http://127.0.0.1:{port}/v1"),
        key: KEY.into(),
        model: "fake-chat".into(),
        max_tokens: 10,
        ..ModelApi::default()
    };
    let err = api.complete(&PROMPT, TIMEOUT).await.unwrap_err();
    assert!(
        matches!(err, ModelApiError::Network { retries: 2, .. }),
        "{err:?}"
    );
    assert!(!err.to_string().contains(KEY));
}

#[tokio::test]
async fn both_formats_list_the_models() {
    let fake = FakeModel::start().unwrap();
    let openai = api(&fake, ModelApiFormat::OpenAi, "")
        .list_models(TIMEOUT)
        .await
        .unwrap();
    assert!(openai
        .iter()
        .any(|m| m.id == "fake-chat" && m.display_name.is_none()));
    let anthropic = api(&fake, ModelApiFormat::Anthropic, "")
        .list_models(TIMEOUT)
        .await
        .unwrap();
    assert_eq!(anthropic[0].id, "fake-chat");
    assert_eq!(anthropic[0].display_name.as_deref(), Some("Fake Chat"));
    let requests = fake.requests();
    assert_eq!(requests[1].path, "/v1/models");
    assert_eq!(requests[1].query, "limit=1000");
    assert_eq!(requests[1].header("anthropic-version"), Some("2026-10-21"));
}

#[tokio::test]
async fn a_service_without_a_model_list_says_so() {
    let fake = FakeModel::start().unwrap();
    for format in [ModelApiFormat::OpenAi, ModelApiFormat::Anthropic] {
        let mut listless = api(&fake, format, "fake-chat");
        listless.base_url = format!("{}/no-list", listless.base_url);
        let err = listless.list_models(TIMEOUT).await.unwrap_err();
        assert_eq!(err.status(), Some(404), "{format}");
        let text = err.to_string();
        assert!(
            text.contains("no list of models") && !text.contains("the model name."),
            "{format}: {text}"
        );
    }
}

/// 在本机起一个总是回答 `status` 和 `body`（JSON）的服务，返回它的基础地址：代替假模型服务回答不了的情形。
fn answering(status: &'static str, body: &'static str) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // 读完请求再回答，客户端发着请求体时连接不会被重置
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            let complete = |r: &[u8]| {
                let Some(end) = r.windows(4).position(|w| w == b"\r\n\r\n") else {
                    return false;
                };
                let head = String::from_utf8_lossy(&r[..end]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                r.len() >= end + 4 + length
            };
            while !complete(&request) {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
        }
    });
    base
}

/// 每种失败都说明该检查什么：402、403、413 各有提示；回答不是这种格式的、回答为空的、地址无效的、
/// 超时的和模型拒绝回答的，都说出是哪一种。
#[tokio::test]
async fn each_failure_says_what_to_check() {
    weflow_core::locale::set(weflow_core::locale::Lang::En);
    let openai = |base_url: String| ModelApi {
        base_url,
        key: KEY.into(),
        model: "m".into(),
        max_tokens: 10,
        ..ModelApi::default()
    };
    for (status, hint) in [
        ("402 Payment Required", "Check the account's billing."),
        (
            "403 Forbidden",
            "The key may not use this model or address.",
        ),
        ("413 Payload Too Large", "The prompt is too long."),
    ] {
        let err = openai(answering(status, r#"{"error":{"message":"refused."}}"#))
            .complete(&PROMPT, TIMEOUT)
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(
            text.ends_with(&format!("refused. {hint}")),
            "{status}: {text}"
        );
    }

    let html = openai(answering("200 OK", "<html>a login page</html>"))
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap_err();
    assert_eq!(
        html.to_string(),
        "The answer is not an OpenAI answer; check the API format and address: <html>a login page</html>"
    );
    let empty = openai(answering(
        "200 OK",
        r#"{"choices":[{"message":{"role":"assistant","content":""},"finish_reason":"stop"}]}"#,
    ))
    .complete(&PROMPT, TIMEOUT)
    .await
    .unwrap_err();
    assert_eq!(empty, ModelApiError::Empty);
    assert_eq!(empty.to_string(), "The model answered nothing.");

    let invalid = openai("not an address".into())
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap_err();
    assert!(
        invalid.to_string().starts_with("Invalid API address: "),
        "{invalid}"
    );

    let fake = FakeModel::start().unwrap();
    let slow = api(&fake, ModelApiFormat::OpenAi, "fake-slow")
        .complete(&PROMPT, Duration::from_secs(1))
        .await
        .unwrap_err();
    assert_eq!(
        slow.to_string(),
        "The model API did not answer within 1 seconds."
    );
    let refused = api(&fake, ModelApiFormat::Anthropic, "fake-refusal")
        .complete(&PROMPT, TIMEOUT)
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .starts_with("The model declined to answer"),
        "{refused}"
    );
}
