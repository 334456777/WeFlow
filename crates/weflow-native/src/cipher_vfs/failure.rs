//! 快照的读取失败，以及重试都失败之后它是不是有人在改写文件造成的（#1631）。
//!
//! 页的 HMAC 对不上时，只看这一次分不清是微信正在改写这一页，还是这一页本来就坏了；系统读不出来也一样，
//! 可能是文件刚被截短。所以这些失败都使快照过期，由 [`crate::db`] 在新的快照上重新执行。重试都失败之后再比较：
//! 从前面的失败到现在，文件没有变、对不上的页还是同样的字节，就不是改写造成的。

use std::fs::File;
use std::path::Path;

use super::stamp::{main_stamp, MainStamp};
use super::{read_at, sibling, wal_index};
use super::{CipherFile, ShmState, WalHead, PAGE_SIZE};

/// 快照上的一次读取失败。
#[derive(Debug)]
pub(super) struct ReadFailure {
    /// 失败的说明，写明是哪个文件。
    pub(super) why: String,
    cause: Cause,
}

/// 读取失败的原因。
#[derive(Clone, Debug)]
enum Cause {
    /// 读到的页可能比快照新。
    Newer,
    /// 系统读不出来。
    Unreadable,
    /// 页的 HMAC 对不上。
    BadPage(BadPage),
}

/// HMAC 对不上的一页。
#[derive(Clone, Debug)]
struct BadPage {
    pgno: u32,
    /// 校验时的加密字节。
    bytes: Box<[u8]>,
    /// 校验失败的说明，不写是哪个文件。
    reason: String,
}

impl ReadFailure {
    /// 从 `path` 读到的页可能比快照新。
    pub(super) fn newer(path: &Path) -> Self {
        Self {
            why: format!("{} changed while it was being read", path.display()),
            cause: Cause::Newer,
        }
    }

    /// 系统读不出 `path`，原因是 `error`。
    pub(super) fn unreadable(path: &Path, error: &std::io::Error) -> Self {
        Self {
            why: format!("cannot read {}: {error}", path.display()),
            cause: Cause::Unreadable,
        }
    }

    /// `path` 的第 `pgno` 页（加密字节为 `bytes`）没有通过校验，原因是 `error`。
    pub(super) fn bad_page(path: &Path, pgno: u32, bytes: &[u8], error: &anyhow::Error) -> Self {
        Self {
            why: format!("{}: {error}", path.display()),
            cause: Cause::BadPage(BadPage {
                pgno,
                bytes: bytes.into(),
                reason: error.to_string(),
            }),
        }
    }
}

/// 某一刻的数据库文件，变了就不相等；系统读不出来的为 `None`。WAL 只看头（代次）、不看大小：
/// 微信追加的帧不改写已有的页。
#[derive(Debug, PartialEq, Eq)]
struct FileState {
    main: Option<MainStamp>,
    wal: Option<WalHead>,
    index: Option<ShmState>,
}

impl FileState {
    /// `path` 处的文件现在的样子。
    fn of(path: &Path) -> Self {
        Self {
            main: File::open(path).ok().as_ref().and_then(main_stamp),
            wal: WalHead::read(&sibling(path, "-wal")).ok(),
            index: wal_index::open(&sibling(path, "-shm"))
                .ok()
                .and_then(|(_, state)| state),
        }
    }
}

/// 一次运行失败时文件的样子和失败的原因（[`CipherFile::failing`]），供后面的运行失败时比较。
#[derive(Debug)]
pub(crate) struct Failing {
    state: FileState,
    /// 没有读取失败（是别的错误）时为 `None`。
    cause: Option<Cause>,
}

impl Failing {
    /// 从这次失败到快照 `later` 上的失败，文件没有变，原因也相同，所以不是有人在改写造成的。
    /// 读到了比快照新的页、文件的样子变了，或者对不上的页换了字节时为 `false`。
    pub(crate) fn lasts(&self, later: &CipherFile) -> bool {
        let same_cause = later.with_failure(|failure| match (&self.cause, &failure.cause) {
            (Some(Cause::Unreadable), Cause::Unreadable) => true,
            (Some(Cause::BadPage(bad)), Cause::BadPage(_)) => {
                later.page_now(bad.pgno).as_deref() == Some(&*bad.bytes)
            }
            _ => false,
        });
        same_cause == Some(true) && self.state == FileState::of(&later.path)
    }
}

impl CipherFile {
    /// 在这个快照上的运行失败时文件的样子和失败的原因。
    pub(crate) fn failing(&self) -> Failing {
        Failing {
            state: FileState::of(&self.path),
            cause: self.with_failure(|failure| failure.cause.clone()),
        }
    }

