//! 按部分列出和清理 WeFlow 的缓存（`weflow cache list`、`cache clear`），
//! 以及删除当前账号的数据（`weflow cache clear-account`）。
//! 只动 WeFlow 自己的文件，从不写微信的数据。

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use weflow_native::db::names_account;

use super::chat::HINT_FILE_PREFIX;
use super::*;
use crate::config::is_account_dir;
use crate::contract::CachePart;
use crate::image::session_folder;
use crate::owner::{same_wxid, Owner};

/// `path` 下文件的总字节数和个数（`path` 是文件时就是它自己）；不存在时为 0。
pub fn disk_usage(path: &Path) -> (u64, u64) {
    WalkDir::new(path)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .fold((0, 0), |(bytes, files), e| {
            (bytes + e.metadata().map_or(0, |m| m.len()), files + 1)
        })
}

/// 名为 `name` 的文件或文件夹是不是以账号 `owner` 命名的，不区分大小写。会按它删除文件，所以宁可认不出自己的，
/// 也不把别的账号的认成自己的（#1589）：自己取名的 ID 只与 `owner` 的裸 wxid 和名称比较，不像 [`Owner::is`]
/// 那样再从名称去掉后缀。微信 ID 由 ASCII 字母、数字、`_` 和 `-` 组成，`_` 和 `-` 是不是 ID 的一部分要看是哪种 ID：
///
/// - 微信分配的 ID（[`is_assigned`]）中没有别的 `_` 和 `-`，别人自定义的微信号里也不会有它，所以它们是 ID 的边界：
///   `wxid_abc`、`wxid_abc_1a2b`、`wxid_abc-moments.json` 和 `group_my_message_counts_wxid_abc.json` 是账号
///   `wxid_abc` 的，`wxid_abc123.json` 不是；
/// - 其他 ID 由账号自己取名，`lily_1998` 和 `lily-2026` 都可能是另一个账号，所以由 ID 的字符组成的整个词是账号的
///   ID 或目录名时才是：`lily`、`lily.json`、`聊天记录 lily`、目录名 `lily_ab12` 是账号 `lily` 的。
///   群提示文件的名字先去掉它的开头。
fn is_named_after(name: &str, owner: &Owner) -> bool {
    let name = name.to_lowercase();
    if is_assigned(owner.wxid()) {
        return contains_word(&name, &owner.wxid().to_lowercase());
    }
    name.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
        .map(|word| word.strip_prefix(HINT_FILE_PREFIX).unwrap_or(word))
        .any(|word| same_wxid(word, owner.wxid()) || same_wxid(word, owner.name()))
}

/// `Images/` 下名为 `name` 的文件夹是否可能以会话命名（[`session_folder`]）：会话的 ID 是裸 wxid，或者带 `@`
/// （群、企业微信的联系人），不会是账号目录名。以账号的裸 wxid 命名的，可能是别的账号与它聊天的图片（#1657）。
fn may_be_session_folder(name: &str, owner: &Owner) -> bool {
    name.contains('@') || same_wxid(name, &session_folder(Some(owner.wxid())))
}

