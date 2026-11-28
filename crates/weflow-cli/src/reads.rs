//! 命令行与 `weflow serve` 的命令 API 共用的部分：属于 `weflow_core::reads` 的读取或写出消息媒体文件的命令、
//! 运行它们的 `ServiceHub`，以及运行结果的 `--json` 文档。

use std::path::{Path, PathBuf};

use super::cli::Commands;
use super::commands::analytics::{AnalyticsCommand, AnalyticsSubcommand};
use super::commands::biz::BizSubcommand;
use super::commands::cache::{CacheCommand, CacheSubcommand};
use super::commands::chat::{ChatCommand, ChatSubcommand};
use super::commands::config::{ConfigCommand, ConfigSubcommand};
use super::commands::db::{DbCommand, DbSubcommand};
use super::commands::group::{GroupCommand, GroupSubcommand};
use super::commands::insight::{InsightCommand, InsightSubcommand};
use super::commands::report::{AnnualSubcommand, ReportCommand, ReportSubcommand};
use super::commands::sns::{SnsCommand, SnsSubcommand};
use super::{exit_status, VERSION};
use serde_json::Value;
use weflow_core::config::{AppContext, ConfigStore};
use weflow_core::error::{AppError, AppResult};
use weflow_core::output::{failure, success};
use weflow_core::reads::{image_variant, MediaBody, MediaFile, MediaRead, MessagePage, Read};
use weflow_core::services::ServiceHub;

/// 按 `run` 的做法建立的 `ServiceHub`，以及建立它所用的配置文件：命令 API 的进程内路由保持一个打开，
/// 这个配置文件变化时重新建立。创建 `AppContext` 或读取配置文件失败时返回错误。
pub(crate) fn open_hub() -> AppResult<(ServiceHub, PathBuf)> {
    let ctx = AppContext::new(VERSION)?;
    let config =
        ConfigStore::load(&ctx.config_path).map_err(|err| AppError::config(format!("{err:#}")))?;
    let path = ctx.config_path.clone();
    Ok((ServiceHub::new(ctx, config), path))
}

