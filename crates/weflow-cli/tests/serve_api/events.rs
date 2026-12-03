//! 事件流：`/health/events`、作业的事件、服务停止时的 `bye` 和清理，以及新消息的推送。

use std::io::{Read, Write};
use std::net::TcpStream;

use serde_json::{json, Value};
use weflow_native::fixture::Fixture;

use super::common::{
    account, account_home, contract, misfits, start, start_env, temp_root, Server, TOKEN,
};
use super::stop;

/// 等一个应当出现的事件的最长秒数。条件成立就不再等，所以给得宽：插桩的构建在负载高时也来得及。
const WAIT: u64 = 60;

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
    assert!(events.wait_for("event: heartbeat", WAIT), "{}", events.text);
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
        events.wait_for("event: heartbeat\ndata: {}\n\n", WAIT),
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

/// `text`（分块传输的原始回答，块的长度各占一行）中心跳以外的事件：（名称，数据）。
fn events_in(text: &str) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    let mut name = None;
    for line in text.lines() {
        if let Some(event) = line.strip_prefix("event: ") {
            name = Some(event.to_string());
        } else if let Some(data) = line.strip_prefix("data: ") {
            match name.take() {
                Some(event) if event != "heartbeat" => {
                    found.push((event, serde_json::from_str(data).unwrap()));
                }
                _ => {}
            }
        }
    }
    found
}

/// `GET /jobs/events` 汇总所有作业的进度（#1351）：`--max-tasks 2` 时两个作业可以同时运行，
/// 两者的进度和结束都从这一个事件流收到，数据符合契约，事件不带 id；服务停止时它以 `bye` 结束。
#[test]
fn one_stream_follows_every_job() {
    let root = temp_root("jobs-events");
    let home = account_home(&root);
    let mut server = start_env(
        &home,
        &["--api-token", TOKEN, "--max-tasks", "2"],
        &[("WEFLOW_SSE_HEARTBEAT_MS", "200")],
    );
    let auth = format!("Bearer {TOKEN}");
    assert_eq!(server.request("GET", "/jobs/events", &[], "").status, 401);
    let r = server.call("POST", "/jobs/events", "");
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "GET"));

    // 收到心跳时已经订阅，之后才启动作业
    let mut events = EventStream::open_at(&server, "/jobs/events", &[("Authorization", &auth)]);
    assert!(events.wait_for("event: heartbeat", WAIT), "{}", events.text);
    assert!(events.text.starts_with("HTTP/1.1 200"), "{}", events.text);
    let ids: Vec<String> = (0..2)
        .map(|n| {
            let body = json!({ "out": root.join(format!("backup-{n}.zip")) }).to_string();
            let r = server.request(
                "POST",
                "/backup/create",
                &[("Authorization", &auth), ("Prefer", "respond-async")],
                &body,
            );
            assert_eq!(r.status, 202, "{}", r.body);
            r.json()["data"]["id"].as_str().unwrap().to_string()
        })
        .collect();
    for id in &ids {
        let finished = format!("event: finished\ndata: {{\"id\":\"{id}\"");
        assert!(events.wait_for(&finished, WAIT), "{}", events.text);
    }

    let seen = events_in(&events.text);
    let contract = contract();
    for (name, data) in &seen {
        let schema = match name.as_str() {
            "progress" => "JobProgressEvent",
            "finished" => "Job",
            other => panic!("an event named {other}: {}", events.text),
        };
        let schema = json!({ "$ref": format!("#/components/schemas/{schema}") });
        assert_eq!(
            misfits(&contract, &schema, data),
            Vec::<String>::new(),
            "{name}: {data}"
        );
    }
    for id in &ids {
        let of = |name: &str| {
            seen.iter()
                .enumerate()
                .filter(|(_, (n, d))| n == name && d["id"] == id.as_str())
                .map(|(i, (_, d))| (i, d))
                .collect::<Vec<_>>()
        };
        let (progress, finished) = (of("progress"), of("finished"));
        assert!(!progress.is_empty(), "{id}: {}", events.text);
        // 结束只发一次，在这个作业的进度之后，不带结果
        let [(end, job)] = finished[..] else {
            panic!("{id}: {}", events.text)
        };
        assert!(progress.iter().all(|(i, _)| *i < end), "{}", events.text);
        assert_eq!(job["status"], "succeeded", "{job}");
        assert!(job.get("result").is_none(), "{job}");
    }
    assert!(
        !events.text.lines().any(|line| line.starts_with("id:")),
        "{}",
        events.text
    );

    // 服务被要求结束（stdin 关闭，见 `stop`）时以 `bye` 结束
    drop(server.child.stdin.take());
    assert!(events.wait_for("event: bye", WAIT), "{}", events.text);
}

