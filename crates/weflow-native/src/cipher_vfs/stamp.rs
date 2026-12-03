//! 打开着的文件的大小和时间，以及文件是否已被删除。

use std::fs::File;
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct MainStamp {
    pub(super) len: u64,
    pub(super) mtime: Option<SystemTime>,
}

pub(super) fn main_stamp(file: &File) -> Option<MainStamp> {
    held(file).map(|h| h.stamp)
}

/// 快照一直打开着的文件的 [`main_stamp`]，文件被删除后为 `None`（#1153）。SQLite 在最后一个连接关闭时删除 WAL 和
/// wal-index，下一个连接打开时在同一路径新建，而句柄看到的仍是已删除的文件，它的大小和时间不会再变。
pub(super) fn held_stamp(file: &File) -> Option<MainStamp> {
    held(file).filter(|h| !h.deleted).map(|h| h.stamp)
}

/// 从文件句柄查到的情况：大小和时间，以及文件是否已被删除。
pub(super) struct Held {
    stamp: MainStamp,
    /// 文件已经没有任何名字（链接数为 0），或者在 Windows 上等句柄全部关闭后就会被删除。
    pub(super) deleted: bool,
}

/// 从元数据得到 `file` 所打开的文件的 [`Held`]。
#[cfg(not(windows))]
pub(super) fn held(file: &File) -> Option<Held> {
    let m = file.metadata().ok()?;
    #[cfg(unix)]
    let deleted = std::os::unix::fs::MetadataExt::nlink(&m) == 0;
    // WeFlow 只在 Unix 和 Windows 上运行，其他系统上只求能编译，不判断是否已删除
    #[cfg(not(unix))]
    let deleted = false;
    Some(Held {
        stamp: MainStamp {
            len: m.len(),
            mtime: m.modified().ok(),
        },
        deleted,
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
        stamp: MainStamp {
            len: u64::try_from(standard.EndOfFile).ok()?,
            mtime: file_time(basic.LastWriteTime),
        },
        deleted: standard.DeletePending || standard.NumberOfLinks == 0,
    })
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
            let mtime = held(&file).unwrap().stamp.mtime;
            assert_eq!(mtime, Some(at));
            assert_eq!(mtime, file.metadata().unwrap().modified().ok());
        }
        assert_eq!(file_time(0), None);
    }
}
