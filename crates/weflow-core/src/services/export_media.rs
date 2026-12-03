//! 从微信中复制出消息的媒体（`export media`，以及带 `--media` 的导出）：每条消息的图片、语音、视频、表情或文件，
//! 以及发言者或列表各行的头像。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::identity::read_or_absent;
use super::image::{CacheWrites, Since};
use super::*;
use crate::api::{self, ApiExportedMedia, ApiMediaOptions};
use crate::chat_msg::{self, ChatMessage};
use crate::fs_atomic::{copy_atomically, write_atomically};
use crate::message::xml::rx;
use crate::sync::MutexExt;
use weflow_native::msg::Order;

impl ServiceHub {
    /// 按 CDN 地址 `cdn_url`（不为空）下载表情，已下载过的直接取缓存；下载不到时为 `None`。
    ///
    /// # Errors
    ///
    /// 写不进缓存时返回运行时错误。
    async fn chat_download_emoji(
        &self,
        cdn_url: &str,
        md5: Option<&str>,
    ) -> AppResult<Option<PathBuf>> {
        let key = md5
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                use md5::{Digest, Md5};
                let mut h = Md5::new();
                h.update(cdn_url.as_bytes());
                h.finalize().iter().map(|b| format!("{b:02x}")).collect()
            });
        let dir = self.emoji_cache_dir();
        if let Some(p) = Self::cached_emoji(&dir, &key) {
            return Ok(Some(p));
        }
        // 校验证书，只有证书上写着别的主机名的那几台表情主机除外（#814）
        let Ok(client) = crate::http_client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .danger_accept_invalid_certs(crate::http_client::sticker_certificate_unchecked(cdn_url))
            .build()
        else {
            return Ok(None);
        };
        // 客户端自己跟随重定向（reqwest 的默认策略）：拿到的响应是最后一个
        let Ok(resp) = client.get(cdn_url).send().await else {
            return Ok(None);
        };
        if resp.status().as_u16() != 200 {
            return Ok(None);
        }
        // 重定向之后表情的实际地址：字节看不出格式时，地址里的文件名也许能看出来
        let url = resp.url().to_string();
        let Some(bytes) = resp.bytes().await.ok().filter(|b| !b.is_empty()) else {
            return Ok(None);
        };
        let ext = match crate::decrypt::detect_image_extension(&bytes) {
            ".bin" | ".wxgf" => rx(r"(?i)\.(gif|png|jpe?g|webp)(?:\?|$)")
                .captures(&url)
                .map(|c| format!(".{}", c[1].to_lowercase()))
                .unwrap_or_else(|| ".gif".into()),
            e => e.to_string(),
        };
        let path = dir.join(format!("{key}{ext}"));
        write_atomically(&path, &bytes).map_err(|e| not_written(&path, &e))?;
        Ok(Some(path))
    }

    /// 复制一条消息的媒体；文件不在本机、读不了、转换不了或者下载不到时为 `None`。
    ///
    /// # Errors
    ///
    /// 写不进去时返回运行时错误，媒体所在的数据库读不出来时返回数据库层的错误。
    async fn export_media_for_message(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        msg: &ChatMessage,
        talker: &str,
        session_dir: &Path,
        opts: &ApiMediaOptions,
    ) -> AppResult<Option<ApiExportedMedia>> {
        if opts.files && is_file_message(msg.xml_type()) {
            let found =
                self.message_file(wcdb, msg.file_md5(), msg.file_name(), msg.create_time)?;
            let Some((source, file_name)) = found else {
                return Ok(None);
            };
            let to = MediaTarget {
                session_dir,
                written: None,
            };
            return put_media(
                &to,
                ("file", "files"),
                file_name,
                MediaSource::Copy(&source),
                false,
            );
        }
        if msg.local_type == 47 && opts.emojis {
            let Some(url) = msg.emoji_cdn_url.as_deref().filter(|u| !u.is_empty()) else {
                return Ok(None);
            };
            let Some(path) = self
                .chat_download_emoji(url, msg.emoji_md5.as_deref())
                .await?
            else {
                return Ok(None);
            };
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_else(|| ".gif".into());
            let base = api::sanitize_file_name(
                msg.emoji_md5
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(""),
                &message_file_stem("emoji", msg),
            );
            let to = MediaTarget {
                session_dir,
                written: None,
            };
            return put_media(
                &to,
                ("emoji", "emojis"),
                format!("{base}{ext}"),
                MediaSource::Copy(&path),
                false,
            );
        }
        self.export_local_media(msg, talker, session_dir, opts, None)?
            .copied()
    }

    /// 把 `msgs` 的媒体复制到 `<out dir>/media/<out name>/{images,voices,videos,emojis,files}`，
    /// 并把每个文件记在它的消息上；要求的头像放在旁边的 `avatars/` 中（见 [`Self::export_avatars`]）。
    ///
    /// # Errors
    ///
    /// 写不进去时返回运行时错误，媒体所在的数据库读不出来时返回数据库层的错误；
    /// 文件不在本机、读不了、转换不了或者下载不到的只计数。
    pub(super) async fn attach_export_media(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        msgs: &mut [crate::message::ExportMsg],
        session_id: &str,
        out: &Path,
        opts: &ApiMediaOptions,
    ) -> AppResult<ExportMedia> {
        use crate::message::MediaRef;
        let (session_dir, prefix) = media_dir(out);
        let wanted = |m: &crate::message::ExportMsg| match m.local_type {
            3 => opts.images,
            34 => opts.voices,
            43 => opts.videos,
            47 => opts.emojis,
            _ => opts.files && is_file_message(m.xml_type.as_deref()),
        };
        let todo: Vec<usize> = (0..msgs.len()).filter(|i| wanted(&msgs[*i])).collect();
        let in_order =
            |m: &crate::message::ExportMsg| copied_in_order(m.local_type, m.xml_type.as_deref());
        let chat_msg = |m: &crate::message::ExportMsg| ChatMessage {
            local_id: m.local_id,
            server_id: m.server_id,
            server_id_raw: m.server_id_raw.clone().unwrap_or_default(),
            local_type: m.local_type,
            create_time: m.create_time,
            image_md5: m.image_md5.clone(),
            image_dat_name: m.image_dat_name.clone(),
            video_md5: m.video_md5.clone(),
            emoji_cdn_url: m.emoji_cdn_url.clone(),
            emoji_md5: m.emoji_md5.clone(),
            // 用来找到文件消息的文件
            t49: is_file_message(m.xml_type.as_deref()).then(|| {
                Box::new(chat_msg::Type49Info {
                    xml_type: m.xml_type.clone(),
                    file_name: m.file_name.clone(),
                    file_md5: m.file_md5.clone(),
                    ..Default::default()
                })
            }),
            ..Default::default()
        };
        let total = todo.len();
        let mut results: Vec<Option<ApiExportedMedia>> = (0..total).map(|_| None).collect();
        // 两轮共用一个计数器，进度不会倒退
        let finished = std::sync::atomic::AtomicUsize::new(0);
        {
            let local: Vec<usize> = (0..total).filter(|k| !in_order(&msgs[todo[*k]])).collect();
            let run = ExportRun::new(self);
            let shared: &[crate::message::ExportMsg] = msgs;
            let found = export_in_parallel(
                &local,
                |k| shared[todo[k]].local_type == 3,
                |k| {
                    let msg = chat_msg(&shared[todo[k]]);
                    self.export_local_media(&msg, session_id, &session_dir, opts, Some(&run))
                },
                || {
                    let done = finished.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    self.emit_progress("export", "copying media", done, total);
                },
            )?;
            for (k, r) in found {
                results[k] = r;
            }
        }
        for k in 0..total {
            let m = &msgs[todo[k]];
            if in_order(m) {
                results[k] = self
                    .export_media_for_message(wcdb, &chat_msg(m), session_id, &session_dir, opts)
                    .await?;
                let done = finished.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                self.emit_progress("export", "copying media", done, total);
            }
        }
        let mut exported = 0usize;
        for (k, r) in results.into_iter().enumerate() {
            let Some(r) = r else { continue };
            let sub = match r.kind {
                "image" => "images",
                "voice" => "voices",
                "video" => "videos",
                "file" => "files",
                _ => "emojis",
            };
            msgs[todo[k]].media = Some(MediaRef {
                kind: r.kind,
                relative_path: format!("{prefix}/{sub}/{}", r.file_name),
            });
            exported += 1;
        }
        let avatars = match opts.avatars {
            Some(source) => Some(
                self.export_avatars(wcdb, msgs, session_id, &session_dir, &prefix, source)
                    .await?,
            ),
            None => None,
        };
        Ok(ExportMedia {
            copied: crate::contract::MediaCopied {
                requested: total,
                exported,
                missing: total - exported,
                dir: session_dir,
                avatars: avatars.as_ref().map(|a| a.copied),
            },
            avatars: avatars.map(|a| a.paths).unwrap_or_default(),
        })
    }

    /// `msgs` 中发言者（账号所有者、私聊的对方、群成员）的头像，
    /// 写到 `<session_dir>/avatars/`（见 [`Self::write_avatars`]）。
    ///
    /// # Errors
    ///
    /// 同 [`Self::write_avatars`]。
    async fn export_avatars(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        msgs: &[crate::message::ExportMsg],
        session_id: &str,
        session_dir: &Path,
        prefix: &str,
        source: api::AvatarSource,
    ) -> AppResult<Avatars> {
        let me = self.my_wxid_cleaned();
        let is_group = session_id.ends_with("@chatroom");
        let mut users: Vec<String> = Vec::new();
        for m in msgs {
            let user = if m.is_send {
                me.as_str()
            } else if is_group {
                m.sender_username.as_str()
            } else {
                session_id
            };
            if !user.is_empty() && !users.iter().any(|u| u == user) {
                users.push(user.to_string());
            }
        }
        self.write_avatars(wcdb, users, session_dir, prefix, source)
            .await
    }

    /// 列表（带 `--media avatar` 的 `export sessions`、`export contacts`）各行的头像，供它的 HTML 页面使用。
    ///
    /// 与 `write_avatars` 一样写到 `out` 旁边的 `media/<out name>/avatars/`。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，读不出头像或联系人时返回数据库层的错误，写不进去时返回运行时错误。
    pub async fn export_list_avatars(
        &self,
        users: Vec<String>,
        out: &Path,
        source: api::AvatarSource,
    ) -> AppResult<Avatars> {
        let wcdb = self.open_wcdb()?;
        let (dir, prefix) = media_dir(out);
        self.write_avatars(&wcdb, users, &dir, &prefix, source)
            .await
    }

    /// 把 `users` 的头像写到 `<dir>/avatars/`：用本机上微信保存的头像；没有时，
    /// 来源为 [`AvatarSource::Download`](api::AvatarSource::Download) 就下载联系人头像地址上的图片。
    /// 没有头像的在页面上仍显示首字，只计数。
    ///
    /// # Errors
    ///
    /// 读不出头像或联系人时返回数据库层的错误，写不进去时返回运行时错误。
    async fn write_avatars(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        users: Vec<String>,
        dir: &Path,
        prefix: &str,
        source: api::AvatarSource,
    ) -> AppResult<Avatars> {
        use futures::StreamExt as _;
        if users.is_empty() {
            return Ok(Avatars::default());
        }
        let dir = dir.join("avatars");
        std::fs::create_dir_all(&dir).map_err(|e| not_written(&dir, &e))?;
        let requested = users.len();
        let mut pictures: Vec<(String, Vec<u8>)> = Vec::new();
        let mut elsewhere: Vec<String> = Vec::new();
        for user in users {
            match read_or_absent(wcdb.head_image(&user))? {
                Some(bytes) => pictures.push((user, bytes)),
                None => elsewhere.push(user),
            }
        }
        if source == api::AvatarSource::Download && !elsewhere.is_empty() {
            let urls = self.read_contact_avatars(wcdb, &elsewhere)?;
            let wanted: Vec<(String, String)> = elsewhere
                .into_iter()
                .filter_map(|user| {
                    let url = urls.get(&user)?.clone();
                    Some((user, url))
                })
                .collect();
            let total = wanted.len();
            self.emit_progress("export", "downloading avatars", 0, total);
            let fetched: Vec<(String, Option<Vec<u8>>)> = futures::stream::iter(wanted)
                .map(|(user, url)| async move { (user, avatar_picture(&url).await) })
                .buffer_unordered(5)
                .collect()
                .await;
            self.emit_progress("export", "downloading avatars", total, total);
            pictures.extend(fetched.into_iter().filter_map(|(u, b)| Some((u, b?))));
        }
        let paths = pictures
            .into_iter()
            .map(|(user, bytes)| {
                let ext = crate::image::ImageFormat::of(&bytes).map_or(".jpg", |f| f.extension());
                // 用用户 ID 的哈希命名：ID 里可能有文件名不能用的字符
                let hash: String = {
                    use md5::{Digest, Md5};
                    Md5::digest(user.as_bytes())
                        .iter()
                        .take(6)
                        .map(|b| format!("{b:02x}"))
                        .collect()
                };
                let file = format!("{hash}{ext}");
                let path = dir.join(&file);
                write_atomically(&path, &bytes).map_err(|e| not_written(&path, &e))?;
                Ok((user, format!("{prefix}/avatars/{file}")))
            })
            .collect::<AppResult<HashMap<String, String>>>()?;
        Ok(Avatars {
            copied: crate::contract::AvatarsCopied {
                requested,
                exported: paths.len(),
                missing: requested - paths.len(),
            },
            paths,
        })
    }

    /// 图片、语音和视频：不需要联网的媒体，所以可以在多个线程上处理（共用 `run`，即它们所属的这次导出，
    /// 见 [`ExportRun`]）。
    ///
    /// # Errors
    ///
    /// 写不进去时返回运行时错误，语音所在的数据库、视频的媒体索引读不出来时返回数据库层的错误；
    /// 图片的媒体索引读不出来时为 [`LocalMedia::Unread`]。
    fn export_local_media(
        &self,
        msg: &ChatMessage,
        talker: &str,
        session_dir: &Path,
        opts: &ApiMediaOptions,
        run: Option<&ExportRun>,
    ) -> AppResult<LocalMedia> {
        let to = MediaTarget {
            session_dir,
            written: run.map(|r| &r.files),
        };
        let put = |kind: &'static str,
                   sub: &str,
                   file_name: String,
                   source: MediaSource<'_>,
                   thumbnail: bool| {
            put_media(&to, (kind, sub), file_name, source, thumbnail).map(LocalMedia::from)
        };
        if msg.local_type == 3 && opts.images {
            // 查找图片用的目录和索引在整次导出中只检查一次
            let since = run.map_or_else(Since::now, |r| r.since);
            let payload = ImagePayload {
                session_id: Some(talker.to_string()),
                image_md5: msg.image_md5.clone().filter(|m| !m.is_empty()),
                image_dat_name: msg.image_dat_name.clone().filter(|m| !m.is_empty()),
                create_time: Some(msg.create_time).filter(|t| *t != 0),
                force: true,
                prefer_file_path: true,
                ..Default::default()
            };
            // 刚解密的图片写在这里；只有从 WXGF 转换来的图片同时写进缓存
            let decrypted = self.image_decrypt_data(&payload, since, CacheWrites::OnlyWxgf);
            let (bytes, thumbnail) = match decrypted.fresh {
                Some(fresh) => (fresh.data, fresh.thumbnail),
                None => {
                    let path = decrypted.result.local_path.or_else(|| {
                        self.image_resolve_cache_since(
                            &ImagePayload {
                                force: false,
                                ..payload
                            },
                            since,
                        )
                        .local_path
                    });
                    // `prefer_file_path` 的回答是文件路径
                    let Some((path, bytes)) =
                        path.and_then(|path| std::fs::read(&path).ok().map(|bytes| (path, bytes)))
                    else {
                        return Ok(decrypted
                            .unread
                            .map_or(LocalMedia::Missing, LocalMedia::Unread));
                    };
                    (bytes, crate::image::is_thumbnail_path(&path))
                }
            };
            let ext = api_detect_image_ext(&bytes);
            let base = api::sanitize_file_name(
                msg.image_md5
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(msg.image_dat_name.as_deref())
                    .unwrap_or(""),
                &message_file_stem("image", msg),
            );
            let copied = put_media(
                &to,
                ("image", "images"),
                format!("{base}{ext}"),
                MediaSource::Bytes(&bytes),
                thumbnail,
            )?;
            let copied = copied.map(|m| ApiExportedMedia { thumbnail, ..m });
            return Ok(copied.into());
        }
        if msg.local_type == 34 && opts.voices {
            let server = if msg.server_id_raw.is_empty() || msg.server_id_raw == "0" {
                msg.server_id.to_string()
            } else {
                msg.server_id_raw.clone()
            };
            let server = if server == "0" { None } else { Some(server) };
            let (msg_id, time) = (
                msg.local_id.to_string(),
                Some(msg.create_time).filter(|t| *t != 0),
            );
            let wav = match run.and_then(|run| run.wcdb(self)) {
                Some(wcdb) => {
                    self.voice_data_with(wcdb, talker, &msg_id, time, server.as_deref(), None)
                }
                None => self.voice_data(talker, &msg_id, time, server.as_deref(), None),
            };
            let wav = match wav {
                Ok(wav) => wav,
                // 数据库打不开或读不出来：语音在不在本机都不知道（#1534）
                Err(e) if matches!(e.code.as_str(), "native_error" | "config_error") => {
                    return Err(e)
                }
                // 数据库里没有这条语音，或者解不了码
                Err(_) => return Ok(LocalMedia::Missing),
            };
            return put(
                "voice",
                "voices",
                format!("{}.wav", message_file_stem("voice", msg)),
                MediaSource::Bytes(&wav),
                false,
            );
        }
        if msg.local_type == 43 && opts.videos {
            let Some(md5) = msg.video_md5.as_deref().filter(|m| !m.is_empty()) else {
                return Ok(LocalMedia::Missing);
            };
            let xml_md5 = crate::video::parse_video_md5(&msg.raw_content).unwrap_or_default();
            let own;
            let videos = match run {
                Some(run) => run.videos.as_ref(),
                None => {
                    own = self.video_folder();
                    own.as_ref()
                }
            };
            let Some(videos) = videos else {
                return Ok(LocalMedia::Missing);
            };
            let month = crate::image::year_month_from_create_time(Some(msg.create_time));
            let Some(video) = self.video_file_path(videos, &[md5, &xml_md5], &month)? else {
                return Ok(LocalMedia::Missing);
            };
            let ext = video
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_else(|| ".mp4".into());
            let base = api::sanitize_file_name(md5, &message_file_stem("video", msg));
            return put(
                "video",
                "videos",
                format!("{base}{ext}"),
                MediaSource::Copy(&video),
                false,
            );
        }
        Ok(LocalMedia::Missing)
    }
}

