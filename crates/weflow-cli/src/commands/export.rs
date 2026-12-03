//! `weflow export`：各种格式的消息、媒体，以及会话列表和联系人列表。

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};

use crate::files::{
    export_path, make_parent, write_csv_file, write_csv_text, write_json_file, write_text_file,
    zip_target,
};

use serde_json::{json, Value};
use weflow_core::contract::{ExportWritten, MessagesBundle, MessagesFolder, MessagesZip};
use weflow_core::dates::date_range_args;
use weflow_core::error::{AppError, AppResult};
use weflow_core::export_msg::{csv_cell, csv_text_cell, ListKind, ListPage};
use weflow_core::reads::day_span;
use weflow_core::services::ServiceHub;

#[derive(Args, Debug)]
pub(crate) struct ExportCommand {
    #[command(subcommand)]
    command: ExportSubcommand,
}

#[derive(Subcommand, Debug)]
enum ExportSubcommand {
    /// Export the session list
    Sessions {
        /// Only these conversations; repeat for several. Default: all
        #[arg(long = "session")]
        sessions: Vec<String>,
        /// Export format: json, csv, txt, html, excel or sql; default: json
        #[arg(long)]
        format: Option<String>,
        /// Output file
        #[arg(long)]
        out: PathBuf,
        /// avatar: put the avatars on the HTML page, in `media/<output name>/avatars/` beside the output file
        #[arg(long, value_delimiter = ',')]
        media: Vec<String>,
        /// With avatars in --media: use only the avatars WeChat keeps on this computer, download none
        #[arg(long)]
        no_avatar_download: bool,
        /// Pack the export and its media folder into one zip; when `--out` is a folder, <list>.zip goes in it
        #[expect(
            rustdoc::invalid_html_tags,
            reason = "这段文档注释就是 --help 的文字，其中 <list> 表示列表的名字"
        )]
        #[arg(long)]
        zip: bool,
    },
    /// Export the contact list
    Contacts {
        /// Export format: json, csv, txt, html, excel or sql; default: json
        #[arg(long)]
        format: Option<String>,
        /// Output file
        #[arg(long)]
        out: PathBuf,
        /// The contacts as `chat contacts --parsed` lists them instead of the database rows
        #[arg(long)]
        parsed: bool,
        /// Only these kinds of contact; repeat for several, and use with --parsed
        #[arg(long, requires = "parsed", value_parser = ["friend", "group", "official", "former_friend"], action = clap::ArgAction::Append)]
        kind: Vec<String>,
        /// avatar: put the avatars on the HTML page, in `media/<output name>/avatars/` beside the output file
        #[arg(long, value_delimiter = ',')]
        media: Vec<String>,
        /// With avatars in --media: use only the avatars WeChat keeps on this computer, download none
        #[arg(long)]
        no_avatar_download: bool,
        /// Pack the export and its media folder into one zip; when `--out` is a folder, <list>.zip goes in it
        #[expect(
            rustdoc::invalid_html_tags,
            reason = "这段文档注释就是 --help 的文字，其中 <list> 表示列表的名字"
        )]
        #[arg(long)]
        zip: bool,
    },
    /// Export the footprint statistics
    Footprint {
        /// Export format: json, or csv or excel for the timeline with a row for each private chat and each @ of you;
        /// default: json
        #[arg(long)]
        format: Option<String>,
        /// Output file
        #[arg(long)]
        out: PathBuf,
        /// Start date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        start: Option<String>,
        /// End date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        end: Option<String>,
    },
    /// Export the images, voices as WAV, videos, stickers and files of messages
    Media {
        /// Output directory
        #[arg(long)]
        out: PathBuf,
        /// Only media of this conversation id; default: all conversations
        #[arg(long)]
        session: Option<String>,
        /// What to export: image, voice, video, emoji, file or all
        #[arg(long, default_value = "all")]
        r#type: String,
        /// Start date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        start: Option<String>,
        /// End date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        end: Option<String>,
    },
    /// Export the messages of one conversation
    Messages {
        /// Conversation id: the other party's wxid, or xxx@chatroom for a group
        session_id: String,
        /// Start date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        start: Option<String>,
        /// End date as YYYY-MM-DD, local time, inclusive
        #[arg(long)]
        end: Option<String>,
        /// Output file; with several formats a folder, or with --zip the zip,
        /// and for a folder <conversation>.zip goes in it
        #[expect(
            rustdoc::invalid_html_tags,
            reason = "这段文档注释就是 --help 的文字，其中 <conversation> 表示会话的名字"
        )]
        #[arg(long)]
        out: PathBuf,
        /// txt, json, arkme-json, chatlab, chatlab-jsonl, excel, weclone, html, sql; several comma separated
        #[arg(long, value_delimiter = ',', default_value = "txt")]
        format: Vec<String>,
        /// Pack the export, every format and the media folder, into one zip
        #[arg(long)]
        zip: bool,
        /// Only export messages sent by this person: their bare wxid, as `chat contacts` lists it,
        /// not an account folder name with a `_xxxx` suffix
        #[arg(long)]
        sender: Option<String>,
        /// How senders are named: group-nickname, remark or nickname. Default: group-nickname, which takes the
        /// group nickname, then the remark, nickname and wxid
        #[arg(long)]
        display_name: Option<String>,
        /// Excel: compact columns, namely time, sender, type and content
        #[arg(long)]
        excel_compact: bool,
        /// Copy media next to the export and point the messages at the copies: image, voice, video, emoji, file, avatar
        /// or all, several separated by commas. Files go to `media/<output name>/` beside the output file.
        #[arg(long, value_delimiter = ',')]
        media: Vec<String>,
        /// With avatars in --media: use only the avatars WeChat keeps on this computer, download none
        #[arg(long)]
        no_avatar_download: bool,
    },
}

