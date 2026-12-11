//! 未识别项（#1532）：`db check` 的两种输出、它作为后台作业运行，以及读取第一次遇到时在 stderr 打的一行。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use weflow_native::fixture::{Fixture, MsgSpec, SessionSpec, T0};

use super::common::{
    account_home_with, contract, misfits, run_cli, start, temp_root, weflow, TOKEN,
};

/// 标准账号另加一个会话，其中有不认识的 `local_type` 和读不出的语音各两条；内容为空的消息和 `<type>` 不在表中的
/// app 消息不算未识别项（#1712）。
pub(super) fn home_with_unknown_types(root: &Path) -> PathBuf {
    account_home_with(root, |f| {
        let app = "<msg><appmsg><title>confidential</title><type>999</type></appmsg></msg>";
        let msg = |id, local_type, content: &str| {
            MsgSpec::text(id, "wxid_bob", T0 + id, content).of_type(local_type)
        };
        f.message_shard(
            2,
            &[(
                "wxid_carol",
                vec![
                    msg(1, 12345, "confidential"),
                    msg(2, 12345, "<msg version=\"1\"><newkind/></msg>"),
                    msg(3, 34, "confidential"),
                    msg(4, 34, "confidential words"),
                    msg(5, 1, "hello"),
                    msg(6, 49, app),
                    msg(7, (999 << 32) | 49, app),
                    msg(8, (17 << 32) | 11000, ""),
                ],
            )],
        );
        f.session_db(&["wxid_bob", "wxid_carol"].map(|username| SessionSpec {
            username,
            last_timestamp: T0,
            last_msg_type: 1,
            ..Default::default()
        }));
    })
}

/// `db check` 在这个账号里列出的未识别项。
pub(super) fn items() -> Value {
    json!([
        {
            "kind": "localType",
            "localType": 12345,
            "tags": ["msg", "newkind"],
            "attributes": ["version"],
            "forms": ["markup", "text"],
            "textPatterns": ["a"],
            "count": 2,
        },
        {
            "kind": "messageXml",
            "localType": 34,
            "forms": ["text"],
            "textPatterns": ["a", "a a"],
            "count": 2,
        },
    ])
}

pub(super) fn assert_no_account_data(text: &str) {
    for secret in ["wxid_", "confidential", "Msg_", "chatroom", "1700000"] {
        assert!(!text.contains(secret), "{secret} is in {text}");
    }
}

/// `stderr` 中 `type` 为 `kind` 的事件。
pub(super) fn events(stderr: &str, kind: &str) -> Vec<Value> {
    stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == kind)
        .collect()
}

/// 命令结束时的提示，`n` 是未识别项的种数。
pub(super) fn hint(lang: &str, n: usize) -> String {
    if lang == "zh" {
        format!("遇到 {n} 种没有认出来的内容；`weflow db check --report` 可以生成提交到 GitHub issue 的报告，不含聊天数据")
    } else {
        format!(
            "Some content was not recognized (kinds: {n}); `weflow db check --report` writes a report of it for a \
             GitHub issue, without chat data"
        )
    }
}

