//! 媒体：图片和语音作为文件返回，视频按请求的范围分段发送，朋友圈的媒体。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::common::{
    account_home, account_home_with, form_parts, percent, run_cli, start, temp_root, TOKEN,
};

#[test]
fn media_come_back_as_files_from_the_process() {
    use weflow_native::fixture::{VoiceSpec, DAY, T0};
    let root = temp_root("media");
    // 代替真正 JPEG 的数据：SOI、若干字节、EOI（没有结尾标记时会被当成截短的图片）
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    jpeg.extend((0..3000u32).map(|i| (i as u8).wrapping_mul(7) | 1));
    jpeg.extend([0xFF, 0xD9]);
    let voice_at = T0 + 500;
    let mut img_dir = PathBuf::new();
    let home = account_home_with(&root, |f| {
        // `wxid_bob` 的消息 3 的图片（旧格式的 `.dat`：整个文件做了异或），以及一段真正的 SILK 语音
        let img = f
            .account_dir
            .join("msg/attach")
            .join(weflow_core::image::session_dir_for_storage("wxid_bob"))
            .join(weflow_core::image::year_month_from_create_time(Some(
                T0 + DAY,
            )))
            .join("Img");
        std::fs::create_dir_all(&img).unwrap();
        std::fs::write(
            img.join("aabbccddeeff00112233445566778899.dat"),
            jpeg.iter().map(|b| b ^ 0x5a).collect::<Vec<u8>>(),
        )
        .unwrap();
        img_dir = img;
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: voice_at,
                local_id: 6,
                svr_id: 9_000_000_000_001,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
    });
    let (exit, _, stderr) = run_cli(&home, &["config", "set", "image_xor_key", "90"]);
    assert_eq!(exit, 0, "{stderr}");
    let server = start(
        &home,
        &["--api-token", TOKEN, "--max-media", "1", "--max-reads", "1"],
    );
    let auth = format!("Bearer {TOKEN}");

    // 图片：回答它的字节，与子进程写出的相同，带着可以换来 304 的 ETag
    let query = format!("session-id=wxid_bob&local-id=3&create-time={}", T0 + DAY);
    let r = server.call("GET", &format!("/api/chat/image-data?{query}"), "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(r.bytes, jpeg);
    assert!(r.headers["cache-control"].contains("max-age"));
    // 先是排队等待解码名额的时间，然后是解码
    let timing = &r.headers["server-timing"];
    assert!(
        timing.starts_with("wait;") && timing.contains(", cmd;desc=\"in process\";"),
        "{timing}"
    );
    let etag = r.headers["etag"].clone();
    let child = server.call(
        "POST",
        "/chat/image-data?return=file",
        &format!(
            r#"{{"session-id": "wxid_bob", "local-id": "3", "create-time": {}}}"#,
            T0 + DAY
        ),
    );
    assert_eq!(child.status, 200, "{}", child.body);
    assert_eq!(form_parts(&child)[1].1, jpeg);
    let again = server.request(
        "GET",
        &format!("/api/chat/image-data?{query}"),
        &[("Authorization", &auth), ("If-None-Match", &etag)],
        "",
    );
    assert_eq!(again.status, 304);
    assert!(again.bytes.is_empty());
    assert_eq!(again.headers["etag"], etag);
    let other = server.request(
        "GET",
        &format!("/api/chat/image-data?{query}"),
        &[("Authorization", &auth), ("If-None-Match", "\"0\"")],
        "",
    );
    assert_eq!(other.status, 200);
    // 即使客户端接受压缩的回答，也原样发送文件：图片本来就是压缩过的
    let plain = server.request(
        "GET",
        &format!("/api/chat/image-data?{query}"),
        &[("Authorization", &auth), ("Accept-Encoding", "gzip, br")],
        "",
    );
    assert_eq!(plain.headers.get("content-encoding"), None);
    assert_eq!(plain.bytes, jpeg);

    // 像播放器或断点续传那样请求一部分：回答 206；超出结尾时回答 416；
    // 文件在那之后变过（`If-Range` 不符）时回答整个文件
    let part = |range: &str, if_range: &str| {
        let mut headers = vec![
            ("Authorization", auth.as_str()),
            ("Range", range),
            ("Accept-Encoding", "gzip"),
        ];
        if !if_range.is_empty() {
            headers.push(("If-Range", if_range));
        }
        server.request(
            "GET",
            &format!("/api/chat/image-data?{query}"),
            &headers,
            "",
        )
    };
    let len = jpeg.len();
    let r = part("bytes=0-9", "");
    assert_eq!(r.status, 206);
    assert_eq!(r.bytes, jpeg[..10]);
    assert_eq!(r.headers["content-range"], format!("bytes 0-9/{len}"));
    assert_eq!(r.headers["accept-ranges"], "bytes");
    assert_eq!(r.headers.get("content-encoding"), None);
    let r = part("bytes=-4", &etag);
    assert_eq!((r.status, r.bytes.as_slice()), (206, &jpeg[len - 4..]));
    let r = part("bytes=0-9", "\"0\"");
    assert_eq!((r.status, r.bytes.len()), (200, len));
    let r = part(&format!("bytes={len}-"), "");
    assert_eq!(r.status, 416);
    assert_eq!(r.headers["content-range"], format!("bytes */{len}"));

    // 列表用的缩略图：有微信自己的 `_t.dat` 时用它，否则用图片本身
    let thumb = format!("/api/chat/image-data?{query}&variant=thumb");
    assert_eq!(server.call("GET", &thumb, "").bytes, jpeg);
    let small: Vec<u8> = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 0xFF, 0xD9].to_vec();
    std::fs::write(
        img_dir.join("aabbccddeeff00112233445566778899_t.dat"),
        small.iter().map(|b| b ^ 0x5a).collect::<Vec<u8>>(),
    )
    .unwrap();
    let r = server.call("GET", &thumb, "");
    assert_eq!(
        (r.status, r.headers["content-type"].as_str()),
        (200, "image/jpeg")
    );
    assert_eq!(r.bytes, small);
    let child = server.call(
        "POST",
        "/chat/image-data?return=file",
        &format!(
            r#"{{"session-id": "wxid_bob", "local-id": "3", "create-time": {}, "variant": "thumb"}}"#,
            T0 + DAY
        ),
    );
    assert_eq!(form_parts(&child)[1].1, small);
    // 不带 `variant` 时仍是图片本身
    assert_eq!(
        server
            .call("GET", &format!("/api/chat/image-data?{query}"), "")
            .bytes,
        jpeg
    );

    // 微信为这张图片保存的文件（#194）：缩略图和普通图都在，原图还没有
    let info = format!("/api/chat/image-info?{query}");
    let r = server.call("GET", &info, "");
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json()["data"].clone();
    assert_eq!(
        (v["thumb"].clone(), v["normal"].clone(), v["hd"].clone()),
        (json!(true), json!(true), json!(false))
    );
    assert_eq!(
        server.call("GET", &info, "").body,
        server
            .call("GET", &format!("/chat/image-info?{query}"), "")
            .body
    );
    let hd_url = format!("/api/chat/image-data?{query}&variant=hd");
    assert_eq!(server.call("GET", &hd_url, "").status, 404);
    let normal_url = format!("/api/chat/image-data?{query}&variant=normal");
    assert_eq!(server.call("GET", &normal_url, "").bytes, jpeg);
    // 微信下载了原图之后：`hd` 是原图，`normal` 仍是之前打开的普通图
    let mut original = vec![0xFF, 0xD8, 0xFF, 0xE0];
    original.extend((0..6000u32).map(|i| (i as u8).wrapping_mul(13) | 1));
    original.extend([0xFF, 0xD9]);
    std::fs::write(
        img_dir.join("aabbccddeeff00112233445566778899_h.dat"),
        original.iter().map(|b| b ^ 0x5a).collect::<Vec<u8>>(),
    )
    .unwrap();
    assert_eq!(server.call("GET", &info, "").json()["data"]["hd"], true);
    let r = server.call("GET", &hd_url, "");
    assert_eq!((r.status, r.bytes == original), (200, true));
    assert_eq!(server.call("GET", &normal_url, "").bytes, jpeg);
    // 一次只能请求图片的一个文件（`variant` 只能给一次）
    assert_eq!(
        server
            .call("GET", &format!("{normal_url}&variant=thumb"), "")
            .status,
        400
    );
    std::fs::remove_file(img_dir.join("aabbccddeeff00112233445566778899_h.dat")).unwrap();

    // 一屏的图片同时请求、每次只解码一张：它们排队等待，不回答 429，也不占其他读取的名额
    let statuses: Vec<u16> = std::thread::scope(|s| {
        let all: Vec<_> = (0..20)
            .map(|_| s.spawn(|| server.call("GET", &format!("/api/chat/image-data?{query}"), "")))
            .collect();
        assert_eq!(server.call("GET", "/api/chat/sessions", "").status, 200);
        all.into_iter().map(|h| h.join().unwrap().status).collect()
    });
    assert!(statuses.iter().all(|&s| s == 200), "{statuses:?}");
    // `/api/` 的读取也排队（这里每次只执行一个）；子进程路由则立即回答 429
    let at_once = |target: &str, n: usize| -> Vec<u16> {
        std::thread::scope(|s| {
            let all: Vec<_> = (0..n)
                .map(|_| s.spawn(|| server.call("GET", target, "").status))
                .collect();
            all.into_iter().map(|h| h.join().unwrap()).collect()
        })
    };
    let statuses = at_once("/api/chat/sessions?limit=1", 12);
    assert!(statuses.iter().all(|&s| s == 200), "{statuses:?}");
    let statuses = at_once("/chat/sessions?limit=1", 8);
    assert!(statuses.contains(&429), "{statuses:?}");

    // 语音解码成 WAV：与子进程以 base64 打印的相同
    let query = format!(
        "session-id=wxid_bob&local-id=6&create-time={voice_at}&server-id=9000000000001&sender=wxid_bob"
    );
    let r = server.call("GET", &format!("/api/chat/voice-data?{query}"), "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.headers["content-type"], "audio/wav");
    assert_eq!(&r.bytes[..4], b"RIFF");
    let wav = server.request(
        "GET",
        &format!("/api/chat/voice-data?{query}"),
        &[("Authorization", &auth), ("Accept-Encoding", "gzip")],
        "",
    );
    assert_eq!(wav.headers.get("content-encoding"), None);
    assert_eq!(wav.bytes, r.bytes);
    let child = server.call(
        "POST",
        "/chat/voice-data",
        &format!(
            r#"{{"session-id": "wxid_bob", "local-id": "6", "create-time": {voice_at}, "server-id": "9000000000001", "sender": "wxid_bob"}}"#
        ),
    );
    assert_eq!(child.status, 200, "{}", child.body);
    let printed = child.json()["data"]
        .as_object()
        .unwrap()
        .values()
        .find_map(|v| v.as_str().filter(|s| s.len() > 100).map(String::from))
        .expect("the WAV in base64");
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(printed)
            .unwrap(),
        r.bytes
    );

    // 失败的回答是命令的 `--json` 文档，与子进程的相同
    let failed = |api: &str, child_body: &str| {
        let own = server.call("GET", api, "");
        let child = server.call("POST", &api["/api".len()..], child_body);
        assert_ne!(own.status, 200, "{api}");
        assert_eq!(
            (own.status, own.json()["error"]["code"].clone()),
            (child.status, child.json()["error"]["code"].clone()),
            "{api}: {} / {}",
            own.body,
            child.body
        );
    };
    // 文字消息没有图片
    failed(
        "/api/chat/image-data?session-id=wxid_bob&local-id=1",
        r#"{"session-id": "wxid_bob", "local-id": "1", "out": "unused.jpg"}"#,
    );
    failed(
        "/api/chat/voice-data?session-id=wxid_bob&local-id=99",
        r#"{"session-id": "wxid_bob", "local-id": "99"}"#,
    );
    // 解析不了的命令行由服务进程里的 clap 报错（#432），什么也不写出（没有名为 `-` 的文件）
    let r = server.call("GET", "/api/chat/image-data?session-id=wxid_bob", "");
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(r.json()["error"]["code"], "invalid_arguments");
    assert!(!Path::new("-").exists());
    // 给了两次的值被拒绝，不交给下一个参数：不会读成会话 `wxid_bob` 的消息 6
    for (method, route) in [
        ("GET", "/api/chat/voice-data"),
        ("POST", "/chat/voice-data"),
    ] {
        let r = server.call(
            method,
            &format!("{route}?session-id=wxid_bob&session-id=6"),
            "",
        );
        assert_eq!(r.status, 400, "{route}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arguments", "{route}");
        assert!(r.body.contains("session-id"), "{route}: {}", r.body);
    }
    assert!(!Path::new("-").exists());

    // 只接受 GET，回答就是文件本身，不接受 `out`
    let r = server.call("POST", &format!("/api/chat/image-data?{query}"), "");
    assert_eq!(r.status, 405);
    assert_eq!(r.headers["allow"], "GET");
    let r = server.call(
        "GET",
        "/api/chat/image-data?session-id=wxid_bob&local-id=3&out=x.jpg",
        "",
    );
    assert_eq!(r.status, 400, "{}", r.body);
}