/// `wxid` 是否是微信分配的 ID：`wxid_` 后面只有字母和数字。
fn is_assigned(wxid: &str) -> bool {
    wxid.to_ascii_lowercase()
        .strip_prefix("wxid_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// `id` 是否出现在 `name` 中，且紧挨着的前后都不是 ASCII 字母或数字：挨着字母或数字说明是另一个更长的 ID，
/// `_`、`-`、`.` 和其他字符都是 ID 的边界。
fn contains_word(name: &str, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    let (name, id) = (name.as_bytes(), id.as_bytes());
    let part_of_id = |at: Option<&u8>| at.is_some_and(u8::is_ascii_alphanumeric);
    name.windows(id.len()).enumerate().any(|(start, window)| {
        window == id
            && !part_of_id(start.checked_sub(1).and_then(|before| name.get(before)))
            && !part_of_id(name.get(start + id.len()))
    })
}

/// 删除一个文件或文件夹；它存在并且已删掉时返回 true。
fn remove_path(path: &Path, removed: &mut Vec<String>, warnings: &mut Vec<String>) -> bool {
    if !path.exists() {
        return false;
    }
    let result = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match result {
        Ok(()) => {
            removed.push(path.to_string_lossy().to_string());
            true
        }
        Err(e) => {
            warnings.push(format!("{}: {e}", path.display()));
            false
        }
    }
}

/// `root` 下以账号命名的条目（[`is_named_after`]）。
fn matched_entries(root: &Path, owner: &Owner) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| is_named_after(&e.file_name().to_string_lossy(), owner))
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

impl ServiceHub {
    /// 清理时按它的 id 和名称认文件的账号：[`Self::owner`]，分不清配置的名字是 id 还是账号目录名时只有这个名字。
    ///
    /// 自己取名的 id 可以形似目录名。没有账号目录说明配置的 `lily_1998` 是哪一种时，账号可能就是 `lily_1998`，
    /// `lily` 是另一个账号，它的见解记录删掉后不能重新生成（#1657）。
    fn owner_of_files(&self) -> Owner {
        let owner = self.owner();
        let configured = self.configured_wxid().unwrap_or_default();
        let sure = same_wxid(owner.wxid(), &configured)
            || is_assigned(owner.wxid())
            || self.is_id_of_folder_name(owner.wxid(), &configured);
        if sure {
            owner
        } else {
            Owner::from(configured.as_str())
        }
    }

    /// 是否有账号目录说明，配置的名字 `configured` 去掉后缀得到的 `id` 就是账号的 id：目录以 `configured` 命名；
    /// 或者以 `id` 命名，配置的密钥打得开它，是这个账号改过名的目录。
    fn is_id_of_folder_name(&self, id: &str, configured: &str) -> bool {
        let Some(db_path) = self.configured_db_path().filter(|p| !p.trim().is_empty()) else {
            return false;
        };
        let dir = self.profile_account_dir(&db_path, configured);
        let Some(name) = dir.file_name().map(|name| name.to_string_lossy()) else {
            return false;
        };
        is_account_dir(&dir)
            && (same_wxid(&name, configured) || (names_account(&name, id) && self.key_opens(&dir)))
    }

    /// 存放 `part` 的文件和文件夹，存在与否都列出；不用的程序、运行中的服务没有显示的 WebUI 版本只列出存在的。
    pub fn cache_part_paths(&self, part: CachePart) -> Vec<PathBuf> {
        let base = self.cache_base();
        match part {
            CachePart::Images => vec![base.join("Images")],
            CachePart::Voices => vec![base.join("Voices")],
            CachePart::Emojis => vec![base.join("Emojis")],
            CachePart::Sns => vec![base.join("sns_cache")],
            CachePart::Analytics => vec![base.join("analytics_cache.json")],
            CachePart::Api => vec![
                base.join("api-media"),
                base.join("push-avatar-files"),
                self.serve_files_dir(),
            ],
            // 校验通过的密钥的指纹，之后的命令可以跳过较慢的校验
            CachePart::Keys => vec![self.ctx.cache_dir().join("verified-keys")],
            CachePart::Runtime => self.unused_programs(),
            // 下载的 WebUI 版本（#148），运行中的服务正在显示的除外（#1139）
            CachePart::Web => self.web_store().clearable(),
        }
    }

    /// 不用的程序：早期版本解压到 `runtime/` 的运行时目录，
    /// 以及这些版本安装在 `ffmpeg/<release>/` 的 ffmpeg（用户自己放在 `ffmpeg/` 下的文件保留）。
    fn unused_programs(&self) -> Vec<PathBuf> {
        let subfolders = |dir: PathBuf| -> Vec<PathBuf> {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            dirs.sort();
            dirs
        };
        let mut dirs = subfolders(self.ctx.home_dir.join("runtime"));
        dirs.extend(subfolders(self.ctx.home_dir.join("ffmpeg")));
        dirs
    }

    /// `weflow serve` 为没有指定 `--out` 的 `?return=file` 请求写文件的目录，
    /// 其中每个运行中的服务各有自己的文件夹（见 [`crate::serve_files`]）。
    pub fn serve_files_dir(&self) -> PathBuf {
        self.cache_base().join("serve-files")
    }

    /// `weflow cache list`：每个部分的路径、大小和文件数。
    pub fn cache_list(&self) -> Vec<crate::contract::CacheUsage> {
        CachePart::ALL
            .iter()
            .map(|&part| {
                let paths = self.cache_part_paths(part);
                let (bytes, files) = paths
                    .iter()
                    .map(|p| disk_usage(p))
                    .fold((0, 0), |(b, f), (pb, pf)| (b + pb, f + pf));
                crate::contract::CacheUsage {
                    part,
                    paths,
                    bytes,
                    files,
                }
            })
            .collect()
    }

    /// `weflow cache clear`：删除 `parts` 的文件，并清掉内存中保存的这些部分的内容。
    pub fn cache_clear(&self, parts: &[CachePart]) -> crate::contract::CacheCleared {
        let (mut removed, mut warnings) = (Vec::new(), Vec::new());
        let mut freed = 0u64;
        let serve_files = self.serve_files_dir();
        for &part in parts {
            if part == CachePart::Web {
                // 与 `web prune` 一样，保留运行中的服务正在显示的版本（#1139）
                let store = self.web_store();
                let before = disk_usage(store.root()).0;
                let (gone, failed) = store.clear();
                removed.extend(gone.iter().map(|p| p.to_string_lossy().into_owned()));
                warnings.extend(failed);
                freed += before.saturating_sub(disk_usage(store.root()).0);
                continue;
            }
            for path in self.cache_part_paths(part) {
                let (bytes, _) = disk_usage(&path);
                if path == serve_files {
                    // 保留运行中的服务的文件夹（#815）
                    let (gone, failed) = crate::serve_files::remove_unheld(&path);
                    removed.extend(gone.iter().map(|p| p.to_string_lossy().into_owned()));
                    warnings.extend(failed);
                    freed += bytes.saturating_sub(disk_usage(&path).0);
                } else if remove_path(&path, &mut removed, &mut warnings) {
                    freed += bytes;
                }
            }
            match part {
                CachePart::Images => self.image_forget_cached(),
                CachePart::Sns => self.sns_clear_memory_cache(),
                _ => {}
            }
        }
        crate::contract::CacheCleared {
            removed_paths: removed,
            freed_bytes: freed,
            warnings,
        }
    }

    /// [`Self::clear_current_account_data`] 要删除的路径，只列出存在的。
    ///
    /// 包括 WeFlow 为当前账号保存的缓存（图片、语音、表情、朋友圈、统计、群提示、密钥指纹），
    /// 账号的见解记录（以及记录文件读不出时另存的副本），和 `export_dirs` 中以账号命名的条目。
    /// 缓存的语音文件和图片的文件夹以会话命名，分不清是哪个账号的，不在其中；分不清配置的名字是 id 还是账号目录名时，
    /// 只有以这个名字命名的（`Self::owner_of_files`）。
    ///
    /// WeFlow 7.0.0 及更早版本写的、含所有账号见解记录的文件先拆分成各账号的文件（不改动任何记录），
    /// 列出的就是这个账号自己的文件。
    ///
    /// # Errors
    ///
    /// 没有设置 wxid 时返回配置错误。
    pub fn account_data_paths(&self, export_dirs: &[PathBuf]) -> AppResult<Vec<PathBuf>> {
        let owner = self.owner_of_files();
        if owner.wxid().is_empty() {
            return Err(AppError::config(
                "no current account configured: wxid is not set, so there is nothing to clear",
            ));
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut add = |path: PathBuf| {
            if path.exists() && !paths.contains(&path) {
                paths.push(path);
            }
        };
        let base = self.cache_base();
        let (images, voices) = (self.image_cache_root(), self.voice_cache_dir());
        for root in [&base, &voices, &base.join("Emojis")] {
            add(root.join(owner.wxid()));
            matched_entries(root, &owner)
                .into_iter()
                // 缓存的语音文件以会话命名：以账号的 ID 开头的可能是别的账号与它聊天的（#1652）
                .filter(|path| *root != voices || path.is_dir())
                .for_each(&mut add);
        }
        matched_entries(&images, &owner)
            .into_iter()
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| !may_be_session_folder(&name.to_string_lossy(), &owner))
            })
            .for_each(&mut add);
        // 统计和密钥指纹的文件不分账号，删掉不会丢别的账号的东西：前者没有代码读写，后者没有时只是再校验一次密钥
        add(base.join("analytics_cache.json"));
        // `cache_path` 指向别的目录时，主目录的缓存里还有群提示（#1013）
        if let Some(path) = self.legacy_hint_path(owner.wxid()) {
            add(path);
        }
        // 校验通过的密钥的指纹（档案里的密钥随账号设置一起清除）
        add(self.ctx.cache_dir().join("verified-keys"));
        let home = &self.ctx.home_dir;
        crate::insight::split_legacy_records(home);
        let scope = crate::insight::account_scope(owner.wxid());
        let records = crate::insight::records_file(home, &scope);
        let set_aside = crate::insight::set_aside_records_files(&records);
        add(records);
        set_aside.into_iter().for_each(&mut add);
        for dir in export_dirs {
            matched_entries(dir, &owner).into_iter().for_each(&mut add);
        }
        Ok(paths)
    }

    /// 删除 [`Self::account_data_paths`] 列出的路径。
    ///
    /// 之后由调用方重置档案的账号设置。
    ///
    /// # Errors
    ///
    /// 同 [`Self::account_data_paths`]；删不掉的路径写进结果的 `warnings`，不算失败。
    pub fn clear_current_account_data(
        &self,
        export_dirs: &[PathBuf],
    ) -> AppResult<crate::contract::AccountCleared> {
        let paths = self.account_data_paths(export_dirs)?;
        let (mut removed, mut warnings) = (Vec::new(), Vec::new());
        for path in &paths {
            remove_path(path, &mut removed, &mut warnings);
        }
        self.sns_clear_memory_cache();
        self.image_forget_cached();
        Ok(crate::contract::AccountCleared {
            removed_paths: removed,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cache_part_is_written_by_the_name_cache_clear_takes() {
        for part in CachePart::ALL {
            assert_eq!(serde_json::to_value(part).unwrap(), part.name());
        }
    }

    /// 账号目录名为 `folder` 的账号。
    fn owner(folder: &str) -> Owner {
        Owner::configured(None, folder)
    }

    /// WeFlow 为账号写的名字（缓存的文件夹、以账号命名的文件、群提示文件），以及导出目录里以账号命名的。
    #[test]
    fn names_with_the_account_id_are_of_the_account() {
        let assigned = owner("wxid_abc_1a2b");
        for name in [
            "wxid_abc",
            "WXID_ABC_1a2b",
            "export-wxid_abc-2026",
            "wxid_abc_xxxx",
            "wxid_abc-moments.json",
            "wxid_abc.json",
            "group_my_message_counts_wxid_abc.json",
            "聊天记录wxid_abc",
            // 第一个 `wxid_abc` 是更长的 ID 的一部分，第二个是独立的
            "wxid_abcd-wxid_abc.json",
        ] {
            assert!(is_named_after(name, &assigned), "{name}");
        }
        let chosen = owner("lily_ab12");
        for name in [
            "lily",
            "LILY_AB12",
            "lily.json",
            "lily_ab12.zip",
            "group_my_message_counts_lily.json",
            "聊天记录lily",
            "lily (2).html",
            "chats of lily 2026.json",
        ] {
            assert!(is_named_after(name, &chosen), "{name}");
        }
    }

    #[test]
    fn names_with_a_longer_id_are_of_another_account() {
        for (folder, names) in [
            (
                "wxid_abc_1a2b",
                &[
                    "wxid_abc123.json",
                    "xwxid_abc",
                    "wxid_abcd_1a2b",
                    "2wxid_abc.json",
                    "wxid_other",
                    "",
                ][..],
            ),
            // 自己取名的 ID：`_` 和 `-` 后面的也可能是另一个账号的 ID（#1589）
            (
                "lily_ab12",
                &[
                    "lily_1998-moments.json",
                    "lily_1998",
                    "lily_1998_ab12",
                    "lily_ab12_ab12",
                    "lily-2026.json",
                    "group_my_message_counts_lily_1998.json",
                    "chat_lily.json",
                    "lilyan.json",
                    "lily2",
                    "",
                ],
            ),
            (
                "lily_1998_ab12",
                &[
                    "lily",
                    "lily.json",
                    "lily_ab12",
                    "lily_2000",
                    "group_my_message_counts_lily.json",
                ],
            ),
        ] {
            for name in names {
                assert!(!is_named_after(name, &owner(folder)), "{name} of {folder}");
            }
        }
        assert!(!is_named_after("wxid_abc", &Owner::default()));
        assert!(!is_named_after("", &Owner::default()));
        // 分不清是 id 还是目录名的名字：去掉后缀的可能是另一个账号的（#1657）
        for (unsure, stripped) in [("lily_1998", "lily"), ("lily_a-b1", "lily")] {
            let owner = Owner::from(unsure);
            assert!(is_named_after(&format!("{unsure}.json"), &owner));
            for name in [stripped, "lily.json", "group_my_message_counts_lily.json"] {
                assert!(!is_named_after(name, &owner), "{name} of {unsure}");
            }
        }
    }

    /// `Images/` 的文件夹以会话命名，会话的 ID 是裸 wxid 或者带 `@`；账号目录名不会是会话的（#1657）。
    #[test]
    fn a_folder_of_images_named_after_the_account_s_id_may_be_a_conversation_s() {
        let may_be = |name: &str, folder: &str| may_be_session_folder(name, &owner(folder));
        for (name, folder) in [
            ("wxid_abc", "wxid_abc_1a2b"),
            ("WXID_ABC", "wxid_abc_1a2b"),
            ("lily", "lily_ab12"),
            ("lily@openim", "lily_ab12"),
            ("123@chatroom", "lily_ab12"),
        ] {
            assert!(may_be(name, folder), "{name} of {folder}");
        }
        for (name, folder) in [
            ("wxid_abc_1a2b", "wxid_abc_1a2b"),
            ("lily_ab12", "lily_ab12"),
            ("图片 lily", "lily_ab12"),
        ] {
            assert!(!may_be(name, folder), "{name} of {folder}");
        }
    }

    /// 裸 wxid：微信分配的，或者自己取名的，后者可以以 `_` 加 4 个字符结尾、含有 `-`。
    fn bare_wxid() -> impl proptest::strategy::Strategy<Value = String> {
        "wxid_[a-c0-9]{1,3}|[a-c][a-c0-9_-]{0,3}(_[a-c0-9]{4})?"
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(1024))]

        /// 任意两个不相等的裸 wxid：以其中一个的 ID 或目录名命名的文件和文件夹、它的群提示文件，
        /// 以及名字以它开头的语音和导出，都不算另一个账号的；前两种都算它自己的。
        #[test]
        fn any_file_of_one_account_is_never_of_another(
            own in bare_wxid(),
            other in bare_wxid(),
            like in "[a-c0-9]{4}",
            suffixes in proptest::array::uniform2("[0-9a-f]{4}"),
        ) {
            let [own_folder, other_folder] = [&own, &other].map(|id| {
                let suffix = if *id == own { &suffixes[0] } else { &suffixes[1] };
                format!("{id}_{suffix}")
            });
            let me = owner(&own_folder);
            let names_of = |id: &str, folder: &str| [
                id.to_string(),
                id.to_uppercase(),
                folder.to_string(),
                format!("{id}.json"),
                format!("{folder}.zip"),
                format!("group_my_message_counts_{id}.json"),
                format!("聊天记录{id}"),
            ];
            for name in names_of(&own, &own_folder) {
                proptest::prop_assert!(is_named_after(&name, &me), "{} of {}", name, own_folder);
            }
            // 分不清是 id 还是目录名时只有这个名字，去掉后缀的 id 是另一个账号的
            let unsure = Owner::from(own.as_str());
            proptest::prop_assert!(is_named_after(&own, &unsure), "{}", own);
            let stripped = own.rsplit_once('_').map_or("", |(head, _)| head);
            if !stripped.is_empty() && stripped != "wxid" {
                for name in names_of(stripped, &format!("{stripped}_{like}")) {
                    if !name.eq_ignore_ascii_case(&own) && name != format!("{own}.zip") {
                        proptest::prop_assert!(!is_named_after(&name, &unsure), "{} of {}", name, own);
                    }
                }
            }
            // 一个账号的目录名恰好是另一个账号的 ID 或目录名时，只看名字分不清
            let mut others = vec![(other, other_folder)];
            if !own.starts_with("wxid_") {
                let longer = format!("{own}_{like}");
                others.push((longer.clone(), format!("{longer}_{}", suffixes[1])));
            }
            for (id, folder) in others {
                if [&id, &folder].iter().any(|name| **name == own || **name == own_folder) {
                    continue;
                }
                for name in names_of(&id, &folder).into_iter().chain([
                    format!("{id}_1700000000_1.wav"),
                    format!("{id}-moments.json"),
                ]) {
                    proptest::prop_assert!(!is_named_after(&name, &me), "{} of {}", name, own_folder);
                }
            }
        }
    }
}
