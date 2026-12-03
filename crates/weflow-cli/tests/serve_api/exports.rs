//! 列表导出：按种类导出联系人，各种格式，带页面和头像的 zip，只导出指定的会话，足迹；
//! 另有消息导出的 zip（媒体文件夹的名字、`--out` 的写法）和空的格式名。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::common::{
    account_home, account_home_with, add_bob_image, run_cli, set_image_xor_key, start, temp_root,
    TOKEN,
};

#[test]
fn contacts_come_parsed_and_export_by_kind() {
    let root = temp_root("contacts");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    // 联系人页读的列表（进程内路由），与命令行给出的相同
    let r = server.call("GET", "/api/chat/contacts?parsed=true", "");
    let (_, stdout, _) = run_cli(&home, &["--json", "chat", "contacts", "--parsed"]);
    assert_eq!((r.status, &r.body), (200, &stdout));
    let kinds: Vec<String> = r.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["type"].as_str().unwrap().to_string())
        .collect();
    assert!(
        kinds.iter().any(|k| k == "group") && kinds.iter().any(|k| k == "friend"),
        "{kinds:?}"
    );

    let out = root.join("groups.json");
    let (exit, _, stderr) = run_cli(
        &home,
        &[
            "--json",
            "export",
            "contacts",
            "--parsed",
            "--kind",
            "group",
            "--out",
            &out.to_string_lossy(),
        ],
    );
    assert_eq!(exit, 0, "{stderr}");
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let written = written.as_array().unwrap();
    assert_eq!(
        written.len(),
        kinds.iter().filter(|k| *k == "group").count()
    );
    assert!(written
        .iter()
        .all(|c| c["type"] == "group" && c.get("extra_buffer").is_none()));

    // `--kind` 只用于解析过的列表，不带 `--parsed` 时报用法错误
    let (exit, _, _) = run_cli(
        &home,
        &[
            "export",
            "contacts",
            "--kind",
            "group",
            "--out",
            &out.to_string_lossy(),
        ],
    );
    assert_eq!(exit, 2);
}

/// 列表导出成表格（#659）：每个会话或联系人一行；JSON 和文本写出列表本身；消息专用的格式被拒绝。
#[test]
fn list_exports_write_the_rows_in_every_format() {
    use std::io::Read;
    let root = temp_root("list-exports");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let out = root.join("out");
    for (route, more) in [
        ("/export/sessions", json!({})),
        ("/export/contacts", json!({})),
        ("/export/contacts", json!({ "parsed": true })),
    ] {
        let mut written = std::collections::HashMap::new();
        for format in ["html", "sql", "excel", "csv", "json", "txt"] {
            let mut body = more.clone();
            body["format"] = json!(format);
            body["out"] = json!(out);
            let r = server.call("POST", route, &body.to_string());
            assert_eq!(r.status, 200, "{route} as {format}: {}", r.body);
            let path = PathBuf::from(r.json()["data"]["out"].as_str().unwrap());
            let text = if format == "excel" {
                // 工作簿里的字符串在它的某个 XML 部件中
                let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
                let mut all = String::new();
                for i in 0..zip.len() {
                    let _ = zip.by_index(i).unwrap().read_to_string(&mut all);
                }
                all
            } else {
                std::fs::read_to_string(&path).unwrap()
            };
            // CSV 以字节顺序标记（BOM）开头，Excel 靠它才按 UTF-8 读取（#1075）
            assert_eq!(
                text.starts_with('\u{feff}'),
                format == "csv",
                "{route} as {format} ({more})"
            );
            assert!(
                text.contains("wxid_bob"),
                "{route} as {format} ({more}) has no row for wxid_bob"
            );
            written.insert(format, text);
        }
        // 文本是带缩进的 JSON，与 JSON 导出的是同一个列表
        let list: Value = serde_json::from_str(&written["json"]).unwrap();
        assert!(list.as_array().is_some_and(|rows| rows.len() > 1), "{list}");
        let txt: Value = serde_json::from_str(&written["txt"])
            .unwrap_or_else(|e| panic!("{route} as txt ({more}): {e}: {}", written["txt"]));
        assert_eq!(txt, list, "{route} as txt ({more})");
        assert!(
            written["txt"].lines().count() > list.as_array().unwrap().len(),
            "{route} as txt ({more}) is not laid out on lines"
        );
        for format in ["chatlab", "weclone"] {
            let mut body = more.clone();
            body["format"] = json!(format);
            body["out"] = json!(out.join("refused"));
            let r = server.call("POST", route, &body.to_string());
            assert_eq!(r.status, 400, "{route} as {format}: {}", r.body);
            assert_eq!(r.json()["error"]["code"], "invalid_arguments");
        }
    }
    assert!(!out.join("refused").exists());
}

