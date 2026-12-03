//! 在子进程中运行的命令：命令行、通过 stdin 交给子进程的页密钥、自行结束的命令、命令遇到的未识别项，
//! 被终止的命令留下的临时文件，以及结果的 HTTP 状态。

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use serde_json::Value;
use weflow_core::unrecognized::Unrecognized;

use crate::served::{CANCEL_ON_STDIN, KEYS_ON_STDIN};

/// 服务端的语言，写成 `WEFLOW_LANG` 的取值，传给子进程。
pub(super) fn server_lang() -> &'static str {
    match weflow_core::locale::current() {
        weflow_core::locale::Lang::Zh => "zh",
        weflow_core::locale::Lang::En => "en",
    }
}

/// 运行 `weflow <args>` 的命令：没有 stdin，捕获 stdout 和 stderr。
fn command(exe: &Path, args: &[String], lang: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .env("WEFLOW_LANG", lang)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        // 请求或作业在命令结束之前没有了，就终止命令
        .kill_on_drop(true);
    cmd
}

/// `args` 运行的命令是否必须让它自己结束、而不能终止：被终止的命令会把钩子留在微信里，
/// 这样的命令有 `key db`（#287）和 `image auto-download start`（#809）。命令运行期间 stdin 保持打开；
/// stdin 关闭时（作业被取消、请求断开或服务停止），命令先把钩子撤出微信再结束。
pub(super) fn ends_by_itself(args: &[String]) -> bool {
    let words: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    matches!(
        words.as_slice(),
        ["key", "db", ..] | ["image", "auto-download", "start", ..]
    )
}

/// 运行中的命令。丢弃时终止它（自行结束的命令除外），并删掉它被终止时来不及删的临时文件（[`LeftBehind`]）。
#[derive(Debug)]
pub(super) struct Running {
    // 写在前面，先丢弃：终止命令之后，才删它留下的文件
    pub(super) child: tokio::process::Child,
    pub(super) left: LeftBehind,
}

/// 命令没写完的临时文件：写在它的 `--out` 旁边，或者 `--out` 这个文件夹里。命令被终止时来不及自己删，由这个值在丢弃时删
/// （#1605）。
#[derive(Debug)]
pub(super) struct LeftBehind {
    process: Option<u32>,
    out: Option<PathBuf>,
}

impl LeftBehind {
    /// 命令自己成功结束了：它没有留下什么。
    pub(super) fn nothing(&mut self) {
        self.out = None;
    }
}

impl Drop for LeftBehind {
    fn drop(&mut self) {
        if let (Some(process), Some(out)) = (self.process, &self.out) {
            weflow_core::output_file::remove_unfinished(process, out);
        }
    }
}

/// 启动 [`command`]，把服务端已经派生的数据库页密钥写进它的 stdin（[`weflow_core::page_keys::export_keys`]）：
/// 打开数据库时要先派生密钥（约 0.1 秒），命令不必再做一次。密钥只经过管道，不写进文件或环境变量。
/// `out` 是命令写出的位置（`--out`），不写文件的命令没有。
pub(super) async fn spawn(
    exe: &Path,
    args: &[String],
    lang: &str,
    out: Option<PathBuf>,
) -> std::io::Result<Running> {
    let running = |child: tokio::process::Child| Running {
        left: LeftBehind {
            process: child.id(),
            out,
        },
        child,
    };
    let mut cmd = command(exe, args, lang);
    if ends_by_itself(args) {
        // 丢弃时不终止：丢弃它的 stdin 后，它把钩子撤出微信，再自己结束
        cmd.stdin(std::process::Stdio::piped())
            .env(CANCEL_ON_STDIN, "1")
            .kill_on_drop(false);
        return cmd.spawn().map(running);
    }
    let keys = weflow_core::page_keys::export_keys();
    if !keys.is_empty() {
        cmd.stdin(std::process::Stdio::piped())
            .env(KEYS_ON_STDIN, "1");
    }
    let mut running = cmd.spawn().map(running)?;
    if let Some(mut stdin) = running.child.stdin.take() {
        // 写入出错时忽略：没读密钥就结束的命令本来就不需要它们。写完后关闭管道，命令读到结尾
        let _ = tokio::io::AsyncWriteExt::write_all(&mut stdin, &keys).await;
    }
    Ok(running)
}

/// 在子进程中运行 `weflow <args>`（见 [`spawn`]），等它结束，返回它的输出。
pub(super) async fn run(
    exe: &Path,
    args: &[String],
    lang: &str,
    out: Option<PathBuf>,
) -> std::io::Result<std::process::Output> {
    let Running {
        mut child,
        mut left,
    } = spawn(exe, args, lang, out).await?;
    // `wait_with_output` 会先关闭 stdin，这会让自行结束的命令结束（见 [`spawn`]）；所以先取出 stdin，
    // 保留到命令结束，或者随请求一起丢弃
    let stdin = child.stdin.take();
    // 请求断开时，命令随这个等待一起丢弃（终止），先于 `left`
    let output = child.wait_with_output().await;
    drop(stdin);
    if output.as_ref().is_ok_and(|output| output.status.success()) {
        left.nothing();
    }
    output
}

/// `line` 是命令在 stderr 上的一行。命令登记的未识别项在它自己的进程里，结束时由一个事件带出：把它们并入服务的
/// `registry`（#1533）。
pub(super) fn take_in_unrecognized(registry: &Unrecognized, line: &str) {
    if let Some(items) = crate::unrecognized::items_of(line) {
        registry.take_in(&items);
    }
}

