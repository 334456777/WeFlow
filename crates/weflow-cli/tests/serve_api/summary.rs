//! 终端用自己的措辞写出回答的命令（`src/summary.rs`）：`config set` 拼错键名时的警告、`config remove-profile`
//! 取消时的说明，以及 `db detect` 和 `db wxid` 列出的数据目录和账号。
//!
//! 逐字比较 stdout 的整段输出，英文和中文各运行一次；数据目录里放的是合成账号。

use std::path::Path;

use serde_json::Value;
use weflow_native::fixture::Fixture;

use super::common::{temp_root, weflow};

/// 用语言 `lang`（`en` 或 `zh`）不带颜色地运行 `weflow <args>`，另设上 `env` 中的环境变量；
/// 检查命令成功了、stderr 上什么都没写，返回 stdout。
fn said_with(home: &Path, env: &[(&str, &Path)], lang: &str, args: &[&str]) -> String {
    let out = weflow(home)
        .envs(env.iter().copied())
        .env("WEFLOW_LANG", lang)
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stderr.is_empty(),
        "{lang} {args:?}: {}\n{stdout}{stderr}",
        out.status
    );
    stdout
}

/// 同 [`said_with`]，不另设环境变量。
fn said(home: &Path, lang: &str, args: &[&str]) -> String {
    said_with(home, &[], lang, args)
}

/// 带 `--json` 运行 `weflow <args>`，返回回答的 `data`。
fn data(home: &Path, args: &[&str]) -> Value {
    let out = said(home, "en", &[&["--json"], args].concat());
    let doc: Value = serde_json::from_str(&out).unwrap();
    doc["data"].clone()
}

/// `config set` 保存 WeFlow 读取的键时什么都不写。键名与这样的一个键只差一两个字母时（漏了一个、颠倒了两个），
/// 照样保存，但警告 WeFlow 不读这个键，并指出像是想写的那个键（#813）：本来的键仍然没有设置。
#[test]
fn a_misspelt_key_is_saved_with_a_warning_that_names_the_key_meant() {
    let root = temp_root("config-misspelt");
    let account = Fixture::standard(&root.join("xwechat_files"));
    let home = root.join("home");
    let data_dir = account.root.to_str().unwrap();
    assert_eq!(
        said(&home, "en", &["config", "set", "db_path", data_dir]),
        ""
    );
    assert_eq!(said(&home, "zh", &["config", "set", "wxid", "wxid_me"]), "");

    // 从 `key db` 复制来的数据库密钥，键名打错了
    let key = account.key_hex();
    assert_eq!(
        said(&home, "en", &["config", "set", "decrypt_ky", &key]),
        "warning: saved, but WeFlow does not read this key\nDid you mean decrypt_key?\n"
    );
    assert_eq!(
        said(&home, "zh", &["config", "set", "decrpyt_key", &key]),
        "警告：已保存，但 WeFlow 不读取这个键\n是否想写 decrypt_key？\n"
    );
    for typed in ["decrypt_ky", "decrpyt_key"] {
        assert_eq!(
            data(&home, &["config", "get", typed]),
            key.as_str(),
            "{typed}"
        );
    }
    assert_eq!(data(&home, &["config", "get", "decrypt_key"]), Value::Null);

    assert_eq!(
        said(&home, "en", &["config", "set", "decrypt_key", &key]),
        ""
    );
    assert_eq!(data(&home, &["config", "get", "decrypt_key"]), key.as_str());
}

/// 键名带档案前缀（`<档案>.<键>`）时，指出的键也带着这个前缀：照着改写进的是同一个档案，不是当前档案（#1427）。
#[test]
fn a_misspelt_key_of_a_named_profile_is_pointed_at_the_same_profile() {
    let root = temp_root("config-misspelt-profile");
    let account = Fixture::standard(&root.join("xwechat_files"));
    let home = root.join("home");
    let data_dir = account.root.to_str().unwrap();
    assert_eq!(
        said(&home, "en", &["config", "set", "current_profile", "work"]),
        ""
    );
    assert_eq!(
        said(
            &home,
            "en",
            &["config", "set", "current_profile", "default"]
        ),
        ""
    );

    assert_eq!(
        said(&home, "en", &["config", "set", "work.dbpath", data_dir]),
        "warning: saved, but WeFlow does not read this key\nDid you mean work.db_path?\n"
    );
    assert_eq!(
        said(&home, "zh", &["config", "set", "work.db_pth", data_dir]),
        "警告：已保存，但 WeFlow 不读取这个键\n是否想写 work.db_path？\n"
    );
    assert_eq!(
        data(&home, &["config", "set", "work.dbpath", data_dir])["didYouMean"],
        "work.db_path"
    );

    // 照着提示改：写进 `work`，当前档案 `default` 的 `db_path` 仍然没有设置
    assert_eq!(
        said(&home, "en", &["config", "set", "work.db_path", data_dir]),
        ""
    );
    assert_eq!(data(&home, &["config", "get", "work.db_path"]), data_dir);
    assert_eq!(data(&home, &["config", "get", "db_path"]), Value::Null);
}

