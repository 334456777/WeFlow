//! x86_64：用 DTrace 从微信对 CommonCrypto 的 `CCKeyDerivationPBKDF` 的调用中读出数据库密钥。
//!
//! DTrace 在内核中运行探针，从微信的内存中复制密钥；它既不让微信停下，也不修改微信，所以不会像 `thread_set_state`
//! 或改写代码那样触发强化运行时的拦截。调用方用 `sudo` 运行 `key db`，这是 DTrace 所需要的；
//! 用户态探针还要求关闭系统完整性保护（SIP）。
//!
//! 探针只取口令为 32 字节、`rounds` 参数等于 SQLCipher 的 KDF 轮数的那一次调用，即对原始数据库密钥的派生。
//! 同一个函数还会用 2 轮派生 HMAC 密钥，那一次不能当作原始密钥。

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const DTRACE: &str = "/usr/sbin/dtrace";
const KEY_PREFIX: &str = "WEFLOWKEY:";
const KEY_LEN: usize = 32;

/// 监视微信、等待数据库密钥调用的 DTrace 进程。
#[derive(Debug)]
pub struct DTraceHook {
    child: Child,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
}

impl DTraceHook {
    /// 在 `pid` 上启动 DTrace。DTrace 不存在或拒绝探针时，在调用方提示用户登录之前就失败。
    ///
    /// # Errors
    ///
    /// DTrace 启动失败或无法查询它的状态时返回 `dtrace_start_failed:…`、`dtrace_wait_failed:…`。
    /// DTrace 很快退出时按原因返回：权限不足为 `dtrace_privileges:…`，探针与这个微信不匹配为 `dtrace_probe:…`，
    /// 其他为 `dtrace_exited:…`；进程 `pid` 已经不存在时，不论哪种原因都在前面加上 `no_such_process:`。
    pub fn start(pid: u32) -> Result<Self, String> {
        let mut child = Command::new(DTRACE)
            .arg("-q")
            .arg("-p")
            .arg(pid.to_string())
            .arg("-n")
            .arg(probe())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("dtrace_start_failed:{error}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut hook = Self {
            child,
            stdout,
            stderr,
        };
        // 给 DTrace 编译探针的时间；出错时（权限不足、找不到匹配的符号）进程会立即结束。
        thread::sleep(Duration::from_millis(300));
        if let Some(status) = hook
            .child
            .try_wait()
            .map_err(|error| format!("dtrace_wait_failed:{error}"))?
        {
            let failure = hook.failure(status);
            return Err(super::attach::attach_error(
                failure,
                super::attach::process_exists(pid),
            ));
        }
        Ok(hook)
    }