/// `--json` 文档对应的 HTTP 状态：先看错误码，再看退出码。
pub(super) fn status_for(doc: &Value, exit: i32) -> StatusCode {
    if exit == 0 && doc["success"] == Value::Bool(true) {
        return StatusCode::OK;
    }
    let error = &doc["error"];
    match error["code"].as_str().unwrap_or("") {
        "invalid_arguments" => StatusCode::BAD_REQUEST,
        "config_error" => StatusCode::CONFLICT,
        "native_error" => StatusCode::INTERNAL_SERVER_ERROR,
        "runtime_error" if error["details"]["failureKind"] == "not_found" => StatusCode::NOT_FOUND,
        "runtime_error" => StatusCode::INTERNAL_SERVER_ERROR,
        _ => status_for_exit(exit),
    }
}

/// 只按退出码确定的 HTTP 状态。
pub(super) fn status_for_exit(exit: i32) -> StatusCode {
    match exit {
        0 => StatusCode::OK,
        2 => StatusCode::BAD_REQUEST,
        3 => StatusCode::CONFLICT,
        // 客户端关闭了请求（nginx 的 499）
        #[expect(clippy::expect_used, reason = "499 在状态码的取值范围内")]
        130 => StatusCode::from_u16(499).expect("499 is a status code"),
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_follows_the_error_code_then_the_exit_code() {
        let fail = |code: &str, details: Value| json!({ "success": false, "error": { "code": code, "message": "m", "details": details } });
        assert_eq!(
            status_for(&json!({ "success": true, "data": 1 }), 0),
            StatusCode::OK
        );
        assert_eq!(
            status_for(&fail("invalid_arguments", Value::Null), 2),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status_for(&fail("config_error", Value::Null), 3),
            StatusCode::CONFLICT
        );
        assert_eq!(
            status_for(&fail("native_error", Value::Null), 4),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            status_for(
                &fail("runtime_error", json!({ "failureKind": "not_found" })),
                1
            ),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            status_for(&fail("runtime_error", Value::Null), 1),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            status_for(&fail("user_interrupt", Value::Null), 130).as_u16(),
            499
        );
        assert_eq!(
            status_for(&fail("something_new", Value::Null), 3),
            StatusCode::CONFLICT
        );
    }

    /// 一直运行的命令：（程序，参数）。
    fn endless() -> (PathBuf, Vec<String>) {
        let (exe, args): (_, &[&str]) = if cfg!(windows) {
            ("ping", &["-n", "60", "127.0.0.1"])
        } else {
            ("sleep", &["60"])
        };
        (exe.into(), args.iter().map(|a| (*a).to_string()).collect())
    }

    /// 命令被终止（作业取消、请求断开）时，它写 `--out` 时的临时文件随之删掉，原有的文件和别的进程的临时文件不动；
    /// 命令自己成功结束时不去找（#1605）。
    #[tokio::test]
    async fn what_a_killed_command_was_writing_is_removed() {
        let dir = weflow_native::fixture::TestDir::new("weflow-killed-command");
        let out = dir.join("chat.json");
        std::fs::write(&out, b"an earlier export").unwrap();
        let other = dir.join("chat.json.1-0.tmp");
        std::fs::write(&other, b"another process").unwrap();
        let (exe, args) = endless();
        for ended in [false, true] {
            let mut running = spawn(&exe, &args, "en", Some(out.clone())).await.unwrap();
            let process = running.child.id().unwrap();
            let unfinished = dir.join(format!("chat.json.{process}-0.tmp"));
            std::fs::write(&unfinished, b"half").unwrap();
            if ended {
                running.left.nothing();
            }
            drop(running);
            assert_eq!(unfinished.exists(), ended);
            assert_eq!(std::fs::read(&out).unwrap(), b"an earlier export");
            assert!(other.exists());
        }
    }

    /// 请求断开：等待命令的 [`run`] 被丢弃，命令终止，它写的临时文件删掉。
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dropped_request_removes_what_its_command_was_writing() {
        let dir = weflow_native::fixture::TestDir::new("weflow-dropped-request");
        let script = "echo half > \"$0/chat.json.$$-0.tmp\"; exec sleep 60";
        let args = ["-c", script, dir.to_str().unwrap()].map(String::from);
        let out = dir.join("chat.json");
        let mut waiting = Box::pin(run(Path::new("sh"), &args, "en", Some(out)));
        let written = || std::fs::read_dir(&dir).unwrap().count();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while written() == 0 && std::time::Instant::now() < deadline {
            let a_while = std::time::Duration::from_millis(20);
            assert!(tokio::time::timeout(a_while, &mut waiting).await.is_err());
        }
        assert_eq!(written(), 1);
        drop(waiting);
        assert_eq!(written(), 0);
    }

    #[test]
    fn only_the_commands_that_hook_wechat_are_let_to_end_by_themselves() {
        let line = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert!(ends_by_itself(&line("--json --progress key db --save")));
        assert!(ends_by_itself(&line("--json key db --timeout 60")));
        assert!(ends_by_itself(&line("--json image auto-download start")));
        assert!(ends_by_itself(&line(
            "--json image auto-download start --whitelist a@chatroom"
        )));
        assert!(!ends_by_itself(&line("--json key image")));
        assert!(!ends_by_itself(&line("--json chat messages db")));
        assert!(!ends_by_itself(&line("--json image auto-download status")));
        assert!(!ends_by_itself(&line("--json image decrypt x")));
    }
}
