//! 导出用的消息解码和格式化。
//!
//! 输入数据库的消息行（[`MsgRow`]），输出 [`ExportMsg`] 和给人读的文字。
//! 文字与桌面版的导出相同，两边的导出可以逐条对照。`[图片]` 这类占位文字是数据，与桌面版一致，不随 CLI 的语言变化。

use weflow_native::msg_row::MsgRow;

pub(crate) mod appmsg;
pub(crate) mod cdata;
pub mod emoji;
pub(crate) mod forward;
pub(crate) mod kind;
pub(crate) mod link;
pub(crate) mod media;
#[cfg(test)]
mod own_tests;
pub(crate) mod quote;
pub(crate) mod row;
pub(crate) mod shape;
pub(crate) mod system;
pub mod time;
#[cfg(test)]
mod told_tests;
pub mod transfer;
pub(crate) mod xml;

use emoji::{appmsg_emoticon_md5_in, emoji_md5, emoji_url, format_emoji_semantic_text};
use forward::{format_forward_chat_record_content, parse_chat_history};
use kind::Told;
use media::{
    dat_name_in_packed_info, extract_file_app_message_meta_in, extract_image_dat_name,
    extract_location_meta, image_md5, location_text, video_md5,
};
use quote::build_quoted_reply_text;
use row::unsigned_token;
use system::{parse_voip_message, pat_text, recaller, system_message_text, Recaller};
use time::{normalize_timestamp_seconds, parse_compact_datetime};
use transfer::transfer_text;
use xml::{
    decode_html_entities, decode_html_entities_cow, extract_xml_value, rx, strip_sender_line,
    strip_sender_prefix, without_quoted, xml_text, MsgXml,
};

use crate::owner::{same_wxid, Owner};

// ───────────────────────────── 导出的消息 ─────────────────────────────

/// 转发的聊天记录中的一条消息（`<recorditem>` 的 `<dataitem>`）。
#[derive(Clone, Debug, Default)]
pub struct ForwardRecord {
    /// 条目的 `datatype`，用聊天记录自己的编号（1 文字、2 图片、3 语音、4 视频、5 链接、8 文件、17 嵌套的聊天记录、
    /// 19 小程序、37 表情等，由 `RecordKind` 解读）；没有时为 0。
    pub datatype: i64,
    /// 发送者的名字。
    pub sourcename: String,
    /// 发送时间，即聊天记录里写的原文。
    pub sourcetime: String,
    /// 条目的文字（`<datadesc>`，没有时取 `<content>`）。
    pub datadesc: Option<String>,
    /// 条目的标题，如链接或文件的标题。
    pub datatitle: Option<String>,
    /// 嵌套的聊天记录的标题，没有时为条目自己的标题。
    pub chat_record_title: Option<String>,
    /// 嵌套的聊天记录的描述，没有时为条目的文字。
    pub chat_record_desc: Option<String>,
    /// 嵌套的聊天记录中的消息（`datatype` 17）。
    pub chat_record_list: Option<Vec<ForwardRecord>>,
}

/// 复制到导出文件旁边的媒体文件：导出的消息指向它，不再写占位文字。
#[derive(Clone, Debug, Default)]
pub struct MediaRef {
    /// 媒体的种类：`image`、`voice`、`video`、`emoji` 或 `file`。
    pub kind: &'static str,
    /// 文件相对于导出文件的路径，以 `/` 分隔。
    pub relative_path: String,
}

/// 导出读到的一条消息：行的字段，以及从它的 XML 中取出的内容。
#[derive(Clone, Debug, Default)]
pub struct ExportMsg {
    /// 本地 ID，即消息在所在分片的会话表中的行号。
    pub local_id: i64,
    /// 服务器 ID；没有时为 0。
    pub server_id: i64,
    /// 服务器 ID 的十进制文字，保留全部数字；行中没有时为 `None`。
    pub server_id_raw: Option<String>,
    /// 发送时间，Unix 秒。
    pub create_time: i64,
    /// 消息类型（`local_type`），app 消息的子类型在高 32 位。
    pub local_type: i64,
    /// 文字；不是文字的消息为它的 XML。
    pub content: String,
    /// 导出所写的发送者：系统消息和拍一拍中，撤回提示为撤回者，其他为会话；其余消息中，账号自己发的为账号，
    /// 其他为行中的发送者，没有时为会话。
    pub sender_username: String,
    /// 是否为账号所有者发的。
    pub is_send: bool,
    /// 图片的 MD5。
    pub image_md5: Option<String>,
    /// 图片的 `.dat` 文件名。
    pub image_dat_name: Option<String>,
    /// 表情在微信服务器上的地址。
    pub emoji_cdn_url: Option<String>,
    /// 表情的 MD5。
    pub emoji_md5: Option<String>,
    /// 以 `<type>` 为 8 的 app 消息发出的表情的 MD5（`appmsg_emoticon_md5_in`）。
    pub sticker_md5: Option<String>,
    /// 表情的描述，取自微信的表情库。
    pub emoji_caption: Option<String>,
    /// 视频的 MD5，视频文件以它命名。
    pub video_md5: Option<String>,
    /// app 消息的 `<appmsg><type>`，读取时求出，各格式的导出器经 `MsgXml::of_export` 沿用。
    pub xml_type: Option<String>,
    /// 文件名；没有 `<filename>` 时为 `<title>`。
    pub file_name: Option<String>,
    /// 文件大小，单位为字节。
    pub file_size: Option<i64>,
    /// 文件的扩展名，不带点。
    pub file_ext: Option<String>,
    /// 文件的 MD5。
    pub file_md5: Option<String>,
    /// 位置的纬度。
    pub location_lat: Option<f64>,
    /// 位置的经度。
    pub location_lng: Option<f64>,
    /// 位置的地点名称（`poiname`）。
    pub location_poiname: Option<String>,
    /// 位置的标签（`label`），即微信显示的地址。
    pub location_label: Option<String>,
    /// 聊天记录中的消息。
    pub chat_record_list: Option<Vec<ForwardRecord>>,
    /// 导出要求复制媒体并且找到了文件时才有。
    pub media: Option<MediaRef>,
    /// 内容没有读出来：行中有单元格读不出来（[`MsgRow::unreadable`]），或者内容应当是 XML 却不是
    /// （[`UnrecognizedKind::MessageXml`](crate::contract::UnrecognizedKind::MessageXml)）。
    /// 照样写出，导出的结果里计数（#1534）；登记未识别项（[`CollectOptions::unrecognized`]）时才检查 XML。
    pub unreadable: bool,
}

