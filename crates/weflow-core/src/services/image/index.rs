//! 微信的媒体索引（`hardlink.db`）中图片的文件，整个读出，保留到数据库变化为止。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use super::Since;
use crate::services::ServiceHub;
use crate::sync::MutexExt;

/// 整个读出的微信媒体索引（`hardlink.db`）中的图片行，以及读取时它的数据库文件的状态：
/// 数据库或它的 WAL 有变化时重新读取。
pub(super) struct LinkedImages {
    account_dir: PathBuf,
    stamp: [Option<(Option<SystemTime>, u64)>; 2],
    by_md5: Arc<HashMap<String, Vec<PathBuf>>>,
    /// 最近一次确认 `stamp` 仍是最新的时刻。
    checked: Instant,
}

impl ServiceHub {
    /// 以 md5 为键的微信图片媒体索引；自上次读取后数据库有变化时才重新读，是否有变化在 `since` 之后最多检查一次。
    /// 没有数据库密钥时读不了，为空。
    pub(super) fn linked_image_index(
        &self,
        account_dir: &Path,
        since: Since,
    ) -> Arc<HashMap<String, Vec<PathBuf>>> {
        if let Some(cached) = self
            .image_state
            .lock_or_panic()
            .linked_images
            .as_ref()
            .filter(|c| c.account_dir == account_dir && since.covers(c.checked))
        {
            return cached.by_md5.clone();
        }
        let checked = Instant::now();
        let db = account_dir.join("db_storage/hardlink/hardlink.db");
        let stamp = [db.clone(), db.with_extension("db-wal")].map(|path| {
            std::fs::metadata(path)
                .ok()
                .map(|m| (m.modified().ok(), m.len()))
        });
        if let Some(cached) = self
            .image_state
            .lock_or_panic()
            .linked_images
            .as_mut()
            .filter(|c| c.account_dir == account_dir && c.stamp == stamp)
        {
            cached.checked = checked;
            return cached.by_md5.clone();
        }
        // 与文件夹一样，读取时不持有锁
        let by_md5 = Arc::new(
            self.open_wcdb()
                .ok()
                .and_then(|wcdb| wcdb.image_hardlink_index().ok())
                .unwrap_or_default(),
        );
        self.image_state.lock_or_panic().linked_images = Some(LinkedImages {
            account_dir: account_dir.to_path_buf(),
            stamp,
            by_md5: by_md5.clone(),
            checked,
        });
        by_md5
    }
}