    /// 等待密钥，通过 `on_tick` 报告剩余的秒数。
    ///
    /// # Errors
    ///
    /// 被中断时返回 `interrupted by user`，超时返回 `HOOK_TIMEOUT:no_breakpoint_hit`；
    /// DTrace 退出却没有输出密钥时，按 `classify_failure` 的规则返回原因。
    pub fn wait(
        &mut self,
        timeout: Duration,
        on_tick: &mut dyn FnMut(u64),
    ) -> Result<String, String> {
        let started = Instant::now();
        let mut last_tick = u64::MAX;
        loop {
            if super::interrupt::interrupted() {
                self.kill();
                return Err("interrupted by user".into());
            }
            let left = timeout.saturating_sub(started.elapsed()).as_secs();
            if left != last_tick {
                last_tick = left;
                on_tick(left);
            }
            if started.elapsed() >= timeout {
                self.kill();
                return Err("HOOK_TIMEOUT:no_breakpoint_hit".into());
            }
            match self
                .child
                .try_wait()
                .map_err(|error| format!("dtrace_wait_failed:{error}"))?
            {
                Some(status) => {
                    let output = self.read_stdout();
                    let error = self.read_stderr();
                    return match parse_key(&output) {
                        Some(key) => Ok(key),
                        None => Err(classify_failure(status, &error)),
                    };
                }
                None => thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    fn read_stdout(&mut self) -> String {
        read_to_string(self.stdout.take())
    }

    fn read_stderr(&mut self) -> String {
        read_to_string(self.stderr.take())
    }

    fn failure(&mut self, status: std::process::ExitStatus) -> String {
        self.kill();
        let error = self.read_stderr();
        classify_failure(status, &error)
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for DTraceHook {
    fn drop(&mut self) {
        self.kill();
    }
}

fn read_to_string<R: Read>(reader: Option<R>) -> String {
    let Some(mut reader) = reader else {
        return String::new();
    };
    let mut text = String::new();
    let _ = reader.read_to_string(&mut text);
    text
}

/// 从 `WEFLOWKEY:<64 hex digits>` 这一行取出密钥；没有这一行时为 `None`。
fn parse_key(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let hex = line.strip_prefix(KEY_PREFIX)?.trim();
        (hex.len() == KEY_LEN * 2 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| hex.to_ascii_lowercase())
    })
}

/// 把 DTrace 的失败归为调用方需要区分的原因：权限不足、探针与这个微信不匹配，或者其他。
fn classify_failure(status: std::process::ExitStatus, error: &str) -> String {
    let message = error.trim();
    if message.contains("requires additional privileges")
        || message.contains("not permitted")
        || message.contains("could not enable tracing")
        || message.contains("operation not permitted")
    {
        format!("dtrace_privileges:{message}")
    } else if message.contains("invalid probe")
        || message.contains("no probes matched")
        || message.contains("matched 0 probes")
        || message.contains("failed to resolve")
    {
        format!("dtrace_probe:{message}")
    } else if message.is_empty() {
        format!("dtrace_exited:{status}")
    } else {
        format!("dtrace_exited:{status}:{message}")
    }
}

/// D 程序：在对原始密钥的那次调用上复制 `arg1` 处的 32 字节并打印出来。
fn probe() -> String {
    let format = "%02x".repeat(KEY_LEN);
    let arguments = (0..KEY_LEN)
        .map(|index| format!("self->key[{index}]"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "pid$target::CCKeyDerivationPBKDF:entry\n\
         /arg2 == {key_len} && arg6 == {kdf_iter}/\n\
         {{\n\
             self->key = (uint8_t *)copyin(arg1, {key_len});\n\
             printf(\"{KEY_PREFIX}{format}\\n\", {arguments});\n\
             exit(0);\n\
         }}\n",
        key_len = KEY_LEN,
        kdf_iter = crate::sqlcipher::KDF_ITER,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_key_line() {
        let key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        assert_eq!(
            parse_key(&format!("noise\n{KEY_PREFIX}{key}\n")),
            Some(key.to_string())
        );
        assert_eq!(parse_key(&format!("{KEY_PREFIX}{key}00")), None);
        assert_eq!(parse_key(&format!("{KEY_PREFIX}{}", "z".repeat(64))), None);
        assert_eq!(parse_key("dtrace: no probes matched"), None);
    }

    #[test]
    fn the_probe_takes_only_the_raw_key_call() {
        let probe = probe();
        assert!(probe.contains("arg2 == 32"));
        assert!(probe.contains("arg6 == 256000"));
        assert!(probe.contains("copyin(arg1, 32)"));
        assert!(probe.contains(KEY_PREFIX));
        assert!(probe.contains("exit(0)"));
    }

    #[test]
    fn tells_missing_privileges_and_unknown_probes_apart() {
        let status = |code| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                std::process::ExitStatus::from_raw(code)
            }
            #[cfg(not(unix))]
            {
                let _ = code;
                unreachable!()
            }
        };
        assert!(classify_failure(
            status(1),
            "dtrace: failed to initialize dtrace: DTrace requires additional privileges"
        )
        .starts_with("dtrace_privileges:"));
        assert!(
            classify_failure(status(1), "dtrace: no probes matched").starts_with("dtrace_probe:")
        );
        assert!(classify_failure(status(1), "something else").starts_with("dtrace_exited:"));
    }

    /// `wait` 在 DTrace 退出后读它的输出：有密钥的一行时得到密钥，没有时按 stderr 说明原因；
    /// 到了时限还没退出时结束它，报告超时。这里用 `sh` 扮演 DTrace，不需要 root。
    #[test]
    fn waits_for_dtrace_to_exit_or_time_out() {
        let wait = |script: &str, timeout: Duration| {
            let mut child = Command::new("/bin/sh")
                .args(["-c", script])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("start sh");
            let mut hook = DTraceHook {
                stdout: child.stdout.take(),
                stderr: child.stderr.take(),
                child,
            };
            let result = hook.wait(timeout, &mut |_| {});
            // 返回时 DTrace 已经结束：超时的时候由 `wait` 结束它
            assert!(hook.child.try_wait().expect("check sh").is_some());
            result
        };
        let long = Duration::from_secs(10);
        let key = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        assert_eq!(
            wait(&format!("echo noise; echo {KEY_PREFIX}{key}"), long),
            Ok(key.to_string())
        );
        assert_eq!(
            wait(
                "echo 'dtrace: failed to initialize dtrace: DTrace requires additional privileges' >&2; exit 1",
                long
            ),
            Err("dtrace_privileges:dtrace: failed to initialize dtrace: DTrace requires additional privileges".to_string())
        );
        assert_eq!(
            wait("echo noise", long),
            Err("dtrace_exited:exit status: 0".to_string())
        );
        assert_eq!(
            wait("exec /bin/sleep 60", Duration::from_millis(300)),
            Err("HOOK_TIMEOUT:no_breakpoint_hit".to_string())
        );
    }

    /// 已经退出的进程上 DTrace 启动失败时，不论原因（普通用户运行时是权限不足）都说明进程不存在（#1488）；
    /// 还在运行的进程上失败时不这样说明。
    #[test]
    fn a_process_that_is_gone_is_told_apart_from_missing_privileges() {
        use crate::macos_key_helper::attach::is_no_such_process;
        use crate::macos_key_helper::test_processes::{gone_pid, Sleeper};

        let gone = DTraceHook::start(gone_pid()).expect_err("没有这个进程");
        assert!(is_no_such_process(&gone), "{gone}");
        let sleeper = Sleeper::spawn();
        if let Err(error) = DTraceHook::start(sleeper.pid()) {
            assert!(!is_no_such_process(&error), "{error}");
        }
    }

    // CommonCrypto 的 PBKDF2（`<CommonCrypto/CommonKeyDerivation.h>`），由 libSystem 导出；
    // 微信派生数据库密钥时调用的就是它。
    extern "C" {
        fn CCKeyDerivationPBKDF(
            algorithm: u32,
            password: *const u8,
            password_len: usize,
            salt: *const u8,
            salt_len: usize,
            prf: u32,
            rounds: u32,
            derived_key: *mut u8,
            derived_key_len: usize,
        ) -> i32;
    }

    /// `kCCPBKDF2`
    const PBKDF2: u32 = 2;
    /// `kCCPRFHmacAlgSHA512`：SQLCipher 4 的 KDF 用的伪随机函数
    const HMAC_SHA512: u32 = 5;
    /// 替身进程当作原始密钥派生的口令，DTrace 应当读到的就是它
    const RAW_KEY: [u8; KEY_LEN] = *b"WeFlow DTrace test raw key 32 B!";

    /// 用 `password` 调用一次 `CCKeyDerivationPBKDF`，迭代 `rounds` 轮。
    fn derive(password: &[u8], rounds: u32) {
        let salt = [0x5a_u8; 16];
        let mut derived = [0_u8; KEY_LEN];
        // SAFETY: 口令、盐和输出的指针与长度都取自上面的切片和数组，输出的数组可写。
        let status = unsafe {
            CCKeyDerivationPBKDF(
                PBKDF2,
                password.as_ptr(),
                password.len(),
                salt.as_ptr(),
                salt.len(),
                HMAC_SHA512,
                rounds,
                derived.as_mut_ptr(),
                derived.len(),
            )
        };
        assert_eq!(status, 0, "CCKeyDerivationPBKDF 失败");
    }

    // 代替微信的进程：反复按微信的方式调用 `CCKeyDerivationPBKDF`。每一轮先做两次探针应当跳过的调用，即 2 轮的
    // HMAC 密钥派生和口令不是 32 字节的派生，再做一次对原始密钥的派生。
    // 由下面读取密钥的测试启动，平常运行测试时不会执行它。
    #[test]
    #[ignore = "代替微信调用 CCKeyDerivationPBKDF 的进程，由读取密钥的测试启动"]
    fn pbkdf_caller() {
        use std::io::Write;

        println!("CALLER");
        std::io::stdout().flush().unwrap();
        // 启动它的测试中途失败时，也只运行两分钟
        let until = Instant::now() + Duration::from_secs(120);
        while Instant::now() < until {
            derive(&[0x11; KEY_LEN], 2);
            derive(&[0x22; 16], crate::sqlcipher::KDF_ITER);
            derive(&RAW_KEY, crate::sqlcipher::KDF_ITER);
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// 替身进程，丢弃时结束它。
    struct Caller(Child);

    impl Drop for Caller {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// DTrace 从真实的 `CCKeyDerivationPBKDF` 调用里读出原始密钥，跳过 HMAC 密钥和长度不对的口令（#1489）。
    /// 要以 root 在关闭了 SIP 的 Intel Mac 上运行：CI 的 macos-15-intel 任务用 sudo 只运行这一个测试。
    #[test]
    #[ignore = "要以 root 运行，并且 SIP 是关闭的"]
    fn reads_the_raw_key_from_a_real_pbkdf_call() {
        use std::io::{BufRead, BufReader};

        assert!(
            crate::macos_key_helper::test_processes::running_as_root(),
            "要以 root 运行"
        );
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "macos_key_helper::dtrace::tests::pbkdf_caller",
                "--ignored",
                "--nocapture",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let caller = Caller(child);
        // 等替身进程开始调用之前的那一行，再让 DTrace 附加到它
        let mut lines = BufReader::new(stdout).lines();
        assert!(
            lines.any(|line| line.unwrap().starts_with("CALLER")),
            "替身进程没有启动"
        );
        let mut hook = DTraceHook::start(caller.0.id()).unwrap();
        let key = hook.wait(Duration::from_secs(60), &mut |_| {}).unwrap();
        let expected: String = RAW_KEY.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(key, expected);
    }
}
