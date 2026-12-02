//! `weflow web` 和 `weflow serve` 的网页（#148），用测试自己起的仓库（`WEFLOW_WEB_REGISTRY`）：
//! 服务启动后在后台下载这个 weflow 的默认版本，没有网络时重启也立刻显示已保存的版本，
//! 什么版本也没有时只运行命令 API，版本的安装、选定和清理，以及别的 weflow 留下的、用不了的版本被跳过。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

#[cfg(unix)]
mod browser;
mod stop;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use weflow_core::contract::API_VERSION;
use weflow_native::fixture::TestDir;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const TOKEN: &str = "t0k-for-tests";
const REPO: &str = "334456777/weflow-web";
/// 这个 weflow 的默认版本，即 web/package.json 中的版本。
fn built_in() -> String {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/package.json"
    ))
    .unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["version"]
        .as_str()
        .unwrap()
        .to_string()
}

/// 一个版本的包：页面和它的元数据。元数据要求的最低 weflow 版本是 0.0.1，任何 weflow 都适用，
/// 因为 CI 的构建可能没有 tag。
fn package(version: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    let meta = json!({ "name": "weflow-web", "version": version, "apiVersion": API_VERSION, "minBackendVersion": "0.0.1" });
    for (name, content) in [
        (
            "index.html",
            format!("<!doctype html><title>WeFlow {version}</title>"),
        ),
        ("weflow-web.json", meta.to_string()),
    ] {
        zip.start_file(name, opts).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// 起一个回答 `versions` 的 tag 列表、manifest 和 blob 的仓库，不要求令牌；返回它的地址。
fn registry(versions: &[&str]) -> String {
    let packages: HashMap<String, Vec<u8>> = versions
        .iter()
        .map(|v| (v.to_string(), package(v)))
        .collect();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let packages = packages.clone();
            std::thread::spawn(move || answer(stream, &packages));
        }
    });
    format!("http://{addr}")
}

fn answer(mut stream: TcpStream, packages: &HashMap<String, Vec<u8>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let path = line.split(' ').nth(1).unwrap_or("").to_string();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
            break;
        }
    }
    let sha = |b: &[u8]| -> String {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    };
    let base = format!("/v2/{REPO}/");
    let rest = path.strip_prefix(&base).unwrap_or("");
    let (status, body): (&str, Vec<u8>) = if rest.starts_with("tags/list") {
        (
            "200 OK",
            json!({ "tags": packages.keys().collect::<Vec<_>>() })
                .to_string()
                .into_bytes(),
        )
    } else if let Some(version) = rest.strip_prefix("manifests/") {
        // 名字含 `nometa` 的版本，manifest 的注解里不写它需要的 API 和 weflow 版本
        let annotations = if version.contains("nometa") {
            json!({})
        } else {
            json!({ "io.weflow.web.api-version": API_VERSION, "io.weflow.web.min-backend-version": "0.0.1" })
        };
        match packages.get(version) {
            Some(p) => ("200 OK", json!({
                "schemaVersion": 2,
                "artifactType": "application/vnd.weflow.web.v1",
                "layers": [{ "mediaType": "application/vnd.weflow.web.layer.v1+zip", "digest": format!("sha256:{}", sha(p)), "size": p.len() }],
                "annotations": annotations,
            }).to_string().into_bytes()),
            None => ("404 Not Found", Vec::new()),
        }
    } else if let Some(digest) = rest.strip_prefix("blobs/sha256:") {
        match packages.values().find(|p| sha(p) == digest) {
            Some(p) => ("200 OK", p.clone()),
            None => ("404 Not Found", Vec::new()),
        }
    } else {
        ("404 Not Found", Vec::new())
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn temp_root(tag: &str) -> TestDir {
    TestDir::new_in(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("web-versions-{tag}"),
    )
}

fn weflow(home: &Path, registry: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weflow"));
    cmd.env("WEFLOW_HOME", home)
        .env("WEFLOW_LANG", "en")
        .env("WEFLOW_WEB_REGISTRY", registry)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env_remove("WEFLOW_HTTP_TOKEN")
        .stdin(Stdio::null());
    cmd
}

/// 运行 `weflow --json <args>`，检查它成功了，返回回答中的 `data`。
fn cli(home: &Path, registry: &str, args: &[&str]) -> Value {
    let out = weflow(home, registry)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(doc["success"], true, "{args:?}: {doc}");
    doc["data"].clone()
}

/// 运行应当失败的 `weflow --json <args>`，返回回答中的 `error`。
fn cli_error(home: &Path, registry: &str, args: &[&str]) -> Value {
    let out = weflow(home, registry)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{args:?} succeeded");
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(doc["success"], false, "{args:?}: {doc}");
    doc["error"].clone()
}

/// 直接写进 `<home>/cache/web/` 的一个版本，相当于另一个 weflow 留下的。
fn keep(home: &Path, version: &str, api_version: &str, min_backend_version: &str) {
    let dir = home.join("cache").join("web").join(version);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("index.html"),
        format!("<!doctype html><title>WeFlow {version}</title>"),
    )
    .unwrap();
    let meta = json!({ "name": "weflow-web", "version": version, "apiVersion": api_version, "minBackendVersion": min_backend_version });
    std::fs::write(dir.join("weflow-web.json"), meta.to_string()).unwrap();
}

