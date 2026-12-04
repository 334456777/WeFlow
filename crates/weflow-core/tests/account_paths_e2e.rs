//! 档案的 `wxid` 不是一个文件名时（写成账号目录的路径、`..` 等，#1661）：读取照常，
//! 按它求出的文件不会写到或删到 WeFlow 的目录之外。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::path::{Path, PathBuf};

use weflow_core::contract::CachePart;
use weflow_core::services::ServiceHub;
use weflow_native::fixture::{Fixture, TestDir};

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

/// 配置成账号目录的路径时，按账号目录认得出的（微信分配的 ID）照样删除，连同按这个 `wxid` 写的群提示和见解记录；
/// 自己取名的 ID 可能与别的东西同名，以它命名的留下，只删 WeFlow 写的。
#[test]
fn clearing_an_account_whose_wxid_is_its_folder_takes_its_own_files() {
    for world in World::all() {
        let dir = &world.account.account_dir;
        let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
        let id = folder.strip_suffix("_ab12").unwrap_or(&folder).to_string();
        let assigned = id.starts_with("wxid_");
        let full = dir.to_string_lossy().into_owned();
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
            // 见解记录的文件名与群提示的一样，ID 之外的字符换成 `_`
            let scope = full.strip_suffix("_ab12").unwrap_or(&full);
            let in_file_name: String = scope
                .chars()
                .map(|c| match c {
                    c if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') => c,
                    _ => '_',
                })
                .collect();
            let records = (configured == full)
                .then(|| put(world.home.join(format!("insights/{in_file_name}.json"))));
            let named = [
                world.cache.join(format!("Images/{folder}_old/a.jpg")),
                world.cache.join(format!("Emojis/{id}/e.gif")),
                world.cache.join(format!("{id}.json")),
                world.home.join(format!("insights/{id}.json")),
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
            assert!(records.is_none_or(|path| !path.exists()), "{case}");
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