/// 运行 `export` 的子命令；不认识的格式和媒体种类在读取任何数据之前就拒绝。
pub(crate) async fn handle_export(command: ExportCommand, hub: &ServiceHub) -> AppResult<Value> {
    match command.command {
        ExportSubcommand::Sessions {
            sessions,
            format,
            out,
            media,
            no_avatar_download,
            zip,
        } => {
            // 不认识的格式或媒体种类在读取任何数据之前就拒绝
            let format = ListFormat::named(format.as_deref())?;
            let avatars = list_avatars(&media, no_avatar_download, format.0)?;
            let mut data = hub.sessions_with_names()?;
            if !sessions.is_empty() {
                data = sessions_named(data, &sessions)?;
            }
            let written =
                export_list(hub, ListKind::Sessions, format, &out, &data, avatars, zip).await?;
            Ok(json!(written))
        }
        ExportSubcommand::Contacts {
            format,
            out,
            parsed,
            kind,
            media,
            no_avatar_download,
            zip,
        } => {
            let format = ListFormat::named(format.as_deref())?;
            let avatars = list_avatars(&media, no_avatar_download, format.0)?;
            let data = if parsed {
                let mut contacts = hub.chat_contacts_parsed()?;
                if !kind.is_empty() {
                    contacts.retain(|c| kind.iter().any(|k| k == c.kind.name()));
                }
                if contacts.is_empty() {
                    return Err(AppError::runtime("no contacts of the kinds asked for"));
                }
                json!(contacts)
            } else {
                hub.contacts()?
            };
            let written =
                export_list(hub, ListKind::Contacts, format, &out, &data, avatars, zip).await?;
            Ok(json!(written))
        }
        ExportSubcommand::Footprint {
            format,
            out,
            start,
            end,
        } => {
            // 足迹是含有列表的汇总：JSON 原样写出，CSV 和 Excel 写出它的时间线；
            // 其他格式是给消息用的，在读取任何数据之前就拒绝（#315）
            let format = format.as_deref().unwrap_or("json").to_ascii_lowercase();
            let extension = match format.as_str() {
                "json" => "json",
                "csv" => "csv",
                "excel" | "xlsx" => "xlsx",
                other => {
                    return Err(AppError::usage(format!(
                        "export footprint writes json, csv or excel, not {other}"
                    )))
                }
            };
            let (b, e) = day_span(start.as_deref(), end.as_deref())?;
            let data = hub.footprint(b, e)?;
            if extension == "json" {
                let path = export_path(&out, "footprint.json");
                write_json_file(&path, &json!(data))?;
                return Ok(json!(ExportWritten {
                    out: path,
                    format,
                    count: None,
                    truncated: None,
                    avatars: None,
                }));
            }
            let (headers, rows) = hub.footprint_timeline(&data)?;
            let path = export_path(&out, &format!("footprint.{extension}"));
            make_parent(&path)?;
            let mut truncated = None;
            if extension == "csv" {
                let cell = |v: &Value| {
                    v.as_str()
                        .map_or_else(|| csv_cell(&v.to_string()), csv_text_cell)
                };
                let mut csv = headers
                    .iter()
                    .map(|h| csv_cell(h))
                    .collect::<Vec<_>>()
                    .join(",")
                    + "\n";
                for row in &rows {
                    csv += &(row.iter().map(cell).collect::<Vec<_>>().join(",") + "\n");
                }
                write_csv_text(&path, &csv)?;
            } else {
                truncated = Some(
                    weflow_core::export::export_table_excel(&headers, &rows, &path)
                        .map_err(|err| AppError::runtime(format!("{err:#}")))?,
                );
            }
            Ok(json!(ExportWritten {
                out: path,
                format,
                count: Some(rows.len()),
                truncated,
                avatars: None,
            }))
        }
        ExportSubcommand::Media {
            out,
            session,
            r#type,
            start,
            end,
        } => {
            let (start_ts, end_ts) = date_range_args(start.as_deref(), end.as_deref())?;
            Ok(json!(
                hub.export_media(session.as_deref(), &out, &r#type, start_ts, end_ts)
                    .await?
            ))
        }
        ExportSubcommand::Messages {
            session_id,
            start,
            end,
            out,
            format,
            sender,
            display_name,
            excel_compact,
            media,
            no_avatar_download,
            zip,
        } => {
            let (start_ts, end_ts) = date_range_args(start.as_deref(), end.as_deref())?;
            let formats = message_formats(&format);
            let fmt = formats.first().cloned().unwrap_or_else(|| "txt".into());
            let avatars = if no_avatar_download {
                weflow_core::api::AvatarSource::Local
            } else {
                weflow_core::api::AvatarSource::Download
            };
            let media_opts = parse_media_selection(&media, avatars)?;
            let parse_display = |s: &str| {
                weflow_core::export_msg::names::DisplayPref::parse(s).ok_or_else(|| {
                    AppError::usage("--display-name must be group-nickname, remark or nickname")
                })
            };
            let ext_of = |fmt: &str| -> Result<&'static str, AppError> {
                Ok(match fmt {
                    "txt" => "txt",
                    "json" | "arkme-json" => "json",
                    "chatlab" => "chatlab.json",
                    "chatlab-jsonl" => "jsonl",
                    "excel" | "xlsx" => "xlsx",
                    "weclone" => "csv",
                    "html" => "html",
                    "sql" => "sql",
                    other => {
                        return Err(AppError::usage(format!(
                            "unsupported message export format: {other}; supported: {}",
                            weflow_core::services::MESSAGE_EXPORT_FORMATS
                        )))
                    }
                })
            };
            // json 和 arkme-json 写出的扩展名相同：同时给出时会写到同一个文件
            let mut exts: Vec<&str> = Vec::new();
            for f in &formats {
                let e = ext_of(f)?;
                if exts.contains(&e) {
                    return Err(AppError::usage(format!(
                        "--format {f} writes .{e} as another format given does; give one of them"
                    )));
                }
                exts.push(e);
            }
            let ext = ext_of(&fmt)?;
            let display_pref = parse_display(display_name.as_deref().unwrap_or("group-nickname"))?;
            let safe_name: String = session_id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '@' || c == '.' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let target = export_path(&out, &format!("{safe_name}.{ext}"));
            let request = weflow_core::services::MessageExportRequest {
                session_id,
                format: fmt,
                // 请求的结束时间是包含在内的最后一秒：`--end` 那天之后的午夜的前一秒
                start: start_ts,
                end: end_ts.map(|e| e - 1),
                sender,
                display_pref,
                excel_compact,
            };
            if formats.len() == 1 && !zip {
                let exported = if media_opts.enabled {
                    hub.export_messages_with_media(&request, &target, &media_opts)
                        .await?
                } else {
                    hub.export_messages(&request, &target)?
                };
                return Ok(json!(exported));
            }
            let bundle = export_messages_bundle(
                hub,
                &request,
                &formats,
                &exts,
                &safe_name,
                &out,
                zip,
                &media_opts,
            )
            .await?;
            Ok(json!(bundle))
        }
    }
}

