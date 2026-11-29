//! 命令行上供人阅读的输出（不带 `--json`）：消息、联系人和统计的视图，行宽和字符，以及缓存的列表和清理。
//! 只检查输出里的关键内容，不逐字比较整段输出。时间按运行测试的机器的时区显示，期望的文字也按它算出。

use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, TimeZone, Timelike};
use weflow_native::fixture::{Fixture, MsgSpec, DAY, T0};

use super::common::{account_home, account_home_with, temp_root, weflow};

/// 群 `room1@chatroom` 中各条消息的发送时间，与 [`lively_home`] 写入的一致。
const ROOM_TIMES: [i64; 8] = [
    T0 + 10,
    T0 + 20,
    T0 + 2 * DAY,
    T0 + 2 * DAY + 3600,
    T0 + 2 * DAY + 7200,
    T0 + 3 * DAY,
    T0 + 3 * DAY + 60,
    T0 + 3 * DAY + 120,
];

/// 标准账号，只是群 `room1@chatroom` 里多几种消息：Quiet 发的文字、语音和链接，Bob 发的图片和表情。
fn lively_home(root: &Path) -> PathBuf {
    let t = ROOM_TIMES;
    account_home_with(root, |f: &Fixture| {
        f.message_shard(
            0,
            &[
                (
                    "wxid_bob",
                    vec![
                        MsgSpec::text(1, "wxid_bob", T0, "hello"),
                        MsgSpec::text(2, "wxid_me", T0 + 60, "hi bob"),
                        MsgSpec::text(
                            3,
                            "wxid_bob",
                            T0 + DAY,
                            "<msg><img md5=\"aabbccddeeff00112233445566778899\"/></msg>",
                        )
                        .of_type(3),
                    ],
                ),
                (
                    "room1@chatroom",
                    vec![
                        MsgSpec::text(1, "wxid_bob", t[0], "wxid_bob:\nwelcome"),
                        MsgSpec::text(2, "wxid_me", t[1], "thanks"),
                        MsgSpec::text(3, "wxid_quiet", t[2], "wxid_quiet:\nok"),
                        MsgSpec::text(
                            4,
                            "wxid_bob",
                            t[3],
                            "wxid_bob:\n<msg><img md5=\"00112233445566778899aabbccddeeff\"/></msg>",
                        )
                        .of_type(3),
                        MsgSpec::text(
                            5,
                            "wxid_bob",
                            t[4],
                            "wxid_bob:\n<msg><emoji md5=\"ffeeddccbbaa99887766554433221100\"/></msg>",
                        )
                        .of_type(47),
                        MsgSpec::text(
                            6,
                            "wxid_quiet",
                            t[5],
                            "wxid_quiet:\n<msg><voicemsg voicelength=\"4000\"/></msg>",
                        )
                        .of_type(34),
                        MsgSpec::text(7, "wxid_quiet", t[6], "wxid_quiet:\nsee you all"),
                        MsgSpec::text(
                            8,
                            "wxid_quiet",
                            t[7],
                            "wxid_quiet:\n<msg><appmsg><title>Weekly notes</title><type>5</type>\
                             <url>https://example.com/notes</url></appmsg></msg>",
                        )
                        .of_type(49),
                    ],
                ),
            ],
        );
    })
}

/// 在 `columns` 列宽的终端上运行 `weflow <args>`（不带颜色）：（退出码，stdout，stderr）。
fn shown(home: &Path, columns: u16, args: &[&str]) -> (i32, String, String) {
    let out = weflow(home)
        .env("COLUMNS", columns.to_string())
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// 同 [`shown`]，行宽 100 列，检查命令成功了；返回（stdout，stderr）。
fn read(home: &Path, args: &[&str]) -> (String, String) {
    let (exit, stdout, stderr) = shown(home, 100, args);
    assert_eq!(exit, 0, "{args:?}: {stdout}{stderr}");
    (stdout, stderr)
}

/// 本地时区中的 `seconds`。
fn local(seconds: i64) -> DateTime<Local> {
    Local.timestamp_opt(seconds, 0).unwrap()
}

/// `text` 中含有 `needle` 的第一行。
fn line_with<'t>(text: &'t str, needle: &str) -> &'t str {
    text.lines()
        .find(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle:?} in\n{text}"))
}

