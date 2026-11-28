//! 事件流：`/health/events`、作业的事件、服务停止时的 `bye`，以及新消息的推送。

use std::io::{Read, Write};
use std::net::TcpStream;

use super::common::{account, start, start_env, temp_root, Server, TOKEN};

/// 打开着的事件流连接，以及到目前为止收到的内容。
struct EventStream {
    stream: TcpStream,
    text: String,
}

impl EventStream {
    fn open(server: &Server, headers: &[(&str, &str)]) -> Self {
        let auth = format!("Bearer {TOKEN}");
        Self::open_at(
            server,
            "/api/push/messages",
            &[&[("Authorization", auth.as_str())], headers].concat(),
        )
    }

    fn open_at(server: &Server, path: &str, headers: &[(&str, &str)]) -> Self {
        let mut stream = TcpStream::connect(&server.addr).unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: {}\r\n", server.addr);
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_millis(200)))
            .unwrap();
        Self {
            stream,
            text: String::new(),
        }
    }

    /// 一直读到 `needle` 出现（返回 true）；过了 `secs` 秒或连接关闭时还没有出现则返回 false。
    fn wait_for(&mut self, needle: &str, secs: u64) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
        let mut buf = [0u8; 4096];
        while !self.text.contains(needle) && std::time::Instant::now() < deadline {
            match self.stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.text.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => {}
            }
        }
        self.text.contains(needle)
    }
}