/// 属于 `weflow_core::reads` 的 [`Read`] 的命令（#397）：命令行按读取运行它们，
/// 命令 API 的进程内路由（`/api/…`，#140）在保持打开的 `ServiceHub` 上给出相同的回答。其他命令原样交回。
#[expect(
    clippy::result_large_err,
    reason = "`Err` 是交回去另行运行的命令，不是用 `?` 向上传递的错误"
)]
pub(crate) fn read_of(command: Commands) -> Result<Read, Commands> {
    Ok(match command {
        Commands::Chat(c) => match c.command {
            ChatSubcommand::Sessions { limit } => Read::ChatSessions { limit },
            ChatSubcommand::Messages(a) => Read::ChatMessages(MessagePage {
                session_id: a.session_id,
                limit: a.limit,
                offset: a.offset,
                before: a.before,
                after: a.after,
                since: a.since,
                parsed: a.parsed,
            }),
            ChatSubcommand::Message {
                session_id,
                local_id,
                server_id,
                create_time,
                parsed,
            } => Read::ChatMessage {
                session_id,
                local_id,
                server_id,
                create_time,
                parsed,
            },
            ChatSubcommand::Contact { username } => Read::ChatContact { username },
            ChatSubcommand::Contacts { parsed } => Read::ChatContacts { parsed },
            ChatSubcommand::Counts { sessions } => Read::ChatCounts { sessions },
            ChatSubcommand::Search {
                keyword,
                session,
                limit,
                offset,
                start,
                end,
                parsed,
            } => Read::ChatSearch {
                keyword,
                session,
                limit,
                offset,
                start,
                end,
                parsed,
            },
            ChatSubcommand::Dates { session_id } => Read::ChatDates { session_id },
            ChatSubcommand::DateCounts { session_id } => Read::ChatDateCounts { session_id },
            ChatSubcommand::Detail {
                session_id,
                fast: true,
                extra: false,
            } => Read::ChatDetailFast { session_id },
            ChatSubcommand::Resources {
                session,
                types,
                start,
                end,
                limit,
                before,
            } => Read::ChatResources {
                session,
                types,
                start,
                end,
                limit,
                before,
            },
            ChatSubcommand::ImageInfo {
                session_id,
                local_id,
                create_time,
            } => Read::ChatImageInfo {
                session_id,
                local_id,
                create_time,
            },
            ChatSubcommand::Statuses { sessions } => Read::ChatStatuses { sessions },
            ChatSubcommand::TabCounts => Read::ChatTabCounts,
            command => return Err(Commands::Chat(ChatCommand { command })),
        },
        Commands::Group(c) => match c.command {
            GroupSubcommand::List => Read::GroupList,
            GroupSubcommand::Members {
                chatroom_id,
                counts,
            } => Read::GroupMembers {
                chatroom_id,
                counts,
            },
            GroupSubcommand::Ranking {
                chatroom_id,
                limit,
                start,
                end,
            } => Read::GroupRanking {
                chatroom_id,
                limit,
                start,
                end,
            },
            GroupSubcommand::Hours {
                chatroom_id,
                start,
                end,
            } => Read::GroupHours {
                chatroom_id,
                start,
                end,
            },
            GroupSubcommand::Media {
                chatroom_id,
                start,
                end,
            } => Read::GroupMedia {
                chatroom_id,
                start,
                end,
            },
            GroupSubcommand::Member {
                chatroom_id,
                username,
                start,
                end,
            } => Read::GroupMember {
                chatroom_id,
                username,
                start,
                end,
            },
            GroupSubcommand::MemberMessages {
                chatroom_id,
                username,
                limit,
                cursor,
                start,
                end,
            } => Read::GroupMemberMessages {
                chatroom_id,
                username,
                limit,
                cursor,
                start,
                end,
            },
            command => return Err(Commands::Group(GroupCommand { command })),
        },
        Commands::Analytics(c) => match c.command {
            AnalyticsSubcommand::Overall => Read::AnalyticsOverall,
            AnalyticsSubcommand::Rankings { limit, start, end } => {
                Read::AnalyticsRankings { limit, start, end }
            }
            AnalyticsSubcommand::Time => Read::AnalyticsTime,
            // 带 `--set` 时保存列表，不是读取
            AnalyticsSubcommand::Excluded { set: None } => Read::AnalyticsExcluded,
            AnalyticsSubcommand::ExcludeCandidates => Read::AnalyticsExcludeCandidates,
            command => return Err(Commands::Analytics(AnalyticsCommand { command })),
        },
        Commands::Biz(c) => match c.command {
            BizSubcommand::Accounts => Read::BizAccounts,
            BizSubcommand::Messages {
                username,
                limit,
                offset,
            } => Read::BizMessages {
                username,
                limit,
                offset,
            },
            BizSubcommand::PayRecords { limit, offset } => Read::BizPayRecords { limit, offset },
        },
        Commands::Insight(c) => match c.command {
            InsightSubcommand::Footprint { start, end } => Read::InsightFootprint { start, end },
            InsightSubcommand::Get { id } => Read::InsightGet { id },
            command => return Err(Commands::Insight(InsightCommand { command })),
        },
        Commands::Report(c) => match c.command {
            ReportSubcommand::Annual {
                command: AnnualSubcommand::Years,
            } => Read::ReportAnnualYears,
            command => return Err(Commands::Report(ReportCommand { command })),
        },
        Commands::Cache(c) => match c.command {
            CacheSubcommand::List => Read::CacheList,
            command => return Err(Commands::Cache(CacheCommand { command })),
        },
        Commands::Config(c) => match c.command {
            ConfigSubcommand::Get { key } => Read::ConfigGet { key },
            ConfigSubcommand::Profiles => Read::ConfigProfiles,
            command => return Err(Commands::Config(ConfigCommand { command })),
        },
        Commands::Db(c) => match c.command {
            DbSubcommand::Detect => Read::DbDetect,
            DbSubcommand::Test => Read::DbTest,
            DbSubcommand::Wxid { root } => Read::DbWxid { root },
            command => return Err(Commands::Db(DbCommand { command })),
        },
        Commands::Sns(c) => match c.command {
            // 不带媒体的时间线；带媒体时要下载媒体，不是读取
            SnsSubcommand::Timeline {
                limit,
                offset,
                users,
                keyword,
                start,
                end,
                with_media: false,
            } => Read::SnsTimeline {
                limit,
                offset,
                users,
                keyword,
                start,
                end,
            },
            SnsSubcommand::Users => Read::SnsUsers,
            SnsSubcommand::Stats { prefer_cache } => Read::SnsStats { prefer_cache },
            SnsSubcommand::PostCounts { user, prefer_cache } => {
                Read::SnsPostCounts { user, prefer_cache }
            }
            command => return Err(Commands::Sns(SnsCommand { command })),
        },
        command => return Err(command),
    })
}

