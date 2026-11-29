//! 各测试共用的辅助代码：运行 `weflow` 和 `weflow serve`，发送请求、读取回答，合成账号和其中的图片，
//! 以及用来检查回答的契约。
//!
//! # Panics
//!
//! 辅助函数运行不了 `weflow`、写不出合成账号或配置、收到的回答不是预期的格式时 panic，让调用它的测试失败。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};
use weflow_native::fixture::{Fixture, TestDir};

pub(crate) const TOKEN: &str = "t0k-for-tests";

pub(crate) fn weflow(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_weflow"));
    cmd.env("WEFLOW_HOME", home)
        .env("WEFLOW_LANG", "en")
        // 测试在本机起的服务（AI 接口、媒体服务器、网页的仓库）不经过本机配置的代理
        .env("NO_PROXY", "127.0.0.1,localhost")
        // 不连仓库：否则 `serve` 会从 GHCR 下载默认的网页，下载完后 `/` 会变成跳转（要用仓库的测试自己另设）
        .env("WEFLOW_WEB_REGISTRY", "http://127.0.0.1:9")
        .env_remove("WEFLOW_HTTP_TOKEN")
        .stdin(Stdio::null());
    cmd
}

/// 直接运行 `weflow <args>`：（退出码，stdout，stderr）。
pub(crate) fn run_cli(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = weflow(home).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// 运行 `weflow serve` 的命令：结束时能先请服务退出（见 [`crate::stop`]）。先在 `home` 的配置里关掉原图自动下载：
/// 否则 Windows 上的服务会去挂钩本机上正在运行的、真正的微信。
pub(crate) fn serve_command(home: &Path) -> Command {
    let (exit, _, stderr) = run_cli(
        home,
        &["config", "set", "serve_image_auto_download", "false"],
    );
    assert_eq!(exit, 0, "{stderr}");
    let mut cmd = weflow(home);
    crate::stop::prepare(&mut cmd);
    cmd
}

/// 运行中的 `weflow serve`，丢弃时请它退出，等不到再强杀（见 [`crate::stop::end`]）。
pub(crate) struct Server {
    pub(crate) child: Child,
    pub(crate) addr: String,
    pub(crate) home: PathBuf,
    /// 服务启动时在 stderr 上打印的 `server_started` 事件。
    pub(crate) started: Value,
    /// 服务启动后在 stderr 上打印的各行。
    pub(crate) stderr: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        crate::stop::end(&mut self.child);
    }
}

/// 测试自己的目录 `serve-api-<tag>-<随机后缀>`，建在 Cargo 的 `CARGO_TARGET_TMPDIR` 下，丢弃时删除。
pub(crate) fn temp_root(tag: &str) -> TestDir {
    TestDir::new_in(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("serve-api-{tag}"),
    )
}

/// 在系统分配的空闲端口上启动 `weflow serve`，等到它的 `server_started` 事件。
pub(crate) fn start(home: &Path, extra: &[&str]) -> Server {
    start_env(home, extra, &[])
}

/// 同 [`start`]，另给服务进程设上 `env` 中的环境变量。
pub(crate) fn start_env(home: &Path, extra: &[&str], env: &[(&str, &str)]) -> Server {
    let mut child = serve_command(home)
        .envs(env.iter().copied())
        .args(["--json", "serve", "--port", "0"])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let started = loop {
        let line = lines.next().expect("serve exited before starting").unwrap();
        if let Ok(event) = serde_json::from_str::<Value>(&line) {
            if event["type"] == "server_started" {
                break event;
            }
        }
    };
    // 一直读走 stderr，服务就不会因为管道写满而阻塞
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let printed = stderr.clone();
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            printed.lock().unwrap().push(line);
        }
    });
    let addr = started["url"]
        .as_str()
        .unwrap()
        .trim_start_matches("http://")
        .to_string();
    Server {
        child,
        addr,
        home: home.to_path_buf(),
        started,
        stderr,
    }
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) headers: HashMap<String, String>,
    pub(crate) body: String,
    pub(crate) bytes: Vec<u8>,
}

/// `Transfer-Encoding: chunked` 回答的正文。
fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(end) = raw.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size =
            usize::from_str_radix(std::str::from_utf8(&raw[..end]).unwrap().trim(), 16).unwrap();
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&raw[end + 2..end + 2 + size]);
        raw = &raw[end + 2 + size + 2..];
    }
}

impl Reply {
    pub(crate) fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }
}