/// `--zip`（#708）：列表的页面和头像打进一个 zip，导出的结果指向这个文件，网页因此能把两者一起下载。
#[test]
fn a_list_export_packs_its_page_and_avatars_into_a_zip() {
    use std::io::Read;
    let root = temp_root("list-zip");
    let picture = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];
    let home = account_home_with(&root, |f| f.head_image_db(&[("wxid_bob", &picture)]));
    let server = start(&home, &["--api-token", TOKEN]);
    let out = root.join("out");
    let body = json!({
        "format": "html", "parsed": true, "media": ["avatar"], "no-avatar-download": true, "zip": true, "out": out,
    });
    let r = server.call("POST", "/export/contacts", &body.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    let path = PathBuf::from(r.json()["data"]["out"].as_str().unwrap());
    assert_eq!(path, out.join("contacts.zip"));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    let avatar = names
        .iter()
        .find(|n| n.starts_with("media/contacts/avatars/"))
        .unwrap_or_else(|| panic!("no avatar in {names:?}"))
        .clone();
    let mut page = String::new();
    zip.by_name("contacts.html")
        .unwrap()
        .read_to_string(&mut page)
        .unwrap();
    assert!(page.contains(&avatar), "the page points at {avatar}");
    let mut bytes = Vec::new();
    zip.by_name(&avatar)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, picture);
    // 输出文件夹里只剩下这个 zip
    let left: Vec<_> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["contacts.zip"]);

    // 不把 zip 写成别的类型的文件名（如 `contacts.html`）
    let body = json!({ "format": "html", "zip": true, "out": out.join("contacts.html") });
    let r = server.call("POST", "/export/contacts", &body.to_string());
    assert_eq!(r.status, 400, "{}", r.body);
}

#[test]
fn a_session_list_export_keeps_only_the_sessions_named() {
    let root = temp_root("sessions-named");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let out = root.join("named.json");
    let body = json!({ "session": ["wxid_bob"], "out": out });
    let r = server.call("POST", "/export/sessions", &body.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    let rows: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let names: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["username"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["wxid_bob"]);
    // 会话 ID 的一部分、行里的键名都不算指明了会话（#664）
    for session in ["wxid_bo", "username"] {
        let none = root.join(format!("{session}.json"));
        let body = json!({ "session": [session], "out": none });
        let r = server.call("POST", "/export/sessions", &body.to_string());
        assert_eq!(r.status, 400, "{session}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arguments");
        assert!(!none.exists(), "{session}");
    }
}

/// `export footprint`（#315）：JSON 原样写出，CSV 和 Excel 写成时间线；消息专用的格式在读取任何数据之前就被拒绝。
#[test]
fn the_footprint_is_exported_as_json_or_as_a_timeline() {
    let root = temp_root("footprint");
    let home = account_home(&root);
    let export = |format: &str| {
        let out = root.join("out").join(format);
        let (code, stdout, stderr) = run_cli(
            &home,
            &[
                "--json",
                "export",
                "footprint",
                "--format",
                format,
                "--out",
                out.to_str().unwrap(),
            ],
        );
        (
            code,
            serde_json::from_str::<Value>(&stdout).unwrap_or(Value::Null),
            stderr,
        )
    };

    // CSV：与 Bob 的私聊分成的四段各一行，用显示给他的名字（他的备注）
    let (code, v, stderr) = export("csv");
    assert_eq!(code, 0, "{stderr}");
    let csv = std::fs::read_to_string(v["data"]["out"].as_str().unwrap()).unwrap();
    // 先是 Excel 按 UTF-8 读取所需的字节顺序标记（#1075），然后是表格
    let csv = csv
        .strip_prefix('\u{feff}')
        .unwrap_or_else(|| panic!("no byte order mark: {csv}"));
    let lines: Vec<&str> = csv.lines().collect();
    assert_eq!(
        lines[0],
        "Time,Kind,Conversation,Sender,Received,Sent,Replied,Content,Conversation ID"
    );
    assert_eq!(lines.len(), 5, "{csv}");
    assert!(
        lines[1..]
            .iter()
            .all(|l| l.contains(",private chat,Bobby,,") && l.ends_with(",wxid_bob")),
        "{csv}"
    );
    assert!(lines[1].contains(",1,1,yes,"), "{csv}");

    // Excel：同样的表格写进工作簿
    let (code, v, stderr) = export("excel");
    assert_eq!(code, 0, "{stderr}");
    let xlsx = std::fs::read(v["data"]["out"].as_str().unwrap()).unwrap();
    assert!(xlsx.starts_with(b"PK"), "an xlsx is a zip");

    // JSON 原样写出
    let (code, v, _) = export("json");
    assert_eq!(code, 0);
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(v["data"]["out"].as_str().unwrap()).unwrap())
            .unwrap();
    assert_eq!(json["private_segments"].as_array().map(Vec::len), Some(4));

    // 消息专用的格式：被拒绝，什么也不写
    let (code, v, _) = export("html");
    assert_eq!(code, 2);
    assert_eq!(v["error"]["code"], "invalid_arguments");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("json, csv or excel"),
        "{v}"
    );
    assert!(!root.join("out").join("html").exists());
}