// 导出的一页中每条消息各占一个：断言它的大小，使大小只在有意修改时改变（#505）
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ExportMsg>() == 536);

impl ExportMsg {
    /// 十进制、不带前导零的服务器 ID；没有时为 `None`。
    pub fn platform_message_id(&self) -> Option<String> {
        match &self.server_id_raw {
            Some(raw) => unsigned_token(raw),
            None => unsigned_token(&self.server_id.to_string()),
        }
    }
}

// ──────────────────────────── 纯文本渲染 ────────────────────────────

/// 时长的文字换算成整秒：不小于 1000 的值按毫秒算；不是正数时为 `None`。
fn parse_duration_seconds(value: &str) -> Option<i64> {
    let n: f64 = value.trim().parse().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    Some(if n >= 1000.0 {
        crate::num::saturating_i64((n / 1000.0).round())
    } else {
        crate::num::saturating_i64(n.round())
    })
}

/// 解码 `text` 中 `&#x0A;`、`&#32;` 这类数字实体（笔记的正文这样保存换行和空格）。
fn decode_numeric_entities(text: &str) -> String {
    rx(r"&#(?:[xX]([0-9a-fA-F]+)|([0-9]+));")
        .replace_all(text, |c: &regex::Captures<'_>| {
            let code = match (c.get(1), c.get(2)) {
                (Some(h), _) => u32::from_str_radix(h.as_str(), 16).ok(),
                (_, Some(d)) => d.as_str().parse::<u32>().ok(),
                _ => None,
            };
            code.and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
}

/// 微信笔记（app 消息的 `<type>` 24）的文字。
///
/// `<des>` 只有截断的预览，完整的正文在 `<recorditem>` 里：`datatype="1"` 的条目是一段文字，各有一个 `<datadesc>`；
/// `datatype="2"` 的条目是图片。条目中没有文字时依次用标题和 `<des>`。
fn note_text(x: &MsgXml<'_>, title: &str) -> String {
    let normalized = without_quoted(x.markup());
    let normalized = normalized.as_ref();
    // `<recorditem>` 里的记录在 CDATA 里或原样放着，转义过的先解开这一层
    let record = extract_xml_value(normalized, "recorditem");
    let record = if normalized.contains("<dataitem") {
        std::borrow::Cow::Borrowed(normalized)
    } else {
        decode_html_entities_cow(&record)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in rx(r#"(?is)<dataitem\b[^>]*\bdatatype\s*=\s*["']?(\d+)["']?[^>]*>(.*?)</dataitem>"#)
        .captures_iter(&record)
    {
        match &c[1] {
            "1" => {
                let t = extract_xml_value(&c[2], "datadesc");
                let t = decode_html_entities(&decode_numeric_entities(&t));
                if !t.trim().is_empty() {
                    parts.push(t.trim().to_string());
                }
            }
            "2" => parts.push("[图片]".into()),
            _ => {}
        }
    }
    let body = if !parts.is_empty() {
        parts.join("\n")
    } else if !title.is_empty() {
        title.to_string()
    } else {
        xml_text(x.own(), "des")
    };
    if body.is_empty() {
        "[笔记]".into()
    } else {
        format!("[笔记]\n{body}")
    }
}

/// 内容是 `content` 的消息是否是系统消息，与导出的类型名相同：类型是系统消息的、内容是系统消息的，以及拍一拍。
pub fn is_system_message(content: &str, local_type: i64) -> bool {
    kind::is_system_message_in(local_type, &MsgXml::new(content))
}

/// 消息的文字：各格式导出的文字和命令 API 的消息（[`crate::contract::MessageView`]）都在它的基础上写。
/// 没有可写的文字时为 `None`。
pub fn parse_message_content(
    content: &str,
    local_type: i64,
    owner: Option<&Owner>,
    sender_wxid: Option<&str>,
    emoji_caption: Option<&str>,
) -> Option<String> {
    parse_message_content_in(
        &MsgXml::new(content),
        local_type,
        owner,
        sender_wxid,
        emoji_caption,
    )
}

/// 用消息已有的 `MsgXml` 求 [`parse_message_content`]。
pub fn parse_message_content_in(
    x: &MsgXml<'_>,
    local_type: i64,
    owner: Option<&Owner>,
    sender_wxid: Option<&str>,
    emoji_caption: Option<&str>,
) -> Option<String> {
    let content = x.content();
    if content.is_empty() && local_type == 47 {
        return Some(format_emoji_semantic_text(emoji_caption));
    }
    if content.is_empty() {
        return None;
    }
    let app_text = || app_message_text_as(x, local_type, owner, sender_wxid, TextForm::Full);
    match local_type {
        1 => Some(strip_sender_line(content, sender_wxid)),
        3 => Some("[图片]".into()),
        34 => Some("[语音消息]".into()),
        42 => Some("[名片]".into()),
        43 => Some("[视频]".into()),
        47 => Some(format_emoji_semantic_text(emoji_caption)),
        48 => Some(location_text(x.own())),
        50 => Some(parse_voip_message(content)),
        // 类型是系统消息的，以及内容是系统消息的 app 消息和不认识的类型（#1638）
        t if x.readable_system_once(t) => Some(system_message_text(content)),
        // 拍一拍的标题带转义的实体：与聊天窗口一样由 `pat_text` 先解码整条内容的实体，再取 `<title>`（#1196）
        266287972401 => Some(pat_text(content)),
        244813135921 => match x.quoted_display() {
            Some(d) => Some(build_quoted_reply_text(d)),
            None => {
                let t = xml_text(x.own(), "title");
                Some(if t.is_empty() {
                    "[引用消息]".into()
                } else {
                    t
                })
            }
        },
        // app 消息：不论 `local_type` 是否在高位保存 `<type>`（微信 4 存为 `(<type> << 32) | 49`），文字都相同（#1180）
        l if l & 0xFFFF_FFFF == 49 => Some(app_text()),
        l => match kind::told_by_content(l, x) {
            Told::System => Some(system_message_text(content)),
            Told::App => Some(app_text()),
            Told::Other => other_message_text_as(x, TextForm::Full),
        },
    }
}

/// app 消息的文字写多少。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextForm {
    /// 全文，即导出的写法：回复连同被引用的内容、聊天记录中的消息、笔记的正文。
    Full,
    /// 一行，即聊天窗口的写法：回复本身的文字，聊天记录或笔记的标题。
    Line,
}

/// app 消息的文字。种类（[`appmsg::app_message_kind_in`]）为 `location` 时写 `[位置] <地点>`；其余按它自己的
/// `<type>` 在 [`appmsg::app_type`] 表中的那一行写，用那一行的标签；`<type>` 不在表中时按种类在表中的那一行，
/// 再没有时按 `local_type` 保存的 `<type>` 的那一行，与类型名相同（#1638）。
/// 表中都没有对应的行时写标题，没有标题时为 `[消息]`。聊天窗口和导出都读它，聊天窗口用 [`TextForm::Line`]（#1263）。
pub(crate) fn app_message_text_as(
    x: &MsgXml<'_>,
    local_type: i64,
    owner: Option<&Owner>,
    sender_wxid: Option<&str>,
    form: TextForm,
) -> String {
    app_row_text_as(x, local_type, owner, sender_wxid, form).unwrap_or_else(|| {
        let title = xml_text(x.own(), "title");
        if title.is_empty() {
            "[消息]".into()
        } else {
            title
        }
    })
}

/// 聊天窗口的一行最多写多少个字符的内容。
const LONGEST_LINE: usize = 200;

/// 不认识的 `local_type`、内容也判不出来（[`Told::Other`]）的消息的文字。导出写去掉发送者的内容，内容是写着
/// `<type>` 的 XML 时写标题；聊天窗口对任何 XML 都写标题，没有标题时写内容，太长时为 `[消息]`。没有文字时为 `None`。
pub(crate) fn other_message_text_as(x: &MsgXml<'_>, form: TextForm) -> Option<String> {
    let content = strip_sender_prefix(x.once());
    let titled = form == TextForm::Line || !x.app_type_twice().is_empty();
    if titled && content.trim_start().starts_with('<') {
        let title = xml_text(x.own(), "title");
        if !title.is_empty() {
            return Some(title);
        }
    }
    if form == TextForm::Line && content.chars().count() > LONGEST_LINE {
        return Some("[消息]".into());
    }
    (!content.is_empty()).then_some(content)
}

/// app 消息按它在表中的那一行写的文字，见 [`app_message_text_as`]；没有对应的行时为 `None`。
fn app_row_text_as(
    x: &MsgXml<'_>,
    local_type: i64,
    owner: Option<&Owner>,
    sender_wxid: Option<&str>,
    form: TextForm,
) -> Option<String> {
    let own = x.own();
    let kind = appmsg::app_message_kind_in(x, local_type);
    if kind == Some("location") {
        return Some(format!("[位置] {}", appmsg::location_label(own)));
    }
    let of_kind = || {
        let ty = kind.and_then(appmsg::type_of_kind)?;
        Some((ty, appmsg::app_type(ty)?))
    };
    let kept;
    let (ty, row) = match appmsg::own_row(x).or_else(of_kind) {
        Some(row) => row,
        None => {
            kept = appmsg::type_kept_in(local_type)?.to_string();
            (kept.as_str(), appmsg::app_type(&kept)?)
        }
    };
    let title = xml_text(own, "title");
    let with_title = |title: &str| {
        if title.is_empty() {
            row.tag.to_string()
        } else {
            format!("{} {title}", row.tag)
        }
    };
    Some(match ty {
        "2000" => transfer_text(own, owner, sender_wxid),
        "8" => row.tag.into(),
        "24" | "19" if form == TextForm::Line => with_title(&title),
        "24" => note_text(x, &title),
        "87" => with_title(&xml_text(own, "textannouncement")),
        // 标题就是全文，不带标签
        "1" if title.is_empty() => row.tag.into(),
        "1" => title,
        "3" | "76" | "92" => {
            let song = xml_text(own, "songname");
            with_title(if song.is_empty() { &title } else { &song })
        }
        "19" => format_forward_chat_record_content(x.markup()),
        "57" => match x.quoted_display().filter(|_| form == TextForm::Full) {
            Some(d) => build_quoted_reply_text(d),
            None if title.is_empty() => row.tag.into(),
            None => title,
        },
        "53" => with_title(
            title
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or(&title),
        ),
        _ => with_title(&title),
    })
}

// ─────────────────────────── 行 → ExportMsg ───────────────────────────

/// [`collect_rows`] 取哪些行，以及行所属的会话和账号。
#[derive(Debug)]
pub struct CollectOptions<'a> {
    /// 行所属的会话。
    pub session_id: &'a str,
    /// 账号自己。
    pub owner: &'a Owner,
    /// Unix 秒：只取这个时间及以后的消息；`None` 或 0 时不限。
    pub start: Option<i64>,
    /// Unix 秒：只取这个时间及以前的消息；`None` 或 0 时不限。
    pub end: Option<i64>,
    /// 只取这个发送者（裸 wxid，见 [`same_wxid`]）的消息；为空时不限。
    pub sender_filter: Option<&'a str>,
    /// 在这里登记取出的消息中没有认出来的（#1532）；为 `None` 时不登记。
    pub unrecognized: Option<&'a crate::unrecognized::Unrecognized>,
}

impl CollectOptions<'_> {
    /// 发送者（[`msg_row_sender`]）为 `sender` 的消息是否取出。
    fn takes_sender(&self, sender: &str) -> bool {
        self.sender_filter
            .filter(|f| !f.trim().is_empty())
            .is_none_or(|f| same_wxid(sender, f))
    }

    /// 这一行是不是 [`sender_filter`](Self::sender_filter) 要的；不限发送者时都是。
    pub(crate) fn takes_sender_of(&self, row: &MsgRow) -> bool {
        self.sender_filter.is_none()
            || self.takes_sender(&msg_row_sender(row, self.session_id, self.owner))
    }
}

