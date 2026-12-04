//! 档案的 `wxid` 不是一个文件名时（写成账号目录的路径、`..` 等，#1661）：读取照常，各处认得出账号自己（#1663），
//! 按它求出的文件不会写到或删到 WeFlow 的目录之外。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use weflow_core::config::clean_account_dir_name;
use weflow_core::contract::CachePart;
use weflow_core::export_msg::names::DisplayPref;
use weflow_core::insight::{InsightRecord, RecordFilters};
use weflow_core::services::{Freshness, MessageExportRequest, ServiceHub};
use weflow_native::fixture::{
    ContactSpec, Fixture, MsgSpec, RoomSpec, SessionSpec, SnsPostSpec, TestDir, T0,
};

/// 数据目录里有一个账号目录的 WeFlow：主目录、缓存目录和导出目录都在测试自己的目录里。
struct World {
    root: TestDir,
    account: Fixture,
    home: PathBuf,
    /// 设了 `cache_path` 时不在主目录下。
    cache: PathBuf,
    moved: bool,
    exports: PathBuf,
}

impl World {
    /// 账号目录名为 `folder`；`moved` 时设 `cache_path`。
    fn new(folder: &str, moved: bool) -> Self {
        let root = common::temp_dir("account-paths");
        let account = Fixture::new(&root.join("data"), folder);
        account.session_db(&[]);
        let home = root.join("home");
        let cache = if moved {
            root.join("elsewhere/cache")
        } else {
            home.join("cache")
        };
        let exports = root.join("exports");
        Self {
            root,
            account,
            home,
            cache,
            moved,
            exports,
        }
    }

    /// 四种账号目录名（微信分配的 ID 和自己取名的，带不带目录后缀），各有没有设 `cache_path`。
    fn all() -> impl Iterator<Item = Self> {
        ["wxid_me_ab12", "wxid_me", "lily_ab12", "lily"]
            .into_iter()
            .flat_map(|folder| [false, true].map(|moved| Self::new(folder, moved)))
    }

    /// 档案的 `wxid` 为 `configured` 的 hub；数据目录是账号目录的上一级。
    fn hub(&self, configured: &str) -> ServiceHub {
        let data = self.account.account_dir.parent().unwrap();
        common::hub_for_account(
            &self.root,
            data,
            &self.account.key_hex(),
            configured,
            |profile| {
                profile.cache_path = self
                    .moved
                    .then(|| self.cache.to_string_lossy().into_owned());
            },
        )
    }

    /// 清除账号要删除的路径，断言每一个都是缓存目录、主目录的 `cache/` 和 `insights/` 或导出目录的直接下级
    /// （缓存目录的 `Images`、`Voices`、`Emojis` 按账号分的也是）。只列出，不删除。
    fn listed(&self, hub: &ServiceHub, case: &str) -> Vec<PathBuf> {
        let roots = [
            self.cache.clone(),
            self.cache.join("Images"),
            self.cache.join("Voices"),
            self.cache.join("Emojis"),
            self.home.join("cache"),
            self.home.join("insights"),
            self.exports.clone(),
        ];
        let shown = hub
            .account_data_paths(std::slice::from_ref(&self.exports))
            .unwrap();
        for path in &shown {
            let is_child =
                path.file_name().is_some() && roots.iter().any(|root| path.parent() == Some(root));
            assert!(is_child, "{case}: {} is listed", path.display());
        }
        shown
    }

    /// 先断言列出的都在目录之内，再清除账号。
    fn clear(&self, hub: &ServiceHub, case: &str) {
        let shown = self.listed(hub, case);
        let cleared = hub
            .clear_current_account_data(std::slice::from_ref(&self.exports))
            .unwrap();
        assert!(cleared.warnings.is_empty(), "{case}: {cleared:?}");
        assert_eq!(cleared.removed_paths.len(), shown.len(), "{case}");
    }

    /// `wxid` 写成这个账号目录的路径的各种写法，按它们读得到账号。
    fn account_paths(&self) -> Vec<String> {
        let dir = &self.account.account_dir;
        let full = dir.to_string_lossy().into_owned();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut paths = vec![
            full.clone(),
            format!("{full}/"),
            format!("{name}/"),
            format!("../data/{name}"),
            format!("{name}/../{name}"),
        ];
        if cfg!(windows) {
            paths.extend([
                format!("{full}\\"),
                format!("{name}\\"),
                full.replace('\\', "/"),
                // 没有盘符的绝对路径
                full[2..].to_string(),
                format!(r"\\?\{full}"),
            ]);
        }
        paths
    }
}

