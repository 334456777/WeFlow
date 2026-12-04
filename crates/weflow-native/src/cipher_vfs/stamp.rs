//! 打开着的文件的大小和时间，文件是否已被删除，以及它的路径上是不是还是它。

use std::fs::{self, File};
use std::path::Path;
use std::time::SystemTime;

use crate::shared_file::SharedFile;

/// 文件的大小和修改时间。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct MainStamp {
    pub(super) len: u64,
    pub(super) mtime: Option<SystemTime>,
}

pub(super) fn main_stamp(file: &File) -> Option<MainStamp> {
    held(file).map(|h| h.mark.stamp)
}

/// 打开着的文件当时的样子，供以后判断路径上是不是还是它、它变没变（[`Mark::holds`]）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Mark {
    pub(super) stamp: MainStamp,
    changed: Option<ChangeTime>,
    /// Windows 上改从句柄看路径上还是不是它，见 [`Mark::holds`]。
    #[cfg(unix)]
    id: FileId,
}

/// 文件的内容、名字或属性最后一次改变的时间，只用来比较是否相等；文件系统不记录时没有。
///
/// 写入时它与修改时间一起变，而改名、换掉属性只变它；修改时间可以设回原样，它不随之变回去。
#[cfg(unix)]
type ChangeTime = (i64, i64);

/// 文件的内容、名字或属性最后一次改变的时间，只用来比较是否相等；文件系统不记录时没有。
///
/// 写入时它与修改时间一起变，而改名、换掉属性只变它；修改时间可以设回原样，它不随之变回去。
#[cfg(windows)]
type ChangeTime = i64;

/// 文件所在的卷和它在卷中的编号。文件打开期间，同一个卷上没有别的文件与它相同。
type FileId = (u64, u64);

impl Mark {
    /// `file` 现在的样子；已被删除或者查不到时为 `None`。
    pub(super) fn of(file: &File) -> Option<Self> {
        held(file)?.present()
    }

    /// 取这个标记时从 `path` 打开的 `file` 仍在 `path` 处，此后没有变过：没有写过，没有被删除后重建、改名移走，
    /// 也没有别的文件改名覆盖它（#1153、#1656）。
    ///
    /// 快照的每次读取之前都要判断，所以按路径只查一次：与查句柄一样是一次系统调用，路径上的是不是同一个文件、
    /// 大小和时间都在里面。
    #[cfg(unix)]
    pub(super) fn holds(&self, path: &Path, _file: &SharedFile) -> bool {
        fs::metadata(path).is_ok_and(|m| Self::from_metadata(&m) == *self)
    }

    /// 取这个标记时从 `path` 打开的 `file` 仍在 `path` 处，此后没有变过：没有写过，没有被删除后重建、改名移走，
    /// 也没有别的文件改名覆盖它（#1153、#1656）。
    ///
    /// 快照的每次读取之前都要判断，而在 Windows 上按路径查一次要打开一次文件，几十微秒，所以从句柄上看：
    /// 被删除、被别的文件改名覆盖的已经没有名字，改名移走的 [`ChangeTime`] 变了；句柄打开期间，
    /// 它所在的文件夹不能改名。文件系统不记录 [`ChangeTime`]（如 FAT）时才按路径查。
    #[cfg(windows)]
    pub(super) fn holds(&self, path: &Path, file: &SharedFile) -> bool {
        file.with(|file| {
            let same_file = |now: &Self| match (now.changed, self.changed) {
                (Some(now), Some(then)) => now == then,
                _ => leads_to(path, file),
            };
            Self::of(file).is_some_and(|now| now.stamp == self.stamp && same_file(&now))
        })
    }

    /// 元数据为 `m` 的文件的样子。
    #[cfg(unix)]
    fn from_metadata(m: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            stamp: MainStamp {
                len: m.len(),
                mtime: m.modified().ok(),
            },
            changed: Some((m.ctime(), m.ctime_nsec())),
            id: (m.dev(), m.ino()),
        }
    }
}

/// 从文件句柄查到的情况。
pub(super) struct Held {
    pub(super) mark: Mark,
    /// 文件已经没有任何名字（链接数为 0），或者在 Windows 上等句柄全部关闭后就会被删除。
    pub(super) deleted: bool,
}

impl Held {
    /// 文件的样子，已被删除时为 `None`。
    pub(super) fn present(&self) -> Option<Mark> {
        (!self.deleted).then_some(self.mark)
    }
}

/// 从元数据得到 `file` 所打开的文件的 [`Held`]。
#[cfg(unix)]
pub(super) fn held(file: &File) -> Option<Held> {
    let m = file.metadata().ok()?;
    Some(Held {
        mark: Mark::from_metadata(&m),
        deleted: std::os::unix::fs::MetadataExt::nlink(&m) == 0,
    })
}