/// 写出消息的文件的命令，转成 [`MediaRead`] 和要写的文件（`--out`，`image-data` 和 `video-data` 必须给出）：
/// `/api/` 的媒体路由直接回答文件本身。其他命令原样交回。
#[expect(
    clippy::result_large_err,
    reason = "`Err` 是交回去另行运行的命令，不是用 `?` 向上传递的错误"
)]
pub(crate) fn media_of(
    command: ChatSubcommand,
) -> Result<(MediaRead, Option<PathBuf>), ChatSubcommand> {
    Ok(match command {
        ChatSubcommand::ImageData {
            session_id,
            local_id,
            create_time,
            variant,
            out,
        } => (
            MediaRead::ChatImage {
                session_id,
                local_id,
                create_time,
                variant: image_variant(&variant),
            },
            Some(out),
        ),
        ChatSubcommand::VoiceData {
            session_id,
            local_id,
            create_time,
            server_id,
            sender,
            out,
        } => (
            MediaRead::ChatVoice {
                session_id,
                local_id,
                create_time,
                server_id,
                sender,
            },
            out,
        ),
        ChatSubcommand::VideoData {
            session_id,
            local_id,
            create_time,
            thumb,
            out,
        } => (
            MediaRead::ChatVideo {
                session_id,
                local_id,
                create_time,
                thumb,
            },
            Some(out),
        ),
        command => return Err(command),
    })
}

/// 把媒体文件写进 `out`，先创建所在的文件夹；返回写出的字节数。
pub(crate) fn write_media(file: MediaFile, out: &Path) -> AppResult<u64> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| {
            AppError::runtime(format!("failed to create {}: {e}", parent.display()))
        })?;
    }
    let written = match file.body {
        MediaBody::Bytes(bytes) => std::fs::write(out, &bytes).map(|()| bytes.len() as u64),
        MediaBody::File(from) => std::fs::copy(from, out),
    };
    written.map_err(|e| AppError::runtime(format!("failed to write {}: {e}", out.display())))
}

/// 命令运行结果的 `--json` 文档和退出码。命令 API 的进程内路由也用它回答，所以与子进程的回答逐字节相同。
#[expect(clippy::expect_used, reason = "由 JSON 值和字符串组成的文档总能序列化")]
pub(crate) fn json_document(outcome: AppResult<Value>) -> (Value, u8) {
    let (mut doc, exit) = match outcome {
        Ok(value) => (
            serde_json::to_value(success(value)).expect("a success document serializes"),
            0,
        ),
        Err(err) => (
            serde_json::to_value(failure(err.payload())).expect("a failure document serializes"),
            exit_status(err.exit_code),
        ),
    };
    weflow_core::locale::localize_json(&mut doc);
    (doc, exit)
}