/// `id` 写在文件名里：字母、数字、`_` 和 `-` 以外的字符换成 `_`。
fn in_file_name(id: &str) -> String {
    id.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => c,
            _ => '_',
        })
        .collect()
}

/// 不是账号目录的路径和名字；它们从缓存目录、`Voices` 和 `Emojis` 出发都只指到测试自己的目录里。
const PATHS_WITHIN_THE_TEST: [&str; 12] = [
    // Windows 去掉末尾的点和空格
    "wxid_me.",
    "lily ",
    "..",
    ".",
    "./",
    "../",
    "../../data",
    "../../home",
    "a/../../b",
    "..\\..\\data",
    "a\\..\\..\\b",
    "data/keep",
];

/// 建出文件 `path`，连同它所在的文件夹。
fn put(path: PathBuf) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "x").unwrap();
    path
}

/// 文件夹 `dir` 下的各个条目的路径，相对于 `dir`。
fn entries_under(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = walkdir::WalkDir::new(dir)
        .into_iter()
        .map(|entry| entry.unwrap().path().strip_prefix(dir).unwrap().into())
        .collect();
    found.sort();
    found
}

#[test]
fn what_is_listed_for_a_wxid_that_is_a_path_is_inside_the_folders() {
    for world in World::all() {
        for dir in ["Images/a", "Voices/a", "Emojis/a", "a"] {
            std::fs::create_dir_all(world.cache.join(dir)).unwrap();
        }
        for path in ["data", "b", "home/data", "home/b"] {
            put(world.root.join(path).join("keep"));
        }
        let outside = ["/", "\\", "../../../..", "../../../x", "C:", "NUL", "CON"];
        let mut paths = world.account_paths();
        paths.extend(
            PATHS_WITHIN_THE_TEST
                .iter()
                .chain(&outside)
                .map(|path| (*path).to_string()),
        );
        // 盘符相对的路径：测试在 crate 的目录里运行，那里有 `src`
        let drive = std::env::current_dir().unwrap().to_string_lossy()[..1].to_string();
        paths.push(format!("{drive}:src"));
        for configured in paths {
            world.listed(&world.hub(&configured), &format!("{configured:?}"));
        }
    }
}

/// 微信的数据、主目录的配置、目录之外和旁边的文件夹都留下；不分账号的统计和密钥指纹照样删除。
#[test]
fn clearing_an_account_whose_wxid_is_a_path_keeps_everything_else() {
    for world in World::all() {
        let mut paths = world.account_paths();
        paths.extend(PATHS_WITHIN_THE_TEST.map(String::from));
        for configured in paths {
            let case = format!("{configured:?}, cache_path set: {}", world.moved);
            let shared = ["analytics_cache.json"]
                .map(|name| put(world.cache.join(name)))
                .into_iter()
                .chain([put(world.home.join("cache/verified-keys"))]);
            let shared: Vec<PathBuf> = shared.collect();
            let hub = world.hub(&configured);
            let dirs = [
                world.root.to_path_buf(),
                world.account.account_dir.join("msg"),
                world.home.clone(),
                world.home.join("insights"),
                world.cache.clone(),
                world.cache.join("Images"),
                world.cache.join("Voices"),
                world.cache.join("Emojis"),
                world.exports.clone(),
            ];
            for dir in dirs {
                put(dir.join("keep.txt"));
                // 路径中的一段
                put(dir.join("data/keep"));
                put(dir.join("b/keep"));
                put(dir.join("a/keep"));
            }
            put(world.home.join("config.json"));
            let before = entries_under(&world.root);
            world.clear(&hub, &case);
            for path in &shared {
                assert!(!path.exists(), "{case}: {} stays", path.display());
            }
            let after = entries_under(&world.root);
            for gone in before.iter().filter(|path| !after.contains(path)) {
                let path = world.root.join(gone);
                assert!(shared.contains(&path), "{case}: {} is gone", gone.display());
            }
        }
    }
}

