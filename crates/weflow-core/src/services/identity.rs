//! 账号是谁、文件在哪里、联系人叫什么：各领域的服务都要用，放在这里，各领域不必为此互相调用。

use std::collections::HashMap;
use std::path::PathBuf;

use super::*;
use crate::config::{
    account_folder_name, account_name, account_wxid, clean_account_dir_name, expand_home, is_path,
};
use crate::owner::Owner;
use crate::read_failures::or_absent;
use crate::sns::CachedContact;

impl ServiceHub {
    // ── 账号 ──

    /// 账号自己：写出它的 id，判断一个 id 是不是它。没有配置账号时为空。
    pub fn owner(&self) -> Owner {
        Owner::configured(
            self.configured_db_path().as_deref(),
            &self.configured_wxid().unwrap_or_default(),
        )
    }

    /// 账号的裸 wxid（[`Owner::wxid`]），没有配置时为空：写出账号自己的 id、按它查找时用。
    /// 判断一个 id 是不是账号自己用 [`Self::owner`]。
    pub(super) fn my_wxid_cleaned(&self) -> String {
        account_wxid(
            self.configured_db_path().as_deref(),
            &self.configured_wxid().unwrap_or_default(),
        )
    }

    /// 账号没有去过后缀的名称（[`account_name`]），没有配置时为空：用
    /// [`names_account`](weflow_native::db::names_account) 和它比较，判断一个 id 是不是账号自己（#1559）。
    pub(super) fn own_account_name(&self) -> String {
        account_name(
            self.configured_db_path().as_deref(),
            &self.configured_wxid().unwrap_or_default(),
        )
    }

    /// 档案的 wxid 写成账号目录的路径时，去掉后缀的路径；找不到账号目录时为 `None`。WeFlow 8.0.0
    /// 及更早的版本把它当作账号的裸 wxid，按它写见解记录和群提示（#1663）。
    ///
    /// 可能是另一个账号的不算：去掉后缀后是一个名字的（`wxid_me_ab12/../wxid_bob_cd34` 得到 `wxid_me`），
    /// 以及 `db_path` 就是账号目录、`wxid` 却是别的账号目录的路径时（读的是前者）。
    pub(super) fn legacy_path_id(&self) -> Option<String> {
        let configured = self.configured_wxid()?;
        let configured = configured.trim();
        let owner = self.owner();
        if !is_path(configured) || owner.name() == configured {
            return None;
        }
        let path = expand_home(&self.configured_db_path()?).join(configured);
        let leads_to = account_folder_name(&path)?;
        if leads_to != owner.name() && clean_account_dir_name(&leads_to) != owner.wxid() {
            return None;
        }
        Some(clean_account_dir_name(configured)).filter(|id| is_path(id))
    }

