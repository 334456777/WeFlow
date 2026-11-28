//! `cache clear --web`（#1139）：删除存放处中的所有条目，正在运行的 `weflow serve` 或正在进行的安装还在用的除外。
//!
//! - 版本通过 [`WebStore::remove`] 在它的独占锁下删除：服务正在显示的版本（见 [`WebStore::hold`]）保留，
//!   连同它的锁文件；它是选定的版本时 `current` 也保留。
//! - 下载文件夹和写了一半的选定记录，在写它的进程可能还在运行时保留。
//! - 没有对应版本的锁文件在没人持有时删除：安装锁在这个版本的安装运行期间一直被持有。
//! - 存放处中的其他内容是旧版 WeFlow 留下的，删除。

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

use super::{download_pid, valid_version, WebStore};

/// 按名称区分的存放处中的条目。
#[derive(Debug, PartialEq, Eq)]
enum Entry {
    /// `<version>/`：保存的一个版本。
    Version(String),
    /// `.lock-<version>` 或 `.install-<version>`：版本的锁或它的安装锁。
    Lock(String),
    /// `.download-<version>-<pid>-<nonce>/` 或 `.current-<pid>`：由进程 `pid` 写入。
    Scratch(u32),
    /// `current`：选定的版本。
    Current,
    /// 其他内容。
    Other,
}

impl Entry {
    /// 名为 `name` 的条目是哪一种；`is_dir` 表示它是文件夹。
    fn of(name: &str, is_dir: bool) -> Self {
        if name == "current" {
            return Self::Current;
        }
        if is_dir && valid_version(name) {
            return Self::Version(name.to_string());
        }
        let lock = name
            .strip_prefix(".lock-")
            .or_else(|| name.strip_prefix(".install-"));
        if let Some(version) = lock.filter(|v| valid_version(v)) {
            return Self::Lock(version.to_string());
        }
        let pid = name
            .strip_prefix(".download-")
            .and_then(download_owner)
            .or_else(|| name.strip_prefix(".current-")?.parse().ok());
        pid.map_or(Self::Other, Self::Scratch)
    }
}

/// 下载文件夹名的其余部分 `<version>-<pid>-<nonce>` 中的进程号；版本本身可能含短横线。
fn download_owner(rest: &str) -> Option<u32> {
    let (head, nonce) = rest.rsplit_once('-')?;
    let (version, pid) = head.rsplit_once('-')?;
    if !valid_version(version) {
        return None;
    }
    download_pid(&format!("{pid}-{nonce}"))
}

/// 是否有人持有 `path` 处文件的锁；不存在的锁文件算没人持有。
fn is_locked(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

/// 删除一个文件或文件夹：删掉的记进 `removed`，删不掉的原因记进 `warnings`。
fn remove_entry(path: &Path, removed: &mut Vec<PathBuf>, warnings: &mut Vec<String>) {
    let gone = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match gone {
        Ok(()) => removed.push(path.to_path_buf()),
        Err(err) => warnings.push(format!("{}: {err}", path.display())),
    }
}

/// 在持有锁的同时删除 `path` 处的锁文件，这样不会有进程正在取它；有人持有的保留。
fn remove_unheld_lock(path: &Path, removed: &mut Vec<PathBuf>, warnings: &mut Vec<String>) {
    let file = match File::options().write(true).open(path) {
        Ok(file) => file,
        Err(err) => {
            warnings.push(format!("{}: {err}", path.display()));
            return;
        }
    };
    match file.try_lock() {
        Ok(()) => remove_entry(path, removed, warnings),
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(err)) => warnings.push(format!("{}: {err}", path.display())),
    }
}