/// `export messages` 的 `--format` 给出的格式：去掉首尾空白、转成小写、去掉重复，保持给出的顺序。
/// 结果不会为空：`--format ""`（或只有逗号）与不给 `--format` 一样，表示默认的 txt。
fn message_formats(given: &[String]) -> Vec<String> {
    let mut formats: Vec<String> = Vec::new();
    for f in given
        .iter()
        .map(|f| f.trim().to_ascii_lowercase())
        .filter(|f| !f.is_empty())
    {
        if !formats.contains(&f) {
            formats.push(f);
        }
    }
    if formats.is_empty() {
        formats.push("txt".into());
    }
    formats
}

/// 多种格式或打包的 `export messages`（#342）：所有格式写进同一个文件夹，媒体放在其中的 `media/` 文件夹；
/// 带 `zip` 时，这个文件夹（建在 zip 旁边，打包后删除）打包进 zip，结果的 `out` 是 zip 的路径，
/// 各格式的文件和媒体文件夹写成它们在 zip 里的路径。
#[expect(
    clippy::too_many_arguments,
    reason = "都是命令收到的内容：请求、格式和写出的位置"
)]
async fn export_messages_bundle(
    hub: &ServiceHub,
    request: &weflow_core::services::MessageExportRequest,
    formats: &[String],
    exts: &[&str],
    safe_name: &str,
    out: &Path,
    zip: bool,
    media: &weflow_core::api::ApiMediaOptions,
) -> AppResult<MessagesBundle> {
    let zip_path = zip
        .then(|| zip_target(out, &format!("{safe_name}.zip")))
        .transpose()?;
    let folder = match &zip_path {
        Some(z) => z.with_file_name(format!(
            ".{}.parts",
            z.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        )),
        None if out.extension().is_some() => return Err(AppError::usage(
            "several formats are written to a folder: give --out a folder, or pack them with --zip",
        )),
        None => out.to_path_buf(),
    };
    if zip_path.is_some() {
        let _ = std::fs::remove_dir_all(&folder);
    }
    std::fs::create_dir_all(&folder).map_err(|err| {
        AppError::runtime(format!("failed to create {}: {err}", folder.display()))
    })?;
    let outs: Vec<(String, PathBuf)> = formats
        .iter()
        .zip(exts)
        .map(|(f, e)| (f.clone(), folder.join(format!("{safe_name}.{e}"))))
        .collect();
    let written = hub.export_messages_formats(request, &outs, media).await;
    let Some(zip_path) = zip_path else {
        return Ok(MessagesBundle::Folder(MessagesFolder {
            out: folder,
            formats: formats.to_vec(),
            files: written?,
        }));
    };
    let packed = written.and_then(|mut files| {
        weflow_core::export::zip_folder(&folder, &zip_path).map_err(|err| {
            AppError::runtime(format!("failed to write {}: {err:#}", zip_path.display()))
        })?;
        // 文件和媒体现在都在 zip 里：写成它们在 zip 里的路径
        for (file, (_, path)) in files.iter_mut().zip(&outs) {
            file.out = path.file_name().map(PathBuf::from).unwrap_or_default();
            if let Some(copied) = file.media.as_mut().filter(|m| m.dir.starts_with(&folder)) {
                copied.dir = weflow_core::export::zip_entry_name(&folder, &copied.dir).into();
            }
        }
        Ok(files)
    });
    let _ = std::fs::remove_dir_all(&folder);
    let files = packed?;
    let media = files.first().and_then(|f| f.media.clone());
    Ok(MessagesBundle::Zip(MessagesZip {
        out: zip_path,
        formats: formats.to_vec(),
        files,
        media,
    }))
}

