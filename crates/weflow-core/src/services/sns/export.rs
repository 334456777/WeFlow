//! 朋友圈的导出（`sns export`）：把时间线写成 json、html 或 arkmejson，可选同时保存媒体。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::{md5_hex, SnsMediaFetch, SnsTimelineQuery};
use crate::contract::{SnsExported, SnsPost};
use crate::error::{AppError, AppResult};
use crate::fs_atomic::{copy_atomically, write_atomically};
use crate::services::ServiceHub;
use crate::sns::{self, CachedContact, SavedMedia};
use weflow_native::wcdb::Databases;

/// `sns export` 写出什么。
#[derive(Clone, Debug, Default)]
pub struct SnsExportOptions {
    /// 导出到的文件夹。
    pub output_dir: PathBuf,
    /// `json`、`html` 或 `arkmejson`，不区分大小写；其他值被拒绝。
    pub format: String,
    /// 只导出这些 wxid 的动态；为空时导出所有人的。
    pub usernames: Vec<String>,
    /// 只导出含有这段文字的动态。
    pub keyword: Option<String>,
    /// 同时把图片、实况照片和视频保存在导出文件旁边。
    pub export_media: bool,
    /// Unix 秒：只导出从这时起的动态；0 表示不限。
    pub start: i64,
    /// Unix 秒：只导出到这时为止的动态；0 表示不限。
    pub end: i64,
}

/// `sns export` 能写的格式（[`SnsExportOptions::format`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnsExportFormat {
    Json,
    Html,
    ArkmeJson,
}

impl SnsExportFormat {
    /// `name` 指的格式，不区分大小写。
    fn parse(name: &str) -> AppResult<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "html" => Ok(Self::Html),
            "arkmejson" => Ok(Self::ArkmeJson),
            other => Err(AppError::usage(format!(
                "unsupported sns export format: {other}; supported: json, html, arkmejson"
            ))),
        }
    }

    /// 写出的文件的扩展名，不带点。
    fn extension(self) -> &'static str {
        match self {
            Self::Json | Self::ArkmeJson => "json",
            Self::Html => "html",
        }
    }
}

/// `sns export` 保存的媒体可能的内容：内容类型，以及保存时用的扩展名。
const MEDIA_EXTENSIONS: [(&str, &str); 8] = [
    ("image/jpeg", "jpg"),
    ("image/png", "png"),
    ("image/gif", "gif"),
    ("image/webp", "webp"),
    ("image/bmp", "bmp"),
    ("image/avif", "avif"),
    ("image/heic", "heic"),
    ("video/mp4", "mp4"),
];

/// 内容类型为 `content_type` 的媒体保存时用的扩展名；不在 [`MEDIA_EXTENSIONS`] 中时，图片用 `jpg`，视频用 `mp4`。
fn media_extension(content_type: &str, is_video: bool) -> &'static str {
    MEDIA_EXTENSIONS
        .iter()
        .find(|(mime, _)| *mime == content_type)
        .map_or(if is_video { "mp4" } else { "jpg" }, |(_, ext)| *ext)
}

/// 以前的导出在 `dir` 中以 `stem` 为名保存的文件，不论扩展名：媒体的扩展名要取到它之后才知道。
fn saved_media(dir: &Path, stem: &str) -> Option<String> {
    MEDIA_EXTENSIONS
        .iter()
        .map(|(_, ext)| format!("{stem}.{ext}"))
        .find(|name| dir.join(name).exists())
}

/// 把取到的媒体保存到 `dir`，文件名为 `stem` 加上按内容决定的扩展名；返回文件名，写不进去时为 `None`。
fn save_fetched(dir: &Path, stem: &str, fetched: SnsMediaFetch, is_video: bool) -> Option<String> {
    let name = format!(
        "{stem}.{}",
        media_extension(&fetched.content_type, is_video)
    );
    let path = dir.join(&name);
    let written = match fetched.data {
        Some(data) => write_atomically(&path, &data).is_ok(),
        None => copy_atomically(&fetched.cache_path, &path).is_ok(),
    };
    written.then_some(name)
}

