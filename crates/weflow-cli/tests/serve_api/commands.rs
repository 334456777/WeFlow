//! 子进程路由运行的命令，以及直接在终端上运行的对照：
//! - 回答与终端上的相同，参数的检查和被拒绝的请求，帮助和解析错误的语言；
//! - 配置的档案、开关的写法和写错的配置文件；
//! - 账号的命令，清除账号的数据，服务交给命令的页密钥，`key db` 随标准输入结束；
//! - 消息文字的第一行，朋友圈导出的格式，见解记录的时间范围、清除和今天的统计。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{json, Value};

use super::common::{account_home, account_home_with, run_cli, start, temp_root, weflow, TOKEN};

/// 已经没有人读的回答被丢弃，命令以它自己的退出码退出（#989）。
#[test]
fn answers_nobody_reads_are_dropped() {
    let root = temp_root("no-reader");
    for args in [
        &["config", "path"][..],
        &["--json", "config", "path"],
        &["--help"],
    ] {
        let mut child = weflow(&root)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // 命令写出回答之前，读的一方已经关掉了
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {stderr}");
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    }
}

/// 帮助和解析错误使用这次运行的语言，命令树里的帮助文字也一样；能解析的命令行在两种语言下都能运行：
/// 命令树只在显示帮助和报错时才翻译（`i18n::parse`）。
#[test]
fn help_and_parse_errors_follow_the_language() {
    let root = temp_root("help-language");
    let run = |lang: &str, args: &[&str]| {
        let out = weflow(&root)
            .env("WEFLOW_LANG", lang)
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    for (lang, path_help, set_about, error) in [
        (
            "en",
            "Show the path of the config file",
            "Set a key",
            "error: unexpected argument '--bogus' found",
        ),
        (
            "zh",
            "显示配置文件路径",
            "设置一个键",
            "错误：发现意外的参数 '--bogus'",
        ),
    ] {
        let (code, stdout, _) = run(lang, &["config", "--help"]);
        assert_eq!(code, Some(0), "{lang}");
        assert!(stdout.contains(path_help), "{lang}: {stdout}");
        // 一个必填参数都没给的命令把它的帮助当作错误显示
        let (code, _, stderr) = run(lang, &["config", "set"]);
        assert_eq!(code, Some(2), "{lang}");
        assert!(stderr.contains(set_about), "{lang}: {stderr}");
        let (code, _, stderr) = run(lang, &["config", "path", "--bogus"]);
        assert_eq!(code, Some(2), "{lang}");
        assert!(stderr.contains(error), "{lang}: {stderr}");
        let (code, stdout, stderr) = run(lang, &["config", "path"]);
        assert_eq!(code, Some(0), "{lang}: {stderr}");
        assert!(stdout.contains("config.json"), "{lang}: {stdout}");
    }
}

#[test]
fn commands_answer_like_the_terminal() {
    let root = temp_root("config");
    let server = start(&root, &["--api-token", TOKEN]);
    let home = &server.home;

    // 默认的回答就是 `--json` 打印的文档本身
    let r = server.call("GET", "/config/path", "");
    let (exit, stdout, _) = run_cli(home, &["--json", "config", "path"]);
    assert_eq!((r.status, exit), (200, 0));
    assert_eq!(r.body, stdout);
    assert_eq!(r.headers["x-weflow-exit-code"], "0");

    // 设置用 PUT 写入，用 GET 读回
    let r = server.call(
        "PUT",
        "/config/set",
        r#"{"key": "no_progress", "value": "true"}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let r = server.call("GET", "/config/get?key=no_progress", "");
    assert_eq!(r.status, 200);
    let (_, stdout, _) = run_cli(home, &["--json", "config", "get", "no_progress"]);
    assert_eq!(r.body, stdout);

    // `std=in` 只显示要运行的命令，不运行它
    let r = server.call("GET", "/config/get?key=no_progress&std=in", "");
    assert_eq!(
        r.json(),
        json!({ "argv": ["weflow", "--json", "config", "get", "--", "no_progress"], "stdin": null })
    );

    // `std=out`、`std=err` 给出不带 `--json` 运行时的标准输出或标准错误
    let r = server.call("GET", "/config/get?key=no_progress&std=out", "");
    let (_, stdout, stderr) = run_cli(home, &["config", "get", "no_progress"]);
    assert_eq!(r.json(), json!({ "exitCode": 0, "stdout": stdout }));
    let r = server.call("GET", "/config/get?key=no_progress&std=err", "");
    assert_eq!(r.json(), json!({ "exitCode": 0, "stderr": stderr }));
    let r = server.call("GET", "/config/path?std=all", "");
    assert_eq!(r.status, 400);

    // 命令像在终端上一样检查参数：退出码 2 对应 400
    let r = server.call("GET", "/chat/messages?session-id=x&limit=many", "");
    let (exit, stdout, _) = run_cli(
        home,
        &["--json", "chat", "messages", "--limit=many", "--", "x"],
    );
    assert_eq!((r.status, exit), (400, 2));
    assert_eq!(r.body, stdout);
    assert_eq!(r.headers["x-weflow-error-code"], "invalid_arguments");
    // 位置参数给了两次时服务拒绝：在命令行上，第二个值会被当成下一个参数
    let r = server.call("GET", "/config/get?key=a&key=b", "");
    assert_eq!(r.status, 400);
    assert_eq!(r.json()["error"]["code"], "invalid_arguments");
    assert!(r.body.contains("`key`"), "{}", r.body);
    // 服务拒绝命令没有的参数名
    let r = server.call("GET", "/config/path?bogus=1", "");
    assert_eq!(r.status, 400);
    assert!(r.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("bogus"));

    // 请求方法由命令决定
    let r = server.call("POST", "/config/path", "");
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "GET"));
    let r = server.call("PUT", "/analytics/excluded", r#"{"set": "x"}"#);
    assert_ne!(r.status, 405);
    let r = server.call("PUT", "/analytics/excluded", "");
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "GET"));

    // 未知的路径和 `serve` 本身都不是命令
    for path in ["/nope", "/serve", "/config", "/"] {
        assert_eq!(server.call("GET", path, "").status, 404, "{path}");
    }
    let r = server.call("PUT", "/config/set", "[1]");
    assert_eq!(r.status, 400);
}