/// `--media image,voice` / `--media all` → 导出消息时要复制到旁边的媒体种类。
/// 给出了头像时，头像的来源是 `avatars`；不认识的种类返回用法错误。
fn parse_media_selection(
    values: &[String],
    avatars: weflow_core::api::AvatarSource,
) -> Result<weflow_core::api::ApiMediaOptions, AppError> {
    let mut opts = weflow_core::api::ApiMediaOptions::default();
    for v in values
        .iter()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
    {
        match v.as_str() {
            "all" => {
                (
                    opts.images,
                    opts.voices,
                    opts.videos,
                    opts.emojis,
                    opts.files,
                ) = (true, true, true, true, true);
                opts.avatars = Some(avatars);
            }
            "image" | "images" => opts.images = true,
            "voice" | "voices" => opts.voices = true,
            "video" | "videos" => opts.videos = true,
            "emoji" | "emojis" | "sticker" | "stickers" => opts.emojis = true,
            "file" | "files" => opts.files = true,
            "avatar" | "avatars" => opts.avatars = Some(avatars),
            other => {
                let kinds = "image, voice, video, emoji, file, avatar or all";
                return Err(AppError::usage(format!(
                    "unknown media kind: {other}; use {kinds}"
                )));
            }
        }
    }
    opts.enabled = opts.images
        || opts.voices
        || opts.videos
        || opts.emojis
        || opts.files
        || opts.avatars.is_some();
    Ok(opts)
}