/// 视频按请求的范围分段发送：整个视频、几段范围、`If-None-Match` 和 `If-Range`，缩略图和封面，
/// 经子进程写出的文件，以及不在本机或不是视频的消息。
#[test]
fn videos_are_sent_in_the_parts_asked_for() {
    use weflow_native::fixture::{MsgSpec, DAY, T0};
    let root = temp_root("video");
    let md5 = "0123456789abcdef0123456789abcdef";
    let at = T0 + 4 * DAY + 60;
    // 比一次读取的块大，范围会跨过块的边界
    let video: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let (cover, thumb) = (b"\xFF\xD8\xFFcover".to_vec(), b"\xFF\xD8\xFFthumb".to_vec());
    let mut folder = PathBuf::new();
    let home = account_home_with(&root, |f| {
        let xml = |md5: &str| {
            format!("<msg><videomsg md5=\"{md5}\" length=\"700000\" playlength=\"3\" /></msg>")
        };
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(4, "wxid_me", T0 + 3 * DAY, "later"),
                    MsgSpec::text(5, "wxid_bob", T0 + 4 * DAY, "see you"),
                    MsgSpec::text(7, "wxid_bob", at, &xml(md5)).of_type(43),
                    // 微信还没有下载这一个
                    MsgSpec::text(
                        8,
                        "wxid_bob",
                        at + 60,
                        &xml("ffffffffffffffffffffffffffffffff"),
                    )
                    .of_type(43),
                ],
            )],
        );
        folder = f
            .account_dir
            .join("msg/video")
            .join(weflow_core::image::year_month_from_create_time(Some(at)));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{md5}.mp4")), &video).unwrap();
        std::fs::write(folder.join(format!("{md5}.jpg")), &cover).unwrap();
        std::fs::write(folder.join(format!("{md5}_thumb.jpg")), &thumb).unwrap();
    });
    let server = start(&home, &["--api-token", TOKEN]);
    let auth = format!("Bearer {TOKEN}");
    let query = format!("session-id=wxid_bob&local-id=7&create-time={at}");
    let get = |extra: &[(&str, &str)], q: &str| {
        let mut headers = vec![("Authorization", auth.as_str())];
        headers.extend_from_slice(extra);
        server.request("GET", &format!("/api/chat/video-data?{q}"), &headers, "")
    };

    // 先请求整个视频，再像播放器边播放边拖动时那样请求其中的几段
    let r = get(&[], &query);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.headers["content-type"], "video/mp4");
    assert_eq!(r.headers["content-length"], video.len().to_string());
    assert_eq!(r.headers["accept-ranges"], "bytes");
    assert_eq!(r.bytes, video);
    let etag = r.headers["etag"].clone();
    let len = video.len();
    for (range, first, last) in [
        ("bytes=0-1", 0, 1),
        ("bytes=200000-600000", 200_000, 600_000),
        ("bytes=650000-", 650_000, len - 1),
        ("bytes=-10", len - 10, len - 1),
    ] {
        let r = get(&[("Range", range)], &query);
        assert_eq!(r.status, 206, "{range}");
        assert_eq!(
            r.headers["content-range"],
            format!("bytes {first}-{last}/{len}")
        );
        assert_eq!(r.headers["content-length"], (last + 1 - first).to_string());
        assert_eq!(r.bytes, video[first..=last], "{range}");
    }
    assert_eq!(
        get(&[("Range", &format!("bytes={len}-"))], &query).status,
        416
    );
    assert_eq!(get(&[("If-None-Match", &etag)], &query).status, 304);
    // 文件变了就是另一个文件：`If-Range` 不再相符，回答整个文件
    let r = get(&[("Range", "bytes=0-1"), ("If-Range", &etag)], &query);
    assert_eq!(r.status, 206);
    std::fs::write(folder.join(format!("{md5}.mp4")), &video[..1000]).unwrap();
    let r = get(&[("Range", "bytes=0-1"), ("If-Range", &etag)], &query);
    assert_eq!((r.status, r.bytes.len()), (200, 1000));
    std::fs::write(folder.join(format!("{md5}.mp4")), &video).unwrap();

    // 有缩略图时给缩略图，否则给封面
    let r = get(&[], &format!("{query}&thumb=true"));
    assert_eq!(
        (r.status, r.headers["content-type"].as_str()),
        (200, "image/jpeg")
    );
    assert_eq!(r.bytes, thumb);
    std::fs::remove_file(folder.join(format!("{md5}_thumb.jpg"))).unwrap();
    assert_eq!(get(&[], &format!("{query}&thumb=true")).bytes, cover);

    // 经子进程：视频写进文件
    let child = server.call(
        "POST",
        "/chat/video-data?return=file",
        &format!(r#"{{"session-id": "wxid_bob", "local-id": "7", "create-time": {at}}}"#),
    );
    assert_eq!(child.status, 200, "{}", child.body);
    let parts = form_parts(&child);
    assert_eq!(parts[1].1, video);
    let result: Value = serde_json::from_slice(&parts[0].1).unwrap();
    assert_eq!(result["success"], true, "{result}");

    // 不在这台电脑上：404；不是视频：400
    let r = get(
        &[],
        &format!("session-id=wxid_bob&local-id=8&create-time={}", at + 60),
    );
    assert_eq!(r.status, 404, "{}", r.body);
    assert_eq!(r.json()["error"]["details"]["failureKind"], "not_found");
    let r = get(
        &[],
        &format!(
            "session-id=wxid_bob&local-id=5&create-time={}",
            T0 + 4 * DAY
        ),
    );
    assert_eq!(r.status, 400, "{}", r.body);
}