    /// 读取失败（[`read_error`](Self::read_error)）与文件的变化无关时的说明：页的 HMAC 对不上是文件损坏，
    /// 其余的是系统的原因。没有读取失败时为 `None`。
    pub(crate) fn unchanging_failure(&self) -> Option<String> {
        self.with_failure(|failure| match &failure.cause {
            Cause::BadPage(bad) => format!(
                "{} is damaged or incomplete: {}",
                self.path.display(),
                bad.reason
            ),
            Cause::Newer | Cause::Unreadable => failure.why.clone(),
        })
    }

    /// 用第一个读取失败运行 `f`；没有读取失败时为 `None`。
    pub(super) fn with_failure<T>(&self, f: impl FnOnce(&ReadFailure) -> T) -> Option<T> {
        self.failure.lock().ok()?.as_ref().map(f)
    }

    /// 第 `pgno` 页的加密字节：快照的 WAL 副本，没有时现在从主文件读取，读不出来时为 `None`。
    fn page_now(&self, pgno: u32) -> Option<Box<[u8]>> {
        if let Some(copy) = self.wal_pages.get(&pgno) {
            return Some(copy.clone());
        }
        let at = u64::from(pgno.checked_sub(1)?) * PAGE_SIZE as u64;
        let mut page = vec![0u8; PAGE_SIZE];
        self.file
            .with(|file| read_at(file, &mut page, at))
            .ok()
            .map(|()| page.into())
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "页数和第几次运行已知放得下"
)]
mod tests {
    use std::fs::{self, File};
    use std::ops::ControlFlow;
    use std::path::{Path, PathBuf};

    use super::super::tests::{big, shm, temp_dir, wal_of_page};
    use super::super::{sibling, CipherFile, PAGE_SIZE};
    use crate::db::{hex, Account};
    use crate::sqlcipher::testutil::{
        encrypt_db, encrypt_page, encrypted_wal_header, push_wal_frame, KEY, SALT,
    };
    use crate::sqlcipher::PageCipher;

    /// 账号中的一个数据库文件 `a.db`。
    struct World {
        acct: Account,
        path: PathBuf,
        plain: Vec<u8>,
        cipher: PageCipher,
        _dir: crate::fixture::TestDir,
    }

    impl World {
        fn new(tag: &str) -> Self {
            let dir = temp_dir(tag);
            let path = dir.join("a.db");
            let plain = big("d");
            let cipher = PageCipher::derive(&KEY, &SALT);
            fs::write(&path, encrypt_db(&plain, &cipher)).unwrap();
            Self {
                acct: Account::new(dir.path(), &hex(&KEY)).unwrap(),
                path,
                plain,
                cipher,
                _dir: dir,
            }
        }

        /// 数据库的页数，也是最后一页的页号。
        fn pages(&self) -> u32 {
            (self.plain.len() / PAGE_SIZE) as u32
        }

        /// 加密后的数据库，最后一页有一个字节与完整的相差 `bits`。
        fn damaged(&self, bits: u8) -> Vec<u8> {
            let mut enc = encrypt_db(&self.plain, &self.cipher);
            let at = enc.len() - PAGE_SIZE + 100;
            enc[at] ^= bits;
            enc
        }

        /// 代次为 `salt` 的 WAL，有 `frames` 帧，每帧都提交第 1 页，内容与主文件的相同。
        fn wal(&self, salt: (u32, u32), frames: u8) -> Vec<u8> {
            let mut wal = encrypted_wal_header(salt);
            for n in 0..frames {
                let page = encrypt_page(&self.cipher, 1, &self.plain[..PAGE_SIZE], [n; 16]);
                push_wal_frame(&mut wal, 1, self.pages(), salt, &page);
            }
            wal
        }

        /// 数行数，要读每一页。每次运行之前先以第几次（从 1 起）调用 `before`。
        fn count(&self, mut before: impl FnMut(usize)) -> Result<i64, String> {
            let mut run = 0;
            let read = self.acct.with_db(&self.path, |conn| {
                run += 1;
                before(run);
                Ok(conn.query_row("select count(v) from t", [], |r| r.get(0))?)
            });
            read.map_err(|e| format!("{e:#}"))
        }

        /// 用 `read` 直接读快照的文件，返回报错。
        fn read_failure(&self, read: impl Fn(&CipherFile) -> anyhow::Result<()>) -> String {
            let failed = self
                .acct
                .read_db(&self.path, |_| Ok(()), |file, ()| read(file));
            format!("{:#}", failed.unwrap_err())
        }

