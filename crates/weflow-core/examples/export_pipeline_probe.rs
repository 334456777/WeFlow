//! 在合成的加密账号上测量导出流程的各个阶段，不打开任何微信数据。
//!
//! 用法：`export_pipeline_probe <work dir> [--messages N] [--shards N] [--format F] [--runs N]`
//!                              [--mode all|full|stages|read|keys] [--connections N]
//!
//! `<work dir>/data` 先清空再重建：一个有 N 条消息（默认 200000）的群，平均分布在各分片（默认 2 个）中，
//! 消息轮流是文字、zstd 压缩的链接和引用 app 消息、图片、表情和系统消息，来自 50 个发送者。
//! 输出写到 `<work dir>/out`，`--format` 默认为 `chatlab`，`--runs` 默认为 3。各模式：
//! - `full`：真实的 `export_messages` 流程（工作线程读取、解析各页，调用方写出；设 `WEFLOW_EXPORT_WORKERS`
//!   固定工作线程数，设 `RUST_LOG=weflow::export=debug` 看各阶段），运行 `--runs` 次；
//! - `stages`：每个阶段单独在一个线程上运行（游标建键、取批、解析、写出），
//!   再在 2、4 和全部 CPU 个线程上解析同样的页；
//! - `read`：把会话的时间范围分成 1、2、4、8 段，每段用自己的游标和线程读取，
//!   看对同一个数据库文件的读取能并行到什么程度。
//!   一个数据库只开一个连接（导出给每个工作线程一个），`--connections N` 可以允许更多；
//! - `keys`：在热快照上测量精确、按索引建键和按发送者过滤三种游标的准备时间和第一批内部数据的时间。
//!   取批的计时不含校验；行数和按顺序算的 SHA-256 摘要在各次运行和各种游标之间必须一致。
//!   这些是内部批次的计时，不代表最终文件可用的时间，也不是冷磁盘上的测量。
//!
//! `all`（默认）依次运行 `full`、`stages` 和 `read`，不含 `keys`。
//! 只在 Linux 上打印进程的 CPU 时间（user/sys）。不重新编译就要比较内存分配器时，用
//! `LD_PRELOAD=<path to libjemalloc.so.2>` 运行同一条命令。
#![expect(clippy::expect_used, reason = "探针用 panic 报告失败")]
#![expect(
    clippy::cast_possible_truncation,
    reason = "探针和基准的数据都是放得下的小值"
)]
use std::path::Path;
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest, Sha256};
use weflow_core::config::{AppContext, ConfigStore};
use weflow_core::export_msg::names::{ContactInfo, DisplayPref, NameBook};
use weflow_core::export_msg::{Exporter, SessionInfo, Settings};
use weflow_core::message::{collect_rows, CollectOptions, ExportMsg};
use weflow_core::services::{MessageExportRequest, ServiceHub};
use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, T0};
use weflow_native::msg::Order;
use weflow_native::msg_row::Columns;
use weflow_native::msg_row::MsgRow;
use weflow_native::wcdb::Wcdb;

const ROOM: &str = "room_probe@chatroom";
const OWNER: &str = "wxid_me_ab12";
const SENDERS: i64 = 50;
/// 相邻两条合成消息相隔的秒数。
const STEP: i64 = 7;
const BATCH: i32 = 2000;

struct Args {
    messages: i64,
    shards: i64,
    format: String,
    runs: usize,
    mode: String,
    /// `read` 模式的线程读取时，一个数据库最多可以打开的连接数。
    connections: usize,
}

fn parse_args() -> anyhow::Result<(std::path::PathBuf, Args)> {
    let mut it = std::env::args().skip(1);
    let dir = it.next().ok_or_else(|| {
        anyhow::anyhow!("usage: export_pipeline_probe <work dir> [--messages N] [--shards N] [--format F] [--runs N] [--mode all|full|stages|read|keys] [--connections N]")
    })?;
    let mut args = Args {
        messages: 200_000,
        shards: 2,
        format: "chatlab".into(),
        runs: 3,
        mode: "all".into(),
        connections: 1,
    };
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| anyhow::anyhow!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--messages" => args.messages = value()?.parse()?,
            "--shards" => args.shards = value()?.parse()?,
            "--format" => args.format = value()?,
            "--runs" => args.runs = value()?.parse()?,
            "--mode" => args.mode = value()?,
            "--connections" => args.connections = value()?.parse()?,
            other => anyhow::bail!("unknown option {other}"),
        }
    }
    anyhow::ensure!(
        args.messages > 0 && args.shards > 0,
        "--messages and --shards must be positive"
    );
    Ok((dir.into(), args))
}

