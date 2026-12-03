//! 合成账号上的朋友圈：计数，从本地服务器取得并解密的媒体，表情，以及导出。
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

mod common;

use std::net::TcpListener;
use std::path::Path;

use serde_json::{json, Value};
use weflow_core::isaac64;
use weflow_core::services::{Freshness, SnsExportOptions, SnsProxyResult, SnsTimelineQuery};

use common::http::{requests, serve};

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

/// 行的 `user_name` 列为空、发布者只写在 XML 的 `<username>` 里时，表里数不出发过动态的人：
/// 发过动态的人和朋友圈的数字由逐页（每页 500 条）遍历时间线得出，发布者取自每条动态的 XML。
#[test]
fn moments_whose_rows_name_no_poster_are_counted_from_the_timeline() {
    use weflow_native::fixture::{SnsPostSpec, T0};
    // 最新的 300 条是 Carol 的，其次是自己的 200 条，Bob 的 600 条最早：他只在时间线的第二、三页上
    let posters = [
        ("wxid_carol", 300, T0 + 10_000),
        ("wxid_me", 200, T0 + 5_000),
        ("wxid_bob", 600, T0),
    ];
    let mut rows = Vec::new();
    let mut tid = 7000;
    for (user, n, first) in posters {
        for i in 0..n {
            tid += 1;
            let post = SnsPostSpec {
                tid,
                user,
                create_time: first + i,
                desc: "post",
                kind: 1,
                media: 0,
                likes: &[],
                extra: "",
            };
            rows.push((tid, "", post.xml()));
        }
    }
    let (_root, hub, _f) = common::custom_hub("sns-unnamed-rows", |f| {
        f.session_db(&[]);
        f.contact_db(&[], &[]);
        f.sns_db_rows(&rows);
    });
    assert_eq!(
        hub.sns_usernames_list().unwrap(),
        ["wxid_carol", "wxid_me", "wxid_bob"],
        "the newest poster first"
    );
    let stats = hub.sns_export_stats(Freshness::Fresh).unwrap();
    assert_eq!(
        (stats.total_posts, stats.total_friends, stats.my_posts),
        (1100, 3, Some(200))
    );
    assert_eq!(hub.sns_export_stats(Freshness::Cached).unwrap(), stats);
    // 冷却期内再读一次：时间线不再遍历，结果仍是上次由时间线得出的，不变成表里的 0（#1455）
    assert_eq!(hub.sns_export_stats(Freshness::Fresh).unwrap(), stats);
    let counts = hub.sns_user_post_counts(Freshness::Fresh).unwrap();
    assert_eq!(
        (counts["wxid_bob"], counts["wxid_carol"], counts["wxid_me"]),
        (600, 300, 200)
    );
}

/// 视频的封面也放在视频服务器上，地址看起来像视频：取到的是普通图片时按图片保存和回答，下次从缓存中认出它是图片。
#[test]
fn a_cover_on_the_video_server_is_kept_as_a_picture() {
    let (_root, hub) = common::mock_hub("sns-video-cover");
    let cover = fake_jpeg();
    let (base, log) = serve(vec![(
        "/snsvideodownload/cover",
        "200 OK",
        vec![("Content-Type", "image/jpeg")],
        cover.clone(),
    )]);
    let url = format!("{base}/snsvideodownload/cover");
    let rt = tokio::runtime::Runtime::new().unwrap();
    for _ in 0..2 {
        let got = rt.block_on(hub.sns_fetch_media(&url, Some("99"))).unwrap();
        assert_eq!(got.content_type, "image/jpeg");
        assert_eq!(got.data.as_deref(), Some(cover.as_slice()));
        assert_eq!(std::fs::read(got.cache_path).unwrap(), cover);
    }
    assert_eq!(
        requests(&log, "/snsvideodownload/cover"),
        1,
        "the second time from the cache"
    );
}