/// 配置成账号目录的路径时，按账号目录认得出的（微信分配的 ID）照样删除，自己取名的 ID 可能与别的东西同名，
/// 以它命名的留下；WeFlow 为这个账号写的群提示和见解记录总是删除，不论按账号的 ID 还是按路径写的（#1663）。
#[test]
fn clearing_an_account_whose_wxid_is_its_folder_takes_its_own_files() {
    for world in World::all() {
        let dir = &world.account.account_dir;
        let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
        let id = folder.strip_suffix("_ab12").unwrap_or(&folder).to_string();
        let assigned = id.starts_with("wxid_");
        for configured in world.account_paths() {
            let case = format!("{configured:?}, cache_path set: {}", world.moved);
            let _ = std::fs::remove_dir_all(&world.cache);
            let hub = world.hub(&configured);
            assert!(hub.account_dir().unwrap().join("db_storage").is_dir());
            hub.set_group_hint("team@chatroom", 3).unwrap();
            let hints = world.cache.join("group_my_message_counts_");
            let written = |name: &str| name.starts_with("group_my_message_counts_");
            let hints_in = |dir: &Path| -> usize {
                let entries = std::fs::read_dir(dir).unwrap().flatten();
                entries
                    .filter(|entry| written(&entry.file_name().to_string_lossy()))
                    .count()
            };
            assert!(!hints.exists(), "{case}: a folder of hints");
            assert_eq!(hints_in(&world.cache), 1, "{case}");
            let mut own = vec![
                world
                    .cache
                    .join(format!("group_my_message_counts_{id}.json")),
                world.home.join(format!("insights/{id}.json")),
                world
                    .home
                    .join(format!("insights/{id}.json.corrupt-20260101-000000-000")),
            ];
            // 早期版本按去掉后缀的路径写，ID 之外的字符换成 `_`
            let by_path = in_file_name(&clean_account_dir_name(&configured));
            own.extend([
                world
                    .cache
                    .join(format!("group_my_message_counts_{by_path}.json")),
                world.home.join(format!("insights/{by_path}.json")),
            ]);
            for path in &own[1..] {
                put(path.clone());
            }
            let named = [
                world.cache.join(format!("Images/{folder}_old/a.jpg")),
                world.cache.join(format!("Emojis/{id}/e.gif")),
                world.cache.join(format!("{id}.json")),
                world.exports.join(format!("{folder}.zip")),
                world.exports.join(format!("聊天记录 {id}/index.html")),
            ];
            for path in &named {
                put(path.clone());
            }
            let others = ["wxid_bob", "lily_1998", "lilyan"].map(|id| {
                [
                    put(world.cache.join(format!("Emojis/{id}/e.gif"))),
                    put(world
                        .cache
                        .join(format!("group_my_message_counts_{id}.json"))),
                    put(world.home.join(format!("insights/{id}.json"))),
                    put(world.exports.join(format!("{id}.html"))),
                ]
            });
            world.clear(&hub, &case);
            assert_eq!(hints_in(&world.cache), others.len(), "{case}");
            for path in &named {
                assert_eq!(path.exists(), !assigned, "{case}: {}", path.display());
            }
            for path in &own {
                assert!(!path.exists(), "{case}: {} stays", path.display());
            }
            for path in others.iter().flatten() {
                assert!(path.exists(), "{case}: {} is gone", path.display());
            }
        }
    }
}

/// 群提示的文件在缓存目录里，不论 `wxid` 写成什么；写下的读得出来。
#[test]
fn group_hints_of_a_wxid_that_is_a_path_are_written_in_the_cache_folder() {
    for moved in [false, true] {
        let world = World::new("wxid_me_ab12", moved);
        let mut paths = world.account_paths();
        paths.extend(PATHS_WITHIN_THE_TEST.map(String::from));
        for (count, configured) in (1..).zip(paths) {
            let case = format!("{configured:?}, cache_path set: {moved}");
            let hub = world.hub(&configured);
            // 主目录的缓存里别的文件，名字是路径的最后一段
            let beside = ["home/b.json", "data.json", "home/data.json", "home.json"]
                .map(|path| put(world.root.join(path)));
            std::fs::create_dir_all(&world.cache).unwrap();
            let before = entries_under(&world.root);
            hub.set_group_hint("team@chatroom", count).unwrap();
            assert_eq!(
                hub.group_hint("team@chatroom").unwrap().count,
                Some(count),
                "{case}"
            );
            for path in beside {
                assert_eq!(
                    std::fs::read(&path).unwrap(),
                    b"x",
                    "{case}: {}",
                    path.display()
                );
            }
            for new in entries_under(&world.root) {
                let path = world.root.join(&new);
                let in_cache = path == world.cache || path.parent() == Some(&world.cache);
                let is_new = !before.contains(&new);
                assert!(!is_new || in_cache, "{case}: wrote {}", new.display());
            }
        }
    }
}

