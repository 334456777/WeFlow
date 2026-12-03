//! app 消息的 XML 中聊天窗口显示的信息（[`Type49Info`]）。

use super::{
    app_xml_type, attr_text, first_non_empty, location_label_by, opt, parse_js_float, quote_of,
    xml_attr,
};
use crate::api::js_parse_int;
use crate::message::appmsg::{kind_by_keywords, kind_of_app_type, without_quoted};
use crate::message::xml::{rx, xml_text};

/// app 消息（类型 49）和其他几种消息的 XML 中的信息，取聊天窗口显示的那些。只输出找到的字段。
#[derive(Default, Clone, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Type49Info {
    /// `<appmsg>` 的 `<type>`：`5` 链接，`6` 文件，`19` 聊天记录，`33`、`36` 小程序，`57` 引用，`2000` 转账，
    /// `2001` 红包等。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xml_type: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
    #[serde(skip)]
    pub quoted_content: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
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
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
    #[serde(skip)]
    pub location_lat: Option<f64>,
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
    #[serde(skip)]
    pub location_lng: Option<f64>,
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
    #[serde(skip)]
    pub location_poiname: Option<String>,
    /// 消息自己的字段，由 [`ChatMessage`] 输出。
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
    let mut r = Type49Info::default();
    if content.is_empty() {
        return r;
    }
    let xml_type = app_xml_type(content);
    if xml_type.is_empty() {
        // 没有 `<type>`：按 XML 里的词判定种类，与导出相同（#1263）
        r.app_msg_kind = crate::message::appmsg::app_message_kind(content, 49).map(Into::into);
        if r.app_msg_kind.as_deref() == Some("quote") {
            (r.quoted_content, r.quoted_sender) = quote_of(content);
        }
        return r;
    }
    // 各字段是给人读的文字，实体已解码（#1199）
    let ev = |t: &str| xml_text(content, t);
    let title = ev("title");
    let url = ev("url");
    let desc = first_non_empty(&[ev("des"), ev("description")]);
    let app_name = ev("appname");
    let source_name = ev("sourcename");
    let source_username = ev("sourceusername");
    let thumb_url = first_non_empty(&[
        ev("thumburl"),
        ev("cdnthumburl"),
        ev("cover"),
        ev("coverurl"),
        ev("thumb_url"),
    ]);
    // 只取歌曲本身的地址：`<songalbumurl>` 是封面，放在 `musicAlbumUrl`（#1170）
    let music_url = first_non_empty(&[ev("musicurl"), ev("playurl")]);
    let data_url = first_non_empty(&[ev("dataurl"), ev("lowurl")]);
    // 消息本身的地点，不是回复所引用的消息的（#1165）
    let own = without_quoted(content);
    let location_label =
        location_label_by(|a| attr_text(&own, "location", a), |t| xml_text(&own, t));
    let finder_username = first_non_empty(&[
        ev("finderusername"),
        ev("finder_username"),
        ev("finderuser"),
    ]);
    let finder_nickname = first_non_empty(&[ev("findernickname"), ev("finder_nickname")]);
    // 与导出用同一张表；类型没有给出种类时，同样看消息自己的 XML 里的词（#1165、#1241）
    let typed = kind_of_app_type(&xml_type).or_else(|| kind_by_keywords(&own));
    let is_finder = typed == Some("finder");
    let is_music = typed == Some("music");
    let is_location = !location_label.is_empty();

    r.xml_type = Some(xml_type.clone());
    r.link_title = opt(title.clone());
    r.link_url = opt(url.clone());
    r.link_thumb = opt(thumb_url.clone());
    r.app_msg_desc = opt(desc);
    r.app_msg_app_name = opt(app_name);
    r.app_msg_source_name = opt(source_name);
    r.app_msg_source_username = opt(source_username);
    r.app_msg_thumb_url = opt(thumb_url);
    r.app_msg_music_url = opt(music_url.clone());
    r.app_msg_data_url = opt(data_url.clone());
    r.app_msg_location_label = opt(location_label.clone());
    r.finder_username = opt(finder_username);
    r.finder_nickname = opt(finder_nickname);

    if is_finder {
        r.finder_cover_url = opt(first_non_empty(&[
            ev("thumbUrl"),
            ev("coverUrl"),
            ev("thumburl"),
            ev("coverurl"),
        ]));
        r.finder_avatar = opt(ev("avatar"));
        let d = first_non_empty(&[ev("videoPlayDuration"), ev("duration")]);
        if !d.is_empty() {
            if let Some(n) = js_parse_int(&d).filter(|n| *n > 0) {
                r.finder_duration = Some(n);
            }
        }
    }
    if is_location {
        let lat = first_non_empty(&[
            xml_attr(content, "location", "x"),
            xml_attr(content, "location", "latitude"),
        ]);
        let lng = first_non_empty(&[
            xml_attr(content, "location", "y"),
            xml_attr(content, "location", "longitude"),
        ]);
        r.location_lat = parse_js_float(&lat);
        r.location_lng = parse_js_float(&lng);
        r.location_poiname = opt(first_non_empty(&[
            attr_text(content, "location", "poiname"),
            location_label,
        ]));
        r.location_label = opt(attr_text(content, "location", "label"));
    }
    if is_music {
        r.music_album_url = opt(ev("songalbumurl"));
        r.music_url = opt(first_non_empty(&[music_url, data_url, url.clone()]));
    }
    let is_gift = xml_type == "115";
    if is_gift {
        r.gift_wish = opt(ev("wishmessage"));
        r.gift_image_url = opt(ev("skuimgurl"));
        r.gift_price = opt(ev("skuprice"));
    }

    // 与导出判出的是同一个种类（#1263）
    let kind = crate::message::appmsg::app_message_kind(content, 49).unwrap_or("card");
    if kind == "quote" {
        (r.quoted_content, r.quoted_sender) = quote_of(content);
    }
    r.app_msg_kind = Some(kind.into());

    match xml_type.as_str() {
        "6" => {
            let name = if title.is_empty() {
                ev("filename")
            } else {
                title
            };
            r.link_title = opt(name.clone());
            r.file_name = opt(name.clone());
            let size = first_non_empty(&[ev("totallen"), ev("filesize")]);
            if !size.is_empty() {
                r.file_size = js_parse_int(&size);
            }
            let ext = ev("fileext");
            let md5 = first_non_empty(&[ev("md5"), ev("filemd5")]);
            if !ext.is_empty() {
                r.file_ext = Some(ext);
            } else if let Some(c) = rx(r"\.([^.]+)$").captures(&name) {
                r.file_ext = Some(c[1].to_string());
            }
            if !md5.is_empty() {
                r.file_md5 = Some(md5.to_lowercase());
            }
        }
        "19" => {
            r.chat_record_title = Some(if title.is_empty() {
                "聊天记录".into()
            } else {
                title
            });
        }
        "33" | "36" | "44" => {
            r.link_title = opt(title);
            r.link_url = opt(url);
            let thumb = first_non_empty(&[ev("thumburl"), ev("cdnthumburl")]);
            if !thumb.is_empty() {
                r.link_thumb = Some(thumb);
            }
        }
        "2000" => {
            let mut t = if title.is_empty() {
                "[转账]".to_string()
            } else {
                title
            };
            let memo = ev("pay_memo");
            let fee = ev("feedesc");
            if !memo.is_empty() {
                t = memo;
            } else if !fee.is_empty() {
                t = fee;
            }
            r.link_title = Some(t);
            r.transfer_payer_username = opt(ev("payer_username"));
            r.transfer_receiver_username = opt(ev("receiver_username"));
        }
        _ => {
            r.link_title = opt(title);
            r.link_url = opt(url);
            let thumb = first_non_empty(&[ev("thumburl"), ev("cdnthumburl")]);
            if !thumb.is_empty() {
                r.link_thumb = Some(thumb);
            }
        }
    }
    r
}