/// 一对新的伪终端：测试读写的主设备，以及交给命令作终端的从设备。
#[cfg(unix)]
fn pseudo_terminal() -> (std::fs::File, std::os::fd::OwnedFd) {
    use std::os::fd::{FromRawFd, OwnedFd};

    let (mut master, mut slave) = (0, 0);
    // SAFETY: `openpty` 把新打开的主设备和从设备的描述符写进两个局部变量；名字、终端设置和窗口大小都不要，
    // 传空指针。
    let made = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(made, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: 两个描述符刚由 `openpty` 打开，只归这里所有，各交给一个值管理。
    unsafe {
        (
            std::fs::File::from_raw_fd(master),
            OwnedFd::from_raw_fd(slave),
        )
    }
}

/// 用语言 `lang` 不带颜色地运行 `weflow <args>`，stdin 和 stderr 接在一个伪终端上，stdout 是管道：
/// 终端上出现 `question` 后输入 `typed`（Enter 写成 `\r`）。检查命令成功了，返回 stdout。
#[cfg(unix)]
fn answered_in_terminal(
    home: &Path,
    lang: &str,
    args: &[&str],
    question: &str,
    typed: &str,
) -> String {
    use std::io::{Read, Write};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let (mut master, slave) = pseudo_terminal();
    let mut cmd = weflow(home);
    cmd.env("WEFLOW_LANG", lang)
        .env("NO_COLOR", "1")
        .args(args)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::piped())
        .stderr(Stdio::from(slave));
    let child = cmd.spawn().unwrap();
    // 命令里留着的从设备的副本随命令丢弃
    drop(cmd);
    let mut keyboard = master.try_clone().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        // 从设备都关闭后读取失败（Linux）或读到结尾
        while let Ok(n) = master.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    // 终端把换行显示成 `\r\n`
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut shown = Vec::new();
    while !String::from_utf8_lossy(&shown)
        .replace("\r\n", "\n")
        .contains(question)
    {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(bytes) => shown.extend(bytes),
            Err(err) => panic!(
                "{lang} {args:?}: no question ({err}); the terminal shows {:?}",
                String::from_utf8_lossy(&shown)
            ),
        }
    }
    keyboard.write_all(typed.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{lang} {args:?}: {}\n{stdout}",
        out.status
    );
    stdout
}

/// `config remove-profile` 在终端上先问一句，只有回答 `y` 才删除：输入 `n`，或者直接按 Enter，都说明已取消，
/// 档案原样留着。提问要 stdin 和 stderr 都是终端，测试把它们接到伪终端上，看到提问后再输入；stdout 仍是管道。
/// 只在 Unix 上测：Windows 的伪终端（ConPTY）要作为进程属性在创建进程时传入，稳定版的 `Command` 做不到。
#[cfg(unix)]
#[test]
fn removing_a_profile_is_cancelled_unless_the_answer_is_yes() {
    let root = temp_root("remove-profile-asked");
    let account = Fixture::standard(&root.join("xwechat_files"));
    let home = root.join("home");
    // 另一个档案 `work` 用这个账号，设好之后换回 `default`
    let data_dir = account.root.to_str().unwrap();
    let key = account.key_hex();
    for args in [
        ["config", "set", "current_profile", "work"],
        ["config", "set", "db_path", data_dir],
        ["config", "set", "wxid", "wxid_me"],
        ["config", "set", "decrypt_key", &key],
        ["config", "set", "current_profile", "default"],
    ] {
        assert_eq!(said(&home, "en", &args), "", "{args:?}");
    }
    let profiles = data(&home, &["config", "profiles"]);
    assert_eq!(profiles[1]["name"], "work", "{profiles}");
    assert_eq!(profiles[1]["complete"], true, "{profiles}");

    let remove = ["config", "remove-profile", "work"];
    let asked_in_english = "About to remove the profile 'work' from the config file, with its account settings \
                            and keys. The cache is kept.\nRemove it? Type y to confirm, anything else cancels: ";
    for (lang, question, typed, cancelled) in [
        (
            "en",
            asked_in_english,
            "n\r",
            "Cancelled; the profile was not removed.\n",
        ),
        (
            "zh",
            "将要从配置文件中删除档案 'work'，连同其中的账号设置和密钥；缓存会保留。\n\
             确认删除？输入 y 确认，其他输入取消：",
            "\r",
            "已取消，没有删除档案。\n",
        ),
    ] {
        assert_eq!(
            answered_in_terminal(&home, lang, &remove, question, typed),
            cancelled,
            "{lang}"
        );
        assert_eq!(data(&home, &["config", "profiles"]), profiles, "{lang}");
    }

    // 回答 `y` 时删除，什么都不写
    assert_eq!(
        answered_in_terminal(&home, "en", &remove, asked_in_english, "y\r"),
        ""
    );
    let left = data(&home, &["config", "profiles"]);
    let names: Vec<&str> = left
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["default"]);
}

