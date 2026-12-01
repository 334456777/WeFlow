//! `/jobs`、`/jobs/events`、`/jobs/{id}`、`/jobs/{id}/events` 和 `/jobs/{id}/file`：通过 HTTP 提供
//! [`super::jobs`] 的作业，形式为 JSON、服务器发送事件和作业写出的文件。这里只管作业怎样呈现，作业做什么在 `jobs` 里。

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::http::{error_response, json_body, method_not_allowed};
use super::jobs::{Change, ChangeKind, Event, Job, Jobs, Subscription, Watch};
use super::rules::Verb;
use super::status::{self, Farewell};

fn not_found() -> Response {
    error_response(StatusCode::NOT_FOUND, "not_found", "no such job")
}

fn success(status: StatusCode, data: Value) -> Response {
    json_body(status, json!({ "success": true, "data": data }).to_string())
}

/// 启动了 `job` 的请求的 `202 Accepted` 回答，`Location` 指向这个作业。
pub(super) fn accepted(job: &Job) -> Response {
    let mut resp = success(StatusCode::ACCEPTED, job.to_json());
    #[expect(clippy::expect_used, reason = "作业 ID 由十六进制数字组成")]
    let location = HeaderValue::from_str(&format!("/jobs/{}", job.id))
        .expect("a job id is a valid header value");
    resp.headers_mut().insert(header::LOCATION, location);
    resp
}

/// `/jobs` 及其下的路由；`segments` 是路径的各段，以 `jobs` 开头。服务停止时，`farewell` 让 `/jobs/events` 结束。
pub(super) async fn route(
    jobs: &Arc<Jobs>,
    method: &Method,
    segments: &[String],
    last_event_id: Option<u64>,
    farewell: &Farewell,
) -> Response {
    match segments {
        [_] if method == Method::GET => {
            let list: Vec<Value> = jobs.all().iter().map(|j| j.to_json()).collect();
            success(StatusCode::OK, Value::Array(list))
        }
        [_] => method_not_allowed(&[Verb::Get]),
        // 作业的 ID 由十六进制数字组成，不会是 `events`
        [_, events] if events == "events" => {
            if method != Method::GET {
                return method_not_allowed(&[Verb::Get]);
            }
            changes_stream(jobs, farewell)
        }
        [_, id] => {
            let Some(job) = jobs.get(id) else {
                return not_found();
            };
            if method == Method::GET {
                success(StatusCode::OK, job.to_json_with_result())
            } else if method == Method::DELETE {
                // 作业还在运行时取消它，已经结束时忘掉它：两种情况都回答作业结束时的样子
                let _ = jobs.cancel_or_forget(&job).await;
                success(StatusCode::OK, job.to_json_with_result())
            } else {
                method_not_allowed(&[Verb::Get, Verb::Delete])
            }
        }
        [_, id, events] if events == "events" => {
            let Some(job) = jobs.get(id) else {
                return not_found();
            };
            if method != Method::GET {
                return method_not_allowed(&[Verb::Get]);
            }
            event_stream(job, last_event_id.unwrap_or(0))
        }
        [_, id, file] if file == "file" => {
            let Some(job) = jobs.get(id) else {
                return not_found();
            };
            if method != Method::GET {
                return method_not_allowed(&[Verb::Get]);
            }
            match job.file() {
                Some(path) => match super::files::attachment(&path).await {
                    Ok(resp) => resp,
                    Err(message) => error_response(StatusCode::NOT_FOUND, "not_found", &message),
                },
                None => error_response(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "the job has no file: it was not started with return=file, or has not succeeded",
                ),
            }
        }
        _ => not_found(),
    }
}

/// 作业的事件流没有事件时发送的内容：与其他事件流一样是一个事件（见 `status`），但不带 id，
/// 所以不改变 `Last-Event-ID`。
const HEARTBEAT: &[u8] = b"event: heartbeat\ndata: {}\n\n";

