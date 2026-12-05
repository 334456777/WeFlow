//! 朋友圈中网络和数据库以外的部分：补全时间线、解析 XML、生成 HTML 导出、判断媒体的类型和解密评论表情。
//! 网络和数据库的访问在 `services/sns.rs`。

use aes::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyInit, KeyIvInit};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes128Gcm, Aes256Gcm, Nonce};
use md5::{Digest, Md5};
use serde_json::Value;

use crate::api::js_parse_int;
use crate::contract::{SnsComment, SnsEmoji, SnsLivePhoto, SnsLocation, SnsMedia, SnsPost};
use crate::image::ImageFormat;
use crate::message::xml::{element_text, rx};

// ───────────────────────── 与 JavaScript 行为一致的小函数 ─────────────────────────

/// 是字符串且去掉首尾空白后不为空时为去掉空白的文字，否则为 `None`，即 JavaScript 的
/// `typeof value === 'string' && trim().length > 0 ? trimmed : undefined`。
pub fn to_optional_string(v: Option<&Value>) -> Option<String> {
    let t = v?.as_str()?.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn opt_str(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// 与 JavaScript 的 `parseFloat` 一样读取开头的数字部分；读不出有限的数时为 `None`。
pub fn parse_float(s: &str) -> Option<f64> {
    let m = rx(r"^\s*[+-]?(?:\d+\.?\d*(?:[eE][+-]?\d+)?|\.\d+(?:[eE][+-]?\d+)?)").find(s)?;
    m.as_str()
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())
}

/// 按 JavaScript 写 JSON 的方式表示一个数：整数写成整数。
fn json_number(f: f64) -> Option<serde_json::Number> {
    if f.fract() == 0.0 && f.abs() < 9.0e15 {
        Some(crate::num::saturating_i64(f).into())
    } else {
        serde_json::Number::from_f64(f)
    }
}

/// 去掉 CDATA 标记，CDATA 之外的实体解码一次（包括数字实体）；CDATA 里的原样（#1572）。
fn decode_xml_text(text: &str) -> String {
    element_text(text).into_owned()
}

/// 元素的文字经 [`decode_xml_text`] 解码后去掉首尾空白。
fn decode_trimmed(text: &str) -> String {
    decode_xml_text(text).trim().to_string()
}

// ───────────────────────── 地址和 MIME 类型 ─────────────────────────

/// 修正媒体地址：`http://` 改为 `https://`；图片地址末尾的 `/150` 改为 `/0`，取得原图；
/// 有 token 且地址中还没有 `token=` 时加上 `token=<token>&idx=1`，视频的 token 放在其他查询参数之前。
fn fix_sns_url(url: &str, token: Option<&str>, is_video: bool) -> String {
    if url.is_empty() {
        return url.to_string();
    }
    let mut fixed = url.replacen("http://", "https://", 1);
    if !is_video {
        fixed = rx(r"/150($|\?)").replace(&fixed, "/0$1").to_string();
    }
    let token = match token {
        Some(t) if !t.is_empty() => t,
        _ => return fixed,
    };
    if fixed.contains("token=") {
        return fixed;
    }
    if is_video {
        let mut parts = fixed.split('?');
        let base = parts.next().unwrap_or("");
        let existing = parts.next().map(|p| format!("&{p}")).unwrap_or_default();
        return format!("{base}?token={token}&idx=1{existing}");
    }
    let connector = if fixed.contains('?') { '&' } else { '?' };
    format!("{fixed}{connector}token={token}&idx=1")
}

/// `url` 是否是微信朋友圈媒体服务器的 https 地址。
///
/// 图片在 `*.qpic.cn`（海外账号在 `*.c2c.wechat.com`），视频和封面在 `*.video.qq.com` 和 `*.tc.qq.com`。
/// 为网页取媒体的路由只接受这些地址，所以不能被用来访问网页给出的任意地址。
pub fn is_wechat_media_url(url: &str) -> bool {
    const SERVERS: &[&str] = &[".qpic.cn", ".wechat.com", ".video.qq.com", ".tc.qq.com"];
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && SERVERS.iter().any(|s| host.ends_with(s))
}

/// 朋友圈的地址指向的是否是视频，而不是图片或视频封面（`vweixinthumb`）。
pub fn is_video_url(url: &str) -> bool {
    if url.is_empty() || url.contains("vweixinthumb") {
        return false;
    }
    url.contains("snsvideodownload") || url.contains("video") || url.contains(".mp4")
}

/// 按开头的字节判断 `buf` 的 MIME 类型：图片的类型，其他 ISO 媒体文件为 `video/mp4`，
/// 否则为 `fallback`（`fallback` 含 `video` 或 `mp4` 时为 `video/mp4`）。
pub fn detect_image_mime(buf: &[u8], fallback: &str) -> String {
    if buf.len() < 4 {
        return fallback.to_string();
    }
    if let Some(format) = ImageFormat::of(buf) {
        return format.mime().into();
    }
    if buf[0] == 0x42 && buf[1] == 0x4d {
        return "image/bmp".into();
    }
    if buf.len() > 12 && &buf[4..8] == b"ftyp" {
        let window = String::from_utf8_lossy(&buf[8..buf.len().min(64)]).to_lowercase();
        if window.contains("avif") || window.contains("avis") {
            return "image/avif".into();
        }
        if ["heic", "heix", "hevc", "hevx", "mif1", "msf1"]
            .iter()
            .any(|k| window.contains(k))
        {
            return "image/heic".into();
        }
        return "video/mp4".into();
    }
    if fallback.contains("video") || fallback.contains("mp4") {
        return "video/mp4".into();
    }
    fallback.to_string()
}

/// `buf` 是否以有效的图片文件头开头（包括 AVIF、HEIC），用来检查表情的数据。
pub fn is_valid_image_buffer(buf: &[u8]) -> bool {
    if buf.len() < 12 {
        return false;
    }
    if ImageFormat::of(buf).is_some() {
        return true;
    }
    if &buf[4..8] == b"ftyp" {
        let window = String::from_utf8_lossy(&buf[8..buf.len().min(64)]).to_lowercase();
        return [
            "avif", "avis", "heic", "heix", "hevc", "hevx", "mif1", "msf1",
        ]
        .iter()
        .any(|k| window.contains(k));
    }
    false
}

/// 保存表情用的扩展名：它的图片格式的扩展名，不是 GIF、PNG、JPEG、WebP 之一时为 `.gif`。
pub fn image_ext_from_buffer(buf: &[u8]) -> &'static str {
    ImageFormat::of(buf).map_or(".gif", ImageFormat::extension)
}

// ───────────────────────── 解析 XML ─────────────────────────

