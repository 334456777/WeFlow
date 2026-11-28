//! 停止一直运行到被要求停止的命令（`serve`、`image auto-download start`）的请求（#810）：Ctrl+C，
//! 以及服务管理器、终端和 Windows 发来的其他请求。Unix 上是 SIGTERM（`systemctl stop`、`docker stop`、`kill`）
//! 和 SIGHUP（终端关闭）；Windows 上是 Ctrl+Break、关闭控制台窗口、注销和关机。
//! 各种请求的处理方式相同，不论来的是哪一个，命令都会先清理再退出。
//!
//! Windows 上后三种请求在处理函数返回后就结束进程；tokio 的处理函数会一直等待，
//! 所以进程在命令返回时结束，或者在 Windows 不再等待时结束（关闭窗口时等 5 秒）。
//!
//! `serve` 运行的命令收不到这些请求；对于自行结束的命令（[`CANCEL_ON_STDIN`](crate::served::CANCEL_ON_STDIN)），
//! stdin 的结束就是停止的请求。

/// 命令被要求停止的方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Ctrl+C：用户中断了命令。
    Interrupt,
    /// 其他请求：像服务那样被要求结束。
    End,
}

/// 等待第一个停止的请求。无法监听的请求保持系统默认的处理。
#[cfg(unix)]
pub(crate) async fn requested() -> Stop {
    use tokio::signal::unix::{signal, SignalKind};

    async fn next(kind: SignalKind) {
        match signal(kind) {
            Ok(mut signals) => {
                signals.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    }
    // `nohup` 要求忽略终端的关闭：监听 SIGHUP 会抵消它
    let hangup = async {
        if hangup_ignored() {
            std::future::pending::<()>().await;
        } else {
            next(SignalKind::hangup()).await;
        }
    };
    tokio::select! {
        () = next(SignalKind::interrupt()) => Stop::Interrupt,
        () = next(SignalKind::terminate()) => Stop::End,
        () = hangup => Stop::End,
        () = stdin_ends() => Stop::End,
    }
}

/// 等待 stdin 结束，用于 `serve` 运行的自行结束的命令：作业被取消、请求或服务已经不在时，
/// `serve` 结束命令的 stdin（#287、#809）。其他命令永远等不到。
async fn stdin_ends() {
    if std::env::var_os(crate::served::CANCEL_ON_STDIN).is_none() {
        return std::future::pending().await;
    }
    let (ended, end) = tokio::sync::oneshot::channel();
    // 用单独的线程而不是 `spawn_blocking`：仍在等待的读取会拖住运行时的结束
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = ended.send(());
    });
    let _ = end.await;
}

/// SIGHUP 是否被忽略（`nohup` 会这样设置）。
#[cfg(unix)]
fn hangup_ignored() -> bool {
    // SAFETY: 不给新动作的 `sigaction` 只把当前的动作写进 `old`，它是有效的、自己拥有的值；
    // 全零的 `sigaction` 是这个普通 C 结构体的有效值。
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &raw mut old) == 0
            && old.sa_sigaction == libc::SIG_IGN
    }
}

/// 等待第一个停止的请求。无法监听的请求保持系统默认的处理。
#[cfg(windows)]
pub(crate) async fn requested() -> Stop {
    use tokio::signal::windows;

    macro_rules! next {
        ($listen:path) => {
            async {
                match $listen() {
                    Ok(mut events) => {
                        events.recv().await;
                    }
                    Err(_) => std::future::pending::<()>().await,
                }
            }
        };
    }
    tokio::select! {
        () = next!(windows::ctrl_c) => Stop::Interrupt,
        () = next!(windows::ctrl_break) => Stop::End,
        () = next!(windows::ctrl_close) => Stop::End,
        () = next!(windows::ctrl_logoff) => Stop::End,
        () = next!(windows::ctrl_shutdown) => Stop::End,
        () = stdin_ends() => Stop::End,
    }
}
