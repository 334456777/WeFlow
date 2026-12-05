//! 测量：选出要读的会话，给各项读取计时，汇总耗时的分布；表格里一行的写法，
//! 以及 `--save` 和 `--compare` 用来对应各行的键（表格由 `main` 打印）。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure, Result};
use serde_json::{json, Value};

use super::checks::{cpu_ms, image_request, EventStream};
use super::server::{encode, field, number, request, request_with, rows};
use super::{AT_ONCE, PAGE, PUSH_WINDOW, SCREEN_OF_IMAGES, VIDEOS, VIDEO_PART};

/// 服务以没有这个路由或不认识这个参数拒绝了一行的全部请求时，备注开头的标记（被测的 weflow 比这个工具旧）。
const UNSUPPORTED: &str = "unsupported";

/// 一行的全部 `all` 个请求都被服务以不支持拒绝时，在备注 `note` 前加上 [`UNSUPPORTED`]。
fn refused_note(refused: usize, all: usize, note: String) -> String {
    if all > 0 && refused == all {
        format!("{UNSUPPORTED}; {note}")
    } else {
        note
    }
}

/// 不是每次都回答 200 时，备注里记下各个状态码的次数（`status {404: 5}`）；`compare.mjs` 按它不算这一行的比值。
fn status_note(statuses: &BTreeMap<u16, usize>) -> String {
    if statuses.keys().eq([200].iter()) {
        String::new()
    } else {
        format!("status {statuses:?}")
    }
}

/// 用 `; ` 连起备注里不为空的几段。
fn join_notes(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) struct Row {
    pub(crate) op: String,
    pub(crate) route: &'static str,
    pub(crate) spread: Spread,
    pub(crate) bytes: Option<usize>,
    pub(crate) note: String,
}

/// 一项读取的耗时分布（#16、#257）：中位数和 95 分位数，最快和最慢的一次，以及计时的次数。
#[derive(Clone, Copy)]
pub(crate) struct Spread {
    pub(crate) median: f64,
    pub(crate) p95: f64,
    pub(crate) min: f64,
    pub(crate) max: f64,
    pub(crate) n: usize,
}

impl Spread {
    fn of(mut ms: Vec<f64>) -> Self {
        ms.sort_by(f64::total_cmp);
        let n = ms.len();
        let median = if n % 2 == 1 {
            ms[n / 2]
        } else {
            (ms[n / 2 - 1] + ms[n / 2]) / 2.0
        };
        let p95 = ms[((n as f64 * 0.95).ceil() as usize).clamp(1, n) - 1];
        Self {
            median,
            p95,
            min: ms[0],
            max: ms[n - 1],
            n,
        }
    }

    /// 只测了一次的数。
    pub(crate) fn once(ms: f64) -> Self {
        Self::of(vec![ms])
    }
}

/// 各项读取用到的会话、消息、图片和视频。
pub(crate) struct Targets {
    pub(crate) sessions: Vec<String>,
    pub(crate) big: String,
    pub(crate) big_messages: i64,
    pub(crate) group: Option<String>,
    pub(crate) private: Option<String>,
    /// （本地 ID，发送时间）：本地 ID 在不同的消息库之间会重复，所以带上时间。
    pub(crate) one_message: Option<(i64, i64)>,
    /// 最大的会话里，中间那一页上方紧挨着的那条消息的 `_cursor`。
    pub(crate) middle_cursor: Option<String>,
    pub(crate) images: Vec<Value>,
    /// 视频消息，它们的文件不一定在这台电脑上。
    pub(crate) videos: Vec<Value>,
}

