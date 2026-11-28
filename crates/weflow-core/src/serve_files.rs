//! `weflow serve` 为没有指定 `--out` 的 `?return=file` 请求写出的文件（#815）。
//!
//! 这些文件放在 `<cache>/serve-files/` 下，每个运行中的服务有自己的文件夹 `<id>/`，服务运行期间一直持有旁边
//! `<id>.lock` 的独占锁。进程无论以什么方式结束，锁都随之释放，所以服务启动时和 `cache clear --api`
//! 只删除没有运行中的服务持有的内容：同一个 `WEFLOW_HOME` 上的两个服务不会删掉对方的文件，
//! 已停止的服务的文件夹会被删除。

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

const LOCK_SUFFIX: &str = ".lock";

/// [`ServeFiles::hold`] 放弃之前最多尝试的 ID 数。只有锁文件已经存在，或者在创建和加锁之间被清理删掉时，
/// 才跳过一个 ID，两者都很少见，试几次就够了。
const HOLD_ATTEMPTS: usize = 8;

/// 运行中的服务在 `serve-files/` 下自己的文件夹，这个值存活期间一直持有，丢弃时删除。
#[derive(Debug)]
pub struct ServeFiles {
    dir: PathBuf,
    lock_path: PathBuf,
    lock: Option<File>,
}

impl ServeFiles {
    /// 在 `root` 下创建并持有这个服务自己的新文件夹。
    ///
    /// # Errors
    /// 无法创建文件夹或锁文件、无法加锁，或者试过的几个新锁文件都没能保留下来时。
    pub fn hold(root: &Path) -> io::Result<Self> {
        Self::hold_with(root, rand::random::<u64>)
    }

    /// 同 [`ServeFiles::hold`]，ID 由 `next_id` 给出。
    fn hold_with(root: &Path, mut next_id: impl FnMut() -> u64) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        for _ in 0..HOLD_ATTEMPTS {
            let id = format!("{:016x}", next_id());
            let lock_path = root.join(format!("{id}{LOCK_SUFFIX}"));
            let lock = match File::create_new(&lock_path) {
                Ok(lock) => lock,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            };
            lock.lock()?;
            // 加锁之前这个文件既没有文件夹也没人持有，清理会把它当作孤立的锁文件删掉。清理在持有锁时删除，
            // 所以这里取得锁之后，这样的删除都已结束：`lock_path` 处的文件正好在被持有时仍是这一个。
            if !is_held(&lock_path) {
                continue;
            }
            let dir = root.join(id);
            fs::create_dir_all(&dir)?;
            return Ok(Self {
                dir,
                lock_path,
                lock: Some(lock),
            });
        }
        Err(io::Error::other(format!(
            "{}: none of {HOLD_ATTEMPTS} new lock files stayed in place",
            root.display()
        )))
    }

    /// 这个服务写请求文件的地方，每个请求一个文件夹。
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for ServeFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
        drop(self.lock.take());
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// 删除 `root` 下没有运行中的服务持有的内容；返回删掉的路径，以及删不掉的内容和原因。
///
/// 即已停止的服务的文件夹和它们的锁文件，以及那里的其他内容（旧版 WeFlow 的文件夹，没有锁）。
/// 每个文件夹都在这里取得它的锁后删除，所以不会有服务正用它启动。
pub fn remove_unheld(root: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let (mut removed, mut warnings) = (Vec::new(), Vec::new());
    let Ok(entries) = fs::read_dir(root) else {
        return (removed, warnings);
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(name) = name else { continue };
        if let Some(id) = name.strip_suffix(LOCK_SUFFIX) {
            // 锁文件随它的文件夹在下面一起删除；孤立的锁文件在没人持有时删除
            if !root.join(id).exists() {
                remove_if_unheld(&path, None, &mut removed, &mut warnings);
            }
            continue;
        }
        let lock = root.join(format!("{name}{LOCK_SUFFIX}"));
        remove_if_unheld(&lock, Some(&path), &mut removed, &mut warnings);
    }
    (removed, warnings)
}

