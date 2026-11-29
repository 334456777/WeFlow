//! 绑定的 UID 最近发的公开微博，作为 AI 见解的额外上下文。
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use md5::Digest;
use serde_json::Value;

use crate::sync::MutexExt;

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_POSTS: usize = 5;
const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/135.0.0.0 Safari/537.36";
const MOBILE_USER_AGENT: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";

/// 见解的提示词引用的一条微博。
#[derive(Debug, Clone, PartialEq)]
pub struct WeiboPost {
    /// 发布时间，微博给出的原文。
    pub created_at: String,
    /// 微博的文字，不含标记。
    pub text: String,
}

type CacheEntry = (Instant, Vec<WeiboPost>);

fn cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, CacheEntry>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// 把浏览器导出的 JSON cookie 数组或原样的 `Cookie:` 请求头整理成 `Cookie` 请求头的值。
///
/// JSON 中只取域名含 `weibo.com`、`weibo.cn` 或没有域名的项，同名的取最后一个；没有可用的项时返回错误。
fn normalize_cookie_input(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(trimmed) {
        let mut picked: Vec<(String, String)> = Vec::new();
        for e in &entries {
            let name = e
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let value = e
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let domain = e
                .get("domain")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if name.is_empty() || value.is_empty() {
                continue;
            }
            if !domain.is_empty() && !domain.contains("weibo.com") && !domain.contains("weibo.cn") {
                continue;
            }
            match picked.iter_mut().find(|(n, _)| *n == name) {
                Some(slot) => slot.1 = value,
                None => picked.push((name, value)),
            }
        }
        let joined = picked
            .iter()
            .map(|(n, v)| format!("{n}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if joined.is_empty() {
            return Err("no usable Weibo cookie entries found in the cookie JSON".into());
        }
        return Ok(joined);
    }
    let lower = trimmed.to_lowercase();
    let body = if lower.starts_with("cookie:") {
        &trimmed["cookie:".len()..]
    } else {
        trimmed
    };
    Ok(body.trim().to_string())
}

/// 从数字 UID 或 `weibo.com/u/<uid>`、`m.weibo.cn/u/<uid>` 链接中取出 UID，至少 5 位数字。
fn normalize_uid(input: &str) -> Result<String, String> {
    let t = input.trim();
    if t.len() >= 5 && t.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(t.to_string());
    }
    let re = crate::message::xml::rx(r"(?i)(?:weibo\.com|m\.weibo\.cn)/u/(\d{5,})");
    if let Some(c) = re.captures(t) {
        return Ok(c[1].to_string());
    }
    Err("not a Weibo UID; give at least 5 digits, or a link such as weibo.com/u/<uid>".into())
}

/// 去掉微博文字中的零宽字符和 `t.cn` 短链接，把连续的空格合成一个、连续的多个空行合成一个，并去掉首尾空白。
fn sanitize_text(text: &str) -> String {
    let t: String = text
        .chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect();
    let t = crate::message::xml::rx(r"https?://t\.cn/[A-Za-z0-9]+")
        .replace_all(&t, " ")
        .to_string();
    let t = crate::message::xml::rx(r" +")
        .replace_all(&t, " ")
        .to_string();
    let t = crate::message::xml::rx(r"\n{3,}")
        .replace_all(&t, "\n\n")
        .to_string();
    t.trim().to_string()
}