/// 用句柄的两次查询得到 `file` 所打开的文件的 [`Held`]：一次查时间，一次查大小和链接数。`File::metadata`
/// 另外还查询卷的序列号，这个请求要交给文件系统处理；而数据库的大小和时间在每读一个块之后都要查询（#1105）。
#[cfg(windows)]
pub(super) fn held(file: &File) -> Option<Held> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileStandardInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
        FILE_STANDARD_INFO,
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "structures of 40 and 24 bytes"
    )]
    let (basic_size, standard_size) = (
        size_of::<FILE_BASIC_INFO>() as u32,
        size_of::<FILE_STANDARD_INFO>() as u32,
    );
    let mut basic = FILE_BASIC_INFO::default();
    let mut standard = FILE_STANDARD_INFO::default();
    let handle = file.as_raw_handle();
    // SAFETY: 借用 `file` 期间句柄一直打开；每个缓冲区都是可写的结构体，大小与传入的一致，
    // 类型也正是对应的信息类别要填写的结构体
    let ok = unsafe {
        GetFileInformationByHandleEx(handle, FileBasicInfo, (&raw mut basic).cast(), basic_size)
            != 0
            && GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                (&raw mut standard).cast(),
                standard_size,
            ) != 0
    };
    if !ok {
        return None;
    }
    Some(Held {
        mark: Mark {
            stamp: MainStamp {
                len: u64::try_from(standard.EndOfFile).ok()?,
                mtime: file_time(basic.LastWriteTime),
            },
            changed: (basic.ChangeTime != 0).then_some(basic.ChangeTime),
        },
        deleted: standard.DeletePending || standard.NumberOfLinks == 0,
    })
}

/// `path` 处现在就是 `file` 所打开的文件。查不到是哪个文件时无从判断，不当作换掉了。
#[cfg(unix)]
pub(super) fn leads_to(path: &Path, file: &File) -> bool {
    let opened = held(file).map(|h| h.mark.id);
    fs::metadata(path)
        .is_ok_and(|found| opened.is_none_or(|id| id == Mark::from_metadata(&found).id))
}

/// `path` 处现在就是 `file` 所打开的文件。查不到是哪个文件时无从判断，不当作换掉了。
#[cfg(windows)]
pub(super) fn leads_to(path: &Path, file: &File) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    // 只查属性的打开不受别的程序共享方式的限制
    let found = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(path);
    found.is_ok_and(|found| {
        let (found, opened) = (file_id(&found), file_id(file));
        found.is_none() || opened.is_none() || found == opened
    })
}

/// `file` 所打开的文件的 [`FileId`]。
#[cfg(windows)]
fn file_id(file: &File) -> Option<FileId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: 借用 `file` 期间句柄一直打开，`info` 是可写的结构体
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    (ok != 0).then_some((u64::from(info.dwVolumeSerialNumber), index))
}

