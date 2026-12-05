//! 服务进程，以及基准测试向它发的请求。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Instant;

use anyhow::{anyhow, ensure, Context, Result};
use serde_json::Value;

use super::account::weflow_command;
use super::TOKEN;

pub(crate) struct Server {
    pub(crate) child: Child,
    pub(crate) addr: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 在系统分配的空闲端口上启动只有命令 API 的 `weflow serve`（`--api-only`：不提供也不下载网页，
/// 测量期间服务里不会有下载在进行）；返回服务和它开始监听所用的毫秒数。
pub(crate) fn start(weflow: &Path, home: &Path, extra: &[String]) -> Result<(Server, f64)> {
    let begin = Instant::now();
    let mut child = weflow_command(weflow, home)
        .args(["--json", "serve", "--port", "0", "--api-token", TOKEN])
        .arg("--api-only")
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("cannot start {}", weflow.display()))?;
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let started = loop {
        let line = lines
            .next()
            .ok_or_else(|| anyhow!("weflow serve exited before it started listening"))??;
        if let Ok(event) = serde_json::from_str::<Value>(&line) {
            if event["type"] == "server_started" {
                break event;
            }
        }
    };
    let ms = begin.elapsed().as_secs_f64() * 1000.0;
    // 一直读走 stderr，服务就不会因为管道写满而阻塞；读到的内容不打印
    std::thread::spawn(move || for _ in lines {});
    let addr = started["url"]
        .as_str()
        .ok_or_else(|| anyhow!("server_started without a url"))?
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    Ok((Server { child, addr }, ms))
}

pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
    pub(crate) ms: f64,
    /// `206` 回答中整个文件的大小。
    pub(crate) content_range_total: Option<usize>,
}

/// 服务不认识请求的路由或参数：被测的 weflow 比这个工具旧，还没有它用到的路由或参数名。
/// 检查遇到它时记为不支持，不算失败。
#[derive(Debug)]
pub(crate) struct Unsupported(pub(crate) String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not supported by this weflow: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

impl Reply {
    /// 服务按自己的路由表拒绝了请求时，它给出的原因：没有这个路由（`404`，错误码 `not_found`），
    /// 或者不认识其中的参数（`400`，错误码 `invalid_arguments`，消息以 `unknown parameter` 开头）。
    /// 命令运行后的失败（如找不到消息）的错误码是 `runtime_error`，不算在内。
    pub(crate) fn refusal(&self) -> Option<String> {
        let doc: Value = serde_json::from_slice(&self.body).ok()?;
        let error = &doc["error"];
        let message = error["message"].as_str().unwrap_or_default();
        let refused = match (self.status, error["code"].as_str()) {
            (404, Some("not_found")) => true,
            (400, Some("invalid_arguments")) => message.starts_with("unknown parameter"),
            _ => false,
        };
        refused.then(|| message.to_string())
    }

    pub(crate) fn data(&self) -> Result<Value> {
        if let Some(why) = self.refusal() {
            return Err(Unsupported(why).into());
        }
        ensure!(self.status == 200, "status {}", self.status);
        let doc: Value = serde_json::from_slice(&self.body)?;
        Ok(doc["data"].clone())
    }
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(end) = raw.windows(2).position(|w| w == b"\r\n") {
        let size = std::str::from_utf8(&raw[..end])
            .ok()
            .and_then(|s| usize::from_str_radix(s.trim(), 16).ok())
            .unwrap_or(0);
        if size == 0 || raw.len() < end + 2 + size {
            break;
        }
        out.extend_from_slice(&raw[end + 2..end + 2 + size]);
        raw = &raw[(end + 4 + size).min(raw.len())..];
    }
    out
}

pub(crate) fn request(addr: &str, method: &str, target: &str, body: &str) -> Result<Reply> {
    request_with(addr, method, target, body, "")
}

/// 同 [`request`]，另加几行请求头，每行以 CRLF 结尾；正文按发来的样子返回，压缩的不解压。
pub(crate) fn request_with(
    addr: &str,
    method: &str,
    target: &str,
    body: &str,
    headers: &str,
) -> Result<Reply> {
    let begin = Instant::now();
    let mut stream = TcpStream::connect(addr)?;
    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}",
        body.len()
    );
    if !body.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let ms = begin.elapsed().as_secs_f64() * 1000.0;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("no HTTP head in the answer to {method}"))?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut body = raw[split + 4..].to_vec();
    if head.contains("\r\ntransfer-encoding: chunked") {
        body = dechunk(&body);
    }
    let content_range_total = head
        .lines()
        .find_map(|l| l.strip_prefix("content-range: bytes "))
        .and_then(|r| r.rsplit_once('/'))
        .and_then(|(_, total)| total.trim().parse().ok());
    Ok(Reply {
        status,
        body,
        ms,
        content_range_total,
    })
}

pub(crate) fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// 命令的 `data` 中的列表：`data` 本身，或者它的第一个数组字段。
pub(crate) fn rows(data: &Value) -> Vec<Value> {
    match data {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .values()
            .find_map(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(crate) fn field<'a>(row: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names.iter().find_map(|n| row.get(*n))
}

pub(crate) fn number(v: Option<&Value>) -> Option<i64> {
    v.and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
}