/// 既不是 0 也不在 1970–2100 之间的报告年份，终端和服务都拒绝，不当作全部年份读取。
#[test]
fn a_report_year_outside_1970_to_2100_is_refused() {
    let root = temp_root("report-year");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    for (route, body, args) in [
        (
            "/report/annual/generate",
            r#"{"year": 1969}"#,
            &["annual", "generate", "--year=1969"][..],
        ),
        (
            "/report/annual/generate",
            r#"{"year": -5}"#,
            &["annual", "generate", "--year=-5"],
        ),
        (
            "/report/dual/generate",
            r#"{"friend": "wxid_bob", "year": 2101}"#,
            &["dual", "generate", "--year=2101", "--friend=wxid_bob"],
        ),
    ] {
        let r = server.call("POST", route, body);
        let mut argv = vec!["--json", "report"];
        argv.extend_from_slice(args);
        let (exit, stdout, _) = run_cli(&home, &argv);
        assert_eq!((r.status, exit), (400, 2), "{route} {body}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arguments", "{body}");
        assert_eq!(r.body, stdout, "{route} {body}");
    }
}

/// `config profiles` 列出的档案名。
fn profile_names(home: &Path) -> Vec<String> {
    let (exit, stdout, stderr) = run_cli(home, &["--json", "config", "profiles"]);
    assert_eq!(exit, 0, "{stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    doc["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

/// `config set` 拒绝无法用 `<profile>.<key>` 指明的档案名（#1043）；`config remove-profile` 从配置中删除档案：
/// 不删除当前的档案，没有可以询问的终端时只有带 `--yes` 才删除。
#[test]
fn a_profile_is_made_with_a_name_that_works_and_removed_with_yes() {
    let root = temp_root("remove-profile");
    let set = |key: &str, value: &str| run_cli(&root, &["--json", "config", "set", key, value]);
    for name in ["work", "spare"] {
        let (exit, _, stderr) = set("current_profile", name);
        assert_eq!(exit, 0, "{stderr}");
        let (exit, _, stderr) = set("wxid", &format!("wxid_{name}"));
        assert_eq!(exit, 0, "{stderr}");
    }
    let (exit, _, stderr) = set("current_profile", "home");
    assert_eq!(exit, 0, "{stderr}");
    let all = ["default", "home", "spare", "work"];
    assert_eq!(profile_names(&root), all);

    // 任何 `<profile>.<key>` 都指不到的名字被拒绝，也不会建出档案
    for bad in ["", "a.b", "wxid", "serve"] {
        let (exit, stdout, _) = set("current_profile", bad);
        let doc: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            (exit, &doc["error"]["code"]),
            (2, &json!("invalid_arguments")),
            "{bad:?}: {stdout}"
        );
    }
    assert_eq!(profile_names(&root), all);
    let (_, stdout, _) = run_cli(&root, &["--json", "config", "get", "current_profile"]);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap()["data"],
        "home"
    );

    // 这里没有可以询问的终端
    let remove = |args: &[&str]| {
        let mut argv = vec!["--json", "config", "remove-profile"];
        argv.extend_from_slice(args);
        let (exit, stdout, _) = run_cli(&root, &argv);
        (exit, serde_json::from_str::<Value>(&stdout).unwrap())
    };
    let (exit, doc) = remove(&["work"]);
    assert_eq!(exit, 2, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("add --yes"),
        "{doc}"
    );
    // 不删除当前的档案，也不删除不存在的档案，这两种情况都不询问
    let (exit, doc) = remove(&["--yes", "home"]);
    assert_eq!(exit, 2, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("current profile"),
        "{doc}"
    );
    let (exit, doc) = remove(&["nobody"]);
    assert_eq!(exit, 2, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no profile named 'nobody'"),
        "{doc}"
    );
    assert_eq!(profile_names(&root), all);

    let (exit, doc) = remove(&["work", "-y"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(doc["data"]["configPath"].is_string(), "{doc}");
    assert_eq!(profile_names(&root), ["default", "home", "spare"]);
    let (_, stdout, _) = run_cli(&root, &["--json", "config", "get", "spare.wxid"]);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap()["data"],
        "wxid_spare"
    );

    // 经 `serve` 时用 `DELETE`，`yes` 相当于终端上的 `--yes`
    let server = start(&root, &["--api-token", TOKEN]);
    let r = server.call("GET", "/config/remove-profile?name=spare", "");
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "DELETE"));
    let r = server.call("DELETE", "/config/remove-profile?name=spare", "");
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(profile_names(&root), ["default", "home", "spare"]);
    let r = server.call("DELETE", "/config/remove-profile?name=spare&yes=true", "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(profile_names(&root), ["default", "home"]);
    let r = server.call("DELETE", "/config/remove-profile?name=home&yes=true", "");
    assert_eq!(r.status, 400, "{}", r.body);
}