    /// 按档案找到的账号目录，不需要数据库密钥（有时用它分清形似的目录，见 [`Self::profile_account_dir`]）：
    /// 媒体、图片密钥和取密钥的功能从这里读微信的文件。
    ///
    /// 档案没有数据库路径或账号，或者目录不存在时返回配置错误。打开数据库所用的目录见 [`Self::account_dir`]。
    pub(super) fn account_dir_only(&self) -> AppResult<PathBuf> {
        let profile = self.profile()?;
        let db_path = profile
            .db_path
            .clone()
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| AppError::config("no account or database path configured"))?;
        let wxid = profile
            .wxid
            .clone()
            .filter(|w| !w.trim().is_empty())
            .ok_or_else(|| AppError::config("no account or database path configured"))?;
        let dir = self.profile_account_dir(&db_path, &wxid);
        if dir.exists() {
            Ok(dir)
        } else {
            Err(AppError::config("account directory not found"))
        }
    }

    // ── 路径 ──

    /// 缓存目录；不存在时在这里创建，只有所有者能访问：放进去的解密后的图片、语音等文件沿用目录的保护（#812）。
    pub(super) fn cache_base(&self) -> PathBuf {
        let base = self
            .profile()
            .ok()
            .and_then(|p| p.cache_path.clone())
            .filter(|p| !p.trim().is_empty())
            .map(|p| expand_home(&p))
            .unwrap_or_else(|| self.ctx.cache_dir());
        // 在 `sudo` 下运行时，调用者的缓存目录仍归调用者所有（#855）
        crate::sudo_caller::adopt(&base);
        if !base.exists() {
            // 建不了目录时不在这里报错，由往里写文件的地方报告
            let _ = crate::private_files::create_dir_all(&base);
        }
        base
    }

    // ── 联系人 ──

    /// `usernames` 中每个人在账号里的显示名，取自数据库（#1017）：备注，没有时依次用昵称、微信号和用户名本身。
    /// 读不出联系人时为空，供显示用；写进导出的用 [`Self::read_contact_names`]。
    pub(super) fn contact_names(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> HashMap<String, String> {
        self.read_contact_names(wcdb, usernames).unwrap_or_default()
    }

    /// 同 [`Self::contact_names`]；账号没有联系人数据库时为空。
    ///
    /// # Errors
    ///
    /// 读不出联系人时返回数据库层的错误。
    pub(super) fn read_contact_names(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> AppResult<HashMap<String, String>> {
        if usernames.is_empty() {
            return Ok(HashMap::new());
        }
        read_or_absent(wcdb.display_names(usernames))
    }

    /// `usernames` 中有头像的人的头像地址；读不出联系人时为空，供显示用。
    pub(super) fn contact_avatars(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> HashMap<String, String> {
        self.read_contact_avatars(wcdb, usernames)
            .unwrap_or_default()
    }

    /// 同 [`Self::contact_avatars`]；账号没有联系人数据库时为空。
    ///
    /// # Errors
    ///
    /// 读不出联系人时返回数据库层的错误。
    pub(super) fn read_contact_avatars(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> AppResult<HashMap<String, String>> {
        if usernames.is_empty() {
            return Ok(HashMap::new());
        }
        read_or_absent(wcdb.avatar_urls(usernames))
    }

    /// [`Self::contact_names`] 和 [`Self::contact_avatars`]。
    pub(super) fn names_and_avatars(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> (HashMap<String, String>, HashMap<String, String>) {
        (
            self.contact_names(wcdb, usernames),
            self.contact_avatars(wcdb, usernames),
        )
    }

    /// 把 [`Self::names_and_avatars`] 合成每个用户名一项。
    pub(super) fn contact_book(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> HashMap<String, CachedContact> {
        let (names, avatars) = self.names_and_avatars(wcdb, usernames);
        book_of(names, avatars)
    }

    /// 把 [`Self::read_contact_names`] 和 [`Self::read_contact_avatars`] 合成每个用户名一项。
    ///
    /// # Errors
    ///
    /// 读不出联系人时返回数据库层的错误。
    pub(super) fn read_contact_book(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        usernames: &[String],
    ) -> AppResult<HashMap<String, CachedContact>> {
        Ok(book_of(
            self.read_contact_names(wcdb, usernames)?,
            self.read_contact_avatars(wcdb, usernames)?,
        ))
    }

    /// 群聊里 `id → 群昵称` 的原始对应表；数据库打不开或读不出时为空。
    pub fn group_nicknames_pub(&self, chatroom_id: &str) -> Vec<(String, String)> {
        let Ok(wcdb) = self.open_wcdb() else {
            return Vec::new();
        };
        wcdb.group_nicknames(chatroom_id)
            .unwrap_or_default()
            .into_iter()
            .collect()
    }
}

/// 从数据库层读到的 `result` 的 [`or_absent`]。
///
/// # Errors
///
/// 数据库读不出来时返回数据库层的错误。
pub(super) fn read_or_absent<T: Default>(result: anyhow::Result<T>) -> AppResult<T> {
    or_absent(result.map_err(AppError::from_native))
}

/// 显示名和头像地址合成的每个用户名一项。
fn book_of(
    names: HashMap<String, String>,
    avatars: HashMap<String, String>,
) -> HashMap<String, CachedContact> {
    let mut book: HashMap<String, CachedContact> = HashMap::new();
    for (username, name) in names {
        book.entry(username).or_default().display_name = Some(name);
    }
    for (username, url) in avatars {
        book.entry(username).or_default().avatar_url = Some(url);
    }
    book
}