/// 一条消息的图片、语音或视频导出得怎样（[`ServiceHub::export_local_media`]）。
enum LocalMedia {
    Copied(ApiExportedMedia),
    /// 文件不在本机、读不了或者转换不了。
    Missing,
    /// 微信的媒体索引读不出来，按别的办法也没有得到图片：不知道它在不在本机（#1584）。
    Unread(AppError),
}

impl From<Option<ApiExportedMedia>> for LocalMedia {
    fn from(copied: Option<ApiExportedMedia>) -> Self {
        copied.map_or(Self::Missing, Self::Copied)
    }
}

impl LocalMedia {
    /// 复制的文件，缺失时为 `None`。
    ///
    /// # Errors
    ///
    /// 不知道图片在不在本机时返回数据库层的错误。
    fn copied(self) -> AppResult<Option<ApiExportedMedia>> {
        match self {
            Self::Copied(media) => Ok(Some(media)),
            Self::Missing => Ok(None),
            Self::Unread(error) => Err(error),
        }
    }
}

/// 在几个线程上用 `export` 导出 `jobs` 中每一条消息的图片、语音和视频，每导出一条调用一次 `finished`；
/// 返回每一条和它的结果，顺序不定。`is_image` 判断一条是不是图片。
///
/// # Errors
///
/// 某一条失败时返回它的错误，还没有开始的不再导出。
fn export_in_parallel(
    jobs: &[usize],
    is_image: impl Fn(usize) -> bool,
    export: impl Fn(usize) -> AppResult<LocalMedia> + Sync,
    finished: impl Fn() + Sync,
) -> AppResult<Vec<(usize, Option<ApiExportedMedia>)>> {
    let results = in_parallel(jobs, |job| {
        let result = export(job)?;
        finished();
        Ok(result)
    })?;
    results
        .into_iter()
        .map(|(job, result)| {
            // 图片自己的文件不在磁盘上、但另一条消息显示同一张图（md5 相同）且那条先找到时，仍然导出：
            // 那次的结果记在 `image_state` 中。哪条消息先处理取决于线程，所以等全部完成后再找一次，
            // 媒体索引读不出来的也是这时还找不到才算失败。
            let result = match result {
                LocalMedia::Missing | LocalMedia::Unread(_) if is_image(job) => export(job)?,
                settled => settled,
            };
            Ok((job, result.copied()?))
        })
        .collect()
}