/// `export sessions` 和 `export contacts` 写出列表所用的格式。
#[derive(Clone, Copy)]
enum ListFormat {
    Json,
    Csv,
    Txt,
    Html,
    Excel,
    Sql,
}

impl ListFormat {
    /// `--format` 指定的格式（不给时为 JSON），以及转成小写的格式名。
    /// 消息用的格式（ChatLab、WeClone）被拒绝：列表里没有可以写进这些格式的发送者和文字（#659）。
    fn named(format: Option<&str>) -> AppResult<(Self, String)> {
        let name = format.unwrap_or("json").to_ascii_lowercase();
        let format = match name.as_str() {
            "json" => Self::Json,
            "csv" => Self::Csv,
            "txt" => Self::Txt,
            "html" => Self::Html,
            "excel" | "xlsx" => Self::Excel,
            "sql" => Self::Sql,
            other => {
                return Err(AppError::usage(format!(
                    "unsupported export format: {other}; supported: json, csv, txt, html, excel, sql"
                )));
            }
        };
        Ok((format, name))
    }

    /// 这种格式的文件扩展名。
    fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Csv => "csv",
            Self::Txt => "txt",
            Self::Html => "html",
            Self::Excel => "xlsx",
            Self::Sql => "sql",
        }
    }
}

/// 按 `--media` 和 `--no-avatar-download` 决定列表的 HTML 页面上的头像从哪里来（`None` 表示不要头像）。
/// 列表只能带头像，而且只在 HTML 页面上；要了其他媒体或用了其他格式时返回用法错误。
fn list_avatars(
    media: &[String],
    no_download: bool,
    format: ListFormat,
) -> AppResult<Option<weflow_core::api::AvatarSource>> {
    let mut wanted = false;
    for kind in media.iter().map(|m| m.trim().to_ascii_lowercase()) {
        match kind.as_str() {
            "" => {}
            "avatar" | "avatars" => wanted = true,
            other => {
                return Err(AppError::usage(format!(
                    "a list takes no {other} media; use --media avatar"
                )));
            }
        }
    }
    if !wanted {
        return Ok(None);
    }
    if !matches!(format, ListFormat::Html) {
        return Err(AppError::usage(
            "--media avatar puts the avatars on the HTML page; use --format html",
        ));
    }
    Ok(Some(if no_download {
        weflow_core::api::AvatarSource::Local
    } else {
        weflow_core::api::AvatarSource::Download
    }))
}

/// 按 [`write_list`] 写出列表。带 `zip` 时先写进 zip 旁边的一个文件夹（打包后删除），
/// 再把列表的文件和它的 `media/` 文件夹打包进 zip（`out`，或文件夹 `out` 里的 `<list>.zip`），
/// 这时结果的 `out` 是 zip 的路径。
async fn export_list(
    hub: &ServiceHub,
    kind: ListKind,
    format: (ListFormat, String),
    out: &Path,
    value: &Value,
    avatars: Option<weflow_core::api::AvatarSource>,
    zip: bool,
) -> AppResult<ExportWritten> {
    if !zip {
        return write_list(hub, kind, format, out, value, avatars).await;
    }
    let zip_path = zip_target(out, &format!("{}.zip", kind.name()))?;
    let folder = zip_path.with_file_name(format!(
        ".{}.parts",
        zip_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&folder);
    // 给出文件本身的路径：文件夹的名字带点号，作为 `out` 会被当成文件名
    let file = folder.join(format!("{}.{}", kind.name(), format.0.extension()));
    let packed = async {
        let written = write_list(hub, kind, format, &file, value, avatars).await?;
        weflow_core::export::zip_folder(&folder, &zip_path).map_err(|err| {
            AppError::runtime(format!("failed to write {}: {err:#}", zip_path.display()))
        })?;
        Ok::<_, AppError>(written)
    }
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    Ok(ExportWritten {
        out: zip_path,
        ..packed?
    })
}

/// 把列表 `value` 写进 `out`（`out` 是文件夹时，写进其中以列表命名、带格式扩展名的文件）：JSON 和文本原样写出，
/// 其他格式写成以各行的键为列的表格；`avatars` 给出来源时，HTML 页面上带各行的头像。
async fn write_list(
    hub: &ServiceHub,
    kind: ListKind,
    (format, format_name): (ListFormat, String),
    out: &Path,
    value: &Value,
    avatars: Option<weflow_core::api::AvatarSource>,
) -> AppResult<ExportWritten> {
    use weflow_core::export;
    let name = kind.name();
    let path = export_path(out, &format!("{name}.{}", format.extension()));
    make_parent(&path)?;
    let mut truncated = None;
    let mut copied = None;
    match format {
        ListFormat::Json => write_json_file(&path, value)?,
        ListFormat::Csv => write_csv_file(&path, value)?,
        ListFormat::Txt => write_text_file(&path, &format!("{value:#}"))?,
        ListFormat::Html => {
            let (columns, rows) = export::list_table(value);
            let pictures = match avatars {
                Some(source) => {
                    let found = hub
                        .export_list_avatars(list_users(value), &path, source)
                        .await?;
                    copied = Some(found.copied);
                    found.paths
                }
                None => Default::default(),
            };
            let page = ListPage {
                kind,
                columns: &columns,
                rows: &rows,
                avatars: &pictures,
                exported_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| {
                        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
                    }),
            };
            export::export_list_html(&page, &path)
                .map_err(|err| AppError::runtime(format!("{err:#}")))?;
        }
        ListFormat::Excel | ListFormat::Sql => {
            let (headers, rows) = export::list_table(value);
            truncated = match format {
                ListFormat::Excel => export::export_table_excel(&headers, &rows, &path).map(Some),
                _ => export::export_table_sql(name, &headers, &rows, &path).map(|()| None),
            }
            .map_err(|err| AppError::runtime(format!("{err:#}")))?;
        }
    }
    Ok(ExportWritten {
        out: path,
        format: format_name,
        count: value.as_array().map(Vec::len),
        truncated,
        avatars: copied,
    })
}