/// `export messages --zip --media`（#1039）：结果给出的媒体文件夹是 zip 里的路径，
/// 不是打包用的文件夹（打包后它被删除）；每种格式的文件和结果的 `media` 指向同一个文件夹。
#[test]
fn a_messages_zip_names_its_media_folder_inside_the_zip() {
    use std::io::Read;
    let root = temp_root("messages-zip-media");
    let home = account_home_with(&root, |f| {
        add_bob_image(f);
    });
    set_image_xor_key(&home);

    let out = root.join("out").join("bob.zip");
    let (exit, stdout, stderr) = run_cli(
        &home,
        &[
            "--json",
            "export",
            "messages",
            "wxid_bob",
            "--out",
            out.to_str().unwrap(),
            "--format",
            "json,txt",
            "--zip",
            "--media",
            "image",
        ],
    );
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let result: Value = serde_json::from_str(&stdout).unwrap();
    let data = &result["data"];
    assert_eq!(data["media"]["exported"], 1, "{data}");

    let dir = data["media"]["dir"].as_str().unwrap().to_string();
    assert!(!dir.contains(".parts"), "{dir}");
    assert_eq!(dir, "media/wxid_bob");
    let files = data["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{data}");
    assert!(
        files.iter().all(|f| f["media"]["dir"] == dir.as_str()),
        "{data}"
    );

    // 文件夹在 zip 里，其中有这张图片；打包用的文件夹已经删除
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let names: Vec<String> = zip.file_names().map(str::to_string).collect();
    let inside = format!("{dir}/");
    assert!(
        names.iter().any(|n| n.starts_with(&inside)),
        "no file under {dir} in {names:?}"
    );
    assert!(names.contains(&"wxid_bob.json".to_string()), "{names:?}");
    assert!(names.contains(&"wxid_bob.txt".to_string()), "{names:?}");
    let left: Vec<_> = std::fs::read_dir(out.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["bob.zip"]);

    // 消息里指向的文件夹与结果给出的相同
    let mut messages = String::new();
    zip.by_name("wxid_bob.json")
        .unwrap()
        .read_to_string(&mut messages)
        .unwrap();
    assert!(messages.contains(&inside), "{messages}");
}

