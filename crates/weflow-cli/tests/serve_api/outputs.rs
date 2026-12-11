//! 写到 `--out` 的单个文件（#1605）：写完才替换原有的文件，写不出时原有的文件保持不变，不留下临时文件；
//! 已有的特殊文件直接写。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};
use serde_json::Value;

#[cfg(unix)]
use super::common::weflow;
use super::common::{account_home_with, add_bob_image, run_cli, set_image_xor_key, temp_root};

/// 导出之前就在 `--out` 处的文件的内容。
const EARLIER: &[u8] = b"an earlier file";

/// 朋友圈的视频的地址，视频放在缓存里。
const VIDEO_URL: &str =
    "https://szzjwxsns.video.qq.com/102/20202/snsvideodownload?m=x&token=T&idx=1";
/// 朋友圈的图片的地址，图片放在缓存里。
const IMAGE_URL: &str = "https://shmmsns.qpic.cn/mmsns/abc/0?token=T&idx=1";

/// 写出一个文件的命令：`--out`（群的导出是位置参数）之前的参数，以及文件的扩展名。
struct Writes {
    args: Vec<String>,
    /// 有没有 `--out`：没有的把文件写成最后一个参数。
    option: bool,
    extension: &'static str,
}

impl Writes {
    /// 写到 `out` 的命令行。
    fn to(&self, out: &Path) -> Vec<String> {
        let mut args = vec!["--json".to_string()];
        args.extend(self.args.iter().cloned());
        if self.option {
            args.push("--out".into());
        }
        args.push(out.to_string_lossy().into_owned());
        args
    }

    fn name(&self) -> String {
        self.args.join(" ")
    }
}

/// 写出单个文件的每个命令，每种格式一项；`base` 是 [`serve_image`] 的地址。
fn all_writes(base: &str) -> Vec<Writes> {
    use weflow_native::fixture::{DAY, T0};
    let write = |args: &str, option: bool, extension: &'static str| Writes {
        args: args.split(' ').map(String::from).collect(),
        option,
        extension,
    };
    let mut all = Vec::new();
    for (format, extension) in [
        ("json", "json"),
        ("arkme-json", "json"),
        ("chatlab", "json"),
        ("chatlab-jsonl", "jsonl"),
        ("excel", "xlsx"),
        ("txt", "txt"),
        ("weclone", "csv"),
        ("html", "html"),
        ("sql", "sql"),
    ] {
        let args = format!("export messages wxid_bob --format {format}");
        // 边读边写，以及带媒体时先读完再写
        all.push(write(&args, true, extension));
        all.push(write(&format!("{args} --media voice"), true, extension));
    }
    for list in ["sessions", "contacts"] {
        for (format, extension) in [
            ("json", "json"),
            ("csv", "csv"),
            ("txt", "txt"),
            ("html", "html"),
            ("excel", "xlsx"),
            ("sql", "sql"),
        ] {
            all.push(write(
                &format!("export {list} --format {format}"),
                true,
                extension,
            ));
        }
    }
    for (format, extension) in [("json", "json"), ("csv", "csv"), ("excel", "xlsx")] {
        all.push(write(
            &format!("export footprint --format {format}"),
            true,
            extension,
        ));
    }
    for extension in ["csv", "xlsx"] {
        all.push(write(
            "group export-members room1@chatroom",
            false,
            extension,
        ));
        all.push(write(
            "group export-member-messages room1@chatroom wxid_bob",
            false,
            extension,
        ));
    }
    let image = format!(
        "chat image-data wxid_bob 3 --create-time {} --variant normal",
        T0 + DAY
    );
    all.push(write(&image, true, "jpg"));
    let voice = format!(
        "chat voice-data wxid_bob 6 --create-time {} --server-id 9000000000001",
        T0 + 500
    );
    all.push(write(&voice, true, "wav"));
    let video = format!(
        "chat video-data wxid_bob 7 --create-time {}",
        T0 + 4 * DAY + 60
    );
    all.push(write(&video, true, "mp4"));
    all.push(write(&format!("sns media {VIDEO_URL}"), true, "mp4"));
    all.push(write(&format!("sns media {IMAGE_URL}"), true, "jpg"));
    all.push(write(
        &format!("sns download-image {base}/picture"),
        true,
        "jpg",
    ));
    all
}