/// 导出所写的消息发送者：系统消息和拍一拍中，撤回提示为撤回者，其他为会话本身；其余消息中，账号自己发的为账号，
/// 其他为行中的发送者，没有时为会话本身。
fn message_sender(
    local_type: i64,
    content: &str,
    is_send: bool,
    sender_username: &str,
    session_id: &str,
    owner: &Owner,
) -> String {
    let is_system = kind::is_system_type(local_type);
    if is_system || local_type == 266287972401 {
        // 拍一拍的发送者是拍的人，不说明撤回
        let sender = if is_system { sender_username } else { "" };
        match recaller(content, sender, owner) {
            Some(Recaller::Me) => owner.wxid().to_string(),
            Some(Recaller::Other(Some(wxid))) => wxid,
            Some(Recaller::Other(None)) | None => session_id.to_string(),
        }
    } else if is_send {
        owner.wxid().to_string()
    } else if !sender_username.is_empty() {
        sender_username.to_string()
    } else {
        session_id.to_string()
    }
}

/// 以整数保存的时间换算成 Unix 秒：8、12、14 位的先按紧凑日期（`YYYYMMDD`、`YYYYMMDDhhmm`、`YYYYMMDDhhmmss`）读，
/// 读不出时与其余的一样按秒、毫秒或更细的单位截成秒；不是正数时为 0。
fn int_timestamp_seconds(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    if matches!(value.ilog10() + 1, 8 | 12 | 14) {
        let compact = parse_compact_datetime(&value.to_string());
        if compact > 0 {
            return compact;
        }
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "与解析单元格的文字时相同：超过 2^53 的值不会是需要保留精度的时间"
    )]
    normalize_timestamp_seconds(value as f64)
}