impl ServiceHub {
    /// 把时间线写成 json、html 或 arkmejson，可选同时下载媒体。
    ///
    /// # Errors
    /// 格式不是这三种之一时返回错误（这时什么都不创建）；朋友圈数据库读不出时返回错误（已读到的动态不写出）；
    /// 文件夹或文件写不进去时返回错误。
    pub async fn sns_export_timeline(&self, opts: &SnsExportOptions) -> AppResult<SnsExported> {
        use futures::StreamExt;
        let want_media = opts.export_media;
        let format = SnsExportFormat::parse(&opts.format)?;

        std::fs::create_dir_all(&opts.output_dir).map_err(|e| {
            AppError::runtime(format!(
                "failed to create {}: {e}",
                opts.output_dir.display()
            ))
        })?;
        let usernames = &opts.usernames;
        let keyword = opts.keyword.as_deref().filter(|k| !k.is_empty());

        // 1. 逐页读出所有动态；各页按时间线的全序排列（先按时间、再按行 ID，从新到旧），
        // 所以按偏移能读到每条动态，包括同一秒发的和没有时间的。导出中途新发的动态会让后面的页都后移一条，
        // 结果是重复一条而不是漏掉一条：按行 ID（`tid`）去掉重复的。
        let wcdb = self.open_wcdb()?;
        // 导出先读动态，再从联系人中读作者的名字和头像
        wcdb.prefetch(&[Databases::Moments, Databases::Contacts])
            .map_err(AppError::from_native)?;
        let mut posts: Vec<SnsPost> = Vec::new();
        let mut loaded = std::collections::HashSet::new();
        let page = 50;
        let mut offset = 0i32;
        self.emit_progress("sns", "loading Moments…", 0, 0);
        loop {
            let q = SnsTimelineQuery {
                limit: page,
                offset,
                usernames: usernames.clone(),
                keyword: keyword.map(str::to_string),
                start: opts.start,
                end: opts.end,
            };
            // 读不出的一页让导出以它的错误结束：已读到的几页不是完整的时间线
            let batch = self.sns_timeline_with(&wcdb, &q)?;
            if batch.is_empty() {
                break;
            }
            let n = crate::num::saturating_i32(batch.len());
            posts.extend(batch.into_iter().filter(|p| loaded.insert(p.tid.clone())));
            self.emit_progress("sns", "loading Moments…", posts.len(), 0);
            match offset.checked_add(n) {
                Some(next) if n == page => offset = next,
                _ => break,
            }
        }
        if posts.is_empty() {
            return Ok(SnsExported {
                file_path: PathBuf::new(),
                post_count: 0,
                media_count: 0,
            });
        }

        // 2. 媒体：每条动态的每个媒体保存下来的文件
        let media_dir = opts.output_dir.join("media");
        let mut media_count = 0usize;
        let mut saved: Vec<Vec<SavedMedia>> = posts
            .iter()
            .map(|p| vec![SavedMedia::default(); p.media.len()])
            .collect();
        if want_media {
            std::fs::create_dir_all(&media_dir).map_err(|e| {
                AppError::runtime(format!("failed to create {}: {e}", media_dir.display()))
            })?;
            #[derive(Clone)]
            struct Task {
                kind: &'static str,
                url: String,
                key: Option<String>,
                post_idx: usize,
                media_idx: usize,
                post_id: String,
            }
            let mut tasks = Vec::new();
            for (pi, post) in posts.iter().enumerate() {
                let post_id = post.id.clone();
                for (mi, m) in post.media.iter().enumerate() {
                    let url = m.url.clone();
                    let key = m.key.clone();
                    if !url.is_empty() {
                        tasks.push(Task {
                            kind: if sns::is_video_url(&url) {
                                "video"
                            } else {
                                "image"
                            },
                            url: url.clone(),
                            key: key.clone(),
                            post_idx: pi,
                            media_idx: mi,
                            post_id: post_id.clone(),
                        });
                    }
                    if let Some(lp) = m.live_photo.as_ref() {
                        if !lp.url.is_empty() {
                            tasks.push(Task {
                                kind: "livephoto",
                                url: lp.url.clone(),
                                key: lp.key.clone().filter(|k| !k.is_empty()).or(key.clone()),
                                post_idx: pi,
                                media_idx: mi,
                                post_id: post_id.clone(),
                            });
                        }
                    }
                }
            }
            let total = tasks.len();
            let mut done = 0usize;
            let media_dir_ref = &media_dir;
            let results: Vec<(Task, Option<String>)> = futures::stream::iter(tasks)
                .map(|task| async move {
                    let is_video = task.kind == "video"
                        || task.kind == "livephoto"
                        || sns::is_video_url(&task.url);
                    let suffix = if task.kind == "livephoto" {
                        "_live"
                    } else {
                        ""
                    };
                    let stem = format!("{}_{}{}", task.post_id, task.media_idx, suffix);
                    if let Some(name) = saved_media(media_dir_ref, &stem) {
                        return (task, Some(format!("media/{name}")));
                    }
                    let saved = match self.sns_fetch_media(&task.url, task.key.as_deref()).await {
                        Ok(fetched) => save_fetched(media_dir_ref, &stem, fetched, is_video),
                        Err(_) => None,
                    };
                    (task, saved.map(|name| format!("media/{name}")))
                })
                .buffer_unordered(5)
                .inspect(|_| {
                    done += 1;
                    self.emit_progress("sns-media", "downloading media", done, total);
                })
                .collect()
                .await;
            for (task, local) in results {
                let Some(local) = local else { continue };
                media_count += 1;
                if let Some(s) = saved
                    .get_mut(task.post_idx)
                    .and_then(|s| s.get_mut(task.media_idx))
                {
                    if task.kind == "livephoto" {
                        s.live = Some(local);
                    } else {
                        s.file = Some(local);
                    }
                }
            }
        }

        // 2.5 头像（只用于 html）
        let mut avatar_map: HashMap<String, String> = HashMap::new();
        if format == SnsExportFormat::Html {
            std::fs::create_dir_all(&media_dir).map_err(|e| {
                AppError::runtime(format!("failed to create {}: {e}", media_dir.display()))
            })?;
            let mut unique: Vec<(String, String)> = Vec::new();
            for p in &posts {
                if let (u, Some(a)) = (
                    p.username.as_str(),
                    p.avatar_url.as_deref().filter(|a| !a.is_empty()),
                ) {
                    if !unique.iter().any(|(x, _)| x == u) {
                        unique.push((u.to_string(), a.to_string()));
                    }
                }
            }
            let total = unique.len();
            let media_dir_ref = &media_dir;
            let fetched: Vec<(String, Option<String>)> = futures::stream::iter(unique)
                .map(|(user, avatar)| async move {
                    let stem = format!("avatar_{}", &md5_hex(user.as_bytes())[..8]);
                    if let Some(name) = saved_media(media_dir_ref, &stem) {
                        return (user, Some(format!("media/{name}")));
                    }
                    let saved = match self.sns_fetch_media(&avatar, None).await {
                        Ok(fetched) => save_fetched(media_dir_ref, &stem, fetched, false),
                        Err(_) => None,
                    };
                    (user, saved.map(|name| format!("media/{name}")))
                })
                .buffer_unordered(5)
                .collect()
                .await;
            self.emit_progress("sns-avatar", "downloading avatars", total, total);
            for (user, local) in fetched {
                if let Some(l) = local {
                    avatar_map.insert(user, l);
                }
            }
        }

        // 3. 输出文件：文件名用本地时间，与其他导出的页面一样；数据中的导出时间用 UTC
        let now_utc = chrono::Utc::now();
        let stamp = now_utc
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%dT%H-%M-%S")
            .to_string();
        let export_time = now_utc.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
        let filters = json!({ "usernames": usernames, "keyword": keyword.unwrap_or("") });
        let out_path = opts
            .output_dir
            .join(format!("朋友圈导出_{stamp}.{}", format.extension()));
        match format {
            SnsExportFormat::Json => {
                let posts_json: Vec<Value> = posts
                    .iter()
                    .zip(&saved)
                    .map(|(p, s)| export_post_json(p, s, false))
                    .collect();
                let data = json!({ "exportTime": export_time, "totalPosts": posts.len(), "filters": filters, "posts": posts_json });
                let text = serde_json::to_string_pretty(&data)
                    .map_err(|e| AppError::runtime(format!("{e:#}")))?;
                std::fs::write(&out_path, text).map_err(|e| {
                    AppError::runtime(format!("failed to write {}: {e}", out_path.display()))
                })?;
            }
            SnsExportFormat::ArkmeJson => {
                let mut identity_cache: HashMap<String, Option<Value>> = HashMap::new();
                let uniq: Vec<String> = {
                    let mut seen = std::collections::BTreeSet::new();
                    posts
                        .iter()
                        .map(|p| p.username.as_str())
                        .filter(|u| seen.insert(u.to_string()))
                        .map(str::to_string)
                        .collect()
                };
                let book = self.contact_book(&wcdb, &uniq);
                let mut built = Vec::with_capacity(posts.len());
                for (i, (post, saved)) in posts.iter().zip(&saved).enumerate() {
                    let username = post.username.as_str();
                    let author = self.contact_identity(&wcdb, &book, &mut identity_cache, username).unwrap_or_else(|| {
                        json!({ "username": username, "wxid": username, "displayName": Some(post.nickname.as_str()).filter(|n| !n.is_empty()).unwrap_or(username) })
                    });
                    let (likes_detail, comments_detail) =
                        self.arkme_interaction_details(&wcdb, &book, &mut identity_cache, post);
                    let base = export_post_json(post, saved, true);
                    let b = base.as_object().cloned().unwrap_or_default();
                    let mut o = Map::new();
                    for k in ["id", "username", "nickname"] {
                        o.insert(k.into(), b.get(k).cloned().unwrap_or(Value::Null));
                    }
                    o.insert("author".into(), author);
                    for k in [
                        "createTime",
                        "createTimeStr",
                        "contentDesc",
                        "type",
                        "media",
                        "likes",
                        "comments",
                        "location",
                    ] {
                        if let Some(v) = b.get(k) {
                            o.insert(k.into(), v.clone());
                        }
                    }
                    o.insert("likesDetail".into(), Value::Array(likes_detail));
                    o.insert("commentsDetail".into(), Value::Array(comments_detail));
                    built.push(Value::Object(o));
                    if (i + 1) % 20 == 0 || i + 1 == posts.len() {
                        self.emit_progress("sns-arkme", "building ArkmeJSON", i + 1, posts.len());
                    }
                }
                let owner_wxid = Some(self.my_wxid_cleaned()).filter(|w| !w.is_empty());
                let record_owner = match owner_wxid.as_deref() {
                    Some(w) => self
                        .contact_identity(&wcdb, &book, &mut identity_cache, w)
                        .unwrap_or_else(|| json!({ "username": w, "wxid": w, "displayName": w })),
                    None => json!({ "username": "", "wxid": "", "displayName": "" }),
                };
                let data = json!({
                    "exportTime": export_time,
                    "format": "arkmejson",
                    "schemaVersion": "1.0.0",
                    "recordOwner": record_owner,
                    "mediaSelection": { "images": want_media, "livePhotos": want_media, "videos": want_media },
                    "totalPosts": posts.len(),
                    "filters": filters,
                    "posts": built
                });
                let text = serde_json::to_string_pretty(&data)
                    .map_err(|e| AppError::runtime(format!("{e:#}")))?;
                std::fs::write(&out_path, text).map_err(|e| {
                    AppError::runtime(format!("failed to write {}: {e}", out_path.display()))
                })?;
            }
            SnsExportFormat::Html => {
                let html = sns::generate_html(&posts, &saved, keyword, &avatar_map)
                    .map_err(|e| AppError::runtime(format!("{e:#}")))?;
                std::fs::write(&out_path, html).map_err(|e| {
                    AppError::runtime(format!("failed to write {}: {e}", out_path.display()))
                })?;
            }
        }
        self.emit_progress("sns", "export finished", posts.len(), posts.len());
        Ok(SnsExported {
            file_path: out_path,
            post_count: posts.len(),
            media_count,
        })
    }

