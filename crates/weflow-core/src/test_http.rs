//! 单元测试用的本机 HTTP 服务器：按路径前缀给出写好的回答，并记下收到的每个请求，代替测试不能连接的外部服务。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// 服务器收到的一个请求。
#[derive(Clone, Debug)]
pub(crate) struct Request {
    /// 请求行中的路径，含查询参数。
    pub path: String,
    /// 请求头，名称已转成小写。
    pub headers: Vec<(String, String)>,
    /// 请求体。
    pub body: Vec<u8>,
}

impl Request {
    /// 名为 `name`（小写）的请求头的值；没有时为 `None`。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// 一条路由：路径前缀、回答的状态（如 `200 OK`）和正文。没有路由的路径回答 `404 Not Found`。
pub(crate) type Route = (&'static str, &'static str, Vec<u8>);

/// 服务器收到的请求，按收到的顺序。
pub(crate) type Requests = Arc<Mutex<Vec<Request>>>;

/// 在本机的随机端口上启动服务器，一直运行到测试进程结束；返回它的基础地址（`http://127.0.0.1:<端口>`）和收到的请求。
pub(crate) fn serve(routes: Vec<Route>) -> (String, Requests) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Arc::new(routes);
    let seen: Requests = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (routes, log) = (routes.clone(), log.clone());
            std::thread::spawn(move || {
                let Some(request) = read_request(&mut stream) else {
                    return;
                };
                let (status, body) = routes
                    .iter()
                    .find(|(prefix, _, _)| request.path.starts_with(prefix))
                    .map_or(("404 Not Found", &[][..]), |(_, status, body)| {
                        (*status, body.as_slice())
                    });
                log.lock().unwrap().push(request);
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    (base, seen)
}

/// 读出一个请求：请求行、请求头，以及 `Content-Length` 所说长度的请求体。连接在此之前断开时为 `None`。
fn read_request(stream: &mut impl Read) -> Option<Request> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let mut lines = head.lines();
    let path = lines.next()?.split_whitespace().nth(1)?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_lowercase(), v.trim().to_string()))
        .collect();
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = raw[head_end..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf).ok().filter(|n| *n > 0)?;
        body.extend_from_slice(&buf[..n]);
    }
    Some(Request {
        path,
        headers,
        body,
    })
}
