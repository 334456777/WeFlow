//! 会话的用户名指的是哪种会话：统计、年度报告和 AI 见解按这里区分私聊和其他会话。

use weflow_native::db::names_account;

/// 会话的用户名所指的会话种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionKind {
    /// 和另一个人的聊天。
    Private,
    /// 群聊（`…@chatroom`）。
    Group,
    /// 账号和自己的聊天。
    Own,
    /// 不是人：公众号（`gh_…`）、文件传输助手、微信的系统会话和文件夹、企业微信和客服账号；空的用户名也属于这一类。
    Service,
}

/// 微信的系统会话和文件夹的用户名；以其中之一开头的用户名都属于这一类。
const SERVICE_PREFIXES: [&str; 15] = [
    "qqmail",
    "fmessage",
    "medianote",
    "floatbottle",
    "newsapp",
    "brandsessionholder",
    "brandservicesessionholder",
    "notifymessage",
    "opencustomerservicemsg",
    "notification_messages",
    "userexperience_alarm",
    "helper_folders",
    "placeholder_foldgroup",
    "@helper_folders",
    "@placeholder_foldgroup",
];

/// 联系人表列为好友的微信自己的账号（语音记事本、漂流瓶、QQ 消息、QQ 邮箱、好友请求），联系人列表不算它们。
pub(super) const NOT_FRIENDS: [&str; 5] =
    ["medianote", "floatbottle", "qmessage", "qqmail", "fmessage"];

/// `username` 是否是公众号（`gh_…`）。
pub(super) fn is_official(username: &str) -> bool {
    username.starts_with("gh_")
}

/// `username` 是否是微信的系统会话或文件夹（[`SERVICE_PREFIXES`]）。
pub(super) fn is_system_conversation(username: &str) -> bool {
    SERVICE_PREFIXES.iter().any(|p| username.starts_with(p))
}

/// 联系人 `username` 是否可能是好友：不为空，不是群和公众号，也不在 [`NOT_FRIENDS`] 中。其余由联系人自己的类型决定。
pub(super) fn may_be_friend(username: &str) -> bool {
    !(username.is_empty()
        || username.contains("@chatroom")
        || is_official(username)
        || NOT_FRIENDS.contains(&username))
}

/// 联系人 `username` 是否是好友：[`may_be_friend`]，不是账号自己，联系人表里这一行的 `local_type` 为 1。
/// 群成员面板和 arkme-json 导出都按它判断（#1343）。`own_name` 是账号的名称
/// （[`account_name`](crate::config::account_name)），没有配置账号时为空。
pub(crate) fn is_friend(username: &str, local_type: i64, own_name: &str) -> bool {
    // 微信的联系人表里账号自己那一行和好友一样（`local_type` 为 1），但它不是好友（#1079）
    may_be_friend(&username.to_lowercase()) && !names_account(own_name, username) && local_type == 1
}

/// `username` 所指会话的种类；`own_name` 同 [`is_friend`]。
pub(super) fn session_kind(username: &str, own_name: &str) -> SessionKind {
    let lowered = username.to_lowercase();
    if username.is_empty() {
        SessionKind::Service
    } else if names_account(own_name, username) {
        SessionKind::Own
    } else if username.contains("@chatroom") {
        SessionKind::Group
    } else if is_official(username)
        || username == "filehelper"
        || lowered == "weixin"
        || is_system_conversation(username)
        || username.contains("@kefu.openim")
        || username.contains("@openim")
        || username.contains("service_")
    {
        SessionKind::Service
    } else {
        SessionKind::Private
    }
}

