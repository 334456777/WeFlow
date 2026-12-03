//! 汇总几种 app 消息（`<type>`）的 XML 里哪些元素有值，判断一种不在类型表里的消息（`weflow db check` 列出的）是什么。
//! 用法：`app_type_probe <config.json> <type>...`
//!
//! 打印一个 JSON 对象，每种 `<type>` 一项：条数，`local_type` 的高 32 位存的是什么 `<type>`，回复的条数，
//! 每个元素有值的消息的比例，标题和描述的长度，以及几个地址元素里的域名：
//! 只列 `qq.com` 及其子域，其余的归为 `other`。
//!
//! 不打印会话、用户名、消息内容、密钥或本机路径：元素名只在 CDATA 之外计数，
//! 而且只打印至少有 [`NAME_SHARE`] 的同类消息带值的。只读取配置。
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "消息的计数和分位数的位置都是不大的非负值，f64 能精确表示"
)]

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use weflow_core::config::{expand_home, resolve_account_dir, ConfigStore};
use weflow_native::db::Account;

/// 同类消息中至少有这个比例带值时才打印一个元素名：更少见的可能是某人写下的词，而不是微信格式的一部分。
const NAME_SHARE: f64 = 0.05;

/// 只统计域名的地址元素。
const URLS: &[&str] = &["url", "dataurl", "lowurl", "songalbumurl", "thumburl"];

fn quantiles(mut v: Vec<i64>) -> Value {
    if v.is_empty() {
        return json!({"n": 0});
    }
    v.sort_unstable();
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    json!({"n": v.len(), "min": v[0], "p50": at(0.5), "max": v[v.len() - 1]})
}

/// 列的文字：zstd 压缩的 blob 先解压，其他字节原样。
fn column_text(value: rusqlite::types::ValueRef<'_>) -> String {
    match value {
        rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        rusqlite::types::ValueRef::Blob(b) => {
            String::from_utf8_lossy(&zstd::decode_all(b).unwrap_or_else(|_| b.to_vec()))
                .into_owned()
        }
        _ => String::new(),
    }
}

/// 去掉 `<{name}…>` 到 `</{name}>` 的各段：里面是别的消息。
fn without(xml: &str, name: &str) -> String {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let Some(end) = rest[start..].find(&close) else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + end + close.len()..];
    }
    out.push_str(rest);
    out
}

/// 去掉 CDATA 段的 `xml`：CDATA 中的词不是微信格式里的名字。
fn without_cdata(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<![CDATA[") {
        out.push_str(&rest[..start]);
        rest = rest[start..]
            .find("]]>")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    out.push_str(rest);
    out
}

/// `xml` 中出现开始标签的元素名，每个只算一次。
fn element_names(xml: &str) -> HashSet<String> {
    xml.match_indices('<')
        .filter_map(|(i, _)| {
            let name: String = xml[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty() && name.len() <= 32).then_some(name)
        })
        .collect()
}

/// 第一个 `<{name}>` 与其后的 `</{name}>` 之间的文字，去掉首尾空白和外面一层 CDATA。
fn element<'x>(xml: &'x str, name: &str) -> Option<&'x str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = start + xml[start..].find(&format!("</{name}>"))?;
    let text = xml[start..end].trim();
    Some(
        text.strip_prefix("<![CDATA[")
            .and_then(|t| t.strip_suffix("]]>"))
            .unwrap_or(text)
            .trim(),
    )
}

/// 地址的域名：微信自己的域名（`qq.com` 及其子域）原样，其余归为 `other`。
fn host_of(url: &str) -> Option<&str> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#', ':']).next()?;
    let ours = host == "qq.com" || host.ends_with(".qq.com");
    Some(if ours { host } else { "other" })
}

#[derive(Default)]
struct Kind {
    n: u64,
    /// `local_type` 的高 32 位存的 `<type>`（49 本身为 0）到条数：与 XML 里第一个 `<type>` 不同时，
    /// 那个 `<type>` 属于 `<appmsg>` 里的别的元素。
    kept: BTreeMap<i64, u64>,
    /// 带 `<refermsg>`（回复别的消息）的条数。
    replies: u64,
    /// 元素名到带值的条数。
    filled: BTreeMap<String, u64>,
    titles: Vec<i64>,
    descriptions: Vec<i64>,
    /// 地址元素到域名到条数。
    hosts: BTreeMap<&'static str, BTreeMap<String, u64>>,
}