    /// Arkme 导出用的一条动态的点赞和评论，每一项带着留下它的人的名字和头像。
    fn arkme_interaction_details(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
        post: &SnsPost,
    ) -> (Vec<Value>, Vec<Value>) {
        let raw_xml = post.raw_xml.as_str();
        let xml_likes = sns::parse_like_users_from_xml(raw_xml);
        let legacy_likes: Vec<sns::LikeUser> = post
            .likes
            .iter()
            .map(|n| sns::LikeUser {
                username: None,
                nickname: Some(n.clone()),
            })
            .collect();
        let (like_candidates, like_source) = if xml_likes.is_empty() {
            (legacy_likes, "legacy")
        } else {
            (xml_likes, "xml")
        };
        let mut likes_detail = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for like in like_candidates {
            let identity = like
                .username
                .as_deref()
                .and_then(|u| self.contact_identity(wcdb, book, cache, u));
            let idv = |k: &str| {
                identity
                    .as_ref()
                    .and_then(|i| i.get(k))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            let nickname = like
                .nickname
                .clone()
                .filter(|n| !n.is_empty())
                .or_else(|| idv("displayName"))
                .or_else(|| like.username.clone())
                .unwrap_or_default();
            let username = idv("username").or_else(|| like.username.clone());
            let key = format!("{}|{}", username.clone().unwrap_or_default(), nickname);
            if !seen.insert(key) {
                continue;
            }
            let mut o = Map::new();
            o.insert("nickname".into(), json!(nickname));
            for (k, v) in [
                ("username", username.clone()),
                ("wxid", username.clone()),
                ("alias", idv("alias")),
                ("wechatId", idv("wechatId")),
                ("remark", idv("remark")),
                ("nickName", idv("nickName")),
            ] {
                if let Some(v) = v {
                    o.insert(k.into(), json!(v));
                }
            }
            o.insert(
                "displayName".into(),
                json!(idv("displayName")
                    .filter(|d| !d.is_empty())
                    .or_else(|| Some(nickname.clone()).filter(|n| !n.is_empty()))
                    .or(username)
                    .unwrap_or_default()),
            );
            o.insert("source".into(), json!(like_source));
            likes_detail.push(Value::Object(o));
        }

        // 评论在补全动态时已由同一段 XML 解析好：不再解析第二次，否则没有 ID 的评论两次得到的 ID 对不上，
        // 同一条评论会列两遍（#1454）
        let base = &post.comments;
        let comment_source = if base.is_empty() { "legacy" } else { "xml" };
        let mut comments_detail = Vec::new();
        for c in base {
            let username = c.username.clone().filter(|u| !u.is_empty());
            let ref_username = c.ref_username.clone().filter(|u| !u.is_empty());
            let actor = username
                .as_deref()
                .and_then(|u| self.contact_identity(wcdb, book, cache, u));
            let ref_actor = ref_username
                .as_deref()
                .and_then(|u| self.contact_identity(wcdb, book, cache, u));
            let av = |a: &Option<Value>, k: &str| {
                a.as_ref()
                    .and_then(|i| i.get(k))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };
            let nickname = Some(c.nickname.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| av(&actor, "displayName"))
                .or_else(|| username.clone())
                .unwrap_or_default();
            let eff_username = av(&actor, "username").or_else(|| username.clone());
            let eff_ref_username = av(&ref_actor, "username").or_else(|| ref_username.clone());
            let mut o = Map::new();
            o.insert("id".into(), json!(c.id));
            o.insert("nickname".into(), json!(nickname));
            let mut put = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    o.insert(k.into(), json!(v));
                }
            };
            put("username", eff_username.clone());
            put("wxid", eff_username.clone());
            put("alias", av(&actor, "alias"));
            put("wechatId", av(&actor, "wechatId"));
            put("remark", av(&actor, "remark"));
            put("nickName", av(&actor, "nickName"));
            o.insert(
                "displayName".into(),
                json!(av(&actor, "displayName")
                    .filter(|d| !d.is_empty())
                    .or_else(|| Some(nickname.clone()).filter(|n| !n.is_empty()))
                    .or(eff_username)
                    .unwrap_or_default()),
            );
            o.insert("content".into(), json!(c.content));
            o.insert("refCommentId".into(), json!(c.ref_comment_id));
            let ref_nickname = c
                .ref_nickname
                .clone()
                .filter(|n| !n.is_empty())
                .or_else(|| av(&ref_actor, "displayName"));
            let mut put2 = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    o.insert(k.into(), json!(v));
                }
            };
            put2("refNickname", ref_nickname);
            put2("refUsername", eff_ref_username.clone());
            put2("refWxid", eff_ref_username);
            put2("refAlias", av(&ref_actor, "alias"));
            put2("refWechatId", av(&ref_actor, "wechatId"));
            put2("refRemark", av(&ref_actor, "remark"));
            put2("refNickName", av(&ref_actor, "nickName"));
            put2("refDisplayName", av(&ref_actor, "displayName"));
            if !c.emojis.is_empty() {
                o.insert("emojis".into(), json!(c.emojis));
            }
            o.insert("source".into(), json!(comment_source));
            comments_detail.push(Value::Object(o));
        }
        (likes_detail, comments_detail)
    }

    // ── 联系人 ──

    fn contact_identity(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
        username: &str,
    ) -> Option<Value> {
        let username = username.trim();
        if username.is_empty() {
            return None;
        }
        if let Some(hit) = cache.get(username) {
            return hit.clone();
        }
        let contact = wcdb.contact(username).ok().filter(Value::is_object);
        let pick = |key: &str| sns::to_optional_string(contact.as_ref()?.get(key));
        let alias = pick("alias");
        let remark = pick("remark");
        let nick = pick("nick_name");
        let display = remark
            .clone()
            .or_else(|| nick.clone())
            .or_else(|| alias.clone())
            .or_else(|| {
                book.get(username)
                    .and_then(|c| c.display_name.clone())
                    .filter(|d| !d.is_empty())
            })
            .unwrap_or_else(|| username.to_string());
        let mut o = Map::new();
        o.insert("username".into(), json!(username));
        o.insert("wxid".into(), json!(username));
        for (k, v) in [
            ("alias", alias.clone()),
            ("wechatId", alias),
            ("remark", remark),
            ("nickName", nick),
        ] {
            if let Some(v) = v {
                o.insert(k.into(), json!(v));
            }
        }
        o.insert("displayName".into(), json!(display));
        let v = Some(Value::Object(o));
        cache.insert(username.to_string(), v.clone());
        v
    }
}