/// 运行中的 `weflow serve`，以及它在 stderr 上打印的事件；丢弃时请它退出，等不到再强杀（见 [`stop::end`]）。
struct Server {
    child: Child,
    events: mpsc::Receiver<Value>,
    started: Value,
}

impl Drop for Server {
    fn drop(&mut self) {
        stop::end(&mut self.child);
    }
}

impl Server {
    fn start(home: &Path, registry: &str, extra: &[&str]) -> Self {
        Self::start_with(home, registry, TOKEN, extra)
    }

    fn start_with(home: &Path, registry: &str, token: &str, extra: &[&str]) -> Self {
        let mut child = Self::command(home, registry, token, extra)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                if let Ok(event) = serde_json::from_str::<Value>(&line) {
                    let _ = tx.send(event);
                }
            }
        });
        let started = Self::wait_in(&events, "server_started");
        Self {
            child,
            events,
            started,
        }
    }

    /// 同 [`Server::start`]，服务的 stderr 是伪终端，打开浏览器的程序换成 `opener`（见 [`browser`]）。
    #[cfg(unix)]
    fn start_on_terminal(home: &Path, registry: &str, opener: &browser::Opener) -> Self {
        let mut command = Self::command(home, registry, TOKEN, &[]);
        command.envs(opener.env());
        let (child, events) = browser::spawn_on_terminal(command);
        let started = Self::wait_in(&events, "server_started");
        Self {
            child,
            events,
            started,
        }
    }

    /// 在 `home` 上运行 `weflow --json serve` 的命令，令牌为 `token`，另加参数 `extra`；不要 stdout。
    fn command(home: &Path, registry: &str, token: &str, extra: &[&str]) -> Command {
        // 关掉原图自动下载：否则 Windows 上的服务会去挂钩本机上正在运行的、真正的微信
        cli(
            home,
            registry,
            &["config", "set", "serve_image_auto_download", "false"],
        );
        let mut command = weflow(home, registry);
        stop::prepare(&mut command)
            .args(["--json", "serve", "--port", "0", "--api-token", token])
            .args(extra)
            .stdout(Stdio::null());
        command
    }

    fn wait_in(events: &mpsc::Receiver<Value>, kind: &str) -> Value {
        loop {
            let event = events
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("no {kind} event"));
            if event["type"] == kind {
                return event;
            }
        }
    }

    fn wait(&self, kind: &str) -> Value {
        Self::wait_in(&self.events, kind)
    }

    /// `GET target`：（状态码，正文）。
    fn get(&self, target: &str) -> (u16, String) {
        self.send("GET", target, "")
    }

    /// 带着令牌发送 `method target`，`body` 作为 JSON 正文：（状态码，正文）。
    fn send(&self, method: &str, target: &str, body: &str) -> (u16, String) {
        let raw = self.exchange(method, target, body);
        let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
        (
            status,
            raw.split_once("\r\n\r\n")
                .map(|(_, b)| b.to_string())
                .unwrap_or_default(),
        )
    }

    /// 带着令牌发送 `method target`，`body` 作为 JSON 正文：整个回答，头部保持收到时的原样。
    fn exchange(&self, method: &str, target: &str, body: &str) -> String {
        let addr = self.started["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("http://");
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        raw
    }
}

/// 接受连接却从不回答的仓库：从它下载会一直进行下去，测试需要多久就持续多久。
fn stalled_registry() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    format!("http://{addr}")
}

