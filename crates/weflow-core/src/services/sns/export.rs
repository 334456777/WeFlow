//! 朋友圈的导出（`sns export`）：把时间线写成 json、html 或 arkmejson，可选同时保存媒体。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::{md5_hex, SnsMediaFetch, SnsTimelineQuery};
use crate::contract::{AvatarsCopied, SnsExported, SnsPost};
use crate::error::{AppError, AppResult};
use crate::fs_atomic::{copy_atomically, write_atomically};
use crate::services::identity::read_or_absent;
use crate::services::ServiceHub;
use crate::sns::{self, CachedContact, SavedMedia};
use weflow_native::wcdb::{Databases, Wcdb};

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

/// 把取到的媒体保存到 `dir`，文件名为 `stem` 加上按内容决定的扩展名；返回文件名。
///
/// # Errors
/// 写不进去时返回运行时错误。
fn save_fetched(
    dir: &Path,
    stem: &str,
    fetched: SnsMediaFetch,
    is_video: bool,
) -> AppResult<String> {
    let name = format!(
        "{stem}.{}",
        media_extension(&fetched.content_type, is_video)
    );
    let path = dir.join(&name);
    match fetched.data {
        Some(data) => write_atomically(&path, &data),
        None => copy_atomically(&fetched.cache_path, &path),
    }
    .map_err(|e| AppError::runtime(format!("failed to write {}: {e}", path.display())))?;
    Ok(name)
}

/// 动态的内容有没有读出来：没有发布时间，或者 XML 在 `<TimelineObject>` 中间断开的没有。
fn is_parsed(post: &SnsPost) -> bool {
    let xml = post.raw_xml.as_str();
    post.create_time > 0 && (!xml.contains("<TimelineObject") || xml.contains("</TimelineObject>"))
}

/// 导出时每次从时间线读的动态数。
const EXPORT_PAGE: i32 = 50;

/// 导出时同时下载的媒体或头像数。
const DOWNLOADS_AT_ONCE: usize = 5;

/// json 和 arkmejson 导出共有的两项：导出的时间和筛选动态的条件。
#[derive(Debug)]
struct ExportHeader {
    /// 导出的时间，UTC。
    export_time: String,
    /// 只导出哪些 wxid、含有哪段文字的动态。
    filters: Value,
}

/// 导出保存下来的媒体文件。
#[derive(Debug)]
struct ExportedMedia {
    /// 每条动态的每个媒体保存下来的文件，与动态和它们的媒体一一对应。
    saved: Vec<Vec<SavedMedia>>,
    /// 保存下来的文件数。
    count: usize,
    /// 没有取到的文件数；没有要媒体时为 `None`。
    missing: Option<usize>,
}

impl ExportedMedia {
    /// 还没有保存任何文件。
    fn none(posts: &[SnsPost]) -> Self {
        Self {
            saved: posts
                .iter()
                .map(|p| vec![SavedMedia::default(); p.media.len()])
                .collect(),
            count: 0,
            missing: None,
        }
    }

    /// 记下 `task` 保存成的文件 `local`（相对导出文件夹的路径）。
    fn record(&mut self, task: &MediaTask, local: String) {
        self.count += 1;
        let slot = self
            .saved
            .get_mut(task.post_idx)
            .and_then(|s| s.get_mut(task.media_idx));
        if let Some(slot) = slot {
            match task.kind {
                MediaKind::LivePhoto => slot.live = Some(local),
                MediaKind::Image | MediaKind::Video => slot.file = Some(local),
            }
        }
    }
}

/// 导出要保存的一个媒体文件。
#[derive(Debug)]
struct MediaTask {
    /// 媒体的种类。
    kind: MediaKind,
    /// 它在服务器上的地址。
    url: String,
    /// 解密它的密钥。
    key: Option<String>,
    /// 它属于第几条动态。
    post_idx: usize,
    /// 它是这条动态的第几个媒体。
    media_idx: usize,
    /// 这条动态的 ID。
    post_id: String,
}