/// XML 中 `<enc key="…">` 给出的视频密钥（十进制数字）。
fn extract_video_key(xml: &str) -> Option<String> {
    if xml.is_empty() {
        return None;
    }
    rx(r#"(?i)<enc\s+key="(\d+)""#)
        .captures(xml)
        .map(|c| c[1].to_string())
}

/// `block` 中正则 `pattern` 第一次匹配的第一个捕获组。
fn tag_value(block: &str, pattern: &str) -> Option<String> {
    rx(pattern).captures(block).map(|c| c[1].to_string())
}

/// 动态 XML 中的评论，包括表情和回复的对象。只保留有昵称、又有文字或表情的评论；
/// 没有 ID 的评论生成一个 `cmt_<毫秒>_<序号>`。
pub fn parse_comments_from_xml(xml: &str) -> Vec<SnsComment> {
    if xml.is_empty() {
        return Vec::new();
    }
    let list_patterns = [
        r"(?is)<CommentUserList>(.*?)</CommentUserList>",
        r"(?is)<commentList>(.*?)</commentList>",
        r"(?is)<comment_user_list>(.*?)</comment_user_list>",
    ];
    let list = match list_patterns.iter().find_map(|p| rx(p).captures(xml)) {
        Some(c) => c[1].to_string(),
        None => return Vec::new(),
    };

    let mut items: Vec<SnsComment> = Vec::new();
    let item_re = rx(
        r"(?is)<(?:CommentUser|comment|user_comment)>(.*?)</(?:CommentUser|comment|user_comment)>",
    );
    for m in item_re.captures_iter(&list) {
        let c = &m[1];
        let id = tag_value(
            c,
            r"(?is)<(?:cmtid|commentId|comment_id|id)>([^<]*)</(?:cmtid|commentId|comment_id|id)>",
        );
        let username = tag_value(c, r"(?is)<username>([^<]*)</username>");
        let nickname = tag_value(c, r"(?is)<nickname>([^<]*)</nickname>");
        let content = tag_value(c, r"(?is)<content>([^<]*)</content>");
        let ref_id = tag_value(
            c,
            r"(?is)<(?:refCommentId|replyCommentId|ref_comment_id)>([^<]*)</(?:refCommentId|replyCommentId|ref_comment_id)>",
        );
        let ref_nick = tag_value(
            c,
            r"(?is)<(?:refNickname|replyNickname)>([^<]*)</(?:refNickname|replyNickname)>",
        );
        let ref_user = tag_value(c, r"(?is)<ref_username>([^<]*)</ref_username>");

        let mut emojis = Vec::new();
        for em in rx(r"(?is)<emojiinfo>(.*?)</emojiinfo>").captures_iter(c) {
            let ex = &em[1];
            let url_raw = tag_value(ex, r"(?is)<extern_url>([^<]*)</extern_url>")
                .or_else(|| tag_value(ex, r"(?is)<cdn_url>([^<]*)</cdn_url>"))
                .or_else(|| tag_value(ex, r"(?is)<url>([^<]*)</url>"));
            let md5 = tag_value(ex, r"(?is)<md5>([^<]*)</md5>");
            let w = tag_value(ex, r"(?is)<width>([^<]*)</width>");
            let h = tag_value(ex, r"(?is)<height>([^<]*)</height>");
            let enc = tag_value(ex, r"(?is)<encrypt_url>([^<]*)</encrypt_url>");
            let aes = tag_value(ex, r"(?is)<aes_key>([^<]*)</aes_key>");
            let url = url_raw.map(|u| decode_trimmed(&u)).unwrap_or_default();
            let encrypt_url = enc.map(|u| decode_trimmed(&u));
            let aes_key = aes.map(|a| a.trim().to_string());
            if !url.is_empty() || encrypt_url.as_deref().is_some_and(|u| !u.is_empty()) {
                emojis.push(SnsEmoji {
                    url,
                    md5: md5.map(|m| m.trim().to_string()).unwrap_or_default(),
                    width: w.and_then(|w| js_parse_int(&w)),
                    height: h.and_then(|h| js_parse_int(&h)),
                    encrypt_url: encrypt_url.filter(|e| !e.is_empty()),
                    aes_key: aes_key.filter(|a| !a.is_empty()),
                });
            }
        }

        if nickname.is_some() && (content.is_some() || !emojis.is_empty()) {
            let ref_id = ref_id.map(|r| r.trim().to_string()).unwrap_or_default();
            items.push(SnsComment {
                // 没有 ID 的评论按它在这条动态里的序号得出 ID：同一段 XML 每次解析都相同（#1454）
                id: id
                    .map(|i| i.trim().to_string())
                    .unwrap_or_else(|| format!("cmt_{}", items.len())),
                nickname: nickname.map(|n| decode_trimmed(&n)).unwrap_or_default(),
                username: username.map(|u| u.trim().to_string()),
                content: content.map(|c| decode_trimmed(&c)).unwrap_or_default(),
                ref_comment_id: if ref_id == "0" { String::new() } else { ref_id },
                ref_username: ref_user.map(|u| u.trim().to_string()),
                ref_nickname: ref_nick.map(|n| decode_trimmed(&n)),
                emojis,
            });
        }
    }

    // 第二遍：按 `ref_username` 补上被回复者的昵称
    let user_map: std::collections::HashMap<String, String> = items
        .iter()
        .filter_map(|c| match (&c.username, c.nickname.as_str()) {
            (Some(u), n) if !u.is_empty() && !n.is_empty() => Some((u.clone(), n.to_string())),
            _ => None,
        })
        .collect();
    for c in &mut items {
        if c.ref_nickname.as_deref().is_none_or(str::is_empty) && !c.ref_comment_id.is_empty() {
            if let Some(ru) = c.ref_username.as_deref().filter(|u| !u.is_empty()) {
                c.ref_nickname = user_map.get(ru).cloned();
            }
        }
    }

    items
}

/// 动态 XML 中写的一个点赞者。
#[derive(Clone, Debug, Default)]
pub struct LikeUser {
    /// 点赞者的 wxid；XML 中没有时为 `None`。
    pub username: Option<String>,
    /// 点赞者的昵称；XML 中没有时为 `None`。
    pub nickname: Option<String>,
}

/// XML 中点赞列表元素的内容。
fn like_list(xml: &str) -> Option<String> {
    [
        r"(?is)<LikeUserList>(.*?)</LikeUserList>",
        r"(?is)<likeList>(.*?)</likeList>",
        r"(?is)<like_user_list>(.*?)</like_user_list>",
    ]
    .iter()
    .find_map(|p| rx(p).captures(xml))
    .map(|c| c[1].to_string())
}

/// 点赞列表中一项的正则。
const LIKE_ITEM: &str = r"(?is)<(?:LikeUser|user_comment)>(.*?)</(?:LikeUser|user_comment)>";

/// 动态 `xml` 的点赞者，按 XML 中的顺序；没有列出时为空。
pub fn parse_like_users_from_xml(xml: &str) -> Vec<LikeUser> {
    if xml.is_empty() {
        return Vec::new();
    }
    let Some(list) = like_list(xml) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in rx(LIKE_ITEM).captures_iter(&list) {
        let block = &m[1];
        let username =
            tag_value(block, r"(?is)<username>([^<]*)</username>").and_then(|u| opt_str(&u));
        let nickname = tag_value(block, r"(?is)<nickname>([^<]*)</nickname>")
            .and_then(|n| opt_str(&decode_xml_text(&n)));
        if username.is_some() || nickname.is_some() {
            out.push(LikeUser { username, nickname });
        }
    }
    out
}

// ───────────────────────── 位置 ─────────────────────────

/// 动态的 `<location>`：先读属性，再读子元素；什么都没写时为 `None`。
fn parse_location_from_xml(xml: &str) -> Option<SnsLocation> {
    if xml.is_empty() {
        return None;
    }
    let attrs = rx(r"(?i)<location\b([^>]*)>")
        .captures(xml)
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    let read_attr = |name: &str| -> Option<String> {
        // 按完整的名字读：`y` 不是 `city`、`country` 的值（#1557）
        let (_, value) =
            crate::xml::attributes(&attrs).find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        opt_str(&decode_xml_text(value))
    };
    let read_tag = |name: &str| -> Option<String> {
        let re = rx(&format!(r"(?i)<{0}>([\s\S]*?)</{0}>", regex::escape(name)));
        let m = re.captures(xml)?;
        if m[1].is_empty() {
            return None;
        }
        opt_str(&decode_xml_text(&m[1]))
    };
    let first = |names: &[&str]| -> Option<String> {
        for n in names {
            if let Some(v) = read_attr(n) {
                return Some(v);
            }
        }
        for n in names {
            if let Some(v) = read_tag(n) {
                return Some(v);
            }
        }
        None
    };
    // 与桌面版 JavaScript 的顺序相同：attr(a) || attr(b) || tag(a) || tag(b)
    let num = |names: &[&str]| {
        first(names)
            .and_then(|s| parse_float(&s))
            .and_then(json_number)
    };
    let location = SnsLocation {
        latitude: num(&["latitude", "x"]),
        longitude: num(&["longitude", "y"]),
        city: first(&["city"]),
        country: first(&["country"]),
        poi_name: first(&["poiName", "poiname"]),
        poi_address: first(&["poiAddress", "poiaddress"]),
        poi_address_name: first(&["poiAddressName", "poiaddressname"]),
        label: first(&["label"]),
    };
    let said = location.latitude.is_some()
        || location.longitude.is_some()
        || [
            &location.city,
            &location.country,
            &location.poi_name,
            &location.poi_address,
            &location.poi_address_name,
            &location.label,
        ]
        .iter()
        .any(|v| v.is_some());
    said.then_some(location)
}

// ───────────────────────── 补全时间线 ─────────────────────────

/// 时间线从联系人中得到的发布者信息。
#[derive(Clone, Debug, Default)]
pub struct CachedContact {
    /// WeFlow 的联系人缓存中的名称。
    pub display_name: Option<String>,
    /// 头像的地址。
    pub avatar_url: Option<String>,
}

/// 补全读到的一条动态：修正媒体的地址并配上密钥，从 XML 中读出评论和位置，从 `contact` 中取发布者的名称和头像。
pub fn enrich_post(post: weflow_native::sns::SnsPost, contact: Option<&CachedContact>) -> SnsPost {
    let is_video_post = post.kind == 15;
    let video_key = extract_video_key(&post.raw_xml).or_else(|| post.video_key.clone());
    let media = post
        .media
        .into_iter()
        .map(|m| {
            // 其他类型的动态中的视频（类型为 1 的行中有视频）也用动态的视频密钥解开：
            // 它自己的密钥既解不开视频，也解不开封面（#202）
            let is_video = is_video_post || is_video_url(&m.url);
            let live_photo = m.live_photo.map(|lp| SnsLivePhoto {
                url: fix_sns_url(&lp.url, lp.token.as_deref(), true),
                thumb: fix_sns_url(&lp.thumb, lp.token.as_deref(), false),
                key: video_key.clone().or(lp.key).or_else(|| m.key.clone()),
                token: lp.token,
                md5: lp.md5,
                enc_idx: lp.enc_idx,
                raw_url: None,
                raw_thumb: None,
                resolved_url: None,
                resolved_thumb_url: None,
                proxy_url: None,
                proxy_thumb_url: None,
            });
            SnsMedia {
                url: fix_sns_url(&m.url, m.token.as_deref(), is_video_post),
                thumb: fix_sns_url(&m.thumb, m.token.as_deref(), false),
                md5: m.md5,
                key: if is_video {
                    video_key.clone().or(m.key)
                } else {
                    m.key
                },
                token: m.token,
                enc_idx: m.enc_idx,
                raw_url: None,
                raw_thumb: None,
                resolved_url: None,
                resolved_thumb_url: None,
                proxy_url: None,
                proxy_thumb_url: None,
                live_photo,
            }
        })
        .collect();
    let nickname = contact
        .and_then(|c| c.display_name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| post.username.clone());
    SnsPost {
        comments: parse_comments_from_xml(&post.raw_xml),
        location: parse_location_from_xml(&post.raw_xml),
        id: post.id,
        tid: post.tid,
        username: post.username,
        nickname,
        create_time: post.create_time,
        content_desc: post.content_desc,
        kind: post.kind,
        raw_xml: post.raw_xml,
        media,
        likes: post.likes,
        video_key: post.video_key,
        avatar_url: contact.and_then(|c| c.avatar_url.clone()),
    }
}

/// 导出时为动态的一个媒体保存在旁边的文件：图片或视频，以及实况照片的视频。
#[derive(Clone, Debug, Default)]
pub struct SavedMedia {
    /// 图片或视频，相对网页的路径；没有保存时为 `None`。
    pub file: Option<String>,
    /// 实况照片的视频，相对网页的路径；没有或没有保存时为 `None`。
    pub live: Option<String>,
}

// ───────────────────────── HTML 导出 ─────────────────────────

/// 解码后的位置文字，连续的空白合成一个空格，并去掉首尾空白。
fn normalize_location_text(v: Option<&String>) -> String {
    rx(r"\s+")
        .replace_all(&decode_xml_text(v.map_or("", String::as_str)), " ")
        .trim()
        .to_string()
}

/// 网页上显示的位置：POI 名称、地址名称、标签、地址中第一个不为空的，后面加上 ` · <国家> <城市>`（已经包含时不加）；
/// 只有国家和城市时只写它们。
fn resolve_location_text(location: Option<&SnsLocation>) -> String {
    let Some(loc) = location else {
        return String::new();
    };
    let primary = [
        &loc.poi_name,
        &loc.poi_address_name,
        &loc.label,
        &loc.poi_address,
    ]
    .iter()
    .map(|v| normalize_location_text(v.as_ref()))
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let region = [&loc.country, &loc.city]
        .iter()
        .map(|v| normalize_location_text(v.as_ref()))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if !primary.is_empty() && !region.is_empty() && !primary.contains(&region) {
        return format!("{primary} · {region}");
    }
    if primary.is_empty() {
        region
    } else {
        primary
    }
}

/// 与 `toLocaleString('zh-CN')` 相同的写法，如 `2026/9/30 15:04:05`。
fn zh_locale_string(dt: chrono::DateTime<chrono::Local>) -> String {
    use chrono::{Datelike, Timelike};
    format!(
        "{}/{}/{} {:02}:{:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

/// Unix 秒 `ts` 的本地时间，写法与 `toLocaleString('zh-CN')` 相同，如 `2026/9/30 15:04:05`；
/// 不是有效的时间时为空。
pub fn zh_locale_from_ts(ts: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(zh_locale_string)
        .unwrap_or_default()
}

/// `posts` 的 HTML 页面（见 [`crate::export_msg::MomentsPage`]）。
///
/// `saved` 按动态、按媒体给出保存的媒体文件，`avatars` 按用户名给出保存的头像，都是相对网页的路径。
///
/// # Errors
/// 写出页面失败时。
pub fn generate_html(
    posts: &[SnsPost],
    saved: &[Vec<SavedMedia>],
    keyword: Option<&str>,
    avatars: &std::collections::HashMap<String, String>,
) -> std::io::Result<Vec<u8>> {
    use crate::export_msg::{MomentComment, MomentMedia, MomentMediaKind, MomentPost, MomentsPage};
    let mut page = MomentsPage::new(
        keyword.map(str::to_string),
        chrono::Local::now().timestamp(),
    );
    for (i, post) in posts.iter().enumerate() {
        let u = page.user(
            &post.username,
            &post.nickname,
            avatars.get(&post.username).map(String::as_str),
        );
        let media = post
            .media
            .iter()
            .enumerate()
            .map(|(j, m)| {
                let copy = saved.get(i).and_then(|s| s.get(j));
                let kind = if is_video_url(&m.url) {
                    MomentMediaKind::Video
                } else {
                    MomentMediaKind::Picture
                };
                MomentMedia::new(
                    kind,
                    copy.and_then(|c| c.file.as_deref()),
                    &m.url,
                    copy.and_then(|c| c.live.as_deref()),
                )
            })
            .collect();
        // 回复写了回复谁，或者只写了回复的评论：这时取那条评论的作者
        let answered = |c: &SnsComment| {
            c.ref_nickname
                .clone()
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    let id = c.ref_comment_id.as_str();
                    (!id.is_empty() && id != "0")
                        .then(|| post.comments.iter().find(|o| o.id == id))
                        .flatten()
                        .map(|o| o.nickname.clone())
                })
        };
        let cmts = post
            .comments
            .iter()
            .map(|c| MomentComment {
                name: c.nickname.clone(),
                text: c.content.clone(),
                to: answered(c),
            })
            .collect();
        page.posts.push(MomentPost {
            t: post.create_time,
            u,
            text: post.content_desc.clone(),
            loc: resolve_location_text(post.location.as_ref()),
            media,
            likes: post.likes.clone(),
            cmts,
        });
    }
    let mut html = Vec::new();
    page.write(&mut html)?;
    Ok(html)
}

// ───────────────────────── 表情的解密 ─────────────────────────

fn md5_bytes(data: &[u8]) -> Vec<u8> {
    let mut h = Md5::new();
    h.update(data);
    h.finalize().to_vec()
}

/// 宽松的 base64 解码：与 Node 的 `Buffer.from(x, 'base64')` 一样跳过不认识的字符，遇到 `=` 停止；
/// 也接受 URL 安全的 `-` 和 `_`。
pub fn lenient_base64(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in input.chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => break,
            _ => continue,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

/// 依次尝试的 AES 密钥：前 32 个十六进制字符解码出的 16 字节和这 32 个字符本身、密钥文字的前 16 字节、
/// 密钥文字的 MD5，以及按 base64 解码出的前 16 字节。
fn build_key_tries(aes_key: &str) -> Vec<Vec<u8>> {
    let mut tries = Vec::new();
    let hex: String = aes_key.chars().filter(|c| !c.is_whitespace()).collect();
    if hex.len() >= 32 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let first32 = &hex.as_bytes()[..32];
        tries.extend(weflow_native::hex::decode(first32));
        tries.push(first32.to_vec());
    }
    if aes_key.chars().count() >= 16 {
        let bytes = aes_key.as_bytes();
        tries.push(bytes[..16.min(bytes.len())].to_vec());
    }
    tries.push(md5_bytes(aes_key.as_bytes()));
    let b64 = lenient_base64(aes_key);
    if b64.len() >= 16 {
        tries.push(b64[..16].to_vec());
    }
    tries
}

/// 把 `data` 分别按 zlib 和 gzip 解压的结果，解不开的不算。
fn inflate_variants(data: &[u8]) -> Vec<Vec<u8>> {
    use flate2::read::{GzDecoder, ZlibDecoder};
    use std::io::Read;
    let mut out = Vec::new();
    let mut buf = Vec::new();
    if ZlibDecoder::new(data).read_to_end(&mut buf).is_ok() {
        out.push(std::mem::take(&mut buf));
    }
    let mut buf = Vec::new();
    if GzDecoder::new(data).read_to_end(&mut buf).is_ok() {
        out.push(buf);
    }
    out
}

/// 用 AES-GCM 解密，通过校验时返回明文：明文不是图片时先试解压，解压后也不是图片时仍返回明文。
fn try_gcm_decrypt(key: &[u8], nonce: &[u8], ciphertext: &[u8], tag: &[u8]) -> Option<Vec<u8>> {
    // nonce 不是 12 字节：不是这种布局
    let n = &Nonce::try_from(nonce).ok()?;
    let mut joined = Vec::with_capacity(ciphertext.len() + tag.len());
    joined.extend_from_slice(ciphertext);
    joined.extend_from_slice(tag);
    let payload = Payload {
        msg: &joined,
        aad: &[],
    };
    let decrypted = match key.len() {
        16 => Aes128Gcm::new_from_slice(key)
            .ok()?
            .decrypt(n, payload)
            .ok()?,
        32 => Aes256Gcm::new_from_slice(key)
            .ok()?
            .decrypt(n, payload)
            .ok()?,
        _ => return None,
    };
    if is_valid_image_buffer(&decrypted) {
        return Some(decrypted);
    }
    for d in inflate_variants(&decrypted) {
        if is_valid_image_buffer(&d) {
            return Some(d);
        }
    }
    Some(decrypted)
}

/// 加密数据的一种 AES-GCM 布局：nonce、密文和 tag 各在哪里。
struct GcmLayout<'a> {
    nonce: Vec<u8>,
    ciphertext: &'a [u8],
    tag: &'a [u8],
}