/// 列表各行的用户名，每个只出现一次，按列表的顺序。
fn list_users(list: &Value) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("username")?.as_str())
        .filter(|user| !user.is_empty() && seen.insert(*user))
        .map(str::to_string)
        .collect()
}

/// 会话列表中 `username` 是 `ids` 之一的行，逐字比较（#664）。
///
/// # Errors
///
/// 没有一行属于 `ids` 时返回用法错误，而不是写出一个空列表。
fn sessions_named(list: Value, ids: &[String]) -> AppResult<Value> {
    let Value::Array(rows) = list else {
        return Ok(list);
    };
    let rows: Vec<Value> = rows
        .into_iter()
        .filter(|row| {
            row.get("username")
                .and_then(Value::as_str)
                .is_some_and(|username| ids.iter().any(|id| id == username))
        })
        .collect();
    if rows.is_empty() {
        return Err(AppError::usage(
            "none of the sessions asked for is in the session list",
        ));
    }
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_takes_only_avatars_and_only_on_its_html_page() {
        use weflow_core::api::AvatarSource;
        let media = |kinds: &[&str]| kinds.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let html = ListFormat::Html;
        assert_eq!(list_avatars(&[], false, html).unwrap(), None);
        assert_eq!(
            list_avatars(&media(&["avatar"]), false, html).unwrap(),
            Some(AvatarSource::Download)
        );
        assert_eq!(
            list_avatars(&media(&["Avatars"]), true, html).unwrap(),
            Some(AvatarSource::Local)
        );
        assert!(list_avatars(&media(&["image"]), false, html).is_err());
        assert!(list_avatars(&media(&["avatar"]), false, ListFormat::Json).is_err());
        // 没有要媒体时，任何格式都可以
        assert_eq!(list_avatars(&[], true, ListFormat::Csv).unwrap(), None);
    }

    #[test]
    fn a_list_names_each_user_once() {
        let list = json!([
            { "username": "wxid_a" },
            { "username": "room@chatroom" },
            { "username": "wxid_a" },
            { "username": "" },
            { "name": "no username" },
        ]);
        assert_eq!(list_users(&list), ["wxid_a", "room@chatroom"]);
    }

    #[test]
    fn message_formats_fall_back_to_txt_and_keep_each_once() {
        let given = |fs: &[&str]| fs.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        assert_eq!(message_formats(&given(&[""])), ["txt"]);
        assert_eq!(message_formats(&given(&[" ", ""])), ["txt"]);
        assert_eq!(message_formats(&[]), ["txt"]);
        assert_eq!(
            message_formats(&given(&["HTML", " txt", "html", ""])),
            ["html", "txt"]
        );
    }
}