/// 写 `path` 失败的错误。
fn not_written(path: &Path, error: &std::io::Error) -> AppError {
    AppError::runtime(format!("failed to write {}: {error}", path.display()))
}

/// 在几个线程上（[`media_workers`]）对 `jobs` 中的每一项运行 `work`，返回每一项和它的结果，顺序不定。
///
/// # Errors
///
/// 某一项失败时返回它的错误，还没有开始的不再运行；几项同时失败时是其中的一个。
fn in_parallel<T: Send>(
    jobs: &[usize],
    work: impl Fn(usize) -> AppResult<T> + Sync,
) -> AppResult<Vec<(usize, T)>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let (next, failed) = (AtomicUsize::new(0), AtomicBool::new(false));
    let done = std::sync::Mutex::new(Vec::with_capacity(jobs.len()));
    std::thread::scope(|scope| {
        for _ in 0..media_workers(jobs.len()) {
            scope.spawn(|| {
                while !failed.load(Ordering::Relaxed) {
                    let Some(&job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let result = work(job);
                    failed.fetch_or(result.is_err(), Ordering::Relaxed);
                    done.lock_or_panic().push(result.map(|r| (job, r)));
                }
            });
        }
    });
    done.into_inner_or_panic().into_iter().collect()
}

/// 导出文件内容的优劣，最好的最大：完整版胜过缩略图，其次比文件大小。
type MediaRank = (bool, u64);