/// 类型化的消息行的发送时间（Unix 秒）：取 `create_time`；`create_time` 早于 2000 年而 `sort_seq` 晚于 2000 年时，
/// 或者 `create_time` 缺失、不是正数时，取 `sort_seq`。
pub fn msg_row_timestamp(row: &MsgRow) -> i64 {
    let primary = row.create_time.map_or(0, int_timestamp_seconds);
    let sort_seq = row.sort_seq.map_or(0, int_timestamp_seconds);
    if primary > 0 && primary < 946_684_800 && sort_seq > 946_684_800 {
        return sort_seq;
    }
    if primary > 0 {
        return primary;
    }
    sort_seq.max(0)
}

/// 类型化的消息行的发送者，规则同 `message_sender`。
pub fn msg_row_sender(row: &MsgRow, session_id: &str, owner: &Owner) -> String {
    message_sender(
        row.local_type,
        if kind::is_system_type(row.local_type) || row.local_type == 266287972401 {
            &row.content
        } else {
            ""
        },
        row.is_send,
        row.sender.as_deref().unwrap_or(""),
        session_id,
        owner,
    )
}

/// 把类型化的消息行转换成导出的消息：只留时间范围内、指定发送者的消息，按时间排序，时间相同的按 `local_id`。
/// 行的所有权交给它，行的文字直接移进消息，不复制。
pub fn collect_rows(rows: Vec<MsgRow>, opts: &CollectOptions<'_>) -> Vec<ExportMsg> {
    let mut out: Vec<ExportMsg> = Vec::new();
    for row in rows {
        let create_time = msg_row_timestamp(&row);
        if let Some(s) = opts.start.filter(|s| *s > 0) {
            if create_time > 0 && create_time < s {
                continue;
            }
        }
        if let Some(e) = opts.end.filter(|e| *e > 0) {
            if create_time > 0 && create_time > e {
                continue;
            }
        }
        let sender = msg_row_sender(&row, opts.session_id, opts.owner);
        if !opts.takes_sender(&sender) {
            continue;
        }
        out.push(export_msg(row, create_time, sender, opts.unrecognized));
    }
    out.sort_by(|a, b| {
        a.create_time
            .cmp(&b.create_time)
            .then(a.local_id.cmp(&b.local_id))
    });
    out
}

