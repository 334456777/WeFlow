//! 在服务进程内执行的读取（进程内路由）：回答和失败与子进程路由的相同，用法错误在进程内回答，
//! 压缩和 `?fields=`，`Server-Timing` 和 `--log-requests`，以及中途换了档案。

use std::io::Read;
use std::path::PathBuf;

use serde_json::{json, Value};
use weflow_native::fixture::Fixture;

use super::common::{account, account_home, account_home_with, run_cli, start, temp_root, TOKEN};

#[test]
fn reads_run_in_process_with_the_same_answers() {
    let root = temp_root("in-process");
    let home = account_home_with(&root, |f| {
        use weflow_native::fixture::{SnsPostSpec, T0};
        let post = |tid: i64, user: &'static str, desc: &'static str| SnsPostSpec {
            tid,
            user,
            create_time: T0 + tid * 60,
            desc,
            kind: 1,
            media: tid as usize % 3,
            likes: &[("wxid_me_ab12", "Me")],
            extra: "",
        };
        f.sns_db(&[
            post(1, "wxid_bob", "first"),
            post(2, "wxid_me_ab12", "mine"),
            post(3, "wxid_bob", "third"),
        ]);
    });
    // 不托管网页：否则服务在后台尝试安装网页，安装的锁 `cache/web/.install-<版本>` 时有时无，
    // 两次读到的 `/cache/list` 就可能不同（#1438）
    let server = start(&home, &["--api-token", TOKEN, "--api-only"]);
    let same = |target: &str| {
        let child = server.call("GET", target, "");
        let own = server.call("GET", &format!("/api{target}"), "");
        assert_eq!(
            (own.status, &own.body),
            (child.status, &child.body),
            "{target}"
        );
        for h in ["x-weflow-exit-code", "x-weflow-error-code"] {
            assert_eq!(own.headers.get(h), child.headers.get(h), "{target} {h}");
        }
        own
    };
    for target in [
        "/chat/sessions",
        "/chat/sessions?limit=1",
        "/chat/messages?session-id=wxid_bob&limit=2&offset=1",
        "/chat/messages?session-id=room1%40chatroom",
        "/chat/messages?session-id=wxid_bob&limit=1",
        "/chat/message?session-id=wxid_bob&local-id=2",
        "/chat/message?session-id=wxid_bob&local-id=2&parsed=true",
        "/chat/contact?username=wxid_bob",
        "/chat/contacts",
        "/chat/counts?sessions=wxid_bob&sessions=room1%40chatroom",
        "/chat/search?keyword=hello",
        "/chat/dates?session-id=wxid_bob",
        "/chat/date-counts?session-id=wxid_bob",
        "/chat/detail?session-id=wxid_bob&fast=true",
        "/chat/resources",
        "/chat/resources?session=wxid_bob&type=image&limit=1",
        // 不带 `fast` 的详情经 `/api/` 时也交给子进程运行；之后的朋友圈读取不带 `with-media`，在进程内执行
        "/chat/detail?session-id=wxid_bob",
        "/sns/timeline",
        "/sns/timeline?limit=1&offset=1&user=wxid_bob",
        "/sns/timeline?keyword=thi",
        "/sns/users",
        "/sns/stats",
        "/sns/stats?prefer-cache=true",
        "/sns/post-counts",
        "/sns/post-counts?prefer-cache=true",
        "/sns/post-counts?user=wxid_bob",
        // #413：网页请求的其他读取
        "/chat/statuses?sessions=wxid_bob&sessions=room1%40chatroom",
        "/chat/statuses",
        "/chat/tab-counts",
        "/group/list",
        "/group/ranking?chatroom-id=room1%40chatroom",
        "/group/ranking?chatroom-id=room1%40chatroom&limit=1&start=2020-01-01&end=2099-12-31",
        "/group/hours?chatroom-id=room1%40chatroom",
        "/group/media?chatroom-id=room1%40chatroom",
        "/group/member?chatroom-id=room1%40chatroom&username=wxid_bob",
        "/group/member-messages?chatroom-id=room1%40chatroom&username=wxid_bob&limit=1",
        "/group/member-messages?chatroom-id=room1%40chatroom&username=wxid_bob&cursor=1",
        "/analytics/overall",
        "/analytics/rankings",
        "/analytics/rankings?limit=1&start=2020-01-01",
        "/analytics/time",
        "/analytics/excluded",
        "/analytics/exclude-candidates",
        "/biz/accounts",
        "/biz/messages?username=wxid_bob&limit=2",
        "/biz/pay-records",
        "/report/annual/years",
        "/cache/list",
        "/config/get",
        "/config/get?key=wxid",
        "/config/get?key=config_path",
        "/config/profiles",
        "/db/detect",
        "/db/test",
        "/db/wxid",
    ] {
        let r = same(target);
        assert_eq!(r.status, 200, "{target}: {}", r.body);
    }
    // 不存在的东西（见解记录、消息、语音、备份）在两边都是 404，命令行传不了的值（含 NUL 的路径）是 400（#822）
    assert_eq!(same("/insight/get?id=none").status, 404);
    for target in [
        "/api/chat/image-info?session-id=wxid_bob&local-id=999",
        "/api/chat/video-data?session-id=wxid_bob&local-id=999",
        "/api/chat/voice-data?session-id=wxid_bob&local-id=999",
        "/chat/image-info?session-id=wxid_bob&local-id=999",
        "/backup/inspect?path=no-such-backup.zip",
    ] {
        let r = server.call("GET", target, "");
        assert_eq!(r.status, 404, "{target}: {}", r.body);
        assert_eq!(
            r.json()["error"]["details"]["failureKind"],
            "not_found",
            "{target}"
        );
    }
    let r = server.call("GET", "/backup/inspect?path=a%00b.zip", "");
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["error"]["code"], "invalid_arguments");
    // 格式不对的游标在两边同样失败
    assert_eq!(same("/chat/resources?before=1.2.3").status, 400);
    // 从媒体列表查到的消息，与会话页里这条消息解析后的形状和游标完全相同
    let parsed = same("/chat/messages?session-id=wxid_bob&parsed=true").json();
    let lookup = same("/chat/message?session-id=wxid_bob&local-id=2&parsed=true").json();
    assert_eq!(
        parsed["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["localId"] == 2),
        Some(&lookup["data"])
    );
    // 从一条消息的游标读一页：Bob 的消息 4（在 message_1.db 中）之前的那一页接着读 message_0.db
    {
        use weflow_native::fixture::{DAY, T0};
        let latest = same("/chat/messages?session-id=wxid_bob&limit=2").json();
        let cursor = format!("{}.{}.4.1", (T0 + 3 * DAY) * 1000, T0 + 3 * DAY);
        assert_eq!(latest["data"][1]["_cursor"], cursor.as_str());
        let r = same(&format!(
            "/chat/messages?session-id=wxid_bob&limit=2&before={cursor}"
        ));
        assert_eq!(r.status, 200, "{}", r.body);
        let ids: Vec<i64> = r.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["localId"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, [3, 2]);
        assert_eq!(
            same(&format!(
                "/chat/messages?session-id=wxid_bob&before={cursor}&offset=1"
            ))
            .status,
            400
        );
    }
    // 足迹的回答带着它用了多长时间（`elapsed_ms`），比较之前去掉
    for target in [
        "/insight/footprint",
        "/insight/footprint?start=2020-01-01&end=2099-12-31",
    ] {
        let timed = |path: &str| {
            let r = server.call("GET", path, "");
            assert_eq!(r.status, 200, "{path}: {}", r.body);
            let mut doc = r.json();
            assert!(doc["data"]["diagnostics"]["elapsed_ms"].take().is_number());
            doc
        };
        assert_eq!(timed(&format!("/api{target}")), timed(target), "{target}");
    }
    // 成员面板带着生成它的时间，每次都重新生成
    let target = "/group/members?chatroom-id=room1%40chatroom";
    let panel = |path: &str| {
        let r = server.call("GET", path, "");
        assert_eq!(r.status, 200, "{path}: {}", r.body);
        let mut doc = r.json();
        assert!(doc["data"].get("fromCache").is_none());
        doc["data"]["updatedAt"].take();
        doc
    };
    assert_eq!(panel(&format!("/api{target}")), panel(target));
    assert_eq!(
        server
            .call("GET", &format!("/api{target}&refresh=true"), "")
            .status,
        400,
        "refresh is no parameter of the route"
    );
    // 失败的回答也相同：命令报的失败，以及解析参数时的失败（进程内路由由 clap 回答，#432）
    assert_eq!(same("/chat/message?session-id=wxid_bob").status, 400);
    assert_eq!(same("/chat/messages").status, 400);
    assert_eq!(
        same("/chat/messages?limit=many&session-id=wxid_bob").status,
        400
    );

    // 改过的配置会被重新读取
    let r = server.call(
        "PUT",
        "/config/set",
        r#"{"key": "decrypt_key", "value": "00"}"#,
    );
    assert_eq!(r.status, 200, "{}", r.body);
    assert_ne!(same("/chat/sessions").status, 200);

    // `/api/` 只提供列出的读取，只回答普通的 `--json` 文档（不接受 `std` 和 `Prefer: respond-async`）
    let r = server.call("POST", "/api/export/sessions", "");
    assert_eq!(r.status, 404);
    assert_eq!(server.call("GET", "/api/config/list", "").status, 404);
    assert_eq!(server.call("POST", "/api/chat/sessions", "").status, 405);
    for target in ["/api/chat/sessions?std=out", "/api/chat/sessions?std=in"] {
        assert_eq!(server.call("GET", target, "").status, 400, "{target}");
    }
    let auth = format!("Bearer {TOKEN}");
    let r = server.request(
        "GET",
        "/api/chat/sessions",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 400);
}

