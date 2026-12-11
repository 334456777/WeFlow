//! 未识别项的报告（#1533）：`db check --report` 和它问要不要打开的链接，命令结束时的提示，以及服务的
//! `db unrecognized`。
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
        "Unrecognized content: localType 12345, messageXml 34"
    );
    let body = report["body"].as_str().unwrap();
    for part in [
        format!("- System: {} {}\n", std::env::consts::OS, std::env::consts::ARCH),
        "| `localType 12345` | message type 12345, shown as \"other\" | 2 | markup, text `a` | `msg` `newkind` `@version` |\n"
            .into(),
        "| `messageXml 34` | messages of type 34 whose XML cannot be read, shown without their fields | 2 | text `a` `a a` |  |\n"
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
        .split_once("\nBody of the report, for you to submit to GitHub issues:\n\n")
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
        "以下是报告正文，由你提交到 GitHub issues：",
        "| `messageXml 34` | 消息类型 34 的 XML 读不出来，各字段显示为空 | 2 | 文字 `a` `a a` |  |",
        "打开后填好报告的 GitHub issue 链接，由你在浏览器里提交：",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
}

/// 没有未识别项时没有报告，也没有提示。
#[test]
fn there_is_no_report_without_unrecognized_content() {
    let root = temp_root("report-nothing");
    let home = account_home(&root);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "db", "check", "--report"]);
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
}

/// [`on_terminal`] 中 stdout 在哪里。
#[cfg(unix)]
#[derive(Clone, Copy)]
enum Stdout {
    /// 与 stdin、stderr 在同一个终端上。
    Terminal,
    /// 被接走（如存进文件）。
    Piped,
}

/// 在伪终端上运行 `cmd`（stdin 和 stderr 是终端，stdout 在 `stdout`），终端上先输入好 `answer`：
/// （退出码，接走的 stdout，终端上显示的）。
#[cfg(unix)]
fn on_terminal(
    mut cmd: std::process::Command,
    stdout: Stdout,
    answer: &str,
) -> (i32, String, String) {
    use std::io::{Read, Write};
    use std::process::Stdio;

    let (mut master, slave) = super::browser::open_terminal();
    let copy = || Stdio::from(slave.try_clone().unwrap());
    cmd.stdin(copy());
    cmd.stdout(match stdout {
        Stdout::Terminal => copy(),
        Stdout::Piped => Stdio::piped(),
    });
    cmd.stderr(Stdio::from(slave));
    let child = cmd.spawn().unwrap();
    // 这里留着的从设备的副本随命令丢弃，命令结束后读主设备才会结束
    drop(cmd);
    let mut shown = master.try_clone().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        let mut buf = [0u8; 4096];
        // 命令结束后，Linux 上读主设备报错，macOS 上读到结尾
        while let Ok(n @ 1..) = shown.read(&mut buf) {
            text.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&text).into_owned()
    });
    master.write_all(answer.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    drop(master);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
        reader.join().unwrap(),
    )
}

