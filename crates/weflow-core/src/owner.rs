//! 账号自己（[`Owner`]），以及两个 id 是不是同一个人（[`same_wxid`]）。
//!
//! 消息和联系人里的 id 都是裸 wxid，是不是同一个人直接比较。只有账号自己还有另一个写法，即带后缀的账号目录名，
//! 所以判断一个 id 是不是账号自己只用 [`Owner::is`]：给别人的 id 去后缀，会把 `lily` 和 `lily_2000`
//! 当成同一个人（#1589）。

use weflow_native::db::names_account;

use crate::config::{account_name, account_wxid_named};

/// 两个裸 wxid 是不是同一个人：相等，忽略首尾空白和大小写；空的和谁都不是。
pub fn same_wxid(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim(), b.trim());
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

/// 用在文件名里的账号 id `wxid`：ASCII 字母、数字、`_` 和 `-` 以外的字符换成 `_`。微信的 ID 只有这些字符，保持原样；
/// 档案的 `wxid` 写成路径时（#1661）得到的也是一个文件名的一部分，不会指到别的文件夹。
pub(crate) fn in_file_name(wxid: &str) -> String {
    wxid.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 数据所属的账号：写出它的 id，判断一个 id 是不是它。没有配置账号时为空（[`Owner::default`]），哪个 id 都不是它。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Owner {
    wxid: String,
    name: String,
}

impl Owner {
    /// 档案中的数据目录 `db_path` 和 `wxid`（裸 wxid 或账号目录名）所说的账号。
    pub(crate) fn configured(db_path: Option<&str>, wxid: &str) -> Self {
        let name = account_name(db_path, wxid);
        Self {
            wxid: account_wxid_named(&name, wxid),
            name,
        }
    }

    /// 裸 wxid，没有配置账号时为空：写出账号自己的 id、按它查找时用。
    pub fn wxid(&self) -> &str {
        &self.wxid
    }

    /// 没有去过后缀的名称（[`account_name`]）：账号目录名，找不到账号目录时为配置的 wxid。
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// `id` 是不是账号自己：裸 wxid 或账号目录名，忽略首尾空白和大小写。
    pub fn is(&self, id: &str) -> bool {
        names_account(&self.name, id) || same_wxid(&self.wxid, id)
    }

    /// 两个 id 是不是同一个人：[`same_wxid`]，或者都是账号自己（[`Owner::is`]）。
    pub fn same_person(&self, a: &str, b: &str) -> bool {
        same_wxid(a, b) || (self.is(a) && self.is(b))
    }
}

/// 不知道账号目录、只知道裸 wxid 时的账号。
impl From<&str> for Owner {
    fn from(wxid: &str) -> Self {
        let wxid = wxid.trim().to_string();
        Self {
            name: wxid.clone(),
            wxid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 账号 `id` 的目录名为 `id` 加上 `_ab12` 时的账号，档案里写 `wxid`。
    fn owner(id: &str, wxid: &str) -> Owner {
        let root = weflow_native::fixture::TestDir::new("weflow-owner");
        let folder = root.join(format!("{id}_ab12"));
        std::fs::create_dir_all(folder.join("db_storage")).unwrap();
        Owner::configured(root.to_str(), wxid)
    }

    #[test]
    fn an_account_is_its_id_and_its_folder_name_whichever_is_configured() {
        for (id, others) in [
            ("wxid_me", ["wxid_me2", "wxid_m"]),
            ("lily", ["lily_2000", "lily_1998"]),
            ("lily_1998", ["lily", "lily_2000"]),
        ] {
            let folder = format!("{id}_ab12");
            for configured in [id, folder.as_str()] {
                let owner = owner(id, configured);
                assert_eq!(owner.wxid(), id, "{configured}");
                assert_eq!(owner.name(), folder, "{configured}");
                for own in [id, folder.as_str(), &format!(" {} ", id.to_uppercase())] {
                    assert!(owner.is(own), "{own} of {configured}");
                    assert!(owner.same_person(own, &folder) && owner.same_person(id, own));
                }
                for other in others {
                    assert!(!owner.is(other), "{other} of {configured}");
                    assert!(!owner.same_person(other, id) && !owner.same_person(&folder, other));
                    assert!(owner.same_person(other, other));
                }
            }
        }
    }

    /// 找不到账号目录时，名称是配置的 wxid：分不清它是 id 还是目录名，两个都算账号自己。
    #[test]
    fn without_a_folder_a_name_like_a_folder_name_is_both_ids() {
        let owner = Owner::configured(None, "lily_1998");
        assert_eq!(owner.wxid(), "lily");
        assert!(owner.is("lily") && owner.is("lily_1998"));
        assert!(!owner.is("lily_2000") && !owner.is("lily_1998_ab12"));
        // 目录名的后缀不是 4 个字符时，去掉它得到的 id 也是账号自己
        let owner = Owner::configured(None, "wxid_me_backup");
        assert_eq!(owner.wxid(), "wxid_me");
        assert!(owner.is("wxid_me") && owner.is("wxid_me_backup"));
    }

    #[test]
    fn without_an_account_nobody_is_it() {
        for owner in [
            Owner::default(),
            Owner::from(" "),
            Owner::configured(None, ""),
        ] {
            assert!(!owner.is("") && !owner.is("wxid_me"), "{owner:?}");
            assert!(!owner.same_person("", ""), "{owner:?}");
            assert!(owner.same_person("wxid_bob", "WXID_BOB"), "{owner:?}");
        }
    }

    /// 裸 wxid：微信分配的，或者自定义的，后者可以以 `_` 加 4 个字符结尾。
    fn bare_wxid() -> impl proptest::strategy::Strategy<Value = String> {
        "wxid_[a-z0-9]{2,4}|[a-c][a-c0-9_-]{0,3}(_[a-c0-9]{4})?"
    }

    #[test]
    fn an_id_in_a_file_name_has_no_other_characters() {
        for id in ["wxid_abc123", "lily-1998", "Lily_2000"] {
            assert_eq!(in_file_name(id), id);
        }
        for (wxid, name) in [
            ("..", "__"),
            ("../../data", "______data"),
            (r"C:\x\wxid_abc", "C__x_wxid_abc"),
            ("/home/x/wxid_abc", "_home_x_wxid_abc"),
            ("微信号", "___"),
            ("", ""),
        ] {
            assert_eq!(in_file_name(wxid), name, "{wxid}");
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意两个不相等的裸 wxid 都不是同一个人，不论其中一个是不是账号自己、它们相差什么；
        /// 账号的各种写法（裸 wxid、账号目录名，不分大小写）都是账号自己。
        #[test]
        fn any_two_bare_wxids_that_differ_are_two_people(
            own in bare_wxid(),
            other in bare_wxid(),
            third in bare_wxid(),
            suffix in "[0-9a-f]{4}",
            like in "[0-9a-f]{4}",
            space in "[ \n]{0,2}",
        ) {
            let folder = format!("{own}_{suffix}");
            let owner = Owner { wxid: own.clone(), name: folder.clone() };
            for written in [&own, &folder] {
                let loud = format!("{space}{}{space}", written.to_uppercase());
                proptest::prop_assert!(owner.is(written) && owner.is(&loud), "{} of {}", loud, folder);
                proptest::prop_assert!(owner.same_person(&loud, &own), "{} of {}", loud, folder);
            }
            let shorter = own.rsplit_once('_').map_or(String::new(), |(head, _)| head.to_string());
            let near = [other, format!("{own}_{like}"), shorter];
            for other in near.iter().filter(|id| **id != own && **id != folder) {
                proptest::prop_assert!(!owner.is(other), "{} of {}", other, folder);
                for own in [&own, &folder] {
                    proptest::prop_assert!(!owner.same_person(other, own), "{} and {}", other, own);
                    proptest::prop_assert!(!owner.same_person(own, other), "{} and {}", own, other);
                }
                proptest::prop_assert_eq!(same_wxid(other, &third), *other == third);
                proptest::prop_assert_eq!(owner.same_person(&third, other), *other == third);
            }
        }
    }
}