/// 一次媒体导出写的文件，以及每个文件内容的优劣。
///
/// 共用一张图片的消息共用它的文件，媒体线程同时导出它们：不论谁先到，高清版都会替换缩略图，
/// 所以导出的结果不取决于线程的先后（#52）。
///
/// 新文件直接写在原位，不经过临时文件再改名：在 Windows 上改名会再经过一遍所有文件系统过滤驱动，
/// 约占带媒体的导出一半的时间。进程被杀掉时写了一半的文件由 [`INCOMPLETE`] 发现：导出往某个文件夹写文件期间，
/// 文件夹里有这个标记，丢弃 `ExportedFiles` 时再把标记删掉。
#[derive(Default)]
pub(super) struct ExportedFiles {
    written: std::sync::Mutex<Written>,
    /// 某个线程写完一个文件时发出信号，通知等着写同一个文件的线程。
    done: std::sync::Condvar,
}

/// [`ExportedFiles`] 保存的内容。
#[derive(Default)]
struct Written {
    ranks: HashMap<PathBuf, MediaRank>,
    /// 到目前为止写过的文件夹，以及每个文件夹在导出之前的状态。
    folders: HashMap<PathBuf, Folder>,
    /// 线程正在写的文件。只有写同一个文件的线程才互相等待：文件在锁外写，所以不同的文件可以同时写。
    writing: HashSet<PathBuf>,
}

/// 导出第一次往文件夹里写文件时，文件夹的状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Folder {
    /// 这次导出建的：没有以前的导出留下的文件。
    Made,
    /// 以前的导出在这里完成了：保留它留下的文件。
    Finished,
    /// 以前的导出往这里写文件时被中止了（有 [`INCOMPLETE`]）：它留下的文件都可能不完整，所以每个都重新写。
    Stopped,
}

/// 导出往媒体文件夹写文件期间放在其中的标记（见 [`ExportedFiles`]）。
const INCOMPLETE: &str = ".weflow-export-incomplete";

impl ExportedFiles {
    fn lock(&self) -> std::sync::MutexGuard<'_, Written> {
        self.written
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for ExportedFiles {
    /// 删掉写过的文件夹中的标记：导出已经完成，或者在删掉写了一半的文件之后失败了。
    fn drop(&mut self) {
        for dir in self.lock().folders.keys() {
            // 标记已经不在时无需处理
            let _ = std::fs::remove_file(dir.join(INCOMPLETE));
        }
    }
}

/// 让文件夹 `dir` 可以写入：确保它存在并放好 [`INCOMPLETE`]，返回它在这之前的状态。
fn open_folder(dir: &Path) -> std::io::Result<Folder> {
    let made = make_dir(dir)?;
    let marker = dir.join(INCOMPLETE);
    let stopped = !made && marker.exists();
    std::fs::write(&marker, b"")?;
    Ok(if made {
        Folder::Made
    } else if stopped {
        Folder::Stopped
    } else {
        Folder::Finished
    })
}

/// 把 `bytes` 直接写到还不存在的 `path`；写入失败时删掉写了一半的文件。
/// `path` 其实已经存在时，经临时文件替换它（[`write_atomically`]）。
fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return write_atomically(path, bytes)
        }
        Err(e) => return Err(e),
    };
    let written = file.write_all(bytes);
    drop(file);
    if written.is_err() {
        // 文件已经不在时无需删除
        let _ = std::fs::remove_file(path);
    }
    written
}

/// 一次媒体导出中，各条消息并行复制媒体时共用的东西。
struct ExportRun {
    /// 到目前为止写过的文件。
    files: ExportedFiles,
    /// 微信的视频目录，整次导出最多列一次（没有账号目录时为 `None`）。
    videos: Option<crate::video::VideoFolder>,
    /// 从这一时刻起，查找图片用的目录检查过一次就沿用，不再重新检查（#1099）。
    since: Since,
    /// 数据库，第一条语音需要时打开，整次导出只打开一次（打不开时为 `None`：这时每条语音像单独导出时一样自己去打开）。
    wcdb: std::sync::OnceLock<Option<weflow_native::wcdb::Wcdb>>,
}

