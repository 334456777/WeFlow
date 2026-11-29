//! 合成账号上的朋友圈：计数，从本地服务器取得并解密的媒体，表情，以及导出。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use weflow_core::isaac64;
use weflow_core::services::{Freshness, SnsExportOptions, SnsProxyResult, SnsTimelineQuery};

/// （路径，额外的回答头，正文）
type Route = (&'static str, Vec<(&'static str, &'static str)>, Vec<u8>);

/// 极简的 HTTP 服务器：按路径前缀回答对应的回答头和正文，一直运行到进程退出；返回它的基础地址。
fn serve(routes: Vec<Route>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut req = Vec::new();
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&req)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                match routes.iter().find(|(p, _, _)| path.starts_with(p)) {
                    Some((_, headers, body)) => {
                        let mut head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n",
                            body.len()
                        );
                        for (k, v) in headers {
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        head.push_str("\r\n");
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(body);
                    }
                    None => {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            });
        }
    });
    format!("http://{addr}")
}

fn fake_jpeg() -> Vec<u8> {
    let mut v = vec![0xff, 0xd8, 0xff, 0xe0];
    v.extend((0..500u32).map(|i| (i % 251) as u8));
    v
}

fn encrypt(mut data: Vec<u8>, key: &str, limit: Option<usize>) -> Vec<u8> {
    isaac64::xor_in_place(&mut data, key, limit);
    data
}

#[test]
fn stats_usernames_and_caches() {
    let (_root, hub) = common::mock_hub("sns-stats");
    assert_eq!(
        hub.sns_usernames_list().unwrap(),
        vec!["wxid_bob", "wxid_carol", "wxid_me"]
    );
    let stats = hub.sns_export_stats(Freshness::Fresh).unwrap();
    assert_eq!(stats.total_posts, 5);
    assert_eq!(stats.total_friends, 3);
    assert_eq!(stats.my_posts, Some(2));
    // `Freshness::Cached` 回答缓存的值
    assert_eq!(hub.sns_export_stats(Freshness::Cached).unwrap(), stats);
    let counts = hub.sns_user_post_counts(Freshness::Fresh).unwrap();
    assert_eq!(
        (counts["wxid_bob"], counts["wxid_carol"], counts["wxid_me"]),
        (2, 1, 2)
    );
    assert_eq!(
        hub.sns_user_post_stats("wxid_carol").unwrap().total_posts,
        1
    );
    assert!(hub.sns_user_post_stats("  ").is_err());
}

#[test]
fn image_and_video_media_are_decrypted_and_cached() {
    let (_root, hub) = common::mock_hub("sns-media");
    let plain = fake_jpeg();
    let mut video_plain = vec![0, 0, 0, 0x18];
    video_plain.extend_from_slice(b"ftypmp42");
    video_plain.extend((0..400u32).map(|i| (i % 200) as u8));
    let base = serve(vec![
        (
            "/img",
            vec![("x-enc", "1"), ("Content-Type", "image/jpeg")],
            encrypt(plain.clone(), "123456", None),
        ),
        (
            "/plain",
            vec![("Content-Type", "image/jpeg")],
            plain.clone(),
        ),
        (
            "/snsvideodownload/clip",
            vec![],
            encrypt(video_plain.clone(), "99", Some(131072)),
        ),
    ]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let img = hub
            .sns_fetch_media(&format!("{base}/img"), Some("123456"))
            .await
            .unwrap();
        assert_eq!(img.data.as_deref(), Some(plain.as_slice()));
        assert_eq!(img.content_type, "image/jpeg");
        assert!(img.cache_path.as_ref().unwrap().exists());

        // 没加密的图片原样传出
        let raw = hub
            .sns_fetch_media(&format!("{base}/plain"), None)
            .await
            .unwrap();
        assert_eq!(raw.data.as_deref(), Some(plain.as_slice()));

        // 加密的图片用错了密钥时报错
        let bad = hub
            .sns_fetch_media(&format!("{base}/img?bad=1"), Some("7"))
            .await;
        assert!(bad.is_err());

        let vid = hub
            .sns_fetch_media(&format!("{base}/snsvideodownload/clip"), Some("99"))
            .await
            .unwrap();
        assert_eq!(vid.content_type, "video/mp4");
        assert_eq!(vid.data.as_deref(), Some(video_plain.as_slice()));

        match hub
            .sns_proxy_image(&format!("{base}/img"), Some("123456"))
            .await
            .unwrap()
        {
            SnsProxyResult::DataUrl(d) => assert!(d.starts_with("data:image/jpeg;base64,")),
            other => panic!("unexpected {other:?}"),
        }
        match hub
            .sns_proxy_image(&format!("{base}/snsvideodownload/clip"), Some("99"))
            .await
            .unwrap()
        {
            SnsProxyResult::VideoPath(p) => assert!(p.unwrap().exists()),
            other => panic!("unexpected {other:?}"),
        }
    });
}

