//! 命令输出的内容：JSON 回答、stderr 上的事件和警告，以及进度条。说明正在做什么的行在 [`crate::status`]。

use serde::Serialize;
use serde_json::Value;

use crate::colour::{Paint, Role, Stream};
use crate::error::ErrorPayload;
use crate::num::count_f64;
use crate::sync::MutexExt;

/// 命令的 JSON 回答：`{ "success": true, "data": … }` 或 `{ "success": false, "error": … }`。
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum CliResponse<T: Serialize> {
    /// 命令成功完成。
    Success {
        /// 总是 `true`。
        success: bool,
        /// 回答的内容；没有内容时省略。
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<T>,
    },
    /// 命令失败。
    Failure {
        /// 总是 `false`。
        success: bool,
        /// 出错的原因。
        error: ErrorPayload,
    },
}

/// 成功完成的命令的回答。
pub fn success<T: Serialize>(data: T) -> CliResponse<T> {
    CliResponse::Success {
        success: true,
        data: Some(data),
    }
}

/// 失败的命令的回答。
pub fn failure(error: ErrorPayload) -> CliResponse<Value> {
    CliResponse::Failure {
        success: false,
        error,
    }
}

/// 这次运行是否输出 JSON。
static JSON_OUTPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--json`：输出 JSON（结果在 stdout，事件在 stderr），而不是给人看的文字。
pub fn set_json_output(on: bool) {
    JSON_OUTPUT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 这次运行是否输出 JSON（见 [`set_json_output`]）。
pub fn json_output() -> bool {
    JSON_OUTPUT.load(std::sync::atomic::Ordering::Relaxed)
}

/// 把 `text` 写到 stdout 并刷新。已经没有人读的输出直接丢掉、不报错，而 `print!` 在这时会 panic：
/// 管道的读取方已经退出（`weflow chat sessions | head -1`），或者终端已挂断，
/// 例如 `weflow serve` 运行时关掉了它所在的终端（#989）。
///
/// # Errors
/// stdout 因为其他原因写不进去时，例如 `> file` 时磁盘已满。
pub fn print(text: &str) -> std::io::Result<()> {
    write_to(&mut std::io::stdout().lock(), text)
}

/// 同 [`print()`]，写到 stderr。
///
/// # Errors
/// 同 [`print()`]。
pub fn eprint(text: &str) -> std::io::Result<()> {
    write_to(&mut std::io::stderr().lock(), text)
}

/// 把 `text` 写到 `out` 并刷新，`out` 已经没有人读时丢掉；见 [`print()`]。
fn write_to(out: &mut impl std::io::Write, text: &str) -> std::io::Result<()> {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(err) if reader_gone(&err) => Ok(()),
        written => written,
    }
}

/// 写入失败是否是因为没有人读这个流：管道没有读取方，或者 Unix 上终端已挂断（写入时返回 EIO）。
fn reader_gone(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    let hung_up = err.raw_os_error() == Some(libc::EIO);
    #[cfg(not(unix))]
    let hung_up = false;
    hung_up || err.kind() == std::io::ErrorKind::BrokenPipe
}

/// 在 stderr 上输出一个状态事件：带 `--json` 时为一行 JSON，否则为给人看的几行。
pub fn event(event: Value) {
    if json_output() {
        crate::status::break_line();
        // 写不出的事件也没有别处可去
        let _ = eprint(&format!("{event}\n"));
    } else {
        let text = human_event(&event, Paint::of(Stream::Stderr));
        if !text.is_empty() {
            crate::status::say(&text);
        }
    }
}

/// 在 stderr 上输出一条警告：给人看时为 `warning: <message>`，处理办法写在后面几行；带 `--json` 时为 `warning` 事件。
pub fn warn(message: &str) {
    #[cfg(test)]
    if captured::keep(message) {
        return;
    }
    event(serde_json::json!({ "type": "warning", "message": message }));
}

/// 单元测试读自己线程上的警告。
#[cfg(test)]
pub(crate) mod captured {
    use std::cell::RefCell;

    thread_local! {
        static WARNINGS: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }

    /// 从现在起留下这个线程上的警告，不再输出，供 [`take`] 取走。
    pub(crate) fn start() {
        WARNINGS.with_borrow_mut(|w| *w = Some(Vec::new()));
    }

    /// 取走 [`start`] 或上一次取走之后的警告。
    pub(crate) fn take() -> Vec<String> {
        WARNINGS.with_borrow_mut(|w| w.as_mut().map(std::mem::take).unwrap_or_default())
    }

    /// 正在留下警告时留下 `message`，返回是否留下了。
    pub(super) fn keep(message: &str) -> bool {
        WARNINGS.with_borrow_mut(|w| match w {
            Some(kept) => {
                kept.push(message.to_string());
                true
            }
            None => false,
        })
    }
}

/// 给人看的 `event` 文字；以其他方式表达的事件（进行中的行、结果）为空。
fn human_event(event: &Value, paint: Paint) -> String {
    use crate::render::{labelled, render};
    let text = |key: &str| event[key].as_str().unwrap_or("").to_string();
    let enabled = |key: &str| event[key].as_bool() == Some(true);
    let field = |label: &str, value: &str| crate::render::field(label, value, paint);
    match event["type"].as_str().unwrap_or("") {
        "warning" | "key_status" => labelled(
            tr("warning:", "警告："),
            Role::Warning,
            &text("message"),
            paint,
        ),
        // 命令在停止之前一直显示一行进行中的说明
        "auto_download_started" => String::new(),
        "insight" => format!(
            "{}\n{}",
            paint.paint(Role::Strong, tr("Insight record", "见解记录")),
            render(&event["record"], paint)
        ),
        "request" => {
            let status = event["status"].as_u64().unwrap_or(0);
            let role = match status {
                500.. => Role::Error,
                400..=499 => Role::Warning,
                _ => Role::Success,
            };
            format!(
                "{} {} {} {} {}\n",
                paint.paint(
                    Role::Muted,
                    &chrono::Local::now().format("%H:%M:%S").to_string()
                ),
                text("method"),
                text("path"),
                paint.paint(role, &status.to_string()),
                paint.paint(
                    Role::Muted,
                    &format!("{:.1} ms", event["ms"].as_f64().unwrap_or(0.0))
                )
            )
        }
        "server_started" => {
            let mut services = vec![tr("HTTP API", "HTTP API")];
            for (key, en, zh) in [
                ("insight", "insight", "见解"),
                ("imageAutoDownload", "image auto download", "原图自动下载"),
            ] {
                if enabled(key) {
                    services.push(tr(en, zh));
                }
            }
            let mut out = labelled(
                tr("Server started:", "服务已启动："),
                Role::Success,
                &text("url"),
                paint,
            );
            out.push_str(&field(
                tr("Running:", "运行中："),
                &services.join(tr(", ", "、")),
            ));
            if let Some(token) = event["generatedToken"].as_str() {
                out.push_str(&field(tr("Access token:", "访问令牌："), token));
                out.push_str(&paint.paint(
                    Role::Muted,
                    tr(
                        "The token is made up for this run; set http_api_token or pass --api-token to keep one.",
                        "令牌只在本次运行有效；设置 http_api_token 或传入 --api-token 可固定令牌。",
                    ),
                ));
                out.push('\n');
            }
            if let Some(url) = event["uiUrl"].as_str() {
                out.push_str(&field(tr("Web UI:", "网页："), url));
            }
            // 正在下载网页时，用单独一行进行中的说明告知
            if event["ui"] == false && event["uiDownloading"].is_null() {
                out.push_str(&paint.paint(
                    Role::Muted,
                    tr(
                        "API only, no WebUI. Pass --ui-dir with the folder of a built WebUI to serve one.",
                        "只提供 API，没有网页。用 --ui-dir 指定构建好的网页目录即可提供网页。",
                    ),
                ));
                out.push('\n');
            }
            out
        }
        "unrecognized" => labelled(
            tr("unrecognized:", "未识别："),
            Role::Warning,
            &text("message"),
            paint,
        ),
        "unrecognized_summary" => format!("{}\n", paint.paint(Role::Muted, &text("message"))),
        "webui_ready" => field(tr("Web UI:", "网页："), &text("uiUrl")),
        // 跟在以 `failed` 结尾的进行中的行后面
        "webui_unavailable" => {
            let then = if enabled("kept") {
                tr(
                    "The version already here is shown.",
                    "继续使用已有的网页版本。",
                )
            } else {
                tr("The API runs alone.", "只提供 API。")
            };
            let error = crate::locale::localize(text("error"));
            format!(
                "{}\n{then}\n",
                paint.paint(Role::Muted, &crate::render::reason_line(&error))
            )
        }
        _ => render(event, paint),
    }
}

/// 在 stderr 上报告进度的方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressMode {
    /// 不报告。
    Off,
    /// 每行一个 NDJSON 事件（`--progress`）。
    Ndjson,
    /// 单行的进度条，命令运行超过设定的延迟（默认 5 秒）后出现，只在 stderr 是终端时显示。
    Auto,
}

/// 自动进度条出现之前命令要运行的默认秒数。
const DEFAULT_BAR_DELAY_SECS: u64 = 5;

/// 自动进度条出现之前命令要运行的秒数（[`set_progress_delay`]）。
static BAR_DELAY_SECS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(DEFAULT_BAR_DELAY_SECS);

/// 设置自动进度条出现之前的延迟（`0` 表示一开始就显示）。
pub fn set_progress_delay(secs: u64) {
    BAR_DELAY_SECS.store(secs, std::sync::atomic::Ordering::Relaxed);
}

/// 解析延迟的设置：去掉首尾空白后是非负整数时为它，否则为 `None`。
pub fn parse_delay(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok()
}

/// 进度条的状态。
struct BarState {
    mode: ProgressMode,
    started: std::time::Instant,
    stage: String,
    stage_started: std::time::Instant,
    last_draw: Option<std::time::Instant>,
    last_line: String,
    /// 上一次画的行的可见宽度，更短的更新用空格补齐，不必清空整行
    last_width: usize,
    /// 当前阶段平滑后的每秒处理数
    rate: Option<f64>,
    rate_sample: Option<(std::time::Instant, usize)>,
    drawn: bool,
    is_tty: bool,
}

/// 进程内唯一的进度条状态。
fn bar_state() -> &'static std::sync::Mutex<BarState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<BarState>> = std::sync::OnceLock::new();
    STATE.get_or_init(|| {
        let now = std::time::Instant::now();
        std::sync::Mutex::new(BarState {
            mode: ProgressMode::Off,
            started: now,
            stage: String::new(),
            stage_started: now,
            last_draw: None,
            last_line: String::new(),
            last_width: 0,
            rate: None,
            rate_sample: None,
            drawn: false,
            is_tty: false,
        })
    })
}

/// 选择报告进度的方式，并开始为自动进度条计时。
pub fn set_progress_mode(mode: ProgressMode) {
    use std::io::IsTerminal;
    let mut st = bar_state().lock_or_panic();
    st.mode = mode;
    st.started = std::time::Instant::now();
    st.is_tty = std::io::stderr().is_terminal();
}

use crate::locale::tr;

/// 把秒数写成 `1h02m05s`、`2m05s` 或 `9s`。
fn format_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h{:02}m{:02}s", secs / 3600, secs % 3600 / 60, secs % 60)
    } else if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// 进度条的一行；`total == 0` 表示不知道总数（显示转圈，没有百分比）。
/// `eta_secs` 是（平滑后的）剩余时间，知道时才有。
fn render_bar(
    message: &str,
    current: usize,
    total: usize,
    elapsed_secs: u64,
    eta_secs: Option<u64>,
    width: usize,
    tick: usize,
) -> String {
    if total == 0 {
        let spin = ['|', '/', '-', '\\'][tick % 4];
        let (processed, elapsed) = (tr("processed", "已处理"), tr("elapsed", "已用时"));
        return format!(
            "{message}  {spin} {current} {processed}  {elapsed} {}",
            format_duration(elapsed_secs)
        );
    }
    let frac = (count_f64(current) / count_f64(total)).clamp(0.0, 1.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "`frac` 在 [0, 1] 内，两者都放得下"
    )]
    let (filled, percent) = (
        (frac * count_f64(width)).round() as usize,
        (frac * 100.0) as u32,
    );
    let bar: String = "█".repeat(filled) + &"░".repeat(width.saturating_sub(filled));
    let eta = match eta_secs {
        Some(e) if current < total => {
            format!("  {} {}", tr("remaining", "剩余"), format_duration(e))
        }
        _ => String::new(),
    };
    format!(
        "{message}  {bar} {percent}%  {current}/{total}  {} {}{eta}",
        tr("elapsed", "已用时"),
        format_duration(elapsed_secs)
    )
}

/// 把一行截到 `max` 个字符，不让它折行（折行后就不能原地重画）。
fn fit_line(line: &str, max: usize) -> String {
    if max == 0 || line.chars().count() <= max {
        line.to_string()
    } else {
        line.chars().take(max).collect()
    }
}

/// stderr 所在终端的列数；取不到或不超过 8 列时为 100。
fn terminal_columns() -> usize {
    terminal_size::terminal_size_of(std::io::stderr())
        .map(|(w, _)| w.0 as usize)
        .filter(|w| *w > 8)
        .unwrap_or(100)
}

/// 一次导出中同时写出的几种格式的 [`progress`]（#628）：`(format, written)`。
/// 带 `--progress` 时，事件还在 `formats` 中写明哪些已写完，供 WebUI 同时显示它们的进度。
pub fn progress_formats(formats: &[(String, bool)]) {
    const MESSAGE: &str = "writing formats";
    let total = formats.len();
    let done = formats.iter().filter(|(_, written)| *written).count();
    if !matches!(bar_state().lock_or_panic().mode, ProgressMode::Ndjson) {
        progress("formats", MESSAGE, done, total);
        return;
    }
    let lanes: Vec<_> = formats
        .iter()
        .map(|(name, written)| serde_json::json!({ "name": name, "done": written }))
        .collect();
    let event = serde_json::json!({
        "type": "progress", "stage": "formats", "message": crate::locale::localize(MESSAGE.to_string()),
        "current": done, "total": total, "percent": done * 100 / total.max(1), "formats": lanes,
    });
    let _ = eprint(&format!("{event}\n"));
}

/// 按 [`ProgressMode`] 报告 `stage` 的 `total` 步中已完成 `current` 步：带 `--progress` 时在 stderr 上输出
/// NDJSON 的 `progress` 事件，否则在命令运行超过设定的延迟后在终端上显示进度条。
pub fn progress(stage: &str, message: &str, current: usize, total: usize) {
    let message = &crate::locale::localize(message.to_string());
    let mut st = bar_state().lock_or_panic();
    match st.mode {
        ProgressMode::Off => {}
        ProgressMode::Ndjson => {
            drop(st);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "百分比不为负；`current` 超过 `total` 时 `as` 会饱和"
            )]
            let percent = if total > 0 {
                ((count_f64(current) / count_f64(total)) * 100.0) as u8
            } else {
                0
            };
            let event = serde_json::json!({ "type": "progress", "stage": stage, "message": message, "current": current, "total": total, "percent": percent });
            let _ = eprint(&format!("{event}\n"));
        }
        ProgressMode::Auto => {
            use std::io::Write;
            let now = std::time::Instant::now();
            if st.stage != stage {
                st.stage = stage.to_string();
                st.stage_started = now;
                st.rate = None;
                st.rate_sample = None;
            }
            // 平滑的速率（约 1 秒取一个样本做指数平均），让剩余时间不会跳来跳去
            match st.rate_sample {
                Some((t, c)) if now.duration_since(t).as_millis() >= 1000 && current >= c => {
                    let inst = count_f64(current - c) / now.duration_since(t).as_secs_f64();
                    st.rate = Some(st.rate.map_or(inst, |r| r * 0.8 + inst * 0.2));
                    st.rate_sample = Some((now, current));
                }
                None => st.rate_sample = Some((now, current)),
                _ => {}
            }
            if !st.is_tty
                || now.duration_since(st.started).as_secs()
                    < BAR_DELAY_SECS.load(std::sync::atomic::Ordering::Relaxed)
            {
                return;
            }
            let done = total > 0 && current >= total;
            if !done
                && st
                    .last_draw
                    .is_some_and(|t| now.duration_since(t).as_millis() < 200)
            {
                return;
            }
            let elapsed = now.duration_since(st.stage_started).as_secs();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "剩余的秒数不为负；`as` 会饱和"
            )]
            let eta = st
                .rate
                .filter(|r| *r > 0.0 && total > current)
                .map(|r| (count_f64(total - current) / r).round() as u64);
            let tick = (now.duration_since(st.started).as_millis() / 200) as usize;
            let cols = terminal_columns();
            let line = fit_line(
                &render_bar(message, current, total, elapsed, eta, 16, tick),
                cols.saturating_sub(1),
            );
            if line == st.last_line {
                return;
            }
            st.last_draw = Some(now);
            if !st.drawn {
                // 进度条单独占一行，在打开着的进行中的行下面
                crate::status::break_line();
            }
            // 一次写完：回到第 0 列原地覆盖，上一次的行更长时用空格盖住多出的部分
            let width = line.chars().count();
            let pad = st.last_width.saturating_sub(width);
            let mut out = String::with_capacity(line.len() + pad + 2);
            out.push('\r');
            out.push_str(&line);
            out.extend(std::iter::repeat_n(' ', pad));
            if pad > 0 {
                out.extend(std::iter::repeat_n('\u{8}', pad));
            }
            let mut err = std::io::stderr().lock();
            let _ = err.write_all(out.as_bytes());
            let _ = err.flush();
            st.last_width = width;
            st.last_line = line;
            st.drawn = true;
        }
    }
}

/// 擦掉自动进度条，并结束打开着的进行中的行（在输出最终结果之前调用）。
pub fn finish_progress() {
    crate::status::break_line();
    let mut st = bar_state().lock_or_panic();
    if st.drawn {
        use std::io::Write;
        // 把这一行清空一次并回到行首，让后面的输出从干净的一行开始
        let blank = " ".repeat(st.last_width);
        let mut err = std::io::stderr().lock();
        let _ = write!(err, "\r{blank}\r");
        let _ = err.flush();
        st.drawn = false;
        st.last_line.clear();
        st.last_width = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_shows_percentage_and_eta() {
        let s = render_bar("exporting images", 4056, 7800, 227, Some(208), 16, 0);
        assert!(
            s.starts_with(
                "exporting images  ████████░░░░░░░░ 52%  4056/7800  elapsed 3m47s  remaining 3m28s"
            ),
            "{s}"
        );
    }

    #[test]
    fn unknown_totals_show_a_spinner() {
        let s = render_bar("scanning", 12, 0, 65, None, 16, 1);
        assert_eq!(s, "scanning  / 12 processed  elapsed 1m05s");
        assert!(!s.contains('%'));
    }

    #[test]
    fn delay_settings_parse() {
        assert_eq!(parse_delay(" 30 "), Some(30));
        assert_eq!(parse_delay("0"), Some(0));
        assert_eq!(parse_delay("abc"), None);
        assert_eq!(parse_delay("-1"), None);
    }

    #[test]
    fn long_lines_are_cut_to_the_terminal_width() {
        assert_eq!(fit_line("abcdef", 4), "abcd");
        assert_eq!(fit_line("abc", 10), "abc");
        assert_eq!(fit_line("██████", 3).chars().count(), 3);
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(9), "9s");
        assert_eq!(format_duration(125), "2m05s");
        assert_eq!(format_duration(3725), "1h02m05s");
    }

    /// 每次写入都以 `self.0` 给出的错误失败的写入器。
    struct Failing(fn() -> std::io::Error);
    impl std::io::Write for Failing {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err((self.0)())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn output_nobody_reads_is_dropped() {
        let mut written = Vec::new();
        write_to(&mut written, "answer\n").unwrap();
        assert_eq!(written, b"answer\n");
        let broken_pipe = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        assert!(write_to(&mut Failing(broken_pipe), "answer\n").is_ok());
        #[cfg(unix)]
        assert!(write_to(
            &mut Failing(|| std::io::Error::from_raw_os_error(libc::EIO)),
            "answer\n"
        )
        .is_ok());
        let full = || std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert_eq!(
            write_to(&mut Failing(full), "answer\n").unwrap_err().kind(),
            std::io::ErrorKind::StorageFull
        );
    }

    /// `serve` 在 stderr 上给人看的几种事件：每个请求一行（时间、方法、路径、状态、用时），启动时写明地址、
    /// 运行的服务、为这次运行生成的令牌和网页的地址，网页准备好或用不了时各写一行。
    #[test]
    fn serve_events_read_as_lines_for_people() {
        let paint = Paint::plain();
        let request = human_event(
            &serde_json::json!({ "type": "request", "method": "GET", "path": "/api/chat", "status": 404, "ms": 12.34 }),
            paint,
        );
        let (time, rest) = request.split_once(' ').unwrap();
        assert!(
            time.len() == 8 && time.chars().filter(|c| *c == ':').count() == 2,
            "{request}"
        );
        assert_eq!(rest, "GET /api/chat 404 12.3 ms\n");

        let started = human_event(
            &serde_json::json!({
                "type": "server_started", "url": "http://127.0.0.1:5031", "insight": true,
                "imageAutoDownload": true, "generatedToken": "tok-123", "uiUrl": "http://127.0.0.1:5031/ui/"
            }),
            paint,
        );
        for part in [
            "Server started: http://127.0.0.1:5031",
            "HTTP API, insight, image auto download",
            "Access token:",
            "tok-123",
            "set http_api_token or pass --api-token",
            "Web UI:",
            "http://127.0.0.1:5031/ui/",
        ] {
            assert!(started.contains(part), "{part:?} in {started}");
        }
        let api_only = human_event(
            &serde_json::json!({ "type": "server_started", "url": "http://h", "ui": false }),
            paint,
        );
        assert!(api_only.contains("API only, no WebUI"), "{api_only}");
        assert!(
            !api_only.contains("insight") && !api_only.contains("Access token"),
            "{api_only}"
        );
        let downloading = human_event(
            &serde_json::json!({ "type": "server_started", "url": "http://h", "ui": false, "uiDownloading": true }),
            paint,
        );
        assert!(!downloading.contains("API only"), "{downloading}");

        let ready = human_event(
            &serde_json::json!({ "type": "webui_ready", "uiUrl": "http://h/ui/" }),
            paint,
        );
        assert!(
            ready.contains("Web UI:") && ready.contains("http://h/ui/"),
            "{ready}"
        );
        for (kept, then) in [
            (true, "The version already here is shown."),
            (false, "The API runs alone."),
        ] {
            let gone = human_event(
                &serde_json::json!({ "type": "webui_unavailable", "kept": kept, "error": "offline" }),
                paint,
            );
            assert!(
                gone.contains("offline") && gone.ends_with(&format!("{then}\n")),
                "{gone}"
            );
        }
        assert_eq!(
            human_event(
                &serde_json::json!({ "type": "auto_download_started" }),
                paint
            ),
            ""
        );
        let insight = human_event(
            &serde_json::json!({ "type": "insight", "record": { "insight": "call Bob" } }),
            paint,
        );
        assert!(
            insight.starts_with("Insight record\n") && insight.contains("call Bob"),
            "{insight}"
        );
    }

    #[test]
    fn finished_bars_have_no_eta() {
        let s = render_bar("x", 10, 10, 5, Some(3), 8, 0);
        assert!(s.contains("100%") && !s.contains("remaining"));
    }
}