        /// 报错 `why` 说的是第 `page` 页坏了。
        fn assert_damaged(&self, why: &str, page: u32) {
            let start = format!(
                "{} is damaged or incomplete: HMAC check failed for page {page}: ",
                self.path.display()
            );
            assert!(why.starts_with(&start), "{why}");
            assert!(!why.contains("kept changing"), "{why}");
        }

        /// 报错 `why` 说的是文件一直在变，最后一次的原因含有 `cause`。
        fn assert_changing(&self, why: &str, cause: &str) {
            let start = format!(
                "{} kept changing while it was being read: ",
                self.path.display()
            );
            assert!(why.starts_with(&start) && why.contains(cause), "{why}");
            assert!(!why.contains("damaged"), "{why}");
        }
    }

    /// 把 `bytes` 写进 `path`，修改时间保持不变，与写入还没有反映到修改时间上时相同。
    fn rewrite_unnoticed(path: &Path, bytes: &[u8]) {
        let before = fs::metadata(path).unwrap().modified().unwrap();
        fs::write(path, bytes).unwrap();
        let file = File::options().write(true).open(path).unwrap();
        file.set_modified(before).unwrap();
    }

    /// 文件没有变、有一页坏了：照样重试，之后报告文件损坏，经 SQLite 读取和直接读页都一样。
    #[test]
    fn a_page_damaged_on_disk_is_reported_as_damage() {
        let world = World::new("damage-main");
        fs::write(&world.path, world.damaged(0x10)).unwrap();
        for reruns in [4, 8] {
            let why = world.count(|_| ()).unwrap_err();
            world.assert_damaged(&why, world.pages());
            assert_eq!(world.acct.stale_reruns(), reruns, "four runs each time");
        }
        let last = world.pages();
        let why = world.read_failure(|file| file.with_checked_page(last, |_| ()).map(drop));
        world.assert_damaged(&why, last);
        let why = world.read_failure(|file| {
            file.with_checked_pages(&[last - 1, last], |_, _| ControlFlow::<()>::Continue(()))
                .map(drop)
        });
        world.assert_damaged(&why, last);
        // 换回完整的文件之后照常读取
        rewrite_unnoticed(&world.path, &world.damaged(0));
        assert_eq!(world.count(|_| ()), Ok(2000));
    }

    /// WAL 中已提交的一页坏了，微信在 WAL 末尾追加的帧不改写它：同样报告文件损坏。
    #[test]
    fn a_page_damaged_in_a_growing_wal_is_reported_as_damage() {
        let world = World::new("damage-wal");
        let last = world.pages();
        let mut wal = wal_of_page(&world.cipher, &world.plain, last, |page| page[100] ^= 0x10);
        let wal_path = sibling(&world.path, "-wal");
        fs::write(&wal_path, &wal).unwrap();
        let first = encrypt_page(&world.cipher, 1, &world.plain[..PAGE_SIZE], [7; 16]);
        let why = world
            .count(|_| {
                push_wal_frame(&mut wal, 1, last, (1, 2), &first);
                fs::write(&wal_path, &wal).unwrap();
            })
            .unwrap_err();
        world.assert_damaged(&why, last);
    }

    /// 快照打开之后文件换成了坏的：第一次失败是因为文件变了，之后的不是。
    #[test]
    fn damage_that_came_after_the_first_snapshot_is_reported_as_damage() {
        let world = World::new("damage-later");
        let longer = [world.damaged(0x10), vec![0u8; PAGE_SIZE]].concat();
        let why = world
            .count(|run| {
                if run == 1 {
                    fs::write(&world.path, &longer).unwrap();
                }
            })
            .unwrap_err();
        world.assert_damaged(&why, world.pages());
    }

    /// 每次读到的页都不一样，有人在改写它：大小和修改时间看不出变化时也报告一直在变，改写停下来就读出来。
    #[test]
    fn a_page_rewritten_before_every_run_is_reported_as_a_change() {
        let world = World::new("rewritten");
        // 换一次又换回来也算改写
        for bits in [[1, 2, 3, 4], [1, 1, 2, 1], [1, 1, 1, 2], [1, 2, 2, 1]] {
            let why = world
                .count(|run| rewrite_unnoticed(&world.path, &world.damaged(bits[run - 1])))
                .unwrap_err();
            world.assert_changing(&why, "HMAC check failed for page");
        }
        let read = world.count(|run| {
            let bits = if run < 4 { run as u8 } else { 0 };
            rewrite_unnoticed(&world.path, &world.damaged(bits));
        });
        assert_eq!(read, Ok(2000));
    }

