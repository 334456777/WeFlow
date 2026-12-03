//! 测试 `serve` 何时在浏览器中打开网页（只在 Unix 上）：在伪终端上运行服务，把打开浏览器的程序换成只记下地址的脚本。
//! 不在 Windows 上测：`rundll32` 先从程序所在的文件夹和系统文件夹里找，换不掉。

use std::io::Read;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use serde_json::Value;

/// 代替打开浏览器的程序（macOS 上是 `open`，Linux 上是 `xdg-open`）的脚本，它把要打开的地址逐行记进一个文件。
pub(crate) struct Opener {
    /// 放着脚本的文件夹排在最前面的 `PATH`。
    path: String,
    /// 记下地址的文件。
    log: String,
}

impl Opener {
    /// 把脚本写进 `root/bin`，打开的地址记进 `log`。
    pub(crate) fn new(root: &Path, log: PathBuf) -> Self {
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let script = bin.join(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        });
        std::fs::write(
            &script,
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> \"$WEFLOW_TEST_OPENED\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Self {
            path,
            log: log.to_str().unwrap().to_string(),
        }
    }

    /// 让服务用这个脚本打开浏览器的环境变量。
    pub(crate) fn env(&self) -> [(&str, &str); 2] {
        [
            ("PATH", self.path.as_str()),
            ("WEFLOW_TEST_OPENED", self.log.as_str()),
        ]
    }

    /// 至今打开过的地址，按打开的先后。
    pub(crate) fn opened(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
}

/// 打开一个新的伪终端：（主设备，从设备）。
pub(crate) fn open_terminal() -> (std::fs::File, OwnedFd) {
    let (mut master, mut slave) = (0, 0);
    // SAFETY: `openpty` 把新打开的主设备和从设备的描述符写进两个局部变量；名字、终端设置和窗口大小都不要，
    // 传空指针。
    let made = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(made, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: 两个描述符刚由 `openpty` 打开，只归这里所有，各交给一个值管理。
    unsafe {
        (
            std::fs::File::from_raw_fd(master),
            OwnedFd::from_raw_fd(slave),
        )
    }
}

/// 启动 `cmd`，它的 stderr 是一个新的伪终端；返回进程和它在终端上打印的 JSON 事件。
pub(crate) fn spawn_on_terminal(mut cmd: Command) -> (Child, mpsc::Receiver<Value>) {
    let (mut master, slave) = open_terminal();
    let child = cmd.stderr(Stdio::from(slave)).spawn().unwrap();
    // 这里留着的从设备的副本随命令丢弃，服务结束后读主设备才会结束
    drop(cmd);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = master.read(&mut buf) {
            if n == 0 {
                break;
            }
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
            while let Some(end) = text.find('\n') {
                let line: String = text.drain(..=end).collect();
                if let Ok(event) = serde_json::from_str::<Value>(line.trim_end()) {
                    let _ = tx.send(event);
                }
            }
        }
    });
    (child, rx)
}
