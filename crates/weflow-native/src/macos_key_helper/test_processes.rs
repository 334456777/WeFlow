//! macOS 取钥测试用的进程：不是微信的进程、已经退出的进程，以及判断本进程是否为 root。
//!
//! 普通用户的 `task_for_pid` 只能取得本进程自己的 task 端口，取其他进程的总是失败；测试据此不需要真实的微信，
//! 也不需要 root。

use std::path::Path;
use std::process::{Child, Command, Stdio};

/// 一个正在运行、不是微信的进程（`sleep`），由本进程启动；丢弃时结束它。
pub(crate) struct Sleeper(Child);

impl Sleeper {
    /// 运行 `/bin/sleep`。
    pub(crate) fn spawn() -> Self {
        Self::run(Path::new("/bin/sleep"))
    }

    /// 把 `/bin/sleep` 复制到 `path`（上级文件夹不存在时新建）再运行它：进程名和可执行文件的路径都取自 `path`，
    /// 与放在应用包里的微信一样。
    pub(crate) fn copied_to(path: &Path) -> Self {
        std::fs::create_dir_all(path.parent().expect("a file in a folder"))
            .expect("make the folder");
        std::fs::copy("/bin/sleep", path).expect("copy /bin/sleep");
        Self::run(path)
    }

    fn run(program: &Path) -> Self {
        let child = Command::new(program)
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start sleep");
        Self(child)
    }

    /// 进程 ID。
    pub(crate) fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 一个已经退出并被回收的进程的 ID，与刚退出的微信一样。
pub(crate) fn gone_pid() -> u32 {
    let mut child = Command::new("/usr/bin/true").spawn().expect("start true");
    child.wait().expect("wait for true");
    child.id()
}

/// 本进程是否以 root 运行：root 能取得其他进程的 task 端口，那时其他进程的检查不成立。
pub(crate) fn running_as_root() -> bool {
    // SAFETY: `geteuid` 没有前提条件，也不会失败。
    unsafe { libc::geteuid() == 0 }
}
