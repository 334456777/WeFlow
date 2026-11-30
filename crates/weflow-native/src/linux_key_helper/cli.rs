//! 辅助程序的命令行和 JSON 输出（含退出码），用来与桌面版的可执行文件对照。

use super::{image_mem, platform, Hook};
use crate::image_key_scan::{self, MemoryScanError};

const USAGE: &str = "{\"success\":false,\"result\":\"ERROR:USAGE: helper <pid> [timeout_ms]\"}\n";
const IMAGE_MEM_USAGE: &str =
    "{\"success\":false,\"result\":\"ERROR:USAGE: helper image_mem <pid> <ciphertext>\"}\n";
const MISSING_PID: &str = "{\"success\":false,\"result\":\"ERROR:MISSING_PID\"}\n";
const MISSING_ARGS: &str = "{\"success\":false,\"result\":\"ERROR:MISSING_ARGS\"}\n";
const UNKNOWN_MODE: &str = "{\"success\":false,\"result\":\"ERROR:UNKNOWN_MODE\"}\n";

fn failure(result: &str) -> String {
    format!("{{\"success\":false,\"result\":\"{result}\"}}\n")
}

fn success_key(key: &str) -> String {
    format!("{{\"success\":true,\"key\":\"{key}\"}}\n")
}

/// 按命令行运行辅助程序（`args` 含程序名），返回它的标准输出和退出码。
pub fn run_helper(args: &[String]) -> (String, i32) {
    if args.len() < 2 {
        return (USAGE.to_string(), 1);
    }
    match args[1].as_str() {
        "db_scan" => {
            if args.len() == 2 {
                return (MISSING_PID.to_string(), 1);
            }
            let pid = args[2].parse().unwrap_or(0);
            match platform::scan(pid) {
                Ok(target) => (
                    format!("{{\"success\":true,\"target_addr\":\"{target}\"}}\n"),
                    0,
                ),
                Err(platform::ScanError::ExecutablePath) => {
                    (failure("ERROR:CANNOT_GET_EXEC_PATH"), 0)
                }
                Err(platform::ScanError::Scan(message)) => {
                    (failure(&format!("ERROR:SCAN_FAILED:{message}")), 0)
                }
                Err(platform::ScanError::BaseAddress) => (failure("ERROR:CANNOT_GET_BASE_ADDR"), 0),
            }
        }
        "db_hook" => {
            if args.len() < 4 {
                return (MISSING_ARGS.to_string(), 1);
            }
            let pid = args[2].parse().unwrap_or(0);
            let address = args[3].parse().unwrap_or(0);
            let timeout = args
                .get(4)
                .and_then(|value| value.parse::<i64>().ok())
                .filter(|value| *value > 0)
                .map_or(180_000, |value| u64::try_from(value).unwrap_or(180_000));
            match Hook::start_at(pid, address) {
                Ok(mut hook) => {
                    match hook.wait(std::time::Duration::from_millis(timeout), &mut |_| {}) {
                        Ok(key) => (success_key(&key), 0),
                        Err(message) => (failure(&format!("ERROR:HOOK_FAILED:{message}")), 0),
                    }
                }
                Err(message) => (failure(&format!("ERROR:HOOK_FAILED:{message}")), 0),
            }
        }
        "image_mem" => {
            if args.len() < 4 {
                return (IMAGE_MEM_USAGE.to_string(), 1);
            }
            let pid = args[2].parse().unwrap_or(0);
            let Some(ciphertext) = image_key_scan::parse_ciphertext(&args[3]) else {
                return (failure("ERROR:NOT_FOUND"), 0);
            };
            match image_mem(pid, &[ciphertext], &mut |_| true) {
                Ok(Some(key)) => (success_key(&image_key_scan::hex(&key)), 0),
                Ok(None) | Err(MemoryScanError::Failed(_) | MemoryScanError::NoSuchProcess(_)) => {
                    (failure("ERROR:NOT_FOUND"), 0)
                }
                Err(MemoryScanError::PermissionDenied(_)) => {
                    (failure("ERROR:PERMISSION_DENIED"), 0)
                }
            }
        }
        _ => (UNKNOWN_MODE.to_string(), 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// 一个正在运行、不是微信的进程（`sleep`），由本进程启动；丢弃时结束它。
    struct Sleeper(Child);

    impl Sleeper {
        fn spawn() -> Self {
            let child = Command::new("sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .expect("start sleep");
            Self(child)
        }

        fn pid(&self) -> String {
            self.0.id().to_string()
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// 辅助程序的各种失败输出与桌面版的相同：缺少参数时退出码为 1；进程不存在、扫描不到挂点、挂不上钩、
    /// 等不到密钥、找不到图片密钥时退出码为 0，`result` 写明原因（#796）。
    #[test]
    fn failures_print_the_desktop_helpers_json() {
        let run =
            |args: &[&str]| run_helper(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let failed = |result: &str| (failure(result), 0);
        assert_eq!(run(&["helper", "db_scan"]), (MISSING_PID.to_string(), 1));
        assert_eq!(
            run(&["helper", "db_hook", "1"]),
            (MISSING_ARGS.to_string(), 1)
        );
        assert_eq!(
            run(&["helper", "image_mem", "1"]),
            (IMAGE_MEM_USAGE.to_string(), 1)
        );
        // 没有这个进程（不是数字的 PID 按 0 处理）
        for pid in ["0", "not-a-pid"] {
            assert_eq!(
                run(&["helper", "db_scan", pid]),
                failed("ERROR:CANNOT_GET_EXEC_PATH"),
                "{pid}"
            );
        }
        assert_eq!(
            run(&["helper", "db_hook", "0", "4096"]),
            failed("ERROR:HOOK_FAILED:Failed to open task directory.")
        );
        // 不是微信的进程：可执行文件里没有 WCDB 的字符串；在任意的地址上挂钩，等到超时也没有密钥
        let mut sleeper = Sleeper::spawn();
        let pid = sleeper.pid();
        assert_eq!(
            run(&["helper", "db_scan", &pid]),
            failed("ERROR:SCAN_FAILED:String not found in .rodata.")
        );
        assert_eq!(
            run(&["helper", "db_hook", &pid, "4096", "300"]),
            failed("ERROR:HOOK_FAILED:Timeout waiting for 32-byte key")
        );
        assert!(
            matches!(sleeper.0.try_wait(), Ok(None)),
            "the process keeps running after the hook is removed"
        );
        // 图片密钥：密文不是 32 个十六进制字符、进程不存在、内存里没有能解开密文的密钥，都报告找不到
        let ciphertext = "00112233445566778899aabbccddeeff";
        assert_eq!(
            run(&["helper", "image_mem", &pid, "xyz"]),
            failed("ERROR:NOT_FOUND")
        );
        assert_eq!(
            run(&["helper", "image_mem", "0", ciphertext]),
            failed("ERROR:NOT_FOUND")
        );
        assert_eq!(
            run(&["helper", "image_mem", &pid, ciphertext]),
            failed("ERROR:NOT_FOUND")
        );
    }
}
