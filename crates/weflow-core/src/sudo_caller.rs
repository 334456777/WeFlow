//! 用 `sudo` 运行 `weflow`（#855）：配置和缓存仍属于运行 `sudo` 的用户。
//!
//! 在 Linux 和 macOS 上读微信的内存需要 root，但配置和缓存属于运行 `sudo` 的用户，而不是 root。
//! 有效用户为 root 且 `SUDO_UID` 不为 0 时，主文件夹和默认的配置文件夹取那个用户的，
//! 以用户数据库（passwd）中写的为准（`sudo` 把 `HOME` 指向 root 的主目录）。
//! root 在 WeFlow 主文件夹中新建或替换的内容在命令结束时交还那个用户，让他不用 `sudo` 也能读写。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::sync::MutexExt;

/// 运行 `sudo weflow …` 的用户。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// 用户 ID（`SUDO_UID`）。
    pub uid: u32,
    /// 组 ID（`SUDO_GID`）。
    pub gid: u32,
    /// 用户的主目录。
    pub home: PathBuf,
}

/// 用 `sudo` 运行本进程的用户；不是在 `sudo` 下以 root 运行时为 `None`（Windows 上总是 `None`）。
pub fn caller() -> Option<&'static Caller> {
    static CALLER: OnceLock<Option<Caller>> = OnceLock::new();
    CALLER.get_or_init(find_caller).as_ref()
}

/// 本进程为之运行的用户的主目录：在 `sudo` 下为调用者的，否则为当前用户的。
pub fn home_dir() -> Option<PathBuf> {
    caller()
        .map(|caller| caller.home.clone())
        .or_else(dirs::home_dir)
}

/// 本进程为之运行的用户存放配置文件的文件夹，与 [`dirs::config_dir`] 为那个用户给出的相同。
///
/// 在 `sudo` 下，macOS 上为调用者主目录中的 `Library/Application Support`，
/// 其他平台为 `.config`；`sudo` 会清除 `XDG_CONFIG_HOME`，所以不知道调用者的这项设置。
pub fn config_dir() -> Option<PathBuf> {
    match caller() {
        Some(caller) if cfg!(target_os = "macos") => {
            Some(caller.home.join("Library/Application Support"))
        }
        Some(caller) => Some(caller.home.join(".config")),
        None => dirs::config_dir(),
    }
}

/// [`adopt`] 处理过的文件夹，每个附上一个文件夹：[`hand_back`] 把其中属于 root 的条目交给调用者；
/// 不属于调用者的为 `None`。
static ADOPTED: Mutex<Vec<(PathBuf, Option<PathBuf>)>> = Mutex::new(Vec::new());

/// 标记 WeFlow 的文件夹 `dir`（主文件夹、缓存文件夹），以便交还 `sudo` 的调用者。
///
/// 在 WeFlow 创建 `dir` 之前调用。
/// 在 `sudo` 下，`dir` 已存在的最近一级属于调用者时，root 此后在 `dir` 中创建的内容（以及为创建它而新建的上级文件夹）
/// 在 [`hand_back`] 时交还调用者。属于 root 或其他人的文件夹保持不变。
pub fn adopt(dir: &Path) {
    let Some(caller) = caller() else {
        return;
    };
    if ADOPTED
        .lock_or_panic()
        .iter()
        .any(|(asked, _)| asked == dir)
    {
        return;
    }
    let (existing, top_missing) = nearest_existing(dir);
    let top = (existing.and_then(owner) == Some(caller.uid))
        .then(|| top_missing.unwrap_or(dir).to_path_buf());
    ADOPTED.lock_or_panic().push((dir.to_path_buf(), top));
}