impl ExportRun {
    /// `hub` 的账号的一次媒体导出。
    fn new(hub: &ServiceHub) -> Self {
        Self {
            files: ExportedFiles::default(),
            videos: hub.video_folder(),
            since: Since::now(),
            wcdb: std::sync::OnceLock::new(),
        }
    }

    /// `hub` 的账号的数据库，由第一个调用者打开。
    fn wcdb(&self, hub: &ServiceHub) -> Option<&weflow_native::wcdb::Wcdb> {
        self.wcdb.get_or_init(|| hub.open_wcdb().ok()).as_ref()
    }
}

/// 一个会话的媒体放到哪里。
struct MediaTarget<'a> {
    session_dir: &'a Path,
    /// 它所属的这次导出写过的文件；一次导出多条消息时才有。
    written: Option<&'a ExportedFiles>,
}

/// 导出的媒体文件从哪里来。
enum MediaSource<'a> {
    Bytes(&'a [u8]),
    Copy(&'a Path),
}

impl MediaSource<'_> {
    /// 写 `full` 失败（`error`）时的结果：来源自己读不完（如磁盘上有坏的扇区）时算缺失，否则是写的失败。
    fn failed(&self, full: &Path, error: &std::io::Error) -> AppResult<Option<ApiExportedMedia>> {
        if let Self::Copy(src) = self {
            let whole = std::fs::File::open(src)
                .and_then(|mut file| std::io::copy(&mut file, &mut std::io::sink()));
            if whole.is_err() {
                return Ok(None);
            }
        }
        Err(not_written(full, error))
    }
}

/// 在 `<session_dir>/<sub>` 下写出（或复制）一个导出的文件；`file_name` 也可以带下一级文件夹（`2024-01/report.pdf`）。
///
/// 已有的文件保留，除非是这次导出（`written`）从较差的版本写的：这时完整版（不是 `thumbnail`），
/// 或者同类中更大的文件，会替换它。
///
/// 来源是空的或者读不了时为 `None`。
///
/// # Errors
///
/// 建不了文件夹或写不进去时返回运行时错误。
fn put_media(
    to: &MediaTarget<'_>,
    (kind, sub): (&'static str, &str),
    file_name: String,
    source: MediaSource<'_>,
    thumbnail: bool,
) -> AppResult<Option<ApiExportedMedia>> {
    let parent = to.session_dir.join(sub);
    let full = file_name
        .split('/')
        .fold(parent.clone(), |path, part| path.join(part));
    let dir = full.parent().unwrap_or(&parent);
    let size = match source {
        MediaSource::Bytes([]) => return Ok(None),
        MediaSource::Bytes(b) => b.len() as u64,
        // 打开看一看：列得出却打不开的文件（如被微信占着）也算读不了
        MediaSource::Copy(src) => match std::fs::File::open(src).and_then(|f| f.metadata()) {
            Ok(meta) => meta.len(),
            Err(_) => return Ok(None),
        },
    };
    // 先写临时文件再改名到位：别的线程一看到这个文件，它就是完整的
    let write = || match source {
        MediaSource::Bytes(b) => write_atomically(&full, b),
        MediaSource::Copy(src) => copy_atomically(src, &full),
    };
    match to.written {
        None => {
            std::fs::create_dir_all(dir).map_err(|e| not_written(dir, &e))?;
            if !full.exists() {
                if let Err(e) = write() {
                    return source.failed(&full, &e);
                }
            }
        }
        Some(written) => {
            let rank = (!thumbnail, size);
            // 等之前对同一个文件的写入完成后再决定，更好的版本就不会被更差的覆盖
            let mut files = written.lock();
            while files.writing.contains(&full) {
                files = written
                    .done
                    .wait(files)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            // 往文件夹里写的第一个文件在锁内建好文件夹并放上标记（`INCOMPLETE`），然后才写任何文件
            let folder = match files.folders.get(dir) {
                Some(folder) => *folder,
                None => {
                    let folder = open_folder(dir).map_err(|e| not_written(dir, &e))?;
                    files.folders.insert(dir.to_path_buf(), folder);
                    folder
                }
            };
            // 现在那里有什么：没有文件为 `None`，否则为是否保留它
            let there = match files.ranks.get(&full) {
                Some(have) => Some(*have >= rank),
                None => match folder {
                    // 这次导出建的文件夹里没有以前的导出留下的文件
                    Folder::Made => None,
                    // 以前的导出在同一个文件夹里留下的：保留
                    Folder::Finished if full.exists() => {
                        files.ranks.insert(full.clone(), (true, u64::MAX));
                        Some(true)
                    }
                    Folder::Finished => None,
                    // 被中止的导出留下的：重新写
                    Folder::Stopped => Some(false),
                },
            };
            if there != Some(true) {
                files.writing.insert(full.clone());
                drop(files);
                let result = match (there, &source) {
                    (None, MediaSource::Bytes(b)) => write_new(&full, b),
                    // 已有的文件经临时文件替换，所以从不会被看到不完整的样子
                    _ => write(),
                };
                let mut files = written.lock();
                files.writing.remove(&full);
                if result.is_ok() {
                    files.ranks.insert(full.clone(), rank);
                }
                drop(files);
                written.done.notify_all();
                if let Err(e) = result {
                    return source.failed(&full, &e);
                }
            }
        }
    }
    Ok(Some(ApiExportedMedia {
        kind,
        file_name,
        full_path: full.to_string_lossy().to_string(),
        thumbnail: false,
    }))
}

/// 在多个线程上复制 `jobs` 条消息的媒体时用几个线程：处理器的个数，最多 8 个，不超过 `jobs`（至少 1 个）。
fn media_workers(jobs: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 8)
        .min(jobs.max(1))
}

/// 建好文件夹 `dir` 及其上级；返回 `dir` 是否是新建的（`false` 表示它本来就在）。
fn make_dir(dir: &Path) -> std::io::Result<bool> {
    let made = |result: std::io::Result<()>| match result {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    };
    match std::fs::create_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            made(std::fs::create_dir(dir))
        }
        result => made(result),
    }
}

/// 写到 `out` 的导出的媒体放在哪里：`<out dir>/media/<out name>`，以及 `out` 旁边的页面引用这个文件夹时用的路径
/// `media/<out name>`。
fn media_dir(out: &Path) -> (PathBuf, String) {
    let out_dir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = api::sanitize_file_name(
        &out.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        "export",
    );
    (out_dir.join("media").join(&name), format!("media/{name}"))
}

/// [`ServiceHub::attach_export_media`] 复制了什么：媒体消息的计数，以及写出的头像（用户名到相对导出文件的路径）。
pub(super) struct ExportMedia {
    pub copied: crate::contract::MediaCopied,
    pub avatars: HashMap<String, String>,
}