/// 缓存目录或导出目录就是微信的数据目录时，账号目录不在要删除的之中：它以账号命名，但是微信的数据。
#[test]
fn clearing_an_account_keeps_the_folders_of_wechat() {
    let root = common::temp_dir("account-paths-wechat");
    let data = root.join("data");
    let account = Fixture::new(&data, "wxid_me_ab12");
    account.session_db(&[]);
    let copies = root.join("copies");
    let databases = [
        account.account_dir.join("db_storage/session/session.db"),
        // 同一个账号的另一份数据
        put(data.join("wxid_me_cd34/db_storage/session/session.db")),
        // 账号目录的上一级以账号命名
        put(copies.join("wxid_me backup/wxid_me_ab12/db_storage/session/session.db")),
    ];
    let hub_of = |db_path: &Path, cache: &Path| {
        common::hub_for_account(
            &root,
            db_path,
            &account.key_hex(),
            "wxid_me_ab12",
            |profile| {
                profile.cache_path = Some(cache.to_string_lossy().into_owned());
            },
        )
    };
    for (hub, dir) in [
        (hub_of(&data, &data), &data),
        (hub_of(&account.account_dir, &data), &data),
        (
            hub_of(&copies.join("wxid_me backup"), &root.join("cache")),
            &copies,
        ),
    ] {
        let exports = put(dir.join("wxid_me.html"));
        let export_dirs = [dir.clone()];
        let shown = hub.account_data_paths(&export_dirs).unwrap();
        assert_eq!(shown, std::slice::from_ref(&exports));
        hub.clear_current_account_data(&export_dirs).unwrap();
        assert!(!exports.exists());
        for db in &databases {
            assert!(db.exists(), "{} is gone", db.display());
        }
    }
}

/// 账号 `scope` 的一条见解记录。
fn record(id: &str, scope: &str) -> InsightRecord {
    InsightRecord {
        id: id.into(),
        account_scope: scope.into(),
        session_id: FRIEND.into(),
        insight: format!("insight {id}"),
        ..Default::default()
    }
}

/// 把 `records` 写成 `path` 处的见解记录文件。
fn put_records(path: &Path, records: &[InsightRecord]) {
    put(path.to_path_buf());
    let file = json!({ "version": 1, "records": records });
    std::fs::write(path, file.to_string()).unwrap();
}

const ROOM: &str = "team@chatroom";
const FRIEND: &str = "wxid_bob";

