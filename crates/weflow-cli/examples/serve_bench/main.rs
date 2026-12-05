//! 在两个账号上测量命令 API（`weflow serve`），两个都必须有：内容已知的合成账号检查回答是否正确，
//! 真实账号测量回答有多快。
//!
//! 用法：`serve_bench <work dir> --home <WEFLOW_HOME> [--weflow PATH] [--runs N] [--messages N] [--sessions N]`
//!                    [--contacts N] [--keyword K] [--save FILE] [--compare FILE] [--tolerance X]
//!                    [-- <more `weflow serve` arguments>]
//!
//! 先用同样的编译配置编译这两个程序，再运行这个示例：
//! `cargo build --release -p weflow-cli --bin weflow --example serve_bench`，然后
//! `target/release/examples/serve_bench <work dir> --home <WEFLOW_HOME>`。默认启动示例所在文件夹上一级的 `weflow`，
//! 可以用 `--weflow` 另外指定。服务以 `--api-only` 运行：不提供也不下载网页，所以 `--` 之后的参数不能有
//! `--ui-dir` 或 `--web-version`。
//!
//! 合成账号：`<work dir>/data` 只在规模的选项变了、账号不在或者留着推送检查的消息库时重新生成。
//! 其中有一个 `--messages` 条消息（默认 200000）的群，分布在 4 个消息库中，每 20 条有一张图片，
//! 最新的 1000 条消息里的图片有 `.dat` 文件，除最新的 50 条外，群消息都在微信自己的搜索索引中；
//! `--sessions` 个私聊（默认 500），每个 30 条消息；共 `--contacts` 个联系人（默认 3000），以及 2000 条朋友圈动态。
//! `<work dir>/home` 是指向它的 WeFlow home。
//! 每项读取都经两种路由（子进程路由 `/chat/...` 和进程内路由 `/api/chat/...`）请求并检查回答：
//! 两种路由的回答相同，并且与账号里的会话、计数、分页、搜索结果、群成员和图片的字节一致。
//! 最后在订阅 `/api/push/messages` 时给一个私聊加一条消息：它必须恰好送到一次（打印所用的时间），
//! 服务停止后再删掉。任何一项检查失败，这次运行就失败；
//! 服务以没有这个路由或不认识这个参数拒绝的检查记为不支持，不算失败：
//! 被测的 weflow 比这个工具旧（如基准的锚点），还没有它用到的路由或参数名。
//! 计时的各行同样在备注里写 `unsupported`。
//!
//! 真实账号是 `--home` 的那个，原样使用：让它指向真实账号配置的副本。
//! 按消息数选会话（最新的 60 个会话中消息最多的一个，以及消息最多的群聊和私聊），
//! 只打印汇总的数字，从不打印会话 ID、名字或消息。服务启动、启动后第一次读会话列表和打开最上面的会话各测一次；
//! 其余每项读取经两种路由各计时 `--runs` 次（默认 10），表格给出客户端看到的毫秒数（含建立连接）的中位数、
//! 95 分位数、最快和最慢的一次、计时的次数和回答的大小。
//! 最后一行是订阅 `/api/push/messages` 时服务每秒用掉的 CPU 时间（推送引擎每秒查一次新消息），旁边是没有订阅者时的；
//! 表格下面是服务进程在所有这些读取期间的 CPU 时间和峰值内存（它在子进程里运行的命令不计入）。
//! 两个账号还都经两种路由测量选定进程内路由时依据的那组读取（`chat dates`、`chat date-counts`、`chat statuses`、
//! `chat detail --fast` 等，#175、#413），合成账号的结果单独列成一张表。`--save` 把这些数字写进 JSON 文件；
//! `--compare` 读这样的文件，加一列与它的比值，某项的中位数慢了 `--tolerance` 倍（默认 2）以上且超过 20 ms 时失败。
#![expect(clippy::unwrap_used, reason = "工具代码用 panic 报告失败")]
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "基准的数据都是放得下的小值（`f64` 能精确表示），而且都不是负数"
)]

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};
use weflow_native::fixture::Fixture;

mod account;
mod args;
mod checks;
mod measure;
mod server;

use account::{pushed_shard, session_specs, synthetic_home};
use args::parse_args;
use checks::{check_answers, cpu_ms, Resources};
use measure::{key, spread_cells, targets, Bench, Row, Spread};
use server::{encode, field, request, rows, start};

