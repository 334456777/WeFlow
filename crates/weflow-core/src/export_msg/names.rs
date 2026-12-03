//! 消息是谁发的、该怎么称呼：联系人、名字簿、显示偏好和群昵称。

use std::collections::{HashMap, HashSet};

use weflow_native::contact::Contact;

/// 联系人的各个名字；联系人没有的字段为空。
#[derive(Clone, Debug, Default)]
pub struct ContactInfo {
    /// 用户名（wxid）。
    pub username: String,
    /// 联系人给自己起的昵称。
    pub nickname: String,
    /// 账号所有者给联系人的备注。
    pub remark: String,
    /// 微信号。
    pub alias: String,
    /// 联系人表里这一行的 `local_type`，好友为 1；行里没有时为 0。
    pub local_type: i64,
}

impl ContactInfo {
    /// 联系人表的行 `contact` 中的各个名字；行里没有用户名时用 `username`。
    pub fn of(username: &str, contact: Contact) -> Self {
        ContactInfo {
            username: if contact.username.is_empty() {
                username.to_string()
            } else {
                contact.username
            },
            nickname: contact.nick_name,
            remark: contact.remark,
            alias: contact.alias,
            local_type: contact.local_type.unwrap_or(0),
        }
    }

    /// 与 WCDB 取显示名的结果相同：依次取备注、昵称、微信号，都没有时为用户名。
    pub fn display_name(&self) -> String {
        if !self.remark.is_empty() {
            self.remark.clone()
        } else if !self.nickname.is_empty() {
            self.nickname.clone()
        } else if !self.alias.is_empty() {
            self.alias.clone()
        } else {
            self.username.clone()
        }
    }
}

/// 按用户名查联系人的加载函数：不认识的联系人为 `None`，读不出联系人时是错误。
type Loader<'a> = Box<dyn FnMut(&str) -> anyhow::Result<Option<ContactInfo>> + 'a>;

/// 导出时要取名字的联系人：每个只用加载函数查一次，查到的结果留下来。
///
/// 读不出的联系人当作不认识，导出写完后由 [`check`](Self::check) 报告：名字都成了 wxid 的导出不算完成（#1534）。
pub struct NameBook<'a> {
    cache: HashMap<String, Option<ContactInfo>>,
    loader: Loader<'a>,
    /// 加载函数第一次返回的错误。
    failed: Option<anyhow::Error>,
}

/// 只显示已经查过的联系人；加载函数是闭包，不显示。
impl std::fmt::Debug for NameBook<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NameBook")
            .field("cache", &self.cache)
            .finish_non_exhaustive()
    }
}

impl<'a> NameBook<'a> {
    /// 名字簿：联系人第一次被问到时用 `loader` 查找。
    pub fn new(loader: impl FnMut(&str) -> anyhow::Result<Option<ContactInfo>> + 'a) -> Self {
        NameBook {
            cache: HashMap::new(),
            loader: Box::new(loader),
            failed: None,
        }
    }

    /// 测试用：从现成的表里查联系人的名字簿。
    #[cfg(test)]
    pub(super) fn from_map(map: HashMap<String, ContactInfo>) -> NameBook<'static> {
        NameBook::new(move |u| Ok(map.get(u).cloned()))
    }

    /// 联系人 `username`；加载函数不知道或者读不出时为 `None`，这个结果也会留下来。
    pub fn get(&mut self, username: &str) -> Option<ContactInfo> {
        if let Some(found) = self.cache.get(username) {
            return found.clone();
        }
        let loaded = (self.loader)(username).unwrap_or_else(|e| {
            self.failed.get_or_insert(e);
            None
        });
        self.cache.insert(username.to_string(), loaded.clone());
        loaded
    }

    /// 到目前为止问到的联系人是不是都读得出。
    ///
    /// # Errors
    ///
    /// 有联系人读不出时返回加载函数第一次给出的错误，之后不再返回。
    pub fn check(&mut self) -> anyhow::Result<()> {
        self.failed.take().map_or(Ok(()), Err)
    }

    /// `username` 的 [`ContactInfo::display_name`]；加载函数不知道这个联系人时为 `username` 本身。
    pub fn display_name(&mut self, username: &str) -> String {
        match self.get(username) {
            Some(c) => c.display_name(),
            None => username.to_string(),
        }
    }
}