/// 缓存中已经不是图片的文件（被截断或改坏）删掉重新下载；服务器的回答说明哪些是已删除的媒体（404），
/// 哪些是失败；报错中不写地址，地址里带着媒体的 token。
#[test]
fn media_fetches_heal_a_bad_cache_and_tell_a_deleted_medium_from_a_failure() {
    let (_root, hub) = common::mock_hub("sns-fetch-errors");
    let plain = fake_jpeg();
    let (base, log) = serve(vec![
        ("/img", "200 OK", vec![], plain.clone()),
        ("/gone", "410 Gone", vec![], Vec::new()),
        (
            "/broken",
            "500 Internal Server Error",
            vec![],
            b"oops".to_vec(),
        ),
    ]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = format!("{base}/img?token=SECRET");
    let first = rt.block_on(hub.sns_fetch_media(&url, None)).unwrap();
    let cached = first.cache_path;
    std::fs::write(&cached, b"cut short").unwrap();
    let again = rt.block_on(hub.sns_fetch_media(&url, None)).unwrap();
    assert_eq!(again.data.as_deref(), Some(plain.as_slice()));
    assert_eq!(
        std::fs::read(&cached).unwrap(),
        plain,
        "the cache is written again"
    );
    assert_eq!(requests(&log, "/img"), 2);

    let gone = rt
        .block_on(hub.sns_fetch_media(&format!("{base}/gone"), None))
        .unwrap_err();
    assert_eq!(gone.details.as_ref().unwrap()["failureKind"], "not_found");
    let broken = rt
        .block_on(hub.sns_fetch_media(&format!("{base}/broken"), None))
        .unwrap_err();
    assert_eq!(broken.message, "HTTP 500");
    assert!(broken.details.is_none(), "{:?}", broken.details);
    let empty = rt.block_on(hub.sns_fetch_media("", None)).unwrap_err();
    assert_eq!(empty.code, "invalid_arguments");

    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let refused = rt
        .block_on(hub.sns_fetch_media(&format!("http://127.0.0.1:{port}/x?token=SECRET"), None))
        .unwrap_err();
    assert!(!refused.message.contains("SECRET"), "{}", refused.message);
}

/// 页面上显示过的图片在内存中保留，再次显示时不读缓存也不下载；最多保留 120 张，最早显示的先去掉。
#[test]
fn pictures_a_page_showed_are_kept_in_memory_up_to_a_limit() {
    let (_root, hub) = common::mock_hub("sns-proxy-memory");
    let (base, log) = serve(vec![("/p", "200 OK", vec![], fake_jpeg())]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let url = |i: usize| format!("{base}/p{i:03}");
    let shown = |i: usize| match rt.block_on(hub.sns_proxy_image(&url(i), None)).unwrap() {
        SnsProxyResult::DataUrl(d) => d,
        other => panic!("unexpected {other:?}"),
    };
    let first = shown(0);
    assert!(first.starts_with("data:image/jpeg;base64,"), "{first}");
    for i in 1..=120 {
        shown(i);
    }
    // 磁盘上的缓存删掉后，只有还在内存中的图片不必重新下载
    let cache = rt
        .block_on(hub.sns_fetch_media(&url(120), None))
        .unwrap()
        .cache_path;
    let dir = cache.parent().unwrap();
    for entry in std::fs::read_dir(dir).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let before = requests(&log, "/p");
    assert_eq!(shown(120), first);
    assert_eq!(
        requests(&log, "/p"),
        before,
        "the newest is still in memory"
    );
    assert_eq!(shown(0), first);
    assert_eq!(requests(&log, "/p"), before + 1, "the oldest was let go");
}

#[test]
fn image_and_video_media_are_decrypted_and_cached() {
    let (_root, hub) = common::mock_hub("sns-media");
    let plain = fake_jpeg();
    let mut video_plain = vec![0, 0, 0, 0x18];
    video_plain.extend_from_slice(b"ftypmp42");
    video_plain.extend((0..400u32).map(|i| (i % 200) as u8));
    let (base, _log) = serve(vec![
        (
            "/img",
            "200 OK",
            vec![("x-enc", "1"), ("Content-Type", "image/jpeg")],
            encrypt(plain.clone(), "123456", None),
        ),
        (
            "/plain",
            "200 OK",
            vec![("Content-Type", "image/jpeg")],
            plain.clone(),
        ),
        (
            "/snsvideodownload/clip",
            "200 OK",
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
        assert!(img.cache_path.exists());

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
        // 刚下载的视频与缓存里的一样只在磁盘上，内容不随回答留在内存里（#1457）
        assert_eq!(vid.data, None);
        assert_eq!(std::fs::read(&vid.cache_path).unwrap(), video_plain);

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
            SnsProxyResult::VideoPath(p) => assert!(p.exists()),
            other => panic!("unexpected {other:?}"),
        }
    });
}

#[test]
fn media_the_timeline_cannot_fetch_point_at_the_route_of_sns_media() {
    let (_root, hub) = common::mock_hub("sns-with-media");
    let (base, _log) = serve(vec![]);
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

/// 取得到的媒体换成 data URL，代理地址仍是 `sns media` 的路由；实况照片的视频和封面同样处理，
/// 没有自己的密钥时用它所在的媒体的密钥。
#[test]
fn timeline_media_and_live_photos_become_data_urls_when_they_can_be_fetched() {
    use base64::Engine as _;
    let (_root, hub) = common::mock_hub("sns-with-live-media");
    let plain = fake_jpeg();
    let (base, _log) = serve(vec![
        ("/pic", "200 OK", vec![], encrypt(plain.clone(), "77", None)),
        ("/live-thumb", "200 OK", vec![], plain.clone()),
    ]);
    let mut posts = hub
        .sns_timeline_query(&SnsTimelineQuery {
            limit: 1,
            ..SnsTimelineQuery::default()
        })
        .unwrap();
    posts[0].media = vec![serde_json::from_value(json!({
        "url": format!("{base}/pic"), "thumb": "", "key": "77",
        "livePhoto": { "url": format!("{base}/live-missing"), "thumb": format!("{base}/live-thumb") }
    }))
    .unwrap()];
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posts = rt.block_on(hub.sns_enrich_timeline_media(posts));
    let media = &posts[0].media[0];
    let data = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&plain)
    );
    assert_eq!(media.url, data, "decrypted with the medium's key");
    assert_eq!(media.resolved_url.as_deref(), Some(data.as_str()));
    assert!(media
        .proxy_url
        .as_deref()
        .unwrap()
        .starts_with("/api/sns/media?url="));
    let live = media.live_photo.as_ref().unwrap();
    assert_eq!(live.thumb, data);
    assert_eq!(
        live.raw_thumb.as_deref(),
        Some(format!("{base}/live-thumb").as_str())
    );
    assert!(
        live.url.starts_with("/api/sns/media?url=") && live.url.ends_with("&key=77"),
        "the live photo goes by the medium's key: {}",
        live.url
    );
    assert_eq!(
        live.raw_url.as_deref(),
        Some(format!("{base}/live-missing").as_str())
    );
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
    let (base, _log) = serve(vec![("/emoji.enc", "200 OK", vec![], enc)]);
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

/// 用 AES-128-GCM 加密 `plain`，按评论表情常见的布局排列：密文、12 字节的 nonce、16 字节的 tag；
/// 返回加密的数据和十六进制的密钥。
fn sealed_emoji(plain: &[u8]) -> (Vec<u8>, String) {
    use aes_gcm::aead::Aead;
    use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
    let key = [3u8; 16];
    let nonce = [5u8; 12];
    let sealed = Aes128Gcm::new_from_slice(&key)
        .unwrap()
        .encrypt(&Nonce::from(nonce), plain)
        .unwrap();
    let (ct, tag) = sealed.split_at(sealed.len() - 16);
    let mut enc = ct.to_vec();
    enc.extend_from_slice(&nonce);
    enc.extend_from_slice(tag);
    (enc, key.iter().map(|b| format!("{b:02x}")).collect())
}

/// 评论表情按地址缓存，同一个地址第二次直接取缓存，不下载。加密地址上其实是没加密的图片时原样保存；
/// 普通地址上是加密的数据、又给了密钥时解密后保存；解密出的数据认不出格式时存成 `.gif`。
#[test]
fn emojis_are_cached_by_address_and_saved_as_what_they_hold() {
    let (_root, hub) = common::mock_hub("sns-emoji-kinds");
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..64u32).map(|i| (i % 13) as u8));
    let mut gif = b"GIF89a".to_vec();
    gif.extend(std::iter::repeat_n(7u8, 48));
    let (sealed, hex) = sealed_emoji(&gif);
    let (odd, _) = sealed_emoji(b"bytes that are no picture at all");
    let (base, log) = serve(vec![
        ("/plain.enc", "200 OK", vec![], png.clone()),
        ("/sealed", "200 OK", vec![], sealed),
        ("/odd", "200 OK", vec![], odd),
        ("/empty", "200 OK", vec![], Vec::new()),
    ]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let download = |url: &str, enc: Option<&str>| {
        rt.block_on(hub.sns_download_emoji(url, enc, Some(&hex)))
            .map(|saved| saved.local_path)
    };
    let extension = |p: &Path| p.extension().unwrap().to_string_lossy().into_owned();

    let plain = download("", Some(&format!("{base}/plain.enc"))).unwrap();
    assert_eq!(
        (extension(&plain), std::fs::read(&plain).unwrap()),
        ("png".into(), png)
    );
    let decrypted = download(&format!("{base}/sealed"), None).unwrap();
    assert_eq!(
        (extension(&decrypted), std::fs::read(&decrypted).unwrap()),
        ("gif".into(), gif)
    );
    let odd = download(&format!("{base}/odd"), None).unwrap();
    assert_eq!(extension(&odd), "gif");
    // 下载过的文件之外，表情的文件夹里不留下加密的数据
    let mut names: Vec<String> = names_in(plain.parent().unwrap());
    names.retain(|n| n.contains("_enc") || n.ends_with(".bin"));
    assert_eq!(names, Vec::<String>::new());

    assert_eq!(
        download(&format!("{base}/sealed"), None).unwrap(),
        decrypted
    );
    assert_eq!(
        requests(&log, "/sealed"),
        1,
        "the second time from the cache"
    );
    for missing in ["/missing", "/empty"] {
        let err = download(&format!("{base}{missing}"), None).unwrap_err();
        assert_eq!(err.message, "failed to download the emoji", "{missing}");
    }
    let err = rt
        .block_on(hub.sns_download_emoji("", Some(""), None))
        .unwrap_err();
    assert_eq!(err.code, "invalid_arguments");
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

/// Arkme JSON 中点赞和评论的人：联系人表里有的写出全部名字，没有的用动态里写的昵称，再没有就用 wxid；
/// 同一个人的同一个点赞只写一次（#1597）。
#[test]
fn arkmejson_names_everyone_who_liked_commented_or_was_replied_to() {
    use weflow_native::fixture::{ContactSpec, SnsPostSpec, T0};
    const COMMENTS: &str = "<comment_user_list>\
        <user_comment><comment_id>1</comment_id><username>wxid_carol</username><nickname>C in post</nickname><content>hi</content><ref_comment_id>0</ref_comment_id></user_comment>\
        <user_comment><comment_id>2</comment_id><username>wxid_bob</username><nickname></nickname><content>re</content><ref_comment_id>1</ref_comment_id><ref_username>wxid_carol</ref_username></user_comment>\
        <user_comment><comment_id>3</comment_id><username>wxid_stranger</username><nickname></nickname><content>who</content><ref_comment_id>9</ref_comment_id><ref_username>wxid_gone</ref_username><refNickname>Gone</refNickname></user_comment>\
        <user_comment><comment_id>4</comment_id><nickname>No id</nickname><content>anon</content></user_comment>\
        </comment_user_list>";
    let (root, hub, _f) = common::custom_hub("sns-arkme-names", |f| {
        f.session_db(&[]);
        f.contact_db(
            &[
                ContactSpec {
                    remark: "Bobby",
                    alias: "bob_wechat",
                    ..ContactSpec::new("wxid_bob", 1, "Bob")
                },
                ContactSpec {
                    alias: "carol_wechat",
                    ..ContactSpec::new("wxid_carol", 1, "Carol")
                },
            ],
            &[],
        );
        f.sns_db(&[SnsPostSpec {
            tid: 2003,
            user: "wxid_stranger",
            create_time: T0 + 500,
            desc: "names",
            kind: 1,
            media: 0,
            likes: &[
                ("wxid_bob", ""),
                ("wxid_bob", ""),
                ("wxid_carol", "C in post"),
                ("wxid_stranger", ""),
                ("", "No id"),
            ],
            extra: COMMENTS,
        }]);
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let file = rt
        .block_on(hub.sns_export_timeline(&SnsExportOptions {
            output_dir: root.join("out"),
            format: "arkmejson".into(),
            ..Default::default()
        }))
        .unwrap()
        .file_path;
    let ark: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    // 比较写出的文字：字段的先后也算
    let lines = |key: &str| -> Vec<String> {
        let list = ark["posts"][0][key].as_array().unwrap();
        list.iter().map(Value::to_string).collect()
    };
    assert_eq!(
        ark["posts"][0]["author"].to_string(),
        r#"{"username":"wxid_stranger","wxid":"wxid_stranger","displayName":"wxid_stranger"}"#
    );
    assert_eq!(
        lines("likesDetail"),
        [
            r#"{"nickname":"Bobby","username":"wxid_bob","wxid":"wxid_bob","alias":"bob_wechat","wechatId":"bob_wechat","remark":"Bobby","nickName":"Bob","displayName":"Bobby","source":"xml"}"#,
            r#"{"nickname":"C in post","username":"wxid_carol","wxid":"wxid_carol","alias":"carol_wechat","wechatId":"carol_wechat","nickName":"Carol","displayName":"Carol","source":"xml"}"#,
            r#"{"nickname":"wxid_stranger","username":"wxid_stranger","wxid":"wxid_stranger","displayName":"wxid_stranger","source":"xml"}"#,
            r#"{"nickname":"No id","displayName":"No id","source":"xml"}"#,
        ]
    );
    assert_eq!(
        lines("commentsDetail"),
        [
            r#"{"id":"1","nickname":"C in post","username":"wxid_carol","wxid":"wxid_carol","alias":"carol_wechat","wechatId":"carol_wechat","nickName":"Carol","displayName":"Carol","content":"hi","refCommentId":"","source":"xml"}"#,
            r#"{"id":"2","nickname":"Bobby","username":"wxid_bob","wxid":"wxid_bob","alias":"bob_wechat","wechatId":"bob_wechat","remark":"Bobby","nickName":"Bob","displayName":"Bobby","content":"re","refCommentId":"1","refNickname":"C in post","refUsername":"wxid_carol","refWxid":"wxid_carol","refAlias":"carol_wechat","refWechatId":"carol_wechat","refNickName":"Carol","refDisplayName":"Carol","source":"xml"}"#,
            r#"{"id":"3","nickname":"wxid_stranger","username":"wxid_stranger","wxid":"wxid_stranger","displayName":"wxid_stranger","content":"who","refCommentId":"9","refNickname":"Gone","refUsername":"wxid_gone","refWxid":"wxid_gone","refDisplayName":"wxid_gone","source":"xml"}"#,
            r#"{"id":"4","nickname":"No id","displayName":"No id","content":"anon","refCommentId":"","source":"xml"}"#,
        ]
    );
}

/// 没有 `comment_id` 的评论在 Arkme JSON 的 `commentsDetail` 里只出现一次，每次读取得到的 ID 相同（#1454）。
#[test]
fn comments_without_an_id_are_exported_once_with_the_same_id() {
    use weflow_native::fixture::{ContactSpec, SessionSpec, SnsPostSpec, T0};
    const COMMENTS: &str = "<comment_user_list>        <user_comment><username>wxid_carol</username><nickname>Carol</nickname><content>first</content></user_comment>        <user_comment><username>wxid_bob</username><nickname>Bob</nickname><content>second</content></user_comment>        </comment_user_list>";
    let (root, hub, _f) = common::custom_hub("sns-comment-no-id", |f| {
        f.session_db(&[SessionSpec {
            username: "wxid_bob",
            last_timestamp: T0,
            last_msg_type: 1,
            ..Default::default()
        }]);
        f.contact_db(&[ContactSpec::new("wxid_bob", 1, "Bob")], &[]);
        f.sns_db(&[SnsPostSpec {
            tid: 2002,
            user: "wxid_bob",
            create_time: T0 + 500,
            desc: "no ids",
            kind: 1,
            media: 0,
            likes: &[],
            extra: COMMENTS,
        }]);
    });
    let query = SnsTimelineQuery {
        limit: 10,
        ..SnsTimelineQuery::default()
    };
    let ids = || -> Vec<String> {
        let posts = hub.sns_timeline_query(&query).unwrap();
        posts[0].comments.iter().map(|c| c.id.clone()).collect()
    };
    let first = ids();
    assert_eq!(first.len(), 2);
    assert_eq!(first, ids());

    let rt = tokio::runtime::Runtime::new().unwrap();
    let opts = SnsExportOptions {
        output_dir: root.join("out"),
        format: "arkmejson".into(),
        ..Default::default()
    };
    let file = rt
        .block_on(hub.sns_export_timeline(&opts))
        .unwrap()
        .file_path;
    let ark: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let detail = ark["posts"][0]["commentsDetail"].as_array().unwrap();
    let contents: Vec<&str> = detail
        .iter()
        .map(|c| c["content"].as_str().unwrap())
        .collect();
    assert_eq!(contents, ["first", "second"], "{detail:?}");
    assert!(detail.iter().all(|c| c["source"] == "xml"), "{detail:?}");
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
    let (base, _log) = serve(vec![("/avatar", "200 OK", vec![], png)]);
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
    let (base, _log) = serve(vec![
        ("/pic", "200 OK", vec![], png),
        ("/anim", "200 OK", vec![], gif),
        ("/photo", "200 OK", vec![], jpeg),
        ("/snsvideodownload/clip", "200 OK", vec![], video),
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

    // 导出到另一个文件夹时，已经下载过的视频从 WeFlow 的缓存复制过去
    let elsewhere = root.join("elsewhere");
    let copied = rt
        .block_on(hub.sns_export_timeline(&SnsExportOptions {
            output_dir: elsewhere.clone(),
            ..opts
        }))
        .unwrap();
    assert_eq!(copied.media_count, 4);
    assert_eq!(
        std::fs::read(elsewhere.join("media/9201_3.mp4")).unwrap(),
        std::fs::read(out.join("media/9201_3.mp4")).unwrap()
    );
}

/// 实况照片的视频与它的照片一起保存，文件名带 `_live`；Arkme JSON 写出它的地址和保存的文件。
/// 下载不到的媒体只是没有本地文件，导出照常完成。
#[test]
fn live_photos_are_saved_beside_their_pictures_and_missing_media_left_out() {
    let mut video = vec![0, 0, 0, 0x18];
    video.extend_from_slice(b"ftypmp42");
    video.extend((0..400u32).map(|i| (i % 200) as u8));
    let (base, _log) = serve(vec![
        ("/pic", "200 OK", vec![], fake_jpeg()),
        ("/snsvideodownload/live", "200 OK", vec![], video.clone()),
    ]);
    // 动态里媒体的地址会改成 https，大写的协议名保持原样，请求才能到本地的 http 服务器
    let base = base.replacen("http", "HTTP", 1);
    let media = format!(
        "<media><url>{base}/pic</url><livePhoto><url>{base}/snsvideodownload/live</url></livePhoto></media>\
         <media><url>{base}/gone</url></media>"
    );
    let (root, hub, _f) = moments_hub("sns-export-live", &[bob_post(9301, &media)], &[]);
    let out = root.join("out");
    let opts = SnsExportOptions {
        export_media: true,
        ..export_options(&out, "arkmejson")
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let res = rt.block_on(hub.sns_export_timeline(&opts)).unwrap();
    assert_eq!((res.post_count, res.media_count), (1, 2));
    let exported: Value =
        serde_json::from_str(&std::fs::read_to_string(&res.file_path).unwrap()).unwrap();
    let media = exported["posts"][0]["media"].as_array().unwrap();
    assert_eq!(media[0]["localPath"], "media/9301_0.jpg");
    assert_eq!(media[0]["livePhoto"]["localPath"], "media/9301_0_live.mp4");
    assert!(media[0]["livePhoto"]["url"]
        .as_str()
        .unwrap()
        .ends_with("/snsvideodownload/live"));
    assert_eq!(media[1].get("localPath"), None, "{}", media[1]);
    assert_eq!(
        names_in(&out.join("media")),
        ["9301_0.jpg", "9301_0_live.mp4"]
    );
    assert_eq!(
        std::fs::read(out.join("media/9301_0_live.mp4")).unwrap(),
        video
    );
}

/// 写进同一个文件夹的第二次 HTML 导出用上次保存的头像，不下载；下载不到的头像页面上不显示，导出照常完成。
/// 没有动态符合条件时什么也不写。
#[test]
fn an_html_export_reuses_the_avatars_saved_beside_it() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend((0..300u32).map(|i| (i % 251) as u8));
    let (base, log) = serve(vec![("/avatar", "200 OK", vec![], png)]);
    let (good, gone) = (format!("{base}/avatar"), format!("{base}/no-avatar"));
    let contacts = [
        weflow_native::fixture::ContactSpec {
            avatar: &good,
            ..weflow_native::fixture::ContactSpec::new("wxid_bob", 1, "Bob")
        },
        weflow_native::fixture::ContactSpec {
            avatar: &gone,
            ..weflow_native::fixture::ContactSpec::new("wxid_carol", 1, "Carol")
        },
    ];
    let carol = weflow_native::fixture::SnsPostSpec {
        user: "wxid_carol",
        ..bob_post(9402, "")
    };
    let (root, hub, _f) = moments_hub(
        "sns-export-avatars",
        &[bob_post(9401, ""), carol],
        &contacts,
    );
    let out = root.join("out");
    let rt = tokio::runtime::Runtime::new().unwrap();
    for _ in 0..2 {
        let res = rt
            .block_on(hub.sns_export_timeline(&export_options(&out, "html")))
            .unwrap();
        assert_eq!(res.post_count, 2);
        let media = names_in(&out.join("media"));
        assert!(
            matches!(media.as_slice(), [one] if one.starts_with("avatar_")),
            "only Bob's avatar: {media:?}"
        );
    }
    assert_eq!(requests(&log, "/avatar"), 1, "the second export found it");

    let none = rt
        .block_on(hub.sns_export_timeline(&SnsExportOptions {
            keyword: Some("nothing says this".into()),
            ..export_options(&root.join("empty"), "json")
        }))
        .unwrap();
    assert_eq!((none.post_count, none.media_count), (0, 0));
    assert_eq!(none.file_path, std::path::PathBuf::new());
    assert_eq!(names_in(&root.join("empty")), Vec::<String>::new());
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

/// 微信 V1 格式的 `.dat`：开头的 256 字节用固定的密钥做 AES-128-ECB，最后 100 字节与 `xor` 异或。
fn v1_dat(plain: &[u8], xor: u8) -> Vec<u8> {
    use aes::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyInit};
    let (aes_len, xor_len) = (256, 100);
    let mut head = plain[..aes_len].to_vec();
    head.resize(aes_len + 16, 0);
    let sealed = ecb::Encryptor::<aes::Aes128>::new_from_slice(b"cfcd208495d565ef")
        .unwrap()
        .encrypt_padded::<Pkcs7>(&mut head, aes_len)
        .unwrap()
        .to_vec();
    let mut out = vec![0x07, 0x08, 0x56, 0x31, 0x08, 0x07];
    out.extend_from_slice(&i32::try_from(aes_len).unwrap().to_le_bytes());
    out.extend_from_slice(&i32::try_from(xor_len).unwrap().to_le_bytes());
    out.push(1);
    out.extend(sealed);
    out.extend_from_slice(&plain[aes_len..plain.len() - xor_len]);
    out.extend(plain[plain.len() - xor_len..].iter().map(|b| b ^ xor));
    out
}

/// `sns download-image`：下载到的是 `.dat` 数据时用配置的图片密钥解密，写进给出的文件（没有的文件夹先建好）；
/// 不给文件时以 data URL 回答；服务器回答错误或连不上时报错。
#[test]
fn a_downloaded_image_is_decrypted_with_the_image_keys() {
    use weflow_core::contract::SnsImageDownload;
    let (root, hub) = common::mock_hub_with("sns-download-image", |p| {
        p.image_xor_key = Some(0x37);
    });
    let jpeg = fake_jpeg();
    let (base, _log) = serve(vec![
        ("/dat", "200 OK", vec![], v1_dat(&jpeg, 0x37)),
        ("/plain", "200 OK", vec![], jpeg.clone()),
    ]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let out = root.join("saved/picture.jpg");
    match rt
        .block_on(hub.sns_download_image(&format!("{base}/dat"), Some(&out)))
        .unwrap()
    {
        SnsImageDownload::Saved(saved) => {
            assert_eq!((saved.ext.as_str(), saved.size), (".jpg", jpeg.len()));
            assert_eq!(saved.out, out);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(std::fs::read(&out).unwrap(), jpeg);
    match rt
        .block_on(hub.sns_download_image(&format!("{base}/plain"), None))
        .unwrap()
    {
        SnsImageDownload::Inline(inline) => {
            assert!(
                inline.data.starts_with("data:image/jpg;base64,"),
                "{}",
                inline.data
            );
            assert_eq!(inline.size, jpeg.len());
        }
        other => panic!("unexpected {other:?}"),
    }
    let missing = rt
        .block_on(hub.sns_download_image(&format!("{base}/missing"), None))
        .unwrap_err();
    assert!(missing.message.contains("404"), "{}", missing.message);
    let closed = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let refused = rt
        .block_on(hub.sns_download_image(&format!("http://127.0.0.1:{port}/x"), None))
        .unwrap_err();
    assert!(
        refused.message.starts_with("failed to download image"),
        "{}",
        refused.message
    );
}

#[test]
fn debug_resource_reports_status_and_decryption_headers() {
    let (_root, hub) = common::mock_hub("sns-debug");
    let (base, _log) = serve(vec![(
        "/res",
        "200 OK",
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
