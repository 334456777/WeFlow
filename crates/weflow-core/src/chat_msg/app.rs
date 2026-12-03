//! app 消息的 XML 中聊天窗口显示的信息（[`Type49Info`]）。

use super::{app_xml_type, attr_text, coordinates, location_label_by, opt, quote_of};
use crate::api::js_parse_int;
use crate::message::appmsg::{
    app_message_kind, kind_by_keywords, kind_of_app_type, without_quoted,
};
use crate::message::xml::{rx, xml_text};

/// app 消息（类型 49）和其他几种消息的 XML 中的信息，取聊天窗口显示的那些。只输出找到的字段。
#[derive(Default, Clone, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Type49Info {
    /// `<appmsg>` 的 `<type>`：`5` 链接，`6` 文件，`19` 聊天记录，`33`、`36` 小程序，`57` 引用，`2000` 转账，
    /// `2001` 红包等。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xml_type: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub quoted_content: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub quoted_sender: Option<String>,
    /// 标题：链接或小程序的标题、文件名、转账的备注（没有备注时为金额）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_title: Option<String>,
    /// 点开时打开的地址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_url: Option<String>,
    /// 缩略图的地址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_thumb: Option<String>,
    /// 种类：`link`、`official-link`、`file`、`music`、`location`、`miniapp`、`chat-record`、`transfer`、
    /// `red-packet`、`gift`、`finder`、`quote`、`announcement`、`solitaire` 或 `card`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_kind: Option<String>,
    /// 描述（`<des>`，没有时为 `<description>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_desc: Option<String>,
    /// 发出它的应用的名称（`<appname>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_app_name: Option<String>,
    /// 来源账号的名称（`<sourcename>`），如公众号的名称。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_source_name: Option<String>,
    /// 来源账号的用户名（`<sourceusername>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_source_username: Option<String>,
    /// 缩略图或封面的地址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_thumb_url: Option<String>,
    /// 歌曲的地址（`<musicurl>`、`<playurl>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_music_url: Option<String>,
    /// 数据的地址（`<dataurl>`、`<lowurl>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_data_url: Option<String>,
    /// 消息自己的 XML 中写的地点（`<location>` 的 `label` 或 `poiname`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_location_label: Option<String>,
    /// 视频号账号的名称。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finder_nickname: Option<String>,
    /// 视频号账号的用户名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finder_username: Option<String>,
    /// 视频号视频的封面。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finder_cover_url: Option<String>,
    /// 视频号账号头像的地址。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finder_avatar: Option<String>,
    /// 视频号视频的时长，单位为秒。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finder_duration: Option<i64>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub location_lat: Option<f64>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub location_lng: Option<f64>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub location_poiname: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`](super::ChatMessage) 输出。
    #[serde(skip)]
    pub location_label: Option<String>,
    /// 歌曲的专辑封面。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music_album_url: Option<String>,
    /// 歌曲的播放地址：依次取 `<musicurl>`、`<playurl>`、`<dataurl>`、`<lowurl>`、`<url>`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music_url: Option<String>,
    /// 礼物的图片。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gift_image_url: Option<String>,
    /// 礼物的祝福语。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gift_wish: Option<String>,
    /// 礼物的价格，即消息中写的原文。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gift_price: Option<String>,
    /// 文件名。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// 文件大小，单位为字节。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<i64>,
    /// 文件的扩展名，不带点。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_ext: Option<String>,
    /// 文件的 MD5，小写。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_md5: Option<String>,
    /// 转账的付款方。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer_payer_username: Option<String>,
    /// 转账的收款方。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer_receiver_username: Option<String>,
    /// 聊天记录的标题；没有时为「聊天记录」。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_record_title: Option<String>,
}

/// 从 app 消息的 XML 中读出 [`Type49Info`]。
pub(super) fn parse_type49_message(content: &str) -> Type49Info {
    if content.is_empty() {
        return Type49Info::default();
    }
    let xml_type = app_xml_type(content);
    // 与导出判出的是同一个种类（#1263）
    let kind = app_message_kind(content, 49);
    let mut r = if xml_type.is_empty() {
        // 没有 `<type>`：只有按 XML 里的词判定的种类和引用
        Type49Info {
            app_msg_kind: kind.map(Into::into),
            ..Type49Info::default()
        }
    } else {
        typed_fields(content, xml_type, kind.unwrap_or("card"))
    };
    if r.app_msg_kind.as_deref() == Some("quote") {
        (r.quoted_content, r.quoted_sender) = quote_of(content);
    }
    r
}