const TOKEN: &str = "serve-bench";
const OWNER: &str = "wxid_me_ab12";
const ROOM: &str = "room_bench@chatroom";
const SHARDS: i64 = 4;
/// 群里相邻两条消息相隔的秒数。
const STEP: i64 = 7;
const IMAGE_EVERY: i64 = 20;
const IMAGE_FILES_FOR_LATEST: i64 = 1000;
const PRIVATE_MESSAGES: i64 = 30;
const MEMBERS: usize = 200;
const XOR_KEY: u8 = 0x5a;
const PAGE: i64 = 50;
const AT_ONCE: i64 = 16;
const SCREEN_OF_IMAGES: usize = 20;
/// 视频读取试用的视频消息数。
const VIDEOS: usize = 10;
/// 播放器最先请求的那一段视频的大小。
const VIDEO_PART: usize = 1 << 20;
/// 中位数变慢时，还要慢出这么多毫秒才算退化。
const NOISE_MS: f64 = 20.0;
/// 推送的消息比群里最新的一条早这么多秒，群仍是最新的会话。
const PUSHED_AT: i64 = 1;
/// 哪条消息里都没有的关键词，搜索时要读遍会话的每条消息。
const ABSENT: &str = "qzxwvk";
/// 群里还没有进微信搜索索引的最新消息的条数，搜索时要逐条扫描它们。
const UNINDEXED: i64 = 50;
/// 合成账号的朋友圈动态数，由好友轮流发出。
const SNS_POSTS: i64 = 2000;
/// 聊天窗口显示一条消息时用到的列（`?fields=`）。两种名字都写：微信的列名和 `MessageRow` 的字段名（#492），
/// 服务按哪一种回答都能保留它们。
const MESSAGE_FIELDS: &str =
    "local_id,server_id,local_type,sort_seq,create_time,sender_username,is_send,message_content,\
     localId,serverId,localType,sortSeq,createTime,sender,isSend,content,_cursor";
/// 联系人列表用到的列（`?fields=`）。
const CONTACT_FIELDS: &str = "username,alias,remark,nick_name,small_head_url,local_type";
/// 在真实账号上测量推送引擎的 CPU 时间的时长，没有订阅者时和有订阅者时各测这么久。
const PUSH_WINDOW: Duration = Duration::from_secs(10);

