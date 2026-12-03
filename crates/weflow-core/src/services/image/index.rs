//! 微信的媒体索引（`hardlink.db`）中图片的文件，整个读出，保留到数据库变化为止。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Instant, SystemTime};

use super::Since;
use crate::error::{AppError, AppResult};
use crate::services::identity::read_or_absent;
use crate::services::ServiceHub;
use crate::sync::MutexExt;

/// 每个 md5（小写）的图片文件，路径相对于账号目录，最新的在前。
type ImageFiles = HashMap<String, Vec<PathBuf>>;

/// 媒体索引的数据库和它的 WAL 的修改时间和大小，不在磁盘上的为 `None`。
type Stamp = [Option<(Option<SystemTime>, u64)>; 2];

/// 读过的媒体索引。
#[derive(Default)]
pub(super) struct IndexState {
    read: Option<LinkedImages>,
    failed: Option<FailedRead>,
    /// 读取索引的线程持有，别的线程等它读完再看 `read` 和 `failed`。
    reading: Arc<Mutex<()>>,
}

/// 整个读出的微信媒体索引中的图片行，以及读取时它的数据库文件的状态：数据库或它的 WAL 有变化时重新读取。
struct LinkedImages {
    account_dir: PathBuf,
    stamp: Stamp,
    by_md5: Arc<ImageFiles>,
    /// 最近一次确认 `stamp` 仍是最新的时刻。
    checked: Instant,
}

/// 最近一次没有读出来的索引。
///
/// 只对在 `checked` 之前开始的查找有效，所以一次查找或导出只读一次；以后的查找重新读，数据库文件没有变化也一样：
/// 读不出来的原因可能不在文件的内容里（如那时打不开它），不会反映在文件的大小和时间上（#1584）。
struct FailedRead {
    account_dir: PathBuf,
    error: AppError,
    /// 开始读取的时刻。
    checked: Instant,
}

impl IndexState {
    /// 在 `since` 之后读过或确认过的索引，或者读不出它的错误；没有时为 `None`。
    fn known(&self, account_dir: &Path, since: Since) -> Option<AppResult<Arc<ImageFiles>>> {
        let read = self
            .read
            .as_ref()
            .filter(|r| r.account_dir == account_dir && since.covers(r.checked));
        if let Some(read) = read {
            return Some(Ok(Arc::clone(&read.by_md5)));
        }
        let failed = self
            .failed
            .as_ref()
            .filter(|f| f.account_dir == account_dir && since.covers(f.checked))?;
        Some(Err(failed.error.clone()))
    }

    /// 数据库文件的状态仍是 `stamp` 时，读过的索引：它在 `checked` 时是最新的。
    fn unchanged(
        &mut self,
        account_dir: &Path,
        stamp: &Stamp,
        checked: Instant,
    ) -> Option<Arc<ImageFiles>> {
        let read = self
            .read
            .as_mut()
            .filter(|r| r.account_dir == account_dir && r.stamp == *stamp)?;
        read.checked = checked;
        Some(Arc::clone(&read.by_md5))
    }
}

fn stamp_of(account_dir: &Path) -> Stamp {
    let db = account_dir.join("db_storage/hardlink/hardlink.db");
    let wal = db.with_extension("db-wal");
    [db, wal].map(|path| {
        let meta = std::fs::metadata(path).ok()?;
        Some((meta.modified().ok(), meta.len()))
    })
}