#[test]
fn health_events_say_hello_then_beat_without_a_token() {
    let root = temp_root("health-events");
    let server = start_env(
        &root,
        &["--api-token", TOKEN],
        &[("WEFLOW_SSE_HEARTBEAT_MS", "200")],
    );
    let health = server.request("GET", "/health", &[], "").json();
    let mut events = EventStream::open_at(&server, "/health/events", &[]);
    assert!(events.wait_for("event: heartbeat", 10), "{}", events.text);
    assert!(events.text.starts_with("HTTP/1.1 200"), "{}", events.text);
    assert!(events.text.contains("text/event-stream"), "{}", events.text);
    // 先是 hello，内容与 `/health` 的回答相同；之后是带着 `data` 的心跳
    let hello = events.text.find("event: hello").unwrap();
    assert!(hello < events.text.find("event: heartbeat").unwrap());
    for key in ["apiVersion", "version", "data"] {
        let said = format!("\"{key}\":{}", health[key]);
        assert!(events.text.contains(&said), "{key}: {}", events.text);
    }
    assert!(events.text.contains(&format!(
        "event: heartbeat\ndata: {{\"data\":{}}}",
        health["data"]
    )));
    let beats = events.text.matches("event: heartbeat").count();
    events.wait_for("not in the stream", 1);
    assert!(events.text.matches("event: heartbeat").count() >= beats + 2);

    assert_eq!(
        server.request("POST", "/health/events", &[], "").status,
        405
    );
    // 这里同样检查 `Host` 头
    let mut stream = TcpStream::connect(&server.addr).unwrap();
    stream
        .write_all(
            b"GET /health/events HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
}

/// 作业没有动静时，它的事件流与其他事件流一样，以同样的间隔发送 `heartbeat` 事件：`EventSource` 不报告注释行。
#[test]
fn job_events_beat_while_the_job_is_quiet() {
    // 接受连接却从不回答的仓库：`web install` 一直等着它
    let registry = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let registry_url = format!("http://{}", registry.local_addr().unwrap());
    let root = temp_root("job-heartbeat");
    let server = start_env(
        &root,
        &["--api-token", TOKEN, "--api-only"],
        &[
            ("WEFLOW_WEB_REGISTRY", &registry_url),
            ("WEFLOW_SSE_HEARTBEAT_MS", "200"),
        ],
    );
    let auth = format!("Bearer {TOKEN}");
    let r = server.request(
        "POST",
        "/web/install",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        r#"{"version":"0.1.0"}"#,
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    let mut events = EventStream::open_at(
        &server,
        &format!("/jobs/{id}/events"),
        &[("Authorization", &auth)],
    );
    assert!(
        events.wait_for("event: heartbeat\ndata: {}\n\n", 10),
        "{}",
        events.text
    );
    assert!(!events.text.contains(": ping"), "{}", events.text);
    assert_eq!(
        server
            .request(
                "DELETE",
                &format!("/jobs/{id}"),
                &[("Authorization", &auth)],
                ""
            )
            .status,
        200
    );
    drop(registry);
}

/// Ctrl+C，以及 `systemctl stop` 和关闭终端时发出的信号，以同样的方式停止服务（#810）：
/// 事件流以 `bye` 结束，作业的进程也随服务结束。Ctrl+C 是中断（退出码 130）；其他信号是请服务结束，
/// 服务正常结束（退出码 0）。Windows 无法只给另一个进程发送这些信号，所以只在 Unix 上测试。
#[cfg(unix)]
#[test]
fn every_request_to_stop_says_bye_and_ends_the_jobs() {
    use std::process::Command;

    // 接受连接却从不回答的仓库：`web install` 要等它一分钟
    let registry = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let registry_url = format!("http://{}", registry.local_addr().unwrap());
    let alive = |pid: &str| {
        Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    for (signal, code) in [("INT", 130), ("TERM", 0), ("HUP", 0)] {
        let root = temp_root(&format!("bye-{signal}"));
        let mut server = start_env(
            &root,
            &["--api-token", TOKEN, "--api-only"],
            &[("WEFLOW_WEB_REGISTRY", &registry_url)],
        );
        let mut events = EventStream::open_at(&server, "/health/events", &[]);
        assert!(events.wait_for("event: hello", 10), "{}", events.text);
        let auth = format!("Bearer {TOKEN}");
        let r = server.request(
            "POST",
            "/web/install",
            &[("Authorization", &auth), ("Prefer", "respond-async")],
            r#"{"version":"0.1.0"}"#,
        );
        assert_eq!(r.status, 202, "{signal}: {}", r.body);
        let pid = server.child.id().to_string();
        let jobs = (0..50)
            .find_map(|_| {
                let out = Command::new("pgrep").args(["-P", &pid]).output().unwrap();
                let jobs: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                if jobs.is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    None
                } else {
                    Some(jobs)
                }
            })
            .unwrap_or_else(|| panic!("{signal}: the job's process did not start"));

        let sent = Command::new("kill")
            .args([format!("-{signal}"), pid])
            .status()
            .unwrap();
        assert!(sent.success());
        assert!(
            events.wait_for("event: bye", 5),
            "{signal}: {}",
            events.text
        );
        assert!(
            events.text.contains("\"reason\":\"stopped\""),
            "{signal}: {}",
            events.text
        );
        assert_eq!(server.child.wait().unwrap().code(), Some(code), "{signal}");
        for job in &jobs {
            let gone = (0..50).any(|_| {
                let gone = !alive(job);
                if !gone {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                gone
            });
            assert!(
                gone,
                "{signal}: the job's process {job} outlived the server"
            );
        }
    }
    drop(registry);
}

#[test]
fn new_messages_are_pushed_as_events() {
    use weflow_native::fixture::{MsgSpec, SessionSpec, DAY, T0};
    let root = temp_root("push");
    let (home, fixture) = account(&root);
    let server = start(&home, &["--api-token", TOKEN]);

    // 像浏览器那样带着 `Accept-Encoding` 请求：事件随到随发，不压缩
    let mut first = EventStream::open(&server, &[("Accept-Encoding", "gzip, deflate, br")]);
    assert!(first.wait_for("event: ready", 10), "{}", first.text);
    assert!(
        !first.text.to_ascii_lowercase().contains("content-encoding"),
        "{}",
        first.text
    );
    assert!(first.text.starts_with("HTTP/1.1 200"), "{}", first.text);
    assert!(first.text.contains("text/event-stream"), "{}", first.text);
    // 第一个订阅者连上后，推送引擎在一秒内记下基线
    std::thread::sleep(std::time::Duration::from_secs(2));

    // Bob 又发了消息：会话的时间更新了，第二个消息库里多了一条新消息
    fixture.message_shard(
        1,
        &[(
            "wxid_bob",
            vec![
                MsgSpec::text(4, "wxid_me", T0 + 3 * DAY, "later, compressed").compressed(),
                MsgSpec::text(5, "wxid_bob", T0 + 4 * DAY, "see you"),
                MsgSpec::text(6, "wxid_bob", T0 + 5 * DAY, "brand new"),
            ],
        )],
    );
    fixture.session_db(&[
        SessionSpec {
            username: "wxid_bob",
            summary: "brand new",
            last_timestamp: T0 + 5 * DAY,
            unread: 3,
            last_msg_type: 1,
        },
        SessionSpec {
            username: "room1@chatroom",
            summary: "ok",
            last_timestamp: T0 + 2 * DAY,
            unread: 0,
            last_msg_type: 1,
        },
        SessionSpec {
            username: "gh_news",
            summary: "daily",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 49,
        },
    ]);
    assert!(first.wait_for("brand new", 10), "{}", first.text);
    assert!(first.text.contains("event: message.new"), "{}", first.text);
    assert!(
        first.text.contains(r#""sessionId":"wxid_bob""#),
        "{}",
        first.text
    );
    let id: u64 = first
        .text
        .lines()
        .find_map(|l| l.strip_prefix("id: "))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    // 之后才连上的页面收到保留着的事件；在这些事件之后重新连上的页面不会再收到一次
    let mut later = EventStream::open(&server, &[]);
    assert!(later.wait_for("brand new", 5), "{}", later.text);
    let last = id.to_string();
    let mut again = EventStream::open(&server, &[("Last-Event-ID", &last)]);
    assert!(again.wait_for("event: ready", 5), "{}", again.text);
    assert!(!again.wait_for("brand new", 2), "{}", again.text);
    // 带着上一次运行的 ID（比如从 1 开始的）重新连上的页面，不会漏掉这次运行的事件：
    // 这次运行的 ID 从服务启动时的毫秒时间开始
    assert!(id > 1_700_000_000_000, "{id}");
    let mut restarted = EventStream::open(&server, &[("Last-Event-ID", "57")]);
    assert!(restarted.wait_for("brand new", 5), "{}", restarted.text);
    // 没有新消息：每条消息只推送一次
    assert!(
        !first.wait_for(&format!("id: {}", id + 1), 2),
        "{}",
        first.text
    );

    let r = server.call("POST", "/api/push/messages", "");
    assert_eq!(r.status, 405);
    assert_eq!(
        server.request("GET", "/api/push/messages", &[], "").status,
        401
    );
}