/// 微博的文字，转发的微博带上原文；自己没写文字（或只有默认的「转发微博」）时只写原文。
fn merge_retweet_text(item: &Value) -> String {
    let base = sanitize_text(item.get("text_raw").and_then(Value::as_str).unwrap_or(""));
    let retweet = sanitize_text(
        item.pointer("/retweeted_status/text_raw")
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if retweet.is_empty() {
        return base;
    }
    if base.is_empty() || base == "转发微博" {
        return format!("转发：{retweet}");
    }
    format!("{base}\n\n转发内容：{retweet}")
}

async fn request_json(
    url: &str,
    cookie: Option<&str>,
    referer: &str,
    user_agent: &str,
) -> Result<Value, String> {
    let client = crate::http_client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .get(url)
        .header("Accept", "application/json, text/plain, */*")
        .header("Referer", referer)
        .header("User-Agent", user_agent)
        .header("X-Requested-With", "XMLHttpRequest");
    if let Some(c) = cookie.filter(|c| !c.is_empty()) {
        req = req.header("Cookie", c);
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "Weibo request timed out".to_string()
        } else {
            crate::http_client::failure(e)
        }
    })?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "Weibo API returned an unexpected status {}",
            status.as_u16()
        ));
    }
    let text = resp.text().await.map_err(crate::http_client::failure)?;
    serde_json::from_str(&text).map_err(|_| "Weibo API returned a non-JSON response".to_string())
}

/// 读微博用的两个主机：有 cookie 时读网页版的接口，没有时读移动版的接口。
#[derive(Clone, Copy)]
struct Hosts<'a> {
    /// 网页版，即 `https://weibo.com`。
    desktop: &'a str,
    /// 移动版，即 `https://m.weibo.cn`。
    mobile: &'a str,
}

/// 微博自己的主机（测试换成本机的服务）。
const WEIBO: Hosts<'static> = Hosts {
    desktop: "https://weibo.com",
    mobile: "https://m.weibo.cn",
};

/// 与 JavaScript 的 `encodeURIComponent` 一样编码 `s`。
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

async fn fetch_timeline(hosts: Hosts<'_>, uid: &str, cookie: &str) -> Result<Vec<Value>, String> {
    let v = request_json(
        &format!(
            "{}/ajax/profile/getWaterFallContent?uid={}",
            hosts.desktop,
            enc(uid)
        ),
        Some(cookie),
        &format!("{}/u/{}", hosts.desktop, enc(uid)),
        USER_AGENT,
    )
    .await?;
    match (
        v.get("ok").and_then(Value::as_i64),
        v.pointer("/data/list").and_then(Value::as_array),
    ) {
        (Some(1), Some(list)) => Ok(list.clone()),
        _ => Err("failed to load the Weibo timeline, check that the cookie is still valid".into()),
    }
}

/// 没有 cookie 时从移动版 `m.weibo.cn` 的接口读取 `uid` 的微博列表（容器 ID 为 `107603<uid>`）。
async fn fetch_mobile_timeline(hosts: Hosts<'_>, uid: &str) -> Result<Vec<Value>, String> {
    let container = format!("107603{uid}");
    let v = request_json(
        &format!(
            "{}/api/container/getIndex?type=uid&value={}&containerid={}",
            hosts.mobile,
            enc(uid),
            enc(&container)
        ),
        None,
        &format!("{}/u/{}", hosts.mobile, enc(uid)),
        MOBILE_USER_AGENT,
    )
    .await?;
    let (Some(1), Some(cards)) = (
        v.get("ok").and_then(Value::as_i64),
        v.pointer("/data/cards").and_then(Value::as_array),
    ) else {
        return Err("failed to load the Weibo timeline, try again later".into());
    };
    let mut rows = Vec::new();
    for card in cards {
        if let Some(m) = card.get("mblog").filter(|m| !m.is_null()) {
            rows.push(m.clone());
        }
        for sub in card
            .get("card_group")
            .and_then(Value::as_array)
            .map(|a| a.as_slice())
            .unwrap_or(&[])
        {
            if let Some(m) = sub.get("mblog").filter(|m| !m.is_null()) {
                rows.push(m.clone());
            }
        }
    }
    if rows.is_empty() {
        return Err("this Weibo account has no recent public posts to read".into());
    }
    Ok(rows)
}

async fn fetch_detail(hosts: Hosts<'_>, id: &str, cookie: &str) -> Result<Value, String> {
    let v = request_json(
        &format!(
            "{}/ajax/statuses/show?id={}&isGetLongText=true",
            hosts.desktop,
            enc(id)
        ),
        Some(cookie),
        &format!("{}/detail/{}", hosts.desktop, enc(id)),
        USER_AGENT,
    )
    .await?;
    if v.get("id").is_none_or(|x| x.is_null()) && v.get("idstr").is_none_or(|x| x.is_null()) {
        return Err("failed to load the Weibo post".into());
    }
    Ok(v)
}