#[test]
fn moments_media_come_from_the_cache_and_only_from_wechat() {
    use md5::{Digest, Md5};
    // `sns media` 下载过的文件保存在缓存里，以地址的 md5 命名：路由从那里读取，不联网（#202）
    let root = temp_root("sns-media");
    let home = account_home(&root);
    let (exit, listed, _) = run_cli(&home, &["--json", "cache", "list"]);
    assert_eq!(exit, 0);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let folder = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["part"] == "sns")
        .and_then(|part| part["paths"][0].as_str())
        .map(PathBuf::from)
        .expect("the Moments cache folder");
    std::fs::create_dir_all(&folder).unwrap();
    let cached = |url: &str, ext: &str, bytes: &[u8]| {
        let name = weflow_native::db::hex(&Md5::digest(url.as_bytes())) + ext;
        std::fs::write(folder.join(name), bytes).unwrap();
    };
    let image_url = "https://shmmsns.qpic.cn/mmsns/abc/0?token=T&idx=1";
    let image = b"\xFF\xD8\xFF\xE0moments".to_vec();
    cached(image_url, ".jpg", &image);
    let video_url = "https://szzjwxsns.video.qq.com/102/20202/snsvideodownload?m=x&token=T&idx=1";
    let video: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    cached(video_url, ".mp4", &video);

    // `sns media` 把在缓存中找到的视频复制到 `--out`，带不带 `--out` 都给出它的大小
    let saved = root.join("saved").join("video.mp4");
    let (exit, stdout, stderr) = run_cli(
        &home,
        &[
            "--json",
            "sns",
            "media",
            video_url,
            "--out",
            saved.to_str().unwrap(),
        ],
    );
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let fetched: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(fetched["data"]["bytes"], video.len(), "{fetched}");
    assert_eq!(std::fs::read(&saved).unwrap(), video);
    let (exit, stdout, _) = run_cli(&home, &["--json", "sns", "media", video_url]);
    assert_eq!(exit, 0, "{stdout}");
    let fetched: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(fetched["data"]["bytes"], video.len(), "{fetched}");
    assert_eq!(fetched["data"]["out"], Value::Null, "{fetched}");

    let server = start(&home, &["--api-token", TOKEN]);

    // `return=file` 发回缓存中的这个视频
    let body = json!({ "url": video_url });
    let r = server.call("POST", "/sns/media?return=file", &body.to_string());
    assert_eq!(r.status, 200, "{}", r.body);
    let parts = form_parts(&r);
    assert_eq!(parts[1].1, video);
    let auth = format!("Bearer {TOKEN}");
    let get = |url: &str, extra: &[(&str, &str)]| {
        let mut headers = vec![("Authorization", auth.as_str())];
        headers.extend_from_slice(extra);
        let q = format!("url={}&key=123", percent(url));
        server.request("GET", &format!("/api/sns/media?{q}"), &headers, "")
    };

    let r = get(image_url, &[]);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.headers["content-type"], "image/jpeg");
    assert_eq!(r.bytes, image);
    assert_eq!(
        get(image_url, &[("If-None-Match", &r.headers["etag"])]).status,
        304
    );
    // 视频从它的文件发送，按播放器请求的范围分段
    let r = get(video_url, &[("Range", "bytes=1000-1999")]);
    assert_eq!(r.status, 206, "{}", r.body);
    assert_eq!(r.headers["content-type"], "video/mp4");
    assert_eq!(
        r.headers["content-range"],
        format!("bytes 1000-1999/{}", video.len())
    );
    assert_eq!(r.bytes, video[1000..2000]);

    // 只接受微信媒体服务器的 https 地址：路由不会去取给它的任意地址
    for url in [
        "http://shmmsns.qpic.cn/mmsns/abc/0",
        "https://127.0.0.1/secret",
        "https://qpic.cn.example.com/a",
        "file:///etc/hosts",
    ] {
        let r = get(url, &[]);
        assert_eq!(r.status, 400, "{url}: {}", r.body);
        assert_eq!(r.json()["error"]["code"], "invalid_arguments", "{url}");
    }
    // 与每个 `/api/` 路由一样需要令牌
    assert_eq!(
        server
            .request(
                "GET",
                "/api/sns/media?url=https%3A%2F%2Fa.qpic.cn%2Fx",
                &[],
                ""
            )
            .status,
        401
    );
}