/// 开关除了 `true` 还接受 `1` 和 `yes`，值不是开关时报错并说明是哪个键；进度的设置与其他设置一样检查，
/// 文件里的 `no_progress` 不论怎样写都能读出（#1042）。
#[test]
fn switches_take_every_spelling_and_no_progress_is_read_as_one() {
    let root = temp_root("config-switches");
    let get = |key: &str| {
        let (exit, stdout, stderr) = run_cli(&root, &["--json", "config", "get", key]);
        assert_eq!(exit, 0, "{stderr}");
        serde_json::from_str::<Value>(&stdout).unwrap()["data"].clone()
    };
    for (key, typed, kept) in [
        ("serve_insight", "1", json!(true)),
        ("serve_log_requests", "0", json!(false)),
        ("serve_insight", "TRUE", json!(true)),
        ("ai_insight_enabled", "on", json!(true)),
        ("no_progress", "yes", json!(true)),
        ("no_progress", "0", json!(false)),
        ("progress_delay_seconds", "7", json!(7)),
    ] {
        let (exit, stdout, stderr) = run_cli(&root, &["--json", "config", "set", key, typed]);
        assert_eq!(exit, 0, "{key}={typed}: {stdout}{stderr}");
        assert_eq!(get(key), kept, "{key}={typed}");
    }
    for (key, typed) in [
        ("serve_insight", "maybe"),
        ("no_progress", "maybe"),
        ("progress_delay_seconds", "soon"),
    ] {
        let (exit, stdout, _) = run_cli(&root, &["--json", "config", "set", key, typed]);
        let doc: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(exit, 2, "{key}={typed}: {stdout}");
        assert!(
            doc["error"]["message"].as_str().unwrap().contains(key),
            "{stdout}"
        );
    }

    // 没有经过 `set` 检查就写下的文件（如较早的版本写的）：`no_progress` 不论写成哪种形式都读作 `true`
    let path = root.join("config.json");
    for written in [json!(true), json!(1), json!("yes"), json!("on")] {
        std::fs::write(
            &path,
            json!({ "profiles": { "default": { "extra": { "no_progress": written } } } })
                .to_string(),
        )
        .unwrap();
        assert_eq!(get("no_progress"), json!(true), "{written}");
    }
}

/// 写错的配置文件由它所用格式的解析器报错，给出出错的位置，不给出那里的文字（#1044）。
#[test]
fn a_config_file_with_a_mistake_is_reported_as_the_format_it_is_in() {
    let root = temp_root("config-mistake");
    let path = root.join("config.json");
    std::fs::write(
        &path,
        "{\n  \"current_profile\": \"default\",\n  \"profiles\": { \"default\": { \"wxid\": \"a\", } }\n}\n",
    )
    .unwrap();
    let (exit, stdout, _) = run_cli(&root, &["--json", "config", "list"]);
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        (exit, &doc["error"]["code"]),
        (3, &json!("config_error")),
        "{stdout}"
    );
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(message.contains("line 3"), "{message}");
    assert!(!message.contains("TOML"), "{message}");

    // 出错的那一行里有密钥：报错中不出现密钥
    std::fs::write(
        &path,
        r#"{ "profiles": { "default": { "decrypt_key": "sEcr3tK3y", "image_xor_key": "abc", } } }"#,
    )
    .unwrap();
    let (exit, stdout, _) = run_cli(&root, &["--json", "config", "list"]);
    assert_eq!(exit, 3, "{stdout}");
    assert!(!stdout.contains("sEcr3tK3y"), "{stdout}");
}

