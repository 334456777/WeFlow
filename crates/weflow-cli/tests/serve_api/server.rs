//! 服务本身：令牌，`/health` 和 `/openapi.json`，回答使用的语言，只回答指向本机的请求，提供的网页，
//! 启动时的消息，保存在配置中的选项，以及没有配置账号时的回答。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{json, Value};
use weflow_core::contract::API_VERSION;

use super::common::{account_home, run_cli, start, start_env, temp_root, weflow, Server, TOKEN};

#[test]
fn options_saved_in_the_config_apply_where_the_command_line_gives_none() {
    let root = temp_root("saved");
    for (key, value) in [
        ("serve_max_tasks", "3"),
        ("serve_max_reads", "9"),
        ("serve_log_requests", "true"),
    ] {
        let out = weflow(&root)
            .args(["config", "set", key, value])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{key}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = weflow(&root)
        .args(["config", "set", "serve_port", "99999"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let server = start(&root, &["--api-token", TOKEN, "--max-reads", "5"]);
    let limits = server.request("GET", "/health", &[], "").json()["limits"].clone();
    assert_eq!(limits["maxTasks"], 3);
    assert_eq!(limits["maxReads"], 5);
}

#[test]
fn health_needs_no_token_and_everything_else_does() {
    let root = temp_root("auth");
    let server = start(&root, &["--api-token", TOKEN]);
    let r = server.request("GET", "/health", &[], "");
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["status"], "ok");
    assert_eq!(r.json()["apiVersion"], API_VERSION);
    // 服务的运行方式，供设置页显示（#214）
    assert_eq!(r.json()["limits"]["maxTasks"], 1);
    assert!(r.json()["limits"]["maxReads"].as_u64().unwrap() >= 1);
    assert_eq!(r.json()["insight"], false);
    drop(server);
    let server = start(
        &root,
        &[
            "--api-token",
            TOKEN,
            "--max-tasks",
            "2",
            "--max-reads",
            "3",
            "--max-media",
            "4",
        ],
    );
    let limits = server.request("GET", "/health", &[], "").json()["limits"].clone();
    assert_eq!(
        limits,
        json!({ "maxTasks": 2, "maxReads": 3, "maxMedia": 4 })
    );

    let r = server.request("GET", "/config/path", &[], "");
    assert_eq!(r.status, 401);
    assert_eq!(r.json()["error"]["code"], "unauthorized");
    let r = server.request(
        "GET",
        "/config/path",
        &[("Authorization", "Bearer nope")],
        "",
    );
    assert_eq!(r.status, 401);
    let r = server.request(
        "GET",
        &format!("/config/path?access_token={TOKEN}"),
        &[],
        "",
    );
    assert_eq!(r.status, 200);
}

#[test]
fn health_data_changes_with_the_configuration_and_each_run() {
    let root = temp_root("data");
    let server = start(&root, &["--api-token", TOKEN]);
    let data = || {
        server.request("GET", "/health", &[], "").json()["data"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = data();
    assert_eq!(first.len(), 16);
    assert_eq!(data(), first);
    // 服务运行期间配置了另一个账号
    let (code, _, err) = run_cli(&root, &["config", "set", "wxid", "wxid_synthetic_b"]);
    assert_eq!(code, 0, "{err}");
    let second = data();
    assert_ne!(second, first);
    assert_eq!(data(), second);
    // 选用另一个配置文件（内容相同也算），再换回第一个
    let other = root.join("other").join("config.json");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(root.join("config.json"), &other).unwrap();
    let (code, _, err) = run_cli(
        &root,
        &["config", "set", "config_path", other.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    let moved = data();
    assert_ne!(moved, second);
    let (code, _, err) = run_cli(&root, &["config", "unset", "config_path"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(data(), second);
    drop(server);
    // 同样的配置，另一次运行
    let server = start(&root, &["--api-token", TOKEN]);
    let third = server.request("GET", "/health", &[], "").json()["data"].clone();
    assert_ne!(third, json!(second));
}

#[test]
fn the_api_describes_itself() {
    let root = temp_root("openapi");
    let server = start(&root, &["--api-token", TOKEN]);
    assert_eq!(server.request("GET", "/openapi.json", &[], "").status, 401);
    let auth = format!("Bearer {TOKEN}");
    let get = |lang: &str| {
        let r = server.request(
            "GET",
            "/openapi.json",
            &[("Authorization", &auth), ("Accept-Language", lang)],
            "",
        );
        assert_eq!(r.status, 200);
        r.json()
    };
    let en = get("en");
    assert_eq!(en["openapi"], "3.1.0");
    let health = server.request("GET", "/health", &[], "").json();
    assert_eq!(en["info"]["x-weflow-api-version"], health["apiVersion"]);
    assert_eq!(en["info"]["version"], health["version"]);
    for path in ["/chat/sessions", "/backup/create", "/jobs/{id}/events"] {
        assert!(en["paths"][path].is_object(), "{path} is missing");
    }
    assert!(en["paths"]["/serve"].is_null());
    // 用服务端的语言，不管请求要的是哪种（#433）
    assert_eq!(get("zh-CN"), en);
    assert_eq!(server.call("POST", "/openapi.json", "").status, 405);
    let zh_root = temp_root("openapi-zh");
    let zh_server = start_env(&zh_root, &["--api-token", TOKEN], &[("WEFLOW_LANG", "zh")]);
    let zh = zh_server
        .request(
            "GET",
            "/openapi.json",
            &[("Authorization", &auth), ("Accept-Language", "en")],
            "",
        )
        .json();
    let summary = |d: &Value| d["paths"]["/chat/sessions"]["get"]["summary"].clone();
    assert_ne!(summary(&en), summary(&zh));
}

/// 每个回答都用服务端的语言，不论来自服务进程还是子进程，也不论请求的 `Accept-Language`（#433）。
#[test]
fn answers_are_in_the_server_s_language() {
    let root = temp_root("language");
    let home = account_home(&root);
    let server = start_env(&home, &["--api-token", TOKEN], &[("WEFLOW_LANG", "zh")]);
    let auth = format!("Bearer {TOKEN}");
    let chinese = |text: &str| text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    let mut seen = Vec::new();
    // 用法错误，以及读取本身的错误
    for target in ["/chat/messages", "/chat/message?session-id=wxid_bob"] {
        for route in [target.to_string(), format!("/api{target}")] {
            for lang in ["en", "zh-CN"] {
                let r = server.request(
                    "GET",
                    &route,
                    &[("Authorization", &auth), ("Accept-Language", lang)],
                    "",
                );
                assert_eq!(r.status, 400, "{route}: {}", r.body);
                let message = r.json()["error"]["message"].as_str().unwrap().to_string();
                assert!(chinese(&message), "{route} {lang}: {message}");
                seen.push((target, message));
            }
        }
    }
    // 每种错误只有一种报错，带不带 `/api/` 都一样
    seen.dedup();
    assert_eq!(seen.len(), 2, "{seen:#?}");
    // 服务告诉网页用的是哪种语言，网页按它显示（#439）
    let health = server.request("GET", "/health", &[("Accept-Language", "en")], "");
    assert_eq!(health.json()["lang"], "zh");
    drop(server);
    let english = start_env(&home, &["--api-token", TOKEN], &[("WEFLOW_LANG", "en")]);
    let health = english.request("GET", "/health", &[("Accept-Language", "zh-CN")], "");
    assert_eq!(health.json()["lang"], "en");
}

/// 由服务自己而不是命令回答的错误也用服务端的语言，并有各自的错误码（#1090）。
#[test]
fn the_server_s_own_errors_are_in_its_language() {
    let root = temp_root("own-errors");
    let server = start_env(&root, &["--api-token", TOKEN], &[("WEFLOW_LANG", "zh")]);
    let auth = format!("Bearer {TOKEN}");
    let chinese = |text: &str| text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    for (method, target, token, status, code) in [
        ("GET", "/chat/sessions", "Bearer wrong", 401, "unauthorized"),
        (
            "GET",
            "/chat/no-such-command",
            auth.as_str(),
            404,
            "not_found",
        ),
        ("GET", "/jobs/no-such-job", auth.as_str(), 404, "not_found"),
        (
            "GET",
            "/chat/sessions?no-such-parameter=1",
            auth.as_str(),
            400,
            "invalid_arguments",
        ),
        (
            "POST",
            "/openapi.json",
            auth.as_str(),
            405,
            "method_not_allowed",
        ),
    ] {
        let r = server.request(method, target, &[("Authorization", token)], "");
        assert_eq!(r.status, status, "{method} {target}: {}", r.body);
        let error = &r.json()["error"];
        assert_eq!(error["code"], code, "{method} {target}");
        let message = error["message"].as_str().unwrap_or_default();
        assert!(chinese(message), "{method} {target}: {message}");
    }
}

#[test]
fn only_requests_to_this_machine_are_answered() {
    let root = temp_root("host");
    let server = start(&root, &["--api-token", TOKEN]);
    let port = server.addr.rsplit_once(':').unwrap().1.to_string();
    let auth = format!("Bearer {TOKEN}");
    for host in ["evil.example", "evil.example:80", "localhost.evil.example"] {
        let host = host.replace(":80", &format!(":{port}"));
        for target in ["/health", "/config/path"] {
            let r = server.request(
                "GET",
                target,
                &[("Host", &host), ("Authorization", &auth)],
                "",
            );
            assert_eq!(r.status, 403, "{host} {target}");
            assert_eq!(r.json()["error"]["code"], "invalid_host");
        }
    }
    for host in [format!("localhost:{port}"), format!("127.0.0.1:{port}")] {
        let r = server.request(
            "GET",
            "/config/path",
            &[("Host", &host), ("Authorization", &auth)],
            "",
        );
        assert_eq!(r.status, 200, "{host}");
    }
}

/// 构建好的网页的文件夹：页面、一个资源文件，以及文件夹旁边一个不能被读到的秘密文件。
fn webui(root: &Path) -> PathBuf {
    let dist = root.join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>WeFlow</title>",
    )
    .unwrap();
    std::fs::write(dist.join("assets/index-a1b2.js"), "console.log(1)").unwrap();
    std::fs::write(dist.join("weflow-web.json"), "{}").unwrap();
    std::fs::write(root.join("secret.txt"), "not for the page").unwrap();
    dist
}

#[test]
fn the_webui_is_served_under_ui() {
    let root = temp_root("webui");
    let dist = webui(&root);
    let server = start(
        &root,
        &["--api-token", TOKEN, "--ui-dir", dist.to_str().unwrap()],
    );
    let get = |target: &str| server.request("GET", target, &[], "");

    // 页面和它的文件不需要令牌
    let page = get("/ui/");
    assert_eq!(page.status, 200);
    assert!(page.body.contains("<title>WeFlow"));
    assert_eq!(page.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(page.headers["cache-control"], "no-cache");
    assert_eq!(page.headers["referrer-policy"], "no-referrer");
    assert_eq!(page.headers["x-content-type-options"], "nosniff");
    assert_eq!(page.headers["x-frame-options"], "DENY");
    let policy = &page.headers["content-security-policy"];
    for part in [
        "default-src 'self'",
        "connect-src 'self'",
        "frame-ancestors 'none'",
    ] {
        assert!(policy.contains(part), "{part} in {policy}");
    }
    let script = get("/ui/assets/index-a1b2.js");
    assert_eq!(script.status, 200);
    assert_eq!(script.body, "console.log(1)");
    assert_eq!(
        script.headers["content-type"],
        "text/javascript; charset=utf-8"
    );
    assert!(script.headers["cache-control"].contains("immutable"));
    assert_eq!(
        get("/ui/weflow-web.json").headers["cache-control"],
        "no-cache"
    );

    // 页面自己的路径得到页面；不存在的文件和 API 的路径不会
    assert!(get("/ui/chat/wxid_a").body.contains("<title>WeFlow"));
    assert_eq!(get("/ui/assets/missing.js").status, 404);
    assert_eq!(get("/ui/assets/chunk").status, 404);
    assert_eq!(get("/ui/missing.png").status, 404);
    let api = server.call("GET", "/chat/no-such-command", "");
    assert_eq!(api.status, 404);
    assert_eq!(api.json()["success"], false);

    // 读不到文件夹以外的任何东西
    for target in [
        "/ui/../secret.txt",
        "/ui/%2e%2e/secret.txt",
        "/ui/assets/..%2f..%2fsecret.txt",
        "/ui/..%5csecret.txt",
    ] {
        let r = get(target);
        assert!(!r.body.contains("not for the page"), "{target}");
        assert_ne!(r.status, 200, "{target}");
    }

    // 跳转进页面，保留地址里的令牌
    let r = get("/ui?token=abc");
    assert_eq!(r.status, 308);
    assert_eq!(r.headers["location"], "/ui/?token=abc");
    let r = get("/?token=abc");
    assert_eq!(r.status, 302);
    assert_eq!(r.headers["location"], "/ui/?token=abc");
    // 只读，同样只回答指向本机的请求
    assert_eq!(server.call("POST", "/ui/", "").status, 405);
    let r = server.request("GET", "/ui/", &[("Host", "evil.example")], "");
    assert_eq!(r.status, 403);
}

#[test]
fn a_link_out_of_the_webui_folder_is_not_followed() {
    let root = temp_root("webui-link");
    let dist = webui(&root);
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(root.join("secret.txt"), dist.join("leak.txt"));
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(root.join("secret.txt"), dist.join("leak.txt"));
    if linked.is_err() {
        // Windows 上没有建立符号链接的权限时跳过
        return;
    }
    let server = start(
        &root,
        &["--api-token", TOKEN, "--ui-dir", dist.to_str().unwrap()],
    );
    let r = server.request("GET", "/ui/leak.txt", &[], "");
    assert_eq!(r.status, 404);
    assert!(!r.body.contains("not for the page"));
}

#[test]
fn without_a_webui_the_api_runs_alone() {
    let root = temp_root("no-webui");
    let mut child = weflow(&root)
        .args(["--json", "serve", "--port", "0", "--api-token", TOKEN])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let event: Value = loop {
        let line = lines.next().unwrap().unwrap();
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            break v;
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(event["ui"], false);
    assert!(event["uiUrl"].is_null());

    // 这里下载不了它自带的版本：`/ui/` 说明这一点（#946）
    let server = start(&root, &["--api-token", TOKEN]);
    let r = server.request("GET", "/ui/", &[], "");
    assert_eq!(r.status, 503);
    let code = r.headers["x-weflow-error-code"].as_str();
    assert!(
        matches!(code, "webui_downloading" | "webui_unavailable"),
        "{code}"
    );
    // `/` 不跳转到网页，仍要令牌
    assert_eq!(server.request("GET", "/", &[], "").status, 401);
    drop(server);

    let server = start(&root, &["--api-token", TOKEN, "--api-only"]);
    let r = server.request("GET", "/ui/", &[], "");
    assert_eq!(r.status, 404);
    assert!(r.json()["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--ui-dir"));
    assert_eq!(server.request("GET", "/", &[], "").status, 401);

    // 没有页面的文件夹在启动时就被拒绝
    let (code, _, err) = run_cli(
        &root,
        &["serve", "--port", "0", "--ui-dir", root.to_str().unwrap()],
    );
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("index.html"), "{err}");
}

#[test]
fn the_startup_message_gives_the_webui_address_with_the_token() {
    let root = temp_root("webui-url");
    let dist = webui(&root);
    let mut child = weflow(&root)
        .args([
            "--json",
            "serve",
            "--port",
            "0",
            "--api-token",
            TOKEN,
            "--ui-dir",
        ])
        .arg(&dist)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let event: Value = loop {
        let line = lines.next().unwrap().unwrap();
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            break v;
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(event["ui"], true);
    let url = event["uiUrl"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(url.ends_with(&format!("/ui/?token={TOKEN}")), "{url}");
}

/// `serve --help` 写出令牌可以取自的环境变量名，从不写出变量里的令牌。
#[test]
fn help_does_not_show_the_token_of_the_environment() {
    const SECRET: &str = "token-of-the-environment-6f1d";
    let root = temp_root("help-token");
    for lang in ["en", "zh"] {
        let out = weflow(&root)
            .env("WEFLOW_LANG", lang)
            .env("WEFLOW_HTTP_TOKEN", SECRET)
            .args(["serve", "--help"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{lang}");
        let help = String::from_utf8_lossy(&out.stdout);
        assert!(help.contains("WEFLOW_HTTP_TOKEN"), "{lang}: {help}");
        assert!(!help.contains(SECRET), "{lang}: {help}");
    }
}

/// 没有令牌时随机生成一个；命令行或环境变量给出的空令牌视为没有给出（#808）：否则空的 `access_token` 也能通过。
#[test]
fn a_token_is_made_up_when_none_is_configured() {
    let none: &[&str] = &[];
    for (n, (args, env)) in [
        (none, None),
        (&["--api-token", ""][..], None),
        (&["--api-token", "  "][..], None),
        (none, Some("")),
    ]
    .into_iter()
    .enumerate()
    {
        let root = temp_root(&format!("gen-token-{n}"));
        let mut cmd = weflow(&root);
        if let Some(value) = env {
            cmd.env("WEFLOW_HTTP_TOKEN", value);
        }
        let mut child = cmd
            .args(["--json", "serve", "--port", "0", "--api-only"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // 一直持有到最后：服务会往里写
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let event: Value = loop {
            let line = lines.next().unwrap().unwrap();
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                break v;
            }
        };
        assert_eq!(event["tokenConfigured"], false, "{n}");
        assert_eq!(event["generatedToken"].as_str().unwrap().len(), 32, "{n}");
        let server = Server {
            child,
            addr: event["url"]
                .as_str()
                .unwrap()
                .trim_start_matches("http://")
                .to_string(),
            home: root.to_path_buf(),
            stderr: std::sync::Arc::default(),
        };
        let r = server.request("GET", "/config/list?access_token=", &[], "");
        assert_eq!(r.status, 401, "{n}: {}", r.body);
        drop(server);
        drop(lines);
    }
}

#[test]
fn a_missing_account_is_a_conflict() {
    let root = temp_root("no-account");
    let server = start(&root, &["--api-token", TOKEN]);
    let r = server.call("GET", "/chat/sessions", "");
    assert_eq!(r.status, 409, "{}", r.body);
    assert_eq!(r.json()["error"]["code"], "config_error");
}