/// 字符串原样返回，数字转成文字，其他为空。
fn js_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 读取 UID 最近的微博（1～5 条），按（UID、条数、cookie）缓存 30 分钟。
///
/// 有 cookie 时读 `weibo.com` 的接口，长微博另取全文；没有时读移动版的接口。
///
/// # Errors
/// UID 或 cookie 无效、请求失败，或者微博的回答不是预期的格式时，返回原因。
pub async fn fetch_recent_posts(
    uid_input: &str,
    cookie_input: &str,
    requested_count: i64,
) -> Result<Vec<WeiboPost>, String> {
    fetch_recent_posts_from(WEIBO, uid_input, cookie_input, requested_count).await
}

/// 同 [`fetch_recent_posts`]，从 `hosts` 读取。
async fn fetch_recent_posts_from(
    hosts: Hosts<'_>,
    uid_input: &str,
    cookie_input: &str,
    requested_count: i64,
) -> Result<Vec<WeiboPost>, String> {
    let uid = normalize_uid(uid_input)?;
    let cookie = normalize_cookie_input(cookie_input)?;
    let has_cookie = !cookie.is_empty();
    let count = usize::try_from(requested_count)
        .unwrap_or(0)
        .clamp(1, MAX_POSTS);
    let cookie_hash: String = md5::Md5::digest(if has_cookie {
        cookie.as_bytes()
    } else {
        b"__no_cookie_mobile__"
    })
    .iter()
    .map(|b| format!("{b:02x}"))
    .collect();
    let key = format!("{uid}:{count}:{cookie_hash}");
    if let Some((at, posts)) = cache().lock_or_panic().get(&key) {
        if at.elapsed() < CACHE_TTL {
            return Ok(posts.clone());
        }
    }
    let raw = if has_cookie {
        fetch_timeline(hosts, &uid, &cookie).await?
    } else {
        fetch_mobile_timeline(hosts, &uid).await?
    };
    let mut posts = Vec::new();
    for item in &raw {
        if posts.len() >= count {
            break;
        }
        let id = {
            let s = js_string(item.get("idstr"));
            if s.is_empty() {
                js_string(item.get("id"))
            } else {
                s
            }
            .trim()
            .to_string()
        };
        if id.is_empty() {
            continue;
        }
        let mut text = merge_retweet_text(item);
        if item.get("isLongText").and_then(Value::as_bool) == Some(true) && has_cookie {
            if let Ok(detail) = fetch_detail(hosts, &id, &cookie).await {
                text = merge_retweet_text(&detail);
            }
        }
        let text = sanitize_text(&text);
        if text.is_empty() {
            continue;
        }
        posts.push(WeiboPost {
            created_at: js_string(item.get("created_at")),
            text,
        });
    }
    cache()
        .lock_or_panic()
        .insert(key, (Instant::now(), posts.clone()));
    Ok(posts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_input_accepts_headers_and_browser_json() {
        assert_eq!(
            normalize_cookie_input("  Cookie: a=1; b=2 ").unwrap(),
            "a=1; b=2"
        );
        assert_eq!(normalize_cookie_input("").unwrap(), "");
        let json = r#"[{"domain":".weibo.com","name":"SUB","value":"x"},{"domain":"example.com","name":"evil","value":"y"},{"name":"SUB","value":"z"},{"name":"","value":"q"}]"#;
        assert_eq!(normalize_cookie_input(json).unwrap(), "SUB=z");
        assert!(
            normalize_cookie_input(r#"[{"domain":"example.com","name":"a","value":"b"}]"#).is_err()
        );
    }

    #[test]
    fn uids_come_from_digits_or_profile_links() {
        assert_eq!(normalize_uid("1234567890").unwrap(), "1234567890");
        assert_eq!(
            normalize_uid("https://weibo.com/u/7654321").unwrap(),
            "7654321"
        );
        assert_eq!(normalize_uid("m.weibo.cn/u/55555").unwrap(), "55555");
        assert!(normalize_uid("1234").is_err());
        assert!(normalize_uid("abc").is_err());
    }

    #[test]
    fn post_text_is_cleaned_and_retweets_merged() {
        assert_eq!(
            sanitize_text("hi\u{200b} http://t.cn/AbC123   there\n\n\n\nend"),
            "hi there\n\nend"
        );
        let item = serde_json::json!({ "text_raw": "转发微博", "retweeted_status": { "text_raw": "original" } });
        assert_eq!(merge_retweet_text(&item), "转发：original");
        let item =
            serde_json::json!({ "text_raw": "mine", "retweeted_status": { "text_raw": "theirs" } });
        assert_eq!(merge_retweet_text(&item), "mine\n\n转发内容：theirs");
        assert_eq!(
            merge_retweet_text(&serde_json::json!({ "text_raw": "solo" })),
            "solo"
        );
    }

    /// 本机服务上的两个「微博」：`base` 同时充当网页版和移动版。
    fn hosts(base: &str) -> Hosts<'_> {
        Hosts {
            desktop: base,
            mobile: base,
        }
    }

    /// 有 cookie 时读网页版的接口，带着 cookie 和网页的请求头；长微博另取全文，取不到时用列表里的文字；
    /// 没有 ID 或没有文字的跳过，最多 5 条；结果缓存起来，同样的请求只访问一次微博。
    #[tokio::test]
    async fn posts_come_from_the_web_api_with_the_cookie_and_long_texts_in_full() {
        let list = serde_json::json!({ "ok": 1, "data": { "list": [
            { "idstr": "100", "text_raw": "first\u{200b} http://t.cn/AbC12", "created_at": "Mon Nov 27 10:00:00 +0800 2023" },
            { "id": 200, "isLongText": true, "text_raw": "cut sho" },
            { "idstr": "", "text_raw": "no id" },
            { "idstr": "300", "isLongText": true, "text_raw": "kept short" },
            { "idstr": "400", "text_raw": "转发微博", "retweeted_status": { "text_raw": "the original" } },
            { "idstr": "500", "text_raw": "   " },
            { "idstr": "600", "text_raw": "sixth" },
            { "idstr": "700", "text_raw": "seventh" }
        ] } });
        let (base, seen) = crate::test_http::serve(vec![
            (
                "/ajax/profile/getWaterFallContent?uid=1234567",
                "200 OK",
                list.to_string().into_bytes(),
            ),
            (
                "/ajax/statuses/show?id=200&",
                "200 OK",
                br#"{"id":200,"text_raw":"the whole long text"}"#.to_vec(),
            ),
        ]);
        let cookie = r#"[{"domain":".weibo.com","name":"SUB","value":"abc"}]"#;
        let posts = fetch_recent_posts_from(hosts(&base), "weibo.com/u/1234567", cookie, 99)
            .await
            .unwrap();
        let texts: Vec<&str> = posts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "first",
                "the whole long text",
                "kept short",
                "转发：the original",
                "sixth"
            ]
        );
        assert_eq!(posts[0].created_at, "Mon Nov 27 10:00:00 +0800 2023");
        let first = seen.lock().unwrap()[0].clone();
        assert_eq!(first.header("cookie"), Some("SUB=abc"));
        assert_eq!(
            first.header("referer"),
            Some(format!("{base}/u/1234567").as_str())
        );
        assert_eq!(first.header("x-requested-with"), Some("XMLHttpRequest"));
        assert!(first.header("user-agent").unwrap().contains("Windows NT"));
        let asked = seen.lock().unwrap().len();
        assert_eq!(asked, 3, "the list and the two long posts");

        let again = fetch_recent_posts_from(hosts(&base), "1234567", "Cookie: SUB=abc", 99)
            .await
            .unwrap();
        assert_eq!(again, posts);
        assert_eq!(seen.lock().unwrap().len(), asked, "from the cache");
        let one = fetch_recent_posts_from(hosts(&base), "1234567", "SUB=abc", 0)
            .await
            .unwrap();
        assert_eq!(one.len(), 1, "at least one post is asked for");
    }

    /// 没有 cookie 时读移动版的接口：容器 ID 为 `107603<uid>`，卡片和卡片组里的微博都算，不带 cookie。
    #[tokio::test]
    async fn without_a_cookie_posts_come_from_the_mobile_api() {
        let cards = serde_json::json!({ "ok": 1, "data": { "cards": [
            { "mblog": { "id": "m1", "text_raw": "from the phone", "isLongText": true } },
            { "card_group": [ { "mblog": { "idstr": "m2", "text_raw": "in a group" } }, { "mblog": null } ] },
            { "mblog": null }
        ] } });
        let (base, seen) = crate::test_http::serve(vec![(
            "/api/container/getIndex?type=uid&value=7654321&containerid=1076037654321",
            "200 OK",
            cards.to_string().into_bytes(),
        )]);
        let posts = fetch_recent_posts_from(hosts(&base), "7654321", "", 5)
            .await
            .unwrap();
        let texts: Vec<&str> = posts.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, ["from the phone", "in a group"]);
        let request = seen.lock().unwrap()[0].clone();
        assert_eq!(request.header("cookie"), None);
        assert!(request.header("user-agent").unwrap().contains("iPhone"));
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "no full text without a cookie"
        );
    }

    /// 微博回答错误、不是 JSON、说读取失败或没有可读的微博时，报告的原因各不相同；UID 和 cookie 不对时不发请求。
    #[tokio::test]
    async fn each_way_of_failing_says_why() {
        let (base, seen) = crate::test_http::serve(vec![
            (
                "/ajax/profile/getWaterFallContent?uid=5555501",
                "500 Internal Server Error",
                Vec::new(),
            ),
            (
                "/ajax/profile/getWaterFallContent?uid=6666601",
                "200 OK",
                b"<html>login</html>".to_vec(),
            ),
            (
                "/ajax/profile/getWaterFallContent?uid=7777701",
                "200 OK",
                br#"{"ok":0}"#.to_vec(),
            ),
            (
                "/api/container/getIndex?type=uid&value=8888801&",
                "200 OK",
                br#"{"ok":1,"data":{"cards":[{"card_type":11}]}}"#.to_vec(),
            ),
            (
                "/api/container/getIndex?type=uid&value=9999901&",
                "200 OK",
                br#"{"ok":0}"#.to_vec(),
            ),
        ]);
        let fails = |uid: &'static str, cookie: &'static str| {
            let base = base.clone();
            async move {
                fetch_recent_posts_from(hosts(&base), uid, cookie, 3)
                    .await
                    .unwrap_err()
            }
        };
        assert_eq!(
            fails("5555501", "SUB=a").await,
            "Weibo API returned an unexpected status 500"
        );
        assert_eq!(
            fails("6666601", "SUB=a").await,
            "Weibo API returned a non-JSON response"
        );
        assert_eq!(
            fails("7777701", "SUB=a").await,
            "failed to load the Weibo timeline, check that the cookie is still valid"
        );
        assert_eq!(
            fails("8888801", "").await,
            "this Weibo account has no recent public posts to read"
        );
        assert_eq!(
            fails("9999901", "").await,
            "failed to load the Weibo timeline, try again later"
        );
        let asked = seen.lock().unwrap().len();
        assert!(fails("abc", "").await.starts_with("not a Weibo UID"));
        let no_entries = r#"[{"domain":"example.com","name":"a","value":"b"}]"#;
        assert!(fails("1111101", no_entries)
            .await
            .contains("no usable Weibo cookie"));
        assert_eq!(seen.lock().unwrap().len(), asked);

        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let gone = format!("http://127.0.0.1:{port}");
        let refused = fetch_recent_posts_from(hosts(&gone), "2222201", "", 3)
            .await
            .unwrap_err();
        assert!(refused.starts_with("error sending request"), "{refused}");
    }
}
