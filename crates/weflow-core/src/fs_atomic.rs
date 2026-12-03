//! 先写临时文件再改名替换的写入，读取的一方不会看到写了一半的文件；以及读取、修改、写回期间对文件加锁。

use std::io::Write;
use std::path::{Path, PathBuf};

/// `path` 旁边的临时文件名，在本进程内唯一。
pub(crate) fn temporary_sibling(path: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}-{n}.tmp", std::process::id()));
    PathBuf::from(name)
}

/// 先写临时文件再改名替换，把 `bytes` 写到 `path`；`path` 上已有只读的文件时照样替换。
/// 其他线程不会看到写了一半的文件（导出的媒体线程会检查另一个线程还在写的图片，#52），
/// 两个线程同时写时都留下完整的文件。
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temporary_sibling(path);
    let written = std::fs::write(&tmp, bytes).and_then(|()| put_in_place(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// 同 [`write_atomically`]，写入的是 `from` 的副本。
pub(crate) fn copy_atomically(from: &Path, path: &Path) -> std::io::Result<()> {
    let tmp = temporary_sibling(path);
    let copied = std::fs::copy(from, &tmp).and_then(|_| put_in_place(&tmp, path));
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    copied
}

/// 用写好的 `tmp` 替换 `path`，已有的文件是只读的也替换：从微信目录复制出来的文件带着原来的只读属性（#1534）。
fn put_in_place(tmp: &Path, path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    clear_read_only(path);
    rename_replacing(tmp, path)
}

/// 去掉文件 `path` 的只读属性，Windows 不允许替换只读的文件。文件不存在或者去不掉时不做什么，由之后的替换报告。
#[cfg(windows)]
fn clear_read_only(path: &Path) {
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    let mut permissions = metadata.permissions();
    if metadata.is_file() && permissions.readonly() {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "只在 Windows 编译，那里只去掉只读属性"
        )]
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

/// 同 [`write_atomically`]，用于只允许所有者读取的文件（#812）：新文件按 [`crate::private_files::open_options`]
/// 的方式创建，不论被替换的文件是什么权限，并在替换之前写到磁盘。
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = temporary_sibling(path);
    let written = (|| {
        let mut file = crate::private_files::open_options()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        rename_replacing(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// 用 `fs::rename` 替换已有的文件。在 Windows 上，其他进程（读取的一方、杀毒扫描）打开着旧文件时，
/// 替换会短暂地失败，所以在那里短时间内重试。
pub(crate) fn rename_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut attempts = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempts < 20 =>
            {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

/// 等待并取得 `<path>.lock` 的独占锁，让读取、修改、写回 `path` 的进程和线程轮流进行；返回的文件丢弃时释放。
/// `path` 所在的文件夹必须已经存在。
pub(crate) fn lock_beside(path: &Path) -> std::io::Result<std::fs::File> {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let file = crate::private_files::open_options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(name))?;
    file.lock()?;
    Ok(file)
}

#[cfg(test)]
mod tests {

    #[test]
    fn atomic_writes_replace_the_file_and_leave_no_temporary_file() {
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic");
        let path = dir.join("a.jpg");
        super::write_atomically(&path, b"first").unwrap();
        super::write_atomically(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let src = dir.join("src.bin");
        std::fs::write(&src, b"copied").unwrap();
        let copy = dir.join("b.jpg");
        super::copy_atomically(&src, &copy).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"copied");
        // 失败的写入（文件夹不存在）也不留下任何东西
        assert!(super::write_atomically(&dir.join("missing").join("c.jpg"), b"x").is_err());
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["a.jpg", "b.jpg", "src.bin"]);
    }

    #[test]
    fn a_write_that_cannot_be_renamed_into_place_leaves_nothing_behind() {
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic-rename");
        // 文件的位置上是一个文件夹：临时文件能写成，改名替换文件夹时失败
        let path = dir.join("a.wav");
        std::fs::create_dir(&path).unwrap();
        assert!(super::write_atomically(&path, b"RIFF....WAVE").is_err());
        let src = dir.join("src.mp4");
        std::fs::write(&src, b"video").unwrap();
        assert!(super::copy_atomically(&src, &path).is_err());
        assert!(path.is_dir(), "the folder is left as it was");
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["a.wav", "src.mp4"], "no temporary file is left");
    }

    /// 只读的文件照样替换：微信的文件有的是只读的，导出的副本也带着这个属性，重新写它时不能失败。
    #[test]
    fn a_read_only_file_is_replaced() {
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic-read-only");
        let read_only = |path: &std::path::Path| {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
        };
        let path = dir.join("a.mp4");
        std::fs::write(&path, b"cut off").unwrap();
        read_only(&path);
        super::write_atomically(&path, b"whole").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"whole");
        let src = dir.join("src.mp4");
        std::fs::write(&src, b"video").unwrap();
        read_only(&src);
        // 第二次替换的是第一次复制出来的只读的副本
        for _ in 0..2 {
            super::copy_atomically(&src, &path).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"video");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn a_private_write_replaces_the_file_or_leaves_it_as_it_was() {
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic-private");
        let path = dir.join("records.json");
        std::fs::write(&path, b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        super::write_private(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "the owner's only, whatever the file replaced");
        }
        // 文件的位置上是一个文件夹：改名替换失败，文件夹和原有的文件保持不变
        let folder = dir.join("a.json");
        std::fs::create_dir(&folder).unwrap();
        assert!(super::write_private(&folder, b"x").is_err());
        assert!(folder.is_dir());
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["a.json", "records.json"],
            "no temporary file is left"
        );
    }

    /// `<path>.lock` 的锁同一时间只有一个持有者：持有期间别人取不到，丢弃之后就能取到；锁文件不必事先存在。
    #[test]
    fn the_lock_beside_a_file_has_one_holder_at_a_time() {
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic-lock");
        let path = dir.join("config.json");
        let held = super::lock_beside(&path).unwrap();
        let other = std::fs::OpenOptions::new()
            .write(true)
            .open(dir.join("config.json.lock"))
            .unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(held);
        other.try_lock().unwrap();
        other.unlock().unwrap();
        let again = super::lock_beside(&path).unwrap();
        drop(again);
        assert!(!path.exists(), "only the lock file is made");
    }

    /// Windows 上，替换的目标正被别人打开着、不允许删除时，改名替换在约 200 毫秒内重试 20 次，
    /// 一直替换不了就报告拒绝访问，两个文件都保持原样；对方关掉之后就能替换。
    #[cfg(windows)]
    #[test]
    fn replacing_a_file_someone_has_open_is_tried_again_for_a_while() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = weflow_native::fixture::TestDir::new("weflow-atomic-busy");
        let to = dir.join("records.json");
        std::fs::write(&to, b"old").unwrap();
        let from = dir.join("new.tmp");
        std::fs::write(&from, b"new").unwrap();
        // 只允许别人读：别人既不能写它，也不能把它换掉
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&to)
            .unwrap();
        let started = std::time::Instant::now();
        let err = super::rename_replacing(&from, &to).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
        assert!(started.elapsed() >= std::time::Duration::from_millis(190));
        assert_eq!(std::fs::read(&to).unwrap(), b"old");
        assert!(from.exists());
        drop(held);
        super::rename_replacing(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
    }
}
