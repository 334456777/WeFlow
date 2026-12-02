//! 未识别项的报告（#1533）：`db check --report` 和 `--open`，命令结束时的提示，以及服务的 `db unrecognized`。
//! 输出里都没有账号的数据。

use std::path::Path;

use serde_json::{json, Value};

use super::check::{assert_no_account_data, events, hint, home_with_unknown_types, items};
use super::common::{
    account_home, contract, misfits, run_cli, start, temp_root, weflow, Server, TOKEN,
};

/// 新 issue 的链接的开头。
const NEW_ISSUE: &str = "https://github.com/334456777/WeFlow/issues/new?title=";

/// 以 `lang` 运行 `weflow <args>`：（stdout，stderr）。
fn run(home: &Path, lang: &str, args: &[&str]) -> (String, String) {
    let out = weflow(home)
        .env("WEFLOW_LANG", lang)
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (text(&out.stdout), text(&out.stderr))
}

/// 百分号编码的 `text` 解码之后。
fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte == b'%' {
            let hex = std::str::from_utf8(&after[..2]).unwrap();
            bytes.push(u8::from_str_radix(hex, 16).unwrap());
            rest = &after[2..];
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).unwrap()
}

/// 检查一份报告：链接带着标题和正文，里面没有账号的数据和它所在的文件夹 `home`。
fn assert_report(report: &Value, home: &Path) {
    let text = |key: &str| report[key].as_str().unwrap();
    let query = text("url").strip_prefix(NEW_ISSUE).unwrap();
    let (title, body) = query.split_once("&body=").unwrap();
    assert_eq!(
        (decoded(title).as_str(), decoded(body).as_str()),
        (text("title"), text("body"))
    );
    assert_eq!(report["truncated"], false);
    assert_no_account_data(&report.to_string());
    assert_no_account_data(&decoded(text("url")));
    let home = home.to_string_lossy();
    assert!(!decoded(text("url")).contains(&*home), "{report}");
    let fits = json!({ "$ref": "#/components/schemas/UnrecognizedReport" });
    assert_eq!(misfits(&contract(), &fits, report), Vec::<String>::new());
}

/// `--report` 在结果后面打印报告的全文和链接，不再提示怎样报告；`--json` 的结果里有同样的报告。
#[test]
fn a_check_writes_a_report_and_its_link() {
    let root = temp_root("report-cli");
    let home = home_with_unknown_types(&root);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "db", "check", "--report"]);
    assert_eq!(exit, 0, "{stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    let report = &doc["data"]["report"];
    assert_report(report, &home);
    assert_eq!(
        report["title"],
        "Unrecognized content: localType 12345, appType 999"
    );
    let body = report["body"].as_str().unwrap();
    for part in [
        format!("- System: {} {}\n", std::env::consts::OS, std::env::consts::ARCH),
        "| `localType 12345` | message type 12345, shown as \"other\" | 2 | `msg` `newkind` |\n".into(),
        "| `appType 999` | app message type 999, shown as a link | 2 | `appmsg` `msg` `title` `type` |\n"
            .into(),
    ] {
        assert!(body.contains(&part), "{part} is not in {body}");
    }
    // 版本取自 git tag，与 Cargo.toml 的不一定相同
    let (_, version) = body.split_once("\n- WeFlow: ").unwrap();
    assert!(version.starts_with(|c: char| c.is_ascii_digit()), "{body}");
    let fits = json!({ "$ref": "#/components/schemas/DbCheck" });
    assert_eq!(
        misfits(&contract(), &fits, &doc["data"]),
        Vec::<String>::new()
    );
    assert_eq!(events(&stderr, "unrecognized_summary").len(), 1);
    assert_no_account_data(&stderr);

    let (text, stderr) = run(&home, "en", &["db", "check", "--report"]);
    assert_eq!(stderr, "");
    let (_, rest) = text
        .split_once("\nReport, without chat data; read it before you submit it:\n\n")
        .unwrap();
    let (printed, link) = rest
        .split_once(
            "\nLink that opens a new GitHub issue filled in with it, for you to submit:\n\n",
        )
        .unwrap();
    assert_eq!(printed, body);
    assert_eq!(link, format!("{}\n", report["url"].as_str().unwrap()));

    let (text, stderr) = run(&home, "zh", &["db", "check", "--report"]);
    assert_eq!(stderr, "");
    assert_no_account_data(&text);
    assert_no_account_data(&decoded(text.lines().last().unwrap()));
    for part in [
        "报告，不含聊天数据，提交之前可以先看一遍：",
        "| `appType 999` | app 消息类型 999，显示为「链接消息」 | 2 | `appmsg` `msg` `title` `type` |",
        "打开后填好报告的 GitHub issue 链接，由你在浏览器里提交：",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
}

/// 没有未识别项时没有报告，也没有提示；`--open` 要和 `--report` 一起给。
#[test]
fn there_is_no_report_without_unrecognized_content() {
    let root = temp_root("report-nothing");
    let home = account_home(&root);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "db", "check", "--report", "--open"]);
    assert_eq!((exit, stderr.as_str()), (0, ""), "{stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["data"]["items"], json!([]));
    assert_eq!(doc["data"].get("report"), None);
    let (text, stderr) = run(&home, "en", &["db", "check", "--report"]);
    assert!(text.ends_with("Everything was recognized.\n"), "{text}");
    assert_eq!(stderr, "");
    // stderr 上另有视图的附注
    let (_, stderr) = run(&home, "en", &["chat", "sessions"]);
    assert!(!stderr.contains("db check --report"), "{stderr}");

    let (exit, _, stderr) = run_cli(&home, &["db", "check", "--open"]);
    assert_eq!(exit, 2);
    assert!(stderr.contains("--report"), "{stderr}");
}