fn main() -> Result<()> {
    let args = parse_args()?;
    std::fs::create_dir_all(&args.work)?;
    let weflow = match &args.weflow {
        Some(p) => p.clone(),
        None => {
            let exe = std::env::current_exe()?;
            let dir = exe
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| anyhow!("cannot find the folder of the example"))?;
            dir.join(format!("weflow{}", std::env::consts::EXE_SUFFIX))
        }
    };
    ensure!(
        weflow.exists(),
        "{} is missing: build it with `cargo build --release -p weflow-cli --bin weflow` or pass --weflow",
        weflow.display()
    );
    let synthetic = synthetic_home(&weflow, &args)?;
    let (server, _) = start(&weflow, &synthetic, &args.serve)?;
    let data = args.work.join("data");
    let checks = check_answers(&server.addr, &data, &args);
    let summary = checks.summary();
    let (failed, unsupported, pushed_ms) = (checks.failed, checks.unsupported, checks.pushed_ms);
    // 在规模已知的账号上测量选定进程内路由时依据的那组读取
    let mut synthetic_candidates = Bench {
        addr: &server.addr,
        runs: args.runs,
        rows: Vec::new(),
    };
    synthetic_candidates.candidates(&targets(&server.addr)?)?;
    let synthetic_candidates = synthetic_candidates.rows;
    drop(server);
    // 服务停止后再删掉推送的那条消息（服务运行时开着它的数据库）；留下它的话，下次运行会重新生成账号
    if pushed_shard(&data).exists() && std::fs::remove_file(pushed_shard(&data)).is_ok() {
        Fixture::open(&data, OWNER).session_db(&session_specs(&args, None));
    }
    eprintln!("synthetic account: {summary}");

    let (server, start_ms) = start(&weflow, &args.home, &args.serve)?;
    let addr = server.addr.clone();
    let addr = addr.as_str();
    let health: Value = serde_json::from_slice(&request(addr, "GET", "/health", "")?.body)?;
    let first = request(addr, "GET", "/api/chat/sessions?limit=50", "")?;
    ensure!(
        first.status == 200,
        "the first read failed with status {}: is the account configured?",
        first.status
    );
    // 然后网页打开最上面的会话：读它的第一页，此前没有别的读取打开过它的数据库
    let top = rows(&first.data()?)
        .first()
        .and_then(|s| field(s, &["username", "userName"])?.as_str().map(encode))
        .ok_or_else(|| anyhow!("the account has no conversations"))?;
    let opened = request(
        addr,
        "GET",
        &format!("/api/chat/messages?session-id={top}&limit={PAGE}"),
        "",
    )?;
    ensure!(
        opened.status == 200,
        "the first conversation failed with status {}",
        opened.status
    );
    let t = targets(addr)?;
    let cpu_begin = cpu_ms(server.child.id());

    let mut bench = Bench {
        addr,
        runs: args.runs,
        rows: vec![
            Row {
                op: "server start (until it listens)".into(),
                route: "-",
                spread: Spread::once(start_ms),
                bytes: None,
                note: "once".into(),
            },
            Row {
                op: "first read after start (sessions, 50)".into(),
                route: "api",
                spread: Spread::once(first.ms),
                bytes: Some(first.body.len()),
                note: "once".into(),
            },
            Row {
                op: "first conversation opened after start (first page)".into(),
                route: "api",
                spread: Spread::once(opened.ms),
                bytes: Some(opened.body.len()),
                note: "once".into(),
            },
        ],
    };
    let big = encode(&t.big);
    bench.both("sessions, 50", "/chat/sessions?limit=50")?;
    bench.both("sessions, all", "/chat/sessions")?;
    let first_page = format!("/chat/messages?session-id={big}&limit={PAGE}");
    bench.both("messages, first page", &first_page)?;
    bench.read_encoded("messages, first page, gzip", "api", &first_page, "gzip")?;
    bench.read_encoded("messages, first page, br", "api", &first_page, "br")?;
    let shown = format!("{first_page}&fields={MESSAGE_FIELDS}");
    bench.read("messages, first page, the fields shown", "api", &shown)?;
    bench.read_encoded(
        "messages, first page, the fields shown, br",
        "api",
        &shown,
        "br",
    )?;
    bench.both(
        "messages, page in the middle",
        &format!(
            "/chat/messages?session-id={big}&limit={PAGE}&offset={}",
            t.big_messages / 2
        ),
    )?;
    if let Some(cursor) = &t.middle_cursor {
        bench.both(
            "messages, page in the middle, from a cursor",
            &format!(
                "/chat/messages?session-id={big}&limit={PAGE}&before={}",
                encode(cursor)
            ),
        )?;
    }
    bench.both(
        "latest 20 (polling)",
        &format!("/chat/messages?session-id={big}&limit=20"),
    )?;
    if let Some((id, at)) = t.one_message {
        bench.both(
            "one message",
            &format!("/chat/message?session-id={big}&local-id={id}&create-time={at}"),
        )?;
    }
    if let Some(private) = &t.private {
        bench.both(
            "one contact",
            &format!("/chat/contact?username={}", encode(private)),
        )?;
    }
    bench.both("contacts, all", "/chat/contacts")?;
    // 回答的大小（#155）：压缩，或者只要页面用到的列
    let contacts = "/chat/contacts";
    bench.read_encoded("contacts, all, gzip", "api", contacts, "gzip")?;
    bench.read_encoded("contacts, all, br", "api", contacts, "br")?;
    let contacts = format!("{contacts}?fields={CONTACT_FIELDS}");
    bench.read("contacts, all, the fields of a list", "api", &contacts)?;
    bench.read_encoded(
        "contacts, all, the fields of a list, br",
        "api",
        &contacts,
        "br",
    )?;
    let counts: Vec<String> = t
        .sessions
        .iter()
        .map(|s| format!("sessions={}", encode(s)))
        .collect();
    bench.both(
        &format!("counts of {} conversations", t.sessions.len()),
        &format!("/chat/counts?{}", counts.join("&")),
    )?;
    bench.both(
        "search in the conversation",
        &format!(
            "/chat/search?keyword={}&session={big}&limit=20",
            encode(&args.keyword)
        ),
    )?;
    // 最坏的情况：读遍会话的每条消息
    bench.both(
        "search in the conversation, a word found nowhere",
        &format!(
            "/chat/search?keyword={}&session={big}&limit=20",
            encode(ABSENT)
        ),
    )?;
    if let Some(group) = &t.group {
        bench.both(
            "group members",
            &format!("/group/members?chatroom-id={}", encode(group)),
        )?;
    }
    bench.candidates(&t)?;
    bench.pages_at_once("sub", &t.big)?;
    bench.pages_at_once("api", &t.big)?;
    // 同一项读取同时请求多次，次数在读取的并发上限（默认每个 CPU 一个）上下：
    // 浏览器对同一个服务最多同时发 6 个请求
    let first_page = format!("/chat/messages?session-id={big}&limit={PAGE}");
    for n in [1, 6, 16, 32, 64] {
        bench.at_once("first page", "api", &first_page, n)?;
    }
    for n in [1, 6, 16, 32] {
        bench.at_once("first page", "sub", &first_page, n)?;
    }
    if !t.images.is_empty() {
        bench.images("sub", &t.images)?;
        bench.images("api", &t.images)?;
    }
    bench.videos(&t.videos)?;
    bench.push_cost(server.child.id())?;
    let resources = Resources::of(server.child.id(), cpu_begin);
    drop(server);

    let baseline = match &args.compare {
        Some(path) => {
            let doc: Value = serde_json::from_slice(
                &std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?,
            )?;
            Some(doc["results"].clone())
        }
        None => None,
    };

    println!(
        "weflow {} on {} {}, {} logical CPUs",
        health["version"].as_str().unwrap_or("?"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, |n| n.get()),
    );
    println!(
        "answers on the synthetic account ({} group messages, {} conversations, {} contacts): {summary}",
        args.messages,
        args.sessions + 1,
        args.contacts.max(args.sessions),
    );
    for f in &failed {
        println!("  FAILED {f}");
    }
    for u in &unsupported {
        println!("  UNSUPPORTED {u}");
    }
    if let Some(ms) = pushed_ms {
        println!("  a new message reached the listener after {ms:.0} ms");
    }
    println!(
        "reads the in-process routes were chosen by, on the synthetic account ({SNS_POSTS} moments), {} runs each",
        args.runs
    );
    println!();
    println!("| read | route | median | p95 | min | max | n | bytes | note |");
    println!("|---|---|---:|---:|---:|---:|---:|---:|---|");
    for row in &synthetic_candidates {
        println!(
            "| {} | {} | {} | {} | {} |",
            row.op,
            row.route,
            spread_cells(&row.spread),
            row.bytes.map_or_else(|| "-".into(), |b| b.to_string()),
            row.note
        );
    }
    println!();
    println!(
        "speed on the real account, {} runs each, milliseconds as the client sees them",
        args.runs
    );
    println!(
        "biggest of the {} latest conversations: {} messages; {} image messages found for the image reads",
        t.sessions.len(),
        t.big_messages,
        t.images.len()
    );
    println!();
    print!("| read | route | median | p95 | min | max | n | bytes |");
    if baseline.is_some() {
        print!(" vs baseline |");
    }
    println!(" note |");
    print!("|---|---|---:|---:|---:|---:|---:|---:|");
    if baseline.is_some() {
        print!("---:|");
    }
    println!("---|");
    let mut slower = Vec::new();
    for row in &bench.rows {
        print!(
            "| {} | {} | {} | {} |",
            row.op,
            row.route,
            spread_cells(&row.spread),
            row.bytes.map_or_else(|| "-".into(), |b| b.to_string())
        );
        if let Some(base) = &baseline {
            match base[key(row)]["median"].as_f64() {
                Some(before) if before > 0.0 => {
                    let ratio = row.spread.median / before;
                    print!(" {ratio:.2}× |");
                    if ratio > args.tolerance && row.spread.median - before > NOISE_MS {
                        slower.push(format!(
                            "{}: {before:.1} → {:.1} ms",
                            key(row),
                            row.spread.median
                        ));
                    }
                }
                _ => print!(" - |"),
            }
        }
        println!(" {} |", row.note);
    }

    println!();
    let shown = |v: Option<f64>, unit: &str| {
        v.map_or_else(|| "-".to_string(), |v| format!("{v:.0} {unit}"))
    };
    println!(
        "the server process over these reads (its child processes not counted): CPU {}, peak memory {}",
        shown(resources.cpu_ms, "ms"),
        shown(resources.peak_memory_mib, "MiB")
    );

    if let Some(path) = &args.save {
        let results: serde_json::Map<String, Value> = bench
            .rows
            .iter()
            .map(|r| {
                (
                    key(r),
                    json!({
                        "median": r.spread.median,
                        "p95": r.spread.p95,
                        "min": r.spread.min,
                        "max": r.spread.max,
                        "n": r.spread.n,
                        "bytes": r.bytes,
                        "note": r.note,
                    }),
                )
            })
            .collect();
        let doc = json!({
            "version": health["version"],
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "account": "real",
            "runs": args.runs,
            "resources": resources.to_json(),
            // 被测的 weflow 不支持的检查（它比这个工具旧），不算失败
            "unsupported": unsupported,
            "results": results,
        });
        std::fs::write(path, serde_json::to_vec_pretty(&doc)?)?;
    }
    let mut problems = Vec::new();
    if !failed.is_empty() {
        problems.push(format!(
            "{} checks failed on the synthetic account:\n  {}",
            failed.len(),
            failed.join("\n  ")
        ));
    }
    if !slower.is_empty() {
        problems.push(format!(
            "slower than the baseline by more than {}× and {NOISE_MS} ms:\n  {}",
            args.tolerance,
            slower.join("\n  ")
        ));
    }
    ensure!(problems.is_empty(), "{}", problems.join("\n"));
    Ok(())
}
