//! 快照打开时的 WAL：分清没有 WAL 和读不出 WAL（#1644）。没有 WAL 时数据库就是主文件；读不出来时，
//! 主文件里的是旧内容，缺少还在 WAL 里的，所以是读取失败。

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use super::stamp::Mark;
use crate::shared_file::SharedFile;

/// WAL 头的字节数。
const WAL_HEADER: usize = 32;

/// 某一刻 WAL 的头。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum WalHead {
    /// 没有 WAL。
    Missing,
    /// 比一个头还短。
    Short,
    /// 头的字节。
    Whole([u8; WAL_HEADER]),
}

impl WalHead {
    /// 另外打开 `path` 处的 WAL，读出它的头。
    ///
    /// # Errors
    ///
    /// WAL 存在而无法打开或读取。
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        let Some(mut file) = open(path)? else {
            return Ok(Self::Missing);
        };
        let mut head = [0u8; WAL_HEADER];
        match file.read_exact(&mut head) {
            Ok(()) => Ok(Self::Whole(head)),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(Self::Short),
            Err(e) => Err(e),
        }
    }
}

/// 快照打开时它的 WAL 的状态。
pub(super) enum WalAtOpen {
    /// 已打开。
    Held {
        path: PathBuf,
        file: SharedFile,
        /// 打开时的样子，那时已被删除或者查不到时为 `None`。
        mark: Option<Mark>,
    },
    /// 这个路径上当时没有 WAL。
    Missing(PathBuf),
}

impl WalAtOpen {
    /// 打开 `path` 处的 WAL，记下它的样子，再读出它的全部内容；没有 WAL 时内容为 `None`。
    ///
    /// # Errors
    ///
    /// WAL 存在而无法打开或读取。
    pub(super) fn read(path: &Path) -> io::Result<(Self, Option<Vec<u8>>)> {
        let Some(mut file) = open(path)? else {
            return Ok((Self::Missing(path.to_path_buf()), None));
        };
        let mark = Mark::of(&file);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let held = Self::Held {
            path: path.to_path_buf(),
            file: SharedFile::new(file),
            mark,
        };
        Ok((held, Some(bytes)))
    }

    /// WAL 仍是打开时的样子（见 [`CipherFile::unchanged`](super::CipherFile::unchanged)）。
    pub(super) fn unchanged(&self) -> bool {
        match self {
            Self::Held { path, file, mark } => mark.is_some_and(|mark| mark.holds(path, file)),
            Self::Missing(path) => {
                fs::metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
            }
        }
    }
}

/// `bytes` 的头，`None` 是没有 WAL。
impl From<Option<&[u8]>> for WalHead {
    fn from(bytes: Option<&[u8]>) -> Self {
        match bytes.map(<[u8]>::first_chunk) {
            None => Self::Missing,
            Some(None) => Self::Short,
            Some(Some(head)) => Self::Whole(*head),
        }
    }
}

/// 打开 `path` 处的 WAL，与微信共用；没有 WAL 时为 `None`。
fn open(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        // 名字还在，但文件已经删除，只等句柄全部关闭：微信退出时删除的 WAL，在前一个快照关闭之前，
        // 在不会立即去掉名字的文件系统上（Windows 10 之前，或者不是 NTFS）就是这样
        #[cfg(windows)]
        Err(e) if e.kind() == ErrorKind::PermissionDenied && delete_pending() => Ok(None),
        Err(e) => Err(e),
    }
}

