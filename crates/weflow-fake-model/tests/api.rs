//! 假模型服务按 OpenAI 和 Anthropic 的接口文档回答：两种格式各自的密钥、版本头和必填字段的检查，每个模型的回答方式，
//! 请求的记录，以及独立运行时的命令行。客户端是测试自己用 `TcpStream` 发的 HTTP 请求，与 weflow 的模型接口无关。
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "测试辅助函数用 panic 让测试失败"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{json, Value};
use weflow_fake_model::{FakeModel, KEY, MODELS, REASONING_TOKENS, SLOW_ANSWER};

/// 假服务的一个回答。
struct Reply {
    status: u16,
    /// 状态行里的原因短语。
    reason: String,
    /// 回答头，名称为小写。
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// 把原样的请求 `raw` 发给假服务，读到连接关闭；假服务没有回答就关闭连接时为 `None`。
fn exchange(fake: &FakeModel, raw: &[u8]) -> Option<Reply> {
    let mut stream = TcpStream::connect(fake.addr()).unwrap();
    stream.write_all(raw).unwrap();
    let mut text = String::new();
    // 假服务拒绝请求后不读剩下的内容就关闭连接，Windows 上读取可能因此报告连接被重置
    let _ = stream.read_to_string(&mut text);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let mut lines = head.lines();
    let status_line = lines.next()?;
    let mut parts = status_line.splitn(3, ' ');
    let _version = parts.next();
    let status = parts.next()?.parse().ok()?;
    let reason = parts.next().unwrap_or("").to_string();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Some(Reply {
        status,
        reason,
        headers,
        body: body.to_string(),
    })
}

/// 发送 `method path`，带上 `headers` 和请求体 `body`。
fn send(fake: &FakeModel, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\n",
        fake.addr(),
        body.len()
    );
    for (name, value) in headers {
        raw.push_str(&format!("{name}: {value}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(body);
    exchange(fake, raw.as_bytes()).expect("an answer")
}

/// 带着正确的密钥向 OpenAI 格式的接口发 `body`。
fn openai(fake: &FakeModel, body: &Value) -> Reply {
    let auth = format!("Bearer {KEY}");
    send(
        fake,
        "POST",
        "/v1/chat/completions",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
        ],
        &body.to_string(),
    )
}

/// 带着正确的密钥和 `version` 版本头向 Anthropic 格式的接口发 `body`。
fn anthropic_on(fake: &FakeModel, version: &str, body: &Value) -> Reply {
    send(
        fake,
        "POST",
        "/v1/messages",
        &[
            ("x-api-key", KEY),
            ("anthropic-version", version),
            ("content-type", "application/json"),
        ],
        &body.to_string(),
    )
}

/// 用当前的 API 版本 `2026-10-21` 的 [`anthropic_on`]。
fn anthropic(fake: &FakeModel, body: &Value) -> Reply {
    anthropic_on(fake, "2026-10-21", body)
}

/// OpenAI 格式的请求：`model` 回答一句用户的话。
fn chat(model: &str) -> Value {
    json!({ "model": model, "messages": [{ "role": "user", "content": "How was the week?" }] })
}

/// Anthropic 格式的请求：`model` 回答一句用户的话，最多 `max_tokens` 个 token。
fn message(model: &str, max_tokens: u64) -> Value {
    json!({ "model": model, "max_tokens": max_tokens,
            "messages": [{ "role": "user", "content": "How was the week?" }] })
}

/// OpenAI 格式的检查：`Authorization: Bearer` 里的密钥，JSON 请求体，必填的 `model` 和 `messages`，消息的角色，
/// 不支持的流式回答，以及推理模型不接受的旧参数。错误的格式是 `{"error": {"message", "type", "param", "code"}}`。
#[test]
fn openai_requests_are_checked_as_openai_checks_them() {
    let fake = FakeModel::start().unwrap();
    let error = |r: &Reply| r.json()["error"].clone();

    let r = send(
        &fake,
        "POST",
        "/v1/chat/completions",
        &[],
        &chat("fake-chat").to_string(),
    );
    assert_eq!(r.status, 401, "{}", r.body);
    assert_eq!(error(&r)["code"], Value::Null);
    assert!(
        error(&r)["message"]
            .as_str()
            .unwrap()
            .contains("didn't provide an API key"),
        "{}",
        r.body
    );
    for (method, path) in [("POST", "/v1/chat/completions"), ("GET", "/v1/models")] {
        let r = send(
            &fake,
            method,
            path,
            &[("Authorization", "Bearer sk-wrong")],
            "",
        );
        assert_eq!(
            (r.status, &error(&r)["code"]),
            (401, &json!("invalid_api_key")),
            "{path}"
        );
    }

    let auth = format!("Bearer {KEY}");
    let raw = send(
        &fake,
        "POST",
        "/v1/chat/completions",
        &[("Authorization", &auth)],
        "not json",
    );
    assert_eq!(
        (raw.status, &error(&raw)["type"]),
        (400, &json!("invalid_request_error"))
    );
    assert_eq!(error(&raw)["param"], Value::Null);
    for (body, status, param, code) in [
        (json!({ "messages": [] }), 400, json!("model"), Value::Null),
        (
            chat("fake-nobody"),
            404,
            Value::Null,
            json!("model_not_found"),
        ),
        (
            json!({ "model": "fake-chat" }),
            400,
            json!("messages"),
            Value::Null,
        ),
        (
            json!({ "model": "fake-chat", "messages": [] }),
            400,
            json!("messages"),
            Value::Null,
        ),
        (
            json!({ "model": "fake-chat", "messages": [{ "role": "robot", "content": "hi" }] }),
            400,
            json!("messages.[0].role"),
            Value::Null,
        ),
        (
            json!({ "model": "fake-chat", "stream": true, "messages": [{ "role": "user", "content": "hi" }] }),
            400,
            json!("stream"),
            Value::Null,
        ),
        (
            json!({ "model": "fake-reasoner", "max_tokens": 50, "messages": [{ "role": "user", "content": "hi" }] }),
            400,
            json!("max_tokens"),
            json!("unsupported_parameter"),
        ),
        (
            json!({ "model": "fake-reasoner", "temperature": 0.5, "messages": [{ "role": "user", "content": "hi" }] }),
            400,
            json!("temperature"),
            json!("unsupported_value"),
        ),
    ] {
        let r = openai(&fake, &body);
        assert_eq!(r.status, status, "{body}: {}", r.body);
        assert_eq!(
            (&error(&r)["param"], &error(&r)["code"]),
            (&param, &code),
            "{body}"
        );
    }
    // 推理模型接受默认的 `temperature`：1
    let r = openai(
        &fake,
        &json!({ "model": "fake-reasoner", "temperature": 1, "messages": [{ "role": "user", "content": "hi" }] }),
    );
    assert_eq!(r.status, 200, "{}", r.body);

    // 各种角色：系统指令（`system` 或 `developer`）、之前的回答和工具的结果；分段的内容按各段的文字拼起来
    let r = openai(
        &fake,
        &json!({ "model": "fake-chat", "messages": [
            { "role": "developer", "content": "Reply with the words asked for." },
            { "role": "assistant", "content": "ok" },
            { "role": "tool", "content": "{}" },
            { "role": "user", "content": [{ "type": "text", "text": "连接" }, { "type": "text", "text": "成功" }] },
        ] }),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["choices"][0]["message"]["content"], "连接成功");
    // 收到的请求都记了下来，路径和查询参数分开
    let asked = send(
        &fake,
        "GET",
        "/v1/models?limit=3",
        &[("Authorization", &auth)],
        "",
    );
    assert_eq!(asked.status, 200);
    let last = fake.requests().pop().unwrap();
    assert_eq!(
        (
            last.method.as_str(),
            last.path.as_str(),
            last.query.as_str()
        ),
        ("GET", "/v1/models", "limit=3")
    );
    assert_eq!(last.header("authorization"), Some(auth.as_str()));
}

/// OpenAI 格式下每个模型的回答方式：正常回答（`max_completion_tokens` 不够时截断）、先推理再回答、`SKIP`、
/// 拒绝回答、限流、额度用完、过载、过一次就好的过载、不是 JSON 的服务器错误，以及等一会儿再回答。
#[test]
fn openai_models_answer_the_way_they_are_named() {
    let fake = FakeModel::start().unwrap();
    let r = openai(&fake, &chat("fake-chat"));
    assert_eq!(r.status, 200, "{}", r.body);
    let answer = r.json();
    let content = answer["choices"][0]["message"]["content"].as_str().unwrap();
    assert!(!content.is_empty());
    assert_eq!(answer["choices"][0]["finish_reason"], "stop");
    assert_eq!(answer["object"], "chat.completion");
    assert_eq!(answer["usage"]["prompt_tokens"], "How was the week?".len());
    assert_eq!(
        answer["usage"]["completion_tokens"],
        content.chars().count()
    );
    let id = r.header("x-request-id").unwrap();
    assert!(id.starts_with("req_fake"), "{id}");

    let mut cut = chat("fake-chat");
    cut["max_completion_tokens"] = json!(5);
    let r = openai(&fake, &cut);
    assert_eq!(
        r.json()["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        5
    );
    assert_eq!(r.json()["choices"][0]["finish_reason"], "length");

    // 推理计入 token 的上限，推理用完上限时回答为空
    let mut reason = chat("fake-reasoner");
    reason["max_completion_tokens"] = json!(REASONING_TOKENS + 4);
    let r = openai(&fake, &reason);
    let answer = r.json();
    assert_eq!(
        answer["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        4
    );
    assert_eq!(
        answer["usage"]["completion_tokens_details"]["reasoning_tokens"],
        REASONING_TOKENS
    );
    assert_eq!(answer["usage"]["completion_tokens"], REASONING_TOKENS + 4);

    assert_eq!(
        openai(&fake, &chat("fake-skip")).json()["choices"][0]["message"]["content"],
        "SKIP"
    );
    let refused = openai(&fake, &chat("fake-refusal")).json();
    assert_eq!(refused["choices"][0]["message"]["content"], Value::Null);
    assert!(
        refused["choices"][0]["message"]["refusal"].is_string(),
        "{refused}"
    );

    let r = openai(&fake, &chat("fake-rate-limit"));
    assert_eq!((r.status, r.reason.as_str()), (429, "Too Many Requests"));
    assert_eq!(r.json()["error"]["code"], "rate_limit_exceeded");
    assert_eq!(
        (r.header("retry-after"), r.header("retry-after-ms")),
        (Some("0"), Some("0"))
    );
    let r = openai(&fake, &chat("fake-quota"));
    assert_eq!(
        (r.status, &r.json()["error"]["code"]),
        (429, &json!("insufficient_quota"))
    );
    assert_eq!(r.header("retry-after"), None);
    let r = openai(&fake, &chat("fake-overloaded"));
    assert_eq!((r.status, r.reason.as_str()), (503, "Service Unavailable"));
    assert_eq!(r.json()["error"]["code"], "server_is_overloaded");
    assert_eq!(r.header("retry-after"), Some("0"));
    let flaky: Vec<u16> = (0..4)
        .map(|_| openai(&fake, &chat("fake-flaky")).status)
        .collect();
    assert_eq!(flaky, [503, 200, 503, 200]);
    let r = openai(&fake, &chat("fake-server-error"));
    assert_eq!(
        (r.status, r.reason.as_str()),
        (500, "Internal Server Error")
    );
    assert!(r.header("content-type").unwrap().starts_with("text/html"));
    assert!(serde_json::from_str::<Value>(&r.body).is_err());

    let asked = Instant::now();
    assert_eq!(openai(&fake, &chat("fake-slow")).status, 200);
    assert!(asked.elapsed() >= SLOW_ANSWER);
}

/// 两种格式的 `GET /v1/models` 都列出全部模型，按 `anthropic-version` 头区分格式；其他路径和方法按 HTTP 回答。
#[test]
fn models_are_listed_in_each_format() {
    let fake = FakeModel::start().unwrap();
    let ids: Vec<&str> = MODELS.iter().map(|m| m.id).collect();
    let auth = format!("Bearer {KEY}");
    let listed = send(&fake, "GET", "/v1/models", &[("Authorization", &auth)], "").json();
    assert_eq!(listed["object"], "list");
    let openai_ids: Vec<&str> = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(openai_ids, ids);
    let r = send(
        &fake,
        "GET",
        "/v1/models",
        &[("x-api-key", KEY), ("anthropic-version", "2023-06-01")],
        "",
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let listed = r.json();
    assert_eq!(listed["has_more"], false);
    assert_eq!(
        (&listed["first_id"], &listed["last_id"]),
        (&json!(ids[0]), &json!(ids[ids.len() - 1]))
    );
    assert_eq!(listed["data"][1]["display_name"], MODELS[1].display_name);
    assert!(r.header("request-id").is_some());
    let r = send(
        &fake,
        "GET",
        "/v1/models",
        &[("anthropic-version", "2023-06-01")],
        "",
    );
    assert_eq!(
        (r.status, &r.json()["error"]["type"]),
        (401, &json!("authentication_error"))
    );

    let r = send(&fake, "GET", "/v1/messages", &[], "");
    assert_eq!((r.status, r.reason.as_str()), (405, "Method Not Allowed"));
    let r = send(&fake, "POST", "/v2/anything", &[], "");
    assert_eq!((r.status, r.reason.as_str()), (404, "Not Found"));
    assert_eq!(r.json()["error"]["code"], "unknown_url");
}

/// Anthropic 格式的检查：必须有 `anthropic-version`，密钥在 `x-api-key` 或 `Authorization: Bearer` 里，必须有
/// `model` 和 `max_tokens`，2026-10-21 版不接受采样参数，对话轮流进行并以用户的一轮结束，不支持流式回答。
/// 错误的格式是 `{"type": "error", "error": {"type", "message"}, "request_id"}`，回答头带 `request-id`。
#[test]
fn anthropic_requests_are_checked_as_anthropic_checks_them() {
    let fake = FakeModel::start().unwrap();
    let body = message("fake-claude", 100).to_string();
    let r = send(&fake, "POST", "/v1/messages", &[("x-api-key", KEY)], &body);
    assert_eq!(r.status, 400, "{}", r.body);
    let error = r.json();
    assert_eq!(error["type"], "error");
    assert_eq!(
        error["error"]["message"],
        "anthropic-version: header is required"
    );
    assert_eq!(r.header("request-id"), error["request_id"].as_str());
    let r = send(
        &fake,
        "POST",
        "/v1/messages",
        &[
            ("x-api-key", "sk-wrong"),
            ("anthropic-version", "2026-10-21"),
        ],
        &body,
    );
    assert_eq!(
        (r.status, &r.json()["error"]["type"]),
        (401, &json!("authentication_error"))
    );
    // 密钥也可以写在 `Authorization: Bearer` 里
    let auth = format!("Bearer {KEY}");
    let r = send(
        &fake,
        "POST",
        "/v1/messages",
        &[
            ("Authorization", &auth),
            ("anthropic-version", "2026-10-21"),
        ],
        &body,
    );
    assert_eq!(r.status, 200, "{}", r.body);

    let raw = send(
        &fake,
        "POST",
        "/v1/messages",
        &[("x-api-key", KEY), ("anthropic-version", "2026-10-21")],
        "[1, 2]",
    );
    assert_eq!(raw.status, 400, "{}", raw.body);
    let user = json!([{ "role": "user", "content": "hi" }]);
    for (body, status, said) in [
        (
            json!({ "max_tokens": 10, "messages": user }),
            400,
            "model: Field required",
        ),
        (
            json!({ "model": "fake-claude", "messages": user }),
            400,
            "max_tokens: Field required",
        ),
        (
            json!({ "model": "fake-claude", "max_tokens": 10, "temperature": 0.2, "messages": user }),
            400,
            "temperature: this parameter is not supported in API version 2026-10-21",
        ),
        (
            json!({ "model": "fake-claude", "max_tokens": 10, "messages": [] }),
            400,
            "messages: at least one message is required",
        ),
        (
            json!({ "model": "fake-claude", "max_tokens": 10, "messages": [{ "role": "assistant", "content": "hi" }] }),
            400,
            "roles must alternate",
        ),
        (
            json!({ "model": "fake-claude", "max_tokens": 10,
                    "messages": [{ "role": "user", "content": "hi" }, { "role": "assistant", "content": "I" }] }),
            400,
            "prefill",
        ),
        (
            json!({ "model": "fake-claude", "max_tokens": 10, "stream": true, "messages": user }),
            400,
            "stream",
        ),
        (
            json!({ "model": "fake-nobody", "max_tokens": 10, "messages": user }),
            404,
            "model: fake-nobody",
        ),
    ] {
        let r = anthropic(&fake, &body);
        assert_eq!(r.status, status, "{body}: {}", r.body);
        let message = r.json()["error"]["message"].as_str().unwrap().to_string();
        assert!(message.contains(said), "{body}: {message}");
    }
    // 较早的 API 版本接受采样参数
    let older = json!({ "model": "fake-claude", "max_tokens": 10, "temperature": 0.2, "top_p": 0.9, "messages": user });
    assert_eq!(anthropic_on(&fake, "2023-06-01", &older).status, 200);

    // 系统指令和内容都可以写成文字块
    let blocks = json!({ "model": "fake-claude", "max_tokens": 200,
        "system": [{ "type": "text", "text": "Summarise the footprint." }, { "type": "image", "source": {} }],
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "这周" }] }] });
    let r = anthropic(&fake, &blocks);
    assert_eq!(r.status, 200, "{}", r.body);
    let text = r.json()["content"][0]["text"].as_str().unwrap().to_string();
    assert!(
        text.contains("建议"),
        "a footprint answer in the user's language: {text}"
    );
}

/// Anthropic 格式下每个模型的回答方式：正常回答（`max_tokens` 不够时 `stop_reason` 为 `max_tokens`）、
/// 推理（不显示内容的 `thinking` 块）、拒绝回答、限流、额度用完、过载（529）、过一次就好的过载、服务器错误和慢的回答。
#[test]
fn anthropic_models_answer_the_way_they_are_named() {
    let fake = FakeModel::start().unwrap();
    let r = anthropic(&fake, &message("fake-claude", 400));
    assert_eq!(r.status, 200, "{}", r.body);
    let answer = r.json();
    assert_eq!(
        (&answer["type"], &answer["role"], &answer["stop_reason"]),
        (&json!("message"), &json!("assistant"), &json!("end_turn"))
    );
    let text = answer["content"][0]["text"].as_str().unwrap();
    assert_eq!(answer["usage"]["output_tokens"], text.chars().count());
    assert_eq!(answer["usage"]["input_tokens"], "How was the week?".len());
    assert!(r.header("request-id").unwrap().starts_with("req_fake"));
    let r = anthropic(&fake, &message("fake-claude", 3));
    assert_eq!(r.json()["stop_reason"], "max_tokens");
    assert_eq!(
        r.json()["content"][0]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        3
    );

    let r = anthropic(&fake, &message("fake-reasoner", REASONING_TOKENS + 6));
    let answer = r.json();
    assert_eq!(answer["content"][0]["type"], "thinking");
    assert_eq!(
        answer["content"][1]["text"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        6
    );
    assert_eq!(answer["usage"]["output_tokens"], REASONING_TOKENS + 6);
    // 推理用完了上限：只有推理，没有文字
    let r = anthropic(&fake, &message("fake-reasoner", REASONING_TOKENS));
    assert_eq!(
        r.json()["content"].as_array().unwrap().len(),
        1,
        "{}",
        r.body
    );

    let refused = anthropic(&fake, &message("fake-refusal", 100)).json();
    assert_eq!(
        (&refused["stop_reason"], &refused["content"]),
        (&json!("refusal"), &json!([]))
    );
    assert_eq!(refused["stop_details"]["type"], "refusal");

    let r = anthropic(&fake, &message("fake-rate-limit", 100));
    assert_eq!(
        (r.status, &r.json()["error"]["type"]),
        (429, &json!("rate_limit_error"))
    );
    assert_eq!(r.header("retry-after"), Some("0"));
    let r = anthropic(&fake, &message("fake-quota", 100));
    assert_eq!(r.status, 429);
    assert_eq!(r.header("retry-after"), None);
    let r = anthropic(&fake, &message("fake-overloaded", 100));
    assert_eq!((r.status, r.reason.as_str()), (529, "Overloaded"));
    assert_eq!(
        (&r.json()["error"]["type"], r.header("retry-after")),
        (&json!("overloaded_error"), Some("0"))
    );
    let flaky: Vec<u16> = (0..4)
        .map(|_| anthropic(&fake, &message("fake-flaky", 100)).status)
        .collect();
    assert_eq!(flaky, [529, 200, 529, 200]);
    let r = anthropic(&fake, &message("fake-server-error", 100));
    assert_eq!(r.status, 500);
    assert!(
        r.header("request-id").is_some() && r.body.contains("<html>"),
        "{}",
        r.body
    );

    let asked = Instant::now();
    assert_eq!(anthropic(&fake, &message("fake-slow", 100)).status, 200);
    assert!(asked.elapsed() >= SLOW_ANSWER);
}

/// 假服务只读它够用的 HTTP：请求行不完整、请求体太大的请求不回答就关闭连接；没有发请求就关闭的连接也不影响之后的请求。
/// `Debug` 只显示监听的地址。
#[test]
fn requests_it_cannot_read_are_closed_without_an_answer() {
    let fake = FakeModel::start().unwrap();
    assert!(exchange(&fake, b"\r\n\r\n").is_none());
    let huge = "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n";
    assert!(exchange(&fake, huge.as_bytes()).is_none());
    drop(TcpStream::connect(fake.addr()).unwrap());
    assert_eq!(openai(&fake, &chat("fake-chat")).status, 200);
    let shown = format!("{fake:?}");
    assert!(
        shown.contains(&fake.addr().to_string()) && !shown.contains(KEY),
        "{shown}"
    );
}

/// 独立运行的 `weflow-fake-model`：启动后先打印一行 JSON，写明两种格式的基础地址、密钥和模型，然后一直运行；
/// `--help` 打印用法，参数不对时把用法写到 stderr 并以 2 退出，监听不了时以 1 退出。
#[test]
fn the_program_prints_where_it_listens() {
    let program = env!("CARGO_BIN_EXE_weflow-fake-model");
    let mut child = Command::new(program)
        .args([
            "--host",
            "127.0.0.1",
            "--port",
            "0",
            "--key",
            "sk-of-this-run",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let started: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(started["type"], "fake_model_started");
    assert_eq!(started["key"], "sk-of-this-run");
    let ids: Vec<&str> = MODELS.iter().map(|m| m.id).collect();
    assert_eq!(started["models"], json!(ids));
    let base = started["openaiBaseUrl"].as_str().unwrap();
    let addr = base
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap()
        .to_string();
    assert_eq!(started["anthropicBaseUrl"], format!("http://{addr}"));
    let mut stream = TcpStream::connect(&addr).unwrap();
    write!(
        stream,
        "GET /v1/models HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer sk-of-this-run\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
    let _ = child.kill();
    let _ = child.wait();

    let run = |args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (code, stdout, _) = run(&["--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.starts_with("usage: weflow-fake-model"), "{stdout}");
    for bad in [&["--verbose"][..], &["--port"]] {
        let (code, _, stderr) = run(bad);
        assert_eq!(code, Some(2), "{bad:?}");
        assert!(
            stderr.starts_with("usage: weflow-fake-model"),
            "{bad:?}: {stderr}"
        );
    }
    let (code, _, stderr) = run(&["--host", "127.0.0.1", "--port", "99999"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.contains("cannot listen on 127.0.0.1:99999"),
        "{stderr}"
    );
}