/// `<type>` 为 `xml_type`、种类为 `kind` 的 app 消息的字段，不含引用。
fn typed_fields(content: &str, xml_type: String, kind: &str) -> Type49Info {
    let x = AppXml(content);
    // 消息本身的，不是回复所引用的消息的（#1165）
    let own = without_quoted(content);
    let mut r = common_fields(&x, &own);
    // 与导出用同一张表；类型没有给出种类时，同样看消息自己的 XML 里的词（#1165、#1241）
    match kind_of_app_type(&xml_type).or_else(|| kind_by_keywords(&own)) {
        Some("finder") => fill_finder(&mut r, &x),
        Some("music") => fill_song(&mut r, &x),
        _ => {}
    }
    if r.app_msg_location_label.is_some() {
        fill_location(&mut r, content);
    }
    match xml_type.as_str() {
        "6" => fill_file(&mut r, &x),
        "19" => {
            let title = r.link_title.clone();
            r.chat_record_title = title.or_else(|| Some("聊天记录".into()));
        }
        "115" => fill_gift(&mut r, &x),
        "2000" => fill_transfer(&mut r, &x),
        _ => {}
    }
    r.xml_type = Some(xml_type);
    r.app_msg_kind = Some(kind.into());
    r
}

/// app 消息的 XML，读出的是给人读的文字，实体已解码（#1199）。
struct AppXml<'a>(&'a str);

impl AppXml<'_> {
    /// `<tag>` 的文字；没有或为空时为 `None`。
    fn text(&self, tag: &str) -> Option<String> {
        opt(xml_text(self.0, tag))
    }

    /// `tags` 中第一个不为空的文字。
    fn first(&self, tags: &[&str]) -> Option<String> {
        tags.iter().find_map(|tag| self.text(tag))
    }
}

/// 各种类都有的字段；`own` 是去掉被引用消息后的 XML。
fn common_fields(x: &AppXml<'_>, own: &str) -> Type49Info {
    let thumb_url = x.first(&["thumburl", "cdnthumburl", "cover", "coverurl", "thumb_url"]);
    let location_label = location_label_by(|a| attr_text(own, "location", a), |t| xml_text(own, t));
    Type49Info {
        link_title: x.text("title"),
        link_url: x.text("url"),
        link_thumb: thumb_url.clone(),
        app_msg_desc: x.first(&["des", "description"]),
        app_msg_app_name: x.text("appname"),
        app_msg_source_name: x.text("sourcename"),
        app_msg_source_username: x.text("sourceusername"),
        app_msg_thumb_url: thumb_url,
        // 只取歌曲本身的地址：`<songalbumurl>` 是封面，放在 `musicAlbumUrl`（#1170）
        app_msg_music_url: x.first(&["musicurl", "playurl"]),
        app_msg_data_url: x.first(&["dataurl", "lowurl"]),
        app_msg_location_label: opt(location_label),
        finder_username: x.first(&["finderusername", "finder_username", "finderuser"]),
        finder_nickname: x.first(&["findernickname", "finder_nickname"]),
        ..Type49Info::default()
    }
}

/// 视频号视频的封面、头像和时长。
fn fill_finder(r: &mut Type49Info, x: &AppXml<'_>) {
    r.finder_cover_url = x.first(&["thumbUrl", "coverUrl", "thumburl", "coverurl"]);
    r.finder_avatar = x.text("avatar");
    r.finder_duration = x
        .first(&["videoPlayDuration", "duration"])
        .and_then(|d| js_parse_int(&d))
        .filter(|n| *n > 0);
}

/// 歌曲的封面和播放地址。
fn fill_song(r: &mut Type49Info, x: &AppXml<'_>) {
    r.music_album_url = x.text("songalbumurl");
    let addresses = [&r.app_msg_music_url, &r.app_msg_data_url, &r.link_url];
    r.music_url = addresses.into_iter().find_map(Clone::clone);
}

/// 位置的坐标、地点名称和标签。
fn fill_location(r: &mut Type49Info, content: &str) {
    (r.location_lat, r.location_lng) = coordinates(content);
    r.location_poiname =
        opt(attr_text(content, "location", "poiname")).or_else(|| r.app_msg_location_label.clone());
    r.location_label = opt(attr_text(content, "location", "label"));
}

/// 文件的名字、大小、扩展名和 MD5。
fn fill_file(r: &mut Type49Info, x: &AppXml<'_>) {
    let name = r.link_title.take().or_else(|| x.text("filename"));
    r.file_size = x
        .first(&["totallen", "filesize"])
        .and_then(|size| js_parse_int(&size));
    r.file_ext = x.text("fileext").or_else(|| {
        let ext = rx(r"\.([^.]+)$").captures(name.as_deref()?)?;
        Some(ext[1].to_string())
    });
    r.file_md5 = x.first(&["md5", "filemd5"]).map(|md5| md5.to_lowercase());
    r.file_name.clone_from(&name);
    r.link_title = name;
}

/// 礼物的祝福语、图片和价格。
fn fill_gift(r: &mut Type49Info, x: &AppXml<'_>) {
    r.gift_wish = x.text("wishmessage");
    r.gift_image_url = x.text("skuimgurl");
    r.gift_price = x.text("skuprice");
}

/// 转账的备注（没有备注时为金额，再没有时为标题）、付款方和收款方。
fn fill_transfer(r: &mut Type49Info, x: &AppXml<'_>) {
    let title = r.link_title.take().unwrap_or_else(|| "[转账]".into());
    r.link_title = Some(x.first(&["pay_memo", "feedesc"]).unwrap_or(title));
    r.transfer_payer_username = x.text("payer_username");
    r.transfer_receiver_username = x.text("receiver_username");
}