/// 导出写出的头像。
#[derive(Clone, Debug, Default)]
pub struct Avatars {
    /// 写出的头像：用户名到相对导出文件的路径。
    pub paths: HashMap<String, String>,
    /// 要了多少、写出多少、缺多少。
    pub copied: crate::contract::AvatarsCopied,
}

/// 下载联系人表中的头像地址 `url` 上的图片；下载的不是图片或取不到时为 `None`。
async fn avatar_picture(url: &str) -> Option<Vec<u8>> {
    let client = crate::http_client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .ok()?;
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?.to_vec();
    crate::image::ImageFormat::of(&bytes)
        .is_some()
        .then_some(bytes)
}

/// 媒体本身没有名字时，消息的媒体文件名：`<kind>_<send time>_<local id>`。
///
/// 本地 ID 只在一个消息库内唯一，而一个会话的消息可能分布在多个消息库中，所以用发送时间区分本地 ID 相同的两条消息；
/// 两者都不变，所以同一条消息在每次导出中的文件名都相同。
fn message_file_stem(kind: &str, msg: &ChatMessage) -> String {
    format!("{kind}_{}_{}", msg.create_time, msg.local_id)
}

/// 是否是文件消息：类型为 6 的 app 消息。
fn is_file_message(xml_type: Option<&str>) -> bool {
    xml_type == Some("6")
}

/// 在线程之后、能用到数据库的地方逐个复制的媒体：表情（要下载）和文件（通过微信的媒体索引查找）。
fn copied_in_order(local_type: i64, xml_type: Option<&str>) -> bool {
    local_type == 47 || is_file_message(xml_type)
}

/// 图片的扩展名，位图为 `.bmp`，认不出的为 `.jpg`。
fn api_detect_image_ext(b: &[u8]) -> &'static str {
    match crate::image::ImageFormat::of(b) {
        Some(format) => format.extension(),
        None if b.starts_with(b"BM") => ".bmp",
        None => ".jpg",
    }
}