impl MediaTask {
    /// 保存时的文件名，不带扩展名：动态的 ID 和媒体的序号，实况照片的视频再加上 `_live`。
    fn stem(&self) -> String {
        let suffix = if self.kind == MediaKind::LivePhoto {
            "_live"
        } else {
            ""
        };
        format!("{}_{}{suffix}", self.post_id, self.media_idx)
    }
}

/// 导出保存的媒体是哪一种。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaKind {
    /// 图片。
    Image,
    /// 视频。
    Video,
    /// 实况照片的视频，记在 [`SavedMedia::live`]。
    LivePhoto,
}

impl MediaKind {
    /// 内容类型认不出时，是否按视频以 `mp4` 为扩展名保存（[`media_extension`]）。
    fn is_video(self) -> bool {
        self != Self::Image
    }
}

/// 要保存的媒体文件：每条动态的每个媒体和它的实况照片的视频，没有地址的不算。
fn media_tasks(posts: &[SnsPost]) -> Vec<MediaTask> {
    let mut tasks = Vec::new();
    for (post_idx, post) in posts.iter().enumerate() {
        for (media_idx, m) in post.media.iter().enumerate() {
            let task = |kind: MediaKind, url: &str, key: Option<String>| MediaTask {
                kind,
                url: url.to_string(),
                key,
                post_idx,
                media_idx,
                post_id: post.id.clone(),
            };
            if !m.url.is_empty() {
                let kind = if sns::is_video_url(&m.url) {
                    MediaKind::Video
                } else {
                    MediaKind::Image
                };
                tasks.push(task(kind, &m.url, m.key.clone()));
            }
            if let Some(lp) = m.live_photo.as_ref().filter(|lp| !lp.url.is_empty()) {
                let key = lp
                    .key
                    .clone()
                    .filter(|k| !k.is_empty())
                    .or_else(|| m.key.clone());
                tasks.push(task(MediaKind::LivePhoto, &lp.url, key));
            }
        }
    }
    tasks
}

/// 动态的作者和他们的头像地址，每人一项，按第一次出现的顺序；没有头像地址的动态不算。
fn unique_avatars(posts: &[SnsPost]) -> Vec<(String, String)> {
    let mut unique: Vec<(String, String)> = Vec::new();
    for p in posts {
        let Some(avatar) = p.avatar_url.as_deref().filter(|a| !a.is_empty()) else {
            continue;
        };
        if !unique.iter().any(|(user, _)| *user == p.username) {
            unique.push((p.username.clone(), avatar.to_string()));
        }
    }
    unique
}

/// 动态的作者，每人一项，按第一次出现的顺序。
fn unique_usernames(posts: &[SnsPost]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    posts
        .iter()
        .map(|p| p.username.as_str())
        .filter(|u| seen.insert(u.to_string()))
        .map(str::to_string)
        .collect()
}

/// 建出文件夹 `dir`，连同它上面缺的各层。
///
/// # Errors
/// 建不出来时返回运行时错误。
fn create_dir(dir: &Path) -> AppResult<()> {
    std::fs::create_dir_all(dir)
        .map_err(|e| AppError::runtime(format!("failed to create {}: {e}", dir.display())))
}

/// 把 `data` 写成缩进的 JSON 文本。
///
/// # Errors
/// 写不成 JSON 时返回运行时错误。
fn pretty_json(data: &Value) -> AppResult<Vec<u8>> {
    serde_json::to_vec_pretty(data).map_err(|e| AppError::runtime(format!("{e:#}")))
}

