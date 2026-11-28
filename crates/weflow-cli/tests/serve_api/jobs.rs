//! 后台作业：运行、取消和并发限制；`return=file` 写出的文件随回答或作业返回，用完后删除。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;

use serde_json::{json, Value};

use super::common::{account_home, form_parts, run_cli, start, temp_root, TOKEN};

/// 在 `home` 上运行的服务为各个请求建的文件夹，即 `serve-files/` 下每个服务自己的文件夹里的内容（#815）。
fn request_folders(home: &std::path::Path) -> Vec<PathBuf> {
    let Ok(servers) = std::fs::read_dir(home.join("cache").join("serve-files")) else {
        return Vec::new();
    };
    servers
        .flatten()
        .filter(|s| s.path().is_dir())
        .flat_map(|s| std::fs::read_dir(s.path()).unwrap().flatten())
        .map(|r| r.path())
        .collect()
}

/// 最多等 10 秒，直到 `done` 成立：服务发出回答之后才做这些事（如删除请求的文件夹）。
fn soon(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// `key db` 作业一直运行到被取消（等待期间它的标准输入保持打开），取消后远在被强行结束之前就自己结束：
/// 已经挂钩时会先从微信中撤掉挂钩（#287）。这里在它等待微信时取消，那时还没有挂钩。
#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn a_key_db_job_runs_until_cancelled_then_ends_by_itself() {
    let root = temp_root("key-db-job");
    let server = start(&root, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let r = server.request(
        "POST",
        "/key/db",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        &json!({ "timeout": 60 }).to_string(),
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    std::thread::sleep(std::time::Duration::from_secs(3));
    let job = server.call("GET", &format!("/jobs/{id}"), "").json()["data"].clone();
    assert_eq!(job["status"], "running", "{job}");
    let asked = std::time::Instant::now();
    let r = server.call("DELETE", &format!("/jobs/{id}"), "");
    assert_eq!(r.status, 200, "{}", r.body);
    let job = loop {
        let job = server.call("GET", &format!("/jobs/{id}"), "").json()["data"].clone();
        if job["status"] != "running" {
            break job;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(job["status"], "cancelled", "{job}");
    // 10 秒后才会被强行结束；它自己大约一秒内就结束
    assert!(
        asked.elapsed() < std::time::Duration::from_secs(8),
        "{:?}",
        asked.elapsed()
    );
}

/// 服务器推送事件（SSE）流中的各个事件：（名字，数据）。
fn sse_events(body: &str) -> Vec<(String, Value)> {
    body.split("\n\n")
        .filter_map(|block| {
            let mut name = None;
            let mut data = None;
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("event: ") {
                    name = Some(v.to_string());
                } else if let Some(v) = line.strip_prefix("data: ") {
                    data = Some(serde_json::from_str(v).unwrap());
                }
            }
            Some((name?, data?))
        })
        .collect()
}

#[test]
fn jobs_run_in_the_background() {
    let root = temp_root("jobs");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let out = root.join("backup.zip");
    let body = json!({ "out": out }).to_string();

    let r = server.request(
        "POST",
        "/backup/create",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        &body,
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let job = r.json()["data"].clone();
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(r.headers["location"], format!("/jobs/{id}"));
    assert!(matches!(job["status"].as_str(), Some("queued" | "running")));
    assert_eq!(
        job["command"].as_array().unwrap()[..3],
        json!(["weflow", "--json", "--progress"])
            .as_array()
            .unwrap()[..]
    );

    // 事件：状态，`--progress` 给出的进度，最后是结果
    let r = server.call("GET", &format!("/jobs/{id}/events"), "");
    assert_eq!(r.status, 200);
    assert!(r.headers["content-type"].starts_with("text/event-stream"));
    let events = sse_events(&r.body);
    let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names.first(), Some(&"status"), "{names:?}");
    assert!(names.contains(&"progress"), "{names:?}");
    let (last, result) = events.last().unwrap();
    assert_eq!(last, "result");
    assert_eq!(result["status"], "succeeded", "{result}");
    assert_eq!(result["result"]["success"], true);
    assert!(out.is_file());

    // 作业保留它的结果；晚来的订阅者仍能收到每个事件
    let r = server.call("GET", &format!("/jobs/{id}"), "");
    assert_eq!(r.status, 200);
    let doc = r.json()["data"].clone();
    assert_eq!(
        (
            doc["status"].as_str(),
            doc["exitCode"].as_i64(),
            doc["httpStatus"].as_u64()
        ),
        (Some("succeeded"), Some(0), Some(200))
    );
    assert_eq!(doc["result"], result["result"]);
    let again = sse_events(&server.call("GET", &format!("/jobs/{id}/events"), "").body);
    assert_eq!(again.len(), events.len());
    // 带 `Last-Event-ID` 时只收到更新的事件
    let r = server.request(
        "GET",
        &format!("/jobs/{id}/events"),
        &[("Authorization", &auth), ("Last-Event-ID", "1")],
        "",
    );
    assert_eq!(sse_events(&r.body).len(), events.len() - 1);

    let list = server.call("GET", "/jobs", "").json();
    assert_eq!(list["data"][0]["id"], id.as_str());
    assert!(list["data"][0].get("result").is_none());

    // 命令失败时作业也失败，带着命令的报错
    let r = server.request(
        "GET",
        "/chat/messages?session-id=x&limit=many",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    let failed = r.json()["data"]["id"].as_str().unwrap().to_string();
    let events = sse_events(
        &server
            .call("GET", &format!("/jobs/{failed}/events"), "")
            .body,
    );
    let (_, result) = events.last().unwrap();
    assert_eq!(result["status"], "failed", "{result}");
    assert_eq!(result["result"]["success"], false);

    // DELETE 把已结束的作业从列表中删除
    assert_eq!(
        server.call("DELETE", &format!("/jobs/{id}"), "").status,
        200
    );
    assert_eq!(server.call("GET", &format!("/jobs/{id}"), "").status, 404);
    assert_eq!(server.call("GET", "/jobs/nope/events", "").status, 404);
    let r = server.call("POST", "/jobs", "");
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "GET"));
    // 人类可读的回答（`std=out`）不能作为作业运行
    let r = server.request(
        "GET",
        "/config/path?std=out",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 400);
}

#[test]
fn files_come_back_with_the_result() {
    let root = temp_root("files");
    let home = account_home(&root);
    // 服务启动时清除之前运行留下的文件：较早版本的 WeFlow 留下的文件夹，
    // 以及被强行结束的服务留下的文件夹（锁随它的进程结束而释放）
    let files = home.join("cache").join("serve-files");
    let stale = files.join("old");
    let killed = files.join("aaaaaaaaaaaaaaaa");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::create_dir_all(killed.join("request")).unwrap();
    std::fs::write(files.join("aaaaaaaaaaaaaaaa.lock"), b"").unwrap();
    let server = start(&home, &["--api-token", TOKEN]);
    assert!(!stale.exists() && !killed.exists());
    assert!(!files.join("aaaaaaaaaaaaaaaa.lock").exists());

    // 不给 `--out`：服务选文件夹，命令给文件命名
    let r = server.call("POST", "/export/sessions?return=file", "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.headers["content-type"].starts_with("multipart/form-data; boundary="));
    assert_eq!(
        r.headers["content-length"].parse::<usize>().unwrap(),
        r.bytes.len()
    );
    let parts = form_parts(&r);
    assert_eq!(parts.len(), 2);
    assert!(parts[0].0.contains("name=\"result\""), "{}", parts[0].0);
    let result: Value = serde_json::from_slice(&parts[0].1).unwrap();
    assert_eq!(result["success"], true);
    let path = PathBuf::from(result["data"]["path"].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "sessions.json");
    assert!(
        path.starts_with(home.join("cache").join("serve-files")),
        "{path:?}"
    );
    assert!(
        parts[1].0.contains("filename=\"sessions.json\""),
        "{}",
        parts[1].0
    );
    assert!(
        parts[1].0.contains("Content-Type: application/json"),
        "{}",
        parts[1].0
    );
    let sent: Value = serde_json::from_slice(&parts[1].1).unwrap();
    assert!(sent.is_object() || sent.is_array(), "{sent}");
    // 发出之后，文件和它的文件夹都被删除（#815）
    soon("the request's folder removed once sent", || {
        !path.parent().unwrap().exists()
    });
    assert!(request_folders(&home).is_empty());

    // 给了 `--out` 时文件写到那里，同时也发回来
    let out = root.join("mine.zip");
    let r = server.call(
        "POST",
        "/backup/create?return=file",
        &json!({ "out": out }).to_string(),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let parts = form_parts(&r);
    let result: Value = serde_json::from_slice(&parts[0].1).unwrap();
    assert_eq!(
        std::fs::canonicalize(result["data"]["path"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&out).unwrap()
    );
    assert!(
        parts[1].0.contains("Content-Type: application/zip"),
        "{}",
        parts[1].0
    );
    assert_eq!(parts[1].1, std::fs::read(&out).unwrap());

    // 这个文件夹属于 `cache list` 的 `api` 一项（`cache clear --api` 清除它）
    let (_, stdout, _) = run_cli(&home, &["--json", "cache", "list"]);
    let list: Value = serde_json::from_str(&stdout).unwrap();
    let api = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part"] == "api")
        .unwrap()
        .clone();
    assert!(api["paths"].to_string().contains("serve-files"), "{api}");

    // 失败时是通常的 JSON 错误，不留下文件夹
    let r = server.call(
        "POST",
        "/export/messages?return=file",
        r#"{"session-id": "x", "format": "nope"}"#,
    );
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["success"], false);
    let r = server.call(
        "POST",
        "/export/messages?return=file",
        r#"{"session-id": "nobody", "format": "txt"}"#,
    );
    assert_ne!(r.status, 200, "{}", r.body);
    soon("the folder of a failed request removed", || {
        request_folders(&home).is_empty()
    });
    // 只有写出一个文件的命令可以这样用
    for (method, target) in [
        ("GET", "/chat/sessions?return=file"),
        ("POST", "/export/media?return=file"),
        ("POST", "/export/sessions?return=file&std=out"),
        ("POST", "/export/sessions?return=zip"),
    ] {
        let r = server.call(method, target, "");
        assert_eq!(r.status, 400, "{target}: {}", r.body);
    }
    // 多种格式不打包时写出的是文件夹：在运行任何东西之前就被拒绝，直接请求和作业都一样
    let several = r#"{"session-id": "wxid_bob", "format": ["html", "txt"]}"#;
    let r = server.call("POST", "/export/messages?return=file", several);
    assert_eq!(r.status, 400, "{}", r.body);
    assert!(r.body.contains("zip"), "{}", r.body);
    let r = server.request(
        "POST",
        "/export/messages?return=file",
        &[
            ("Authorization", &format!("Bearer {TOKEN}")),
            ("Prefer", "respond-async"),
        ],
        several,
    );
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(server.call("GET", "/jobs", "").json()["data"], json!([]));
    assert!(request_folders(&home).is_empty());
}

#[test]
fn jobs_keep_the_file_they_wrote_for_the_browser() {
    let root = temp_root("job-files");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let async_call = |target: &str| {
        let r = server.request(
            "POST",
            target,
            &[("Authorization", &auth), ("Prefer", "respond-async")],
            "",
        );
        assert_eq!(r.status, 202, "{target}: {}", r.body);
        r.json()["data"]["id"].as_str().unwrap().to_string()
    };
    let finished = |id: &str| {
        let events = sse_events(&server.call("GET", &format!("/jobs/{id}/events"), "").body);
        events.last().unwrap().1.clone()
    };

    // 与直接请求一样由服务选文件夹；作业成功后保留这个文件
    let id = async_call("/export/sessions?return=file");
    let done = finished(&id);
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["file"]["name"], "sessions.json");
    let path = PathBuf::from(done["result"]["data"]["out"].as_str().unwrap());
    assert!(
        path.starts_with(home.join("cache").join("serve-files")),
        "{path:?}"
    );
    let listed = server.call("GET", "/jobs", "").json();
    assert_eq!(
        listed["data"][0]["file"]["size"],
        std::fs::metadata(&path).unwrap().len()
    );

    let r = server.call("GET", &format!("/jobs/{id}/file"), "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.headers["content-type"].starts_with("application/json"));
    assert!(r.headers["content-disposition"].starts_with("attachment; filename=\"sessions.json\""));
    assert_eq!(r.bytes, std::fs::read(&path).unwrap());
    assert_eq!(
        server.call("POST", &format!("/jobs/{id}/file"), "").status,
        405
    );

    // 删除作业时也删除服务选的文件夹
    assert_eq!(
        server.call("DELETE", &format!("/jobs/{id}"), "").status,
        200
    );
    assert!(!path.parent().unwrap().exists());

    // 多种格式用 `--zip` 打包（#342）：作业的文件是这个 zip，各格式的文件在里面
    let id = async_call(
        "/export/messages?return=file&session-id=wxid_bob&format=html&format=txt&zip=true",
    );
    let done = finished(&id);
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["file"]["name"], "wxid_bob.zip", "{done}");
    let r = server.call("GET", &format!("/jobs/{id}/file"), "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(
        r.headers["content-type"].starts_with("application/zip"),
        "{:?}",
        r.headers
    );
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(r.bytes)).unwrap();
    let mut names: Vec<String> = archive.file_names().map(str::to_string).collect();
    names.sort();
    assert_eq!(names, ["wxid_bob.html", "wxid_bob.txt"]);
    let mut text = String::new();
    Read::read_to_string(&mut archive.by_name("wxid_bob.txt").unwrap(), &mut text).unwrap();
    assert!(text.contains("see you"), "{text}");
    let zipped = PathBuf::from(done["result"]["data"]["out"].as_str().unwrap());
    assert!(
        !zipped.with_file_name(".wxid_bob.zip.parts").exists(),
        "the folder the zip was made from is taken away"
    );
    assert_eq!(done["result"]["data"]["files"][1]["out"], "wxid_bob.txt");
    assert_eq!(
        server.call("DELETE", &format!("/jobs/{id}"), "").status,
        200
    );

    // 不带 `return=file` 的作业和失败的作业没有文件
    let plain = async_call("/export/sessions");
    assert_eq!(finished(&plain)["file"], Value::Null);
    assert_eq!(
        server
            .call("GET", &format!("/jobs/{plain}/file"), "")
            .status,
        404
    );
    let failed = async_call("/export/messages?return=file&session-id=x&format=nope");
    assert_eq!(finished(&failed)["status"], "failed");
    assert_eq!(
        server
            .call("GET", &format!("/jobs/{failed}/file"), "")
            .status,
        404
    );
    // 失败的作业的文件夹已经删除
    let left = request_folders(&home);
    assert!(left.is_empty(), "{left:?}");
}

/// 同一个 home 上的第二个服务不动第一个服务的文件，`cache clear --api` 也不动（#815）。
#[test]
fn servers_on_one_home_keep_each_others_files() {
    let root = temp_root("two-servers");
    let home = account_home(&root);
    let first = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let r = first.request(
        "POST",
        "/export/sessions?return=file",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    soon("the job to succeed", || {
        first.call("GET", &format!("/jobs/{id}"), "").json()["data"]["status"] == "succeeded"
    });
    assert_eq!(
        first.call("GET", &format!("/jobs/{id}/file"), "").status,
        200
    );

    let second = start(&home, &["--api-token", TOKEN]);
    assert_eq!(
        first.call("GET", &format!("/jobs/{id}/file"), "").status,
        200,
        "the second server took the first one's file"
    );
    let (_, stdout, _) = run_cli(&home, &["--json", "cache", "clear", "--api", "--yes"]);
    let cleared: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(cleared["success"], true, "{stdout}");
    assert_eq!(
        first.call("GET", &format!("/jobs/{id}/file"), "").status,
        200,
        "cache clear took a running server's file"
    );
    drop(second);
}

/// 接受连接却从不回答的 AI 接口；每个连接打开和关闭时都报告。
fn silent_ai_server() -> (String, std::sync::mpsc::Receiver<&'static str>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let tx = tx.clone();
            let _ = tx.send("open");
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
                let _ = tx.send("closed");
            });
        }
    });
    (url, rx)
}