/// 会话 `session_id` 的一行转换成的导出消息，不做 [`collect_rows`] 的筛选；`owner` 是账号自己。
pub fn export_msg_of(row: MsgRow, session_id: &str, owner: &Owner) -> ExportMsg {
    let create_time = msg_row_timestamp(&row);
    let sender = msg_row_sender(&row, session_id, owner);
    export_msg(row, create_time, sender, None)
}

/// 一行转换成的导出消息，发送时间和发送者（[`msg_row_sender`]）已经算好；没有认出来的在 `unrecognized` 登记。
fn export_msg(
    row: MsgRow,
    create_time: i64,
    sender_username: String,
    unrecognized: Option<&crate::unrecognized::Unrecognized>,
) -> ExportMsg {
    let MsgRow {
        local_id,
        server_id,
        local_type,
        content,
        is_send,
        packed_info,
        unreadable,
        ..
    } = row;
    let server_id = server_id.unwrap_or(0);
    let server_id_raw = (server_id > 0).then(|| server_id.to_string());
    let mut msg = ExportMsg {
        local_id,
        server_id,
        server_id_raw,
        create_time,
        local_type,
        sender_username,
        is_send,
        unreadable,
        ..Default::default()
    };

    {
        // 只解析一次，下面各项共用
        let x = MsgXml::new(&content);
        if local_type == 48 {
            if let Some((lat, lng, poi, label)) = extract_location_meta(x.own(), local_type) {
                msg.location_lat = lat;
                msg.location_lng = lng;
                msg.location_poiname = poi;
                msg.location_label = label;
            }
        }
        if local_type == 47 {
            msg.emoji_cdn_url = emoji_url(x.own());
            msg.emoji_md5 = emoji_md5(x.own());
        }
        if local_type == 3 {
            msg.image_dat_name = packed_info
                .as_deref()
                .and_then(dat_name_in_packed_info)
                .or_else(|| extract_image_dat_name(x.own()));
            msg.image_md5 = image_md5(x.own());
        }
        if local_type == 43 {
            msg.video_md5 = video_md5(x.own());
        }
        // 文字、图片等不是 app 消息，它们的内容里写着的 `<appmsg>` 不算（#1549）
        let maybe_app = !kind::is_listed_type(local_type);
        let app_like = maybe_app
            && (local_type == 49 || content.contains("<appmsg") || content.contains("&lt;appmsg"));
        if !content.is_empty() && app_like {
            if let Some(meta) = extract_file_app_message_meta_in(&x) {
                msg.xml_type = meta.xml_type;
                msg.file_name = meta.file_name;
                msg.file_size = meta.file_size;
                msg.file_ext = meta.file_ext;
                msg.file_md5 = meta.file_md5;
            }
            if x.app_type_twice() == "19" {
                msg.chat_record_list = parse_chat_history(x.markup());
            }
        }
        if maybe_app {
            msg.sticker_md5 = appmsg_emoticon_md5_in(&x);
        }
        if let Some(found) = unrecognized {
            msg.unreadable |= found.note_message(local_type, &x) == Some(kind::Unlisted::Xml);
        }
    }
    msg.content = content;
    msg
}

#[cfg(test)]
mod tests {
    use super::xml::last_hex_token;
    use super::*;