/// `enc` 可能的 AES-GCM 布局，按尝试的顺序。
fn build_gcm_layouts(enc: &[u8]) -> Vec<GcmLayout<'_>> {
    let mut layouts = Vec::new();
    let n = enc.len();
    if n > 63 && enc[0] == 0xab && enc[8] == 0xab && enc[9] == 0x00 {
        let payload_size = u32::from_le_bytes([enc[10], enc[11], enc[12], enc[13]]) as usize;
        if payload_size > 16 && 63 + payload_size <= n {
            let payload = &enc[63..63 + payload_size];
            layouts.push(GcmLayout {
                nonce: enc[19..31].to_vec(),
                ciphertext: &payload[..payload.len() - 16],
                tag: &payload[payload.len() - 16..],
            });
        }
    }
    if n > 28 {
        layouts.push(GcmLayout {
            ciphertext: &enc[..n - 28],
            nonce: enc[n - 28..n - 16].to_vec(),
            tag: &enc[n - 16..],
        });
        layouts.push(GcmLayout {
            nonce: enc[..12].to_vec(),
            ciphertext: &enc[12..n - 16],
            tag: &enc[n - 16..],
        });
    }
    if n > 16 {
        layouts.push(GcmLayout {
            nonce: vec![0; 12],
            ciphertext: &enc[..n - 16],
            tag: &enc[n - 16..],
        });
    }
    if n > 28 {
        layouts.push(GcmLayout {
            nonce: enc[..12].to_vec(),
            tag: &enc[12..28],
            ciphertext: &enc[28..],
        });
    }
    layouts
}