/// 给账号 `own` 写上会话、联系人和朋友圈：群里自己和好友各说几句、自己撤回一条，与好友的单聊里有转账，
/// 还有与自己的会话，两人各发过朋友圈。
fn fill(f: &Fixture, own: &'static str) {
    f.contact_db(
        &[
            ContactSpec::new(own, 1, "Own"),
            ContactSpec::new(FRIEND, 1, "Bob"),
            ContactSpec::new(ROOM, 2, "Team"),
        ],
        &[RoomSpec {
            username: ROOM,
            owner: "",
            members: &[(own, "Own in team"), (FRIEND, "")],
        }],
    );
    f.session_db(&[ROOM, FRIEND, own].map(|username| SessionSpec {
        username,
        summary: "",
        last_timestamp: T0,
        unread: 0,
        last_msg_type: 1,
        ..Default::default()
    }));
    let recalled = "<sysmsg type=\"revokemsg\"><revokemsg><content>你撤回了一条消息</content>\
                    <revoketime>0</revoketime></revokemsg></sysmsg>";
    let said = (1..)
        .zip([own, FRIEND, own, own, FRIEND])
        .map(|(i, who)| MsgSpec::text(i, who, T0 + i, &format!("{who}:\nhello {i}")))
        .chain([MsgSpec::text(6, own, T0 + 6, recalled).of_type(10_000)])
        .collect();
    let transfer = |id, sender| {
        let xml = format!(
            "<msg><appmsg><title>微信转账</title><type>2000</type><wcpayinfo><feedesc>￥1.00</feedesc>\
             <payer_username>{own}</payer_username><receiver_username>{FRIEND}</receiver_username>\
             </wcpayinfo></appmsg></msg>"
        );
        MsgSpec::text(id, sender, T0 + id, &xml).of_type(49)
    };
    let chat = vec![
        MsgSpec::text(1, FRIEND, T0 + 1, "hi"),
        MsgSpec::text(2, own, T0 + 2, "hello"),
        transfer(3, own),
        transfer(4, FRIEND),
    ];
    let to_self = vec![MsgSpec::text(1, own, T0, "note")];
    f.message_shard(0, &[(ROOM, said), (FRIEND, chat), (own, to_self)]);
    let post = |tid, user| SnsPostSpec {
        tid,
        user,
        create_time: T0 + tid,
        desc: "post",
        kind: 1,
        media: 0,
        likes: &[],
        extra: "",
    };
    f.sns_db(&[post(1, own), post(2, FRIEND), post(3, own)]);
}