/// 消息显示成聊天记录：会话写名字（Bob 的备注），群聊注明是群聊，每天一条分隔线，
/// 每条消息写钟点、发送者和聊天窗口显示的内容；搜索结果写会话和发送者；一位成员的消息不写发送者。
/// 附注在 stderr 上，说明从哪里接着读。
#[test]
fn messages_read_as_a_chat_log() {
    let root = temp_root("view-messages");
    let home = lively_home(&root);

    let (stdout, stderr) = read(&home, &["chat", "message", "wxid_bob", "--local-id", "2"]);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[0], "Bobby · 1 message", "{stdout}");
    let sent = local(T0 + 60);
    assert!(
        lines[1].contains(&sent.format("%Y-%m-%d %a").to_string()),
        "{stdout}"
    );
    let message = lines[2];
    assert!(
        message.starts_with(&sent.format("%H:%M").to_string())
            && message.contains("Me")
            && message.ends_with("hi bob"),
        "{stdout}"
    );
    assert_eq!(stderr, "--verbose shows every field\n");

    // 一页群消息：最新的三条，都是 Quiet 发的，带着语音的时长和链接的标题
    let (stdout, stderr) = read(
        &home,
        &["chat", "messages", "room1@chatroom", "--limit", "3"],
    );
    assert!(
        stdout.starts_with("Project Room · group chat · 3 messages\n"),
        "{stdout}"
    );
    assert!(
        line_with(&stdout, "[语音 4″]").contains("Quiet"),
        "{stdout}"
    );
    assert!(
        line_with(&stdout, "Weekly notes").contains("[链接]"),
        "{stdout}"
    );
    assert!(
        stderr.starts_with("older: weflow chat messages room1@chatroom --before "),
        "{stderr}"
    );

    // 搜索：每条结果一行；结果和上限一样多时说明怎样看后面的
    let (stdout, stderr) = read(&home, &["chat", "search", "o", "--limit", "1"]);
    let header = stdout.lines().next().unwrap();
    for column in ["time", "conversation", "sender", "message"] {
        assert!(header.contains(column), "{stdout}");
    }
    let hit = line_with(&stdout, "see you");
    assert!(hit.contains("Bobby"), "{stdout}");
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert!(
        stderr.contains("1 hit · --offset 1 shows the next ones"),
        "{stderr}"
    );
    let (stdout, stderr) = read(&home, &["chat", "search", "nothing-like-this"]);
    assert_eq!(stdout, "Nothing found\n");
    assert!(stderr.starts_with("0 hits"), "{stderr}");

    // 一位成员在群里的消息：标题写成员和群，消息不写发送者；还有更多时给出下一页的命令
    let (stdout, stderr) = read(
        &home,
        &[
            "group",
            "member-messages",
            "room1@chatroom",
            "wxid_quiet",
            "--limit",
            "2",
        ],
    );
    assert!(
        stdout.starts_with("Quiet in Project Room · 2 messages\n"),
        "{stdout}"
    );
    let said = line_with(&stdout, "see you all");
    assert!(!said.contains("Quiet"), "{stdout}");
    assert!(
        stderr.contains(
            "more: weflow group member-messages room1@chatroom wxid_quiet --limit 2 --cursor 2"
        ),
        "{stderr}"
    );
}