    #[test]
    fn wechat_note_exports_the_full_text() {
        let xml = "<msg><appmsg><title /><des>预览被截断…</des><type>24</type><recorditem><![CDATA[<recordinfo><desc>预览</desc><datalist count=\"3\"><dataitem datatype=\"8\" dataid=\"a\"><fileext>.htm</fileext></dataitem><dataitem datatype=\"1\" dataid=\"b\"><datadesc>第一段&#x0A;第&#x20;二行</datadesc></dataitem><dataitem datatype=\"2\" dataid=\"c\"></dataitem></datalist></recordinfo>]]></recorditem></appmsg></msg>";
        let t = parse_message_content(xml, 103_079_215_153, None, None, None).unwrap();
        assert_eq!(t, "[笔记]\n第一段\n第 二行\n[图片]");
        // 没有 recorditem 时取 <des>
        let t = parse_message_content(
            "<msg><appmsg><title /><des>只有预览</des><type>24</type></appmsg></msg>",
            103_079_215_153,
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(t, "[笔记]\n只有预览");
    }

    #[test]
    fn row_normalisation() {
        let rows = vec![
            MsgRow {
                local_id: 2,
                server_id: Some(9_007_199_254_740_993),
                create_time: Some(1_700_000_100),
                local_type: 1,
                content: "wxid_b:second".into(),
                sender: Some("wxid_b".into()),
                ..MsgRow::default()
            },
            MsgRow {
                local_id: 1,
                create_time: Some(1_700_000_000),
                local_type: 1,
                content: "first".into(),
                is_send: true,
                ..MsgRow::default()
            },
        ];
        let msgs = collect_rows(
            rows.clone(),
            &CollectOptions {
                session_id: "wxid_b",
                owner: &"wxid_me".into(),
                start: None,
                end: None,
                sender_filter: None,
                unrecognized: None,
            },
        );
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].content, "first");
        assert_eq!(msgs[0].sender_username, "wxid_me");
        assert_eq!(msgs[1].server_id_raw.as_deref(), Some("9007199254740993"));
        let filtered = collect_rows(
            rows,
            &CollectOptions {
                session_id: "wxid_b",
                owner: &"wxid_me".into(),
                start: Some(1700000050),
                end: None,
                sender_filter: None,
                unrecognized: None,
            },
        );
        assert_eq!(filtered.len(), 1);
    }

    /// 导出读取消息时记下的 `<appmsg>` 类型与从 XML 重新求出的相同：普通和转义的 app 消息、
    /// 引用了另一条带自己类型的消息的回复、带拍一拍的、没有类型的，以及只是提到 `<appmsg>` 的文字。
    #[test]
    fn the_app_type_read_is_the_one_worked_out_again() {
        let contents = [
            (49, "<msg><appmsg><title>a</title><type>5</type></appmsg></msg>"),
            (49, "&lt;msg&gt;&lt;appmsg&gt;&lt;type&gt;6&lt;/type&gt;&lt;md5&gt;x&lt;/md5&gt;&lt;/appmsg&gt;&lt;/msg&gt;"),
            (49, "<msg><appmsg><title>b</title><refermsg><type>3</type></refermsg><type>57</type></appmsg></msg>"),
            (49, "<msg><appmsg><patmsg><type>1</type></patmsg><type>62</type></appmsg></msg>"),
            (49, "<msg><appmsg><title>c</title></appmsg></msg>"),
            (49, "<msg><appmsg><type>19</type><recorditem>x</recorditem></appmsg></msg>"),
            (1, "a text about <appmsg> and <type>5</type>"),
            (1, "plain"),
        ];
        let rows = contents
            .iter()
            .zip(1i64..)
            .map(|(&(local_type, content), local_id)| MsgRow {
                local_id,
                create_time: Some(1_700_000_000 + local_id),
                local_type,
                content: content.into(),
                ..MsgRow::default()
            })
            .collect();
        let msgs = collect_rows(
            rows,
            &CollectOptions {
                session_id: "wxid_b",
                owner: &"wxid_me".into(),
                start: None,
                end: None,
                sender_filter: None,
                unrecognized: None,
            },
        );
        assert_eq!(msgs.len(), contents.len());
        assert!(msgs.iter().filter(|m| m.xml_type.is_some()).count() >= 5);
        for m in &msgs {
            assert_eq!(
                MsgXml::of_export(m).app_type_twice(),
                MsgXml::new(&m.content).app_type_twice(),
                "{}",
                m.content
            );
        }
    }

    /// 发送时间取 `create_time`（8、12、14 位的按本地时间的紧凑日期读）；`create_time` 早于 2000 年而 `sort_seq`
    /// 晚于 2000 年时，或者 `create_time` 缺失、不是正数时，取 `sort_seq`，毫秒的 `sort_seq` 换算成秒。
    #[test]
    fn the_send_time_falls_back_to_the_sort_seq() {
        let t = 1_700_000_000;
        let at = |create_time: Option<i64>, sort_seq: Option<i64>| {
            msg_row_timestamp(&MsgRow {
                create_time,
                sort_seq,
                ..MsgRow::default()
            })
        };
        // 微信通常的写法：`sort_seq` 是毫秒的发送时间再加一个计数；两者不一致时以 `create_time` 为准
        assert_eq!(at(Some(t), Some(t * 1000 + 3)), t);
        assert_eq!(at(Some(t), Some((t + 90) * 1000)), t);
        assert_eq!(at(Some(t), None), t);
        // `create_time` 早于 2000 年：`sort_seq` 晚于 2000 年时取它，也早于 2000 年时仍取 `create_time`
        assert_eq!(at(Some(86_400), Some(t * 1000 + 3)), t);
        assert_eq!(at(Some(86_400), Some(t)), t);
        assert_eq!(at(Some(86_400), Some(3_600_000)), 86_400);
        for missing in [None, Some(0), Some(-5)] {
            assert_eq!(at(missing, Some(t * 1000 + 3)), t, "{missing:?}");
            assert_eq!(at(missing, Some(t)), t, "{missing:?}");
            assert_eq!(at(missing, Some(0)), 0, "{missing:?}");
            assert_eq!(at(missing, None), 0, "{missing:?}");
        }
        let local = time::format_timestamp;
        assert_eq!(
            local(at(Some(20_231_114_221_320), None)),
            "2023-11-14 22:13:20"
        );
        assert_eq!(local(at(Some(20_231_114), None)), "2023-11-14 00:00:00");
    }

    /// 性质测试用的一行消息：常见的几种消息（文字、群消息的发送者行、图片、视频、表情、位置、文件、聊天记录、
    /// 撤回、拍一拍、回复、以附件发出的表情）或任意文字；时间和 `sort_seq` 可能缺失、为 0、为负、早于 2000 年，
    /// 或者是毫秒。
    fn any_row() -> impl proptest::strategy::Strategy<Value = MsgRow> {
        use proptest::prelude::*;
        const SAMPLES: &[(i64, &str)] = &[
            (1, "hello"),
            (1, "wxid_bob:\nhi all"),
            (3, "<msg><img md5=\"aabbccddeeff00112233445566778899\" aeskey=\"k\"/></msg>"),
            (43, "<msg><videomsg md5=\"AABBCCDDEEFF00112233445566778899\" playlength=\"3\"/></msg>"),
            (47, "<msg><emoji md5=\"aabbccddeeff00112233445566778899\" cdnurl=\"http://e/1\"/></msg>"),
            (48, "<msg><location x=\"31.2\" y=\"121.4\" label=\"外滩\" poiname=\"外滩\"/></msg>"),
            (
                49,
                "<msg><appmsg><title>a.pdf</title><type>6</type><appattach><totallen>10</totallen>\
                 <fileext>pdf</fileext></appattach><md5>abc</md5></appmsg></msg>",
            ),
            (
                49,
                "<msg><appmsg><title>聊天记录</title><type>19</type><recorditem><![CDATA[<recordinfo><datalist>\
                 <dataitem datatype=\"1\"><sourcename>Bob</sourcename><datadesc>hi</datadesc></dataitem>\
                 </datalist></recordinfo>]]></recorditem></appmsg></msg>",
            ),
            (
                10000,
                "<sysmsg type=\"revokemsg\"><revokemsg><session>wxid_bob</session>\
                 <replacemsg><![CDATA[\"Bob\" 撤回了一条消息]]></replacemsg></revokemsg></sysmsg>",
            ),
            (10000, "你撤回了一条消息"),
            (266_287_972_401, "<msg><appmsg><title>\"Bob\" 拍了拍我</title><type>62</type></appmsg></msg>"),
            (
                244_813_135_921,
                "<msg><appmsg><title>好</title><type>57</type><refermsg><type>1</type><svrid>9</svrid>\
                 <content>hi</content></refermsg></appmsg></msg>",
            ),
            (
                34_359_738_417,
                "<msg><appmsg><title /><type>8</type><appattach>\
                 <emoticonmd5>aabbccddeeff00112233445566778899</emoticonmd5></appattach></appmsg></msg>",
            ),
        ];
        let content = prop_oneof![
            3 => prop::sample::select(SAMPLES).prop_map(|(t, c)| (t, c.to_string())),
            1 => (prop::sample::select(vec![1i64, 3, 49, 10000]), any::<String>()),
        ];
        let time = || {
            prop_oneof![
                Just(None),
                Just(Some(0)),
                (-1_000i64..0).prop_map(Some),
                (1i64..946_684_800).prop_map(Some),
                (946_684_801i64..4_102_444_800).prop_map(Some),
                (946_684_801_000i64..4_102_444_800_000).prop_map(Some),
            ]
        };
        (
            1i64..50,
            prop::option::of(0i64..=i64::MAX),
            content,
            time(),
            time(),
            prop::sample::select(vec![
                None,
                Some("wxid_bob"),
                Some("wxid_bob_2000"),
                Some("wxid_me"),
                Some("wxid_me_2000"),
                Some(""),
            ]),
            any::<bool>(),
            prop::option::of(prop::collection::vec(any::<u8>(), 0..48)),
        )
            .prop_map(
                |(
                    local_id,
                    server_id,
                    (local_type, content),
                    create_time,
                    sort_seq,
                    sender,
                    is_send,
                    packed_info,
                )| {
                    MsgRow {
                        local_id,
                        server_id,
                        local_type,
                        content,
                        create_time,
                        sort_seq,
                        sender: sender.map(str::to_string),
                        is_send,
                        packed_info,
                        ..MsgRow::default()
                    }
                },
            )
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(64))]

        /// 不筛选时，`collect_rows` 给出的就是每一行的 `export_msg_of`，按时间排列，时间相同的按 `local_id`：
        /// 资源列表、媒体流和按位置查消息逐行转换，导出成批转换，两边对同一行的结果相同。
        #[test]
        fn any_rows_collect_to_the_messages_each_row_converts_to(
            rows in proptest::collection::vec(any_row(), 0..8),
        ) {
            let opts = CollectOptions {
                session_id: "room@chatroom",
                owner: &"wxid_me".into(),
                start: None,
                end: None,
                sender_filter: None,
                unrecognized: None,
            };
            let mut each: Vec<ExportMsg> = rows
                .iter()
                .map(|r| export_msg_of(r.clone(), opts.session_id, opts.owner))
                .collect();
            each.sort_by_key(|m| (m.create_time, m.local_id));
            let collected = collect_rows(rows, &opts);
            proptest::prop_assert_eq!(format!("{collected:#?}"), format!("{each:#?}"));
        }

        /// 任意时间范围和发送者筛出的，正是不筛选时范围之内（含两端，没有时间的总在内）、这个发送者的那些消息，
        /// 顺序不变。
        #[test]
        fn any_filter_keeps_exactly_the_messages_it_names(
            rows in proptest::collection::vec(any_row(), 0..8),
            start in proptest::option::of(proptest::prop_oneof![
                proptest::strategy::Just(0_i64), 900_000_000..2_000_000_000_i64,
            ]),
            end in proptest::option::of(proptest::prop_oneof![
                proptest::strategy::Just(0_i64), 900_000_000..2_000_000_000_i64,
            ]),
            sender in proptest::option::of(proptest::sample::select(
                &["wxid_bob", "wxid_me", " WXID_ME ", "wxid_bob_2000", "wxid_me_2000", "x", " "][..]
            )),
        ) {
            let all = CollectOptions {
                session_id: "room@chatroom",
                owner: &"wxid_me".into(),
                start: None,
                end: None,
                sender_filter: None,
                unrecognized: None,
            };
            let mut want = collect_rows(rows.clone(), &all);
            want.retain(|m| {
                let t = m.create_time;
                (t == 0 || start.is_none_or(|s| s == 0 || t >= s))
                    && (t == 0 || end.is_none_or(|e| e == 0 || t <= e))
                    && sender.is_none_or(|s| s.trim().is_empty() || m.sender_username.eq_ignore_ascii_case(s.trim()))
            });
            let got = collect_rows(rows, &CollectOptions { start, end, sender_filter: sender, ..all });
            proptest::prop_assert_eq!(format!("{got:#?}"), format!("{want:#?}"));
        }

        /// 任意消息在导出中的文字不露出 `<msg>`、`<appmsg>` 这样的 XML：图片等写标签，app 消息写它的文字。
        #[test]
        fn any_message_of_wechats_own_xml_is_worded_without_it(row in any_row()) {
            let text = parse_message_content(&row.content, row.local_type, None, None, None).unwrap_or_default();
            if row.content.starts_with('<') && row.content.contains("</") {
                proptest::prop_assert!(!text.contains("<msg") && !text.contains("<appmsg") && !text.contains("<sysmsg"), "{}", text);
                proptest::prop_assert!(!text.trim().is_empty());
            }
        }

        /// 任意笔记的文字按顺序写出每一段，图片写 `[图片]`，段落里的换行不论写成实体还是原样都保留（笔记的正文）。
        #[test]
        fn any_note_writes_its_parts_in_order(
            parts in proptest::collection::vec(
                proptest::option::of(("[a-z中文é]{1,5}", proptest::sample::select(&["", "&#x0A;x", "&#10;x", "\nx"][..]))),
                1..5,
            ),
        ) {
            let items: String = parts
                .iter()
                .map(|part| match part {
                    Some((text, more)) => format!("<dataitem datatype=\"1\"><datadesc>{text}{more}</datadesc></dataitem>"),
                    None => "<dataitem datatype=\"2\"></dataitem>".to_string(),
                })
                .collect();
            let xml = format!(
                "<msg><appmsg><title/><des>预览</des><type>24</type><recorditem><![CDATA[<recordinfo><datalist>{items}\
                 </datalist></recordinfo>]]></recorditem></appmsg></msg>"
            );
            let want: Vec<String> = std::iter::once("[笔记]".to_string())
                .chain(parts.iter().map(|part| match part {
                    Some((text, "")) => text.clone(),
                    Some((text, _)) => format!("{text}\nx"),
                    None => "[图片]".into(),
                }))
                .collect();
            let text = parse_message_content(&xml, 49, None, None, None);
            proptest::prop_assert_eq!(text, Some(want.join("\n")));
        }

        /// 任意时长读成的秒数：毫秒和秒给出同一个数；不是正数的没有。
        #[test]
        fn any_duration_is_the_same_in_seconds_and_milliseconds(seconds in 1..1000_i64, space in " {0,2}") {
            let read = |text: String| parse_duration_seconds(&format!("{space}{text}{space}"));
            proptest::prop_assert_eq!(read(seconds.to_string()), Some(seconds));
            proptest::prop_assert_eq!(read((seconds * 1000).to_string()), Some(seconds));
            proptest::prop_assert_eq!(read(format!("-{seconds}")), None);
        }
    }

    #[test]
    fn timestamps() {
        assert_eq!(
            normalize_timestamp_seconds(1_700_000_000_000.0),
            1_700_000_000
        );
        assert!(int_timestamp_seconds(20_240_102_030_405) > 0);
        assert_eq!(unsigned_token("00012").as_deref(), Some("12"));
        assert_eq!(unsigned_token(" 12.9 ").as_deref(), Some("12"));
        assert_eq!(
            unsigned_token("18446744073709551615").as_deref(),
            Some("18446744073709551615"),
            "an id above i64::MAX keeps its digits"
        );
        for none in ["", "000", "0.5", "-3", "abc"] {
            assert_eq!(unsigned_token(none), None, "{none:?}");
        }
        assert_eq!(
            last_hex_token("zz0123456789abcdef0123456789abcdef00zz", 32, 32)
                .unwrap()
                .len(),
            32
        );
    }
}