impl ServiceHub {
    /// 把时间线写成 json、html 或 arkmejson，可选同时下载媒体。
    ///
    /// # Errors
    /// 格式不是这三种之一时返回错误（这时什么都不创建）；朋友圈或联系人的数据库读不出时返回错误
    /// （已读到的动态不写出）；文件夹或文件写不进去时返回错误。取不到的媒体和头像只计数。
    pub async fn sns_export_timeline(&self, opts: &SnsExportOptions) -> AppResult<SnsExported> {
        let format = SnsExportFormat::parse(&opts.format)?;
        create_dir(&opts.output_dir)?;
        let keyword = opts.keyword.as_deref().filter(|k| !k.is_empty());

        let wcdb = self.open_wcdb()?;
        // 导出先读动态，再从联系人中读作者的名字和头像
        wcdb.prefetch(&[Databases::Moments, Databases::Contacts])
            .map_err(AppError::from_native)?;
        let posts = self.load_export_posts(&wcdb, opts, keyword)?;
        if posts.is_empty() {
            return Ok(SnsExported {
                file_path: PathBuf::new(),
                post_count: 0,
                media_count: 0,
                unparsed: Some(0),
                media_missing: opts.export_media.then_some(0),
                avatars: (format == SnsExportFormat::Html).then(AvatarsCopied::default),
            });
        }

        let media_dir = opts.output_dir.join("media");
        let media = if opts.export_media {
            self.save_export_media(&posts, &media_dir).await?
        } else {
            ExportedMedia::none(&posts)
        };
        let (avatars, copied) = if format == SnsExportFormat::Html {
            let (avatars, copied) = self.save_export_avatars(&posts, &media_dir).await?;
            (avatars, Some(copied))
        } else {
            (HashMap::new(), None)
        };

        // 文件名用本地时间，与其他导出的页面一样；数据中的导出时间用 UTC
        let now_utc = chrono::Utc::now();
        let stamp = now_utc
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%dT%H-%M-%S")
            .to_string();
        let file_path = opts
            .output_dir
            .join(format!("朋友圈导出_{stamp}.{}", format.extension()));
        let header = ExportHeader {
            export_time: now_utc.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            filters: json!({ "usernames": opts.usernames, "keyword": keyword.unwrap_or("") }),
        };
        let contents = match format {
            SnsExportFormat::Json => pretty_json(&timeline_json(&posts, &media.saved, &header))?,
            SnsExportFormat::ArkmeJson => pretty_json(&self.arkme_json(
                &wcdb,
                &posts,
                &media.saved,
                &header,
                opts.export_media,
            )?)?,
            SnsExportFormat::Html => sns::generate_html(&posts, &media.saved, keyword, &avatars)
                .map_err(|e| AppError::runtime(format!("{e:#}")))?,
        };
        std::fs::write(&file_path, contents).map_err(|e| {
            AppError::runtime(format!("failed to write {}: {e}", file_path.display()))
        })?;
        self.emit_progress("sns", "export finished", posts.len(), posts.len());
        Ok(SnsExported {
            file_path,
            post_count: posts.len(),
            media_count: media.count,
            unparsed: Some(posts.iter().filter(|p| !is_parsed(p)).count()),
            media_missing: media.missing,
            avatars: copied,
        })
    }

    /// 逐页读出要导出的所有动态。
    ///
    /// 各页按时间线的全序排列（先按时间、再按行 ID，从新到旧），
    /// 所以按偏移能读到每条动态，包括同一秒发的和没有时间的。导出中途新发的动态会让后面的页都后移一条，
    /// 结果是重复一条而不是漏掉一条：按行 ID（`tid`）去掉重复的。
    ///
    /// # Errors
    /// 读不出的一页，或者读不出的发布者的名字，让导出以它的错误结束：已读到的几页不是完整的时间线。
    fn load_export_posts(
        &self,
        wcdb: &Wcdb,
        opts: &SnsExportOptions,
        keyword: Option<&str>,
    ) -> AppResult<Vec<SnsPost>> {
        let mut q = SnsTimelineQuery {
            limit: EXPORT_PAGE,
            offset: 0,
            usernames: opts.usernames.clone(),
            keyword: keyword.map(str::to_string),
            start: opts.start,
            end: opts.end,
        };
        let mut posts: Vec<SnsPost> = Vec::new();
        let mut loaded = HashSet::new();
        self.emit_progress("sns", "loading Moments…", 0, 0);
        loop {
            let batch =
                self.sns_timeline_with(wcdb, &q, |users| self.read_contact_book(wcdb, users))?;
            if batch.is_empty() {
                break;
            }
            let n = crate::num::saturating_i32(batch.len());
            posts.extend(batch.into_iter().filter(|p| loaded.insert(p.tid.clone())));
            self.emit_progress("sns", "loading Moments…", posts.len(), 0);
            match q.offset.checked_add(n) {
                Some(next) if n == EXPORT_PAGE => q.offset = next,
                _ => break,
            }
        }
        Ok(posts)
    }