/// 把 [`adopt`] 标记的文件夹中属于 root 的内容交给 `sudo` 的调用者（用户和组）。
///
/// 符号链接既不跟随也不修改，其他人的条目保持原来的所有者。失败时记入日志并跳过：这时命令已经完成了它的工作。
pub fn hand_back() {
    let mut tops: Vec<PathBuf> = std::mem::take(&mut *ADOPTED.lock_or_panic())
        .into_iter()
        .filter_map(|(_, top)| top)
        .collect();
    let Some(caller) = caller() else {
        return;
    };
    // 位于另一个文件夹中的文件夹随它一起遍历
    tops.sort();
    tops.dedup_by(|inner, outer| inner.starts_with(outer));
    for path in tops.iter().flat_map(|top| entries_owned_by(top, 0)) {
        if let Err(err) = change_owner(&path, caller) {
            tracing::warn!(
                "cannot give {} back to uid {}: {err}",
                path.display(),
                caller.uid
            );
        }
    }
}

/// `dir` 及其上级中存在的最近一级，以及在它之前不存在的最外一级。
fn nearest_existing(dir: &Path) -> (Option<&Path>, Option<&Path>) {
    let mut missing = None;
    for path in dir.ancestors() {
        if path.symlink_metadata().is_ok() {
            return (Some(path), missing);
        }
        missing = Some(path);
    }
    (None, missing)
}

/// `top`（含 `top` 本身）中属于 `uid` 的路径，不含也不跟随符号链接。
#[cfg(unix)]
fn entries_owned_by(top: &Path, uid: u32) -> Vec<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    walkdir::WalkDir::new(top)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_type().is_symlink())
        .filter(|entry| entry.metadata().is_ok_and(|meta| meta.uid() == uid))
        .map(walkdir::DirEntry::into_path)
        .collect()
}

/// 其他平台不交还所有权，为空。
#[cfg(not(unix))]
fn entries_owned_by(_top: &Path, _uid: u32) -> Vec<PathBuf> {
    Vec::new()
}

/// `path` 的所有者的用户 ID；读不到时为 `None`。
#[cfg(unix)]
fn owner(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|meta| meta.uid())
}

#[cfg(not(unix))]
fn owner(_path: &Path) -> Option<u32> {
    None
}

/// 把 `path` 的所有者改为调用者，不跟随符号链接。
#[cfg(unix)]
fn change_owner(path: &Path, caller: &Caller) -> std::io::Result<()> {
    std::os::unix::fs::lchown(path, Some(caller.uid), Some(caller.gid))
}

#[cfg(not(unix))]
fn change_owner(_path: &Path, _caller: &Caller) -> std::io::Result<()> {
    Ok(())
}

/// `SUDO_UID` 的值；root 自己运行 `sudo` 时为 0，不需要交还任何东西，按 `None` 处理。
#[cfg(any(test, unix))]
fn caller_id(value: &str) -> Option<u32> {
    value.trim().parse().ok().filter(|id| *id != 0)
}

/// 在 `sudo` 下以 root 运行时，由 `SUDO_UID`、`SUDO_GID` 和用户数据库得出调用者。
#[cfg(unix)]
fn find_caller() -> Option<Caller> {
    // SAFETY: `geteuid` 没有前提条件，也不会失败。
    if unsafe { libc::geteuid() } != 0 {
        return None;
    }
    let uid = caller_id(&std::env::var("SUDO_UID").ok()?)?;
    let (home, passwd_gid) = passwd_entry(uid)?;
    let gid = std::env::var("SUDO_GID")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(passwd_gid);
    Some(Caller { uid, gid, home })
}

#[cfg(not(unix))]
fn find_caller() -> Option<Caller> {
    None
}

