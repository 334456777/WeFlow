//! 原图自动下载（只在 Windows x64 上）：挂钩微信，让它为白名单中的会话下载原图。
//!
//! 钩子装在 `Weixin.exe` 的主进程中，每 30 秒检查一次，重启后的微信因此会被重新挂钩。
//! 挂钩失败的进程等一段时间再试，每失败一次等待时间加倍，最长 32 分钟，因为每次尝试都要读一遍整个 `Weixin.dll`；
//! 新的进程立即尝试。其他平台上服务报告 `supported: false`。
//!
//! 钩子编译进 `weflow.exe`，不需要 Visual C++ 运行库。
mod hook;
#[cfg(all(windows, target_arch = "x86_64"))]
mod shellcode;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::sync::MutexExt;

pub use hook::supported;

/// 轮询线程检查微信是否已挂钩的间隔。
const POLL_INTERVAL: Duration = Duration::from_secs(30);
/// 轮询线程重试挂钩失败的进程之前最长的等待时间。
const MAX_RETRY_DELAY: Duration = Duration::from_secs(32 * 60);

/// [`ImageAutoDownload`] 的各个克隆共享的状态。
#[derive(Default)]
struct Inner {
    hook: Option<hook::Hook>,
    pid: Option<u32>,
    whitelist: Vec<String>,
    poll_stop: Option<Arc<AtomicBool>>,
    failure: Option<Failure>,
}

/// 最近一次挂钩微信进程失败的记录，以及轮询线程何时可以再试这个进程。
#[derive(Debug)]
struct Failure {
    pid: u32,
    error: String,
    attempts: u32,
    retry_at: Instant,
}

impl Failure {
    /// 在 `now` 挂钩 `pid` 失败的记录，失败次数接着同一个进程之前的失败计数。
    fn after(previous: Option<&Failure>, pid: u32, error: String, now: Instant) -> Self {
        let attempts = previous
            .filter(|f| f.pid == pid)
            .map_or(0, |f| f.attempts)
            .saturating_add(1);
        Self {
            pid,
            error,
            attempts,
            retry_at: now + retry_delay(attempts),
        }
    }

    /// 在 `now` 时轮询线程是否暂不处理 `pid`。
    fn holds(&self, pid: u32, now: Instant) -> bool {
        self.pid == pid && now < self.retry_at
    }
}

/// 同一个进程第 `attempts` 次失败后的等待时间：[`POLL_INTERVAL`]，之前每失败一次加倍，
/// 最长为 [`MAX_RETRY_DELAY`]。
fn retry_delay(attempts: u32) -> Duration {
    let doublings = attempts.saturating_sub(1);
    POLL_INTERVAL
        .saturating_mul(1u32.checked_shl(doublings).unwrap_or(u32::MAX))
        .min(MAX_RETRY_DELAY)
}

/// 原图自动下载的钩子及其状态，所有克隆共享同一份。
#[derive(Clone, Default)]
pub struct ImageAutoDownload {
    inner: Arc<Mutex<Inner>>,
}

/// 只显示名称：状态是挂钩的进程及其句柄。
impl std::fmt::Debug for ImageAutoDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageAutoDownload").finish_non_exhaustive()
    }
}

/// 从 `Weixin.exe` 进程的 `(pid, 命令行)` 中找出微信的主进程：在命令行含 `weixin.exe`（不分大小写）的进程中，
/// 取命令行最短的一个；其他进程的命令行带有 `--type=…` 等参数。
#[cfg(any(windows, test))]
fn pick_main_pid(processes: &[(u32, String)]) -> Option<u32> {
    processes
        .iter()
        .filter(|(_, line)| line.to_lowercase().contains("weixin.exe"))
        .min_by_key(|(_, line)| line.len())
        .map(|(pid, _)| *pid)
}

/// 微信主进程（[`pick_main_pid`]）的 PID；微信没有运行时为 `None`。
#[cfg(windows)]
fn find_main_wechat_pid() -> Option<u32> {
    // 读不到命令行的进程（当前用户可能无权打开）不算在内
    let lines: Vec<(u32, String)> = crate::process::processes()
        .iter()
        .filter(|p| p.image.eq_ignore_ascii_case("Weixin.exe"))
        .filter_map(|p| Some((p.pid, crate::process::command_line(p.pid)?)))
        .collect();
    let main = pick_main_pid(&lines);
    tracing::debug!(?main, "main WeChat process");
    main
}

/// 其他平台上不查找微信，总是 `None`。
#[cfg(not(windows))]
fn find_main_wechat_pid() -> Option<u32> {
    None
}

/// 按 shellcode 要求的格式写出白名单：UTF-8 的名称以 NUL 分隔，以两个 NUL 结尾；白名单为空时为 `None`。
fn whitelist_buffer(whitelist: &[String]) -> Option<Vec<u8>> {
    if whitelist.is_empty() {
        return None;
    }
    let mut buf = whitelist.join("\0").into_bytes();
    buf.extend_from_slice(&[0, 0]);
    Some(buf)
}