/// `export messages --zip`（#1040）写出的是 zip，所以 `--out` 与列表导出一样是文件夹或 `.zip` 文件：
/// 不能是扩展名不同的文件，否则文件名会把一个 zip 说成文本、网页或表格。
#[test]
fn a_messages_zip_is_not_written_under_another_files_name() {
    let root = temp_root("messages-zip-name");
    let home = account_home(&root);
    let out = root.join("out");
    let export = |target: &Path, formats: &str| {
        run_cli(
            &home,
            &[
                "--json",
                "export",
                "messages",
                "wxid_bob",
                "--out",
                target.to_str().unwrap(),
                "--format",
                formats,
                "--zip",
            ],
        )
    };

    for (name, formats) in [
        ("chat.txt", "txt"),
        ("chat.html", "html,txt"),
        ("chat.json", "json"),
    ] {
        let target = out.join(name);
        let (exit, stdout, _) = export(&target, formats);
        assert_eq!(exit, 2, "{name}: {stdout}");
        let v: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(v["error"]["code"], "invalid_arguments", "{name}: {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--zip writes a zip"),
            "{name}: {v}"
        );
        // 什么也没写，连打包用的文件夹也没有建
        assert!(!out.exists(), "{name}");
    }

    // 扩展名大小写不限的 `.zip` 文件，以及文件夹（zip 放在里面，以会话命名）
    for (target, zipped) in [
        (
            out.join("a").join("chat.zip"),
            out.join("a").join("chat.zip"),
        ),
        (
            out.join("b").join("CHAT.ZIP"),
            out.join("b").join("CHAT.ZIP"),
        ),
        (out.join("c"), out.join("c").join("wxid_bob.zip")),
    ] {
        let (exit, stdout, stderr) = export(&target, "txt");
        assert_eq!(exit, 0, "{}: {stdout}{stderr}", target.display());
        let v: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(PathBuf::from(v["data"]["out"].as_str().unwrap()), zipped);
        let zip = zip::ZipArchive::new(std::fs::File::open(&zipped).unwrap()).unwrap();
        assert_eq!(zip.file_names().collect::<Vec<_>>(), ["wxid_bob.txt"]);
    }

    // 经 `serve` 时也一样
    let server = start(&home, &["--api-token", TOKEN]);
    let body = json!({ "session-id": "wxid_bob", "zip": true, "out": root.join("serve").join("chat.txt") });
    let r = server.call("POST", "/export/messages", &body.to_string());
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["error"]["code"], "invalid_arguments");
    assert!(!root.join("serve").exists());
}

/// 导出的结果写明没有读出来的、没有写出的和没有头像的各有多少（#1534）：终端、`--json` 和列表的导出。
#[test]
fn exports_say_what_was_not_written_in_full() {
    use weflow_native::fixture::{MsgSpec, T0};
    let root = temp_root("export-losses");
    let home = account_home_with(&root, |f| {
        let reply = "<msg><appmsg><title>yes</title><type>57</type><refermsg><type>1</type>\
                     <content>hello</content><svrid>1</svrid></refermsg></appmsg></msg>";
        f.message_shard(
            0,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(1, "wxid_bob", T0, "hello"),
                    MsgSpec::text(2, "wxid_bob", T0 + 1, "words").of_type(3),
                    MsgSpec::text(3, "wxid_bob", T0 + 2, reply).of_type((57 << 32) | 49),
                ],
            )],
        );
        f.message_shard(1, &[]);
    });
    let out = root.join("out");
    let path = |name: &str| out.join(name).to_str().unwrap().to_string();
    let messages = |flags: &[&str], format: &str, name: &str| {
        let mut args: Vec<&str> = flags.to_vec();
        let out = path(name);
        args.extend([
            "export", "messages", "wxid_bob", "--format", format, "--out", &out,
        ]);
        let (exit, stdout, stderr) = run_cli(&home, &args);
        assert_eq!(exit, 0, "{stderr}");
        stdout
    };
    let data = |stdout: &str| -> Value {
        let answer: Value = serde_json::from_str(stdout).unwrap();
        answer["data"].clone()
    };
    let weclone = data(&messages(&["--json"], "weclone", "a.csv"));
    assert_eq!(
        (&weclone["count"], &weclone["unparsed"], &weclone["leftOut"]),
        (&json!(3), &json!(1), &json!(1)),
        "{weclone}"
    );
    let excel = data(&messages(&["--json"], "excel", "a.xlsx"));
    assert_eq!(
        (&excel["unparsed"], &excel["truncated"], &excel["leftOut"]),
        (&json!(1), &json!(0), &Value::Null),
        "{excel}"
    );
    let text = messages(&[], "txt", "a.txt");
    assert!(
        text.contains("unparsed") && text.contains("count"),
        "{text}"
    );
    let several = data(&messages(&["--json"], "txt,weclone", "several"));
    let files = several["files"].as_array().unwrap();
    assert_eq!(
        files.iter().map(|f| &f["leftOut"]).collect::<Vec<_>>(),
        [&Value::Null, &json!(1)],
        "{several}"
    );

    let list = |args: &[&str]| {
        let (exit, stdout, stderr) = run_cli(&home, &[&["--json"][..], args].concat());
        assert_eq!(exit, 0, "{stderr}");
        data(&stdout)
    };
    let sessions = list(&[
        "export",
        "sessions",
        "--format",
        "html",
        "--media",
        "avatar",
        "--no-avatar-download",
        "--out",
        &path("sessions"),
        "--zip",
    ]);
    let count = sessions["count"].as_u64().unwrap();
    assert!(count >= 3, "{sessions}");
    assert_eq!(
        sessions["avatars"],
        json!({ "requested": count, "exported": 0, "missing": count })
    );
    let contacts = list(&[
        "export",
        "contacts",
        "--format",
        "excel",
        "--out",
        &path("contacts"),
    ]);
    assert_eq!(contacts["truncated"], 0, "{contacts}");
    assert!(contacts["count"].as_u64().unwrap() > 3 && contacts.get("avatars").is_none());
    let footprint = list(&[
        "export",
        "footprint",
        "--format",
        "csv",
        "--out",
        &path("fp"),
    ]);
    let lines = std::fs::read_to_string(out.join("fp").join("footprint.csv")).unwrap();
    assert_eq!(
        footprint["count"].as_u64().unwrap() as usize,
        lines.lines().count() - 1,
        "{footprint}"
    );
}