/// 把作业的事件写成服务器发送事件，序号作为 id。
fn sse(event: &Event) -> Bytes {
    Bytes::from(format!(
        "id: {}\nevent: {}\ndata: {}\n\n",
        event.seq, event.name, event.data
    ))
}

/// `GET /jobs/{id}/events`：先发送已经保存的事件（`Last-Event-ID` 之后的），再发送新的事件，直到 `result`；
/// 没有事件时发送 `heartbeat`。
fn event_stream(job: Arc<Job>, after: u64) -> Response {
    let Subscription {
        replay,
        mut live,
        ended,
    } = job.subscribe(after);
    let stream = async_stream::stream! {
        let mut highest = after;
        for event in replay {
            highest = event.seq;
            yield Ok::<_, std::convert::Infallible>(sse(&event));
        }
        if !ended {
            let mut heartbeat = tokio::time::interval(status::heartbeat());
            heartbeat.tick().await;
            loop {
                tokio::select! {
                    msg = live.recv() => match msg {
                        Ok(event) => {
                            if event.seq <= highest {
                                continue;
                            }
                            highest = event.seq;
                            yield Ok(sse(&event));
                            if event.is_result() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            // 改从作业保存的事件中补发
                            let mut last = false;
                            for event in job.kept_after(highest) {
                                highest = event.seq;
                                last = event.is_result();
                                yield Ok(sse(&event));
                            }
                            if last {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                    _ = heartbeat.tick() => yield Ok(Bytes::from_static(HEARTBEAT)),
                }
            }
        }
    };
    status::event_stream(Body::from_stream(stream))
}

/// 把作业的变化写成服务器发送事件，不带 id。
fn change_sse(change: &Change) -> Bytes {
    Bytes::from(format!(
        "event: {}\ndata: {}\n\n",
        change.name(),
        change.data
    ))
}

/// `GET /jobs/events` 已经告诉客户端的：每个作业到哪个事件（[`Change::seq`]）为止的样子。
/// 同一个变化可能到来两次：连接时取的进度与订阅收到的变化有重叠，落后后按作业此刻的样子补上的，
/// 订阅里也还留着更早的变化；这里跳过已经告诉过的。
#[derive(Default)]
struct Told(HashMap<String, u64>);

impl Told {
    /// 订阅收到的或连接时取的 `change` 是否要发送。结束是作业的最后一个变化，收到后就忘掉这个作业。
    fn fresh(&mut self, change: &Change) -> bool {
        let fresh = self.0.get(&change.job).is_none_or(|seq| change.seq > *seq);
        match change.kind {
            ChangeKind::Finished => {
                self.0.remove(&change.job);
            }
            ChangeKind::Progress if fresh => {
                self.0.insert(change.job.clone(), change.seq);
            }
            ChangeKind::Progress => {}
        }
        fresh
    }

    /// 订阅落后后，按作业此刻的样子 `change` 补上时，它是否要发送：运行中的作业有新的进度时发送；
    /// 结束了的作业只在客户端知道它在运行时发送，其他的由客户端从 `GET /jobs` 读到。
    /// 发送的都记下序号，订阅里还留着的、更早的变化因此被跳过。
    fn catch_up(&mut self, change: &Change) -> bool {
        let fresh = match self.0.get(&change.job) {
            Some(seq) => change.seq > *seq,
            None => change.kind == ChangeKind::Progress,
        };
        if fresh {
            self.0.insert(change.job.clone(), change.seq);
        }
        fresh
    }
}

/// `GET /jobs/events`（#1351）：先为每个运行中的作业发送它此刻的进度，再发送之后各个作业的进度和结束；
/// 没有事件时发送 `heartbeat`，服务停止时以 `bye` 结束。客户端用这一个事件流跟踪所有作业，
/// 不必为每个作业各开一个：浏览器对一个服务端能开的连接数有限，而同时运行的作业数由 `--max-tasks` 决定。
fn changes_stream(jobs: &Arc<Jobs>, farewell: &Farewell) -> Response {
    let mut listening = farewell.listen();
    let Watch { now, mut live } = jobs.watch();
    let jobs = jobs.clone();
    let stream = async_stream::stream! {
        let mut told = Told::default();
        for change in now {
            told.fresh(&change);
            yield Ok::<_, std::convert::Infallible>(change_sse(&change));
        }
        let mut heartbeat = tokio::time::interval(status::heartbeat());
        heartbeat.tick().await;
        loop {
            tokio::select! {
                msg = live.recv() => match msg {
                    Ok(change) => {
                        if told.fresh(&change) {
                            yield Ok(change_sse(&change));
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // 错过的进度只有最新的有用：按各个作业此刻的样子补上
                        let listed = jobs.all();
                        told.0.retain(|id, _| listed.iter().any(|job| job.id == *id));
                        for change in listed.iter().filter_map(|job| job.now()) {
                            if told.catch_up(&change) {
                                yield Ok(change_sse(&change));
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = heartbeat.tick() => yield Ok(Bytes::from_static(HEARTBEAT)),
                () = listening.stopping() => {
                    yield Ok(status::bye());
                    break;
                }
            }
        }
    };
    status::event_stream(Body::from_stream(stream))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(job: &str, seq: u64, kind: ChangeKind) -> Change {
        Change {
            job: job.into(),
            seq,
            kind,
            data: String::new(),
        }
    }

    /// 连接时取到的进度与订阅收到的变化重叠时，每个变化只发送一次，进度也不会退回更早的；作业结束后忘掉它。
    #[test]
    fn each_change_is_told_once() {
        let mut told = Told::default();
        // 连接时取到的进度反映到第 5 个事件，订阅里还有第 3、5 个事件带来的进度
        assert!(told.fresh(&change("a", 5, ChangeKind::Progress)));
        assert!(!told.fresh(&change("a", 3, ChangeKind::Progress)));
        assert!(!told.fresh(&change("a", 5, ChangeKind::Progress)));
        assert!(told.fresh(&change("a", 6, ChangeKind::Progress)));
        assert!(told.fresh(&change("b", 2, ChangeKind::Progress)));
        assert!(told.fresh(&change("a", 9, ChangeKind::Finished)));
        assert_eq!(told.0.keys().collect::<Vec<_>>(), ["b"]);
    }

    /// 落后后补上的：有新进度的运行中作业，以及客户端知道在运行、已经结束的作业；客户端不知道的作业的结束不补。
    /// 补上之后，订阅里还留着的更早的变化被跳过，其中的结束让它忘掉这个作业。
    #[test]
    fn catching_up_tells_what_the_client_does_not_know() {
        let mut told = Told::default();
        assert!(told.fresh(&change("busy", 2, ChangeKind::Progress)));
        assert!(told.fresh(&change("ending", 2, ChangeKind::Progress)));
        assert!(told.catch_up(&change("busy", 40, ChangeKind::Progress)));
        assert!(!told.catch_up(&change("busy", 40, ChangeKind::Progress)));
        assert!(told.catch_up(&change("ending", 30, ChangeKind::Finished)));
        assert!(!told.catch_up(&change("ending", 30, ChangeKind::Finished)));
        assert!(!told.catch_up(&change("unknown", 7, ChangeKind::Finished)));

        assert!(!told.fresh(&change("busy", 39, ChangeKind::Progress)));
        assert!(!told.fresh(&change("ending", 29, ChangeKind::Progress)));
        assert!(!told.fresh(&change("ending", 30, ChangeKind::Finished)));
        assert!(told.fresh(&change("busy", 41, ChangeKind::Progress)));
        assert_eq!(told.0.keys().collect::<Vec<_>>(), ["busy"]);
    }
}