/// 导出时发送者显示哪个名字（`export messages --display-name`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayPref {
    /// 依次取群昵称、备注、昵称、wxid。
    GroupNickname,
    /// 依次取备注、昵称、wxid。
    Remark,
    /// 先取昵称，没有时取 wxid。
    Nickname,
}

impl DisplayPref {
    /// 读取 `group-nickname`、`remark` 或 `nickname`；其他值为 `None`。
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "group-nickname" => Some(Self::GroupNickname),
            "remark" => Some(Self::Remark),
            "nickname" => Some(Self::Nickname),
            _ => None,
        }
    }

    /// 按偏好的顺序取第一个不为空的名字。
    pub fn pick(self, wxid: &str, nickname: &str, remark: &str, group_nickname: &str) -> String {
        let first = |vals: &[&str]| {
            vals.iter()
                .find(|v| !v.is_empty())
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        match self {
            Self::GroupNickname => first(&[group_nickname, remark, nickname, wxid]),
            Self::Remark => first(&[remark, nickname, wxid]),
            Self::Nickname => first(&[nickname, wxid]),
        }
    }
}

/// 先去掉控制字符、再去掉首尾空白的群昵称；只剩引号、逗号、顿号和 `@` 时为空。规范化过的再规范化不变（#1560）。
/// 导出、聊天窗口和群面板都按这一条规则读取成员的群昵称（#1266）。
pub fn normalize_group_nickname(value: &str) -> String {
    let kept: String = value
        .chars()
        .filter(|c| !(*c <= '\u{1f}' || *c == '\u{7f}'))
        .collect();
    let cleaned = kept.trim();
    if cleaned.chars().all(|c| ",\"'“”‘’，、@".contains(c)) {
        return String::new();
    }
    cleaned.to_string()
}

/// 只保留群昵称没有歧义的身份：身份不分大小写，规范化（见 [`normalize_group_nickname`]）后只有一种群昵称。
pub fn build_trusted_group_nicknames(
    entries: impl IntoIterator<Item = (String, String)>,
) -> HashMap<String, String> {
    let mut buckets: HashMap<String, HashSet<String>> = HashMap::new();
    for (id, nick) in entries {
        let identity = id.trim().to_lowercase();
        if identity.is_empty() {
            continue;
        }
        let nickname = normalize_group_nickname(&nick);
        if nickname.is_empty() {
            continue;
        }
        buckets.entry(identity).or_default().insert(nickname);
    }
    buckets
        .into_iter()
        .filter_map(|(k, v)| {
            if v.len() == 1 {
                v.into_iter().next().map(|n| (k, n))
            } else {
                None
            }
        })
        .collect()
}

/// `candidates` 这些身份在 `map` 中的群昵称：都没有，或者有两个不同的群昵称时为空。
pub fn resolve_group_nickname(map: &HashMap<String, String>, candidates: &[&str]) -> String {
    let mut resolved = String::new();
    let mut seen: Vec<&str> = Vec::new();
    for c in candidates {
        let t = c.trim();
        if t.is_empty() || seen.contains(&t) {
            continue;
        }
        seen.push(t);
        let id = t.to_lowercase();
        let nick = normalize_group_nickname(map.get(&id).map(String::as_str).unwrap_or(""));
        if nick.is_empty() {
            continue;
        }
        if resolved.is_empty() {
            resolved = nick;
        } else if resolved != nick {
            return String::new();
        }
    }
    resolved
}

/// 导出写出的消息发送者的各个名字。
#[derive(Clone, Debug, Default)]
pub struct Profile {
    /// 发送者的 wxid；消息里没有写时为 `unknown`。
    pub wxid: String,
    /// 发送者的昵称；没有时取消息给出的名字，再没有时为 wxid。
    pub nickname: String,
    /// 账号所有者给发送者的备注；没有时为空。
    pub remark: String,
    /// 发送者的群昵称；没有时或在私聊中为空。
    pub group_nickname: String,
    /// 按导出的 [`DisplayPref`] 显示的名字。
    pub display_name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_nickname_rules() {
        let map = build_trusted_group_nicknames(vec![
            ("WXID_A".into(), "Alpha".into()),
            ("wxid_a".into(), "Alpha".into()),
            ("wxid_b".into(), "X".into()),
            ("wxid_b".into(), "Y".into()),
            ("wxid_c".into(), "，，".into()),
        ]);
        assert_eq!(resolve_group_nickname(&map, &["wxid_a"]), "Alpha");
        assert_eq!(resolve_group_nickname(&map, &["wxid_b"]), "");
        assert_eq!(resolve_group_nickname(&map, &["wxid_c"]), "");
        assert_eq!(DisplayPref::GroupNickname.pick("w", "n", "r", "g"), "g");
        assert_eq!(DisplayPref::Remark.pick("w", "n", "", "g"), "n");
        assert_eq!(DisplayPref::parse("nickname"), Some(DisplayPref::Nickname));
    }