/// 除非运行中的服务持有锁 `lock`，删除 `folder`（给出时）和锁文件 `lock`；没有锁文件的文件夹不属于任何服务。
fn remove_if_unheld(
    lock: &Path,
    folder: Option<&Path>,
    removed: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
) {
    let held = match File::options().write(true).open(lock) {
        Ok(file) => match file.try_lock() {
            Ok(()) => Some(file),
            Err(TryLockError::WouldBlock) => return,
            Err(TryLockError::Error(err)) => {
                warnings.push(format!("{}: {err}", lock.display()));
                return;
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            warnings.push(format!("{}: {err}", lock.display()));
            return;
        }
    };
    if let Some(folder) = folder {
        let gone = if folder.is_dir() {
            fs::remove_dir_all(folder)
        } else {
            fs::remove_file(folder)
        };
        match gone {
            Ok(()) => removed.push(folder.to_path_buf()),
            Err(err) => {
                warnings.push(format!("{}: {err}", folder.display()));
                return;
            }
        }
    }
    if let Some(file) = held {
        // 在仍持有锁时删除，正在等这个锁的服务取得锁后就会发现文件已经不在
        match fs::remove_file(lock) {
            Ok(()) => removed.push(lock.to_path_buf()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => warnings.push(format!("{}: {err}", lock.display())),
        }
        drop(file);
    }
}

/// 现在 `lock` 处的文件是否有人持有锁。服务对自己的锁文件这样问，以判断那里的文件是否仍是它锁住的那一个：
/// 同一进程的第二个句柄同样拿不到锁（`flock` 的锁属于打开的文件描述，`LockFileEx` 的锁属于句柄）。
fn is_held(lock: &Path) -> bool {
    let Ok(file) = File::open(lock) else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(tag: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(&format!("weflow-serve-files-{tag}"))
    }

    #[test]
    fn a_server_keeps_its_folder_from_the_others() {
        let root = root("held");
        let first = ServeFiles::hold(&root).unwrap();
        fs::write(first.dir().join("kept.json"), b"{}").unwrap();
        // 被结束的服务留下的文件夹（锁已随它释放），以及旧版 WeFlow 的文件夹
        let killed = root.join("aaaaaaaaaaaaaaaa");
        fs::create_dir_all(&killed).unwrap();
        fs::write(killed.join("export.zip"), b"zip").unwrap();
        fs::write(root.join("aaaaaaaaaaaaaaaa.lock"), b"").unwrap();
        let older = root.join("0123456789abcdef");
        fs::create_dir_all(&older).unwrap();

        let second = ServeFiles::hold(&root).unwrap();
        let (removed, warnings) = remove_unheld(&root);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(first.dir().join("kept.json").exists());
        assert!(second.dir().exists());
        for gone in [&older, &killed, &root.join("aaaaaaaaaaaaaaaa.lock")] {
            assert!(!gone.exists() && removed.contains(gone), "{gone:?}");
        }

        let first_dir = first.dir().to_path_buf();
        drop(first);
        assert!(
            !first_dir.exists(),
            "a server removes its folder when it stops"
        );
        // 只剩第二个服务的文件夹和锁文件
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn a_lock_file_alone_goes_when_nobody_holds_it() {
        let root = root("stray");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("feedfacecafebeef.lock"), b"").unwrap();
        let (removed, _) = remove_unheld(&root);
        assert_eq!(removed, [root.join("feedfacecafebeef.lock")]);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    }

    #[test]
    fn a_lock_file_is_held_only_while_it_is_the_one_locked() {
        let root = root("is-held");
        fs::create_dir_all(&root).unwrap();
        let path = root.join("0000000000000001.lock");
        let lock = File::create_new(&path).unwrap();
        assert!(!is_held(&path), "nobody has locked it yet");
        lock.lock().unwrap();
        assert!(
            is_held(&path),
            "a second handle of the same process is refused the lock"
        );

        fs::remove_file(&path).unwrap();
        assert!(!is_held(&path), "the locked file was removed");
        let _other = File::create_new(&path).unwrap();
        assert!(!is_held(&path), "another file took its place");
    }

    #[test]
    fn a_server_passes_over_an_id_already_taken() {
        let root = root("taken");
        fs::create_dir_all(&root).unwrap();
        let taken = root.join("0000000000000001.lock");
        fs::write(&taken, b"").unwrap();
        let mut ids = [1, 2].into_iter();
        let held = ServeFiles::hold_with(&root, || ids.next().unwrap()).unwrap();
        assert_eq!(held.dir(), root.join("0000000000000002"));
        assert!(taken.exists());

        let err = ServeFiles::hold_with(&root, || 1).unwrap_err();
        assert!(err.to_string().contains("stayed in place"), "{err}");
    }
}