#[test]
fn a_check_lists_unknown_types_as_json_and_as_text() {
    let root = temp_root("check-cli");
    let home = home_with_unknown_types(&root);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "db", "check"]);
    assert_eq!(exit, 0, "{stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(doc["data"]["items"], items());
    assert_eq!(doc["data"].get("report"), None);
    assert_eq!(doc["data"].get("unreported"), None);
    assert_no_account_data(&stdout);
    // stderr 上只有结束时的提示
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    let hints = events(&stderr, "unrecognized_summary");
    assert_eq!(hints[0]["message"], hint("en", 2));
    assert_eq!(hints[0]["items"], items());
    assert_no_account_data(&stderr);

    let said = |lang: &str| {
        let out = weflow(&home)
            .env("WEFLOW_LANG", lang)
            .env("NO_COLOR", "1")
            .args(["db", "check"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("{}\n", hint(lang, 2))
        );
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_no_account_data(&text);
        text
    };
    let (tables, messages) = (&doc["data"]["tables"], &doc["data"]["messages"]);
    assert_eq!(
        said("en"),
        format!(
            "Messages read: {messages}\nMessage tables: {tables}\nNot recognized:\n\
             \x20 message type 12345, shown as \"other\"  (messages: 2)\n    content: markup, text; looks like a\n    msg newkind @version\n\
             \x20 messages of type 34 whose XML cannot be read, shown without their fields  (messages: 2)\n\
             \x20   content: text; looks like a | a a\n"
        )
    );
    assert_eq!(
        said("zh"),
        format!(
            "读取的消息：{messages}\n消息表：{tables}\n不认识的：\n\
             \x20 消息类型 12345，显示为「其他消息」（消息数：2）\n    内容：标记、文字；样子：a\n    msg newkind @version\n\
             \x20 消息类型 34 的 XML 读不出来，各字段显示为空（消息数：2）\n    内容：文字；样子：a | a a\n"
        )
    );
}

/// `--all` 另外列出内容为空的不认识的类型和 `<type>` 不在表中的 app 消息（#1712）；它与 `--report` 不能一起用，
/// 报告里没有这两类。
#[test]
fn a_check_with_all_lists_what_is_not_reported() {
    let root = temp_root("check-all");
    let home = home_with_unknown_types(&root);
    let (exit, stdout, stderr) = run_cli(&home, &["--json", "db", "check", "--all"]);
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    let data = &doc["data"];
    assert_eq!(data["items"], items());
    assert_eq!(data.get("report"), None);
    let empty_type = (17_i64 << 32) | 11000;
    assert_eq!(
        data["unreported"],
        json!([
            { "kind": "emptyContent", "localType": empty_type, "count": 1 },
            {
                "kind": "appType",
                "appType": 999,
                "tags": ["appmsg", "msg", "title", "type"],
                "count": 2,
            },
        ])
    );
    let fits = json!({ "$ref": "#/components/schemas/DbCheck" });
    assert_eq!(
        misfits(&contract(), &fits, data),
        Vec::<String>::new(),
        "{data}"
    );
    // 命令结束时的提示也只数未识别项
    assert_eq!(
        events(&stderr, "unrecognized_summary")[0]["message"],
        hint("en", 2)
    );
    assert_no_account_data(&stdout);

    // 与 `--report` 不能一起用；报告里没有这两类
    let (exit, stdout, _) = run_cli(&home, &["--json", "db", "check", "--all", "--report"]);
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        (exit, &doc["error"]["code"]),
        (2, &json!("invalid_arguments")),
        "{stdout}"
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--report"),
        "{stdout}"
    );
    let (exit, stdout, _) = run_cli(&home, &["--json", "db", "check", "--report"]);
    assert_eq!(exit, 0, "{stdout}");
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    let body = doc["data"]["report"]["body"].as_str().unwrap();
    for left_out in [
        empty_type.to_string().as_str(),
        "999",
        "appType",
        "emptyContent",
    ] {
        assert!(!body.contains(left_out), "{left_out} is in {body}");
    }

    let said = |lang: &str| {
        let out = weflow(&home)
            .env("WEFLOW_LANG", lang)
            .env("NO_COLOR", "1")
            .args(["db", "check", "--all"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let en = said("en");
    assert!(
        en.ends_with(&format!(
            "Not recognized, not reported:\n\
             \x20 message type {empty_type} with empty content  (messages: 1)\n\
             \x20 app message type 999, shown as a link  (messages: 2)\n    appmsg msg title type\n"
        )),
        "{en}"
    );
    let zh = said("zh");
    assert!(
        zh.ends_with(&format!(
            "认不出、不进报告的：\n\
             \x20 消息类型 {empty_type}，内容为空（消息数：1）\n\
             \x20 app 消息类型 999，按链接显示（消息数：2）\n    appmsg msg title type\n"
        )),
        "{zh}"
    );
    assert_no_account_data(&en);
    assert_no_account_data(&zh);
}

#[test]
fn a_check_that_finds_nothing_says_so() {
    let root = temp_root("check-nothing");
    let home = account_home_with(&root, |_: &Fixture| {});
    let (exit, stdout, stderr) = run_cli(&home, &["db", "check"]);
    assert_eq!((exit, stderr.as_str()), (0, ""));
    assert!(stdout.ends_with("Everything was recognized.\n"), "{stdout}");
}

/// `POST /db/check` 可以作为后台作业运行，报告进度，结果符合契约；它不是读取，没有 `GET` 路由。
#[test]
fn a_check_runs_as_a_job() {
    let root = temp_root("check-job");
    let home = home_with_unknown_types(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    assert_eq!(server.call("GET", "/db/check", "").status, 405);
    let r = server.request(
        "POST",
        "/db/check",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    // 事件流在作业结束后结束
    let events = server.call("GET", &format!("/jobs/{id}/events"), "").body;
    assert!(events.contains("\"stage\":\"check\""), "{events}");
    let job = server.call("GET", &format!("/jobs/{id}"), "").json()["data"].clone();
    assert_eq!(job["status"], "succeeded", "{job}");
    let data = &job["result"]["data"];
    assert_eq!(data["items"], items());
    assert_no_account_data(&data.to_string());
    let fits = json!({ "$ref": "#/components/schemas/DbCheck" });
    assert_eq!(
        misfits(&contract(), &fits, data),
        Vec::<String>::new(),
        "{data}"
    );
}

/// 读取第一次遇到一种形状时在 stderr 打一行，命令行和服务进程都是；只有形状。
#[test]
fn each_shape_is_announced_once_on_stderr() {
    let root = temp_root("check-announce");
    let home = home_with_unknown_types(&root);
    let want = [("localType", 12345), ("messageXml", 34)];
    let shapes = |events: &[Value]| -> Vec<(String, i64)> {
        let mut shapes: Vec<(String, i64)> = events
            .iter()
            .map(|event| {
                let kind = event["item"]["kind"].as_str().unwrap();
                (
                    kind.to_string(),
                    event["item"]["localType"].as_i64().unwrap(),
                )
            })
            .collect();
        shapes.sort_by_key(|(_, value)| std::cmp::Reverse(*value));
        shapes
    };
    let args = ["chat", "messages", "wxid_carol", "--parsed"];
    let (exit, _, stderr) = run_cli(&home, &[&["--json"], &args[..]].concat());
    assert_eq!(exit, 0, "{stderr}");
    let printed = events(&stderr, "unrecognized");
    assert_eq!(
        shapes(&printed),
        want.map(|(kind, value)| (kind.to_string(), value))
    );
    assert_no_account_data(&json!(printed).to_string());

    let (exit, _, stderr) = run_cli(&home, &args);
    assert_eq!(exit, 0, "{stderr}");
    // stderr 上另有视图的附注
    let mut lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("unrecognized:"))
        .collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "unrecognized: message type 12345, shown as \"other\"",
            "unrecognized: messages of type 34 whose XML cannot be read, shown without their fields",
        ]
    );

    let server = start(&home, &["--api-token", TOKEN]);
    for _ in 0..2 {
        let r = server.call(
            "GET",
            "/api/chat/messages?session-id=wxid_carol&parsed=true",
            "",
        );
        assert_eq!(r.status, 200, "{}", r.body);
    }
    // 两次读取都回答之后，第一次打的行已经写出；读它的线程可能还没读到
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let printed = loop {
        let printed = events(&server.stderr.lock().unwrap().join("\n"), "unrecognized");
        if printed.len() >= want.len() || std::time::Instant::now() > deadline {
            break printed;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(
        shapes(&printed),
        want.map(|(kind, value)| (kind.to_string(), value))
    );
}