/// Ctrl+C，以及 `systemctl stop` 和关闭终端时发出的信号，以同样的方式停止服务（#810）：
/// 事件流以 `bye` 结束，作业的进程也随服务结束。Ctrl+C 是中断（退出码 130）；其他信号是请服务结束，
/// 服务正常结束（退出码 0）。Windows 上的 Ctrl+C 不能只发给一个进程组，只在 Unix 上测试；
/// Windows 的 Ctrl+Break 见 [`a_server_asked_to_end_says_bye_cleans_up_and_exits_with_0`]。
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
        assert!(events.wait_for("event: hello", WAIT), "{}", events.text);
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
            events.wait_for("event: bye", WAIT),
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

/// 被要求结束的服务以 `bye` 结束打开的事件流，删除它为返回的文件建的文件夹和锁（#815），然后以退出码 0 退出（#810）。
/// 请求有两种：服务管理器的（Unix 上的 SIGTERM，Windows 上对服务的进程组发的 Ctrl+Break，与 `systemctl stop`、
/// 关闭控制台窗口时相同；Windows 上测试没有控制台时发不出，这时跳过），以及带 `WEFLOW_CANCEL_ON_STDIN` 时 stdin 的结束
/// （测试发不出前一种时用它，测试进程意外结束时服务也因此退出）。
#[test]
fn a_server_asked_to_end_says_bye_cleans_up_and_exits_with_0() {
    for by_signal in [true, false] {
        let root = temp_root(if by_signal {
            "asked-to-end"
        } else {
            "stdin-ends"
        });
        let mut server = start(&root, &["--api-token", TOKEN, "--api-only"]);
        let mut events = EventStream::open_at(&server, "/health/events", &[]);
        assert!(events.wait_for("event: hello", WAIT), "{}", events.text);
        // 服务运行期间持有 `serve-files/` 下自己的文件夹和它旁边的锁
        let files = root.join("cache").join("serve-files");
        let held = || -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&files)
                .map(|dir| {
                    dir.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names
        };
        let own = held();
        assert_eq!(own.len(), 2, "{own:?}");
        assert_eq!(own[1], format!("{}.lock", own[0]), "{own:?}");

        if by_signal {
            if !stop::ask_to_end(&mut server.child) {
                continue;
            }
        } else {
            drop(server.child.stdin.take());
        }
        assert!(
            events.wait_for("event: bye", WAIT),
            "by signal: {by_signal}: {}",
            events.text
        );
        assert!(
            events.text.contains("\"reason\":\"stopped\""),
            "{}",
            events.text
        );
        let ended = stop::wait_for_exit(&mut server.child, stop::PATIENCE)
            .unwrap_or_else(|| panic!("by signal: {by_signal}: the server did not end by itself"));
        assert_eq!(ended.code(), Some(0), "by signal: {by_signal}: {ended:?}");
        assert_eq!(held(), Vec::<String>::new(), "by signal: {by_signal}");
    }
}