impl ImageAutoDownload {
    /// 还没有挂钩的服务。
    pub fn new() -> Self {
        Self::default()
    }

    /// 微信在运行且还没有挂钩时挂钩；微信没有运行时卸下旧的钩子并清除状态。
    ///
    /// `manual_start` 为 `false`（轮询线程）时，最近失败过、还在等待中的进程直接返回上次的错误；
    /// 为 `true`（[`Self::start`]）时立即重试，失败时停止轮询线程。
    fn check_and_hook(&self, manual_start: bool) -> Result<(), String> {
        self.check_and_hook_with(manual_start, find_main_wechat_pid(), hook::Hook::install)
    }

    /// [`Self::check_and_hook`]：微信的主进程为 `pid`（没有运行时为 `None`），用 `install` 挂钩
    /// （测试用不碰微信的函数代替）。
    fn check_and_hook_with(
        &self,
        manual_start: bool,
        pid: Option<u32>,
        install: impl FnOnce(u32, &[u8]) -> Result<hook::Hook, String>,
    ) -> Result<(), String> {
        let mut inner = self.inner.lock_or_panic();
        let Some(pid) = pid else {
            if let Some(hook) = inner.hook.take() {
                hook.uninstall();
            }
            inner.pid = None;
            inner.failure = None;
            return Ok(());
        };
        if inner.hook.is_some() && inner.pid == Some(pid) {
            return Ok(());
        }
        if !manual_start {
            if let Some(failure) = inner
                .failure
                .as_ref()
                .filter(|f| f.holds(pid, Instant::now()))
            {
                return Err(failure.error.clone());
            }
        }
        if let Some(hook) = inner.hook.take() {
            hook.uninstall();
        }
        inner.pid = None;
        let whitelist = whitelist_buffer(&inner.whitelist);
        match install(pid, whitelist.as_deref().unwrap_or(&[])) {
            Ok(hook) => {
                inner.hook = Some(hook);
                inner.pid = Some(pid);
                inner.failure = None;
                Ok(())
            }
            Err(err) => {
                let error = if err.is_empty() {
                    "hook failed".to_string()
                } else {
                    err
                };
                let failure = Failure::after(inner.failure.as_ref(), pid, error, Instant::now());
                tracing::warn!(
                    pid,
                    attempts = failure.attempts,
                    error = %failure.error,
                    retry_in = ?retry_delay(failure.attempts),
                    "could not hook WeChat for image auto-download"
                );
                let answer = Err(failure.error.clone());
                inner.failure = Some(failure);
                if manual_start {
                    if let Some(stop) = inner.poll_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                answer
            }
        }
    }

    /// 微信在运行时立即挂钩，之后每 30 秒检查一次，微信重新启动后再次挂钩；立即挂钩失败时停止检查。
    ///
    /// # Errors
    /// 返回微信无法挂钩的原因，或者这台电脑不支持原图自动下载。
    pub fn start(&self, whitelist: Vec<String>) -> Result<(), String> {
        if !supported() {
            return Err("image auto download is only supported on Windows x64".into());
        }
        {
            let mut inner = self.inner.lock_or_panic();
            if let Some(hook) = inner.hook.take() {
                hook.uninstall();
            }
            inner.pid = None;
            inner.whitelist = whitelist;
            inner.failure = None;
            if inner.poll_stop.is_none() {
                let stop = Arc::new(AtomicBool::new(false));
                inner.poll_stop = Some(stop.clone());
                let me = self.clone();
                std::thread::spawn(move || loop {
                    for _ in 0..POLL_INTERVAL.as_millis() / 100 {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    // 失败记入日志并保留，等待时间过后再试
                    let _ = me.check_and_hook(false);
                });
            }
        }
        self.check_and_hook(true)
    }

    /// 卸下钩子，不再查找微信。
    pub fn stop(&self) {
        let mut inner = self.inner.lock_or_panic();
        if let Some(stop) = inner.poll_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(hook) = inner.hook.take() {
            hook.uninstall();
        }
        inner.pid = None;
        inner.failure = None;
    }

    /// 钩子是否装在微信中、装在哪个进程中，以及这台电脑是否支持：`{"isHooked", "pid", "supported"}`。
    pub fn status(&self) -> Value {
        let inner = self.inner.lock_or_panic();
        json!({ "isHooked": inner.hook.is_some(), "pid": inner.pid, "supported": supported() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_process_is_the_shortest_weixin_command_line() {
        let procs = |list: &[(u32, &str)]| -> Vec<(u32, String)> {
            list.iter()
                .map(|(pid, line)| (*pid, line.to_string()))
                .collect()
        };
        let wechat = procs(&[
            (
                11,
                "\"C:\\WeChat\\Weixin.exe\" --type=renderer --lang=en-US",
            ),
            (7, "\"C:\\WeChat\\Weixin.exe\""),
            (9, "\"C:\\WeChat\\Weixin.exe\" --type=gpu-process"),
        ]);
        assert_eq!(pick_main_pid(&wechat), Some(7));
        assert_eq!(pick_main_pid(&procs(&[(3, "weixin.exe")])), Some(3));
        assert_eq!(
            pick_main_pid(&procs(&[(4, "C:\\WECHAT\\WEIXIN.EXE")])),
            Some(4),
            "case"
        );
        assert_eq!(pick_main_pid(&[]), None);
        assert_eq!(pick_main_pid(&procs(&[(1, "other.exe")])), None);
        // 长度相同时取列在前面的
        assert_eq!(
            pick_main_pid(&procs(&[(5, "weixin.exe"), (6, "Weixin.exe")])),
            Some(5)
        );
    }

    #[test]
    fn a_process_that_could_not_be_hooked_waits_longer_after_each_failure() {
        assert_eq!(retry_delay(1), POLL_INTERVAL);
        assert_eq!(retry_delay(2), POLL_INTERVAL * 2);
        assert_eq!(retry_delay(3), POLL_INTERVAL * 4);
        assert_eq!(retry_delay(7), MAX_RETRY_DELAY);
        assert_eq!(retry_delay(u32::MAX), MAX_RETRY_DELAY);
        let now = Instant::now();
        let first = Failure::after(None, 7, "Target function not found".into(), now);
        assert_eq!(first.attempts, 1);
        assert!(first.holds(7, now));
        assert!(!first.holds(8, now), "a new process is tried at once");
        assert!(!first.holds(7, now + POLL_INTERVAL));
        let second = Failure::after(Some(&first), 7, "again".into(), now + POLL_INTERVAL);
        assert_eq!(second.attempts, 2);
        assert!(second.holds(7, now + POLL_INTERVAL * 2));
        assert!(!second.holds(7, now + POLL_INTERVAL * 3));
        let other = Failure::after(Some(&second), 9, "other".into(), now);
        assert_eq!(other.attempts, 1, "failures are counted per process");
    }

    #[test]
    fn whitelist_is_nul_separated_and_double_nul_terminated() {
        assert_eq!(whitelist_buffer(&[]), None);
        assert_eq!(
            whitelist_buffer(&["a".into(), "b".into()]),
            Some(b"a\0b\0\0".to_vec())
        );
    }

    /// 挂钩失败的进程等过一段时间才重试：在此之前轮询直接给出上次的原因，换了进程才立即尝试；
    /// 手动启动立即重试，失败时停止轮询；微信退出后清除失败的记录。
    #[test]
    fn a_process_that_could_not_be_hooked_is_not_tried_again_until_its_wait_ends() {
        let svc = ImageAutoDownload::new();
        let stop = Arc::new(AtomicBool::new(false));
        svc.inner.lock_or_panic().poll_stop = Some(stop.clone());
        let tries = std::cell::Cell::new(0u32);
        let fails = |_: u32, _: &[u8]| -> Result<hook::Hook, String> {
            tries.set(tries.get() + 1);
            Err(String::new())
        };
        let waits = |_: u32, _: &[u8]| -> Result<hook::Hook, String> {
            panic!("the poll does not try a process that is waiting")
        };
        let hook_failed = Err("hook failed".to_string());

        assert_eq!(svc.check_and_hook_with(false, Some(7), fails), hook_failed);
        assert_eq!(svc.check_and_hook_with(false, Some(7), waits), hook_failed);
        assert_eq!(svc.check_and_hook_with(false, Some(8), fails), hook_failed);
        assert_eq!(tries.get(), 2, "a new process is tried at once");
        assert!(!stop.load(Ordering::Relaxed));

        assert_eq!(svc.check_and_hook_with(true, Some(8), fails), hook_failed);
        assert_eq!(tries.get(), 3, "a manual start tries again at once");
        assert!(stop.load(Ordering::Relaxed), "the poll stops");
        {
            let inner = svc.inner.lock_or_panic();
            assert!(inner.poll_stop.is_none());
            let failure = inner.failure.as_ref().unwrap();
            assert_eq!((failure.pid, failure.attempts), (8, 2));
        }

        assert_eq!(svc.check_and_hook_with(false, None, waits), Ok(()));
        assert!(svc.inner.lock_or_panic().failure.is_none(), "WeChat quit");
        assert_eq!(svc.status()["isHooked"], false);
    }

    #[test]
    fn unsupported_platforms_report_so() {
        let svc = ImageAutoDownload::new();
        if !supported() {
            assert!(svc.start(vec![]).is_err());
        }
        assert_eq!(svc.status()["isHooked"], false);
        svc.stop();
        assert_eq!(svc.status()["isHooked"], false);
    }
}