#[test]
fn answers_are_compressed_when_asked_and_cut_to_fields() {
    let root = temp_root("reply-size");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");

    // 按客户端接受的方式用 gzip 或 br 压缩，解压后是同样的回答；没有 `Accept-Encoding` 时不压缩
    for target in ["/chat/contacts", "/api/chat/contacts"] {
        let plain = server.call("GET", target, "");
        assert_eq!(plain.status, 200, "{}", plain.body);
        assert_eq!(plain.headers.get("content-encoding"), None);
        let ask = |encoding: &str| {
            server.request(
                "GET",
                target,
                &[("Authorization", &auth), ("Accept-Encoding", encoding)],
                "",
            )
        };
        let gz = ask("gzip");
        assert_eq!(gz.headers["content-encoding"], "gzip", "{target}");
        let mut unzipped = Vec::new();
        flate2::read::GzDecoder::new(gz.bytes.as_slice())
            .read_to_end(&mut unzipped)
            .unwrap();
        assert_eq!(unzipped, plain.bytes, "{target}");
        let br = ask("br;q=1, gzip;q=0.5");
        assert_eq!(br.headers["content-encoding"], "br", "{target}");
        let mut unbrotlied = Vec::new();
        brotli_decompressor::Decompressor::new(br.bytes.as_slice(), 4096)
            .read_to_end(&mut unbrotlied)
            .unwrap();
        assert_eq!(unbrotlied, plain.bytes, "{target}");
        assert_eq!(ask("identity").headers.get("content-encoding"), None);
    }

    // `fields`：每行只留这些键，两种路由的结果相同；名字重复给、带空格或有空项时都一样
    let rows = |target: &str| {
        let child = server.call("GET", target, "");
        let own = server.call("GET", &format!("/api{target}"), "");
        assert_eq!(
            (own.status, &own.body),
            (child.status, &child.body),
            "{target}"
        );
        assert_eq!(child.status, 200, "{target}: {}", child.body);
        child.json()["data"].clone()
    };
    let page = rows("/chat/messages?session-id=wxid_bob&fields=localId,createTime");
    let full = rows("/chat/messages?session-id=wxid_bob");
    assert!(full[0].as_object().unwrap().len() > 2);
    let cut: Vec<Value> = full
        .as_array()
        .unwrap()
        .iter()
        .map(|m| json!({ "localId": m["localId"], "createTime": m["createTime"] }))
        .collect();
    assert_eq!(page, Value::Array(cut));
    assert_eq!(
        rows("/chat/messages?session-id=wxid_bob&fields=localId&fields=+createTime,,"),
        page
    );
    let contacts = rows("/chat/contacts?fields=username,nosuchfield");
    assert!(contacts.as_array().unwrap().iter().all(|c| c
        .as_object()
        .unwrap()
        .keys()
        .eq(["username"])));
    // `data` 是对象时，每行是其中各个列表里的对象；对象自己的其他键原样保留（其中的 `updatedAt` 是读取的时间，
    // 两种路由各读一次，所以分开检查）
    for route in ["/group/members", "/api/group/members"] {
        let r = server.call(
            "GET",
            &format!("{route}?chatroom-id=room1@chatroom&fields=username,isOwner"),
            "",
        );
        assert_eq!(r.status, 200, "{route}: {}", r.body);
        let members = r.json()["data"].clone();
        let mut keys: Vec<&String> = members.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            ["chatroomId", "count", "members", "updatedAt"],
            "{route}: {members}"
        );
        assert_eq!(
            (&members["chatroomId"], &members["count"]),
            (&json!("room1@chatroom"), &json!(3)),
            "{route}: {members}"
        );
        let listed = members["members"].as_array().unwrap();
        assert_eq!(listed.len(), 3, "{route}: {members}");
        for member in listed {
            let mut keys: Vec<&String> = member.as_object().unwrap().keys().collect();
            keys.sort();
            assert_eq!(keys, ["isOwner", "username"], "{route}: {members}");
        }
        // 群主是 Bob
        assert!(
            listed
                .iter()
                .any(|m| m["username"] == "wxid_bob" && m["isOwner"] == true),
            "{route}: {members}"
        );
    }
    // 失败的回答原样返回
    let failed = server.call("GET", "/chat/messages?fields=local_id", "");
    assert_eq!(
        (failed.status, &failed.body),
        (400, &server.call("GET", "/chat/messages", "").body)
    );
    for target in [
        "/chat/sessions?fields=username&std=out",
        "/chat/sessions?fields=username&return=file",
    ] {
        assert_eq!(server.call("GET", target, "").status, 400, "{target}");
    }
    let r = server.request(
        "GET",
        "/chat/sessions?fields=username",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 400);
}

