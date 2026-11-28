//! 找出微信用哪些位记录会话置顶（#885）：统计会话列表中 `SessionTable.status` 和 `contact.flag` 的各位，
//! 再逐个列出前面的会话的位置、种类和这些位。
//! 用法：`pinned_probe <config.json>`
//! 不打印名字、微信号、消息、密钥或路径：会话只以它在列表中的位置（按 `sort_timestamp`）、种类和用户名的短哈希表示，
//! 同一会话每次运行的哈希相同，两次运行（如在微信中置顶一个会话前后）的输出可以对照。只读取配置和数据库。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;
use weflow_core::config::{expand_home, resolve_account_dir, ConfigStore};
use weflow_native::db::Account;

/// 逐个列出的会话数：置顶的会话在列表最前面，所以列出前这么多个；之后的只列出 `status` 不为 0 的。
const SHOWN: usize = 40;

fn int(row: &Value, key: &str) -> i64 {
    match &row[key] {
        Value::Number(n) => n.as_i64().unwrap_or_default(),
        Value::String(s) => s.parse().unwrap_or_default(),
        _ => 0,
    }
}

fn text<'r>(row: &'r Value, key: &str) -> &'r str {
    row[key].as_str().unwrap_or_default()
}

/// 用户名的 FNV-1a 哈希：同一会话每次运行的哈希相同，又不透露是谁。
fn hash(username: &str) -> String {
    let value = username.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    format!("{value:08x}")
}

fn kind(username: &str) -> &'static str {
    if username.ends_with("@chatroom") {
        "group"
    } else if username.starts_with("gh_") {
        "official"
    } else if username.starts_with("wxid_") || !username.contains('@') && username.len() > 5 {
        "private"
    } else {
        "other"
    }
}

/// 每一位被多少个值置位；没有值置位的位不列出。
fn bits(values: impl IntoIterator<Item = i64>) -> BTreeMap<u32, usize> {
    let mut counts = BTreeMap::new();
    for value in values {
        for bit in 0..63 {
            if value & (1 << bit) != 0 {
                *counts.entry(bit).or_default() += 1;
            }
        }
    }
    counts
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [config] = args.as_slice() else {
        anyhow::bail!("usage: pinned_probe <config.json>");
    };
    let config = ConfigStore::load(Path::new(config)).context("read the WeFlow config")?;
    let profile = config
        .profiles
        .get(&config.current_profile)
        .context("current profile missing")?;
    let root = expand_home(
        profile
            .db_path
            .as_deref()
            .context("database path missing")?,
    );
    let me = profile.wxid.clone().unwrap_or_default();
    let root = if me.is_empty() {
        root
    } else {
        resolve_account_dir(&root.to_string_lossy(), &me)
    };
    let account = Account::new(
        root.join("db_storage"),
        profile
            .decrypt_key
            .as_deref()
            .context("database key missing")?,
    )?;

    let sessions = account.sessions()?;
    let sessions = sessions.as_array().context("sessions are rows")?;
    let columns: Vec<&String> = sessions
        .first()
        .and_then(Value::as_object)
        .map(|row| row.keys().collect())
        .unwrap_or_default();
    println!("SessionTable columns: {columns:?}");
    println!("conversations: {}", sessions.len());

    let contacts = account.query(
        &account.db_path("contact/contact.db"),
        "select username, flag from contact",
        &[],
    )?;
    let flags: HashMap<&str, i64> = contacts
        .iter()
        .map(|row| (text(row, "username"), int(row, "flag")))
        .collect();

    let statuses: Vec<i64> = sessions.iter().map(|row| int(row, "status")).collect();
    println!(
        "status values: {:?}",
        statuses
            .iter()
            .fold(BTreeMap::<i64, usize>::new(), |mut m, s| {
                *m.entry(*s).or_default() += 1;
                m
            })
    );
    println!(
        "status bits (bit: conversations): {:?}",
        bits(statuses.iter().copied())
    );
    let session_flags: Vec<i64> = sessions
        .iter()
        .map(|row| {
            flags
                .get(text(row, "username"))
                .copied()
                .unwrap_or_default()
        })
        .collect();
    println!(
        "contact.flag bits of the conversations (bit: conversations): {:?}",
        bits(session_flags.iter().copied())
    );
    println!(
        "contact.flag bits of every contact (bit: contacts): {:?}",
        bits(flags.values().copied())
    );

    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
    )?;
    println!("place kind     hash      status     flag          hidden sort>last sort>now");
    for (place, row) in sessions.iter().enumerate() {
        let status = int(row, "status");
        if place >= SHOWN && status == 0 {
            continue;
        }
        let username = text(row, "username");
        let flag = flags.get(username).copied().unwrap_or_default();
        let sort = int(row, "sort_timestamp");
        println!(
            "{place:>5} {:<8} {} {status:>#10x} {flag:>#12x} {:>6} {:>9} {:>8}",
            kind(username),
            hash(username),
            int(row, "is_hidden"),
            sort > int(row, "last_timestamp"),
            sort > now,
        );
    }
    Ok(())
}