impl Server {
    pub(crate) fn request(
        &self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> Reply {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        let mut req = format!(
            "{method} {target} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
            req.push_str(&format!("Host: {}\r\n", self.addr));
        }
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        req.push_str(body);
        stream.write_all(req.as_bytes()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8(raw[..split].to_vec()).unwrap();
        let mut head_lines = head.lines();
        let status = head_lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers: HashMap<String, String> = head_lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let mut bytes = raw[split + 4..].to_vec();
        if headers
            .get("transfer-encoding")
            .is_some_and(|v| v == "chunked")
        {
            bytes = dechunk(&bytes);
        }
        Reply {
            status,
            headers,
            body: String::from_utf8_lossy(&bytes).into_owned(),
            bytes,
        }
    }

    pub(crate) fn call(&self, method: &str, target: &str, body: &str) -> Reply {
        let auth = format!("Bearer {TOKEN}");
        self.request(method, target, &[("Authorization", &auth)], body)
    }
}

/// 在 `root` 下建标准的合成账号和配置好它的 `WEFLOW_HOME`，返回 `WEFLOW_HOME` 的路径。
pub(crate) fn account_home(root: &Path) -> PathBuf {
    account_home_with(root, |_| {})
}

/// 同 [`account_home`]，返回之前先用 `more` 改动账号。
pub(crate) fn account_home_with(root: &Path, more: impl FnOnce(&Fixture)) -> PathBuf {
    let (home, fixture) = account(root);
    more(&fixture);
    home
}

/// 同 [`account_home`]，同时返回账号，供之后再改动。
pub(crate) fn account(root: &Path) -> (PathBuf, Fixture) {
    let fixture = Fixture::standard(&root.join("data"));
    let home = root.join("home");
    for (key, value) in [
        ("db_path", fixture.account_dir.to_string_lossy().to_string()),
        ("wxid", "wxid_me_ab12".to_string()),
        ("decrypt_key", fixture.key_hex()),
        // 测试不能挂钩本机上真正的微信（原图自动下载）
        ("serve_image_auto_download", "false".to_string()),
    ] {
        let (exit, _, stderr) = run_cli(&home, &["config", "set", key, &value]);
        assert_eq!(exit, 0, "{stderr}");
    }
    (home, fixture)
}

/// 标准账号里 `wxid_bob` 的消息 3 的图片的 md5，消息在 `T0 + DAY` 发出。
pub(crate) const BOB_IMAGE_MD5: &str = "aabbccddeeff00112233445566778899";

/// 旧格式的 `.dat` 与之异或的图片密钥（`image_xor_key`）。
pub(crate) const IMAGE_XOR_KEY: u8 = 0x5a;

/// 代替真正 JPEG 的数据：SOI、由 `seed` 算出的 `len` 个字节、EOI（没有结尾标记时会被当成截短的图片）。
pub(crate) fn fake_jpeg(len: u32, seed: u8) -> Vec<u8> {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.extend((0..len).map(|i| (i as u8).wrapping_mul(seed) | 1));
    jpeg.extend([0xFF, 0xD9]);
    jpeg
}

/// 把 `image` 写成旧格式的 `.dat` 文件 `path`：整个文件与 [`IMAGE_XOR_KEY`] 异或。
pub(crate) fn write_old_dat(path: &Path, image: &[u8]) {
    std::fs::write(
        path,
        image.iter().map(|b| b ^ IMAGE_XOR_KEY).collect::<Vec<u8>>(),
    )
    .unwrap();
}

/// 在标准账号 `fixture` 里放上 `wxid_bob` 的消息 3 的图片：[`fake_jpeg`] 写成的旧格式 `.dat`。
/// 返回图片和它所在的文件夹，这张图片的缩略图（`_t.dat`）和原图（`_h.dat`）也放在那里。
pub(crate) fn add_bob_image(fixture: &Fixture) -> (Vec<u8>, PathBuf) {
    use weflow_native::fixture::{DAY, T0};
    let jpeg = fake_jpeg(3000, 7);
    let dir = fixture
        .account_dir
        .join("msg/attach")
        .join(weflow_core::image::session_dir_for_storage("wxid_bob"))
        .join(weflow_core::image::year_month_from_create_time(Some(
            T0 + DAY,
        )))
        .join("Img");
    std::fs::create_dir_all(&dir).unwrap();
    write_old_dat(&dir.join(format!("{BOB_IMAGE_MD5}.dat")), &jpeg);
    (jpeg, dir)
}

/// 在 `home` 的配置里设上解旧格式 `.dat` 用的 `image_xor_key`（[`IMAGE_XOR_KEY`]）。
pub(crate) fn set_image_xor_key(home: &Path) {
    let key = IMAGE_XOR_KEY.to_string();
    let (exit, _, stderr) = run_cli(home, &["config", "set", "image_xor_key", &key]);
    assert_eq!(exit, 0, "{stderr}");
}

/// `text` 写进查询串时的样子（百分号编码）。
pub(crate) fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `multipart/form-data` 回答的各个部分：（头部，内容）。
pub(crate) fn form_parts(reply: &Reply) -> Vec<(String, Vec<u8>)> {
    let boundary = reply.headers["content-type"]
        .split("boundary=")
        .nth(1)
        .unwrap()
        .to_string();
    let delimiter = format!("--{boundary}");
    let raw = &reply.bytes;
    let mut starts = Vec::new();
    let mut i = 0;
    while let Some(at) = raw[i..]
        .windows(delimiter.len())
        .position(|w| w == delimiter.as_bytes())
    {
        starts.push(i + at);
        i += at + delimiter.len();
    }
    starts
        .windows(2)
        .map(|w| {
            // 跳过分隔符后面的换行，去掉下一个分隔符前面的换行
            let part = &raw[w[0] + delimiter.len() + 2..w[1] - 2];
            let split = part.windows(4).position(|x| x == b"\r\n\r\n").unwrap();
            (
                String::from_utf8(part[..split].to_vec()).unwrap(),
                part[split + 4..].to_vec(),
            )
        })
        .collect()
}

/// 网页依照的契约（#399），读自 web/contract/openapi.json。
pub(crate) fn contract() -> Value {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../web/contract/openapi.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

/// `value` 不符合 `schema` 的地方，每条写成 `path: error`；`schema` 中的 `$ref` 指向契约的 `components`。
pub(crate) fn misfits(contract: &Value, schema: &Value, value: &Value) -> Vec<String> {
    let mut root = schema.clone();
    root["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    root["components"] = contract["components"].clone();
    let validator = jsonschema::validator_for(&root).unwrap();
    validator
        .iter_errors(value)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}