    /// 坏的页没有变，而主文件的大小、WAL 的代次或 checkpoint 的进度在变：报告一直在变。
    #[test]
    fn a_file_that_changes_around_a_damaged_page_is_reported_as_a_change() {
        let salt = (1, 2);
        // 主文件一次比一次长；wal-index 描述的仍是快照的 WAL，所以读取时看不出来
        let world = World::new("longer");
        let mut longer = world.damaged(0x10);
        fs::write(&world.path, &longer).unwrap();
        fs::write(sibling(&world.path, "-wal"), world.wal(salt, 1)).unwrap();
        fs::write(sibling(&world.path, "-shm"), shm(salt, 0, 0)).unwrap();
        let why = world
            .count(|_| {
                longer.extend([0u8; PAGE_SIZE]);
                fs::write(&world.path, &longer).unwrap();
            })
            .unwrap_err();
        world.assert_changing(&why, "HMAC check failed for page");

        let world = World::new("generations");
        fs::write(&world.path, world.damaged(0x10)).unwrap();
        let why = world
            .count(|run| {
                let wal = world.wal((run as u32, 2), 1);
                fs::write(sibling(&world.path, "-wal"), wal).unwrap();
            })
            .unwrap_err();
        world.assert_changing(&why, "HMAC check failed for page");

        // checkpoint 写回的都是快照持有的帧，快照没有过期
        let world = World::new("backfill");
        fs::write(&world.path, world.damaged(0x10)).unwrap();
        fs::write(sibling(&world.path, "-wal"), world.wal(salt, 8)).unwrap();
        fs::write(sibling(&world.path, "-shm"), shm(salt, 0, 0)).unwrap();
        let why = world
            .count(|run| {
                let index = shm(salt, run as u32, run as u32);
                fs::write(sibling(&world.path, "-shm"), index).unwrap();
            })
            .unwrap_err();
        world.assert_changing(&why, "HMAC check failed for page");
    }

    /// wal-index 被 checkpoint 锁着时（#1649）也看得出 checkpoint 的进度在变，进度不变的才是文件损坏。
    #[cfg(windows)]
    #[test]
    fn a_locked_wal_index_that_changes_around_a_damaged_page_is_reported_as_a_change() {
        use super::super::tests::lock;
        use std::os::windows::fs::FileExt;
        let world = World::new("locked-index");
        let salt = (1, 2);
        fs::write(&world.path, world.damaged(0x10)).unwrap();
        fs::write(sibling(&world.path, "-wal"), world.wal(salt, 8)).unwrap();
        let index = sibling(&world.path, "-shm");
        fs::write(&index, shm(salt, 0, 0)).unwrap();
        let held = lock(&index, 120..122);
        let why = world
            .count(|run| {
                let now = shm(salt, run as u32, run as u32);
                held.seek_write(&now, 0).unwrap();
            })
            .unwrap_err();
        world.assert_changing(&why, "HMAC check failed for page");
        let why = world.count(|_| ()).unwrap_err();
        world.assert_damaged(&why, world.pages());
    }

    /// 每次读取途中都有 checkpoint 越过快照：报告一直在变，与页完不完整无关。
    #[test]
    fn a_checkpoint_past_every_snapshot_is_reported_as_a_change() {
        let world = World::new("checkpoints");
        let salt = (1, 2);
        fs::write(sibling(&world.path, "-wal"), world.wal(salt, 1)).unwrap();
        let index = sibling(&world.path, "-shm");
        fs::write(&index, shm(salt, 1, 1)).unwrap();
        let why = world
            .count(|run| {
                fs::write(&index, shm(salt, 1, 4 + run as u32)).unwrap();
            })
            .unwrap_err();
        world.assert_changing(&why, "changed while it was being read");
    }

    /// 系统读不出来而文件没有变：报告系统的原因，不说文件一直在变；读不出第一页时也不说文件太短。
    #[cfg(windows)]
    #[test]
    fn a_page_the_system_cannot_read_is_reported_with_its_reason() {
        use super::super::tests::lock;
        let world = World::new("locked");
        for pgno in [world.pages(), 1] {
            let page = PAGE_SIZE as u32;
            let _held = lock(&world.path, (pgno - 1) * page..pgno * page);
            let why = world.count(|_| ()).unwrap_err();
            let start = format!("cannot read {}: ", world.path.display());
            assert!(
                why.starts_with(&start) && !why.contains("kept changing"),
                "page {pgno}: {why}"
            );
        }
        assert_eq!(world.count(|_| ()), Ok(2000));
    }
}