impl WebStore {
    /// 存放处中的条目，按路径排序，附上每个条目的种类。
    fn entries(&self) -> Vec<(PathBuf, Entry)> {
        let Ok(read) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut entries: Vec<(PathBuf, Entry)> = read
            .flatten()
            .map(|e| {
                let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                let entry = Entry::of(&e.file_name().to_string_lossy(), is_dir);
                (e.path(), entry)
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// 正在运行的 `weflow serve` 现在是否在显示 `version`（[`WebStore::hold`]）。
    pub fn is_held(&self, version: &str) -> bool {
        valid_version(version) && is_locked(&self.lock_path(version))
    }

    /// [`WebStore::clear`] 现在会删除的内容：没有被运行中的 `weflow serve` 显示的版本，选定的版本不保留时的 `current`，
    /// 以及已结束的下载和安装留下的东西。版本的锁文件随版本一起删除，不单独列出。
    pub fn clearable(&self) -> Vec<PathBuf> {
        let stays = |version: &str| self.dir(version).is_dir() && self.is_held(version);
        self.entries()
            .into_iter()
            .filter(|(path, entry)| match entry {
                Entry::Version(version) => !self.is_held(version),
                Entry::Lock(version) => !self.dir(version).exists() && !is_locked(path),
                Entry::Scratch(pid) => !crate::process::may_be_running(*pid),
                Entry::Current => !self.chosen().is_some_and(|v| stays(&v)),
                Entry::Other => true,
            })
            .map(|(path, _)| path)
            .collect()
    }

    /// 删除 [`WebStore::clearable`] 列出的内容；返回删掉的路径，以及保留下来的内容和原因。
    /// 运行中的 `weflow serve` 正在显示的版本保留，并给出说明这一点的警告。
    pub fn clear(&self) -> (Vec<PathBuf>, Vec<String>) {
        let (mut removed, mut warnings) = (Vec::new(), Vec::new());
        // 先删版本，每个都在取得它的独占锁后删除
        for (path, entry) in self.entries() {
            let Entry::Version(version) = entry else {
                continue;
            };
            match self.remove(&version) {
                Ok(true) => removed.push(path),
                Ok(false) => {}
                Err(e) if e.code == "in_use" => warnings.push(format!(
                    "WebUI {version} is shown by a running `weflow serve`; it was kept"
                )),
                Err(e) => warnings.push(e.message.clone()),
            }
        }
        // 再删它们旁边的其他内容：这时还在的版本就是保留的版本
        for (path, entry) in self.entries() {
            match entry {
                Entry::Version(_) => {}
                Entry::Lock(version) => {
                    if !self.dir(&version).exists() {
                        remove_unheld_lock(&path, &mut removed, &mut warnings);
                    }
                }
                Entry::Scratch(pid) => {
                    if !crate::process::may_be_running(pid) {
                        remove_entry(&path, &mut removed, &mut warnings);
                    }
                }
                Entry::Current => {
                    if !self.chosen().is_some_and(|v| self.dir(&v).is_dir()) {
                        remove_entry(&path, &mut removed, &mut warnings);
                    }
                }
                Entry::Other => remove_entry(&path, &mut removed, &mut warnings),
            }
        }
        (removed, warnings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> (weflow_native::fixture::TestDir, WebStore) {
        let root = weflow_native::fixture::TestDir::new(&format!("weflow-web-clear-{tag}"));
        let store = WebStore::new(root.join("web"));
        (root, store)
    }

    fn keep(store: &WebStore, version: &str) {
        let dir = store.dir(version);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("index.html"), b"<!doctype html>").unwrap();
    }

    #[test]
    fn entries_are_told_apart_by_name() {
        assert_eq!(Entry::of("0.6.0", true), Entry::Version("0.6.0".into()));
        assert_eq!(Entry::of("0.6.0", false), Entry::Other);
        assert_eq!(Entry::of("current", false), Entry::Current);
        assert_eq!(Entry::of(".lock-0.6.0", false), Entry::Lock("0.6.0".into()));
        assert_eq!(
            Entry::of(".install-0.6.0-rc.1", false),
            Entry::Lock("0.6.0-rc.1".into())
        );
        assert_eq!(
            Entry::of(".download-0.6.0-rc.1-1234-9f0a", true),
            Entry::Scratch(1234)
        );
        assert_eq!(Entry::of(".current-42", false), Entry::Scratch(42));
        for other in [
            "notes.txt",
            ".lock-",
            ".download-0.6.0",
            ".current-x",
            "latest",
        ] {
            assert_eq!(Entry::of(other, true), Entry::Other, "{other}");
        }
    }

    #[test]
    fn the_version_a_server_shows_stays_with_its_pick() {
        let (_root, store) = store("held");
        keep(&store, "0.5.0");
        keep(&store, "0.6.0");
        store.choose("0.6.0").unwrap();
        let hold = store.hold("0.6.0").unwrap();
        // 已经不在的进程的下载、已结束的安装的锁，以及旧版 WeFlow 留下的文件
        let gone_pid = u32::MAX - 1;
        let stale = store
            .root()
            .join(format!(".download-0.7.0-{gone_pid}-9f0a"));
        fs::create_dir_all(&stale).unwrap();
        fs::write(store.root().join(".install-0.7.0"), b"").unwrap();
        fs::write(store.root().join("notes.txt"), b"x").unwrap();

        // 按名称排序
        let want = [
            stale,
            store.root().join(".install-0.7.0"),
            store.dir("0.5.0"),
            store.root().join("notes.txt"),
        ];
        assert_eq!(store.clearable(), want);

        let (mut removed, warnings) = store.clear();
        removed.sort();
        let mut want = want.to_vec();
        want.sort();
        assert_eq!(removed, want);
        assert_eq!(
            warnings,
            ["WebUI 0.6.0 is shown by a running `weflow serve`; it was kept"]
        );
        assert!(store.dir("0.6.0").join("index.html").is_file());
        assert_eq!(store.chosen().as_deref(), Some("0.6.0"));
        assert!(store.clearable().is_empty());

        // 服务停止后全部删除
        drop(hold);
        assert!(!store.is_held("0.6.0"));
        let (removed, warnings) = store.clear();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(removed.contains(&store.dir("0.6.0")), "{removed:?}");
        assert_eq!(fs::read_dir(store.root()).unwrap().count(), 0);
    }

    #[test]
    fn a_pick_of_a_version_not_kept_goes() {
        let (_root, store) = store("pick");
        store.choose("0.4.0").unwrap();
        fs::write(store.root().join(".lock-0.4.0"), b"").unwrap();
        assert_eq!(
            store.clearable(),
            [
                store.root().join(".lock-0.4.0"),
                store.root().join("current")
            ]
        );
        let (removed, warnings) = store.clear();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(removed.len(), 2, "{removed:?}");
        assert_eq!(fs::read_dir(store.root()).unwrap().count(), 0);
    }

    #[test]
    fn what_a_running_process_writes_stays() {
        let (_root, store) = store("running");
        let pid = std::process::id();
        let download = store.root().join(format!(".download-0.7.0-{pid}-9f0a"));
        fs::create_dir_all(&download).unwrap();
        fs::write(store.root().join(format!(".current-{pid}")), b"0.7.0\n").unwrap();
        let installing = store.root().join(".install-0.7.0");
        let lock = File::create(&installing).unwrap();
        lock.lock().unwrap();

        assert!(store.clearable().is_empty(), "{:?}", store.clearable());
        let (removed, warnings) = store.clear();
        assert!(
            removed.is_empty() && warnings.is_empty(),
            "{removed:?} {warnings:?}"
        );
        assert!(download.is_dir() && installing.is_file());
    }
}