/// 用户名结尾像文件夹后缀（`name_1998`）的会话，它的图片先在整个用户名的 md5 下找，
/// 再在去掉后缀的名字的 md5 下找，即桌面版查找的位置（#657）：服务自己的读取和它运行的命令都能找到这两种。
#[test]
fn images_of_a_username_with_a_folder_like_suffix_are_found() {
    use md5::{Digest, Md5};
    use weflow_native::fixture::{MsgSpec, DAY, T0};
    let md5_hex = |s: &str| weflow_native::db::hex(&Md5::digest(s.as_bytes()));
    let root = temp_root("suffixed-session");
    let at = T0 + 6 * DAY;
    // （会话，图片所在的文件夹名，图片的 md5，图片）
    let cases: Vec<(&'static str, &str, String, Vec<u8>)> =
        [("name_1998", "name_1998"), ("name_2001", "name")]
            .into_iter()
            .enumerate()
            .map(|(i, (session, folder))| {
                let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
                jpeg.extend((0..2000u32).map(|n| (n as u8).wrapping_mul(i as u8 + 3) | 1));
                // EOI：没有结尾标记时，这份代替 JPEG 的数据会被当成截短的图片
                jpeg.extend([0xFF, 0xD9]);
                (session, folder, md5_hex(session), jpeg)
            })
            .collect();
    let home = account_home_with(&root, |f| {
        let sessions: Vec<(&str, Vec<MsgSpec>)> = cases
            .iter()
            .map(|(session, _, image_md5, _)| {
                let xml = format!("<msg><img md5=\"{image_md5}\"/></msg>");
                (
                    *session,
                    vec![MsgSpec::text(1, session, at, &xml).of_type(3)],
                )
            })
            .collect();
        f.message_shard(2, &sessions);
        for (_, folder, image_md5, jpeg) in &cases {
            // 旧格式的 `.dat`：整个文件做了异或
            let img = f
                .account_dir
                .join("msg/attach")
                .join(md5_hex(folder))
                .join(weflow_core::image::year_month_from_create_time(Some(at)))
                .join("Img");
            std::fs::create_dir_all(&img).unwrap();
            std::fs::write(
                img.join(format!("{image_md5}.dat")),
                jpeg.iter().map(|b| b ^ 0x5a).collect::<Vec<u8>>(),
            )
            .unwrap();
        }
    });
    let (exit, _, stderr) = run_cli(&home, &["config", "set", "image_xor_key", "90"]);
    assert_eq!(exit, 0, "{stderr}");
    let server = start(&home, &["--api-token", TOKEN]);
    for (session, _, _, jpeg) in &cases {
        let own = server.call(
            "GET",
            &format!("/api/chat/image-data?session-id={session}&local-id=1&create-time={at}"),
            "",
        );
        assert_eq!(own.status, 200, "{session}: {}", own.body);
        assert_eq!(&own.bytes, jpeg, "{session}");
        let child = server.call(
            "POST",
            "/chat/image-data?return=file",
            &json!({ "session-id": session, "local-id": "1", "create-time": at }).to_string(),
        );
        assert_eq!(child.status, 200, "{session}: {}", child.body);
        assert_eq!(&form_parts(&child)[1].1, jpeg, "{session}");
    }
}