pub(crate) fn targets(addr: &str) -> Result<Targets> {
    let list = request(addr, "GET", "/api/chat/sessions?limit=60", "")?.data()?;
    let sessions: Vec<String> = rows(&list)
        .iter()
        .filter_map(|s| {
            field(s, &["username", "userName"])?
                .as_str()
                .map(String::from)
        })
        .collect();
    ensure!(!sessions.is_empty(), "the account has no conversations");
    let query: Vec<String> = sessions
        .iter()
        .map(|s| format!("sessions={}", encode(s)))
        .collect();
    let counts = request(
        addr,
        "GET",
        &format!("/api/chat/counts?{}", query.join("&")),
        "",
    )?
    .data()?;
    let counts = counts.get("counts").unwrap_or(&counts);
    let mut ranked: Vec<(i64, String)> = sessions
        .iter()
        .filter_map(|s| Some((number(counts.get(s))?, s.clone())))
        .collect();
    ranked.sort_by(|a, b| b.cmp(a));
    let (big_messages, big) = ranked
        .first()
        .cloned()
        .ok_or_else(|| anyhow!("no message counts"))?;
    let group = ranked
        .iter()
        .find(|(n, s)| *n > 0 && s.ends_with("@chatroom"))
        .map(|(_, s)| s.clone());
    let private = ranked
        .iter()
        .find(|(n, s)| *n > 0 && !s.ends_with("@chatroom") && !s.starts_with("gh_"))
        .map(|(_, s)| s.clone());

    let mut one_message = None;
    let mut images = Vec::new();
    let mut videos = Vec::new();
    for (_, sid) in ranked.iter().take(15) {
        let page = request(
            addr,
            "GET",
            &format!("/api/chat/messages?session-id={}&limit=300", encode(sid)),
            "",
        )?;
        let Ok(data) = page.data() else { continue };
        for m in rows(&data) {
            let id = number(field(&m, &["local_id", "localId"]));
            let at = number(field(&m, &["create_time", "createTime"]));
            if sid == &big && one_message.is_none() {
                one_message = id.zip(at);
            }
            let found = json!({ "session-id": sid, "local-id": id.map(|i| i.to_string()), "create-time": at });
            match number(field(&m, &["local_type", "localType"])) {
                Some(3) if id.is_some() => images.push(found),
                Some(43) if id.is_some() => videos.push(found),
                _ => {}
            }
        }
        if images.len() >= SCREEN_OF_IMAGES && videos.len() >= VIDEOS {
            break;
        }
    }
    images.truncate(SCREEN_OF_IMAGES);
    videos.truncate(VIDEOS);
    // 中间那一页上方紧挨着的消息的游标，用来从它读那一页
    let middle_cursor = request(
        addr,
        "GET",
        &format!(
            "/api/chat/messages?session-id={}&limit=1&offset={}",
            encode(&big),
            (big_messages / 2 - 1).max(0)
        ),
        "",
    )?
    .data()
    .ok()
    .and_then(|d| d[0]["_cursor"].as_str().map(String::from));
    Ok(Targets {
        sessions,
        big,
        big_messages,
        group,
        private,
        one_message,
        images,
        videos,
        middle_cursor,
    })
}

pub(crate) struct Bench<'a> {
    pub(crate) addr: &'a str,
    pub(crate) runs: usize,
    pub(crate) rows: Vec<Row>,
}