/// 在本机起一个服务，用同一张图片回答每个请求，一直运行到测试结束；返回它的地址。
fn serve_image() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let body = b"\xFF\xD8\xFF\xE0picture\xFF\xD9";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    base
}

/// 有图片、语音、视频和缓存着朋友圈媒体的账号：返回它的 `WEFLOW_HOME`。
fn account(root: &Path) -> PathBuf {
    use weflow_native::fixture::{MsgSpec, VoiceSpec, DAY, T0};
    let video_md5 = "0123456789abcdef0123456789abcdef";
    let video_at = T0 + 4 * DAY + 60;
    let home = account_home_with(root, |f| {
        add_bob_image(f);
        f.media_db(
            0,
            &[VoiceSpec {
                chat: "wxid_bob",
                create_time: T0 + 500,
                local_id: 6,
                svr_id: 9_000_000_000_001,
                data: weflow_silk::testenc::encode_tone(24000),
                index: "0",
            }],
        );
        let xml =
            format!("<msg><videomsg md5=\"{video_md5}\" length=\"3000\" playlength=\"3\" /></msg>");
        f.message_shard(
            1,
            &[(
                "wxid_bob",
                vec![
                    MsgSpec::text(5, "wxid_bob", T0 + 4 * DAY, "see you"),
                    MsgSpec::text(7, "wxid_bob", video_at, &xml).of_type(43),
                ],
            )],
        );
        let month = weflow_core::image::year_month_from_create_time(Some(video_at));
        let folder = f.account_dir.join("msg/video").join(month);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{video_md5}.mp4")), [7u8; 3000]).unwrap();
    });
    set_image_xor_key(&home);
    let (exit, listed, _) = run_cli(&home, &["--json", "cache", "list"]);
    assert_eq!(exit, 0);
    let listed: Value = serde_json::from_str(&listed).unwrap();
    let cache = listed["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["part"] == "sns")
        .and_then(|part| part["paths"][0].as_str())
        .map(PathBuf::from)
        .unwrap();
    std::fs::create_dir_all(&cache).unwrap();
    for (url, extension, bytes) in [
        (VIDEO_URL, ".mp4", vec![9u8; 3000]),
        (IMAGE_URL, ".jpg", b"\xFF\xD8\xFF\xE0moments".to_vec()),
    ] {
        let name = weflow_native::db::hex(&Md5::digest(url.as_bytes())) + extension;
        std::fs::write(cache.join(name), bytes).unwrap();
    }
    home
}

/// 文件夹 `dir` 里的文件的名字，按名字排列；媒体的文件夹不算。
fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| !entry.file_type().unwrap().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// 导出的足迹 JSON 去掉读取用的毫秒数（`elapsed_ms`）：它的位数随耗时变化（#1740）。
fn untimed(footprint: &[u8]) -> Value {
    let mut doc: Value = serde_json::from_slice(footprint).unwrap();
    assert!(doc["diagnostics"]["elapsed_ms"].take().is_number(), "{doc}");
    doc
}

/// 每个命令都用写完的文件替换 `--out` 处原有的文件，不在原地改写：原有的文件的另一个名字（硬链接）保持原来的内容。
/// 写出的内容和报告的路径与写到还没有文件的地方时相同，不留下临时文件。
#[test]
fn every_output_replaces_the_file_once_it_is_whole() {
    let root = temp_root("outputs-replace");
    let home = account(&root);
    let mut written_in_place = Vec::new();
    for (i, writes) in all_writes(&serve_image()).iter().enumerate() {
        let dir = root.join(format!("out-{i}"));
        std::fs::create_dir(&dir).unwrap();
        let out = dir.join(format!("chat.{}", writes.extension));
        let run = || {
            let args = writes.to(&out);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let (exit, stdout, stderr) = run_cli(&home, &args);
            assert_eq!(exit, 0, "{}: {stdout}{stderr}", writes.name());
            let doc: Value = serde_json::from_str(&stdout).unwrap();
            let data = &doc["data"];
            if let Some(path) = data["out"].as_str().or(data["path"].as_str()) {
                assert_eq!(Path::new(path), out, "{}", writes.name());
            }
            std::fs::read(&out).unwrap()
        };
        let fresh = run();
        assert!(!fresh.is_empty(), "{}", writes.name());
        assert_eq!(
            files_in(&dir),
            [out.file_name().unwrap().to_string_lossy()],
            "{}",
            writes.name()
        );

        let other_name = dir.join("other-name");
        std::fs::write(&out, EARLIER).unwrap();
        std::fs::hard_link(&out, &other_name).unwrap();
        let again = run();
        if std::fs::read(&other_name).unwrap() != EARLIER {
            written_in_place.push(writes.name());
        }
        // 有的格式写着导出的时间，长度仍然相同；xlsx 是压缩过的；足迹去掉耗时后比较内容
        if writes.name() == "export footprint --format json" {
            assert_eq!(untimed(&again), untimed(&fresh), "{}", writes.name());
        } else if writes.extension != "xlsx" {
            assert_eq!(again.len(), fresh.len(), "{}", writes.name());
        }
        assert_ne!(again, EARLIER, "{}", writes.name());
        assert_eq!(files_in(&dir).len(), 2, "{}", writes.name());
    }
    assert!(written_in_place.is_empty(), "{written_in_place:#?}");
}

/// 写到一半失败（这里是写不进任何内容）时，原有的文件保持不变，原来没有文件时不留下文件，也不留下临时文件；
/// 报错里写要求的路径，不写临时文件的。
#[cfg(unix)]
#[test]
fn an_output_that_cannot_be_written_is_left_as_it_was() {
    let root = temp_root("outputs-failed");
    let home = account(&root);
    let mut wrong = Vec::new();
    for (i, writes) in all_writes(&serve_image()).iter().enumerate() {
        // 视频是复制出来的；macOS 上复制文件是克隆（APFS），不写内容，写不进内容的限制挡不住它
        if cfg!(target_os = "macos") && writes.extension == "mp4" {
            continue;
        }
        let dir = root.join(format!("out-{i}"));
        std::fs::create_dir(&dir).unwrap();
        let out = dir.join(format!("chat.{}", writes.extension));
        let args = writes.to(&out);
        // 先照常运行一次：媒体的文件夹和缓存都已备好，之后写的只有 `--out`
        let plain: Vec<&str> = args.iter().map(String::as_str).collect();
        let (exit, stdout, stderr) = run_cli(&home, &plain);
        assert_eq!(exit, 0, "{}: {stdout}{stderr}", writes.name());
        for earlier in [None, Some(EARLIER)] {
            match earlier {
                Some(bytes) => std::fs::write(&out, bytes).unwrap(),
                None => std::fs::remove_file(&out).unwrap(),
            }
            let (exit, stdout) = run_without_disk(&home, &args);
            let doc: Value = serde_json::from_str(&stdout).unwrap_or_default();
            let message = doc["error"]["message"].as_str().unwrap_or_default();
            let now = std::fs::read(&out).ok();
            let left = files_in(&dir);
            if exit == 0
                || now.as_deref() != earlier
                || left.len() != usize::from(earlier.is_some())
                || !message.contains(&format!("failed to write {}: ", out.display()))
            {
                wrong.push(format!(
                    "{}: exit {exit}, {message}, {} bytes, {left:?}",
                    writes.name(),
                    now.map_or(0, |bytes| bytes.len())
                ));
            }
            let _ = std::fs::remove_file(&out);
            std::fs::write(&out, EARLIER).unwrap();
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// 在写不进任何文件内容的限制（`ulimit -f 0`）下运行 `weflow <args>`：（退出码，stdout）。
#[cfg(unix)]
fn run_without_disk(home: &Path, args: &[String]) -> (i32, String) {
    let command = weflow(home);
    let mut limited = std::process::Command::new("sh");
    limited
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 0; exec \"$@\"",
            "sh",
            env!("CARGO_BIN_EXE_weflow"),
        ])
        .args(args)
        .stdin(std::process::Stdio::null());
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => limited.env(key, value),
            None => limited.env_remove(key),
        };
    }
    let output = limited.output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

/// `--out` 是已有的特殊文件时直接写进去：`NUL` 不变，写出的大小照常报告，旁边不留下文件。
#[cfg(windows)]
#[test]
fn a_device_is_written_directly() {
    use weflow_native::fixture::T0;
    let root = temp_root("outputs-device");
    let home = account(&root);
    let at = (T0 + 500).to_string();
    for out in ["NUL".to_string(), root.join("NUL").display().to_string()] {
        let (exit, stdout, stderr) = run_cli(
            &home,
            &[
                "--json",
                "chat",
                "voice-data",
                "wxid_bob",
                "6",
                "--create-time",
                &at,
                "--out",
                &out,
            ],
        );
        assert_eq!(exit, 0, "{stdout}{stderr}");
        let doc: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(doc["data"]["path"], out.as_str());
        assert!(doc["data"]["bytes"].as_u64().unwrap() > 1000, "{doc}");
    }
    assert!(files_in(&root).is_empty(), "{:?}", files_in(&root));
}

/// `--out` 是已有的特殊文件时直接写进去：命名管道的读取方收到全部内容，管道仍在；
/// `/dev/stdout` 即使重定向到普通文件也写进那个文件，不被换成新文件。
#[cfg(unix)]
#[test]
fn a_pipe_and_standard_output_are_written_directly() {
    use std::os::unix::fs::FileTypeExt;
    use weflow_native::fixture::T0;
    let root = temp_root("outputs-device");
    let home = account(&root);
    let at = (T0 + 500).to_string();
    let args = |out: &str| {
        [
            "chat",
            "voice-data",
            "wxid_bob",
            "6",
            "--create-time",
            at.as_str(),
            "--out",
            out,
        ]
        .map(String::from)
    };
    let plain = root.join("plain.wav");
    let status = weflow(&home)
        .args(args(plain.to_str().unwrap()))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let wav = std::fs::read(&plain).unwrap();

    let pipe = root.join("pipe.wav");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let reader = {
        let pipe = pipe.clone();
        std::thread::spawn(move || std::fs::read(pipe).unwrap())
    };
    let status = weflow(&home)
        .args(args(pipe.to_str().unwrap()))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(reader.join().unwrap(), wav);
    assert!(std::fs::symlink_metadata(&pipe)
        .unwrap()
        .file_type()
        .is_fifo());

    let redirected = root.join("redirected.wav");
    let status = weflow(&home)
        .args(args("/dev/stdout"))
        .stdout(std::fs::File::create(&redirected).unwrap())
        .status()
        .unwrap();
    assert!(status.success());
    let got = std::fs::read(&redirected).unwrap();
    // 之后打印的结果在 Linux 上从文件的开头写起，盖住前面的一段，在 macOS 上接在后面：语音的结尾都在
    assert!(got.len() >= wav.len(), "{} {}", got.len(), wav.len());
    let end = &wav[wav.len() - 1000..];
    assert!(got.windows(end.len()).any(|part| part == end));
    assert_eq!(files_in(&root), ["pipe.wav", "plain.wav", "redirected.wav"]);
}

/// `--out` 是符号链接时替换链接本身，它指向的文件保持不变。
#[cfg(unix)]
#[test]
fn a_link_is_replaced_not_followed() {
    let root = temp_root("outputs-link");
    let home = account(&root);
    for (i, writes) in all_writes(&serve_image()).iter().enumerate() {
        let dir = root.join(format!("out-{i}"));
        std::fs::create_dir(&dir).unwrap();
        let elsewhere = dir.join("elsewhere");
        std::fs::write(&elsewhere, EARLIER).unwrap();
        let out = dir.join(format!("chat.{}", writes.extension));
        std::os::unix::fs::symlink(&elsewhere, &out).unwrap();
        let args = writes.to(&out);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (exit, stdout, stderr) = run_cli(&home, &args);
        assert_eq!(exit, 0, "{}: {stdout}{stderr}", writes.name());
        assert!(
            std::fs::symlink_metadata(&out).unwrap().is_file(),
            "{}",
            writes.name()
        );
        assert_eq!(
            std::fs::read(&elsewhere).unwrap(),
            EARLIER,
            "{}",
            writes.name()
        );
    }
}