/// 读不出联系人时导出的作业失败，说明原因，不留下文件（#1534）。
#[test]
fn an_export_job_that_cannot_read_the_contacts_fails_with_the_reason() {
    let root = temp_root("export-job-fails");
    let home = account_home_with(&root, |f| {
        // 除第一页外每一页的校验都失败
        let path = f.db_storage().join("contact/contact.db");
        let mut bytes = std::fs::read(&path).unwrap();
        for page in bytes
            .chunks_mut(weflow_native::sqlcipher::PAGE_SIZE)
            .skip(1)
        {
            page[100] ^= 0xff;
        }
        std::fs::write(&path, bytes).unwrap();
    });
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let out = root.join("out").join("bob.html");
    let body = json!({ "session-id": "wxid_bob", "format": "html", "out": out }).to_string();
    let r = server.request(
        "POST",
        "/export/messages",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        &body,
    );
    assert_eq!(r.status, 202, "{}", r.body);
    let id = r.json()["data"]["id"].as_str().unwrap().to_string();
    // 事件流在作业结束后结束
    server.call("GET", &format!("/jobs/{id}/events"), "");
    let job = server.call("GET", &format!("/jobs/{id}"), "").json()["data"].clone();
    assert_eq!(job["status"], "failed", "{job}");
    let error = &job["result"]["error"];
    assert_eq!(error["code"], "native_error", "{job}");
    assert!(!error["message"].as_str().unwrap().is_empty(), "{job}");
    assert!(!out.exists());
}

/// `--format ""` 表示默认的格式 txt，命令行上和经 `serve` 时都一样。
#[test]
fn an_empty_message_format_exports_txt() {
    let root = temp_root("empty-format");
    let home = account_home(&root);
    let out = root.join("cli");
    let (code, stdout, stderr) = run_cli(
        &home,
        &[
            "--json",
            "export",
            "messages",
            "wxid_bob",
            "--format",
            "",
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{stdout}{stderr}");
    let text = std::fs::read_to_string(out.join("wxid_bob.txt")).unwrap();
    assert!(text.contains("see you"), "{text}");

    let server = start(&home, &["--api-token", TOKEN]);
    let out = root.join("serve");
    let body = json!({ "session-id": "wxid_bob", "format": ["", " "], "out": out });
    let r = server.call("POST", "/export/messages", &body.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(out.join("wxid_bob.txt").is_file());
}