impl Kind {
    /// `xml` 是去掉其中别的消息之后的，`reply` 是原来有没有 `<refermsg>`。
    fn add(&mut self, local_type: i64, xml: &str, reply: bool) {
        self.n += 1;
        *self.kept.entry(local_type >> 32).or_default() += 1;
        self.replies += u64::from(reply);
        for name in element_names(&without_cdata(xml)) {
            if element(xml, &name).is_some_and(|v| !v.is_empty()) {
                *self.filled.entry(name).or_default() += 1;
            }
        }
        let len = |name| {
            element(xml, name)
                .map(|v| i64::try_from(v.chars().count()).unwrap_or(i64::MAX))
                .unwrap_or_default()
        };
        self.titles.push(len("title"));
        self.descriptions.push(len("des"));
        for name in URLS {
            if let Some(host) = element(xml, name).and_then(host_of) {
                *self
                    .hosts
                    .entry(name)
                    .or_default()
                    .entry(host.to_string())
                    .or_default() += 1;
            }
        }
    }

    fn report(&self) -> Value {
        let of = self.n.max(1) as f64;
        let filled: Map<String, Value> = self
            .filled
            .iter()
            .filter(|(_, n)| **n as f64 / of >= NAME_SHARE)
            .map(|(name, n)| (name.clone(), json!(*n as f64 / of)))
            .collect();
        json!({
            "n": self.n,
            "kept_in_local_type": self.kept.iter().map(|(ty, n)| (ty.to_string(), json!(n))).collect::<Map<_, _>>(),
            "replies": self.replies,
            "filled": filled,
            "title_chars": quantiles(self.titles.clone()),
            "des_chars": quantiles(self.descriptions.clone()),
            "hosts": self.hosts,
        })
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: app_type_probe <config.json> <type>...";
    let path = args.next().context(usage)?;
    let types: Vec<i64> = args
        .map(|t| t.parse().with_context(|| format!("{usage}: {t}")))
        .collect::<Result<_>>()?;
    let config = ConfigStore::load(Path::new(&path)).context("read the WeFlow config")?;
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
    account
        .test_connection()
        .context("open configured account")?;
    let mut kinds: BTreeMap<i64, Kind> = BTreeMap::new();
    for (_, parts) in account.message_tables_by_name()? {
        for part in &parts {
            account.with_db(&part.db, |conn| {
                let sql = format!(
                    "select local_type, message_content from \"{}\" where local_type & 4294967295 = 49",
                    part.table
                );
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query([])?;
                while let Some(r) = rows.next()? {
                    let local_type: i64 = r.get(0)?;
                    let xml = column_text(r.get_ref(1)?);
                    let reply = xml.contains("<refermsg");
                    let own = ["refermsg", "patmsg", "recorditem"]
                        .iter()
                        .fold(xml, |xml, name| without(&xml, name));
                    let ty = element(&own, "type").and_then(|t| t.parse::<i64>().ok());
                    if let Some(ty) = ty.filter(|t| types.contains(t)) {
                        kinds.entry(ty).or_default().add(local_type, &own, reply);
                    }
                }
                Ok(())
            })?;
        }
    }
    let out: Map<String, Value> = kinds
        .iter()
        .map(|(ty, kind)| (ty.to_string(), kind.report()))
        .collect();
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_counts_the_filled_elements_and_not_their_values() {
        let mut kind = Kind::default();
        kind.add(
            49,
            "<msg><appmsg><title><![CDATA[ab]]></title><des></des><url>https://y.qq.com/x?a=1</url></appmsg></msg>",
            true,
        );
        kind.add(
            (92 << 32) | 49,
            "<msg><appmsg><title>abc</title><url>https://who.example/x</url></appmsg></msg>",
            false,
        );
        let out = kind.report();
        assert_eq!(out["n"], 2);
        assert_eq!(out["kept_in_local_type"], json!({"0": 1, "92": 1}));
        assert_eq!(out["replies"], 1);
        assert_eq!(out["filled"]["title"], 1.0);
        assert!(out["filled"].get("des").is_none());
        assert_eq!(out["hosts"]["url"], json!({"other": 1, "y.qq.com": 1}));
        assert!(!out.to_string().contains("who.example"), "{out}");
    }

    #[test]
    fn other_messages_inside_are_not_read() {
        let xml = "<msg><appmsg><type>1</type><refermsg><title>q</title></refermsg></appmsg></msg>";
        assert_eq!(
            without(xml, "refermsg"),
            "<msg><appmsg><type>1</type></appmsg></msg>"
        );
    }
}