/// 现在的 Unix 秒。
fn unix_now() -> u64 {
    let now = std::time::SystemTime::now();
    now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// 各处认账号自己所得的结果：消息是不是自己发的、成员面板的自己、统计、报告、转账和撤回的「我」、导出的发送者等；
/// 导出写到 `out`。
fn seen(hub: &ServiceHub, out: &Path) -> Value {
    std::fs::create_dir_all(out).unwrap();
    let mut exported = Vec::new();
    for session in [ROOM, FRIEND] {
        for format in ["chatlab", "json", "arkme-json", "txt", "html", "weclone"] {
            let request = MessageExportRequest {
                session_id: session.into(),
                format: format.into(),
                start: None,
                end: None,
                sender: None,
                display_pref: DisplayPref::Remark,
                excel_compact: false,
            };
            let file = out.join(format!("{session}.{format}"));
            let started = unix_now();
            hub.export_messages(&request, &file).unwrap();
            // 写在文件里的导出时间每次不同
            let written = std::fs::read_to_string(&file).unwrap();
            let text = (started..=unix_now())
                .fold(written, |text, now| text.replace(&now.to_string(), "now"));
            exported.push(json!([format, text]));
        }
    }
    let (members, _) = hub.group_members_panel(ROOM, true).unwrap();
    let mut footprint = json!(hub.footprint(T0 - 1, T0 + 100).unwrap());
    // 用时每次不同
    footprint["diagnostics"].take();
    let both = [ROOM, FRIEND];
    json!({
        "owner": hub.owner().wxid(),
        "messages": both.map(|session| hub.chat_latest_messages(session, 20).unwrap()),
        "members": members,
        "groupHint": hub.group_hint(ROOM).unwrap().count,
        "transfer": hub.chat_transfer_names(ROOM, hub.owner().wxid(), FRIEND).unwrap(),
        "exportStats": hub.chat_export_stats(&both.map(String::from), 0, 0, true).unwrap().data,
        "sessions": hub.chat_sessions_list().unwrap(),
        "contacts": hub.chat_contacts_parsed().unwrap(),
        "tabCounts": hub.chat_tab_counts().unwrap(),
        "overall": hub.analytics_overall_statistics().unwrap(),
        "rankings": hub.analytics_contact_rankings(0, 0, 0).unwrap(),
        "moments": hub.sns_export_stats(Freshness::Fresh).unwrap().my_posts,
        "annual": hub.report_annual(0).unwrap(),
        "dual": hub.report_dual(FRIEND, 0, &[]).unwrap(),
        "footprint": footprint,
        "insights": hub.insight_list_records(&RecordFilters::default()),
        "exported": exported,
    })
}

/// 配置成账号目录的路径时，各处认得出账号自己：与配置成账号目录名时的结果相同，不论账号的 ID 是哪一种，
/// 目录名带不带后缀（#1663）。
#[test]
fn an_account_whose_wxid_is_its_folder_is_itself_everywhere() {
    for folder in ["wxid_me_ab12", "wxid_me", "lily_ab12", "lily"] {
        let world = World::new(folder, false);
        let own = folder.strip_suffix("_ab12").unwrap_or(folder);
        fill(&world.account, own);
        let dir = &world.account.account_dir;
        let data = dir.parent().unwrap();
        // 每次各用一个主目录，缓存里没有之前留下的
        let seen_by = |run: usize, db_path: &Path, configured: &str| {
            let root = world.root.join(format!("run-{run}"));
            let key = world.account.key_hex();
            let hub = common::hub_for_account(&root, db_path, &key, configured, |_| {});
            let records = [record("1", &format!("wxid:{own}"))];
            put_records(&root.join(format!("home/insights/{own}.json")), &records);
            (hub.owner(), seen(&hub, &root.join("out")))
        };
        let (owner, by_name) = seen_by(0, data, folder);
        assert_eq!(owner.wxid(), own);
        for (session, sent) in [4, 2].into_iter().enumerate() {
            let messages = by_name["messages"][session].as_array().unwrap();
            let own = messages.iter().filter(|m| m["isSend"] == 1).count();
            assert_eq!(own, sent, "{folder}");
        }
        std::fs::create_dir_all(dir.join("msg")).unwrap();
        let full = dir.to_string_lossy().into_owned();
        let elsewhere = world.root.to_string_lossy().into_owned();
        let in_data = world.account_paths().into_iter();
        let cases = in_data
            .chain([format!("{folder}/msg/..")])
            .map(|configured| (data, configured))
            // `db_path` 就是账号目录
            .chain(
                [full, elsewhere, ".".to_string()].map(|configured| (dir.as_path(), configured)),
            );
        for (run, (db_path, configured)) in (1..).zip(cases) {
            let case = format!("{configured:?} in {}", db_path.display());
            let (path_owner, by_path) = seen_by(run, db_path, &configured);
            let seen = by_name.as_object().unwrap().iter();
            let differs = seen.filter(|(what, want)| by_path[what.as_str()] != **want);
            let differs: Vec<&String> = differs.map(|(what, _)| what).collect();
            assert!(differs.is_empty(), "{case}: {differs:?}");
            assert_eq!(path_owner, owner, "{case}");
        }
    }
}

/// 早期版本把账号目录的路径当作账号的 ID 写下的见解记录，`insight` 的各个命令照样读得到、改得了，
/// 与按账号的 ID 写的在一起；同一个文件里别的账号的记录不动（#1663）。
#[test]
fn insight_records_written_under_the_path_of_the_account_are_its_own() {
    for world in World::all() {
        let folder = world.account.account_dir.file_name().unwrap();
        let folder = folder.to_string_lossy();
        let id = folder.strip_suffix("_ab12").unwrap_or(&folder);
        let scope = format!("wxid:{id}");
        for configured in world.account_paths() {
            let insights = world.home.join("insights");
            let _ = std::fs::remove_dir_all(&insights);
            let path_id = clean_account_dir_name(&configured);
            if path_id == id {
                // 写法去掉后缀就是账号的 ID，早期版本也按 ID 写
                continue;
            }
            let own = insights.join(format!("{id}.json"));
            let by_path = insights.join(format!("{}.json", in_file_name(&path_id)));
            let path_scope = format!("wxid:{path_id}");
            put_records(&own, &[record("1", &scope)]);
            put_records(
                &by_path,
                &[
                    record("2", &path_scope),
                    record("3", "wxid:other"),
                    record("4", &path_scope),
                ],
            );
            let hub = world.hub(&configured);
            let listed = || {
                let page = hub.insight_list_records(&RecordFilters::default());
                let mut ids: Vec<String> = page.records.into_iter().map(|r| r.id).collect();
                ids.sort();
                (ids.join(" "), page.unread_count)
            };
            for _ in 0..2 {
                assert_eq!(listed(), ("1 2 4".to_string(), 3), "{configured:?}");
            }
            hub.insight_mark_record_read("4").unwrap();
            assert_eq!(listed().1, 2, "{configured:?}");
            let read = hub.insight_get_record("2").unwrap().record;
            assert_eq!(read.account_scope, scope, "{configured:?}");
            // 配置成账号的 ID 时读到的相同
            let by_name = world.hub(&folder);
            assert_eq!(by_name.insight_get_record("4").unwrap().record.id, "4");
            let cleared = hub.insight_clear_records(&RecordFilters::default());
            assert_eq!(cleared.unwrap().removed, 3, "{configured:?}");
            assert_eq!(listed().0, "", "{configured:?}");
            let left = std::fs::read_to_string(&by_path).unwrap();
            assert!(left.contains("wxid:other"), "{configured:?}: {left}");
            assert!(!left.contains(&json!(path_scope).to_string()), "{left}");
        }
    }
}

/// 路径中间是另一个账号的目录名时，那个账号的见解记录和群提示不算这个账号的：读不到，清除时留下（#1663）。
#[test]
fn the_account_named_in_the_middle_of_the_path_is_another() {
    for (folder, other) in [
        ("wxid_me_ab12", "wxid_bob_cd34"),
        ("lily_ab12", "wxid_bob_cd34"),
    ] {
        let world = World::new(folder, false);
        let data = world.account.account_dir.parent().unwrap();
        std::fs::create_dir_all(data.join(other)).unwrap();
        let records = world.home.join("insights/wxid_bob.json");
        put_records(&records, &[record("1", "wxid:wxid_bob")]);
        let hint = put(world
            .home
            .join("cache/group_my_message_counts_wxid_bob.json"));
        let mut configured = vec![format!("{other}/../{folder}")];
        if cfg!(windows) {
            configured.push(format!("{other}\\..\\{folder}"));
        }
        for configured in configured {
            let hub = world.hub(&configured);
            assert_eq!(hub.owner(), world.hub(folder).owner(), "{configured}");
            let page = hub.insight_list_records(&RecordFilters::default());
            assert_eq!(page.total, 0, "{configured}");
            world.clear(&hub, &configured);
            let kept = std::fs::read_to_string(&records).unwrap();
            assert!(kept.contains("wxid:wxid_bob"), "{configured}: {kept}");
            assert!(hint.exists(), "{configured}");
        }
    }
}

/// `db_path` 就是账号目录、`wxid` 却是另一个账号目录的路径时，读的是前者：
/// 早期版本按那个路径写的见解记录和群提示可能是后者的，不移过来，清除时留下（#1663）。
#[test]
fn the_records_of_another_account_whose_path_is_configured_stay() {
    let world = World::new("wxid_me_ab12", false);
    let own = &world.account.account_dir;
    let other = own.with_file_name("wxid_bob_cd34");
    std::fs::create_dir_all(other.join("db_storage")).unwrap();
    let configured = other.to_string_lossy().into_owned();
    let hub = common::hub_for_account(
        &world.root,
        own,
        &world.account.key_hex(),
        &configured,
        |_| {},
    );
    assert_eq!(hub.owner().wxid(), "wxid_me");
    let path_id = clean_account_dir_name(&configured);
    let file_name = in_file_name(&path_id);
    let records = world.home.join(format!("insights/{file_name}.json"));
    put_records(&records, &[record("1", &format!("wxid:{path_id}"))]);
    let hint = format!("cache/group_my_message_counts_{file_name}.json");
    let hint = put(world.home.join(hint));
    let page = hub.insight_list_records(&RecordFilters::default());
    assert_eq!(page.total, 0);
    world.clear(&hub, &configured);
    assert!(records.exists() && hint.exists());
}

/// 把 `link` 建成指向文件夹 `target` 的目录联接（Windows，不需要特权）或符号链接。
fn link_dir(target: &Path, link: &Path) {
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        // `mklink` 把 `/` 当作选项
        let link: PathBuf = link.components().collect();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, target])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(made.success(), "mklink /J failed: {made}");
    }
}