/// 解密评论中的表情：用几种派生的密钥依次尝试 AES-GCM 的各种布局，再退回 CBC 和 ECB；都解不开时为 `None`。
pub fn decrypt_emoji_aes(enc: &[u8], aes_key: &str) -> Option<Vec<u8>> {
    if enc.len() <= 16 {
        return None;
    }
    let keys = build_key_tries(aes_key);
    let usable = |k: &&Vec<u8>| k.len() == 16 || k.len() == 32;
    let n = enc.len();
    let (tag, ciphertext) = (&enc[n - 16..], &enc[..n - 16]);

    if n > 28 {
        for key in keys.iter().filter(usable) {
            if let Some(r) =
                try_gcm_decrypt(key, &enc[n - 28..n - 16], &enc[..n - 28], &enc[n - 16..])
            {
                return Some(r);
            }
        }
    }
    for key in keys.iter().filter(usable) {
        if let Some(r) = try_gcm_decrypt(key, &key[..12], ciphertext, tag) {
            return Some(r);
        }
    }
    for layout in build_gcm_layouts(enc) {
        for key in keys.iter().filter(usable) {
            if let Some(r) = try_gcm_decrypt(key, &layout.nonce, layout.ciphertext, layout.tag) {
                return Some(r);
            }
        }
    }

    type CbcDec = cbc::Decryptor<aes::Aes128>;
    type EcbDec = ecb::Decryptor<aes::Aes128>;
    for key in keys.iter().filter(|k| k.len() == 16) {
        if n >= 16 && n.is_multiple_of(16) {
            let mut buf = enc.to_vec();
            if let Ok(dec) = CbcDec::new_from_slices(key, key) {
                if let Ok(plain) = dec.decrypt_padded::<Pkcs7>(&mut buf) {
                    if is_valid_image_buffer(plain) {
                        return Some(plain.to_vec());
                    }
                    for d in inflate_variants(plain) {
                        if is_valid_image_buffer(&d) {
                            return Some(d);
                        }
                    }
                }
            }
        }
        if n > 32 {
            let mut buf = enc[16..].to_vec();
            if buf.len().is_multiple_of(16) {
                if let Ok(dec) = CbcDec::new_from_slices(key, &enc[..16]) {
                    if let Ok(plain) = dec.decrypt_padded::<Pkcs7>(&mut buf) {
                        if is_valid_image_buffer(plain) {
                            return Some(plain.to_vec());
                        }
                    }
                }
            }
        }
        if n.is_multiple_of(16) {
            let mut buf = enc.to_vec();
            if let Ok(Ok(plain)) =
                EcbDec::new_from_slice(key).map(|d| d.decrypt_padded::<Pkcs7>(&mut buf))
            {
                if is_valid_image_buffer(plain) {
                    return Some(plain.to_vec());
                }
            }
        }
    }
    None
}