/// 用户数据库中 `uid` 的主目录和主组。
#[cfg(unix)]
fn passwd_entry(uid: u32) -> Option<(PathBuf, u32)> {
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: `passwd` 是普通的 C 数据，全零字节是它的有效值。
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result = std::ptr::null_mut();
    // SAFETY: `entry`、`buffer` 和 `result` 是存活的局部变量，`buffer.len()` 是缓冲区的大小；
    // 成功时 `entry` 中的字符串指向 `buffer`。
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            &raw mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &raw mut result,
        )
    };
    if status != 0 || result.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    // SAFETY: `pw_dir` 是 `buffer` 中以 NUL 结尾的字符串，`buffer` 比这次借用活得长。
    let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    let home = PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()));
    (!home.as_os_str().is_empty()).then_some((home, entry.pw_gid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_and_unset_ids_are_no_caller() {
        assert_eq!(caller_id("1000"), Some(1000));
        assert_eq!(caller_id(" 501\n"), Some(501));
        assert_eq!(caller_id("0"), None, "sudo run by root");
        assert_eq!(caller_id(""), None);
        assert_eq!(caller_id("me"), None);
    }

    /// 不是在 `sudo` 下以 root 运行时没有调用者：主目录和配置目录就是当前用户的，标记的文件夹不交还任何东西，
    /// 也不因此被创建。
    #[test]
    fn without_sudo_the_folders_are_the_users_own_and_nothing_is_handed_back() {
        if caller().is_some() {
            return;
        }
        assert_eq!(home_dir(), dirs::home_dir());
        assert_eq!(config_dir(), dirs::config_dir());
        let root = weflow_native::fixture::TestDir::new("sudo-none");
        let home = root.join("weflow");
        adopt(&home);
        hand_back();
        assert!(!home.exists());
        assert!(ADOPTED
            .lock_or_panic()
            .iter()
            .all(|(asked, _)| asked != &home));
    }

    /// 用户数据库中的条目：root 的主目录和主组，以及不存在的用户。
    #[cfg(unix)]
    #[test]
    fn the_user_database_gives_home_and_group() {
        let root = if cfg!(target_os = "macos") {
            "/var/root"
        } else {
            "/root"
        };
        assert_eq!(passwd_entry(0), Some((PathBuf::from(root), 0)));
        assert_eq!(passwd_entry(3_999_999_999), None);
    }

    /// 交还所有权按调用者改，不跟随符号链接：改给自己时什么都不变，链接指向的文件也不受影响。
    #[cfg(unix)]
    #[test]
    fn ownership_goes_to_the_caller_without_following_links() {
        use std::os::unix::fs::MetadataExt;
        let root = weflow_native::fixture::TestDir::new("sudo-chown");
        let file = root.join("config.json");
        std::fs::write(&file, b"{}").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let meta = std::fs::metadata(&file).unwrap();
        let me = Caller {
            uid: meta.uid(),
            gid: meta.gid(),
            home: root.to_path_buf(),
        };
        assert_eq!(owner(&file), Some(me.uid));
        change_owner(&link, &me).unwrap();
        change_owner(&file, &me).unwrap();
        let after = std::fs::metadata(&file).unwrap();
        assert_eq!((after.uid(), after.gid()), (me.uid, me.gid));
        assert_eq!(owner(&root.join("missing")), None);
    }

    #[test]
    fn the_outermost_missing_folder_is_where_handing_back_starts() {
        let root = weflow_native::fixture::TestDir::new("sudo-nearest");
        let home = root.join("a/b/weflow");
        assert_eq!(
            nearest_existing(&home),
            (Some(&*root), Some(&*root.join("a")))
        );
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(nearest_existing(&home), (Some(&*home), None));
    }

    /// 交还的内容：某个所有者的条目，从不穿过也不包括符号链接。
    #[cfg(unix)]
    #[test]
    fn entries_of_an_owner_leave_out_symbolic_links() {
        use std::os::unix::fs::MetadataExt;
        let root = weflow_native::fixture::TestDir::new("sudo-entries");
        let outside = weflow_native::fixture::TestDir::new("sudo-entries-outside");
        std::fs::write(outside.join("secret"), b"x").unwrap();
        let home = root.join("weflow");
        std::fs::create_dir_all(home.join("cache/Images")).unwrap();
        std::fs::write(home.join("config.json"), b"{}").unwrap();
        std::os::unix::fs::symlink(&*outside, home.join("cache/link")).unwrap();
        let me = std::fs::metadata(&*root).unwrap().uid();

        let mut found = entries_owned_by(&home, me);
        found.sort();
        assert_eq!(
            found,
            [
                home.clone(),
                home.join("cache"),
                home.join("cache/Images"),
                home.join("config.json"),
            ]
        );
        assert!(entries_owned_by(&home, me + 1).is_empty());
    }
}