/// 服务层写出的文字随语言（#1389）：群聊各类消息的名字，以及微信列出、但没有会话的公众号的摘要
/// （这里清空会话表，`gh_news` 就成了这样的公众号）。
#[test]
fn service_labels_follow_the_language() {
    let root = temp_root("labels-language");
    let home = account_home_with(&root, |f| f.session_db(&[]));
    let json = |lang: &str, args: &[&str]| -> Value {
        let out = weflow(&home)
            .env("WEFLOW_LANG", lang)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{lang} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
    for (lang, summary, text) in [
        ("en", "View the official account's past messages", "Text"),
        ("zh", "查看公众号历史消息", "文本"),
    ] {
        let sessions = json(lang, &["chat", "sessions"]);
        let news = sessions["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["username"] == "gh_news")
            .unwrap_or_else(|| panic!("{lang}: no gh_news in {sessions}"));
        assert_eq!(news["summary"], summary, "{lang}");

        let media = json(lang, &["group", "media", "room1@chatroom"]);
        let names: Vec<&str> = media["data"]["typeCounts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|kind| kind["name"].as_str())
            .collect();
        assert!(names.contains(&text), "{lang}: {media}");
    }
}

/// 经 `serve` 运行的 `image auto-download status` 报告服务自己的挂钩（这里没有：测试关掉了它），
/// 回答与命令打印的文档相同。
#[test]
fn the_auto_download_status_is_the_servers() {
    let root = temp_root("auto-download");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let r = server.call("GET", "/image/auto-download/status", "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.headers["x-weflow-exit-code"], "0");
    let (exit, stdout, _) = run_cli(&home, &["--json", "image", "auto-download", "status"]);
    assert_eq!(exit, 0);
    assert_eq!(r.body, stdout);
    let doc = r.json();
    assert_eq!(doc["data"]["isHooked"], false, "{doc}");
    assert_eq!(doc["data"]["pid"], Value::Null, "{doc}");
    assert!(doc["data"]["supported"].is_boolean(), "{doc}");
    // 与其他命令一样，`std=in` 给出它对应的命令行
    let r = server.call("GET", "/image/auto-download/status?std=in", "");
    assert_eq!(
        r.json()["argv"],
        json!(["weflow", "--json", "image", "auto-download", "status"])
    );
}

#[test]
fn clearing_an_account_can_be_looked_at_first() {
    let root = temp_root("clear-dry");
    let home = account_home(&root);
    let kept = home.join("cache").join("Images").join("wxid_me_ab12");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("a.jpg"), b"jpeg").unwrap();
    let server = start(&home, &["--api-token", TOKEN]);

    // 列出会删除什么，但什么也不删除
    let r = server.call("DELETE", "/cache/clear-account?dry-run=true", "");
    assert_eq!(r.status, 200, "{}", r.body);
    let plan = &r.json()["data"];
    assert_eq!(plan["dryRun"], true);
    let paths: Vec<PathBuf> = plan["paths"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| PathBuf::from(p["path"].as_str().unwrap()))
        .collect();
    assert!(
        paths.iter().any(|p| p.ends_with("wxid_me_ab12")),
        "{paths:?}"
    );
    assert!(plan["bytes"].as_u64().unwrap() >= 4);
    assert_eq!(plan["profileKeys"][1], "wxid");
    assert!(kept.join("a.jpg").exists());
    let (_, wxid, _) = run_cli(&home, &["config", "get", "wxid"]);
    assert_eq!(wxid.trim(), "wxid_me_ab12");

    // 要删除时只带 `yes`，与 `dry-run` 一起给出时拒绝
    let r = server.call("DELETE", "/cache/clear-account?dry-run=true&yes=true", "");
    assert_eq!(r.status, 400, "{}", r.body);
}

/// 缓存的一部分是链接（Windows 上是目录联接）时，`--dry-run` 和清理释放的大小不含它指向的文件，
/// 清理后它们还在；`serve-files` 是链接时删的是其中的条目，大小也是其中的（#1664）。
#[test]
fn what_a_link_in_the_cache_points_to_is_not_in_the_size_cleared() {
    let root = temp_root("clear-link");
    let home = account_home(&root);
    let outside = |name: &str| {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("0123")).unwrap();
        std::fs::write(dir.join("0123/a.jpg"), b"jpeg").unwrap();
        dir
    };
    for (option, link, bytes) in [("--images", "Images", 0), ("--api", "serve-files", 4)] {
        let target = outside(link);
        let link = home.join("cache").join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        {
            // `mklink` 把 `/` 当作选项
            let plain = [&link, &target].map(|path| path.components().collect::<PathBuf>());
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args(plain)
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert!(made.success(), "mklink /J failed: {made}");
        }
        let clear = |confirm: &str| {
            let (exit, out, err) = run_cli(&home, &["--json", "cache", "clear", option, confirm]);
            assert_eq!(exit, 0, "{err}");
            serde_json::from_str::<Value>(&out).unwrap()["data"].clone()
        };
        let plan = clear("--dry-run");
        let planned = json!([{ "path": link, "bytes": bytes }]);
        assert_eq!((&plan["bytes"], &plan["paths"]), (&json!(bytes), &planned));
        let cleared = clear("-y");
        assert_eq!(cleared["freedBytes"], bytes, "{cleared}");
        assert_eq!(target.join("0123/a.jpg").exists(), bytes == 0, "{cleared}");
        assert!(target.exists());
    }
}

#[test]
fn commands_answer_with_the_keys_the_server_hands_over() {
    let root = temp_root("keys");
    let home = account_home(&root);
    let (exit, terminal, stderr) = run_cli(&home, &["--json", "chat", "sessions"]);
    assert_eq!(exit, 0, "{stderr}");

    // 服务为聊天页打开过数据库之后，它运行的命令就能拿到这些库的页密钥
    let server = start(&home, &["--api-token", TOKEN]);
    assert_eq!(server.call("GET", "/api/chat/sessions", "").status, 200);
    let r = server.call("GET", "/chat/sessions", "");
    assert_eq!((r.status, &r.body), (200, &terminal));

    // 给出的页密钥打不开文件、记录被截断或者根本没有给出时，命令重新派生页密钥
    for given in [vec![0u8; 80 * 3], vec![1u8; 7], Vec::new()] {
        let mut child = weflow(&home)
            .args(["--json", "chat", "sessions"])
            .env("WEFLOW_KEYS_ON_STDIN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&given).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), terminal);
    }
}

/// 像服务那样运行的 `key db` 在标准输入结束时自己结束，报 `user_interrupt`，与按 Ctrl+C 相同：
/// 已经挂钩时会先从微信中撤掉挂钩（#287）。这里在它等待微信时结束它，那时还没有挂钩。
#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn key_db_ends_by_itself_when_its_stdin_ends() {
    use std::io::{BufRead, BufReader, Read};

    let root = temp_root("key-db-stdin");
    let mut child = weflow(&root)
        .env("WEFLOW_CANCEL_ON_STDIN", "1")
        .args(["--json", "key", "db", "--timeout", "60"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // 等待微信退出或启动，取决于这台机器上微信是否正在运行
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let phase = loop {
        let line = lines
            .next()
            .expect("key db ended before it waited")
            .unwrap();
        if let Ok(event) = serde_json::from_str::<Value>(&line) {
            if event["type"] == "key_phase" {
                break event["phase"].clone();
            }
        }
    };
    assert!(phase == "quit_wechat" || phase == "open_wechat", "{phase}");
    let ended = std::time::Instant::now();
    drop(child.stdin.take());
    std::thread::spawn(move || lines.for_each(drop));
    let status = child.wait().unwrap();
    assert!(ended.elapsed() < std::time::Duration::from_secs(5));
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["error"]["code"], "user_interrupt", "{out}");
    assert_eq!(status.code(), Some(130));
}

/// 按微信 V2 缩略图的格式加密的 `plain`（一张 JPEG）：文件头之后是 AES 加密的第一个块和填充块，然后是原样的中段，
/// 最后 `xor_len` 个字节与 XOR 密钥异或。密钥由 kvcomm 中的 `code` 和账号的 `identity` 派生。
fn v2_thumbnail(plain: &[u8], code: u64, identity: &str, xor_len: usize) -> Vec<u8> {
    use aes::cipher::{Array, BlockCipherEncrypt, KeyInit};
    let (xor, aes) = weflow_core::keys::derive_image_keys(code, identity);
    let cipher = aes::Aes128::new(&aes.into());
    let mut out = vec![7, 8, 0x56, 0x32, 8, 7];
    out.extend_from_slice(&16i32.to_le_bytes());
    out.extend_from_slice(&i32::try_from(xor_len).unwrap().to_le_bytes());
    out.push(1);
    let mut block = Array::try_from(&plain[..16]).unwrap();
    cipher.encrypt_block(&mut block);
    out.extend_from_slice(&block);
    let mut padding = Array::from([16; 16]);
    cipher.encrypt_block(&mut padding);
    out.extend_from_slice(&padding);
    out.extend_from_slice(&plain[16..plain.len() - xor_len]);
    out.extend(plain[plain.len() - xor_len..].iter().map(|b| b ^ xor));
    out
}

/// `key image`（#216）：kvcomm 文件夹里的文件名给出候选的 code，用账号最新的 V2 缩略图验证由它派生的密钥对；
/// 终端上写出 `config set` 要的键名和密钥，带 `--save` 时密钥写进当前档案、不出现在回答里。
/// 文件夹里没有 code、账号里没有缩略图、扫描的预算为 0 时报各自的错误。
#[test]
fn image_keys_come_from_the_kvcomm_codes_and_can_go_to_the_profile() {
    let root = temp_root("key-image");
    let home = root.join("home");
    let kvcomm = root.join("net").join("kvcomm");
    std::fs::create_dir_all(&kvcomm).unwrap();
    for name in ["key_123_456.statistic", "other_999"] {
        std::fs::write(kvcomm.join(name), b"").unwrap();
    }
    let account = root.join("wxid_tester_1a2b");
    let identity = weflow_core::image_keys::account_identities(&account, None)
        .into_iter()
        .next()
        .unwrap();
    let (xor, aes) = weflow_core::keys::derive_image_keys(123, &identity);
    let aes = String::from_utf8(aes.to_vec()).unwrap();
    let mut jpeg = Vec::new();
    let pixels: Vec<u8> = (0..32 * 32 * 3).map(|n| (n * 17 % 256) as u8).collect();
    jpeg_encoder::Encoder::new(&mut jpeg, 90)
        .encode(&pixels, 32, 32, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let images = account
        .join("msg")
        .join("attach")
        .join("0a1b")
        .join("2026-11")
        .join("Img");
    std::fs::create_dir_all(&images).unwrap();
    std::fs::write(
        images.join("c0ffee_t.dat"),
        v2_thumbnail(&jpeg, 123, &identity, 64),
    )
    .unwrap();
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    // `weflow [--json] key image --kvcomm-dir <kv> --user-dir <user> <more>`
    let key_image = |json: bool, kv: &Path, user: &Path, more: &[&str]| {
        let (kv, user) = (kv.to_string_lossy(), user.to_string_lossy());
        let mut args = vec![
            "key",
            "image",
            "--kvcomm-dir",
            kv.as_ref(),
            "--user-dir",
            user.as_ref(),
        ];
        if json {
            args.insert(0, "--json");
        }
        args.extend_from_slice(more);
        run_cli(&home, &args)
    };

    let (exit, stdout, stderr) = key_image(true, &kvcomm, &account, &[]);
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let found = serde_json::from_str::<Value>(&stdout).unwrap()["data"].clone();
    assert_eq!(
        (
            &found["image_xor_key"],
            &found["image_aes_key"],
            &found["verified"]
        ),
        (&json!(xor), &json!(aes), &json!(true)),
        "{found}"
    );
    // 终端上：取得了什么，以及可以直接交给 `config set` 的键名和值
    let (exit, stdout, stderr) = key_image(false, &kvcomm, &account, &[]);
    assert_eq!(exit, 0, "{stderr}");
    assert!(stdout.contains("Image keys obtained"), "{stdout}");
    assert!(
        stdout.contains(&format!("image_xor_key: {xor}")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("image_aes_key: {aes}")),
        "{stdout}"
    );

    // `--save`：密钥进了档案，没有打印出来
    let (exit, stdout, stderr) = key_image(false, &kvcomm, &account, &["--save"]);
    assert_eq!(exit, 0, "{stderr}");
    assert!(
        stdout.contains("Image keys obtained and saved to the active profile"),
        "{stdout}"
    );
    assert!(!stdout.contains(&aes), "{stdout}");
    for (key, want) in [("image_xor_key", xor.to_string()), ("image_aes_key", aes)] {
        let (_, value, _) = run_cli(&home, &["config", "get", key]);
        assert_eq!(value.trim(), want, "{key}");
    }
    let (_, stdout, _) = key_image(true, &kvcomm, &account, &["--save"]);
    let saved = serde_json::from_str::<Value>(&stdout).unwrap()["data"].clone();
    assert_eq!(
        saved["saved"],
        json!(["image_xor_key", "image_aes_key"]),
        "{saved}"
    );
    assert!(saved["image_aes_key"].is_null(), "{saved}");

    // 文件夹里没有 code、账号里没有缩略图、扫描的预算为 0
    let none: &[&str] = &[];
    for (kv, user, more, exit_code, code) in [
        (&empty, &account, none, 4, "image_key_no_candidates"),
        (&kvcomm, &empty, none, 4, "image_key_no_template"),
        (
            &kvcomm,
            &account,
            &["--scan-budget", "0"][..],
            2,
            "invalid_arguments",
        ),
    ] {
        let (exit, stdout, _) = key_image(true, kv, user, more);
        assert_eq!(exit, exit_code, "{code}: {stdout}");
        let error = serde_json::from_str::<Value>(&stdout).unwrap()["error"].clone();
        assert_eq!(error["code"], code, "{error}");
    }
}

/// `key image-mem` 用 `--ciphertext` 找到的密钥只用那一块验证过，不保存：与 `--save` 一起给出时报用法错误，
/// 在任何平台上都不去读微信的内存。
#[test]
fn a_memory_key_checked_on_one_block_is_not_saved() {
    let root = temp_root("key-image-mem");
    let (exit, stdout, _) = run_cli(
        &root,
        &[
            "--json",
            "key",
            "image-mem",
            "--save",
            "--ciphertext",
            "00112233445566778899aabbccddeeff",
        ],
    );
    assert_eq!(exit, 2, "{stdout}");
    let error = serde_json::from_str::<Value>(&stdout).unwrap()["error"].clone();
    assert_eq!(error["code"], "invalid_arguments", "{error}");
    assert!(
        error["message"].as_str().unwrap().contains("--ciphertext"),
        "{error}"
    );
}

/// 文字消息只有在第一行是发送者时才去掉这一行，微信就是这样写群里收到的消息的（#656）：
/// 以 `PS:` 之类开头的私聊消息或自己发出的消息保留第一行，在终端、服务的读取和导出中都一样。
#[test]
fn only_a_first_line_naming_the_sender_is_taken_off_a_text() {
    use weflow_native::fixture::{MsgSpec, DAY, T0};
    let root = temp_root("sender-line");
    let at = T0 + 5 * DAY;
    let home = account_home_with(&root, |f| {
        f.message_shard(
            2,
            &[
                (
                    "wxid_carol",
                    vec![
                        MsgSpec::text(1, "wxid_carol", at, "PS:\nthe file is attached"),
                        MsgSpec::text(2, "wxid_me", at + 60, "Note:\nlater"),
                    ],
                ),
                (
                    "room1@chatroom",
                    vec![
                        MsgSpec::text(10, "wxid_bob", at + 120, "wxid_bob:\nTODO:\nbuy milk"),
                        MsgSpec::text(11, "wxid_me", at + 180, "Plan:\nmeet at 5"),
                    ],
                ),
            ],
        );
    });
    let expected = [
        ("wxid_carol", 1, "PS:\nthe file is attached"),
        ("wxid_carol", 2, "Note:\nlater"),
        ("room1@chatroom", 10, "TODO:\nbuy milk"),
        ("room1@chatroom", 11, "Plan:\nmeet at 5"),
    ];
    let text_of = |messages: &Value, local_id: i64| {
        messages["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["localId"] == local_id)
            .map(|m| m["parsedContent"].as_str().unwrap().to_string())
            .unwrap_or_else(|| panic!("message {local_id} in {messages}"))
    };

    let server = start(&home, &["--api-token", TOKEN]);
    for session in ["wxid_carol", "room1@chatroom"] {
        let (exit, stdout, stderr) =
            run_cli(&home, &["--json", "chat", "messages", session, "--parsed"]);
        assert_eq!(exit, 0, "{stdout}{stderr}");
        let terminal: Value = serde_json::from_str(&stdout).unwrap();
        let target = format!(
            "/api/chat/messages?session-id={}&parsed=true",
            session.replace('@', "%40")
        );
        let own = server.call("GET", &target, "");
        assert_eq!(own.status, 200, "{target}: {}", own.body);
        for &(_, local_id, text) in expected.iter().filter(|(s, ..)| *s == session) {
            assert_eq!(text_of(&terminal, local_id), text, "{session} {local_id}");
            assert_eq!(text_of(&own.json(), local_id), text, "{target} {local_id}");
        }
    }

    // 每个会话的纯文本导出写出同样的文字
    for session in ["wxid_carol", "room1@chatroom"] {
        let out = root.join(format!("{}.txt", session.replace('@', "_")));
        let (exit, stdout, stderr) = run_cli(
            &home,
            &[
                "--json",
                "export",
                "messages",
                session,
                "--format",
                "txt",
                "--out",
                out.to_str().unwrap(),
            ],
        );
        assert_eq!(exit, 0, "{stdout}{stderr}");
        let txt = std::fs::read_to_string(&out).unwrap();
        for &(_, local_id, text) in expected.iter().filter(|(s, ..)| *s == session) {
            assert!(txt.contains(text), "{session} {local_id}:\n{txt}");
        }
        assert!(!txt.contains("wxid_bob:\nTODO"), "{txt}");
    }
}

/// `sns export` 的格式名不区分大小写，不认识的格式在建文件夹之前就被拒绝（#1038）。
#[test]
fn the_moments_export_reads_its_format_in_any_case() {
    let root = temp_root("sns-export-format");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let refused = root.join("refused");
    let body = json!({ "out": refused, "format": "bogus" });
    let r = server.call("POST", "/sns/export", &body.to_string());
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["error"]["code"], "invalid_arguments");
    assert!(!refused.exists());

    let out = root.join("page");
    let (exit, stdout, stderr) = run_cli(
        &home,
        &[
            "--json",
            "sns",
            "export",
            "--format",
            "JSON",
            "--out",
            &out.to_string_lossy(),
        ],
    );
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let answer: Value = serde_json::from_str(&stdout).unwrap();
    let file = PathBuf::from(answer["data"]["filePath"].as_str().unwrap());
    assert!(
        answer["data"]["postCount"].as_u64().unwrap() > 0 && file.starts_with(&out),
        "{answer}"
    );
    assert_eq!(file.extension().and_then(|e| e.to_str()), Some("json"));
}

/// 当前的 Unix 时间（秒）。
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// 在 `home` 中写测试账号的见解记录文件：每个 `(id, seconds, millis)` 是 `wxid_bob` 的一条记录。
fn write_insight_records(home: &Path, records: &[(&str, i64, i64)]) {
    let records: Vec<_> = records
        .iter()
        .map(
            |&(id, seconds, millis)| weflow_core::insight::InsightRecord {
                id: id.into(),
                account_scope: "wxid:wxid_me".into(),
                created_at: seconds * 1000 + millis,
                session_id: "wxid_bob".into(),
                trigger_reason: "activity".into(),
                insight: id.into(),
                ..Default::default()
            },
        )
        .collect();
    std::fs::create_dir_all(home.join("insights")).unwrap();
    std::fs::write(
        home.join("insights/wxid_me.json"),
        json!({ "version": 1, "records": records }).to_string(),
    )
    .unwrap();
}

/// `insight records` 和 `insight clear` 的 `--start`、`--end` 是 Unix 秒，而记录的时间是毫秒（#1157）：
/// 从一天之后开始时什么也不列出、不删除，`--end` 包括它那一秒的全部。
#[test]
fn the_insight_records_are_picked_by_seconds() {
    let root = temp_root("insight-seconds");
    let home = account_home(&root);
    let now = unix_now();
    let day = 86_400;
    write_insight_records(&home, &[("now", now, 500), ("old", now - 2 * day, 0)]);
    let server = start(&home, &["--api-token", TOKEN]);
    let total = |query: &str| {
        let r = server.call("GET", &format!("/insight/records{query}"), "");
        assert_eq!(r.status, 200, "{query}: {}", r.body);
        r.json()["data"]["total"].as_i64().unwrap()
    };
    assert_eq!(total(""), 2);
    assert_eq!(total(&format!("?end={now}")), 2, "the whole of the second");
    assert_eq!(total(&format!("?end={}", now - day)), 1);
    assert_eq!(total(&format!("?start={}", now + day)), 0);
    assert_eq!(total(&format!("?start={}", now - day)), 1);

    let removed = |body: Value| {
        let r = server.call("DELETE", "/insight/clear", &body.to_string());
        assert_eq!(r.status, 200, "{body}: {}", r.body);
        r.json()["data"]["removed"].as_i64().unwrap()
    };
    assert_eq!(removed(json!({ "start": now + day, "yes": true })), 0);
    assert_eq!(removed(json!({ "end": now - day, "yes": true })), 1);
    assert_eq!(total(""), 1);
}

/// `insight clear` 删除之前要确认（#1243）：服务没有可以询问的终端，所以不带 `yes` 时报用法错误；
/// `dry-run` 只计数、不删除；没有可删的记录时不需要 `yes`。
#[test]
fn insight_clear_wants_yes() {
    let root = temp_root("insight-clear-yes");
    let home = account_home(&root);
    let now = unix_now();
    write_insight_records(&home, &[("a", now, 0), ("b", now - 60, 0)]);
    let server = start(&home, &["--api-token", TOKEN]);
    let clear = |body: Value| server.call("DELETE", "/insight/clear", &body.to_string());

    let refused = clear(json!({}));
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("--yes"), "{}", refused.body);

    let plan = clear(json!({ "dry-run": true }));
    assert_eq!(plan.status, 200, "{}", plan.body);
    assert_eq!(plan.json()["data"], json!({ "dryRun": true, "records": 2 }));

    let nothing = clear(json!({ "session": "wxid_nobody" }));
    assert_eq!(nothing.status, 200, "{}", nothing.body);
    assert_eq!(nothing.json()["data"]["removed"], 0);

    let done = clear(json!({ "yes": true }));
    assert_eq!(done.status, 200, "{}", done.body);
    assert_eq!(done.json()["data"]["removed"], 2);
}

/// 在 `home` 的配置里让 AI 接口指向假模型服务 `fake`，只为 Bob 打开见解。
fn use_fake_model(home: &Path, fake: &weflow_fake_model::FakeModel) {
    let base = fake.openai_base_url();
    for (key, value) in [
        ("ai_model_api_base_url", base.as_str()),
        ("ai_model_api_key", weflow_fake_model::KEY),
        ("ai_model_api_model", "fake-chat"),
        ("ai_insight_enabled", "true"),
        ("ai_insight_filter_mode", "whitelist"),
        ("ai_insight_filter_list", r#"["wxid_bob"]"#),
    ] {
        let (exit, _, stderr) = run_cli(home, &["config", "set", key, value]);
        assert_eq!(exit, 0, "{key}: {stderr}");
    }
}

/// 标准账号上的设置：AI 接口指向假模型服务 `fake`，只为 Bob 打开见解。
fn insight_home(root: &Path, fake: &weflow_fake_model::FakeModel) -> PathBuf {
    let home = account_home(root);
    use_fake_model(&home, fake);
    home
}

/// `insight scan` 运行一次静默扫描：很久没有消息的私聊（Bob 的最后一条消息在 2023 年）得到一条见解。
/// 每条新见解在 stderr 上写成 `insight` 事件（`serve --insight` 打开通知时也这样写），终端上写成「见解记录」；
/// 同一段静默不再写第二条。
#[test]
fn a_silence_scan_tells_of_each_new_insight() {
    let fake = weflow_fake_model::FakeModel::start().unwrap();
    let root = temp_root("insight-scan");
    let home = insight_home(&root, &fake);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "insight", "scan"]);
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let data = serde_json::from_str::<Value>(&stdout).unwrap()["data"].clone();
    assert_eq!(data["records"].as_array().unwrap().len(), 1, "{data}");
    let record = data["records"][0].clone();
    assert_eq!(
        (&record["sessionId"], &record["triggerReason"]),
        (&json!("wxid_bob"), &json!("silence")),
        "{record}"
    );
    assert!(!record["insight"].as_str().unwrap().is_empty(), "{record}");
    let told: Vec<Value> = stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "insight")
        .collect();
    assert_eq!(told.len(), 1, "{stderr}");
    assert_eq!(told[0]["record"], record);
    // 记录留在账号的见解里
    let (_, stdout, _) = run_cli(&home, &["--json", "insight", "records"]);
    let records = serde_json::from_str::<Value>(&stdout).unwrap()["data"]["records"].clone();
    assert_eq!(records, json!([record]));

    let (exit, stdout, stderr) = run_cli(&home, &["--json", "insight", "scan"]);
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let again = serde_json::from_str::<Value>(&stdout).unwrap()["data"].clone();
    assert_eq!(again, json!({ "records": [] }));
    assert!(!stderr.contains(r#""type":"insight""#), "{stderr}");

    // 终端上（另一个账号）：见解记录的标题和会话写在 stderr 上
    let other = temp_root("insight-scan-terminal");
    let home = insight_home(&other, &fake);
    let (exit, _, stderr) = run_cli(&home, &["insight", "scan"]);
    assert_eq!(exit, 0, "{stderr}");
    assert!(
        stderr.contains("Insight record") && stderr.contains("wxid_bob"),
        "{stderr}"
    );
}

/// 无法读取会话绑定的微博时，见解照常写出，stderr 上的一行警告写明会话和原因（#1406）。
/// UID 不合法、Cookie 的 JSON 中没有微博的条目时不联网就失败；中文的警告中原因也是中文。
/// 警告直接写到进程的 stderr，进程内的测试读取不到，因此运行 `weflow`，读它的 stderr。
#[test]
fn a_weibo_read_that_fails_is_warned_of() {
    let fake = weflow_fake_model::FakeModel::start().unwrap();
    let root = temp_root("insight-weibo");
    let home = insight_home(&root, &fake);
    let set = |key: &str, value: &str| {
        let (exit, _, stderr) = run_cli(&home, &["config", "set", key, value]);
        assert_eq!(exit, 0, "{key}: {stderr}");
    };
    let warnings = |lang: &str| -> Vec<String> {
        let out = weflow(&home)
            .env("WEFLOW_LANG", lang)
            .args(["--json", "insight", "trigger", "wxid_bob"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(out.status.code(), Some(0), "{lang}: {stderr}");
        let record =
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["record"].clone();
        assert_eq!(record["sessionId"], "wxid_bob", "{lang}: {record}");
        stderr
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|event| event["type"] == "warning")
            .map(|event| event["message"].as_str().unwrap().to_string())
            .collect()
    };
    set("ai_insight_allow_social_context", "true");
    set(
        "ai_insight_weibo_bindings",
        r#"{"wxid_bob": {"uid": "not-a-uid"}}"#,
    );
    assert_eq!(
        warnings("en"),
        [
            r#"insight: Reading the Weibo posts of "Bobby" failed, so the model is asked without them: not a Weibo UID; give at least 5 digits, or a link such as weibo.com/u/<uid>"#
        ]
    );
    assert_eq!(
        warnings("zh"),
        ["见解：读取「Bobby」的微博失败，这次提问不带微博：不是有效的微博 UID；应为至少 5 位数字，或 weibo.com/u/<uid> 这样的链接"]
    );
    set(
        "ai_insight_weibo_bindings",
        r#"{"wxid_bob": {"uid": "1234567890"}}"#,
    );
    set(
        "ai_insight_weibo_cookie",
        r#"[{"domain": ".example.com", "name": "SUB", "value": "x"}]"#,
    );
    assert_eq!(
        warnings("en"),
        [
            r#"insight: Reading the Weibo posts of "Bobby" failed, so the model is asked without them: no usable Weibo cookie entries found in the cookie JSON"#
        ]
    );
    assert_eq!(
        warnings("zh"),
        ["见解：读取「Bobby」的微博失败，这次提问不带微博：Cookie 的 JSON 中没有可用于微博的条目"]
    );
}

/// `insight today-stats` 由服务自己回答（#1264）：计数保存在服务进程中的见解引擎里，子进程里的命令看不到。
/// 比服务的启动时间新的消息算作活动，引擎为它写出见解，这个路由就把它计入。
#[test]
fn today_stats_reads_the_server_engine() {
    use weflow_native::fixture::{ContactSpec, Fixture, MsgSpec, SessionSpec};
    let fake = weflow_fake_model::FakeModel::start().unwrap();
    let root = temp_root("insight-today-stats");
    let fixture = Fixture::new(&root.path().join("data"), "wxid_me_ab12");
    // 晚于引擎启动的时刻（引擎在这之后才启动）
    let later = unix_now() + 600;
    fixture.contact_db(
        &[
            ContactSpec::new("wxid_me", 1, "Me Nick"),
            ContactSpec::new("wxid_bob", 1, "Bob"),
        ],
        &[],
    );
    fixture.session_db(&[SessionSpec {
        username: "wxid_bob",
        summary: "news",
        last_timestamp: later,
        unread: 1,
        last_msg_type: 1,
        ..Default::default()
    }]);
    fixture.message_shard(
        0,
        &[(
            "wxid_bob",
            vec![
                MsgSpec::text(1, "wxid_bob", later - 86_400, "yesterday"),
                MsgSpec::text(2, "wxid_bob", later, "news"),
            ],
        )],
    );
    let home = root.path().join("home");
    let key_hex = fixture.key_hex();
    let db_path = fixture.account_dir.to_string_lossy().to_string();
    for (key, value) in [
        ("db_path", db_path.as_str()),
        ("wxid", "wxid_me_ab12"),
        ("decrypt_key", key_hex.as_str()),
        ("serve_image_auto_download", "false"),
        ("ai_insight_notification_enabled", "false"),
    ] {
        let (exit, _, stderr) = run_cli(&home, &["config", "set", key, value]);
        assert_eq!(exit, 0, "{key}: {stderr}");
    }
    use_fake_model(&home, &fake);
    let server = start(&home, &["--api-token", TOKEN, "--insight"]);

    // 引擎每 5 秒检查一次新消息
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let written = loop {
        let r = server.call("GET", "/insight/records", "");
        assert_eq!(r.status, 200, "{}", r.body);
        if r.json()["data"]["total"].as_i64() == Some(1) {
            break r.json()["data"]["records"][0].clone();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no insight written: {:?}\n{}",
            fake.requests(),
            server.stderr.lock().unwrap().join("\n")
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    assert_eq!(written["sessionId"], "wxid_bob", "{written}");

    let r = server.call("GET", "/insight/today-stats", "");
    assert_eq!(r.status, 200, "{}", r.body);
    let stats = r.json()["data"].clone();
    let rows = stats.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{stats}");
    assert_eq!(rows[0]["sessionId"], "wxid_bob", "{stats}");
    assert_eq!(rows[0]["count"], 1, "{stats}");
}
