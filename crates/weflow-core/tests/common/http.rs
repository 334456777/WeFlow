//! 本机的 HTTP 服务：测试中要下载的地址指向它，它按路径回答，并记下收到的请求。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// 一个路由：（路径前缀，回答的状态，额外的回答头，正文）。
pub type Route = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static str)>,
    Vec<u8>,
);

/// 服务收到的每个请求的路径（带查询串），按收到的顺序。
pub type RequestLog = Arc<Mutex<Vec<String>>>;

/// 在本机起一个 HTTP 服务，一直运行到进程退出；返回它的基础地址（`http://127.0.0.1:<端口>`）和收到的请求。
///
/// 请求按第一个前缀与路径相符的路由回答，没有相符的路由时回答 `404 Not Found`。读完请求体才回答：
/// 客户端还在发送请求体时连接就关闭，客户端会看到连接被重置。
///
/// # Panics
///
/// 绑定不了本机的端口时 panic，让调用它的测试失败。
pub fn serve(routes: Vec<Route>) -> (String, RequestLog) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Arc::new(routes);
    let log = RequestLog::default();
    let seen = Arc::clone(&log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let (routes, seen) = (Arc::clone(&routes), Arc::clone(&seen));
            std::thread::spawn(move || answer(stream, &routes, &seen));
        }
    });
    (base, log)
}

/// `log` 中路径以 `prefix` 开头的请求数。
pub fn requests(log: &Mutex<Vec<String>>, prefix: &str) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|path| path.starts_with(prefix))
        .count()
}

/// 读完 `stream` 上的一个请求，把它的路径记进 `seen`，按 `routes` 回答。
fn answer(mut stream: TcpStream, routes: &[Route], seen: &Mutex<Vec<String>>) {
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    while !complete(&request) {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    // 请求行是「方法 路径 版本」
    let path = String::from_utf8_lossy(&request)
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_string();
    seen.lock().unwrap().push(path.clone());
    let route = routes.iter().find(|(prefix, ..)| path.starts_with(prefix));
    let (status, headers, body) = match route {
        Some((_, status, headers, body)) => (*status, headers.as_slice(), body.as_slice()),
        None => ("404 Not Found", &[][..], &[][..]),
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

/// `request` 是否已是完整的请求：请求头已经结束，`Content-Length` 给出的请求体也已收齐。
fn complete(request: &[u8]) -> bool {
    let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    request.len() >= end + 4 + length
}