/// 一看到 `server_started` 就请服务退出（像启动后不久就停止服务的服务管理器那样），服务同样清理后以 0 退出：
/// 它在说开始之前就接管了停止的请求（#1390）。Windows 上测试没有控制台、发不出请求时跳过。
#[test]
fn a_server_asked_to_end_right_after_it_starts_cleans_up_and_exits_with_0() {
    for round in 0..3 {
        let root = temp_root("asked-to-end-at-once");
        let mut server = start(&root, &["--api-token", TOKEN, "--api-only"]);
        if !stop::ask_to_end(&mut server.child) {
            return;
        }
        let ended = stop::wait_for_exit(&mut server.child, stop::PATIENCE)
            .unwrap_or_else(|| panic!("round {round}: the server did not end by itself"));
        assert_eq!(ended.code(), Some(0), "round {round}: {ended:?}");
        let files = root.join("cache").join("serve-files");
        let left: Vec<_> = std::fs::read_dir(&files)
            .map(|dir| dir.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "round {round}: {left:?}");
    }
}

/// `text` 中第一个含 `needle` 的事件的 ID：含 `needle` 的那一行之前最近的 `id:` 行。
fn id_of(text: &str, needle: &str) -> Option<u64> {
    let mut id = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("id: ") {
            id = value.trim().parse().ok();
        } else if line.contains(needle) {
            return id;
        }
    }
    None
}

/// 第 `n` 条探测消息的文字。
fn probe(n: i64) -> String {
    format!("probe {n} of the push engine")
}

/// 改写标准账号的第二个消息库和会话库：Bob 原有的两条消息，Carol 发来的 `probes` 条探测消息（一条比一条新），
/// `news` 时还有 Bob 的一条新消息。
fn write_push_account(fixture: &Fixture, probes: i64, news: bool) {
    use weflow_native::fixture::{MsgSpec, SessionSpec, DAY, T0};
    let probe_time = |n: i64| T0 + 6 * DAY + n * 60;
    let mut bob = vec![
        MsgSpec::text(4, "wxid_me", T0 + 3 * DAY, "later, compressed").compressed(),
        MsgSpec::text(5, "wxid_bob", T0 + 4 * DAY, "see you"),
    ];
    let (bob_last, bob_summary, bob_unread) = if news {
        bob.push(MsgSpec::text(6, "wxid_bob", T0 + 5 * DAY, "brand new"));
        (T0 + 5 * DAY, "brand new", 3)
    } else {
        (T0 + 4 * DAY, "see you", 2)
    };
    let carol: Vec<MsgSpec> = (1..=probes)
        .map(|n| MsgSpec::text(n, "wxid_carol", probe_time(n), &probe(n)))
        .collect();
    fixture.message_shard(1, &[("wxid_bob", bob), ("wxid_carol", carol)]);
    let last_probe = probe(probes);
    fixture.session_db(&[
        SessionSpec {
            username: "wxid_bob",
            summary: bob_summary,
            last_timestamp: bob_last,
            unread: bob_unread,
            last_msg_type: 1,
            ..Default::default()
        },
        SessionSpec {
            username: "room1@chatroom",
            summary: "ok",
            last_timestamp: T0 + 2 * DAY,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        },
        SessionSpec {
            username: "gh_news",
            summary: "daily",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 49,
            ..Default::default()
        },
        SessionSpec {
            username: "wxid_carol",
            summary: &last_probe,
            last_timestamp: probe_time(probes),
            unread: probes,
            last_msg_type: 1,
            ..Default::default()
        },
    ]);
}