/// 要删除的是指向别处的链接或目录联接，或者里面有这样的链接时，只删链接本身，指向的文件夹里的文件都留下。
#[test]
fn removing_a_link_keeps_what_it_points_to() {
    let world = World::new("wxid_me_ab12", false);
    let outside = world.root.join("outside");
    let kept = put(outside.join("keep.txt"));
    let is_there = |path: &Path| std::fs::symlink_metadata(path).is_ok();

    let hub = world.hub("wxid_me_ab12");
    let links = [
        world.cache.join("Emojis/wxid_me"),
        world.cache.join("Images/wxid_me_ab12"),
        world.exports.join("wxid_me"),
        world.exports.join("聊天记录 wxid_me/media"),
    ];
    for link in &links {
        link_dir(&outside, link);
        // 清除释放的不含它指向的文件（#1664）
        assert_eq!(weflow_core::services::disk_usage(link), (0, 0));
    }
    world.clear(&hub, "links of the account");
    for link in &links {
        assert!(!is_there(link), "{} stays", link.display());
    }
    assert!(kept.exists());

    let links = ["Images", "sns_cache", "Voices/inner", "serve-files/left"]
        .map(|name| world.cache.join(name));
    let _ = std::fs::remove_dir_all(world.cache.join("Images"));
    for link in &links {
        link_dir(&outside, link);
    }
    let cleared = world.hub("wxid_me_ab12").cache_clear(&CachePart::ALL);
    assert!(cleared.warnings.is_empty(), "{cleared:?}");
    for link in &links {
        assert!(!is_there(link), "{} stays", link.display());
    }
    assert!(kept.exists());
}