/// 联系人和其他列表的视图：单个联系人是卡片，写名字、昵称、微信号和是哪种联系人；公众号、群、群成员、
/// 发朋友圈的人和会话列表是表格或名字的网格，附注说明一共有多少。
#[test]
fn contacts_and_lists_read_as_cards_and_tables() {
    let root = temp_root("view-lists");
    let home = account_home(&root);

    let (stdout, _) = read(&home, &["chat", "contact", "wxid_bob"]);
    assert!(stdout.starts_with("Bobby\n"), "{stdout}");
    for (label, value) in [
        ("nickname", "Bob"),
        ("WeChat ID", "bobby_id"),
        ("kind", "friend"),
    ] {
        let line = line_with(&stdout, label);
        assert!(line.trim_end().ends_with(value), "{label}: {stdout}");
    }
    for (contact, kind) in [
        ("wxid_quiet", "not a friend"),
        ("room1@chatroom", "group chat"),
        ("gh_news", "official account"),
    ] {
        let (stdout, _) = read(&home, &["chat", "contact", contact]);
        assert!(
            line_with(&stdout, "kind").trim_end().ends_with(kind),
            "{contact}: {stdout}"
        );
    }
    assert_eq!(
        read(&home, &["chat", "contact", "nobody"]).0,
        "No such contact\n"
    );

    // 关注的公众号：名字和最近一次推送的日期
    let (stdout, stderr) = read(&home, &["biz", "accounts"]);
    let header = stdout.lines().next().unwrap();
    assert!(
        header.contains("official account") && header.contains("last push"),
        "{stdout}"
    );
    let news = line_with(&stdout, "News");
    assert!(
        news.contains(&local(T0).format("%Y-%m-%d").to_string()),
        "{stdout}"
    );
    assert!(stderr.starts_with("1 official account"), "{stderr}");

    let (stdout, stderr) = read(&home, &["group", "members", "room1@chatroom"]);
    assert!(stdout.starts_with("Project Room · 3 members\n"), "{stdout}");
    let owner = line_with(&stdout, "Bobby");
    assert!(
        owner.contains("Bob in room") && owner.contains("owner friend"),
        "{stdout}"
    );
    assert!(stderr.contains("--counts adds their messages"), "{stderr}");
    let (stdout, _) = read(&home, &["group", "list"]);
    assert!(line_with(&stdout, "Project Room").contains('3'), "{stdout}");

    let (stdout, stderr) = read(&home, &["sns", "users"]);
    let names = line_with(&stdout, "Bobby");
    assert!(
        names.contains("Carol") && names.contains("Me Nick"),
        "{stdout}"
    );
    assert_eq!(stderr, "3 people post\n");
    let (stdout, _) = read(&home, &["sns", "stats"]);
    assert!(
        stdout.contains("5 posts · by 3 people · 2 of them mine"),
        "{stdout}"
    );

    let (stdout, stderr) = read(&home, &["chat", "sessions"]);
    assert!(
        line_with(&stdout, "Project Room").contains("group"),
        "{stdout}"
    );
    assert!(line_with(&stdout, "News").contains("official"), "{stdout}");
    assert!(stderr.starts_with("3 conversations"), "{stderr}");
    let (stdout, stderr) = read(&home, &["chat", "contacts"]);
    for heading in ["Friends 2", "Groups 1", "Official accounts 1"] {
        assert!(stdout.contains(heading), "{heading}: {stdout}");
    }
    assert!(stderr.starts_with("4 contacts"), "{stderr}");
    let (stdout, _) = read(&home, &["chat", "tab-counts"]);
    assert!(
        line_with(&stdout, "Friends").trim_end().ends_with('2'),
        "{stdout}"
    );
    let (stdout, _) = read(&home, &["chat", "detail", "wxid_bob"]);
    assert!(
        line_with(&stdout, "messages").contains("5 messages"),
        "{stdout}"
    );
    assert!(
        line_with(&stdout, "message_1.db").contains("2 messages"),
        "{stdout}"
    );
}