    /// 把每条动态的媒体保存到 `media_dir`，每保存完一个报告一次进度。
    ///
    /// # Errors
    /// `media_dir` 建不出来，或者媒体写不进去时返回运行时错误；取不到的媒体不记下文件，只计数。
    async fn save_export_media(
        &self,
        posts: &[SnsPost],
        media_dir: &Path,
    ) -> AppResult<ExportedMedia> {
        use futures::{StreamExt, TryStreamExt};
        create_dir(media_dir)?;
        let tasks = media_tasks(posts);
        let total = tasks.len();
        let mut done = 0usize;
        let results: Vec<(MediaTask, Option<String>)> = futures::stream::iter(tasks)
            .map(|task| async move {
                let local = self
                    .export_media_file(
                        media_dir,
                        &task.stem(),
                        &task.url,
                        task.key.as_deref(),
                        task.kind.is_video(),
                    )
                    .await?;
                Ok::<_, AppError>((task, local))
            })
            .buffer_unordered(DOWNLOADS_AT_ONCE)
            .inspect(|_| {
                done += 1;
                self.emit_progress("sns-media", "downloading media", done, total);
            })
            .try_collect()
            .await?;
        let mut media = ExportedMedia::none(posts);
        for (task, local) in results {
            if let Some(local) = local {
                media.record(&task, local);
            }
        }
        media.missing = Some(total - media.count);
        Ok(media)
    }

    /// 把动态作者的头像保存到 `media_dir`（只用于 html），返回作者的 wxid 到头像文件的映射（取不到的头像不在其中）
    /// 和计数。
    ///
    /// # Errors
    /// `media_dir` 建不出来，或者头像写不进去时返回运行时错误。
    async fn save_export_avatars(
        &self,
        posts: &[SnsPost],
        media_dir: &Path,
    ) -> AppResult<(HashMap<String, String>, AvatarsCopied)> {
        use futures::{StreamExt, TryStreamExt};
        create_dir(media_dir)?;
        let unique = unique_avatars(posts);
        let total = unique.len();
        let fetched: Vec<(String, Option<String>)> = futures::stream::iter(unique)
            .map(|(user, avatar)| async move {
                let stem = format!("avatar_{}", &md5_hex(user.as_bytes())[..8]);
                let local = self
                    .export_media_file(media_dir, &stem, &avatar, None, false)
                    .await?;
                Ok::<_, AppError>((user, local))
            })
            .buffer_unordered(DOWNLOADS_AT_ONCE)
            .try_collect()
            .await?;
        self.emit_progress("sns-avatar", "downloading avatars", total, total);
        let avatars: HashMap<String, String> = fetched
            .into_iter()
            .filter_map(|(user, local)| Some((user, local?)))
            .collect();
        let copied = AvatarsCopied {
            requested: total,
            exported: avatars.len(),
            missing: total - avatars.len(),
        };
        Ok((avatars, copied))
    }