#[test]
fn new_messages_are_pushed_as_events() {
    use std::time::{Duration, Instant};
    let root = temp_root("push");
    let (home, fixture) = account(&root);
    let server = start(&home, &["--api-token", TOKEN]);

    // 像浏览器那样带着 `Accept-Encoding` 请求：事件随到随发，不压缩
    let mut first = EventStream::open(&server, &[("Accept-Encoding", "gzip, deflate, br")]);
    assert!(first.wait_for("event: ready", WAIT), "{}", first.text);
    assert!(
        !first.text.to_ascii_lowercase().contains("content-encoding"),
        "{}",
        first.text
    );
    assert!(first.text.starts_with("HTTP/1.1 200"), "{}", first.text);
    assert!(first.text.contains("text/event-stream"), "{}", first.text);
    // 第一个事件流打开之后，推送引擎才读取基线，在那之前写入的消息算作已有的消息，不推送。
    // 所以先写 Carol 的探测消息，几秒内没有推送出来就再写一条更新的，直到推送出来一条：
    // 这时引擎已经记下基线、在按轮查找新消息
    let deadline = Instant::now() + Duration::from_secs(2 * WAIT);
    let mut probes = 0;
    loop {
        probes += 1;
        write_push_account(&fixture, probes, false);
        if first.wait_for(&probe(probes), 5) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "none of {probes} probes was pushed: {}",
            first.text
        );
    }

    // Bob 又发了消息：会话的时间更新了，第二个消息库里多了一条新消息
    write_push_account(&fixture, probes, true);
    assert!(first.wait_for("brand new", WAIT), "{}", first.text);
    assert!(first.text.contains("event: message.new"), "{}", first.text);
    assert!(
        first.text.contains(r#""sessionId":"wxid_bob""#),
        "{}",
        first.text
    );
    let id = id_of(&first.text, "brand new").unwrap_or_else(|| panic!("{}", first.text));

    // 之后才连上的页面收到保留着的事件；在这些事件之后重新连上的页面不会再收到一次
    let mut later = EventStream::open(&server, &[]);
    assert!(later.wait_for("brand new", WAIT), "{}", later.text);
    let last = id.to_string();
    let mut again = EventStream::open(&server, &[("Last-Event-ID", &last)]);
    assert!(again.wait_for("event: ready", WAIT), "{}", again.text);
    assert!(!again.wait_for("brand new", 2), "{}", again.text);
    // 带着上一次运行的 ID（比如从 1 开始的）重新连上的页面，不会漏掉这次运行的事件：
    // 这次运行的 ID 从服务启动时的毫秒时间开始
    assert!(id > 1_700_000_000_000, "{id}");
    let mut restarted = EventStream::open(&server, &[("Last-Event-ID", "57")]);
    assert!(restarted.wait_for("brand new", WAIT), "{}", restarted.text);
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

/// 推送开始时读不出会话列表：警告一次，不随每秒的重试重复；读出来之后以那时的内容为基线，之后的新消息照常推送。
#[test]
fn a_push_baseline_that_cannot_be_read_is_warned_of_once_and_read_later() {
    use std::time::{Duration, Instant};
    let root = temp_root("push-unread");
    let (home, fixture) = account(&root);
    fixture.damage("session/session.db", |page| page > 1);
    let server = start(&home, &["--api-token", TOKEN]);
    let mut events = EventStream::open(&server, &[]);
    assert!(events.wait_for("event: ready", WAIT), "{}", events.text);
    let warned = || -> Vec<String> {
        let lines = server.stderr.lock().unwrap();
        lines
            .iter()
            .filter(|line| line.contains("push: Reading the chat list failed"))
            .cloned()
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(WAIT);
    while warned().is_empty() {
        assert!(Instant::now() < deadline, "no warning");
        std::thread::sleep(Duration::from_millis(100));
    }
    // 引擎每秒重试一次
    events.wait_for("not in the stream", 4);
    assert_eq!(warned().len(), 1, "{:?}", warned());

    // 改写会话库就恢复了它；基线读出来之前写入的消息不推送，所以几秒内没有推送出来就再写一条更新的
    let deadline = Instant::now() + Duration::from_secs(2 * WAIT);
    let mut probes = 0;
    loop {
        probes += 1;
        write_push_account(&fixture, probes, false);
        if events.wait_for(&probe(probes), 5) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "none of {probes} probes was pushed: {}",
            events.text
        );
    }
    assert_eq!(warned().len(), 1, "{:?}", warned());
}