/// 统计的视图：群里发消息最多的成员和各自的占比、按小时的迷你图和最多最少的小时、各类消息的条形图、
/// 一位成员的统计卡片，以及私聊的整体统计、排行和时间分布；附注写明时间范围。
#[test]
fn statistics_read_as_tables_and_bars() {
    let root = temp_root("view-stats");
    let home = lively_home(&root);

    let (stdout, stderr) = read(&home, &["group", "ranking", "room1@chatroom"]);
    let ranked: Vec<&str> = stdout.lines().skip(1).collect();
    assert_eq!(ranked.len(), 3, "{stdout}");
    for (line, (name, count, share)) in ranked.iter().zip([
        ("Quiet", "4", "50%"),
        ("Bobby", "3", "38%"),
        ("Me Nick", "1", "13%"),
    ]) {
        assert!(
            line.contains(name) && line.contains(count) && line.ends_with(share),
            "{stdout}"
        );
    }
    assert_eq!(stderr, "3 members · all time\n");
    let (stdout, stderr) = read(
        &home,
        &[
            "group",
            "ranking",
            "room1@chatroom",
            "--limit",
            "1",
            "--start",
            "2023-11-01",
            "--end",
            "2023-12-31",
        ],
    );
    assert_eq!(stdout.lines().count(), 2, "{stdout}");
    assert_eq!(
        stderr,
        "top 1 of 3 members · 2023-11-01 ~ 2023-12-31 · --limit 0 lists all\n"
    );

    // 按小时：本地时区中消息最多的小时，与最少的里最早的一个
    let mut hours = [0i64; 24];
    for t in ROOM_TIMES {
        hours[local(t).hour() as usize] += 1;
    }
    let busiest = (0..24)
        .max_by_key(|&h| (hours[h], std::cmp::Reverse(h)))
        .unwrap();
    let quietest = (0..24).min_by_key(|&h| (hours[h], h)).unwrap();
    let (stdout, stderr) = read(&home, &["group", "hours", "room1@chatroom"]);
    assert!(stdout.starts_with("By the hour\n"), "{stdout}");
    assert!(stdout.contains("0     6     12    18   23"), "{stdout}");
    assert!(
        stdout.contains(&format!(
            "busiest {busiest}:00 ({})  quietest {quietest}:00 ({})",
            hours[busiest], hours[quietest]
        )),
        "{stdout}"
    );
    assert_eq!(stderr, "all time\n");

    // 各类消息：数量和占比，行宽放得下时画条形图，`--ascii` 只用 ASCII 字符
    let (stdout, _) = read(&home, &["group", "media", "room1@chatroom"]);
    assert!(stdout.starts_with("8 messages\n"), "{stdout}");
    let text = line_with(&stdout, "Text");
    assert!(
        text.contains('4') && text.contains('█') && text.ends_with("50%"),
        "{stdout}"
    );
    let (ascii, _) = read(&home, &["--ascii", "group", "media", "room1@chatroom"]);
    assert!(
        line_with(&ascii, "Text").contains('#') && !ascii.contains('█'),
        "{ascii}"
    );
    // 窄的终端只写数字；再窄也按最小的行宽（40 列）排
    let (exit, narrow, _) = shown(&home, 40, &["group", "media", "room1@chatroom"]);
    assert_eq!(exit, 0);
    assert!(
        !narrow.contains('█') && line_with(&narrow, "Text").ends_with("50%"),
        "{narrow}"
    );
    assert_eq!(
        shown(&home, 10, &["group", "media", "room1@chatroom"]).1,
        narrow
    );

    // 一位成员：消息数、有消息的天数和时间跨度，常说的话，各类消息和发消息的小时
    let quiet = [ROOM_TIMES[2], ROOM_TIMES[5], ROOM_TIMES[6], ROOM_TIMES[7]];
    let mut days: Vec<_> = quiet.iter().map(|&t| local(t).date_naive()).collect();
    days.dedup();
    let (stdout, stderr) = read(&home, &["group", "member", "room1@chatroom", "wxid_quiet"]);
    let totals = line_with(&stdout, "messages");
    assert!(
        totals.contains(&format!(
            "4 messages · {} active days · {} ~ {}",
            days.len(),
            local(quiet[0]).format("%Y-%m-%d"),
            local(quiet[3]).format("%Y-%m-%d")
        )),
        "{stdout}"
    );
    let says = line_with(&stdout, "says");
    assert!(
        says.contains("ok ×1") && says.contains("see you all ×1"),
        "{stdout}"
    );
    assert!(line_with(&stdout, "voice").ends_with("25%"), "{stdout}");
    assert!(stdout.contains("By the hour"), "{stdout}");
    assert_eq!(stderr, "all time · --verbose shows every field\n");

    // 私聊：整体统计、排行和时间分布
    let (stdout, _) = read(&home, &["analytics", "overall"]);
    assert!(stdout.starts_with("Private chats\n"), "{stdout}");
    assert!(
        line_with(&stdout, "sent").contains("2 (40%) · received 3 (60%)"),
        "{stdout}"
    );
    let (stdout, stderr) = read(&home, &["analytics", "rankings"]);
    assert!(line_with(&stdout, "Bobby").contains('5'), "{stdout}");
    assert_eq!(stderr, "1 chat · all time\n");
    let (stdout, _) = read(&home, &["analytics", "time"]);
    for heading in ["By the hour", "By the weekday", "By the month"] {
        assert!(stdout.contains(heading), "{heading}: {stdout}");
    }
    assert!(line_with(&stdout, "2023-11").contains('5'), "{stdout}");
}