impl ServiceHub {
    /// `export media`：遍历一个会话（或全部会话）的消息，把图片、语音（转成 WAV）、视频、表情和文件复制到
    /// `<out>/<session>/<kind>s/`，每条消息的处理与 HTTP API 的 `media=1` 相同。
    ///
    /// `media_type` 为 image、voice、video、emoji、file 或 all。`start`、`end`（Unix 秒，不含 `end`）限定消息的时间。
    /// `found` 计的是媒体消息的条数（同一张图片发了两次算两条；`chat images` 列出的是去重后的文件）。
    ///
    /// # Errors
    ///
    /// `media_type` 不支持时返回用法错误，写不进 `out` 时返回运行时错误；账号没有配置好时返回配置错误，
    /// 读不出会话列表、会话的消息或者媒体所在的数据库时返回数据库层的错误。
    pub async fn export_media(
        &self,
        session: Option<&str>,
        out: &Path,
        media_type: &str,
        start: Option<i64>,
        end: Option<i64>,
    ) -> AppResult<crate::contract::MediaExport> {
        let wanted = |k: &str| media_type == "all" || media_type == k;
        if !["image", "voice", "video", "emoji", "file", "all"].contains(&media_type) {
            return Err(AppError::usage(format!(
                "unsupported media type: {media_type}; use image, voice, video, emoji, file or all"
            )));
        }
        std::fs::create_dir_all(out)
            .map_err(|e| AppError::runtime(format!("create {}: {e}", out.display())))?;
        let wcdb = self.open_wcdb()?;
        let sessions: Vec<String> = match session {
            Some(s) => vec![s.to_string()],
            None => {
                // 读不出联系人时，会话列表照样列出其余的会话，导出不能悄悄少会话（#1534）
                let sessions = self.sessions_with(&wcdb)?.complete()?;
                sessions.into_iter().map(|s| s.username).collect()
            }
        };
        let opts = ApiMediaOptions {
            enabled: true,
            images: wanted("image"),
            voices: wanted("voice"),
            videos: wanted("video"),
            emojis: wanted("emoji"),
            files: wanted("file"),
            // 消息本身没有头像：`export messages` 把头像放在它的页面上
            avatars: None,
        };
        // 每一类对应的 `local_type`：文件是类型为 6 的 app 消息，有几种 `local_type` 都可能是它
        let types: [(&[i64], &'static str, bool); 5] = [
            (&[3], "image", opts.images),
            (&[34], "voice", opts.voices),
            (&[43], "video", opts.videos),
            (&[47], "emoji", opts.emojis),
            (&chat::FILE_APP_TYPES, "file", opts.files),
        ];
        let my = self.my_wxid_cleaned();
        // 给了任何一端，都不导出时间缺失或为负的消息：不知道它们在不在范围内（#1534）
        let in_range = |row: &MsgRow| {
            let after = |t| t >= start.unwrap_or(0).max(0) && end.is_none_or(|e| t < e);
            (start.is_none() && end.is_none()) || row.create_time.is_some_and(after)
        };

        // 第一轮：先收集媒体消息，进度条才知道总数
        self.emit_progress("media", "scanning messages", 0, sessions.len());
        let mut work: Vec<(String, &'static str, ChatMessage)> = Vec::new();
        for (i, sid) in sessions.iter().enumerate() {
            for &(codes, kind, enabled) in &types {
                if !enabled {
                    continue;
                }
                let mut seen: HashSet<(i64, i64)> = HashSet::new();
                for &code in codes {
                    let mut rows = wcdb
                        .messages_by_type(sid, code, Order::NewestFirst)
                        .map_err(AppError::from_native)?;
                    rows.retain(in_range);
                    for m in chat_msg::map_msg_rows(rows, sid, &my) {
                        let of_kind = kind != "file" || is_file_message(m.xml_type());
                        if m.local_type == code
                            && of_kind
                            && seen.insert((m.local_id, m.create_time))
                        {
                            work.push((sid.clone(), kind, m));
                        }
                    }
                }
            }
            self.emit_progress("media", "scanning messages", i + 1, sessions.len());
        }

        // 第二轮：导出
        let total = work.len();
        let mut files: Vec<crate::contract::MediaFileExported> = Vec::new();
        let mut missing_by_kind: BTreeMap<&str, usize> = BTreeMap::new();
        let mut thumb_only = 0usize;
        // 图片（顺便解码 WXGF）、语音和视频不需要联网：先在几个线程上处理，再按顺序遍历列表，处理表情和文件并汇总结果。
        let mut done: Vec<Option<Option<ApiExportedMedia>>> = (0..total).map(|_| None).collect();
        {
            let local: Vec<usize> = (0..total)
                .filter(|i| !copied_in_order(work[*i].2.local_type, work[*i].2.xml_type()))
                .collect();
            let finished = std::sync::atomic::AtomicUsize::new(0);
            let run = ExportRun::new(self);
            let results = export_in_parallel(
                &local,
                |i| work[i].2.local_type == 3,
                |i| {
                    let (sid, _, msg) = &work[i];
                    let dir = out.join(api::sanitize_file_name(sid, "session"));
                    self.export_local_media(msg, sid, &dir, &opts, Some(&run))
                },
                || {
                    let n = finished.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    self.emit_progress("media", &format!("exporting {media_type} media"), n, total);
                },
            )?;
            for (i, r) in results {
                done[i] = Some(r);
            }
        }
        for (n, (sid, kind, msg)) in work.iter().enumerate() {
            let session_dir = out.join(api::sanitize_file_name(sid, "session"));
            let (exported, in_parallel) = match done[n].take() {
                Some(r) => (r, true),
                None => (
                    self.export_media_for_message(&wcdb, msg, sid, &session_dir, &opts)
                        .await?,
                    false,
                ),
            };
            match exported {
                Some(m) => {
                    if m.thumbnail {
                        thumb_only += 1;
                    }
                    files.push(crate::contract::MediaFileExported {
                        session: sid.clone(),
                        kind: m.kind.to_string(),
                        is_thumb: (m.kind == "image").then_some(m.thumbnail),
                        file_name: m.file_name,
                        path: m.full_path,
                        local_id: msg.local_id,
                        create_time: msg.create_time,
                    });
                }
                None => *missing_by_kind.entry(kind).or_default() += 1,
            }
            if !in_parallel {
                self.emit_progress(
                    "media",
                    &format!("exporting {media_type} media"),
                    n + 1,
                    total,
                );
            }
        }
        let missing: usize = missing_by_kind.values().sum();
        Ok(crate::contract::MediaExport {
            exported: files.len(),
            found: total,
            missing,
            missing_by_kind: missing_by_kind
                .into_iter()
                .map(|(k, n)| (k.to_string(), n))
                .collect(),
            thumb_only,
            sessions: sessions.len(),
            out: out.to_path_buf(),
            files,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media_dir(tag: &str) -> weflow_native::fixture::TestDir {
        weflow_native::fixture::TestDir::new(&format!("weflow-media-{tag}"))
    }

    fn put(to: &MediaTarget<'_>, bytes: &[u8], thumbnail: bool) -> Option<ApiExportedMedia> {
        put_media(
            to,
            ("image", "images"),
            "a.jpg".into(),
            MediaSource::Bytes(bytes),
            thumbnail,
        )
        .unwrap()
    }

    /// 来源读不了是缺失，写不进去是错误；不论有没有这次导出写过的文件的记录。
    #[test]
    fn a_file_that_cannot_be_read_is_missing_and_one_that_cannot_be_written_is_an_error() {
        for recorded in [false, true] {
            let dir = media_dir(&format!("unwritable-{recorded}"));
            let written = ExportedFiles::default();
            let to = MediaTarget {
                session_dir: &dir,
                written: recorded.then_some(&written),
            };
            let copy = |from: &Path, name: &str| {
                put_media(
                    &to,
                    ("file", "files"),
                    name.into(),
                    MediaSource::Copy(from),
                    false,
                )
            };
            let source = dir.join("source.pdf");
            std::fs::write(&source, b"%PDF").unwrap();
            assert!(copy(&source, "a.pdf").unwrap().is_some());
            assert!(copy(&dir.join("gone.pdf"), "b.pdf").unwrap().is_none());
            // 打不开的来源（这里是一个文件夹）
            assert!(copy(&dir, "c.pdf").unwrap().is_none());

            // 文件夹的位置上是一个文件
            std::fs::write(dir.join("files").join("blocked"), b"").unwrap();
            let err = copy(&source, "blocked/d.pdf").unwrap_err();
            let blocked = dir.join("files").join("blocked");
            assert!(
                err.message.contains(&blocked.display().to_string()),
                "{}",
                err.message
            );
        }
        let dir = media_dir("unwritable-source");
        let error = std::io::Error::other("disk full");
        let gone = dir.join("gone");
        let full = dir.join("full");
        assert!(MediaSource::Copy(&gone)
            .failed(&full, &error)
            .unwrap()
            .is_none());
        let err = MediaSource::Bytes(b"x").failed(&full, &error).unwrap_err();
        assert!(err.message.contains("disk full"), "{}", err.message);
    }

    /// 某一项失败时返回它的错误，之后的不再开始；都成功时每一项恰好运行一次。
    #[test]
    fn work_in_parallel_stops_at_a_failure() {
        let jobs: Vec<usize> = (0..1000).collect();
        let mut done = in_parallel(&jobs, |job| Ok(job * 2)).unwrap();
        done.sort_unstable();
        assert!(done.iter().enumerate().all(|(i, d)| *d == (i, i * 2)));
        assert_eq!(done.len(), jobs.len());
        let ran = std::sync::atomic::AtomicUsize::new(0);
        let failed = in_parallel(&jobs, |job| {
            ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if job == 3 {
                return Err(AppError::runtime("no space left"));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            Ok(())
        });
        assert_eq!(failed.unwrap_err().message, "no space left");
        assert!(ran.into_inner() < jobs.len());
    }

    #[test]
    fn a_shared_image_file_ends_up_with_the_best_rendition_in_any_order() {
        for (tag, order) in [
            (
                "thumb-first",
                [(&b"thumb"[..], true), (&b"full image"[..], false)],
            ),
            (
                "full-first",
                [(&b"full image"[..], false), (&b"thumb"[..], true)],
            ),
        ] {
            let dir = media_dir(tag);
            let written = ExportedFiles::default();
            let to = MediaTarget {
                session_dir: &dir,
                written: Some(&written),
            };
            for (bytes, thumbnail) in order {
                assert!(put(&to, bytes, thumbnail).is_some());
            }
            assert_eq!(
                std::fs::read(dir.join("images").join("a.jpg")).unwrap(),
                b"full image",
                "{tag}"
            );
            // 两个完整版中保留较大的
            assert!(put(&to, b"full", false).is_some());
            assert!(put(&to, b"a larger full image", false).is_some());
            assert_eq!(
                std::fs::read(dir.join("images").join("a.jpg")).unwrap(),
                b"a larger full image"
            );
        }
    }

    #[test]
    fn threads_writing_the_same_files_at_once_leave_the_best_rendition_of_each() {
        const THREADS: usize = 8;
        const FILES: usize = 6;
        // 每个线程把每个文件写一次，大小与其他线程写的都不同；每三个中有一个是缩略图
        let rendition = |thread: usize, file: usize| {
            let size = 1 + (thread * 7 + file * 3) % THREADS + THREADS * thread;
            let thumbnail = (thread + file).is_multiple_of(3);
            (vec![u8::try_from(thread).unwrap(); size], thumbnail)
        };
        for round in 0..5 {
            let dir = media_dir(&format!("threads-{round}"));
            let written = ExportedFiles::default();
            let to = MediaTarget {
                session_dir: &dir,
                written: Some(&written),
            };
            std::thread::scope(|s| {
                for thread in 0..THREADS {
                    let (to, rendition) = (&to, &rendition);
                    s.spawn(move || {
                        for i in 0..FILES {
                            // 各线程按不同的顺序处理这些文件
                            let file = (i + thread) % FILES;
                            let (bytes, thumbnail) = rendition(thread, file);
                            let name = format!("{file}/a.jpg");
                            let source = MediaSource::Bytes(&bytes);
                            let put = put_media(to, ("image", "images"), name, source, thumbnail);
                            assert!(put.unwrap().is_some());
                        }
                    });
                }
            });
            drop(written);
            for file in 0..FILES {
                let best = (0..THREADS)
                    .map(|thread| rendition(thread, file))
                    .max_by_key(|(bytes, thumbnail)| (!thumbnail, bytes.len()))
                    .unwrap()
                    .0;
                let folder = dir.join("images").join(file.to_string());
                assert_eq!(std::fs::read(folder.join("a.jpg")).unwrap(), best);
                let names: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
                assert_eq!(names.len(), 1, "no temporary file or marker is left behind");
            }
        }
    }

    #[test]
    fn a_folder_is_marked_while_written_into_and_a_stopped_export_has_its_files_written_again() {
        let dir = media_dir("incomplete");
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("a.jpg"), b"cut sh").unwrap();
        // 往文件夹写文件时被中止的导出在那里留下了标记
        std::fs::write(images.join(INCOMPLETE), b"").unwrap();
        let written = ExportedFiles::default();
        let to = MediaTarget {
            session_dir: &dir,
            written: Some(&written),
        };
        assert!(put(&to, b"cut short? no: whole", false).is_some());
        assert_eq!(
            std::fs::read(images.join("a.jpg")).unwrap(),
            b"cut short? no: whole",
            "a file a stopped export left is written again"
        );
        // 新的文件夹在导出写入期间同样有标记
        let other = MediaTarget {
            session_dir: &dir.join("other"),
            written: Some(&written),
        };
        assert!(put(&other, b"new", false).is_some());
        assert!(images.join(INCOMPLETE).exists());
        assert!(dir.join("other").join("images").join(INCOMPLETE).exists());
        drop(written);
        for folder in [images.clone(), dir.join("other").join("images")] {
            assert!(!folder.join(INCOMPLETE).exists(), "{folder:?}");
            let names: Vec<_> = std::fs::read_dir(&folder).unwrap().collect();
            assert_eq!(names.len(), 1, "{folder:?}");
        }
        // 下一次导出发现文件夹已完成：保留已有的文件
        let written = ExportedFiles::default();
        let to = MediaTarget {
            session_dir: &dir,
            written: Some(&written),
        };
        assert!(put(&to, b"a later, larger image", false).is_some());
        assert_eq!(
            std::fs::read(images.join("a.jpg")).unwrap(),
            b"cut short? no: whole"
        );
    }

    #[test]
    fn a_folder_is_made_with_those_above_it_and_says_whether_it_was_missing() {
        let dir = media_dir("make-dir");
        let deep = dir.join("a").join("b");
        assert!(make_dir(&deep).unwrap());
        assert!(deep.is_dir());
        assert!(!make_dir(&deep).unwrap(), "already there");
    }

    #[test]
    fn a_file_from_an_earlier_export_is_kept_and_empty_data_is_not_written() {
        let dir = media_dir("earlier");
        std::fs::create_dir_all(dir.join("images")).unwrap();
        std::fs::write(dir.join("images").join("a.jpg"), b"earlier").unwrap();
        let written = ExportedFiles::default();
        let to = MediaTarget {
            session_dir: &dir,
            written: Some(&written),
        };
        assert!(put(&to, b"a newer, larger image", false).is_some());
        assert_eq!(
            std::fs::read(dir.join("images").join("a.jpg")).unwrap(),
            b"earlier"
        );
        assert!(put(&to, b"", false).is_none());
        drop(written);
        let names: Vec<_> = std::fs::read_dir(dir.join("images")).unwrap().collect();
        assert_eq!(names.len(), 1, "no temporary file or marker is left behind");
    }

    /// 导出的媒体放在导出文件旁边的 `media/<文件名去掉扩展名>`，文件名中不能用的字符换成 `_`；
    /// 导出文件不带文件夹时放在当前文件夹，页面引用它时用 `media/<名称>`。
    #[test]
    fn exported_media_goes_beside_the_export_under_its_name() {
        let out = Path::new("exports").join("Bob: chat.html");
        assert_eq!(
            super::media_dir(&out),
            (
                Path::new("exports").join("media").join("Bob_ chat"),
                "media/Bob_ chat".to_string()
            )
        );
        assert_eq!(
            super::media_dir(Path::new("chat.json")),
            (
                Path::new(".").join("media").join("chat"),
                "media/chat".to_string()
            )
        );
        assert_eq!(super::media_dir(Path::new("...")).1, "media/export");
    }

    /// 导出文件名去掉扩展名后以空格和点结尾时，页面引用的名称就是磁盘上的文件夹名：
    /// Windows 建文件夹时去掉末尾的空格，在它下面建 `images/` 时却不去掉，名称带着末尾的空格就建不出来。
    #[test]
    fn the_media_folder_is_named_as_the_page_refers_to_it() {
        let root = media_dir("trailing");
        let (dir, prefix) = super::media_dir(&root.join("Bob ..html"));
        std::fs::create_dir_all(dir.join("images")).unwrap();
        let names: Vec<_> = std::fs::read_dir(root.join("media"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["Bob"]);
        assert_eq!(prefix, "media/Bob");
    }

    /// 头像从它的地址下载；内容不是图片、下载失败或服务器拒绝时没有头像。
    #[tokio::test]
    async fn an_avatar_is_downloaded_from_its_address() {
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        let (base, _seen) = crate::test_http::serve(vec![
            ("/avatar.png", "200 OK", png.clone()),
            ("/page", "200 OK", b"<html></html>".to_vec()),
        ]);
        assert_eq!(
            avatar_picture(&format!("{base}/avatar.png")).await,
            Some(png)
        );
        assert_eq!(
            avatar_picture(&format!("{base}/page")).await,
            None,
            "not a picture"
        );
        assert_eq!(avatar_picture(&format!("{base}/gone")).await, None, "a 404");
        assert_eq!(api_detect_image_ext(b"BM\x36\0\0\0"), ".bmp");
        assert_eq!(api_detect_image_ext(b"\0\0\0\0"), ".jpg");
    }
}