/// `username` 是否是和另一个人的私聊（[`SessionKind::Private`]）。
pub(super) fn is_private_session(username: &str, own_name: &str) -> bool {
    session_kind(username, own_name) == SessionKind::Private
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_private_only_with_another_person() {
        let own = "wxid_me";
        for (username, kind) in [
            ("wxid_friend", SessionKind::Private),
            ("alice", SessionKind::Private),
            ("WXID_ME", SessionKind::Own),
            ("123@chatroom", SessionKind::Group),
            ("gh_abc", SessionKind::Service),
            ("filehelper", SessionKind::Service),
            ("weixin", SessionKind::Service),
            ("Weixin", SessionKind::Service),
            ("newsapp", SessionKind::Service),
            ("@placeholder_foldgroup", SessionKind::Service),
            ("abc@openim", SessionKind::Service),
            ("abc@kefu.openim", SessionKind::Service),
            ("service_abc", SessionKind::Service),
            ("", SessionKind::Service),
        ] {
            assert_eq!(session_kind(username, own), kind, "{username}");
            assert_eq!(
                is_private_session(username, own),
                kind == SessionKind::Private,
                "{username}"
            );
        }
    }

    #[test]
    fn a_friend_is_none_of_groups_official_accounts_and_wechats_own() {
        for maybe in ["wxid_friend", "alice", "weixin", "filehelper"] {
            assert!(may_be_friend(maybe), "{maybe}");
        }
        for not in [
            "",
            "1@chatroom",
            "gh_abc",
            "medianote",
            "fmessage",
            "qmessage",
        ] {
            assert!(!may_be_friend(not), "{not:?}");
        }
        assert!(is_official("gh_abc") && !is_official("wxid_gh_abc"));
        assert!(is_system_conversation("notifymessage") && !is_system_conversation("wxid_a"));
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意用户名的会话种类：大小写不同的自己还是自己，群、公众号和系统会话都不是私聊；会话是私聊的，
        /// 除了微信自己的账号都可能是好友，不可能是好友的不论类型都不是好友，账号自己也不是。
        /// 账号的名称是目录名（id 加上后缀），id 自己也可以以 `_` 加 4 个字符结尾，只差这个结尾的 id 是别人（#1559）。
        #[test]
        fn any_username_is_of_one_kind_of_conversation(
            own in "wxid_[a-z0-9]{3,8}|[a-z]{5,8}(_[a-z0-9]{4})?",
            name in "[a-z][a-z0-9-]{4,10}",
            prefix in proptest::sample::select(&["", "wxid_", "gh_", "service_", "notifymessage", "qqmail"][..]),
            suffix in proptest::sample::select(&["", "@chatroom", "@openim", "@kefu.openim"][..]),
            local_type in 0..4_i64,
        ) {
            let username = format!("{prefix}{name}{suffix}");
            proptest::prop_assume!(username != own && !is_system_conversation(&name));
            let own_name = format!("{own}_1a2b");
            let kind = session_kind(&username, &own_name);
            let want = match (prefix, suffix) {
                (_, "@chatroom") => SessionKind::Group,
                ("" | "wxid_", "") if name != "weixin" && name != "filehelper" => SessionKind::Private,
                _ => SessionKind::Service,
            };
            proptest::prop_assert_eq!(kind, want, "{}", username);
            proptest::prop_assert_eq!(is_private_session(&username, &own_name), want == SessionKind::Private);
            proptest::prop_assert_eq!(session_kind(&own.to_uppercase(), &own_name), SessionKind::Own);
            if want == SessionKind::Private {
                proptest::prop_assert_eq!(may_be_friend(&username), !NOT_FRIENDS.contains(&username.as_str()));
            }
            proptest::prop_assert_eq!(
                is_friend(&username, local_type, &own_name),
                local_type == 1 && may_be_friend(&username),
                "{}", username
            );
            proptest::prop_assert!(!is_friend(&own, 1, &own_name));
            let longer = format!("{own}_x9y8");
            let shorter = own.rsplit_once('_').map_or("", |(head, _)| head);
            for other in [longer.as_str(), shorter] {
                proptest::prop_assert_eq!(is_friend(other, 1, &own_name), may_be_friend(other), "{}", other);
            }
        }
    }

    /// 账号自己的 id 以 `_` 加 4 个字符结尾时也不是自己的好友，id 与它相似的人是（#1559）。
    #[test]
    fn the_account_is_not_its_own_friend_and_ids_like_it_are() {
        for (own_name, own, others) in [
            ("lily_1998_ab12", "lily_1998", ["lily", "lily_2000"]),
            ("lily_ab12", "lily", ["lily_1998", "lily_2000"]),
            // 没有后缀的目录名，或者配置的 id
            ("lily", "lily", ["lily_1998", "lily_2000"]),
            ("lily_1998", "lily_1998", ["lily_2000", "lily_1998_ab12"]),
            ("wxid_me_ab12", "WXID_Me", ["wxid_men", "wxid_friend"]),
        ] {
            assert!(!is_friend(own, 1, own_name), "{own} of {own_name}");
            assert_eq!(
                session_kind(own, own_name),
                SessionKind::Own,
                "{own} of {own_name}"
            );
            for other in others {
                assert!(is_friend(other, 1, own_name), "{other} of {own_name}");
                assert!(!is_friend(other, 3, own_name), "{other} of {own_name}");
                assert!(is_private_session(other, own_name), "{other} of {own_name}");
            }
        }
        assert!(is_friend("lily", 1, ""), "no account is configured");
    }

    /// 名称形似「更短的 id 加后缀」的目录，可能属于那个更短的 id，也可能名称就是 id：两个 id 都算账号自己。
    #[test]
    fn a_folder_name_that_could_be_an_id_stands_for_both() {
        for own in ["lily", "lily_1998"] {
            assert!(!is_friend(own, 1, "lily_1998"), "{own}");
        }
    }
}