/// 缓存在终端上：`cache list` 是表格，每个部分一行，写出清除它的选项、大小和路径；
/// `cache clear` 什么都不选时列出可选的部分，没有可以询问的终端时要 `--yes`，`--dry-run` 只列出会删除什么，
/// 删除后写出删除的路径和释放的大小；`cache clear-account` 删除后说明已把账号移出档案。
#[test]
fn the_cache_is_listed_and_cleared_in_words() {
    let root = temp_root("cache-words");
    let home = account_home(&root);
    let images = home.join("cache").join("Images");
    std::fs::create_dir_all(images.join("wxid_me_ab12")).unwrap();
    std::fs::write(images.join("wxid_me_ab12").join("a.jpg"), vec![0u8; 3000]).unwrap();

    let (stdout, _) = read(&home, &["cache", "list"]);
    let header = stdout.lines().next().unwrap();
    for column in ["Part", "Option", "Size", "Path"] {
        assert!(header.contains(column), "{stdout}");
    }
    for option in [
        "--images",
        "--voices",
        "--emojis",
        "--sns",
        "--analytics",
        "--api",
        "--keys",
        "--runtime",
        "--web",
    ] {
        assert!(stdout.contains(option), "{option}: {stdout}");
    }
    let row = line_with(&stdout, "--images");
    assert!(
        row.contains("2.9 KB") && row.contains(&images.display().to_string()),
        "{stdout}"
    );

    let (exit, _, stderr) = shown(&home, 100, &["cache", "clear"]);
    assert_eq!(exit, 2, "{stderr}");
    assert!(
        stderr.contains("--images") && stderr.contains("--all"),
        "{stderr}"
    );
    let (exit, _, stderr) = shown(&home, 100, &["cache", "clear", "--images"]);
    assert_eq!(exit, 2, "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");

    let (stdout, _) = read(&home, &["cache", "clear", "--images", "--dry-run"]);
    assert!(stdout.starts_with("Would remove:\n"), "{stdout}");
    let planned = line_with(&stdout, "Images");
    assert!(planned.contains("2.9 KB"), "{stdout}");
    assert!(images.join("wxid_me_ab12").join("a.jpg").exists());

    let (stdout, _) = read(&home, &["cache", "clear", "--images", "--yes"]);
    assert!(stdout.starts_with("Removed:\n"), "{stdout}");
    assert!(
        line_with(&stdout, "Images").trim() == images.display().to_string(),
        "{stdout}"
    );
    assert!(stdout.ends_with("Freed 2.9 KB\n"), "{stdout}");
    assert!(!images.exists());
    assert_eq!(
        read(&home, &["cache", "clear", "--images", "--yes"]).0,
        "Nothing to remove.\n"
    );
    assert_eq!(
        read(&home, &["cache", "clear", "--images", "--dry-run"]).0,
        "Nothing would be removed.\n"
    );

    // 账号的图片缓存又有了一张
    let own = images.join("wxid_me_ab12");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join("b.jpg"), vec![0u8; 2048]).unwrap();
    let (stdout, _) = read(&home, &["cache", "clear-account", "--dry-run"]);
    assert!(stdout.starts_with("Would remove:\n"), "{stdout}");
    assert!(
        line_with(&stdout, "wxid_me_ab12").contains("2.0 KB"),
        "{stdout}"
    );
    let (stdout, _) = read(&home, &["cache", "clear-account", "--yes"]);
    assert!(stdout.starts_with("Removed:\n"), "{stdout}");
    assert!(
        stdout.contains("The account was taken out of the profile."),
        "{stdout}"
    );
    assert!(!own.exists());
    let (wxid, _) = read(&home, &["config", "get", "wxid"]);
    assert!(!wxid.contains("wxid_me_ab12"), "{wxid}");
}