impl ServiceHub {
    /// 微信图片媒体索引中的文件；自上次读出后数据库有变化时才重新读，是否有变化在 `since` 之后最多检查一次。
    /// 没有数据库密钥（读不了）、账号没有媒体索引时为空。
    ///
    /// # Errors
    ///
    /// 索引读不出来时返回数据库层的错误，同一个 `since` 之后只读一次。
    pub(super) fn linked_image_index(
        &self,
        account_dir: &Path,
        since: Since,
    ) -> AppResult<Arc<ImageFiles>> {
        let reading = {
            let state = self.image_state.lock_or_panic();
            if let Some(known) = state.index.known(account_dir, since) {
                return known;
            }
            Arc::clone(&state.index.reading)
        };
        // 导出的媒体线程同时查找，只由一个来读；读取时不持有状态的锁。这个锁不保护数据，中毒了照样用
        let _reading = reading.lock().unwrap_or_else(PoisonError::into_inner);
        let (checked, stamp) = (Instant::now(), stamp_of(account_dir));
        {
            let mut state = self.image_state.lock_or_panic();
            if let Some(known) = state.index.known(account_dir, since) {
                return known;
            }
            if let Some(by_md5) = state.index.unchanged(account_dir, &stamp, checked) {
                return Ok(by_md5);
            }
        }
        let read = self.read_image_index();
        let account_dir = account_dir.to_path_buf();
        let mut state = self.image_state.lock_or_panic();
        match read {
            Ok(by_md5) => {
                let by_md5 = Arc::new(by_md5);
                state.index.read = Some(LinkedImages {
                    account_dir,
                    stamp,
                    by_md5: Arc::clone(&by_md5),
                    checked,
                });
                state.index.failed = None;
                Ok(by_md5)
            }
            Err(error) => {
                state.index.failed = Some(FailedRead {
                    account_dir,
                    error: error.clone(),
                    checked,
                });
                Err(error)
            }
        }
    }

    /// 从数据库读出索引；没有数据库密钥、账号没有媒体索引时为空。
    fn read_image_index(&self) -> AppResult<ImageFiles> {
        let key = self.profile()?.decrypt_key.as_deref().unwrap_or_default();
        if key.trim().is_empty() {
            return Ok(ImageFiles::new());
        }
        read_or_absent(self.open_wcdb()?.image_hardlink_index())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppContext, ConfigStore};
    use weflow_native::fixture::{Fixture, HardlinkSpec, TestDir};

    const MD5: &str = "0123456789abcdef0123456789abcdef";

    fn account(tag: &str) -> (TestDir, ServiceHub, Fixture) {
        let root = TestDir::new(&format!("weflow-image-index-{tag}"));
        let fixture = Fixture::standard(&root.join("data"));
        fixture.hardlink_db(&[HardlinkSpec::image(MD5, "a.dat", "talker", "2020-01")]);
        let ctx = AppContext {
            home_dir: root.join("home"),
            config_path: root.join("home/config.json"),
            version: "test".into(),
        };
        let mut config = ConfigStore::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.db_path = Some(fixture.account_dir.to_string_lossy().into_owned());
        profile.decrypt_key = Some(fixture.key_hex());
        profile.wxid = Some("wxid_me_ab12".into());
        (root, ServiceHub::new(ctx, config), fixture)
    }

    /// 读不出来的索引，在同一次查找或导出里不再读；以后的查找重新读，读出来的保留着。
    #[test]
    fn a_failed_read_is_kept_for_the_lookups_already_begun() {
        let (_root, hub, fixture) = account("failed");
        let dir = &fixture.account_dir;
        let path = fixture.db_storage().join("hardlink/hardlink.db");
        let whole = std::fs::read(&path).unwrap();
        let broken: Vec<u8> = whole.iter().map(|b| b ^ 0xff).collect();
        let read = |since| hub.linked_image_index(dir, since).map(|index| index.len());
        let same_time = |bytes: &[u8]| {
            let at = std::fs::metadata(&path).unwrap().modified().unwrap();
            std::fs::write(&path, bytes).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(at).unwrap();
        };

        same_time(&broken);
        let export = Since::now();
        assert_eq!(read(export).unwrap_err().code, "native_error");
        same_time(&whole);
        assert_eq!(read(export).unwrap_err().code, "native_error");
        assert_eq!(read(Since::now()).unwrap(), 1);
        // 别的查找在这次导出开始之后读出来了，导出也用它
        assert_eq!(read(export).unwrap(), 1);

        // 文件没有变化时不重新读
        let kept = hub.linked_image_index(dir, Since::now()).unwrap();
        let again = hub.linked_image_index(dir, Since::now()).unwrap();
        assert!(Arc::ptr_eq(&kept, &again));
    }

    /// 同时查找的线程只读一次，都得到同一次读取的结果。
    #[test]
    fn lookups_at_once_share_one_read() {
        let (_root, hub, fixture) = account("at-once");
        let since = Since::now();
        let found: Vec<Arc<ImageFiles>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| hub.linked_image_index(&fixture.account_dir, since)))
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().unwrap().unwrap())
                .collect()
        });
        assert!(found.iter().all(|index| Arc::ptr_eq(index, &found[0])));
    }
}