    /// 把 `url` 处的媒体保存到 `dir` 中以 `stem` 为名的文件，返回它相对导出文件夹的路径。
    ///
    /// 以前的导出已经保存过的不再下载；取不到时为 `None`。`is_video` 见 [`save_fetched`]。
    ///
    /// # Errors
    /// 取到了却写不进 `dir` 时返回运行时错误。
    async fn export_media_file(
        &self,
        dir: &Path,
        stem: &str,
        url: &str,
        key: Option<&str>,
        is_video: bool,
    ) -> AppResult<Option<String>> {
        let name = match saved_media(dir, stem) {
            Some(name) => name,
            None => match self.sns_fetch_media(url, key).await {
                Ok(fetched) => save_fetched(dir, stem, fetched, is_video)?,
                Err(_) => return Ok(None),
            },
        };
        Ok(Some(format!("media/{name}")))
    }

    /// arkmejson 导出的内容：动态带上作者和点赞、评论的人的名字，以及这份记录属于哪个账号。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn arkme_json(
        &self,
        wcdb: &Wcdb,
        posts: &[SnsPost],
        saved: &[Vec<SavedMedia>],
        header: &ExportHeader,
        want_media: bool,
    ) -> AppResult<Value> {
        let mut identity_cache: HashMap<String, Option<Value>> = HashMap::new();
        let book = self.read_contact_book(wcdb, &unique_usernames(posts))?;
        let mut built = Vec::with_capacity(posts.len());
        for (i, (post, saved)) in posts.iter().zip(saved).enumerate() {
            built.push(self.arkme_post(wcdb, &book, &mut identity_cache, post, saved)?);
            if (i + 1) % 20 == 0 || i + 1 == posts.len() {
                self.emit_progress("sns-arkme", "building ArkmeJSON", i + 1, posts.len());
            }
        }
        let record_owner = self.arkme_record_owner(wcdb, &book, &mut identity_cache)?;
        Ok(json!({
            "exportTime": header.export_time,
            "format": "arkmejson",
            "schemaVersion": "1.0.0",
            "recordOwner": record_owner,
            "mediaSelection": { "images": want_media, "livePhotos": want_media, "videos": want_media },
            "totalPosts": posts.len(),
            "filters": header.filters,
            "posts": built
        }))
    }

    /// arkmejson 导出中的一条动态：json 导出的各项，加上作者和点赞、评论的详情。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn arkme_post(
        &self,
        wcdb: &Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
        post: &SnsPost,
        saved: &[SavedMedia],
    ) -> AppResult<Value> {
        let username = post.username.as_str();
        let author = self.contact_identity(wcdb, book, cache, Some(username))?.unwrap_or_else(|| {
            json!({ "username": username, "wxid": username, "displayName": Some(post.nickname.as_str()).filter(|n| !n.is_empty()).unwrap_or(username) })
        });
        let (likes_detail, comments_detail) =
            self.arkme_interaction_details(wcdb, book, cache, post)?;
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
        Ok(Value::Object(o))
    }

    /// arkmejson 导出的 `recordOwner`：账号自己的名字；读不到账号的 wxid 时各项为空。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn arkme_record_owner(
        &self,
        wcdb: &Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
    ) -> AppResult<Value> {
        let owner_wxid = Some(self.my_wxid_cleaned()).filter(|w| !w.is_empty());
        Ok(match owner_wxid.as_deref() {
            Some(w) => self
                .contact_identity(wcdb, book, cache, Some(w))?
                .unwrap_or_else(|| json!({ "username": w, "wxid": w, "displayName": w })),
            None => json!({ "username": "", "wxid": "", "displayName": "" }),
        })
    }

    /// Arkme 导出用的一条动态的点赞和评论，每一项带着留下它的人的名字和头像。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn arkme_interaction_details(
        &self,
        wcdb: &Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
        post: &SnsPost,
    ) -> AppResult<(Vec<Value>, Vec<Value>)> {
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
        let mut seen = HashSet::new();
        for like in like_candidates {
            let identity = self.contact_identity(wcdb, book, cache, like.username.as_deref())?;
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
            let actor = self.contact_identity(wcdb, book, cache, username.as_deref())?;
            let ref_actor = self.contact_identity(wcdb, book, cache, ref_username.as_deref())?;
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
        Ok((likes_detail, comments_detail))
    }

    // ── 联系人 ──

    /// 一个人的各个名字；没有给出用户名时为 `None`。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn contact_identity(
        &self,
        wcdb: &Wcdb,
        book: &HashMap<String, CachedContact>,
        cache: &mut HashMap<String, Option<Value>>,
        username: Option<&str>,
    ) -> AppResult<Option<Value>> {
        let Some(username) = username.map(str::trim).filter(|u| !u.is_empty()) else {
            return Ok(None);
        };
        if let Some(hit) = cache.get(username) {
            return Ok(hit.clone());
        }
        let contact = read_or_absent(wcdb.contact(username))?.unwrap_or_default();
        let pick = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
        let alias = pick(&contact.alias);
        let remark = pick(&contact.remark);
        let nick = pick(&contact.nick_name);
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
        Ok(v)
    }
}