#[test]
fn jobs_are_cancelled_and_limited() {
    use std::time::Duration;
    let root = temp_root("cancel");
    let (url, ai) = silent_ai_server();
    for (key, value) in [
        ("ai_model_api_base_url", url.as_str()),
        ("ai_model_api_key", "k"),
        ("ai_model_api_model", "m"),
    ] {
        let (exit, _, stderr) = run_cli(&root, &["config", "set", key, value]);
        assert_eq!(exit, 0, "{stderr}");
    }
    let server = start(&root, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let queue = |target: &str| {
        let r = server.request(
            "POST",
            target,
            &[("Authorization", &auth), ("Prefer", "respond-async")],
            "",
        );
        assert_eq!(r.status, 202, "{}", r.body);
        r.json()["data"]["id"].as_str().unwrap().to_string()
    };
    // `insight test` 等待 AI 服务回答（最多 30 秒）
    let first = queue("/insight/test");
    assert_eq!(ai.recv_timeout(Duration::from_secs(30)), Ok("open"));

    // 同时只运行一个任务：再来一个时，直接请求立即被拒绝，作为作业则排队
    let r = server.call("POST", "/insight/test", "");
    assert_eq!(r.status, 429, "{}", r.body);
    assert_eq!(r.headers["retry-after"], "5");
    assert_eq!(r.json()["error"]["code"], "busy");
    let second = queue("/insight/test");
    let r = server.call("GET", &format!("/jobs/{second}"), "");
    assert_eq!(r.json()["data"]["status"], "queued");
    // 读取不被任务挡住
    assert_eq!(server.call("GET", "/config/path", "").status, 200);

    // 取消会结束命令：它到 AI 服务的连接随之断开
    let r = server.call("DELETE", &format!("/jobs/{first}"), "");
    assert_eq!(r.status, 200);
    let doc = r.json()["data"].clone();
    assert_eq!(doc["status"], "cancelled", "{doc}");
    assert_eq!(doc["httpStatus"], 499);
    assert_eq!(doc["result"]["error"]["code"], "user_interrupt");
    assert_eq!(ai.recv_timeout(Duration::from_secs(5)), Ok("closed"));
    // 排队的作业随即开始
    assert_eq!(ai.recv_timeout(Duration::from_secs(30)), Ok("open"));
    let r = server.call("DELETE", &format!("/jobs/{second}"), "");
    assert_eq!(r.json()["data"]["status"], "cancelled");
    assert_eq!(ai.recv_timeout(Duration::from_secs(5)), Ok("closed"));

    // 客户端断开时，它的命令也随之结束
    let mut stream = TcpStream::connect(&server.addr).unwrap();
    write!(
        stream,
        "POST /insight/test HTTP/1.1\r\nHost: {}\r\nAuthorization: {auth}\r\nContent-Length: 0\r\n\r\n",
        server.addr
    )
    .unwrap();
    assert_eq!(ai.recv_timeout(Duration::from_secs(30)), Ok("open"));
    drop(stream);
    assert_eq!(ai.recv_timeout(Duration::from_secs(5)), Ok("closed"));
}

/// 对一个作业取消两次：第一次取消它，第二次把它从列表中删除；两次都不改变它结束的方式。
#[test]
fn a_job_is_cancelled_once_and_then_forgotten() {
    use std::time::Duration;
    let root = temp_root("cancel-twice");
    let (url, ai) = silent_ai_server();
    for (key, value) in [
        ("ai_model_api_base_url", url.as_str()),
        ("ai_model_api_key", "k"),
        ("ai_model_api_model", "m"),
    ] {
        let (exit, _, stderr) = run_cli(&root, &["config", "set", key, value]);
        assert_eq!(exit, 0, "{stderr}");
    }
    let server = start(&root, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let r = server.request(
        "POST",
        "/insight/test",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    assert_eq!(ai.recv_timeout(Duration::from_secs(30)), Ok("open"));

    let r = server.call("DELETE", &format!("/jobs/{id}"), "");
    assert_eq!(r.status, 200);
    let cancelled = r.json()["data"].clone();
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    assert_eq!(ai.recv_timeout(Duration::from_secs(5)), Ok("closed"));
    // 它的事件以结果结束，结果只有一个
    let events = sse_events(&server.call("GET", &format!("/jobs/{id}/events"), "").body);
    let results: Vec<&Value> = events
        .iter()
        .filter(|(n, _)| n == "result")
        .map(|(_, d)| d)
        .collect();
    assert_eq!(results.len(), 1, "{events:?}");
    assert_eq!(results[0]["status"], "cancelled");
    assert_eq!(events.last().unwrap().0, "result");

    let r = server.call("DELETE", &format!("/jobs/{id}"), "");
    assert_eq!(r.status, 200);
    let forgotten = r.json()["data"].clone();
    assert_eq!(
        (
            &forgotten["status"],
            &forgotten["finishedAt"],
            &forgotten["result"]
        ),
        (
            &cancelled["status"],
            &cancelled["finishedAt"],
            &cancelled["result"]
        )
    );
    assert_eq!(server.call("GET", &format!("/jobs/{id}"), "").status, 404);
    assert_eq!(
        server.call("DELETE", &format!("/jobs/{id}"), "").status,
        404
    );
}