    /// 性质测试用的群昵称：名字、只有标点的、空的，前后和中间有空白和控制字符。
    fn nickname() -> impl proptest::strategy::Strategy<Value = String> {
        use proptest::prelude::*;
        prop_oneof![
            3 => prop::sample::select(&["Alpha", "Beta", "小明", " Alpha ", "@小明", "a b"][..]).prop_map(str::to_string),
            1 => prop::sample::select(&["", " ", "@", "，、", "\"'", "“”"][..]).prop_map(str::to_string),
            1 => "[ a@，\"中\u{3000}\u{1}\u{7f}]{0,5}",
        ]
    }

    /// 性质测试用的成员与群昵称：身份只有几个，大小写和空白不同，所以常常重复。
    fn members() -> impl proptest::strategy::Strategy<Value = Vec<(String, String)>> {
        use proptest::prelude::*;
        let id = prop::sample::select(
            &[
                "wxid_a", "WXID_A", " wxid_a", "wxid_b", "Wxid_B", "wxid_c", "", " ",
            ][..],
        );
        prop::collection::vec((id.prop_map(str::to_string), nickname()), 0..8)
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(512))]

        /// 任意群昵称规范化一次就到底：再规范化不变，没有控制字符，首尾没有空白，不是只有标点（#1560）。
        #[test]
        fn any_group_nickname_is_normalized_once_for_all(raw in nickname()) {
            let name = normalize_group_nickname(&raw);
            proptest::prop_assert_eq!(&normalize_group_nickname(&name), &name);
            proptest::prop_assert_eq!(name.trim(), name.as_str());
            proptest::prop_assert!(name.is_empty() || name.chars().any(|c| !",\"'“”‘’，、@".contains(c)));
            // 中间的字符不动
            let kept: String = raw.chars().filter(|c| !c.is_control()).collect();
            proptest::prop_assert!(kept.contains(&name), "{:?} from {:?}", name, raw);
        }

        /// 任意成员列表可信的群昵称，正是不分大小写的身份中只有一种（规范化之后）群昵称的那些；与列出的顺序无关，
        /// 规范化过的再整理一遍不变。
        #[test]
        fn any_trusted_nickname_is_the_only_one_of_its_identity(
            (entries, shuffled) in proptest::strategy::Strategy::prop_flat_map(members(), |m| {
                (
                    proptest::strategy::Just(m.clone()),
                    proptest::strategy::Strategy::prop_shuffle(proptest::strategy::Just(m)),
                )
            }),
        ) {
            let trusted = build_trusted_group_nicknames(entries.clone());
            proptest::prop_assert_eq!(&build_trusted_group_nicknames(shuffled), &trusted);
            proptest::prop_assert_eq!(&build_trusted_group_nicknames(trusted.clone()), &trusted);
            for id in ["wxid_a", "wxid_b", "wxid_c", ""] {
                let names: HashSet<String> = entries
                    .iter()
                    .filter(|(i, _)| !id.is_empty() && i.trim().eq_ignore_ascii_case(id))
                    .map(|(_, n)| normalize_group_nickname(n))
                    .filter(|n| !n.is_empty())
                    .collect();
                let only = (names.len() == 1).then(|| names.into_iter().next().unwrap());
                proptest::prop_assert_eq!(trusted.get(id), only.as_ref(), "{}", id);
            }
        }

        /// 任意候选身份找到的群昵称，与候选的顺序、重复、大小写和空白无关：它们在表中的群昵称只有一种时是它，
        /// 没有或有两种时为空。
        #[test]
        fn any_candidates_resolve_to_the_nickname_they_agree_on(
            entries in members(),
            picked in proptest::sample::subsequence(vec!["wxid_a", "wxid_b", "wxid_c", "wxid_d", ""], 0..=5),
        ) {
            let map = build_trusted_group_nicknames(entries);
            let found: HashSet<&String> = picked.iter().filter_map(|id| map.get(*id)).collect();
            let want = match found.len() {
                1 => found.into_iter().next().unwrap().clone(),
                _ => String::new(),
            };
            proptest::prop_assert_eq!(&resolve_group_nickname(&map, &picked), &want);
            let again: Vec<String> = picked
                .iter()
                .rev()
                .flat_map(|id| [format!(" {}", id.to_uppercase()), id.to_string()])
                .collect();
            let again: Vec<&str> = again.iter().map(String::as_str).collect();
            proptest::prop_assert_eq!(&resolve_group_nickname(&map, &again), &want);
        }

        /// 任意联系人的显示名都是它的一个名字，只要有用户名就不为空；按偏好取的名字同样如此，
        /// 偏好的名字为空时与下一级偏好取的相同。
        #[test]
        fn any_contact_is_shown_by_one_of_its_names(
            names in proptest::collection::vec("[a-z中 ]{0,3}", 4),
            username in "wxid_[a-z]{1,4}",
        ) {
            let [nickname, remark, alias, group] = [0, 1, 2, 3].map(|i| names[i].as_str());
            let contact = ContactInfo {
                username: username.clone(),
                nickname: nickname.into(),
                remark: remark.into(),
                alias: alias.into(),
                local_type: 1,
            };
            let shown = contact.display_name();
            let first = [remark, nickname, alias, &username].into_iter().find(|n| !n.is_empty());
            proptest::prop_assert_eq!(Some(shown.as_str()), first);
            let pick = |pref: DisplayPref| pref.pick(&username, nickname, remark, group);
            let by_nickname = if nickname.is_empty() { username.as_str() } else { nickname };
            let by_remark = if remark.is_empty() { by_nickname } else { remark };
            let by_group = if group.is_empty() { by_remark } else { group };
            proptest::prop_assert_eq!(pick(DisplayPref::Nickname), by_nickname);
            proptest::prop_assert_eq!(pick(DisplayPref::Remark), by_remark);
            proptest::prop_assert_eq!(pick(DisplayPref::GroupNickname), by_group);
            // 名字簿给出的与联系人自己的相同，问几次都一样
            let mut book = NameBook::new(|u: &str| Ok((u == username).then(|| contact.clone())));
            for _ in 0..2 {
                proptest::prop_assert_eq!(&book.display_name(&username), &shown);
                proptest::prop_assert_eq!(book.display_name("wxid_0"), "wxid_0");
            }
        }
    }

    /// 联系人表的一行给出各个名字；行里没有用户名时用给出的用户名，没有的列为空，没有 `local_type` 时为 0。
    /// 显示名依次取备注、昵称、微信号，都没有时为用户名。
    #[test]
    fn a_contact_row_gives_its_names() {
        let row = Contact {
            username: "wxid_bob".into(),
            nick_name: "Bob".into(),
            remark: "Bobby".into(),
            alias: "bob_b".into(),
            local_type: Some(1),
            ..Contact::default()
        };
        let bob = ContactInfo::of("ignored", row);
        assert_eq!(
            (
                bob.username.as_str(),
                bob.nickname.as_str(),
                bob.remark.as_str(),
                bob.alias.as_str(),
                bob.local_type
            ),
            ("wxid_bob", "Bob", "Bobby", "bob_b", 1)
        );
        assert_eq!(bob.display_name(), "Bobby");
        let alias_only = ContactInfo::of(
            "wxid_x",
            Contact {
                alias: "x_alias".into(),
                ..Contact::default()
            },
        );
        assert_eq!(
            (alias_only.username.as_str(), alias_only.local_type),
            ("wxid_x", 0)
        );
        assert_eq!(alias_only.display_name(), "x_alias");
        let nick_only = ContactInfo::of(
            "wxid_n",
            Contact {
                nick_name: "N".into(),
                ..Contact::default()
            },
        );
        assert_eq!(
            (
                nick_only.username.as_str(),
                nick_only.display_name().as_str()
            ),
            ("wxid_n", "N")
        );
        assert_eq!(
            ContactInfo::of("wxid_e", Contact::default()).display_name(),
            "wxid_e"
        );
    }

    /// 名字簿对每个用户名只问一次加载函数，查不到的结果也记下；调试输出只有查过的联系人，没有加载函数。
    #[test]
    fn a_name_book_asks_once_for_each_username() {
        let asked = std::cell::RefCell::new(Vec::new());
        let mut book = NameBook::new(|u: &str| {
            asked.borrow_mut().push(u.to_string());
            Ok((u == "wxid_bob").then(|| ContactInfo {
                username: u.into(),
                nickname: "Bob".into(),
                ..Default::default()
            }))
        });
        assert_eq!(book.display_name("wxid_bob"), "Bob");
        assert_eq!(book.display_name("wxid_bob"), "Bob");
        assert_eq!(book.display_name("wxid_gone"), "wxid_gone");
        assert!(book.get("wxid_gone").is_none());
        assert_eq!(*asked.borrow(), ["wxid_bob", "wxid_gone"]);
        let shown = format!("{book:?}");
        assert!(
            shown.starts_with("NameBook { cache: ") && shown.contains("wxid_gone"),
            "{shown}"
        );
        book.check().unwrap();
        assert_eq!(DisplayPref::parse(" remark "), Some(DisplayPref::Remark));
        assert_eq!(DisplayPref::parse("alias"), None);
        assert_eq!(DisplayPref::Nickname.pick("wxid_a", "", "R", "G"), "wxid_a");
    }

    /// 读不出的联系人显示为用户名，`check` 给出第一次的错误；不认识的联系人不是错误。
    #[test]
    fn a_contact_that_cannot_be_read_is_reported() {
        let mut book = NameBook::new(|u: &str| match u {
            "wxid_gone" => Ok(None),
            _ => Err(anyhow::anyhow!("cannot read {u}")),
        });
        assert_eq!(book.display_name("wxid_gone"), "wxid_gone");
        book.check().unwrap();
        assert_eq!(book.display_name("wxid_a"), "wxid_a");
        assert_eq!(book.display_name("wxid_b"), "wxid_b");
        assert_eq!(book.check().unwrap_err().to_string(), "cannot read wxid_a");
    }

    #[test]
    fn a_nickname_of_marks_only_is_none() {
        for none in ["", "  ", "@", "@@", "\"'", "“”", "，、", "\u{7}"] {
            assert_eq!(normalize_group_nickname(none), "", "{none:?}");
        }
        for (raw, kept) in [
            (" 小明 ", "小明"),
            ("a\u{7}b", "ab"),
            ("@小明", "@小明"),
            ("'s", "'s"),
        ] {
            assert_eq!(normalize_group_nickname(raw), kept, "{raw:?}");
        }
    }

    /// 控制字符挡在空白外面时，首尾空白也去掉；规范化过的群昵称再规范化不变（#1560）。
    #[test]
    fn a_normalized_group_nickname_stays_the_same() {
        for (raw, want) in [
            ("\u{7} x", "x"),
            ("\u{7} \u{7}", ""),
            ("x \u{7f}", "x"),
            (" \u{1}\u{3000}x\u{2} y\u{3}\u{a0}\u{4}", "x y"),
            ("\u{7} @\u{7} ", ""),
            (" 小明 ", "小明"),
        ] {
            let once = normalize_group_nickname(raw);
            assert_eq!(once, want, "{raw:?}");
            assert_eq!(normalize_group_nickname(&once), once, "{raw:?}");
        }
    }

    /// 可信的群昵称与按身份找到的相同：只差首尾空白和控制字符的算同一个，只有空白和控制字符的不算（#1560）。
    #[test]
    fn a_trusted_nickname_resolves_to_itself() {
        let map = build_trusted_group_nicknames(
            [
                ("wxid_a", "\u{7} x"),
                ("wxid_b", "\u{7} Beta"),
                ("wxid_b", "Beta"),
                ("wxid_c", "Gamma"),
                ("wxid_c", "\u{7} \u{7}"),
                ("wxid_d", "\u{7} \u{7}"),
            ]
            .map(|(id, nick)| (id.to_string(), nick.to_string())),
        );
        for (id, want) in [
            ("wxid_a", "x"),
            ("wxid_b", "Beta"),
            ("wxid_c", "Gamma"),
            ("wxid_d", ""),
        ] {
            let trusted = map.get(id).map_or("", String::as_str);
            assert_eq!(trusted, want, "{id}");
            assert_eq!(resolve_group_nickname(&map, &[id]), want, "{id}");
        }
    }
}