/// 把 Windows 的文件时间（自 1601 年起的 100 纳秒间隔数）转换成 `SystemTime`；
/// 值为 0 表示文件系统不记录这个时间，此时为 `None`。
#[cfg(windows)]
fn file_time(intervals: i64) -> Option<SystemTime> {
    /// 1970-01-01 距 1601-01-01 的 100 纳秒间隔数。
    const UNIX_EPOCH_INTERVALS: i64 = 116_444_736_000_000_000;
    if intervals == 0 {
        return None;
    }
    let since = intervals.checked_sub(UNIX_EPOCH_INTERVALS)?;
    let span = std::time::Duration::from_nanos(since.unsigned_abs().checked_mul(100)?);
    if since >= 0 {
        SystemTime::UNIX_EPOCH.checked_add(span)
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(span)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::super::tests::temp_dir;
    use super::super::{sibling, CipherFile};
    use super::leads_to;
    #[cfg(windows)]
    use super::{Mark, SharedFile};
    use crate::db::{hex, Account};
    use crate::fixture::TestDir;
    use crate::sqlcipher::testutil::{encrypt_db, encrypt_wal, plain_db, KEY, SALT};
    use crate::sqlcipher::PageCipher;

    /// 账号中的一个数据库文件 `db/a.db`，只有一行。
    struct World {
        acct: Account,
        cipher: PageCipher,
        path: PathBuf,
        _dir: TestDir,
    }

    impl World {
        fn new(tag: &str, row: &str) -> Self {
            let dir = temp_dir(tag);
            fs::create_dir(dir.join("db")).unwrap();
            let world = Self {
                acct: Account::new(dir.path(), &hex(&KEY)).unwrap(),
                cipher: PageCipher::derive(&KEY, &SALT),
                path: dir.join("db/a.db"),
                _dir: dir,
            };
            fs::write(&world.path, world.db(row)).unwrap();
            world
        }

        /// 加密后的数据库，大小与 `row` 是哪几个字无关。
        fn db(&self, row: &str) -> Vec<u8> {
            encrypt_db(&plain_db(&[row]), &self.cipher)
        }

        fn read(&self) -> Result<String, String> {
            let row = self.acct.with_db(&self.path, |conn| {
                Ok(conn.query_row("select v from t", [], |r| r.get(0))?)
            });
            row.map_err(|e| format!("{e:#}"))
        }
    }

    /// 让 `path` 处的文件变成 `bytes` 的一种做法。
    type Replace = fn(&Path, &[u8]);

    fn removed_and_made_again(path: &Path, bytes: &[u8]) {
        fs::remove_file(path).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn renamed_over(path: &Path, bytes: &[u8]) {
        let new = sibling(path, ".new");
        fs::write(&new, bytes).unwrap();
        fs::rename(&new, path).unwrap();
    }

    fn moved_away_and_made_again(path: &Path, bytes: &[u8]) {
        fs::rename(path, sibling(path, ".old")).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn rewritten(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
    }

    const REPLACEMENTS: [(&str, Replace); 4] = [
        ("removed and made again", removed_and_made_again),
        ("renamed over", renamed_over),
        ("moved away and made again", moved_away_and_made_again),
        ("rewritten", rewritten),
    ];

    /// 用 `replace` 把 `path` 处的文件换成同样大小的 `bytes`，修改时间也与原来的相同。
    fn unnoticed(path: &Path, bytes: &[u8], replace: Replace) {
        let stamp = |path: &Path| {
            let m = fs::metadata(path).unwrap();
            (m.len(), m.modified().unwrap())
        };
        let before = stamp(path);
        // 文件系统的时间可能几毫秒才走一格
        std::thread::sleep(Duration::from_millis(30));
        replace(path, bytes);
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(before.1).unwrap();
        drop(file);
        assert_eq!(stamp(path), before);
    }

    /// 没有 WAL 的数据库换成了别的内容，大小和修改时间都与原来的相同：下一次查询读到新的内容（#1656）。
    #[test]
    fn a_replaced_database_is_read_anew() {
        let read = REPLACEMENTS.map(|(how, replace)| {
            let world = World::new("replaced", "old");
            assert_eq!(world.read().as_deref(), Ok("old"));
            let rows = ["new", "two"].map(|row| {
                unnoticed(&world.path, &world.db(row), replace);
                world.read()
            });
            (how, rows)
        });
        let wanted = ["new", "two"].map(|row| Ok(row.to_string()));
        assert_eq!(read, REPLACEMENTS.map(|(how, _)| (how, wanted.clone())));
    }

    /// 主文件没有变，它的 WAL 换成了别的内容，大小和修改时间都与原来的相同。
    #[test]
    fn a_replaced_wal_is_read_anew() {
        let read = REPLACEMENTS.map(|(how, replace)| {
            let world = World::new("replaced-wal", "old");
            let wal = sibling(&world.path, "-wal");
            let of = |row| encrypt_wal(&world.cipher, &[], &plain_db(&[row]), (1, 2));
            fs::write(&wal, of("one")).unwrap();
            assert_eq!(world.read().as_deref(), Ok("one"));
            unnoticed(&wal, &of("two"), replace);
            (how, world.read())
        });
        assert_eq!(read, REPLACEMENTS.map(|(how, _)| (how, Ok("two".into()))));
    }

    /// 数据库没有了：报告系统的原因，不再读出已经删除的内容；重新建好（盐也不同）之后照常读取。
    #[test]
    fn a_removed_database_is_not_read_from_its_snapshot() {
        let world = World::new("removed", "old");
        assert_eq!(world.read().as_deref(), Ok("old"));
        fs::remove_file(&world.path).unwrap();
        let why = world.read().unwrap_err();
        let start = format!("cannot read {}: ", world.path.display());
        assert!(why.starts_with(&start), "{why}");
        let other_salt = PageCipher::derive(&KEY, b"another 16 bytes");
        fs::write(&world.path, encrypt_db(&plain_db(&["new"]), &other_salt)).unwrap();
        assert_eq!(world.read().as_deref(), Ok("new"));
    }

    /// 换掉的是文件所在的文件夹，或者通到它的符号链接。Windows 上打开着文件的文件夹不能改名。
    #[cfg(unix)]
    #[test]
    fn a_database_in_a_replaced_folder_is_read_anew() {
        let world = World::new("replaced-folder", "old");
        assert_eq!(world.read().as_deref(), Ok("old"));
        let db = world.path.parent().unwrap();
        let aside = |name: &str| db.with_file_name(name);
        let replace = |name: &str, row: &str| {
            fs::rename(db, aside(name)).unwrap();
            fs::create_dir(db).unwrap();
            fs::write(&world.path, world.db(row)).unwrap();
        };
        replace("first", "new");
        assert_eq!(world.read().as_deref(), Ok("new"));
        replace("second", "two");
        assert_eq!(world.read().as_deref(), Ok("two"));
        fs::rename(db, aside("third")).unwrap();
        for (folder, row) in [("first", "old"), ("second", "new"), ("third", "two")] {
            let _ = fs::remove_file(db);
            std::os::unix::fs::symlink(aside(folder), db).unwrap();
            assert_eq!(world.read().as_deref(), Ok(row));
        }
    }

    /// 文件改名移走、被别的文件覆盖或删除之后，原来的路径上不再是它；另一个硬链接上还是它。
    #[test]
    fn a_path_leads_to_its_file_until_the_file_is_replaced() {
        let dir = temp_dir("leads-to");
        let path = dir.join("a.db");
        fs::write(&path, b"first").unwrap();
        let first = File::open(&path).unwrap();
        assert!(leads_to(&path, &first));
        let aside = dir.join("aside.db");
        fs::rename(&path, &aside).unwrap();
        assert!(!leads_to(&path, &first));
        fs::write(&path, b"again").unwrap();
        assert!(!leads_to(&path, &first) && leads_to(&aside, &first));
        let again = File::open(&path).unwrap();
        let link = dir.join("link.db");
        fs::hard_link(&path, &link).unwrap();
        assert!(leads_to(&link, &again));
        fs::rename(&aside, &path).unwrap();
        assert!(leads_to(&path, &first) && !leads_to(&path, &again));
        fs::remove_file(&path).unwrap();
        assert!(!leads_to(&path, &first));
    }

    /// 文件系统不记录 [`ChangeTime`](super::ChangeTime) 时按路径看是不是同一个文件。
    #[cfg(windows)]
    #[test]
    fn a_file_moved_away_is_noticed_without_a_change_time() {
        let dir = temp_dir("no-change-time");
        let path = dir.join("a.db");
        fs::write(&path, b"first").unwrap();
        let file = File::open(&path).unwrap();
        let mark = Mark::of(&file).unwrap();
        assert!(mark.changed.is_some());
        let without = Mark {
            changed: None,
            ..mark
        };
        let file = SharedFile::new(file);
        assert!(without.holds(&path, &file));
        moved_away_and_made_again(&path, b"other");
        assert!(!without.holds(&path, &file));
        assert!(!without.holds(&dir.join("none.db"), &file));
    }

    /// 以读写方式打开又关闭、读取，都不是变化：快照照用，不重新打开。
    #[test]
    fn a_database_that_is_only_opened_and_read_is_unchanged() {
        let world = World::new("only-read", "old");
        let wal = sibling(&world.path, "-wal");
        for with_wal in [false, true] {
            if with_wal {
                let newer = encrypt_wal(&world.cipher, &[], &plain_db(&["new"]), (1, 2));
                fs::write(&wal, newer).unwrap();
            }
            let file = CipherFile::open(&world.path, &KEY, None).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            for path in [&world.path, &wal] {
                if let Ok(opened) = File::options().read(true).write(true).open(path) {
                    fs::read(path).unwrap();
                    drop(opened);
                }
            }
            for _ in 0..3 {
                assert!(file.unchanged(), "with a WAL: {with_wal}");
                file.with_checked_page(2, <[u8]>::len).unwrap();
            }
        }
    }

    /// Windows 上经句柄查到的修改时间与标准库从元数据读到的相同，1970 年之前的时间也一样；
    /// 文件系统不记录时间（值为 0）时没有时间。
    #[cfg(windows)]
    #[test]
    fn modification_times_from_the_handle_are_those_of_the_metadata() {
        use super::super::tests::temp_dir;
        use super::{file_time, held};
        use std::fs::{self, File};
        use std::time::{Duration, SystemTime};
        let dir = temp_dir("mtime");
        let path = dir.join("a.db");
        fs::write(&path, b"x").unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        for at in [
            SystemTime::UNIX_EPOCH + Duration::from_nanos(1_700_000_000_123_456_700),
            SystemTime::UNIX_EPOCH,
            SystemTime::UNIX_EPOCH - Duration::from_secs(5 * 365 * 86_400),
        ] {
            file.set_modified(at).unwrap();
            let mtime = held(&file).unwrap().mark.stamp.mtime;
            assert_eq!(mtime, Some(at));
            assert_eq!(mtime, file.metadata().unwrap().modified().ok());
        }
        assert_eq!(file_time(0), None);
    }
}