#[test]
fn serve_downloads_the_webui_it_comes_with_and_starts_with_it_offline() {
    let home = temp_root("download");
    let version = built_in();
    let reg = registry(&[&version]);
    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["ui"], false);
    assert_eq!(server.started["uiDownloading"], version.as_str());
    // 页面还在下载时命令 API 已经能回答
    assert_eq!(server.get("/health").0, 200);
    let ready = server.wait("webui_ready");
    assert_eq!(ready["version"], version.as_str());
    assert!(ready["uiUrl"]
        .as_str()
        .unwrap()
        .ends_with(&format!("/ui/?token={TOKEN}")));
    let (status, body) = server.get("/ui/");
    assert_eq!(status, 200);
    assert!(body.contains(&format!("WeFlow {version}")));
    drop(server);

    // 连不上仓库时，立刻显示已保存的版本
    let server = Server::start(&home, "http://127.0.0.1:9", &[]);
    assert_eq!(server.started["ui"], true);
    assert_eq!(server.started["uiVersion"], version.as_str());
    assert!(server.started["uiDownloading"].is_null());
    assert_eq!(server.get("/ui/").0, 200);
    drop(server);

    // 带 `--api-only` 时不显示网页
    let server = Server::start(&home, &reg, &["--api-only"]);
    assert_eq!(server.started["ui"], false);
    assert!(server.started["uiDownloading"].is_null());
    assert_eq!(server.get("/ui/").0, 404);
}

#[test]
fn without_the_registry_the_api_runs_alone() {
    let home = temp_root("offline");
    let server = Server::start(&home, "http://127.0.0.1:9", &[]);
    assert_eq!(server.started["ui"], false);
    let failed = server.wait("webui_unavailable");
    assert_eq!(failed["kept"], false);
    assert!(failed["error"].as_str().unwrap().contains("registry"));
    assert_eq!(server.get("/health").0, 200);
    // 页面说明为什么没有网页，以及怎么办
    let raw = server.exchange("GET", "/ui/", "");
    assert!(raw.starts_with("HTTP/1.1 503"), "{raw}");
    assert!(
        raw.contains("x-weflow-error-code: webui_unavailable"),
        "{raw}"
    );
    assert!(!raw.contains("retry-after"), "{raw}");
    assert!(
        raw.contains("could not be downloaded") && raw.contains("--ui-dir"),
        "{raw}"
    );
    assert!(!raw.contains("http-equiv=\"refresh\""), "{raw}");
}

#[test]
fn while_the_webui_downloads_its_address_asks_again() {
    let home = temp_root("downloading");
    let version = built_in();
    let server = Server::start(&home, &stalled_registry(), &[]);
    assert_eq!(server.started["uiDownloading"], version.as_str());
    let raw = server.exchange("GET", "/ui/chat", "");
    assert!(raw.starts_with("HTTP/1.1 503"), "{raw}");
    assert!(
        raw.contains("x-weflow-error-code: webui_downloading"),
        "{raw}"
    );
    assert!(raw.contains("retry-after: 3"), "{raw}");
    assert!(raw.contains("http-equiv=\"refresh\""), "{raw}");
    assert!(
        raw.contains(&format!("WebUI {version} is being downloaded")),
        "{raw}"
    );
    assert_eq!(server.send("POST", "/ui/", "").0, 405);
}

/// 在终端上启动的 `serve` 启动时没有网页、在后台下载时，下载完成后在浏览器中打开网页；
/// 启动时已经显示着另一个版本的，启动时打开一次，下载完成后不再打开（#146）。
#[cfg(unix)]
#[test]
fn on_a_terminal_the_downloaded_webui_opens_unless_one_was_shown() {
    use std::time::Instant;

    let version = built_in();
    let reg = registry(&["0.0.8", &version]);
    // 等到打开过网页，再稍等：之后不会再打开
    let opened = |opener: &browser::Opener| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while opener.opened().is_empty() {
            assert!(Instant::now() < deadline, "the browser was not opened");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(1));
        opener.opened()
    };

    let home = temp_root("browser-downloaded");
    let opener = browser::Opener::new(&home, home.join("opened.txt"));
    let server = Server::start_on_terminal(&home, &reg, &opener);
    assert_eq!(server.started["ui"], false);
    assert_eq!(server.started["uiDownloading"], version.as_str());
    let ready = server.wait("webui_ready");
    assert_eq!(opened(&opener), [ready["uiUrl"].as_str().unwrap()]);
    drop(server);

    let home = temp_root("browser-shown");
    cli(&home, &reg, &["web", "install", "0.0.8"]);
    let opener = browser::Opener::new(&home, home.join("opened.txt"));
    let server = Server::start_on_terminal(&home, &reg, &opener);
    assert_eq!(server.started["uiVersion"], "0.0.8");
    assert_eq!(server.started["uiDownloading"], version.as_str());
    server.wait("webui_ready");
    assert_eq!(opened(&opener), [server.started["uiUrl"].as_str().unwrap()]);
}