/// 写进 JSON 和 Arkme JSON 导出的一条动态，带上它的媒体保存下来的文件 `saved`。
fn export_post_json(p: &SnsPost, saved: &[SavedMedia], arkme: bool) -> Value {
    let local = |path: &Option<String>| path.clone().filter(|l| !l.is_empty());
    let mut o = Map::new();
    o.insert("id".into(), json!(p.id));
    o.insert("username".into(), json!(p.username));
    o.insert("nickname".into(), json!(p.nickname));
    o.insert("createTime".into(), json!(p.create_time));
    o.insert(
        "createTimeStr".into(),
        json!(sns::zh_locale_from_ts(p.create_time)),
    );
    o.insert("contentDesc".into(), json!(p.content_desc));
    o.insert("type".into(), json!(p.kind));
    let media: Vec<Value> = p
        .media
        .iter()
        .enumerate()
        .map(|(mi, m)| {
            let files = saved.get(mi).cloned().unwrap_or_default();
            let mut mo = Map::new();
            mo.insert("url".into(), json!(m.url));
            mo.insert("thumb".into(), json!(m.thumb));
            if let Some(l) = local(&files.file) {
                mo.insert("localPath".into(), json!(l));
            }
            if arkme {
                if let Some(lp) = &m.live_photo {
                    let mut lo = Map::new();
                    lo.insert("url".into(), json!(lp.url));
                    lo.insert("thumb".into(), json!(lp.thumb));
                    if let Some(l) = local(&files.live) {
                        lo.insert("localPath".into(), json!(l));
                    }
                    mo.insert("livePhoto".into(), Value::Object(lo));
                }
            }
            Value::Object(mo)
        })
        .collect();
    o.insert("media".into(), Value::Array(media));
    o.insert("likes".into(), json!(p.likes));
    o.insert("comments".into(), json!(p.comments));
    if let Some(l) = &p.location {
        o.insert("location".into(), json!(l));
    }
    Value::Object(o)
}