/// `--open` 把链接作为一个参数交给打开浏览器的程序，只打开一次；启动不了它时说明要自己打开，命令照样成功。
#[cfg(unix)]
#[test]
fn the_link_is_opened_only_when_asked() {
    use super::browser::Opener;
    use std::time::{Duration, Instant};

    let root = temp_root("report-open");
    let home = home_with_unknown_types(&root);
    let check = |opener: &Opener, args: &[&str]| -> Value {
        let out = weflow(&home)
            .envs(opener.env())
            .args([&["--json", "db", "check", "--report"], args].concat())
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let opener = Opener::new(&root, root.join("opened.txt"));
    check(&opener, &[]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(opener.opened(), Vec::<String>::new());
    let doc = check(&opener, &["--open"]);
    let deadline = Instant::now() + Duration::from_secs(30);
    while opener.opened().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        opener.opened(),
        [doc["data"]["report"]["url"].as_str().unwrap()]
    );

    let empty = root.join("no-programs");
    std::fs::create_dir_all(&empty).unwrap();
    let out = weflow(&home)
        .env("PATH", &empty)
        .args(["db", "check", "--report", "--open"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cannot open the browser; open the link of the report yourself"),
        "{stderr}"
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains(NEW_ISSUE));
}

/// 别的命令遇到了未识别项时，结束时在 stderr 用一行提示，不论命令成不成功；stdout 不变。
#[test]
fn other_commands_hint_once_on_stderr() {
    let root = temp_root("report-hint");
    let home = home_with_unknown_types(&root);
    let args = ["chat", "messages", "wxid_carol", "--parsed"];
    for lang in ["en", "zh"] {
        let (stdout, stderr) = run(&home, lang, &args);
        let hints = stderr
            .lines()
            .filter(|line| line.contains("db check --report"));
        assert_eq!(hints.collect::<Vec<_>>(), [hint(lang, 2)], "{stderr}");
        assert!(!stdout.contains("db check --report"), "{stdout}");
        assert!(
            stderr.ends_with(&format!("{}\n", hint(lang, 2))),
            "{stderr}"
        );
    }
    let (exit, stdout, stderr) = run_cli(&home, &[&["--json"], &args[..]].concat());
    assert_eq!(exit, 0, "{stderr}");
    assert!(!stdout.contains("unrecognized"), "{stdout}");
    let hints = events(&stderr, "unrecognized_summary");
    assert_eq!(hints.len(), 1, "{stderr}");
    assert_eq!(hints[0]["items"], items());
    assert_no_account_data(&hints[0].to_string());

    // 写不出文件的导出
    let out = root.join("not-a-folder");
    std::fs::write(&out, "").unwrap();
    let out = out.join("carol.json").to_string_lossy().into_owned();
    let export = ["export", "messages", "--session-id", "wxid_carol"];
    let export = [&export[..], &["--format", "json", "--out", &out]].concat();
    let (exit, _, stderr) = run_cli(&home, &[&["--json"], &export[..]].concat());
    assert_ne!(exit, 0, "{stderr}");
    assert!(
        events(&stderr, "unrecognized_summary").len() <= 1,
        "{stderr}"
    );
}

/// `GET /db/unrecognized` 的 `data`。
fn summary(server: &Server) -> Value {
    let r = server.call("GET", "/db/unrecognized", "");
    assert_eq!(r.status, 200, "{}", r.body);
    let data = r.json()["data"].clone();
    let fits = json!({ "$ref": "#/components/schemas/UnrecognizedSummary" });
    assert_eq!(
        misfits(&contract(), &fits, &data),
        Vec::<String>::new(),
        "{data}"
    );
    assert_no_account_data(&data.to_string());
    data
}

/// 各种未识别项的次数。
fn counts(data: &Value) -> Vec<u64> {
    let items = data["items"].as_array().unwrap();
    items.iter().map(|i| i["count"].as_u64().unwrap()).collect()
}

/// 服务把进程内的读取、子进程里的命令和作业遇到的未识别项汇总在一起，改了配置也保留；有未识别项时带着报告。
#[test]
fn a_server_sums_up_what_its_reads_commands_and_jobs_met() {
    let root = temp_root("report-serve");
    let home = home_with_unknown_types(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    assert_eq!(summary(&server), json!({ "items": [] }));

    let read = "/api/chat/messages?session-id=wxid_carol&parsed=true";
    assert_eq!(server.call("GET", read, "").status, 200);
    let met = summary(&server);
    assert_eq!(met["items"], items());
    assert_report(&met["report"], &home);

    // 子进程里的导出遇到的并入，标签名也在；结果里不多出别的
    let out = root.join("carol.json");
    let export = json!({ "session-id": "wxid_carol", "format": "json", "out": out });
    let r = server.call("POST", "/export/messages", &export.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(counts(&summary(&server)), [4, 4]);
    assert_eq!(summary(&server)["items"][0]["tags"], items()[0]["tags"]);

    // 作业同样并入
    let auth = format!("Bearer {TOKEN}");
    let headers = [
        ("Authorization", auth.as_str()),
        ("Prefer", "respond-async"),
    ];
    let r = server.request("POST", "/db/check", &headers, r#"{"report":true}"#);
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    server.call("GET", &format!("/jobs/{id}/events"), "");
    let job = server.call("GET", &format!("/jobs/{id}"), "").json()["data"].clone();
    assert_report(&job["result"]["data"]["report"], &home);
    assert_eq!(counts(&summary(&server)), [6, 6]);

    // 改了配置之后进程内的读取换了 hub，汇总仍在
    let set = json!({ "key": "progress_delay_seconds", "value": "7" });
    assert_eq!(
        server.call("PUT", "/config/set", &set.to_string()).status,
        200
    );
    assert_eq!(server.call("GET", read, "").status, 200);
    assert_eq!(counts(&summary(&server)), [8, 8]);

    // 不是读取的方法，也没有 `/api/` 的路由；服务所在的电脑上不打开浏览器
    assert_eq!(server.call("POST", "/db/unrecognized", "").status, 405);
    assert_eq!(server.call("GET", "/api/db/unrecognized", "").status, 404);
    let r = server.call("POST", "/db/check", r#"{"report":true,"open":true}"#);
    assert_eq!(r.status, 400, "{}", r.body);
    let doc = server.call("GET", "/openapi.json", "").json();
    let args = &doc["paths"]["/db/check"]["post"]["requestBody"]["content"]["application/json"]
        ["schema"]["properties"];
    assert!(args["report"].is_object(), "{args}");
    assert_eq!(args.get("open"), None);
}

/// 在终端里问 `db unrecognized`：这个进程没有读过账号，没有未识别项。
#[test]
fn a_process_of_its_own_has_met_nothing() {
    let root = temp_root("report-own");
    let home = home_with_unknown_types(&root);
    let (text, stderr) = run(&home, "en", &["db", "unrecognized"]);
    assert_eq!(
        text,
        "Nothing was met by this process; `weflow db check` scans the whole account.\n"
    );
    assert_eq!(stderr, "");
    let (exit, stdout, _) = run_cli(&home, &["--json", "db", "unrecognized"]);
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!((exit, &doc["data"]), (0, &json!({ "items": [] })));
}