#[test]
fn versions_are_installed_picked_and_pruned() {
    let home = temp_root("pick");
    let version = built_in();
    let reg = registry(&["0.0.8", "0.0.9", &version]);

    let remote = cli(&home, &reg, &["web", "list", "--remote"]);
    let listed: Vec<&str> = remote
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["version"].as_str().unwrap())
        .collect();
    assert_eq!(listed.len(), 3);
    assert!(remote
        .as_array()
        .unwrap()
        .iter()
        .all(|v| v["suits"] == true && v["downloaded"] == false));

    let info = cli(&home, &reg, &["web", "info"]);
    assert_eq!(info["builtIn"], version.as_str());
    assert_eq!(info["wanted"], version.as_str());
    assert_eq!(info["downloaded"], false);

    cli(&home, &reg, &["web", "install", "0.0.8"]);
    let used = cli(&home, &reg, &["web", "use", "0.0.9"]);
    assert_eq!(used["version"], "0.0.9");
    let info = cli(&home, &reg, &["web", "info"]);
    assert_eq!(info["picked"], "0.0.9");
    assert_eq!(info["inUse"], "0.0.9");
    assert_eq!(info["installed"], json!(["0.0.9", "0.0.8"]));

    // serve 显示选定的版本；`--web-version` 只在这一次运行中换成另一个版本
    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["uiVersion"], "0.0.9");
    assert!(server.get("/ui/").1.contains("WeFlow 0.0.9"));
    drop(server);
    let server = Server::start(&home, &reg, &["--web-version", "0.0.8"]);
    assert_eq!(server.started["uiVersion"], "0.0.8");
    drop(server);

    // `web prune` 保留选定的版本和这个 weflow 的默认版本
    cli(&home, &reg, &["web", "install", &version]);
    let pruned = cli(&home, &reg, &["web", "prune"]);
    assert_eq!(pruned["removed"], json!(["0.0.8"]));
    let mut kept: Vec<String> = serde_json::from_value(pruned["kept"].clone()).unwrap();
    kept.sort();
    let mut want = vec!["0.0.9".to_string(), version];
    want.sort();
    assert_eq!(kept, want);

    // 网页的各个版本是缓存的一部分
    let parts = cli(&home, &reg, &["cache", "list"]);
    let web = parts
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["part"] == "web")
        .unwrap();
    assert!(web["files"].as_u64().unwrap() >= 4);
    cli(&home, &reg, &["cache", "clear", "--web", "-y"]);
    assert_eq!(cli(&home, &reg, &["web", "list"]), json!([]));
}

#[test]
fn the_page_address_carries_the_token_as_it_is() {
    let home = temp_root("token");
    let version = built_in();
    keep(&home, &version, API_VERSION, "0.0.1");
    let token = "abc+def/ghi==&x#y z%";
    let server = Server::start_with(&home, "http://127.0.0.1:9", token, &[]);
    let url = server.started["uiUrl"].as_str().unwrap();
    assert!(
        url.ends_with("/ui/?token=abc%2Bdef%2Fghi%3D%3D%26x%23y%20z%25"),
        "{url}"
    );
}

