//! macOS 上不依赖微信的取钥：`/bin/sleep` 的副本放在微信所在的位置运行，扮演微信，检查 `key processes` 列出的进程，
//! 以及 `key image-mem`、`key db` 读不了微信时的提示。
//!
//! 普通用户的 `task_for_pid` 只能取得本进程自己的 task 端口，取其他进程的总是失败，Intel 上 `key db` 用的 DTrace
//! 也只有 root 能运行，所以不需要真实的微信，也不以 root 运行。扮演微信的进程只在一个测试里启动，依次检查：
//! 同时运行的其他测试启动的进程会让 `key image-mem` 选中别的进程。`key_e2e.rs` 会设上中断 `key db` 的标记，
//! 它对整个进程有效，所以这些检查放在单独的测试程序里。
#![cfg(target_os = "macos")]
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::path::Path;
use std::process::{Child, Command, Stdio};

/// `/bin/sleep` 复制到 `path`（上级文件夹不存在时新建）后运行的进程，进程名和可执行文件的路径取自 `path`；
/// 丢弃时结束它。
struct Sleeper(Child);

impl Sleeper {
    fn copied_to(path: &Path) -> Self {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy("/bin/sleep", path).unwrap();
        let child = Command::new(path)
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self(child)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 本进程是否以 root 运行：root 能取得其他进程的 task 端口，那时读不了微信的检查不成立。
fn running_as_root() -> bool {
    // SAFETY: `geteuid` 没有前提条件，也不会失败。
    unsafe { libc::geteuid() == 0 }
}

/// 没有微信时，`key image-mem` 和 `key db` 不带 `--pid` 都说明找不到微信、要怎么办。
/// 有微信时：`key processes` 列出应用包里的主程序（排在最前）和别处名为 `WeChat` 的进程，不列出 helper 和其他程序；
/// `key image-mem` 不带 `--pid` 时读最新的主程序。普通用户运行时，`key image-mem` 和 `key db --pid` 都读不了它，
/// 提示用 `sudo` 运行，写明进程 ID 和原因。已经开着的微信也会被列出，只检查这个测试启动的进程。
#[test]
fn wechat_is_listed_and_reading_it_needs_sudo() {
    let (root, hub) = common::mock_hub("key-macos");
    let ciphertext = "00".repeat(16);
    let already = hub.key_processes().unwrap().processes;
    if already.is_empty() {
        let none = hub.key_image_mem(None, Some(&ciphertext)).unwrap_err();
        assert_eq!((none.code.as_str(), none.exit_code), ("runtime_error", 1));
        assert_eq!(
            none.message,
            "WeChat process not found\nStart WeChat and log in, or pass --pid."
        );
        let none = hub.key_db(None, 5).unwrap_err();
        assert_eq!((none.code.as_str(), none.exit_code), ("runtime_error", 1));
        assert_eq!(
            none.message,
            "WeChat process not found\nStart WeChat first, or pass --pid; `weflow key processes` lists WeChat's processes."
        );
    }

    let contents = root.join("WeChat.app/Contents");
    let main_path = contents.join("MacOS/WeChat");
    let loose_path = root.join("bin/WeChat");
    let main = Sleeper::copied_to(&main_path);
    let loose = Sleeper::copied_to(&loose_path);
    let helper =
        Sleeper::copied_to(&contents.join("Frameworks/WeChatHelper.app/Contents/MacOS/WeChat"));
    let other = Sleeper::copied_to(&root.join("bin/sleep"));
    let ours = [main.pid(), loose.pid(), helper.pid(), other.pid()];

    let listed = hub.key_processes().unwrap().processes;
    let found: Vec<_> = listed
        .iter()
        .filter(|process| ours.contains(&process.pid))
        .map(|process| {
            let path = std::fs::canonicalize(&process.path).unwrap();
            (process.pid, process.name.as_str(), path, process.main)
        })
        .collect();
    let real = |path: &Path| std::fs::canonicalize(path).unwrap();
    assert_eq!(
        found,
        [
            (main.pid(), "WeChat", real(&main_path), true),
            (loose.pid(), "WeChat", real(&loose_path), false),
        ]
    );
    if running_as_root() {
        return;
    }

    let newest = listed.iter().find(|process| process.main).unwrap().pid;
    if already.is_empty() {
        assert_eq!(newest, main.pid());
    }
    let read = hub.key_image_mem(None, Some(&ciphertext)).unwrap_err();
    assert_eq!((read.code.as_str(), read.exit_code), ("native_error", 4));
    assert_eq!(
        read.message,
        format!(
            "permission denied: cannot read WeChat's memory, pid {newest}\nRun weflow with sudo.\nReason: task_for_pid(5): (os/kern) failure"
        )
    );

    // 原因随架构不同：Apple Silicon 上附加微信时取不到它的 task 端口，
    // Intel 上 `key db` 用 DTrace 读密钥，普通用户运行时 DTrace 报告权限不足
    let reason = if cfg!(target_arch = "aarch64") {
        "attach:task_for_pid(5): (os/kern) failure"
    } else {
        "dtrace_privileges:dtrace: failed to initialize dtrace: DTrace requires additional privileges"
    };
    let hooked = hub.key_db(Some(main.pid()), 5).unwrap_err();
    assert_eq!(
        (hooked.code.as_str(), hooked.exit_code),
        ("native_error", 4)
    );
    assert_eq!(
        hooked.message,
        format!(
            "permission denied: cannot attach to WeChat, pid {}\nRun weflow with sudo, and check that macOS lets it debug other processes: System Integrity Protection and code signing decide it.\nReason: {reason}",
            main.pid()
        )
    );
}

/// 已经退出并被回收的进程，与刚退出的微信一样：`key image-mem --pid` 和 Apple Silicon 上的 `key db --pid`
/// 说明微信已经不在运行，不提示用 `sudo` 运行，以 root 运行时也一样（#1466）。
#[test]
fn a_process_that_is_gone_is_not_running() {
    let (_root, hub) = common::mock_hub("key-macos-gone");
    let mut child = Command::new("/usr/bin/true").spawn().unwrap();
    child.wait().unwrap();
    let pid = child.id();
    let gone = format!(
        "WeChat is not running: there is no process with pid {pid}\nOpen WeChat, then run the command again; `weflow key processes` lists WeChat's processes."
    );
    let read = hub
        .key_image_mem(Some(pid), Some(&"00".repeat(16)))
        .unwrap_err();
    assert_eq!(
        (read.code.as_str(), read.exit_code, read.message.as_str()),
        ("native_error", 4, gone.as_str())
    );
    let hooked = hub.key_db(Some(pid), 5).unwrap_err();
    assert_eq!(
        (hooked.code.as_str(), hooked.exit_code),
        ("native_error", 4)
    );
    // Intel 上普通用户运行时，DTrace 不论进程在不在都报告权限不足，
    // `key db --pid` 对已经退出的进程也提示用 sudo 运行，与 #1466 的规则不符：报错的文字只在 Apple Silicon 上检查
    if cfg!(target_arch = "aarch64") {
        assert_eq!(hooked.message, gone);
    }
}

/// Apple Silicon 上挂钩之前先在微信的代码里找接收密钥的位置：这个测试进程能附加，但其中没有微信的模块，
/// `key db` 说明找不到这个位置、要确认什么，并写明原因。
#[cfg(target_arch = "aarch64")]
#[test]
fn a_process_without_wechat_code_cannot_be_hooked() {
    let (_root, hub) = common::mock_hub("key-macos-unsupported");
    let err = hub.key_db(Some(std::process::id()), 5).unwrap_err();
    assert_eq!((err.code.as_str(), err.exit_code), ("native_error", 4));
    assert_eq!(
        err.message,
        "cannot find where WeChat takes its database key\nMake sure WeChat has fully started and is in front; otherwise this WeChat version is not supported yet. WeChat 4.1.7 and 4.1.8.100 are known to work.\nReason: No suitable module found: neither wechat.dylib nor a WeChat binary over 100MB"
    );
}