/// `db check --report` 在终端上打印完报告后问要不要打开链接：同意时把链接作为一个参数交给打开浏览器的程序，
/// 只打开一次；其他回答不打开，其中直接按 Enter 时显示链接。全在终端上时由提问代替打印链接，打不开浏览器时才印出来；
/// stdout 被接走时照常写出链接，也照样问。启动不了打开浏览器的程序时说明要自己打开，命令照样成功。
/// 不是终端、`--json`、没有要求报告或没有未识别项时不问，也不打开。
#[cfg(unix)]
#[test]
fn the_link_is_opened_only_when_the_user_agrees() {
    use super::browser::Opener;
    use std::time::{Duration, Instant};

    const QUESTION: &str =
        "Open the link filled in with this report in your browser? [y/n, Enter shows the link] ";
    const REPORT: &[&str] = &["db", "check", "--report"];

    let root = temp_root("report-open");
    let home = home_with_unknown_types(&root);
    let opener = Opener::new(&root, root.join("opened.txt"));
    let command = |home: &Path, args: &[&str]| {
        let mut cmd = weflow(home);
        cmd.env("NO_COLOR", "1").envs(opener.env()).args(args);
        cmd
    };

    let (_, doc, _) = run_cli(&home, &["--json", "db", "check", "--report"]);
    let doc: Value = serde_json::from_str(&doc).unwrap();
    let link = doc["data"]["report"]["url"].as_str().unwrap();

    // 不同意：不打开，全在终端上时没有印出链接。直接按 Enter：显示链接，也不打开
    for (answer, shows) in [("n\n", false), ("yy\n", false), ("\n", true)] {
        let (exit, _, shown) = on_terminal(command(&home, REPORT), Stdout::Terminal, answer);
        assert_eq!(exit, 0, "{shown}");
        // 每一部分只写一遍
        for part in ["Not recognized:", "| `messageXml 34` |", QUESTION] {
            assert_eq!(
                shown.matches(part).count(),
                1,
                "{part}, {answer:?}: {shown}"
            );
        }
        assert_eq!(shown.contains(link), shows, "{answer:?}: {shown}");
        assert_eq!(shown.contains(NEW_ISSUE), shows, "{answer:?}: {shown}");
        // stdout 被接走：链接写在里面，也照样问；按 Enter 时在终端上也显示，不再写进 stdout
        let (exit, stdout, shown) = on_terminal(command(&home, REPORT), Stdout::Piped, answer);
        assert_eq!(exit, 0, "{shown}");
        let printed = stdout.lines().filter(|line| *line == link).count();
        assert_eq!(printed, 1, "{answer:?}: {stdout}");
        assert!(shown.contains(QUESTION), "{answer:?}: {shown}");
        assert_eq!(shown.contains(link), shows, "{answer:?}: {shown}");
    }
    // 不是终端、`--json`、没有要求报告、没有未识别项：不问
    let (_, stderr) = run(&home, "en", REPORT);
    assert_eq!(stderr, "");
    for args in [
        &["--json", "db", "check", "--report"][..],
        &["db", "check"][..],
    ] {
        let (exit, _, shown) = on_terminal(command(&home, args), Stdout::Terminal, "y\n");
        assert_eq!(exit, 0, "{shown}");
        assert!(!shown.contains(QUESTION), "{args:?}: {shown}");
    }
    let known = temp_root("report-open-nothing");
    let nothing = account_home(&known);
    let (exit, _, shown) = on_terminal(command(&nothing, REPORT), Stdout::Terminal, "y\n");
    assert_eq!(exit, 0, "{shown}");
    assert!(!shown.contains(QUESTION), "{shown}");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(opener.opened(), Vec::<String>::new());

    // 同意：打开一次，打开的就是报告的链接
    let (exit, _, shown) = on_terminal(command(&home, REPORT), Stdout::Terminal, "y\n");
    assert_eq!(exit, 0, "{shown}");
    assert!(!shown.contains(NEW_ISSUE), "{shown}");
    let deadline = Instant::now() + Duration::from_secs(30);
    while opener.opened().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(opener.opened(), [link]);

    // 打不开浏览器：没有印过的链接随警告印出来，印过的不再印
    let empty = root.join("no-programs");
    std::fs::create_dir_all(&empty).unwrap();
    let warning = "cannot open the browser; open the link of the report yourself";
    let mut without = command(&home, REPORT);
    without.env("PATH", &empty);
    let (exit, _, shown) = on_terminal(without, Stdout::Terminal, "y\n");
    assert_eq!(exit, 0, "{shown}");
    assert!(shown.contains(warning), "{shown}");
    assert!(shown.contains(link), "{shown}");
    let mut without = command(&home, REPORT);
    without.env("PATH", &empty);
    let (exit, stdout, shown) = on_terminal(without, Stdout::Piped, "y\n");
    assert_eq!(exit, 0, "{shown}");
    assert!(shown.contains(warning), "{shown}");
    assert!(!shown.contains(NEW_ISSUE), "{shown}");
    assert!(stdout.contains(link), "{stdout}");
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

    // 不是读取的方法，也没有 `/api/` 的路由；服务所在的电脑上没有打开浏览器的参数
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