#[test]
fn versions_kept_by_another_weflow_are_checked_again() {
    let home = temp_root("kept");
    let reg = registry(&["0.0.9"]);
    cli(&home, &reg, &["web", "use", "0.0.9"]);
    // 较新的 weflow 留下的版本：一个要求另一个 API 版本，一个要求比这个 weflow 新的 weflow
    keep(&home, "0.0.6", "0", "0.0.1");
    keep(&home, "0.0.7", API_VERSION, "99.0.0");
    for version in ["0.0.6", "0.0.7"] {
        for args in [["web", "install", version], ["web", "use", version]] {
            let error = cli_error(&home, &reg, &args);
            assert_eq!(error["code"], "incompatible", "{args:?}: {error}");
        }
        let failed = weflow(&home, &reg)
            .args(["--json", "serve", "--port", "0", "--web-version", version])
            .output()
            .unwrap();
        assert!(!failed.status.success(), "serve --web-version {version}");
    }
    // 选定的版本保持不变
    assert_eq!(cli(&home, &reg, &["web", "info"])["picked"], "0.0.9");

    // 换成这个 weflow 之前选定的版本用不了：serve 改为显示已有的适用版本中最新的一个，什么也不下载
    std::fs::write(home.join("cache").join("web").join("current"), "0.0.7\n").unwrap();
    // `web info` 和 `web list` 说明 serve 显示的是哪个版本，以及为什么跳过选定的版本
    let info = cli(&home, &reg, &["web", "info"]);
    assert_eq!(info["picked"], "0.0.7", "{info}");
    assert_eq!(info["inUse"], "0.0.9", "{info}");
    assert_eq!(info["wanted"], "0.0.9", "{info}");
    assert_eq!(info["downloaded"], true, "{info}");
    let note = info["note"].as_str().unwrap_or_default();
    assert!(
        note.contains("WebUI 0.0.7 cannot run") && note.contains("weflow web update"),
        "{info}"
    );
    let listed = cli(&home, &reg, &["web", "list"]);
    let in_use: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["inUse"] == true)
        .map(|v| v["version"].as_str().unwrap())
        .collect();
    assert_eq!(in_use, ["0.0.9"], "{listed}");

    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["uiVersion"], "0.0.9");
    assert!(server.started["uiDownloading"].is_null());
    assert!(server.get("/ui/").1.contains("WeFlow 0.0.9"));
}