/// 本进程的（用户态，内核态）CPU 秒数；只在 Linux 上有。
fn cpu_times() -> Option<(f64, f64)> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat
        .get(stat.rfind(')')? + 2..)?
        .split_whitespace()
        .collect();
    // `utime` 和 `stime` 是这个文件的第 14、15 个字段，单位是时钟滴答（`USER_HZ`，Linux 上为 100）
    let tick = |i: usize| fields.get(i)?.parse::<f64>().ok().map(|t| t / 100.0);
    Some((tick(11)?, tick(12)?))
}

fn timed<T>(label: &str, f: impl FnOnce() -> T) -> T {
    let (start, cpu) = (Instant::now(), cpu_times());
    let out = f();
    let wall = start.elapsed().as_secs_f64();
    match (cpu, cpu_times()) {
        (Some((u0, s0)), Some((u1, s1))) => println!(
            "{label:<40} wall {wall:>7.3}s  cpu {:>7.3}s (user {:.2}, sys {:.2})",
            (u1 - u0) + (s1 - s0),
            u1 - u0,
            s1 - s0
        ),
        _ => println!("{label:<40} wall {wall:>7.3}s"),
    }
    out
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// 第 `i` 条合成消息的（`local_type`，内容，是否压缩存放）。
#[expect(clippy::cast_sign_loss, reason = "`i` 不为负，`r` 被掩成 16 位")]
fn message(i: i64) -> (i64, String, bool) {
    let r = (i.wrapping_mul(2_654_435_761) >> 7) & 0xffff;
    let words: Vec<char> =
        "今天我们一起去吃饭吧好的没问题明天见哈哈哈这个文件看一下 hello world ok 收到 谢谢"
            .chars()
            .collect();
    let len = 8 + (r % 110) as usize;
    let text: String = (0..len)
        .map(|k| words[(k * 7 + r as usize) % words.len()])
        .collect();
    let who = r % SENDERS;
    let md5 = format!("{:032x}", (i % 300) as u128 * 104_729);
    match i % 20 {
        14 => (
            49,
            format!(
                "<?xml version=\"1.0\"?><msg><appmsg appid=\"\" sdkver=\"0\"><title>{text}</title><des>{text}</des>\
                 <type>5</type><url>https://example.com/a/{i}?x=1&amp;y=2</url><thumburl>https://example.com/t/{i}.jpg</thumburl>\
                 </appmsg><fromusername>wxid_m{who}</fromusername><scene>0</scene><appinfo><version>1</version><appname></appname></appinfo></msg>"
            ),
            true,
        ),
        15 => (
            3,
            format!(
                "<?xml version=\"1.0\"?><msg><img aeskey=\"0123456789abcdef0123456789abcdef\" encryver=\"1\" \
                 cdnthumburl=\"3057020100044b30490201000204{i:08x}\" cdnthumblength=\"4567\" cdnthumbheight=\"120\" \
                 cdnthumbwidth=\"90\" cdnmidimgurl=\"3057020100044b30490201000204{i:08x}\" length=\"123456\" \
                 md5=\"{:032x}\" /></msg>",
                i as u128 * 7919
            ),
            false,
        ),
        16 => (
            47,
            format!(
                "<msg><emoji fromusername=\"wxid_m{who}\" tousername=\"{ROOM}\" type=\"2\" md5=\"{md5}\" len=\"12345\" \
                 productid=\"\" androidmd5=\"{md5}\" cdnurl=\"http://example.com/emoji/{i}\" width=\"240\" height=\"240\" /></msg>"
            ),
            false,
        ),
        17 => (
            10000,
            format!("\"成员{who}\"邀请\"成员{}\"加入了群聊", (who + 1) % SENDERS),
            false,
        ),
        18 => (
            49,
            format!(
                "<?xml version=\"1.0\"?><msg><appmsg appid=\"\" sdkver=\"0\"><title>{text}</title><type>57</type>\
                 <refermsg><type>1</type><svrid>{}</svrid><fromusr>wxid_m{who}</fromusr><displayname>成员</displayname>\
                 <content>{text}</content></refermsg></appmsg></msg>",
                1000 + i - 3
            ),
            true,
        ),
        _ => (1, text, false),
    }
}

#[expect(clippy::cast_sign_loss, reason = "消息和分片的序号都不为负")]
fn build(root: &Path, args: &Args) -> Fixture {
    let f = Fixture::new(root, OWNER);
    let members: Vec<&'static str> = (0..SENDERS).map(|k| leak(format!("wxid_m{k}"))).collect();
    let mut contacts: Vec<ContactSpec<'_>> = members
        .iter()
        .map(|m| ContactSpec::new(m, 1, leak(format!("昵称{m}"))))
        .collect();
    contacts.push(ContactSpec::new("wxid_me", 1, "Me"));
    contacts.push(ContactSpec::new(ROOM, 2, "Probe room"));
    let nicks: Vec<(&'static str, &'static str)> = members
        .iter()
        .map(|m| (*m, leak(format!("群昵称{m}"))))
        .collect();
    f.session_db(&[SessionSpec {
        username: ROOM,
        summary: "probe",
        last_timestamp: T0 + args.messages * STEP,
        unread: 0,
        last_msg_type: 1,
    }]);
    f.contact_db(
        &contacts,
        &[RoomSpec {
            username: ROOM,
            owner: members[0],
            members: Box::leak(nicks.into_boxed_slice()),
        }],
    );
    let per = args.messages / args.shards;
    for shard in 0..args.shards {
        let first = shard * per + 1;
        let last = if shard == args.shards - 1 {
            args.messages
        } else {
            (shard + 1) * per
        };
        let msgs: Vec<MsgSpec> = (first..=last)
            .map(|i| {
                let (local_type, content, compressed) = message(i);
                let sender = match (local_type, i % 9) {
                    (10000, _) => "",
                    (_, 0) => "wxid_me",
                    _ => members[((i * 31) % SENDERS) as usize],
                };
                let m = MsgSpec::text(i, sender, T0 + i * STEP, &content).of_type(local_type);
                if compressed {
                    m.compressed()
                } else {
                    m
                }
            })
            .collect();
        f.message_shard(shard as u32, &[(ROOM, msgs)]);
    }
    f
}

fn request(format: &str) -> MessageExportRequest {
    MessageExportRequest {
        session_id: ROOM.into(),
        format: format.into(),
        start: None,
        end: None,
        sender: None,
        display_pref: DisplayPref::Remark,
        excel_compact: false,
    }
}

/// 会话在 `[begin, end]`（`0` 表示不限）上的游标的每一页，按顺序排列。
fn read_pages(wcdb: &Wcdb, begin: i32, end: i32) -> anyhow::Result<Vec<Vec<MsgRow>>> {
    let cursor =
        wcdb.open_message_cursor(ROOM, BATCH, Order::OldestFirst, begin, end, Columns::All)?;
    let pages = fetch_all(wcdb, cursor);
    let _ = wcdb.close_message_cursor(cursor);
    pages
}

/// 会话在 `[begin, end]` 上的游标读出的行数，每页读完就丢弃（即流式读取的开销，不留住各页）。
fn count_rows(wcdb: &Wcdb, begin: i32, end: i32) -> anyhow::Result<usize> {
    let cursor =
        wcdb.open_message_cursor(ROOM, BATCH, Order::OldestFirst, begin, end, Columns::All)?;
    let mut rows = 0;
    let result = loop {
        match wcdb.fetch_message_batch(cursor) {
            Ok((page, more)) => {
                rows += page.len();
                if !more {
                    break Ok(rows);
                }
            }
            Err(e) => break Err(e),
        }
    };
    let _ = wcdb.close_message_cursor(cursor);
    result
}

fn fetch_all(wcdb: &Wcdb, cursor: i64) -> anyhow::Result<Vec<Vec<MsgRow>>> {
    let mut pages = Vec::new();
    loop {
        let (page, more) = wcdb.fetch_message_batch(cursor)?;
        if page.is_empty() {
            break;
        }
        pages.push(page);
        if !more {
            break;
        }
    }
    Ok(pages)
}

fn full(root: &Path, fixture: &Fixture, args: &Args) -> anyhow::Result<()> {
    let ctx = AppContext {
        home_dir: root.join("home"),
        config_path: root.join("home/config.json"),
        version: "probe".into(),
    };
    std::fs::create_dir_all(&ctx.home_dir)?;
    let mut config = ConfigStore::default();
    let profile = config.profile_mut(None);
    profile.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
    profile.decrypt_key = Some(fixture.key_hex());
    profile.wxid = Some(OWNER.into());
    let hub = ServiceHub::new(ctx, config);
    let out = root.join("out");
    // 第一次运行要派生密钥并记住校验过的密钥：不计入测得的数字
    timed("full pipeline warm-up (txt)", || {
        hub.export_messages(&request("txt"), &out.join("warm-up.txt"))
    })?;
    for run in 1..=args.runs {
        let result = timed(&format!("full pipeline {} #{run}", args.format), || {
            hub.export_messages(
                &request(&args.format),
                &out.join(format!("full.{}", args.format)),
            )
        })?;
        anyhow::ensure!(
            i64::try_from(result.count)? == args.messages,
            "exported {} messages, expected {}",
            result.count,
            args.messages
        );
    }
    Ok(())
}

fn keys(wcdb: &Wcdb, args: &Args) -> anyhow::Result<()> {
    // 测量之前先打开加密的快照、读一遍所有的行，不计入密钥派生
    anyhow::ensure!(count_rows(wcdb, 0, 0)? == usize::try_from(args.messages)?);
    let mut reference = None;
    let mut sender_reference = None;
    for kind in ["exact", "export", "sender"] {
        for run in 1..=args.runs {
            let started = Instant::now();
            let cursor = match kind {
                "export" => wcdb.open_export_cursor(ROOM, BATCH, 0, 0)?,
                "sender" => wcdb.open_message_cursor_for_senders(
                    ROOM,
                    BATCH,
                    Order::OldestFirst,
                    (0, 0),
                    Columns::All,
                    (&|n| n == "wxid_m0", false),
                )?,
                _ => {
                    wcdb.open_message_cursor(ROOM, BATCH, Order::OldestFirst, 0, 0, Columns::All)?
                }
            };
            let key_time = started.elapsed();
            let mut fetch_time = std::time::Duration::ZERO;
            let mut first_batch = None;
            let mut count = 0usize;
            let mut digest = Sha256::new();
            let mut sender_digest = Sha256::new();
            let mut sender_count = 0usize;
            let result = (|| -> anyhow::Result<()> {
                loop {
                    let t = Instant::now();
                    let (rows, more) = wcdb.fetch_message_batch(cursor)?;
                    fetch_time += t.elapsed();
                    first_batch.get_or_insert_with(|| started.elapsed());
                    count += rows.len();
                    // 校验不计入取批的计时。按游标的顺序对完整的行（包括内容、发送者和分片）求哈希：
                    // 读得少或顺序不对的游标不会被当成更快的
                    for row in &rows {
                        let bytes = format!("{row:?}");
                        digest.update(&bytes);
                        let name = row.sender.as_deref().unwrap_or("");
                        if name.is_empty() || name == "wxid_m0" {
                            sender_count += 1;
                            sender_digest.update(&bytes);
                        }
                    }
                    if !more {
                        break;
                    }
                }
                Ok(())
            })();
            wcdb.close_message_cursor(cursor)?;
            result?;
            let checksum = weflow_native::db::hex(&digest.finalize());
            let actual = (count, checksum.clone());
            let expected = if kind == "sender" {
                &mut sender_reference
            } else {
                &mut reference
            };
            anyhow::ensure!(
                actual == *expected.get_or_insert_with(|| actual.clone()),
                "{kind} rows changed"
            );
            if kind == "exact" {
                anyhow::ensure!(count == usize::try_from(args.messages)?);
                let selected = (
                    sender_count,
                    weflow_native::db::hex(&sender_digest.finalize()),
                );
                anyhow::ensure!(
                    selected == *sender_reference.get_or_insert_with(|| selected.clone()),
                    "sender reference changed"
                );
            }
            println!(
                "{}",
                serde_json::json!({
                    "cursor": kind, "run": run, "rows": count, "sha256": checksum,
                    "keys_ms": key_time.as_secs_f64() * 1000.0,
                    "first_internal_batch_ms": first_batch.unwrap_or(key_time).as_secs_f64() * 1000.0,
                    "fetch_ms": fetch_time.as_secs_f64() * 1000.0,
                })
            );
        }
    }
    Ok(())
}

fn stages(root: &Path, wcdb: &Wcdb, args: &Args) -> anyhow::Result<()> {
    let opts = CollectOptions {
        session_id: ROOM,
        my_wxid: "wxid_me",
        start: None,
        end: None,
        sender_filter: None,
    };
    for run in 1..=args.runs.min(2) {
        let cursor = timed(&format!("reader: open cursor (key scan) #{run}"), || {
            wcdb.open_message_cursor(ROOM, BATCH, Order::OldestFirst, 0, 0, Columns::All)
        })?;
        let pages = timed(&format!("reader: fetch every batch #{run}"), || {
            fetch_all(wcdb, cursor)
        });
        let _ = wcdb.close_message_cursor(cursor);
        let pages = pages?;
        let msgs: Vec<ExportMsg> = timed(&format!("parser: collect_rows #{run}"), || {
            pages
                .into_iter()
                .flat_map(|p| collect_rows(p, &opts))
                .collect()
        });
        anyhow::ensure!(
            i64::try_from(msgs.len())? == args.messages,
            "parsed {} messages",
            msgs.len()
        );

        let all = std::thread::available_parallelism().map_or(4, |n| n.get());
        for workers in [2, 4, all] {
            // 解析会拿走行，所以每轮解析各自读一份页
            let pages: Vec<std::sync::Mutex<Vec<MsgRow>>> = read_pages(wcdb, 0, 0)?
                .into_iter()
                .map(std::sync::Mutex::new)
                .collect();
            timed(
                &format!("parser: collect_rows on {workers} threads"),
                || {
                    let next = std::sync::atomic::AtomicUsize::new(0);
                    std::thread::scope(|s| {
                        for _ in 0..workers {
                            s.spawn(|| loop {
                                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(page) = pages.get(i) else { break };
                                let rows = std::mem::take(&mut *page.lock().expect("page lock"));
                                std::hint::black_box(collect_rows(rows, &opts));
                            });
                        }
                    });
                },
            );
        }

        for format in [args.format.as_str(), "txt"] {
            let mut names = NameBook::new(|u: &str| {
                wcdb.contact(u)
                    .ok()
                    .filter(Value::is_object)
                    .map(|v| ContactInfo::from_value(u, &v))
            });
            let mut exporter = Exporter {
                session: SessionInfo {
                    id: ROOM.into(),
                    display_name: "Probe room".into(),
                    nickname: String::new(),
                    remark: String::new(),
                    is_group: true,
                },
                my_wxid: "wxid_me".into(),
                raw_my_wxid: OWNER.into(),
                my_display: "Me".into(),
                group_nicks: Default::default(),
                group_members: Vec::new(),
                names: &mut names,
                settings: Settings::default(),
            };
            let out = root.join("out").join(format!("stage.{format}"));
            timed(&format!("writer: write_streamed {format} #{run}"), || {
                exporter.write_streamed(format, &out, &mut msgs.iter().cloned())
            })?;
        }
    }
    Ok(())
}

fn parallel_read(wcdb: &Wcdb, args: &Args) -> anyhow::Result<()> {
    wcdb.set_read_connections(args.connections);
    let span = args.messages * STEP;
    // 先打开每个分片的快照，下面各轮读取比较的都是同样的热状态
    timed("reader: warm-up pass", || count_rows(wcdb, 0, 0))?;
    for parts in [1i64, 2, 4, 8] {
        let rows = timed(&format!("reader: range split over {parts} threads"), || {
            std::thread::scope(|s| {
                let handles: Vec<_> = (0..parts)
                    .map(|k| {
                        // 互不重叠、两端都包含的范围，合起来覆盖所有消息
                        let begin = T0 + k * span / parts + 1;
                        let end = T0 + (k + 1) * span / parts;
                        s.spawn(move || count_rows(wcdb, begin as i32, end as i32))
                    })
                    .collect();
                handles.into_iter().try_fold(0usize, |sum, h| {
                    anyhow::Ok(sum + h.join().expect("reader thread panicked")?)
                })
            })
        })?;
        anyhow::ensure!(i64::try_from(rows)? == args.messages, "read {rows} rows");
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let (root, args) = parse_args()?;
    std::fs::create_dir_all(root.join("out"))?;
    let fixture = timed("build the synthetic account", || {
        build(&root.join("data"), &args)
    });
    if matches!(args.mode.as_str(), "all" | "full") {
        full(&root, &fixture, &args)?;
    }
    if matches!(args.mode.as_str(), "all" | "stages" | "read" | "keys") {
        let mut wcdb = Wcdb::new();
        wcdb.open_unchecked(&fixture.account_dir, &fixture.key_hex(), Some(OWNER))?;
        if args.mode == "keys" {
            return keys(&wcdb, &args);
        }
        if args.mode != "read" {
            stages(&root, &wcdb, &args)?;
        }
        if args.mode != "stages" {
            parallel_read(&wcdb, &args)?;
        }
    }
    Ok(())
}