/// `db detect` 只列出存在的微信数据目录，每个一行，标签是保存它的设置名 `db_path:`，两种语言相同；
/// 一个也没有时说明没有找到。默认位置在主文件夹里：测试把 `HOME` 指向自己的文件夹，在默认位置放上合成账号。
/// 只在 Unix 上测：Windows 上的主文件夹取自系统（`FOLDERID_Profile`），不看环境变量，测试无法让它指向别处。
#[cfg(unix)]
#[test]
fn db_detect_lists_the_data_directories_that_exist() {
    use std::path::PathBuf;

    let root = temp_root("db-detect");
    let user = root.join("user");
    std::fs::create_dir_all(&user).unwrap();
    let home = root.join("home");
    let detect = |lang: &str| said_with(&home, &[("HOME", &user)], lang, &["db", "detect"]);
    assert_eq!(detect("en"), "No WeChat data directory found\n");
    assert_eq!(detect("zh"), "未找到微信数据目录\n");

    // 微信 4 的默认位置：macOS 上在微信的容器里，其他系统上在主文件夹里，带点和不带点的各一处
    let places: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![user.join("Library/Containers/com.tencent.xinWeChat/Data/Documents/xwechat_files")]
    } else {
        vec![user.join(".xwechat_files"), user.join("xwechat_files")]
    };
    let listed = |places: &[PathBuf]| -> String {
        places
            .iter()
            .map(|place| format!("db_path: {}\n", place.display()))
            .collect()
    };
    let (last, others) = places.split_last().unwrap();
    Fixture::standard(last);
    for lang in ["en", "zh"] {
        assert_eq!(detect(lang), listed(std::slice::from_ref(last)), "{lang}");
    }
    for place in others {
        Fixture::new(place, "alice88_ef56");
    }
    for lang in ["en", "zh"] {
        assert_eq!(detect(lang), listed(&places), "{lang}");
    }
}

/// `db wxid` 写出数据目录里账号的 wxid，即 `config set wxid` 要的值（账号目录名去掉末尾的 `_ab12`）：
/// 只有一个账号时只写 wxid；有几个时每个一行，wxid 后面是账号目录，以便分辨。标签是设置名 `wxid:`，两种语言相同。
#[test]
fn db_wxid_names_the_one_account_or_lists_each_account_with_its_folder() {
    let root = temp_root("db-wxid");
    let me = Fixture::standard(&root.join("xwechat_files"));
    let data_dir = &me.root;
    // 微信放登录信息的文件夹，不是账号
    std::fs::create_dir_all(data_dir.join("all_users").join("config")).unwrap();
    let home = root.join("home");
    assert_eq!(
        said(
            &home,
            "en",
            &["config", "set", "db_path", data_dir.to_str().unwrap()]
        ),
        ""
    );
    for lang in ["en", "zh"] {
        assert_eq!(
            said(&home, lang, &["db", "wxid"]),
            "wxid: wxid_me\n",
            "{lang}"
        );
    }

    // 同一个数据目录里又登录了一个早年注册的账号，它的 wxid 不以 `wxid_` 开头。`Fixture::new` 会先清空账号所在的目录，
    // 所以建在旁边再移进来
    let other = Fixture::new(&root.join("staging"), "alice88_ef56");
    let alice = data_dir.join("alice88_ef56");
    std::fs::rename(&other.account_dir, &alice).unwrap();
    let listed = format!(
        "wxid: alice88  {}\nwxid: wxid_me  {}\n",
        alice.display(),
        me.account_dir.display()
    );
    for lang in ["en", "zh"] {
        assert_eq!(said(&home, lang, &["db", "wxid"]), listed, "{lang}");
        // 给出的目录本身就是账号目录时只有它
        assert_eq!(
            said(&home, lang, &["db", "wxid", alice.to_str().unwrap()]),
            "wxid: alice88\n",
            "{lang}"
        );
    }
}