/// 已发布的版本的元数据里没有写它需要的 API 和 weflow 版本时，这个版本不适用：列表中说明原因，
/// `web update` 跳过它。
#[test]
fn a_version_without_its_metadata_does_not_suit() {
    let home = temp_root("nometa");
    let reg = registry(&["0.0.8-rc.1", "0.0.9-nometa"]);
    let remote = cli(&home, &reg, &["web", "list", "--remote"]);
    let bare = remote
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["version"] == "0.0.9-nometa")
        .unwrap_or_else(|| panic!("{remote}"));
    assert_eq!(bare["suits"], false, "{bare}");
    assert!(bare["why"].as_str().unwrap().contains("metadata"), "{bare}");
    let other = remote
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["version"] == "0.0.8-rc.1")
        .unwrap();
    assert_eq!(
        (&other["suits"], &other["why"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(
        cli(&home, &reg, &["web", "update"])["version"],
        "0.0.8-rc.1"
    );
}

#[test]
fn a_picked_version_of_another_api_gives_way_to_the_default_one() {
    let home = temp_root("upgraded");
    let version = built_in();
    let reg = registry(&[&version]);
    // 从另一个 API 版本的 weflow 升级而来：那时选定了一个版本，此外没有保存别的版本
    keep(&home, "0.0.6", "0", "0.0.1");
    std::fs::write(home.join("cache").join("web").join("current"), "0.0.6\n").unwrap();
    let info = cli(&home, &reg, &["web", "info"]);
    assert!(info["inUse"].is_null(), "{info}");
    assert_eq!(info["wanted"], version.as_str(), "{info}");
    assert_eq!(info["downloaded"], false, "{info}");
    assert!(
        info["note"]
            .as_str()
            .is_some_and(|n| n.contains("needs API 0")),
        "{info}"
    );
    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["ui"], false);
    assert_eq!(server.started["uiDownloading"], version.as_str());
    assert_eq!(server.wait("webui_ready")["version"], version.as_str());
    assert!(server.get("/ui/").1.contains(&format!("WeFlow {version}")));
    drop(server);

    // 现在已经保存了：立刻显示，离线时也一样
    let info = cli(&home, "http://127.0.0.1:9", &["web", "info"]);
    assert_eq!(info["inUse"], version.as_str(), "{info}");
    assert_eq!(info["downloaded"], true, "{info}");
    let server = Server::start(&home, "http://127.0.0.1:9", &[]);
    assert_eq!(server.started["uiVersion"], version.as_str());
    assert!(server.started["uiDownloading"].is_null());
}

#[test]
fn prune_leaves_the_version_a_server_shows() {
    let home = temp_root("shown");
    let version = built_in();
    let reg = registry(&["0.0.8", &version]);
    cli(&home, &reg, &["web", "install", "0.0.8"]);
    cli(&home, &reg, &["web", "install", &version]);

    let server = Server::start(&home, &reg, &["--web-version", "0.0.8"]);
    assert_eq!(server.started["uiVersion"], "0.0.8");
    let pruned = cli(&home, &reg, &["web", "prune"]);
    assert_eq!(pruned["removed"], json!([]));
    assert_eq!(pruned["shown"], json!(["0.0.8"]));
    let (status, body) = server.get("/ui/");
    assert_eq!(status, 200);
    assert!(body.contains("WeFlow 0.0.8"));
    drop(server);

    let pruned = cli(&home, &reg, &["web", "prune"]);
    assert_eq!(pruned["removed"], json!(["0.0.8"]));
    assert_eq!(pruned["shown"], json!([]));

    // 要显示的版本还在下载（这里下载不了）时暂时显示的版本，同样被保留
    let home = temp_root("meanwhile");
    cli(&home, &reg, &["web", "install", "0.0.8"]);
    let server = Server::start(&home, "http://127.0.0.1:9", &[]);
    assert_eq!(server.started["uiVersion"], "0.0.8");
    assert_eq!(server.started["uiDownloading"], version.as_str());
    assert_eq!(server.wait("webui_unavailable")["kept"], true);
    let pruned = cli(&home, &reg, &["web", "prune"]);
    assert_eq!(pruned["shown"], json!(["0.0.8"]));
    assert_eq!(server.get("/ui/").0, 200);
}

/// 像设置页那样经服务清除网页的版本时，保留服务正在显示的版本，不论它是不是选定的版本（#1139）。
#[test]
fn cache_clear_leaves_the_version_a_server_shows() {
    let home = temp_root("clear");
    let version = built_in();
    let reg = registry(&["0.0.8", &version]);
    cli(&home, &reg, &["web", "install", &version]);
    cli(&home, &reg, &["web", "use", "0.0.8"]);
    let store = home.join("cache").join("web");

    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["uiVersion"], "0.0.8");
    let data = |(status, body): (u16, String)| {
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["data"].clone()
    };
    let plan = data(server.send("DELETE", "/cache/clear?web=true&dry-run=true", ""));
    let planned: Vec<&Value> = plan["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["path"])
        .collect();
    assert_eq!(planned, [&json!(store.join(&version))], "{plan}");

    let cleared = data(server.send("DELETE", "/cache/clear?web=true&yes=true", ""));
    assert_eq!(
        cleared["removedPaths"],
        json!([store.join(&version)]),
        "{cleared}"
    );
    assert_eq!(
        cleared["warnings"],
        json!(["WebUI 0.0.8 is shown by a running `weflow serve`; it was kept"])
    );
    let (status, body) = server.get("/ui/");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("WeFlow 0.0.8"));
    let info = cli(&home, &reg, &["web", "info"]);
    assert_eq!(info["picked"], "0.0.8", "{info}");
    assert_eq!(info["installed"], json!(["0.0.8"]), "{info}");
    drop(server);

    cli(&home, &reg, &["cache", "clear", "--web", "-y"]);
    assert_eq!(cli(&home, &reg, &["web", "list"]), json!([]));
    assert!(cli(&home, &reg, &["web", "info"])["picked"].is_null());
}

#[test]
fn a_version_picked_through_the_api_is_shown_at_once() {
    let home = temp_root("live");
    let version = built_in();
    let reg = registry(&["0.0.8", &version]);
    cli(&home, &reg, &["web", "install", &version]);
    let server = Server::start(&home, &reg, &[]);
    assert_eq!(server.started["uiVersion"], version.as_str());

    let (status, body) = server.send("PUT", "/web/use", r#"{"version":"0.0.8"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(server.get("/ui/").1.contains("WeFlow 0.0.8"));
    let (status, body) = server.send("POST", "/web/update", "{}");
    assert_eq!(status, 200, "{body}");
    assert!(server.get("/ui/").1.contains(&format!("WeFlow {version}")));
    drop(server);

    // 为这次运行指定的版本（`--web-version`）不随选定的版本而换
    let server = Server::start(&home, &reg, &["--web-version", &version]);
    let (status, body) = server.send("PUT", "/web/use", r#"{"version":"0.0.8"}"#);
    assert_eq!(status, 200, "{body}");
    assert!(server.get("/ui/").1.contains(&format!("WeFlow {version}")));
}