/// 缓存的一部分是链接或目录联接、或者其中有时，列出的大小就是清理释放的：链接只算链接本身，它指向的文件留下。
/// `serve-files` 和网页版本的文件夹只删其中的条目，它们是链接时算的是指向的文件夹里的（#1664）。
#[test]
fn the_size_of_a_part_is_what_clearing_it_frees() {
    for versions_linked in [false, true] {
        let world = World::new("wxid_me_ab12", false);
        let hub = world.hub("wxid_me_ab12");
        let outside = world.root.join("outside");
        let kept = put(outside.join("keep.txt"));
        for link in ["Images", "Voices/inner", "sns_cache", "api-media"] {
            link_dir(&outside, &world.cache.join(link));
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&kept, world.cache.join("analytics_cache.json")).unwrap();
        for file in ["Voices/v.wav", "Emojis/e.gif", "push-avatar-files/a.png"] {
            put(world.cache.join(file));
        }
        let emptied = [world.root.join("served"), world.root.join("versions")];
        let served = put(emptied[0].join("0123/x.zip"));
        link_dir(&emptied[0], &hub.serve_files_dir());
        let store = hub.web_store();
        if versions_linked {
            put(emptied[1].join("0.5.0/index.html"));
            link_dir(&emptied[1], store.root());
        } else {
            link_dir(&outside, &store.dir("0.5.0"));
        }
        let listed = hub.cache_list();
        let sizes: Vec<_> = listed.iter().map(|u| (u.part, u.bytes, u.files)).collect();
        let web = u64::from(versions_linked);
        let want = [
            (CachePart::Images, 0),
            (CachePart::Voices, 1),
            (CachePart::Emojis, 1),
            (CachePart::Sns, 0),
            (CachePart::Analytics, 0),
            (CachePart::Api, 2),
            (CachePart::Keys, 0),
            (CachePart::Runtime, 0),
            (CachePart::Web, web),
        ];
        assert_eq!(sizes, want.map(|(part, files)| (part, files, files)));
        for usage in listed {
            let part = usage.part;
            let paths = usage.paths.iter();
            let each: u64 = paths.map(|path| hub.cache_path_usage(path).0).sum();
            assert_eq!(each, usage.bytes, "{part:?}");
            let cleared = hub.cache_clear(&[part]);
            assert!(cleared.warnings.is_empty(), "{cleared:?}");
            assert_eq!(cleared.freed_bytes, usage.bytes, "{part:?}: {cleared:?}");
        }
        assert!(kept.exists());
        assert!(!served.exists());
        assert!(!store.dir("0.5.0").exists());
        for link in ["Images", "Voices", "sns_cache", "api-media"] {
            let left = std::fs::symlink_metadata(world.cache.join(link));
            assert!(left.is_err(), "{link} stays");
        }
        for dir in emptied {
            assert!(
                !versions_linked || dir.exists(),
                "{} is gone",
                dir.display()
            );
        }
    }
}