#[test]
fn media_the_timeline_cannot_fetch_point_at_the_route_of_sns_media() {
    let (_root, hub) = common::mock_hub("sns-with-media");
    let base = serve(vec![]);
    let mut posts = hub
        .sns_timeline_query(&SnsTimelineQuery {
            limit: 1,
            ..SnsTimelineQuery::default()
        })
        .unwrap();
    let missing = format!("{base}/missing?a=1");
    posts[0].media =
        vec![
            serde_json::from_value(json!({ "url": missing, "thumb": "", "key": " 42 " })).unwrap(),
        ];
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posts = rt.block_on(hub.sns_enrich_timeline_media(posts));
    let media = &posts[0].media[0];
    // `weflow serve` 在 `/api/sns/media` 回答 `sns media`（#663）
    let proxy = format!(
        "/api/sns/media?url={}&key=42",
        missing
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' =>
                    (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    );
    assert_eq!(media.proxy_url.as_deref(), Some(proxy.as_str()));
    assert_eq!(media.resolved_url.as_deref(), Some(proxy.as_str()));
    assert_eq!(media.url, proxy);
    assert_eq!(media.raw_url.as_deref(), Some(missing.as_str()));
    // 空地址没有可取或可代理的内容
    assert_eq!(media.proxy_thumb_url, None);
}

#[test]
fn emoji_download_decrypts_with_aes_key() {
    use aes_gcm::aead::Aead;
    use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
    let (_root, hub) = common::mock_hub("sns-emoji");
    let key = [3u8; 16];
    let nonce = [5u8; 12];
    let mut gif = b"GIF89a".to_vec();
    gif.extend(std::iter::repeat_n(9u8, 64));
    let sealed = Aes128Gcm::new_from_slice(&key)
        .unwrap()
        .encrypt(&Nonce::from(nonce), gif.as_slice())
        .unwrap();
    let (ct, tag) = sealed.split_at(sealed.len() - 16);
    let mut enc = ct.to_vec();
    enc.extend_from_slice(&nonce);
    enc.extend_from_slice(tag);
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let base = serve(vec![("/emoji.enc", vec![], enc)]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = rt
        .block_on(hub.sns_download_emoji("", Some(&format!("{base}/emoji.enc")), Some(&hex)))
        .unwrap();
    let path = out.local_path;
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("gif"));
    assert_eq!(std::fs::read(&path).unwrap(), gif);
    // 缓存按地址区分：换一个（不可达的）地址时读不到上面缓存的文件，报错
    let again = rt
        .block_on(hub.sns_download_emoji("http://unreachable.invalid/x", None, None))
        .is_err();
    assert!(again, "a different url is not cached");
}

#[test]
fn exports_json_html_and_arkmejson() {
    use weflow_native::fixture::{ContactSpec, SessionSpec, SnsPostSpec, T0};
    const RICH: &str = "<location city=\"Shanghai\" poiName=\"Bund\" latitude=\"31.2\" longitude=\"121.5\"/>\
        <comment_user_list>\
        <user_comment><comment_id>1</comment_id><username>wxid_carol</username><nickname>Carol</nickname><content>nice</content><ref_comment_id>0</ref_comment_id></user_comment>\
        <user_comment><comment_id>2</comment_id><username>wxid_bob</username><nickname>Bob</nickname><content>thx</content><ref_comment_id>1</ref_comment_id></user_comment>\
        </comment_user_list>";
    let (root, hub, _f) = common::custom_hub("sns-export", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db(
            &[
                ContactSpec {
                    remark: "Bobby",
                    ..ContactSpec::new("wxid_bob", 1, "Bob")
                },
                ContactSpec::new("wxid_carol", 1, "Carol"),
            ],
            &[],
        );
        f.sns_db(&[
            SnsPostSpec {
                tid: 2001,
                user: "wxid_bob",
                create_time: T0 + 500,
                desc: "hello moments",
                kind: 1,
                media: 0,
                likes: &[("wxid_carol", "Carol")],
                extra: RICH,
            },
            SnsPostSpec {
                tid: 2002,
                user: "wxid_carol",
                create_time: T0 + 100,
                desc: "a video",
                kind: 15,
                media: 0,
                likes: &[],
                extra: "",
            },
        ]);
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut outputs = Vec::new();
    for fmt in ["json", "html", "arkmejson"] {
        let dir = root.join(format!("out-{fmt}"));
        let opts = SnsExportOptions {
            output_dir: dir.clone(),
            format: fmt.into(),
            ..Default::default()
        };
        let res = rt.block_on(hub.sns_export_timeline(&opts)).unwrap();
        assert_eq!((res.post_count, res.media_count), (2, 0));
        let file = res.file_path;
        assert!(file.starts_with(&dir) && file.exists());
        outputs.push((fmt, std::fs::read_to_string(file).unwrap()));
    }
    let json: Value = serde_json::from_str(&outputs[0].1).unwrap();
    assert_eq!(json["totalPosts"], 2);
    assert_eq!(json["posts"][0]["nickname"], "Bobby");
    assert_eq!(json["posts"][0]["location"]["city"], "Shanghai");
    assert!(json["posts"][0]["createTimeStr"]
        .as_str()
        .unwrap()
        .contains('/'));

    // 页面的数据（#705）：动态从新到旧排列，带地点和评论，回复写明回复的是谁
    let html = &outputs[1].1;
    let open = r#"<script id="wf-data" type="application/json">"#;
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    let page: Value = serde_json::from_str(&html[start..end]).unwrap();
    let posts = page["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["text"], "hello moments");
    let bobby = page["users"]
        .as_array()
        .unwrap()
        .iter()
        .position(|u| u[0] == "Bobby")
        .unwrap();
    assert_eq!(posts[0]["u"], bobby);
    assert!(
        posts[0]["loc"].as_str().unwrap().contains("Bund"),
        "{}",
        posts[0]
    );
    assert_eq!(posts[0]["likes"], serde_json::json!(["Carol"]));
    assert_eq!(posts[0]["cmts"][0], serde_json::json!(["Carol", "nice"]));
    assert_eq!(
        posts[0]["cmts"][1],
        serde_json::json!(["Bob", "thx", "Carol"])
    );

    let ark: Value = serde_json::from_str(&outputs[2].1).unwrap();
    assert_eq!(ark["format"], "arkmejson");
    assert_eq!(ark["schemaVersion"], "1.0.0");
    // 作者的名字取自联系人表中的那一行（没有微信号时不写 `alias` 和 `wechatId`）
    assert_eq!(
        ark["posts"][0]["author"],
        serde_json::json!({ "username": "wxid_bob", "wxid": "wxid_bob", "remark": "Bobby", "nickName": "Bob",
            "displayName": "Bobby" })
    );
    assert_eq!(
        ark["posts"][0]["likesDetail"][0]["source"], "xml",
        "likes come from the post's like_user_list"
    );
    assert_eq!(
        ark["posts"][0]["commentsDetail"].as_array().unwrap().len(),
        2
    );
    assert_eq!(ark["mediaSelection"]["images"], false);
    let keys: Vec<&String> = ark["posts"][0].as_object().unwrap().keys().collect();
    let pos = |k: &str| keys.iter().position(|x| x.as_str() == k).unwrap();
    assert!(
        pos("author") == pos("nickname") + 1
            && pos("likesDetail") > pos("location")
            && pos("commentsDetail") == pos("likesDetail") + 1
    );
}

#[test]
fn comments_and_likes_show_decoded_entities_in_the_timeline_and_every_export() {
    use weflow_native::fixture::{ContactSpec, SessionSpec, SnsPostSpec, T0};
    // 微信把 `A&B`、`1 < 2 &amp; 3` 和 `<b>bold</b>` 写进动态的 XML 时的样子
    const COMMENTS: &str = "<comment_user_list>\
        <user_comment><comment_id>1</comment_id><username>wxid_carol</username><nickname>A&amp;B</nickname><content>1 &lt; 2 &amp;amp; 3</content><ref_comment_id>0</ref_comment_id></user_comment>\
        <user_comment><comment_id>2</comment_id><username>wxid_bob</username><nickname>Bob</nickname><content>&lt;b&gt;bold&lt;/b&gt; &quot;ok&quot;</content><ref_comment_id>1</ref_comment_id><refNickname>A&amp;B</refNickname></user_comment>\
        </comment_user_list>";
    let (root, hub, _f) = common::custom_hub("sns-comment-entities", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            summary: "",
            last_timestamp: T0,
            unread: 0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.sns_db(&[SnsPostSpec {
            tid: 2001,
            user: "wxid_bob",
            create_time: T0 + 500,
            desc: "hello moments",
            kind: 1,
            media: 0,
            likes: &[("wxid_carol", "A&amp;B")],
            extra: COMMENTS,
        }]);
    });
    let posts = hub
        .sns_timeline_query(&SnsTimelineQuery {
            limit: 10,
            ..SnsTimelineQuery::default()
        })
        .unwrap();
    let comments = &posts[0].comments;
    assert_eq!(comments[0].nickname, "A&B");
    assert_eq!(comments[0].content, "1 < 2 &amp; 3");
    assert_eq!(comments[1].content, "<b>bold</b> \"ok\"");
    assert_eq!(comments[1].ref_nickname.as_deref(), Some("A&B"));

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut exported = Vec::new();
    for fmt in ["json", "html", "arkmejson"] {
        let opts = SnsExportOptions {
            output_dir: root.join(format!("out-{fmt}")),
            format: fmt.into(),
            ..Default::default()
        };
        let file = rt
            .block_on(hub.sns_export_timeline(&opts))
            .unwrap()
            .file_path;
        exported.push(std::fs::read_to_string(file).unwrap());
    }
    let json: Value = serde_json::from_str(&exported[0]).unwrap();
    assert_eq!(json["posts"][0]["likes"], json!(["A&B"]));
    assert_eq!(json["posts"][0]["comments"][0]["nickname"], "A&B");
    assert_eq!(json["posts"][0]["comments"][0]["content"], "1 < 2 &amp; 3");
    assert_eq!(json["posts"][0]["comments"][1]["refNickname"], "A&B");

    // 页面把数据当作文字读入并转义，所以解码出的 `<b>` 仍是文字
    let html = &exported[1];
    let open = r#"<script id="wf-data" type="application/json">"#;
    let start = html.find(open).unwrap() + open.len();
    let end = start + html[start..].find("</script>").unwrap();
    let page: Value = serde_json::from_str(&html[start..end]).unwrap();
    assert_eq!(page["posts"][0]["likes"], json!(["A&B"]));
    assert_eq!(page["posts"][0]["cmts"][0], json!(["A&B", "1 < 2 &amp; 3"]));
    assert_eq!(
        page["posts"][0]["cmts"][1],
        json!(["Bob", "<b>bold</b> \"ok\"", "A&B"])
    );
    assert!(!html.contains("<b>bold</b>"), "the data never holds a `<`");

    let ark: Value = serde_json::from_str(&exported[2]).unwrap();
    let post = &ark["posts"][0];
    assert_eq!(post["likesDetail"][0]["nickname"], "A&B");
    assert_eq!(post["commentsDetail"][0]["nickname"], "A&B");
    assert_eq!(post["commentsDetail"][0]["content"], "1 < 2 &amp; 3");
    assert_eq!(post["commentsDetail"][1]["refNickname"], "A&B");
}

/// 把朋友圈为 `times` 中各条 `(tid, create_time)` 的账号导出成 JSON，返回导出的动态 ID。
fn export_posts_with_times(tag: &str, times: &[(i64, i64)]) -> Vec<String> {
    use weflow_native::fixture::SnsPostSpec;
    let (root, hub, _f) = common::custom_hub(tag, |f| {
        let specs: Vec<SnsPostSpec<'_>> = times
            .iter()
            .map(|&(tid, create_time)| SnsPostSpec {
                tid,
                user: "wxid_bob",
                create_time,
                desc: "post",
                kind: 1,
                media: 0,
                likes: &[],
                extra: "",
            })
            .collect();
        f.session_db(&[]);
        f.contact_db(&[], &[]);
        f.sns_db(&specs);
    });
    let opts = SnsExportOptions {
        output_dir: root.join("out"),
        format: "json".into(),
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let res = rt.block_on(hub.sns_export_timeline(&opts)).unwrap();
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(res.file_path).unwrap()).unwrap();
    let ids: Vec<String> = json["posts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(res.post_count, ids.len());
    ids
}

#[test]
fn export_pages_reach_posts_sharing_the_second_of_a_page_end() {
    use weflow_native::fixture::T0;
    // 比一页多一条动态，全在同一秒
    let times: Vec<(i64, i64)> = (0..51).map(|i| (3001 + i, T0)).collect();
    let mut ids = export_posts_with_times("sns-export-same-second", &times);
    assert_eq!(ids.len(), 51);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 51, "every post once");
}

#[test]
fn export_ends_when_a_full_page_ends_with_posts_without_time() {
    use weflow_native::fixture::T0;
    // 第一页是满的，最后几条动态的时间为 0
    let times: Vec<(i64, i64)> = std::iter::once((5000, T0))
        .chain((0..50).map(|i| (5001 + i, 0)))
        .collect();
    let mut ids = export_posts_with_times("sns-export-zero-time", &times);
    assert_eq!(ids.len(), 51);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 51, "every post once");
}

/// `dir` 中的文件名，已排序；目录不存在时为空。
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// 连到朋友圈为 `posts`、联系人为 `contacts` 的账号的 hub。
fn moments_hub(
    tag: &str,
    posts: &[weflow_native::fixture::SnsPostSpec<'_>],
    contacts: &[weflow_native::fixture::ContactSpec<'_>],
) -> (
    weflow_native::fixture::TestDir,
    weflow_core::services::ServiceHub,
    weflow_native::fixture::Fixture,
) {
    common::custom_hub(tag, |f| {
        f.session_db(&[]);
        f.contact_db(contacts, &[]);
        f.sns_db(posts);
    })
}

/// `wxid_bob` 的一条文字动态，带 `extra` 的 XML。
fn bob_post(tid: i64, extra: &str) -> weflow_native::fixture::SnsPostSpec<'_> {
    weflow_native::fixture::SnsPostSpec {
        tid,
        user: "wxid_bob",
        create_time: weflow_native::fixture::T0,
        desc: "post",
        kind: 1,
        media: 0,
        likes: &[],
        extra,
    }
}

fn export_options(dir: &Path, format: &str) -> SnsExportOptions {
    SnsExportOptions {
        output_dir: dir.to_path_buf(),
        format: format.into(),
        ..Default::default()
    }
}

#[test]
fn export_reports_a_moments_database_that_cannot_be_read() {
    let (root, hub, f) = moments_hub("sns-export-unreadable", &[bob_post(9001, "")], &[]);
    // 第一页之后的页全是零：数据库从第一次读取起就是损坏的（#1037）
    let db = f.db_storage().join("sns").join("sns.db");
    let mut bytes = std::fs::read(&db).unwrap();
    assert!(bytes.len() > 4096, "the database has pages after the first");
    bytes[4096..].fill(0);
    std::fs::write(&db, bytes).unwrap();
    let timeline = hub.sns_timeline_query(&SnsTimelineQuery {
        limit: 1,
        ..SnsTimelineQuery::default()
    });
    assert!(timeline.is_err(), "the timeline reports it");

    let out = root.join("out");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let err = rt
        .block_on(hub.sns_export_timeline(&export_options(&out, "json")))
        .unwrap_err();
    assert_eq!(err.code, "native_error", "{}", err.message);
    assert_eq!(names_in(&out), Vec::<String>::new(), "no export file");
}

#[test]
fn export_refuses_a_format_it_does_not_write_before_writing_anything() {
    let (root, hub) = common::mock_hub("sns-export-format");
    let rt = tokio::runtime::Runtime::new().unwrap();
    for (i, format) in ["bogus", "xlsx", "csv", "arkme-json", ""]
        .iter()
        .enumerate()
    {
        let out = root.join(format!("out-{i}"));
        let err = rt
            .block_on(hub.sns_export_timeline(&export_options(&out, format)))
            .unwrap_err();
        assert_eq!(err.code, "invalid_arguments", "{format:?}");
        assert!(
            err.message.contains("supported: json, html, arkmejson"),
            "{format:?}: {}",
            err.message
        );
        assert!(!out.exists(), "{format:?}: the folder is not made");
    }
}

#[test]
fn export_format_is_read_in_any_case_and_html_in_any_case_gets_its_avatars() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..300u32).map(|i| (i % 251) as u8));
    let base = serve(vec![("/avatar", vec![], png)]);
    let avatar = format!("{base}/avatar");
    let contacts = [weflow_native::fixture::ContactSpec {
        avatar: &avatar,
        ..weflow_native::fixture::ContactSpec::new("wxid_bob", 1, "Bob")
    }];
    let (root, hub, _f) = moments_hub("sns-export-case", &[bob_post(9101, "")], &contacts);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut files = Vec::new();
    for (i, (format, extension)) in [
        ("JSON", "json"),
        (" Html ", "html"),
        ("ArkmeJson", "json"),
        ("HTML", "html"),
    ]
    .into_iter()
    .enumerate()
    {
        let out = root.join(format!("out-{i}"));
        let res = rt
            .block_on(hub.sns_export_timeline(&export_options(&out, format)))
            .unwrap();
        assert_eq!(res.post_count, 1, "{format:?}");
        assert_eq!(
            res.file_path.extension().and_then(|e| e.to_str()),
            Some(extension),
            "{format:?}"
        );
        files.push((out, res.file_path));
    }
    // 每种格式写的是各自的文件：arkme 的导出写明了它的格式
    let ark: Value = serde_json::from_str(&std::fs::read_to_string(&files[2].1).unwrap()).unwrap();
    assert_eq!(ark["format"], "arkmejson");
    let plain: Value =
        serde_json::from_str(&std::fs::read_to_string(&files[0].1).unwrap()).unwrap();
    assert_eq!(plain.get("format"), None);
    // 格式名不论大小写，写出的页面都带上存在它的文件夹里的头像
    for i in [1, 3] {
        let media = names_in(&files[i].0.join("media"));
        assert!(
            matches!(media.as_slice(), [one] if one.starts_with("avatar_") && one.ends_with(".png")),
            "{media:?}"
        );
        let html = std::fs::read_to_string(&files[i].1).unwrap();
        assert!(html.contains(&media[0]), "the page shows the avatar");
    }
    assert!(
        !files[0].0.join("media").exists(),
        "a json export has no avatars"
    );
}