// ───────────────────────── 测试 ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_wechat_media_servers_are_fetched_for_a_page() {
        for ok in [
            "https://shmmsns.qpic.cn/mmsns/abc/0?token=T&idx=1",
            "https://mmsns.c2c.wechat.com/mmsns/abc/0",
            "https://szzjwxsns.video.qq.com/102/20202/snsvideodownload?m=x",
            "https://vweixinthumb.tc.qq.com/150/20250/snsvideodownload",
        ] {
            assert!(is_wechat_media_url(ok), "{ok}");
        }
        for refused in [
            "http://shmmsns.qpic.cn/mmsns/abc/0",
            "https://shmmsns.qpic.cn:8443/mmsns/abc/0",
            "https://user@shmmsns.qpic.cn/mmsns/abc/0",
            "https://qpic.cn.example.com/a",
            "https://evilqpic.cn/a",
            "https://127.0.0.1/a",
            "https://www.qq.com/",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(!is_wechat_media_url(refused), "{refused}");
        }
    }

    #[test]
    fn fixes_urls_like_the_desktop_app() {
        assert_eq!(
            fix_sns_url("http://x.qq.com/a/150", Some("T"), false),
            "https://x.qq.com/a/0?token=T&idx=1"
        );
        assert_eq!(
            fix_sns_url("http://x.qq.com/v?a=1", Some("T"), true),
            "https://x.qq.com/v?token=T&idx=1&a=1"
        );
        assert_eq!(
            fix_sns_url("https://x/a?token=Z", Some("T"), false),
            "https://x/a?token=Z"
        );
        assert_eq!(
            fix_sns_url("http://x/a/150?q=1", None, false),
            "https://x/a/0?q=1"
        );
        assert!(
            is_video_url("https://x/snsvideodownload?a")
                && !is_video_url("https://vweixinthumb.x/video")
        );
    }

    #[test]
    fn detects_mime() {
        assert_eq!(
            detect_image_mime(&[0xff, 0xd8, 0xff, 0xe0], ""),
            "image/jpeg"
        );
        assert_eq!(detect_image_mime(b"GIF89a....", ""), "image/gif");
        assert_eq!(
            detect_image_mime(b"\0\0\0\x18ftypmp42abcd", ""),
            "video/mp4"
        );
        assert_eq!(detect_image_mime(b"abcd", "image/png"), "image/png");
    }

    const COMMENT_XML: &str = "<CommentUserList><CommentUser><cmtid>1</cmtid><username>wxid_a</username><nickname>A</nickname><content>hi</content></CommentUser>\
<CommentUser><cmtid>2</cmtid><username>wxid_b</username><nickname>B</nickname><content>yo</content><refCommentId>1</refCommentId><ref_username>wxid_a</ref_username>\
<emojiinfo><cdn_url>http://e/x?a=1&amp;b=2</cdn_url><md5>m5</md5><width>10</width><height>20</height><aes_key>k</aes_key></emojiinfo></CommentUser></CommentUserList>";

    #[test]
    fn parses_comments_with_refs_and_emojis() {
        let c = parse_comments_from_xml(COMMENT_XML);
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].ref_nickname.as_deref(), Some("A"));
        assert_eq!(c[1].emojis[0].url, "http://e/x?a=1&b=2");
        assert_eq!(c[1].emojis[0].width, Some(10));
        assert_eq!(c[1].emojis[0].aes_key.as_deref(), Some("k"));
    }

    #[test]
    fn comments_and_likes_decode_each_entity_once() {
        let xml = "<CommentUserList><CommentUser><cmtid>1</cmtid><username>wxid_a</username>\
<nickname>A&amp;B</nickname><content>1 &lt; 2 &amp;amp; 3</content></CommentUser>\
<CommentUser><cmtid>2</cmtid><username>wxid_c</username><nickname>C&#39;s</nickname>\
<content>&quot;ok&quot; &gt; &AMP;</content><refCommentId>1</refCommentId><refNickname>A&amp;B</refNickname>\
<emojiinfo><cdn_url>http://e/x?a=1&amp;b=2</cdn_url><encrypt_url>http://e/y?a=1&amp;b=2</encrypt_url></emojiinfo></CommentUser>\
<CommentUser><cmtid>3</cmtid><username>wxid_d</username><nickname>D</nickname><content>re</content>\
<refCommentId>1</refCommentId><ref_username>wxid_a</ref_username></CommentUser></CommentUserList>";
        let c = parse_comments_from_xml(xml);
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].nickname, "A&B");
        assert_eq!(c[0].content, "1 < 2 &amp; 3");
        assert_eq!(c[1].nickname, "C's");
        assert_eq!(c[1].content, "\"ok\" > &");
        assert_eq!(c[1].ref_nickname.as_deref(), Some("A&B"));
        assert_eq!(c[1].emojis[0].url, "http://e/x?a=1&b=2");
        assert_eq!(
            c[1].emojis[0].encrypt_url.as_deref(),
            Some("http://e/y?a=1&b=2")
        );
        assert_eq!(
            c[2].ref_nickname.as_deref(),
            Some("A&B"),
            "a reply names the decoded nickname of whom it answers"
        );

        let likes = parse_like_users_from_xml(
            "<LikeUserList><LikeUser><username>wxid_a</username><nickname>A&amp;B</nickname></LikeUser></LikeUserList>",
        );
        assert_eq!(likes[0].nickname.as_deref(), Some("A&B"));
    }

    #[test]
    fn parses_likes_and_location() {
        let xml = "<LikeUserList><LikeUser><username>u1</username><nickname>N1</nickname></LikeUser><LikeUser><nickname>N2</nickname></LikeUser></LikeUserList>";
        let likes = parse_like_users_from_xml(xml);
        assert_eq!(likes.len(), 2);
        assert_eq!(likes[0].username.as_deref(), Some("u1"));
        let nicknames: Vec<Option<&str>> = likes.iter().map(|l| l.nickname.as_deref()).collect();
        assert_eq!(nicknames, [Some("N1"), Some("N2")]);
        let loc = parse_location_from_xml(
            "<location latitude=\"31.2\" longitude=\"121\" city=\"上海\" poiName=\"A &amp; B\"/>",
        )
        .unwrap();
        assert_eq!(loc.latitude.as_ref().and_then(|n| n.as_f64()), Some(31.2));
        assert_eq!(
            loc.longitude.as_ref().and_then(|n| n.as_i64()),
            Some(121),
            "a whole number stays an integer"
        );
        assert_eq!(loc.poi_name.as_deref(), Some("A & B"));
        assert!(parse_location_from_xml("<location/>").is_none());
    }

    #[test]
    fn decodes_each_entity_once() {
        assert_eq!(decode_xml_text("&amp;lt;b&amp;gt;"), "&lt;b&gt;");
        assert_eq!(decode_xml_text("&lt;b&gt;"), "<b>");
        // 与消息的文字相同：数字实体解码，CDATA 里的原样（#1572）
        assert_eq!(decode_xml_text("Caf&#233; &lt;b&gt;"), "Café <b>");
        assert_eq!(
            decode_xml_text("<![CDATA[a &amp; b &#233;]]>"),
            "a &amp; b &#233;"
        );
        let loc = parse_location_from_xml(r#"<location poiName="&amp;lt;A&amp;gt;"/>"#).unwrap();
        assert_eq!(loc.poi_name.as_deref(), Some("&lt;A&gt;"));
    }

    fn native_post(kind: i64, raw_xml: &str) -> weflow_native::sns::SnsPost {
        weflow_native::sns::SnsPost {
            id: "1".into(),
            tid: "1".into(),
            username: "wxid_a".into(),
            create_time: 1700000000,
            kind,
            raw_xml: raw_xml.into(),
            ..Default::default()
        }
    }

    fn native_media(url: &str, thumb: &str, key: &str) -> weflow_native::sns::SnsMedia {
        weflow_native::sns::SnsMedia {
            url: url.into(),
            thumb: thumb.into(),
            key: Some(key.into()),
            ..Default::default()
        }
    }

    #[test]
    fn enriches_posts_like_get_timeline() {
        let mut post = native_post(
            15,
            "<x><enc key=\"777\"/><location city=\"X\"/><commentUserList>\
             <comment><id>1</id><nickname>A</nickname><content>c</content></comment>\
             <comment><id>2</id><nickname>B</nickname><content>d</content><refNickname>A</refNickname><refCommentId>1</refCommentId></comment>\
             </commentUserList></x>",
        );
        post.media = vec![weflow_native::sns::SnsMedia {
            token: Some("T".into()),
            ..native_media("http://v/snsvideodownload?x=1", "http://t/150", "old")
        }];
        let contact = CachedContact {
            display_name: Some("Alice".into()),
            avatar_url: Some("http://a".into()),
        };
        let e = enrich_post(post, Some(&contact));
        assert_eq!(e.nickname, "Alice");
        assert_eq!(e.avatar_url.as_deref(), Some("http://a"));
        assert_eq!(e.media[0].key.as_deref(), Some("777"));
        assert_eq!(
            e.media[0].url,
            "https://v/snsvideodownload?token=T&idx=1&x=1"
        );
        assert_eq!(e.media[0].thumb, "https://t/0?token=T&idx=1");
        assert_eq!(e.comments[1].ref_nickname.as_deref(), Some("A"));
        assert_eq!(e.location.and_then(|l| l.city).as_deref(), Some("X"));
        // 没有联系人信息时用用户名
        assert_eq!(enrich_post(native_post(1, ""), None).nickname, "wxid_a");
    }

    #[test]
    fn a_video_in_a_post_of_another_type_takes_the_video_key() {
        // 真实账号上有这样的行：类型为 1，媒体却是视频；只有动态的视频密钥能解开视频和封面（#202），
        // 这种行中的图片仍用自己的密钥
        let mut post = native_post(1, "");
        post.video_key = Some("888".into());
        post.media = vec![
            native_media(
                "http://v.video.qq.com/102/snsvideodownload?m=1",
                "http://v.video.qq.com/t",
                "own",
            ),
            native_media(
                "http://a.qpic.cn/mmsns/x/150",
                "http://a.qpic.cn/mmsns/x/150",
                "image",
            ),
        ];
        let e = enrich_post(post, None);
        assert_eq!(e.media[0].key.as_deref(), Some("888"));
        assert_eq!(e.media[1].key.as_deref(), Some("image"));
    }

    #[test]
    fn the_html_export_puts_each_post_on_the_page() {
        let mut post = enrich_post(
            native_post(
                1,
                "<x><commentUserList><comment><nickname>C</nickname><content>hi</content><refNickname>R</refNickname></comment></commentUserList></x>",
            ),
            None,
        );
        post.username = "wxid_n".into();
        post.nickname = "<Nick>".into();
        post.content_desc = "a\nb".into();
        post.likes = vec!["L".into()];
        post.media = enrich_post(
            weflow_native::sns::SnsPost {
                media: vec![
                    native_media("https://x/1.jpg", "", "k"),
                    native_media("https://x/2.jpg", "", "k"),
                ],
                ..native_post(1, "")
            },
            None,
        )
        .media;
        let saved = vec![vec![
            SavedMedia {
                file: Some("media/1_0.jpg".into()),
                live: None,
            },
            SavedMedia::default(),
        ]];
        let avatars = std::collections::HashMap::from([(
            "wxid_n".to_string(),
            "media/avatar_1.jpg".to_string(),
        )]);
        let html = String::from_utf8(generate_html(&[post], &saved, Some("kw"), &avatars).unwrap())
            .unwrap();
        let open = r#"<script id="wf-data" type="application/json">"#;
        let start = html.find(open).unwrap() + open.len();
        let end = start + html[start..].find("</script>").unwrap();
        let d: Value = serde_json::from_str(&html[start..end]).unwrap();
        assert_eq!(d["keyword"], "kw");
        assert_eq!(
            d["users"],
            serde_json::json!([["<Nick>", "media/avatar_1.jpg"]])
        );
        let p = &d["posts"][0];
        assert_eq!(p["text"], "a\nb");
        assert_eq!(p["likes"], serde_json::json!(["L"]));
        assert_eq!(p["cmts"], serde_json::json!([["C", "hi", "R"]]));
        assert_eq!(p["media"][0]["s"], "media/1_0.jpg");
        assert_eq!(
            p["media"][1]["s"], "",
            "not saved: the page offers the address"
        );
        assert_eq!(p["media"][1]["url"], "https://x/2.jpg");
        assert!(!html.contains("__WF_"), "a placeholder is left");
    }

    #[test]
    fn emoji_decrypt_roundtrip_nonce_tail() {
        use aes_gcm::aead::Aead;
        let key = [7u8; 16];
        let nonce = [9u8; 12];
        let plain: Vec<u8> = b"GIF89a"
            .iter()
            .copied()
            .chain(std::iter::repeat_n(1u8, 40))
            .collect();
        let cipher = Aes128Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt(&Nonce::from(nonce), plain.as_slice())
            .unwrap();
        let (ct, tag) = cipher.split_at(cipher.len() - 16);
        let mut enc = ct.to_vec();
        enc.extend_from_slice(&nonce);
        enc.extend_from_slice(tag);
        let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            decrypt_emoji_aes(&enc, &hex).as_deref(),
            Some(plain.as_slice())
        );
        assert!(decrypt_emoji_aes(&enc, "wrong-key-wrong-key").is_none());
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意密钥写成的十六进制先按解码出的 16 字节试，再按这 32 个字符试；
        /// 其中一个字符换成不是十六进制数字的，就从前 16 个字符试起。
        #[test]
        fn any_hex_key_is_tried_decoded_first(
            key in proptest::prelude::any::<[u8; 16]>(),
            upper in proptest::bool::ANY,
            at in 0..32usize,
            other in proptest::sample::select(&["+", "-", "/", ":", "@", "G", "`", "g"][..]),
        ) {
            let mut text = weflow_native::db::hex(&key);
            if upper {
                text.make_ascii_uppercase();
            }
            let tries = build_key_tries(&text);
            proptest::prop_assert_eq!(tries[0].as_slice(), &key[..]);
            proptest::prop_assert_eq!(tries[1].as_slice(), text.as_bytes());
            text.replace_range(at..=at, other);
            let tries = build_key_tries(&text);
            proptest::prop_assert_eq!(tries[0].as_slice(), &text.as_bytes()[..16], "{}", text);
        }
    }

    #[test]
    fn lenient_base64_matches_node() {
        assert_eq!(lenient_base64("aGVsbG8="), b"hello");
        assert_eq!(lenient_base64("aGVs bG8"), b"hello");
    }

    /// 评论表情的密钥：32 个十六进制字符，与动态 XML 的 `<aes_key>` 一样。
    const EMOJI_KEY: &str = "00112233445566778899aabbccddeeff";

    /// [`EMOJI_KEY`] 按十六进制解码出的 16 字节。
    fn emoji_key() -> [u8; 16] {
        std::array::from_fn(|i| u8::from_str_radix(&EMOJI_KEY[i * 2..i * 2 + 2], 16).unwrap())
    }

    /// 一个表情的明文：GIF 文件头，后面是 `len` 个字节。
    fn sticker(len: usize) -> Vec<u8> {
        let mut gif = b"GIF89a".to_vec();
        gif.extend((0..len).map(|i| u8::try_from(i % 7).unwrap()));
        gif
    }

    /// 用 `key`（16 或 32 字节）和 `nonce` 做 AES-GCM 加密，返回（密文，16 字节的 tag）。
    fn gcm(key: &[u8], nonce: [u8; 12], plain: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let sealed = match key.len() {
            16 => Aes128Gcm::new_from_slice(key)
                .unwrap()
                .encrypt(&Nonce::from(nonce), plain),
            _ => Aes256Gcm::new_from_slice(key)
                .unwrap()
                .encrypt(&Nonce::from(nonce), plain),
        }
        .unwrap();
        let (ct, tag) = sealed.split_at(sealed.len() - 16);
        (ct.to_vec(), tag.to_vec())
    }

    /// 微信最常见的布局：密文、12 字节的 nonce、16 字节的 tag。
    fn nonce_at_the_tail(key: &[u8], plain: &[u8]) -> Vec<u8> {
        let nonce = [9u8; 12];
        let (mut enc, tag) = gcm(key, nonce, plain);
        enc.extend_from_slice(&nonce);
        enc.extend_from_slice(&tag);
        enc
    }

    /// PKCS7 填充的 AES-128：给了 `iv` 时用 CBC，否则用 ECB。
    fn aes128(key: &[u8; 16], iv: Option<&[u8; 16]>, plain: &[u8]) -> Vec<u8> {
        use aes::cipher::BlockModeEncrypt;
        let mut buf = plain.to_vec();
        buf.resize(plain.len() / 16 * 16 + 16, 0);
        match iv {
            Some(iv) => cbc::Encryptor::<aes::Aes128>::new_from_slices(key, iv)
                .unwrap()
                .encrypt_padded::<Pkcs7>(&mut buf, plain.len())
                .unwrap()
                .to_vec(),
            None => ecb::Encryptor::<aes::Aes128>::new_from_slice(key)
                .unwrap()
                .encrypt_padded::<Pkcs7>(&mut buf, plain.len())
                .unwrap()
                .to_vec(),
        }
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        z.finish().unwrap()
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        z.finish().unwrap()
    }

    /// 桌面版依次尝试的几种 AES-GCM 布局和密钥写法都解得开：32 个十六进制字符本身作 AES-256 的密钥，
    /// 以及文件头写明载荷位置的布局（`0xab` 开头，nonce 在第 19～31 字节）。
    #[test]
    fn an_emoji_decrypts_in_each_gcm_layout_and_key_form() {
        let plain = sticker(80);
        let wide = nonce_at_the_tail(EMOJI_KEY.as_bytes(), &plain);
        assert_eq!(
            decrypt_emoji_aes(&wide, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );

        let nonce = [4u8; 12];
        let (ct, tag) = gcm(&emoji_key(), nonce, &plain);
        let payload: Vec<u8> = ct.into_iter().chain(tag).collect();
        let mut headed = vec![0u8; 63];
        headed[0] = 0xab;
        headed[8] = 0xab;
        headed[10..14].copy_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
        headed[19..31].copy_from_slice(&nonce);
        headed.extend_from_slice(&payload);
        assert_eq!(
            decrypt_emoji_aes(&headed, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );
    }

    /// 解密出的数据不是图片时先按 zlib 和 gzip 解压，解压后是图片就用解压的；都不是时仍给出解密出的数据。
    #[test]
    fn a_compressed_emoji_is_inflated_after_it_is_decrypted() {
        let plain = sticker(200);
        for packed in [zlib(&plain), gzip(&plain)] {
            let enc = nonce_at_the_tail(&emoji_key(), &packed);
            assert_eq!(
                decrypt_emoji_aes(&enc, EMOJI_KEY).as_deref(),
                Some(plain.as_slice())
            );
        }
        let text = b"no picture here, only some words".to_vec();
        let enc = nonce_at_the_tail(&emoji_key(), &text);
        assert_eq!(decrypt_emoji_aes(&enc, EMOJI_KEY), Some(text));
    }

    /// AES-GCM 都解不开时退回 CBC（以密钥作 IV，或者 IV 写在开头的 16 字节）和 ECB，CBC 的明文也可能是压缩的。
    #[test]
    fn an_emoji_falls_back_to_cbc_and_ecb() {
        let key = emoji_key();
        let plain = sticker(100);
        let cbc_key_iv = aes128(&key, Some(&key), &plain);
        assert_eq!(
            decrypt_emoji_aes(&cbc_key_iv, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );
        let packed = aes128(&key, Some(&key), &zlib(&plain));
        assert_eq!(
            decrypt_emoji_aes(&packed, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );
        let iv = [0x5au8; 16];
        let mut iv_first = iv.to_vec();
        iv_first.extend(aes128(&key, Some(&iv), &plain));
        assert_eq!(
            decrypt_emoji_aes(&iv_first, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );
        let ecb = aes128(&key, None, &plain);
        assert_eq!(
            decrypt_emoji_aes(&ecb, EMOJI_KEY).as_deref(),
            Some(plain.as_slice())
        );
        assert_eq!(decrypt_emoji_aes(&ecb, "another key, another key"), None);
        assert_eq!(decrypt_emoji_aes(&ecb[..16], EMOJI_KEY), None, "too short");
    }

    /// 按开头的字节判断的类型：BMP、AVIF、HEIC，其他 ISO 媒体文件为视频，认不出时用调用方给的类型。
    #[test]
    fn media_types_are_told_by_their_first_bytes() {
        let iso = |brand: &[u8]| -> Vec<u8> {
            let mut b = vec![0, 0, 0, 0x18];
            b.extend_from_slice(b"ftyp");
            b.extend_from_slice(brand);
            b.extend_from_slice(&[0; 8]);
            b
        };
        assert_eq!(detect_image_mime(b"BM\x36\x00\x00\x00", ""), "image/bmp");
        assert_eq!(detect_image_mime(&iso(b"avif"), ""), "image/avif");
        assert_eq!(detect_image_mime(&iso(b"mif1heic"), ""), "image/heic");
        assert_eq!(detect_image_mime(&iso(b"isom"), ""), "video/mp4");
        assert_eq!(detect_image_mime(b"abc", "image/jpeg"), "image/jpeg");
        assert_eq!(
            detect_image_mime(b"plain text", "application/mp4"),
            "video/mp4"
        );
        assert_eq!(detect_image_mime(b"plain text", "text/plain"), "text/plain");

        assert!(is_valid_image_buffer(&iso(b"heix")));
        assert!(is_valid_image_buffer(&iso(b"avis")));
        assert!(
            !is_valid_image_buffer(&iso(b"isom")),
            "a video is no sticker"
        );
        assert!(!is_valid_image_buffer(b"GIF8"), "too short");
        assert_eq!(image_ext_from_buffer(&iso(b"avif")), ".gif");
    }

    /// 点赞者的名字也可以写在 `<nickName>` 里；既没有用户名也没有名字的项不算。
    #[test]
    fn likers_named_in_nick_name_are_read_and_empty_items_left_out() {
        let xml = "<LikeUserList><LikeUser><username>wxid_a</username><nickName>A&amp;B</nickName></LikeUser>\
            <LikeUser><username> </username></LikeUser></LikeUserList>";
        let likes = parse_like_users_from_xml(xml);
        assert_eq!(likes.len(), 1);
        assert_eq!(likes[0].username.as_deref(), Some("wxid_a"));
        assert_eq!(likes[0].nickname.as_deref(), Some("A&B"));
        assert!(parse_like_users_from_xml("").is_empty());
        assert!(parse_like_users_from_xml("<TimelineObject/>").is_empty());
    }

    /// 评论和点赞的元素名不区分大小写：`<commentUserList>`、`<commentUser>`、`<nickName>`、`<refNickName>`、
    /// `<likeUserList>` 和 `<likeUser>` 同样读出。
    #[test]
    fn comment_and_like_element_names_are_read_in_any_case() {
        let xml = "<commentUserList><commentUser><cmtid>1</cmtid><username>wxid_a</username>\
            <nickName>A</nickName><content>hi</content></commentUser><commentUser><cmtid>2</cmtid>\
            <nickName>B</nickName><content>yo</content><refCommentId>1</refCommentId>\
            <refNickName>A</refNickName></commentUser></commentUserList>";
        let read: Vec<(String, Option<String>)> = parse_comments_from_xml(xml)
            .into_iter()
            .map(|c| (c.nickname, c.ref_nickname))
            .collect();
        assert_eq!(
            read,
            [
                ("A".to_string(), None),
                ("B".to_string(), Some("A".to_string()))
            ]
        );
        let likes = parse_like_users_from_xml(
            "<likeUserList><likeUser><username>wxid_a</username></likeUser></likeUserList>",
        );
        assert_eq!(likes.len(), 1);
        assert_eq!(likes[0].username.as_deref(), Some("wxid_a"));
    }

    /// 只写了国家和城市的位置在页面上只显示它们；空的属性和元素都不算写了位置。
    #[test]
    fn a_location_of_only_a_region_shows_the_region() {
        let xml = r#"<location country="中国" city="上海" poiName=""/>"#;
        let location = parse_location_from_xml(xml).unwrap();
        assert_eq!(location.poi_name, None);
        assert_eq!(resolve_location_text(Some(&location)), "中国 上海");
        assert!(
            parse_location_from_xml(r#"<location city=""><label></label></location>"#).is_none()
        );
        assert_eq!(resolve_location_text(None), "");
    }

    /// 动态的位置按完整的属性名读：没有经度时不把 `city`、`country` 当作 `y`；值里的另一种引号是值的一部分（#1557）。
    #[test]
    fn a_location_is_read_by_whole_attribute_names() {
        let location =
            parse_location_from_xml(r#"<location city="100" country="86" max="9"/>"#).unwrap();
        assert_eq!(location.latitude, None);
        assert_eq!(location.longitude, None);
        assert_eq!(location.city.as_deref(), Some("100"));
        for xml in [
            r#"<location city="100" country="86" y="121.5" x="31.2" poiName="Joe's"/>"#,
            r#"<location x='31.2' y = '121.5' city='100' country='86' poiName="Joe's"/>"#,
        ] {
            let location = parse_location_from_xml(xml).unwrap();
            let number = |n: Option<serde_json::Number>| n.and_then(|n| n.as_f64());
            assert_eq!(number(location.latitude), Some(31.2), "{xml}");
            assert_eq!(number(location.longitude), Some(121.5), "{xml}");
            assert_eq!(location.country.as_deref(), Some("86"), "{xml}");
            assert_eq!(location.poi_name.as_deref(), Some("Joe's"), "{xml}");
        }
    }
}