/// 参数被命令行拒绝的 `/api/` 请求，由服务进程回答 clap 的错误，与不带 `/api/` 的路由从子进程得到的相同，
/// 但不启动子进程（#432）。
#[test]
fn usage_errors_are_answered_in_process() {
    let root = temp_root("usage-errors");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    for target in [
        "/chat/messages",
        "/chat/messages?session-id=wxid_bob&limit=many",
        "/chat/messages?session-id=wxid_bob&limit=1&limit=2",
        "/sns/timeline?limit=x",
        "/group/members",
    ] {
        let own = server.call("GET", &format!("/api{target}"), "");
        let child = server.call("GET", target, "");
        assert_eq!(
            (own.status, &own.body),
            (child.status, &child.body),
            "{target}"
        );
        assert_eq!(own.status, 400, "{target}: {}", own.body);
        assert_eq!(own.json()["error"]["code"], "invalid_arguments");
        for h in ["x-weflow-exit-code", "x-weflow-error-code"] {
            assert_eq!(own.headers.get(h), child.headers.get(h), "{target} {h}");
        }
        let timing = &own.headers["server-timing"];
        assert!(
            timing.contains("cmd;desc=\"refused in process\""),
            "{target}: {timing}"
        );
    }
}

/// 用法错误的报错说明缺了哪些参数、参数可以取哪些值，在服务进程内和子进程中都一样（#1041）。
#[test]
fn usage_errors_say_what_is_missing_and_what_is_possible() {
    let root = temp_root("usage-details");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let message = |target: &str| {
        let r = server.call("GET", target, "");
        assert_eq!(r.status, 400, "{target}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arguments", "{target}");
        r.json()["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    // 子进程：这个路由没有 `/api/` 的形式
    assert_eq!(
        message("/chat/transfer-names?chatroom-id=a"),
        "the following required arguments were not provided: <PAYER>, <RECEIVER>"
    );
    // 服务进程：报错与子进程的相同
    for target in ["/api/chat/messages?limit=1", "/chat/messages?limit=1"] {
        assert_eq!(
            message(target),
            "the following required arguments were not provided: <SESSION_ID>",
            "{target}"
        );
    }
    assert_eq!(
        message("/api/chat/image-data?session-id=wxid_bob&local-id=1&variant=bogus"),
        "invalid value 'bogus' for '--variant <VARIANT>'; possible values: best, thumb, normal, hd"
    );
    // 只有一行的错误，报错就是那一行
    assert_eq!(
        message("/api/chat/messages?session-id=wxid_bob&limit=many"),
        "invalid value 'many' for '--limit <LIMIT>': invalid digit found in string"
    );
}

#[test]
fn answers_tell_where_the_time_went() {
    let root = temp_root("timing");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN, "--log-requests"]);
    // `Server-Timing`：命令在哪里运行、用了多久，最后是总时间
    let stages = |target: &str| {
        let r = server.call("GET", target, "");
        assert_eq!(r.status, 200, "{target}: {}", r.body);
        let timing = r.headers["server-timing"].clone();
        timing
            .split(", ")
            .map(|s| {
                let (name, rest) = s.split_once(';').unwrap();
                let ms: f64 = rest.rsplit_once("dur=").unwrap().1.parse().unwrap();
                assert!(ms >= 0.0, "{timing}");
                let desc = rest
                    .split_once("desc=\"")
                    .map(|(_, d)| d.split('"').next().unwrap().to_string());
                (name.to_string(), desc)
            })
            .collect::<Vec<_>>()
    };
    let cmd = |desc: &str| ("cmd".to_string(), Some(desc.to_string()));
    let total = ("total".to_string(), None);
    assert_eq!(
        stages("/api/chat/sessions?limit=1"),
        [
            ("wait".to_string(), Some("in line for a place".to_string())),
            cmd("in process"),
            total.clone()
        ]
    );
    assert_eq!(
        stages("/chat/sessions?limit=1"),
        [cmd("child process"), total.clone()]
    );
    assert_eq!(stages("/health"), [total]);
    let local = server.request("GET", "/health", &[("Origin", "http://localhost:5173")], "");
    assert_eq!(
        local.headers["timing-allow-origin"],
        "http://localhost:5173"
    );
    assert!(local.headers["access-control-expose-headers"].contains("Server-Timing"));

    // `--log-requests`：每个请求一行，有路径，没有查询串（其中可能有 ID）
    let r = server.call("GET", "/chat/messages?session-id=wxid_bob&limit=1", "");
    assert_eq!(r.status, 200);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let logged = loop {
        let lines = server.stderr.lock().unwrap().clone();
        let found: Vec<Value> = lines
            .iter()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|e| e["type"] == "request")
            .collect();
        if found.len() >= 5 || std::time::Instant::now() > deadline {
            break (found, lines);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let (events, lines) = logged;
    assert!(lines.iter().all(|l| !l.contains("wxid_bob")), "{lines:?}");
    let last = events.last().unwrap_or_else(|| panic!("{lines:?}"));
    assert_eq!(last["method"], "GET");
    assert_eq!(last["path"], "/chat/messages");
    assert_eq!(last["status"], 200);
    assert!(last["ms"].as_f64().unwrap() >= 0.0);
    assert_eq!(events.len(), 5, "{lines:?}");
}

// #403 的回归矩阵：共用的读取入口（#397）以及作业和 HTTP 层（#398）要保持的行为，场景和基线见 #403。

/// 失败的读取经 `/api/` 和经子进程的回答相同：状态码、正文和错误的头，
/// 覆盖请求在命令运行之前、之中和之后出错的各种情形。
#[test]
fn reads_fail_the_same_in_process_and_in_a_child() {
    let root = temp_root("errors");
    let home = account_home(&root);
    let server = start(&home, &["--api-token", TOKEN]);
    let same = |method: &str, target: &str, headers: &[(&str, &str)]| {
        let child = server.request(method, target, headers, "");
        let own = server.request(method, &format!("/api{target}"), headers, "");
        assert_eq!(
            (own.status, &own.body),
            (child.status, &child.body),
            "{method} {target}"
        );
        for h in ["x-weflow-exit-code", "x-weflow-error-code", "allow"] {
            assert_eq!(
                own.headers.get(h),
                child.headers.get(h),
                "{method} {target} {h}"
            );
        }
        own
    };
    let auth = format!("Bearer {TOKEN}");
    let with_token: &[(&str, &str)] = &[("Authorization", &auth)];
    for target in [
        // 命令行被拒绝：缺少必填参数、值的类型不对、互斥的参数同时给出
        "/chat/messages",
        "/chat/messages?session-id=wxid_bob&limit=many",
        "/chat/messages?session-id=wxid_bob&offset=1&before=1",
        // 服务拒绝命令没有的参数名，以及既不是真也不是假的开关值
        "/chat/messages?session-id=wxid_bob&bogus=1",
        "/chat/sessions?parsed=maybe",
        // 命令自己拒绝
        "/sns/timeline?limit=x",
        "/chat/resources?before=1.2.3",
    ] {
        let r = same("GET", target, with_token);
        assert_eq!(r.status, 400, "{target}: {}", r.body);
        assert_eq!(r.json()["success"], false, "{target}");
        assert_eq!(r.json()["error"]["code"], "invalid_arguments", "{target}");
    }
    // 什么也没找到时是成功的空回答
    for target in [
        "/chat/messages?session-id=wxid_nobody",
        "/chat/search?keyword=qzxwvk",
        "/chat/date-counts?session-id=wxid_nobody",
    ] {
        let r = same("GET", target, with_token);
        assert_eq!(r.status, 200, "{target}: {}", r.body);
    }
    // 请求方法或令牌不对：在运行任何命令之前就被拒绝
    let r = same("POST", "/chat/sessions", with_token);
    assert_eq!((r.status, r.headers["allow"].as_str()), (405, "GET"));
    for headers in [&[][..], &[("Authorization", "Bearer wrong")][..]] {
        let r = same("GET", "/chat/sessions", headers);
        assert_eq!(r.status, 401);
        assert_eq!(r.json()["error"]["code"], "unauthorized");
        let r = server.request(
            "GET",
            "/api/chat/image-data?session-id=wxid_bob&local-id=1",
            headers,
            "",
        );
        assert_eq!(r.status, 401);
    }
    // `/api/` 不接受的请求
    for target in [
        "/api/chat/sessions?std=in",
        "/api/chat/sessions?return=file",
    ] {
        assert_eq!(server.call("GET", target, "").status, 400, "{target}");
    }
    let r = server.request(
        "GET",
        "/api/chat/sessions",
        &[("Authorization", &auth), ("Prefer", "respond-async")],
        "",
    );
    assert_eq!(r.status, 400);
    let r = server.call("GET", "/api/config/path", "");
    assert_eq!(r.status, 404);
    assert!(r.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("/config/path"));
}

/// 换了档案就换了账号：配置一改，两种路由的读取立刻从配置现在指定的账号回答，两个档案名一样长时也一样。
/// hub 按配置文件的修改时间和大小判断它是否变了，修改后的一个时钟刻度之内还比较内容（见 `Stamp`）。
#[test]
fn reads_follow_the_profile_right_after_it_changes() {
    use weflow_native::fixture::{MsgSpec, SessionSpec, T0};
    let root = temp_root("profiles");
    let (home, first) = account(&root);
    // 第二个账号：会话只有 Carol
    let other = Fixture::standard(&root.join("data-b"));
    other.session_db(&[SessionSpec {
        username: "wxid_carol",
        summary: "from b",
        last_timestamp: T0,
        unread: 0,
        last_msg_type: 1,
        ..Default::default()
    }]);
    other.message_shard(
        0,
        &[(
            "wxid_carol",
            vec![MsgSpec::text(1, "wxid_carol", T0, "only in b")],
        )],
    );
    let profile = |name: &str, account: &Fixture| {
        for (key, value) in [
            ("current_profile", name.to_string()),
            ("db_path", account.account_dir.to_string_lossy().to_string()),
            ("wxid", "wxid_me_ab12".to_string()),
            ("decrypt_key", account.key_hex()),
        ] {
            let (exit, _, stderr) = run_cli(&home, &["config", "set", key, &value]);
            assert_eq!(exit, 0, "{stderr}");
        }
    };
    profile("pb", &other);
    // 再换回第一个账号，档案名与第二个的一样长
    profile("pa", &first);
    let server = start(&home, &["--api-token", TOKEN]);
    let sessions = |route: &str| -> Vec<String> {
        let r = server.call("GET", &format!("{route}/chat/sessions"), "");
        assert_eq!(r.status, 200, "{}", r.body);
        r.json()["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["username"].as_str().unwrap().to_string())
            .collect()
    };
    let start_list = sessions("/api");
    assert!(start_list.iter().any(|s| s == "wxid_bob"), "{start_list:?}");
    assert_eq!(sessions(""), start_list);
    for round in 0..4 {
        let (name, in_b) = if round % 2 == 0 {
            ("pb", true)
        } else {
            ("pa", false)
        };
        let r = server.call(
            "PUT",
            "/config/set",
            &json!({ "key": "current_profile", "value": name }).to_string(),
        );
        assert_eq!(r.status, 200, "{}", r.body);
        // 立刻读，不等待任何东西
        let own = sessions("/api");
        assert_eq!(
            own.iter().any(|s| s == "wxid_carol"),
            in_b,
            "round {round} ({name}): {own:?}"
        );
        assert_eq!(own.iter().any(|s| s == "wxid_bob"), !in_b, "round {round}");
        assert_eq!(sessions(""), own, "round {round}");
        let r = server.call("GET", "/api/chat/messages?session-id=wxid_carol", "");
        let found = r.json()["data"].as_array().map_or(0, Vec::len);
        assert_eq!(found > 0, in_b, "round {round}: {}", r.body);
    }

    // 选用另一个配置文件（#413）：立刻用它的档案，读配置的回答也给出这个文件
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("config.json")).unwrap()).unwrap();
    let mut moved = config;
    moved["current_profile"] = json!("pb");
    let other = root.join("other").join("config.json");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, moved.to_string()).unwrap();
    let path = other.to_string_lossy().to_string();
    let r = server.call(
        "PUT",
        "/config/set",
        &json!({ "key": "config_path", "value": path }).to_string(),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let own = sessions("/api");
    assert!(own.iter().any(|s| s == "wxid_carol"), "{own:?}");
    assert_eq!(sessions(""), own);
    for route in ["/api", ""] {
        let r = server.call("GET", &format!("{route}/config/get?key=config_path"), "");
        // 按路径比较：`config set` 把路径变成绝对路径，在 Windows 上还把分隔符都写成 `\`，
        // 而测试所在的 target 文件夹可能是用 `/` 写的（#655）
        let read = r.json()["data"].as_str().map(PathBuf::from);
        assert_eq!(read.as_deref(), Some(other.as_path()), "{route}");
    }
    let r = server.call(
        "DELETE",
        "/config/unset",
        &json!({ "key": "config_path" }).to_string(),
    );
    assert_eq!(r.status, 200, "{}", r.body);
    let own = sessions("/api");
    assert!(own.iter().any(|s| s == "wxid_bob"), "{own:?}");
    assert_eq!(sessions(""), own);
}