#[test]
fn export_saves_each_medium_under_the_extension_of_what_it_holds() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..300u32).map(|i| (i % 251) as u8));
    let mut gif = b"GIF89a".to_vec();
    gif.extend((0..300u32).map(|i| (i % 241) as u8));
    let mut jpeg = fake_jpeg();
    jpeg.extend((0..300u32).map(|i| (i % 239) as u8));
    let mut video = vec![0, 0, 0, 0x18];
    video.extend_from_slice(b"ftypmp42");
    video.extend((0..400u32).map(|i| (i % 200) as u8));
    let base = serve(vec![
        ("/pic", vec![], png),
        ("/anim", vec![], gif),
        ("/photo", vec![], jpeg),
        ("/snsvideodownload/clip", vec![], video),
    ]);
    // 动态里媒体的地址会改成 https，大写的协议名保持原样：这里用大写，请求才能到本地的 http 服务器
    let base = base.replacen("http", "HTTP", 1);
    let media: String = ["pic", "anim", "photo", "snsvideodownload/clip"]
        .iter()
        .map(|name| format!("<media><url>{base}/{name}</url></media>"))
        .collect();
    let (root, hub, _f) = moments_hub("sns-export-media", &[bob_post(9201, &media)], &[]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = root.join("out");
    let opts = SnsExportOptions {
        export_media: true,
        ..export_options(&out, "json")
    };
    let res = rt.block_on(hub.sns_export_timeline(&opts)).unwrap();
    assert_eq!(res.media_count, 4);
    let exported: Value =
        serde_json::from_str(&std::fs::read_to_string(&res.file_path).unwrap()).unwrap();
    let local: Vec<&str> = exported["posts"][0]["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["localPath"].as_str().unwrap())
        .collect();
    let want = [
        "media/9201_0.png",
        "media/9201_1.gif",
        "media/9201_2.jpg",
        "media/9201_3.mp4",
    ];
    assert_eq!(local, want);
    let names = names_in(&out.join("media"));
    assert_eq!(
        names,
        ["9201_0.png", "9201_1.gif", "9201_2.jpg", "9201_3.mp4"]
    );

    // 下次导出到同一文件夹时找到这些文件，不再保存第二遍
    let again = rt.block_on(hub.sns_export_timeline(&opts)).unwrap();
    assert_eq!(again.media_count, 4);
    assert_eq!(names_in(&out.join("media")), names);
}

#[test]
fn export_file_name_carries_the_local_time_and_the_data_the_utc_time() {
    let (root, hub) = common::mock_hub("sns-export-stamp");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let res = rt
        .block_on(hub.sns_export_timeline(&export_options(&root.join("out"), "json")))
        .unwrap();
    let name = res.file_path.file_stem().unwrap().to_string_lossy();
    let stamp = name.strip_prefix("朋友圈导出_").unwrap();
    let named = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H-%M-%S").unwrap();
    let now = chrono::Local::now().naive_local();
    assert!(
        (now - named).num_seconds().abs() < 120,
        "{stamp} is not the local time {now}"
    );
    let exported: Value =
        serde_json::from_str(&std::fs::read_to_string(&res.file_path).unwrap()).unwrap();
    let time = exported["exportTime"].as_str().unwrap();
    assert!(time.ends_with('Z'), "{time} is UTC");
    let utc = chrono::DateTime::parse_from_rfc3339(time).unwrap();
    assert!((chrono::Utc::now() - utc.to_utc()).num_seconds().abs() < 120);
}

#[test]
fn debug_resource_reports_status_and_decryption_headers() {
    let (_root, hub) = common::mock_hub("sns-debug");
    let base = serve(vec![(
        "/res",
        vec![
            ("x-enc", "1"),
            ("x-time", "123"),
            ("Content-Type", "image/jpeg"),
        ],
        vec![1, 2, 3],
    )]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let r = serde_json::to_value(
        rt.block_on(hub.sns_debug_resource(&format!("{base}/res")))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["status"], 200);
    assert_eq!(
        (
            r["headers"]["x-enc"].clone(),
            r["headers"]["x-time"].clone(),
            r["headers"]["content-type"].clone()
        ),
        (json!("1"), json!("123"), json!("image/jpeg"))
    );
    assert_eq!(r["headers"]["content-length"], "3");
    let missing = rt
        .block_on(hub.sns_debug_resource(&format!("{base}/missing")))
        .unwrap();
    assert_eq!(missing.status, 404);
    assert!(rt.block_on(hub.sns_debug_resource(" ")).is_err());
    assert!(
        rt.block_on(hub.sns_debug_resource("http://127.0.0.1:9/x"))
            .is_err(),
        "connection refused"
    );
}