/// 本线程刚刚没有打开的文件是因为正等着删除：错误码与没有权限时的相同，只有系统调用的状态不同。
#[cfg(windows)]
fn delete_pending() -> bool {
    use windows_sys::Win32::Foundation::{NTSTATUS, STATUS_DELETE_PENDING};
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        /// 本线程最近一次失败的系统调用的状态。没有参数，任何时候调用都有效。
        safe fn RtlGetLastNtStatus() -> NTSTATUS;
    }
    RtlGetLastNtStatus() == STATUS_DELETE_PENDING
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::super::sibling;
    use super::super::tests::temp_dir;
    use super::{WalHead, WAL_HEADER};
    use crate::db::{hex, Account};
    use crate::sqlcipher::testutil::{encrypt_db, encrypt_wal, plain_db, KEY, SALT};
    use crate::sqlcipher::PageCipher;

    /// 账号中的一个数据库文件 `a.db`：主文件里的一行是 `old`，WAL 把它改成 `new`。
    struct World {
        acct: Account,
        path: PathBuf,
        wal: PathBuf,
        _dir: crate::fixture::TestDir,
    }

    impl World {
        fn new(tag: &str) -> Self {
            let dir = temp_dir(tag);
            let path = dir.join("a.db");
            let cipher = PageCipher::derive(&KEY, &SALT);
            fs::write(&path, encrypt_db(&plain_db(&["old"]), &cipher)).unwrap();
            let wal = sibling(&path, "-wal");
            let newer = encrypt_wal(&cipher, &[], &plain_db(&["new"]), (1, 2));
            fs::write(&wal, newer).unwrap();
            Self {
                acct: Account::new(dir.path(), &hex(&KEY)).unwrap(),
                path,
                wal,
                _dir: dir,
            }
        }

        fn read(&self) -> Result<String, String> {
            let row = self.acct.with_db(&self.path, |conn| {
                Ok(conn.query_row("select v from t", [], |r| r.get(0))?)
            });
            row.map_err(|e| format!("{e:#}"))
        }

        /// 读不出 `unread` 处的文件，报告系统的原因。
        fn assert_unreadable(&self, unread: &Path) {
            let why = self.read().unwrap_err();
            let start = format!("cannot read {}: ", unread.display());
            assert!(
                why.starts_with(&start) && why.len() > start.len() && !why.contains("changing"),
                "{why}"
            );
        }
    }

    #[test]
    fn a_wal_header_is_read_without_the_rest() {
        let dir = temp_dir("wal-header");
        let path = dir.join("a.db-wal");
        let read = || WalHead::read(&path).unwrap();
        assert_eq!(read(), WalHead::Missing);
        assert_eq!(WalHead::from(None), WalHead::Missing);
        let wal: Vec<u8> = (0..100).collect();
        for len in [0, 10, WAL_HEADER - 1, WAL_HEADER, 100] {
            fs::write(&path, &wal[..len]).unwrap();
            let head = match wal[..len].first_chunk() {
                Some(head) => WalHead::Whole(*head),
                None => WalHead::Short,
            };
            assert_eq!(read(), head, "{len} bytes");
            assert_eq!(WalHead::from(Some(&wal[..len])), head, "{len} bytes");
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(WalHead::read(&path).is_err(), "a folder");
    }

    /// WAL 存在而读不出来（这里用文件夹：Unix 上能打开、不能读取，Windows 上打不开）：报告系统的原因，
    /// 不读主文件里的旧内容。真的没有 WAL 时照常读主文件。
    #[test]
    fn a_wal_that_cannot_be_read_is_not_taken_as_absent() {
        let world = World::new("wal-folder");
        fs::remove_file(&world.wal).unwrap();
        fs::create_dir(&world.wal).unwrap();
        world.assert_unreadable(&world.wal);
        fs::remove_dir(&world.wal).unwrap();
        assert_eq!(world.read().unwrap(), "old");
        // 这个快照打开时没有 WAL：它出现了却读不出来时，不再用这个快照
        fs::create_dir(&world.wal).unwrap();
        world.assert_unreadable(&world.wal);
    }

    /// 别的程序独占着 WAL：报告系统的原因；与 SQLite 打开 WAL 时一样共用的，照常读取。
    #[cfg(windows)]
    #[test]
    fn a_wal_held_exclusively_is_not_taken_as_absent() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let world = World::new("wal-held");
        let hold = |share| {
            let mut options = fs::File::options();
            options.read(true).write(true).share_mode(share);
            options.open(&world.wal).unwrap()
        };
        let held = hold(0);
        world.assert_unreadable(&world.wal);
        drop(held);
        let _held = hold(FILE_SHARE_READ | FILE_SHARE_WRITE);
        assert_eq!(world.read().unwrap(), "new");
    }

    /// 没有读取 WAL 的权限：报告系统的原因，Windows 上不与正等着删除的混淆。
    #[cfg(windows)]
    #[test]
    fn a_wal_without_permission_is_not_taken_as_absent() {
        let world = World::new("wal-denied");
        let icacls = |args: &[&str]| {
            let mut command = std::process::Command::new("icacls");
            let done = command.arg(&world.wal).args(args).output().unwrap();
            assert!(done.status.success(), "{done:?}");
        };
        icacls(&["/deny", "*S-1-1-0:(R)"]); // Everyone
        world.assert_unreadable(&world.wal);
        icacls(&["/reset"]);
        assert_eq!(world.read().unwrap(), "new");
    }

    /// 微信退出时删除了 WAL，而它还有句柄没有关闭：有的文件系统上这时名字还在，打开被拒绝，与没有权限时一样。
    /// 它的内容已经写回主文件，与没有 WAL 相同，包括它一直由前一个快照打开着的时候。
    #[cfg(windows)]
    #[test]
    fn a_wal_waiting_to_be_deleted_is_no_wal() {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let world = World::new("wal-deleted");
        assert_eq!(world.read().unwrap(), "new");
        let shared = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let mut options = fs::File::options();
        options.access_mode(DELETE).share_mode(shared);
        let deleting = options.open(&world.wal).unwrap();
        let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
        let size = u32::try_from(size_of::<FILE_DISPOSITION_INFO>()).unwrap();
        // SAFETY: 借用 `deleting` 期间句柄一直打开；`delete` 与信息类别一致，大小也一致
        let done = unsafe {
            SetFileInformationByHandle(
                deleting.as_raw_handle(),
                FileDispositionInfo,
                (&raw const delete).cast(),
                size,
            )
        };
        assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
        let refused = fs::File::open(&world.wal).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(world.read().unwrap(), "old");
        assert_eq!(world.read().unwrap(), "old");
        drop(deleting);
        assert_eq!(world.read().unwrap(), "old");
    }
}