impl Bench<'_> {
    /// 记下测好的一行，并在其余各项还在测时把它打印到 stderr。
    fn push(&mut self, row: Row) {
        eprintln!(
            "{:<45} {:<3} median {:>8.1} ms  {}",
            row.op, row.route, row.spread.median, row.note
        );
        self.rows.push(row);
    }

    /// 经给定的路由把一项读取请求 `runs` 次，并给每次计时。
    pub(crate) fn read(&mut self, op: &str, route: &'static str, target: &str) -> Result<()> {
        self.read_n(op, route, target, self.runs, "")
    }

    /// 同 [`read`](Self::read)，但要求压缩的回答：记下的大小是压缩后的。
    pub(crate) fn read_encoded(
        &mut self,
        op: &str,
        route: &'static str,
        target: &str,
        encoding: &str,
    ) -> Result<()> {
        let header = format!("Accept-Encoding: {encoding}\r\n");
        self.read_n(op, route, target, self.runs, &header)
    }

    /// 同 [`read`](Self::read)，请求 `runs` 次，另加几行请求头。
    fn read_n(
        &mut self,
        op: &str,
        route: &'static str,
        target: &str,
        runs: usize,
        headers: &str,
    ) -> Result<()> {
        let path = if route == "api" {
            format!("/api{target}")
        } else {
            target.to_string()
        };
        let mut ms = Vec::with_capacity(runs);
        let mut bytes = 0;
        let mut statuses = BTreeMap::<u16, usize>::new();
        let mut refused = 0;
        for _ in 0..runs {
            let r = request_with(self.addr, "GET", &path, "", headers)?;
            ms.push(r.ms);
            bytes = r.body.len();
            *statuses.entry(r.status).or_default() += 1;
            refused += usize::from(r.refusal().is_some());
        }
        let spread = Spread::of(ms);
        let mut note = refused_note(refused, runs, status_note(&statuses));
        if runs == 1 {
            note = join_notes(&[&note, "once"]);
        }
        self.push(Row {
            op: op.into(),
            route,
            spread,
            bytes: Some(bytes),
            note,
        });
        Ok(())
    }

    pub(crate) fn both(&mut self, op: &str, target: &str) -> Result<()> {
        self.read(op, "sub", target)?;
        self.read(op, "api", target)
    }

    /// 选定进程内路由时依据的那组读取（#175、#413），两种路由各测一遍。
    pub(crate) fn candidates(&mut self, t: &Targets) -> Result<()> {
        let big = encode(&t.big);
        let statuses: Vec<String> = t
            .sessions
            .iter()
            .map(|s| format!("sessions={}", encode(s)))
            .collect();
        let mut reads = vec![
            (
                "chat dates".to_string(),
                format!("/chat/dates?session-id={big}"),
            ),
            (
                "chat date-counts".into(),
                format!("/chat/date-counts?session-id={big}"),
            ),
            (
                format!("chat statuses of {} conversations", t.sessions.len()),
                format!("/chat/statuses?{}", statuses.join("&")),
            ),
            (
                "chat detail --fast".into(),
                format!("/chat/detail?session-id={big}&fast=true"),
            ),
            ("chat tab-counts".into(), "/chat/tab-counts".into()),
            (
                "chat resources, all conversations".into(),
                "/chat/resources".into(),
            ),
            (
                "chat resources, one conversation".into(),
                format!("/chat/resources?session={big}"),
            ),
            ("group list".into(), "/group/list".into()),
            ("sns timeline, 20".into(), "/sns/timeline".into()),
            (
                "sns timeline, 20, far page".into(),
                "/sns/timeline?offset=1000".into(),
            ),
            ("sns users".into(), "/sns/users".into()),
            (
                "sns stats --fast".into(),
                "/sns/stats?prefer-cache=true".into(),
            ),
            (
                "sns post-counts --prefer-cache".into(),
                "/sns/post-counts?prefer-cache=true".into(),
            ),
            ("biz pay-records".into(), "/biz/pay-records".into()),
            ("report annual years".into(), "/report/annual/years".into()),
            ("config profiles".into(), "/config/profiles".into()),
            ("cache list".into(), "/cache/list".into()),
            ("db test".into(), "/db/test".into()),
        ];
        for kind in ["image", "video", "voice", "file"] {
            reads.push((
                format!("chat resources, all conversations, {kind}"),
                format!("/chat/resources?type={kind}"),
            ));
        }
        // 前 3000 项之后的那一页，从前面几页最后的游标读取
        let mut far = None;
        for limit in [2000, 1000] {
            let from = far
                .as_deref()
                .map(|c| format!("&before={}", encode(c)))
                .unwrap_or_default();
            let page = request(
                self.addr,
                "GET",
                &format!("/chat/resources?limit={limit}{from}"),
                "",
            )?
            .data()?;
            far = page["nextCursor"].as_str().map(String::from);
            if far.is_none() {
                break;
            }
        }
        if let Some(cursor) = far {
            reads.push((
                "chat resources, all conversations, far page".into(),
                format!("/chat/resources?before={}", encode(&cursor)),
            ));
        }
        for (op, target) in &reads {
            self.both(op, target)?;
        }
        // 统计每次都要清点所有聊天，很慢，所以各读一次
        for route in ["sub", "api"] {
            for (op, target) in [
                ("analytics overall", "/analytics/overall"),
                ("analytics rankings", "/analytics/rankings"),
                ("analytics time", "/analytics/time"),
            ] {
                self.read_n(op, route, target, 1, "")?;
            }
        }
        Ok(())
    }

    /// 同时请求最大的会话的 `AT_ONCE` 页：全部回答所用的墙钟时间。
    pub(crate) fn pages_at_once(&mut self, route: &'static str, big: &str) -> Result<()> {
        let prefix = if route == "api" { "/api" } else { "" };
        let mut walls = Vec::with_capacity(self.runs);
        let mut counted = BTreeMap::<u16, usize>::new();
        let addr = self.addr;
        for _ in 0..self.runs {
            let begin = Instant::now();
            let statuses: Vec<u16> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..AT_ONCE)
                    .map(|k| {
                        let target = format!(
                            "{prefix}/chat/messages?session-id={}&limit={PAGE}&offset={}",
                            encode(big),
                            k * PAGE
                        );
                        s.spawn(move || request(addr, "GET", &target, "").map_or(0, |r| r.status))
                    })
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap_or(0)).collect()
            });
            walls.push(begin.elapsed().as_secs_f64() * 1000.0);
            for s in statuses {
                *counted.entry(s).or_default() += 1;
            }
        }
        let spread = Spread::of(walls);
        // CPU 比页数少的机器上，子进程路由超出 `--max-reads` 的页立即回答 `429`：记下状态，不算这一行的比值
        self.push(Row {
            op: format!("{AT_ONCE} pages at once (all of them)"),
            route,
            spread,
            bytes: None,
            note: status_note(&counted),
        });
        Ok(())
    }

    /// 同一项读取同时请求 `n` 次（#157）：全部回答所用的墙钟时间，以及有多少被拒绝（`429`）或以别的方式失败。
    pub(crate) fn at_once(
        &mut self,
        op: &str,
        route: &'static str,
        target: &str,
        n: usize,
    ) -> Result<()> {
        let path = if route == "api" {
            format!("/api{target}")
        } else {
            target.to_string()
        };
        let (mut walls, mut busy, mut failed) = (Vec::with_capacity(self.runs), 0, 0);
        let addr = self.addr;
        for _ in 0..self.runs {
            let begin = Instant::now();
            let statuses: Vec<u16> = std::thread::scope(|s| {
                let handles: Vec<_> = (0..n)
                    .map(|_| s.spawn(|| request(addr, "GET", &path, "").map_or(0, |r| r.status)))
                    .collect();
                handles.into_iter().map(|h| h.join().unwrap_or(0)).collect()
            });
            walls.push(begin.elapsed().as_secs_f64() * 1000.0);
            busy += statuses.iter().filter(|s| **s == 429).count();
            failed += statuses.iter().filter(|s| **s != 200 && **s != 429).count();
        }
        let spread = Spread::of(walls);
        let all = self.runs * n;
        let answered = (all - busy - failed) as f64 / self.runs as f64;
        let mut note = format!("{:.0} answered a second", answered * 1000.0 / spread.median);
        if busy > 0 {
            note.push_str(&format!("; {busy} of {all} refused (429)"));
        }
        if failed > 0 {
            note.push_str(&format!("; {failed} of {all} failed"));
        }
        self.push(Row {
            op: format!("{op}, {n} at once (all of them)"),
            route,
            spread,
            bytes: None,
            note,
        });
        Ok(())
    }

    /// 推送引擎的开销：服务每秒用掉的 CPU 时间，先测没有订阅者时，
    /// 再测有一个 `/api/push/messages` 订阅者时（订阅两秒后、引擎记下基线之后才开始计），以及这期间收到的事件。
    pub(crate) fn push_cost(&mut self, pid: u32) -> Result<()> {
        let rate = |begin: f64, end: f64| (end - begin) / PUSH_WINDOW.as_secs_f64();
        let cpu = || cpu_ms(pid).ok_or_else(|| anyhow!("cannot read the server's CPU time"));
        let start = cpu()?;
        std::thread::sleep(PUSH_WINDOW);
        let idle = rate(start, cpu()?);
        let mut events = EventStream::open(self.addr)?;
        ensure!(
            events.wait_for("event: ready", Duration::from_secs(10)),
            "no `ready` event on the real account"
        );
        std::thread::sleep(Duration::from_secs(2));
        let start = cpu()?;
        events.wait_for("\u{0}", PUSH_WINDOW);
        let listening = rate(start, cpu()?);
        let pushed = events.text.matches("\nevent: message.").count();
        self.push(Row {
            op: "push engine, CPU ms per second while listened to".into(),
            route: "api",
            spread: Spread::once(listening),
            bytes: None,
            note: format!(
                "idle {idle:.1}; {pushed} events in {} s",
                PUSH_WINDOW.as_secs()
            ),
        });
        Ok(())
    }

    /// 经一种路由读一屏的图片：先逐张读（第一次、再读一次、缩略图），再经 `/api/` 同时读全部。
    ///
    /// 子进程路由的 `chat image-data` 是 `POST`，与其他任务共用 `--max-tasks` 个空位（默认 1 个）：
    /// 同时发出的请求只有一个能运行，其余立即回答 `429`，量到的不是同时读一屏的耗时，
    /// 所以只经 `/api/` 同时读（#1688）。
    pub(crate) fn images(&mut self, route: &'static str, images: &[Value]) -> Result<()> {
        let each = |op: &str, thumb: bool, this: &mut Self| -> Result<()> {
            let mut ms = Vec::new();
            let mut ok = 0;
            let mut refused = 0;
            let mut bytes = 0;
            let mut statuses = BTreeMap::<u16, usize>::new();
            for img in images {
                let r = image_request(this.addr, route, img, thumb)?;
                ms.push(r.ms);
                if r.status == 200 {
                    ok += 1;
                    bytes += r.body.len();
                }
                *statuses.entry(r.status).or_default() += 1;
                refused += usize::from(r.refusal().is_some());
            }
            // 一张的平均大小
            let bytes = bytes / ok.max(1);
            let spread = Spread::of(ms);
            this.push(Row {
                op: op.into(),
                route,
                spread,
                bytes: Some(bytes),
                note: refused_note(
                    refused,
                    images.len(),
                    join_notes(&[
                        &format!("{ok}/{} ok", images.len()),
                        &status_note(&statuses),
                    ]),
                ),
            });
            Ok(())
        };
        each("image, first time (each)", false, self)?;
        each("image, again (each)", false, self)?;
        each("thumbnail of the image (each)", true, self)?;
        if route != "api" {
            return Ok(());
        }
        let mut walls = Vec::new();
        let mut ok = 0;
        let mut refused = 0;
        let mut statuses = BTreeMap::<u16, usize>::new();
        let addr = self.addr;
        for _ in 0..self.runs {
            let begin = Instant::now();
            // 每张图片的状态码，以及服务是否以不支持拒绝了它
            let replies: Vec<(u16, bool)> = std::thread::scope(|s| {
                let handles: Vec<_> = images
                    .iter()
                    .map(|img| {
                        s.spawn(move || {
                            image_request(addr, route, img, false)
                                .map_or((0, false), |r| (r.status, r.refusal().is_some()))
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or((0, false)))
                    .collect()
            });
            walls.push(begin.elapsed().as_secs_f64() * 1000.0);
            ok += replies.iter().filter(|r| r.0 == 200).count();
            refused += replies.iter().filter(|r| r.1).count();
            for r in &replies {
                *statuses.entry(r.0).or_default() += 1;
            }
        }
        let spread = Spread::of(walls);
        self.push(Row {
            op: format!("{} images at once (all of them)", images.len()),
            route,
            spread,
            bytes: None,
            note: refused_note(
                refused,
                self.runs * images.len(),
                join_notes(&[
                    &format!("{ok}/{} ok", self.runs * images.len()),
                    &status_note(&statuses),
                ]),
            ),
        });
        Ok(())
    }
}

impl Bench<'_> {
    /// 像播放器那样经 `/api/` 读视频：先读每个视频的开头，再读中间的一段（就像观看的人往后拖），以及缩略图。
    /// 只计入文件在这台电脑上的视频。
    pub(crate) fn videos(&mut self, videos: &[Value]) -> Result<()> {
        let query = |v: &Value| {
            ["session-id", "local-id", "create-time"]
                .iter()
                .filter_map(|k| match &v[*k] {
                    Value::String(s) => Some(format!("{k}={}", encode(s))),
                    Value::Number(n) => Some(format!("{k}={n}")),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("&")
        };
        let part = |v: &Value, first: usize| {
            request_with(
                self.addr,
                "GET",
                &format!("/api/chat/video-data?{}", query(v)),
                "",
                &format!("Range: bytes={first}-{}\r\n", first + VIDEO_PART - 1),
            )
        };
        let (mut start, mut middle, mut thumbs, mut sizes) =
            (Vec::new(), Vec::new(), Vec::new(), 0);
        for v in videos {
            let r = part(v, 0)?;
            if r.status != 206 && r.status != 200 {
                continue;
            }
            start.push(r.ms);
            let total = r.content_range_total.unwrap_or(r.body.len());
            sizes += total;
            middle.push(part(v, total / 2)?.ms);
            let t = request(
                self.addr,
                "GET",
                &format!("/api/chat/video-data?{}&thumb=true", query(v)),
                "",
            )?;
            thumbs.push(t.ms);
        }
        if start.is_empty() {
            return Ok(());
        }
        let found = start.len();
        let note = format!(
            "{found} of {} on disk, {} MB each on average",
            videos.len(),
            sizes / found / (1 << 20)
        );
        for (op, ms) in [
            ("video, its first 1 MB (each)", start),
            ("video, 1 MB from its middle (each)", middle),
            ("thumbnail of the video (each)", thumbs),
        ] {
            let spread = Spread::of(ms);
            self.push(Row {
                op: op.into(),
                route: "api",
                spread,
                bytes: None,
                note: note.clone(),
            });
        }
        Ok(())
    }
}

/// 表格一行中的中位数、p95、最小值、最大值和次数这几列。
pub(crate) fn spread_cells(s: &Spread) -> String {
    format!(
        "{:.1} | {:.1} | {:.1} | {:.1} | {}",
        s.median, s.p95, s.min, s.max, s.n
    )
}

/// 一行在 `--save` 文件里的键（读取的名字加路由），`--compare` 按它找到之前的结果。
pub(crate) fn key(row: &Row) -> String {
    format!("{} [{}]", row.op, row.route)
}