/// json 导出的内容：`saved` 是每条动态的媒体保存下来的文件。
fn timeline_json(posts: &[SnsPost], saved: &[Vec<SavedMedia>], header: &ExportHeader) -> Value {
    let posts_json: Vec<Value> = posts
        .iter()
        .zip(saved)
        .map(|(p, s)| export_post_json(p, s, false))
        .collect();
    json!({ "exportTime": header.export_time, "totalPosts": posts.len(), "filters": header.filters, "posts": posts_json })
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

#[cfg(test)]
mod tests {
    use super::*;
    use weflow_native::fixture::TestDir;

    /// 取到的媒体写不进去是错误，说明写的是哪个文件；写得进去时给出按内容决定的文件名。
    #[test]
    fn media_that_cannot_be_saved_is_an_error() {
        let dir = TestDir::new("weflow-sns-save");
        let fetched = |data: Option<&[u8]>, cache: &str| SnsMediaFetch {
            data: data.map(<[u8]>::to_vec),
            content_type: "image/png".into(),
            cache_path: dir.join(cache),
        };
        std::fs::write(dir.join("cached.mp4"), b"video").unwrap();
        for (media, saved) in [
            (fetched(Some(b"png"), "none"), &b"png"[..]),
            (fetched(None, "cached.mp4"), b"video"),
        ] {
            assert_eq!(save_fetched(&dir, "1_0", media, false).unwrap(), "1_0.png");
            assert_eq!(std::fs::read(dir.join("1_0.png")).unwrap(), saved);
        }
        let absent = dir.join("absent");
        for media in [fetched(Some(b"png"), "none"), fetched(None, "cached.mp4")] {
            let err = save_fetched(&absent, "1_0", media, false).unwrap_err();
            let path = absent.join("1_0.png");
            assert!(
                err.message.contains(&path.display().to_string()),
                "{}",
                err.message
            );
        }
    }

    /// 没有发布时间，或者 XML 断在中间的动态没有读出来；没有文字、没有图片的动态照样是读出来的。
    #[test]
    fn a_post_is_parsed_when_it_has_a_time_and_a_whole_xml() {
        let post =
            |xml: &str| sns::enrich_post(weflow_native::sns::parse_post(7, "wxid_a", xml), None);
        let time = "<createTime>1700000000</createTime>";
        for (xml, parsed) in [
            (
                format!("<SnsDataItem><TimelineObject>{time}</TimelineObject></SnsDataItem>"),
                true,
            ),
            (format!("<SnsDataItem>{time}</SnsDataItem>"), true),
            (
                format!("<SnsDataItem><TimelineObject>{time}<contentDesc>hal"),
                false,
            ),
            (
                "<SnsDataItem><TimelineObject></TimelineObject></SnsDataItem>".into(),
                false,
            ),
            (String::new(), false),
            ("28b52ffd00".into(), false),
        ] {
            assert_eq!(is_parsed(&post(&xml)), parsed, "{xml}");
        }
    }
}
