//! app 消息的 XML 中聊天窗口显示的信息（[`Type49Info`]）。

use super::{opt, quote_of};
use crate::api::js_parse_int;
use crate::message::app_fields;
use crate::message::appmsg::{kind_by_keywords, kind_of_app_type, location_label};
use crate::message::media::{coordinates, file_md5};
use crate::message::xml::{rx, xml_attr_text, xml_text, MsgXml};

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
    /// 种类：`link`、`official-link`、`file`、`music`、`location`、`location-share`、`miniapp`、`chat-record`、
    /// `transfer`、`red-packet`、`gift`、`finder`、`quote`、`announcement`、`solitaire` 或 `card`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_kind: Option<String>,
    /// 内容说明它是系统消息（包括拍一拍）、类型却不是系统消息的消息为 `true`，其他消息省略；
    /// 类型是系统消息的看 `localType`（低 32 位为 10000 或 10002）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_system: Option<bool>,
    /// 描述（`<des>`）；视频号没有时为视频号内容的描述。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_desc: Option<String>,
    /// 发出它的应用的名称（`<appname>`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_msg_app_name: Option<String>,
    /// 来源的名称（`<sourcename>`，没有时为 `<sourcedisplayname>`），如公众号、小程序的名称。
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

/// 从 app 消息的 XML 中读出 [`Type49Info`]；`kind` 是它的种类，与导出判出的是同一个（`app_message_kind`，#1263）。
/// 除了引用，各项都从消息自己的 XML 中读（#1627）。
pub(super) fn parse_type49_message(x: &MsgXml<'_>, kind: &str) -> Type49Info {
    let xml_type = x.app_type_twice();
    let mut r = if xml_type.is_empty() {
        // 没有 `<type>`：只有按 XML 里的词判定的种类和引用
        Type49Info {
            app_msg_kind: Some(kind.into()),
            ..Type49Info::default()
        }
    } else {
        typed_fields(x.own(), xml_type, kind)
    };
    if kind == "quote" {
        (r.quoted_content, r.quoted_sender) = quote_of(x);
    }
    r
}

/// `<type>` 为 `xml_type`、种类为 `kind` 的 app 消息的字段，不含引用；`own` 是它自己的 XML（[`MsgXml::own`]）。
fn typed_fields(own: &str, xml_type: &str, kind: &str) -> Type49Info {
    let x = AppXml(own);
    let mut r = common_fields(&x);
    // 与导出用同一张表；类型没有给出种类时，同样看 XML 里的词（#1165、#1241）
    match kind_of_app_type(xml_type).or_else(|| kind_by_keywords(own)) {
        Some("finder") => fill_finder(&mut r, &x),
        Some("music") => fill_song(&mut r, &x),
        _ => {}
    }
    if r.app_msg_location_label.is_some() {
        fill_location(&mut r, own);
    }
    match xml_type {
        "6" => fill_file(&mut r, &x),
        "19" => {
            let title = r.link_title.clone();
            r.chat_record_title = title.or_else(|| Some("聊天记录".into()));
        }
        "115" => fill_gift(&mut r, &x),
        "2000" => fill_transfer(&mut r, &x),
        _ => {}
    }
    r.xml_type = Some(xml_type.into());
    r.app_msg_kind = Some(kind.into());
    r
}

/// app 消息自己的 XML，读出的是给人读的文字，实体已解码（#1199）。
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

/// 各种类都有的字段，与导出的读法相同（[`app_fields`]）。
fn common_fields(x: &AppXml<'_>) -> Type49Info {
    let own = x.0;
    let thumb_url = opt(app_fields::thumb(own));
    Type49Info {
        link_title: x.text("title"),
        link_url: x.text("url"),
        link_thumb: thumb_url.clone(),
        app_msg_desc: opt(app_fields::desc(own)),
        app_msg_app_name: x.text("appname"),
        app_msg_source_name: opt(app_fields::source_name(own)),
        app_msg_source_username: x.text("sourceusername"),
        app_msg_thumb_url: thumb_url,
        app_msg_music_url: opt(app_fields::music_url(own)),
        app_msg_data_url: opt(app_fields::data_url(own)),
        app_msg_location_label: opt(location_label(own)),
        finder_username: opt(app_fields::finder_username(own)),
        finder_nickname: opt(app_fields::finder_nickname(own)),
        ..Type49Info::default()
    }
}

/// 视频号视频的封面、头像和时长。
fn fill_finder(r: &mut Type49Info, x: &AppXml<'_>) {
    r.finder_cover_url = opt(app_fields::finder_cover(x.0));
    r.finder_avatar = opt(app_fields::finder_avatar(x.0));
    r.finder_duration = app_fields::finder_duration(x.0);
}

/// 歌曲的封面和播放地址。
fn fill_song(r: &mut Type49Info, x: &AppXml<'_>) {
    r.music_album_url = x.text("songalbumurl");
    let addresses = [&r.app_msg_music_url, &r.app_msg_data_url, &r.link_url];
    r.music_url = addresses.into_iter().find_map(Clone::clone);
}

/// 位置的坐标、地点名称和标签。
fn fill_location(r: &mut Type49Info, own: &str) {
    (r.location_lat, r.location_lng) = coordinates(own);
    r.location_poiname =
        opt(xml_attr_text(own, "location", "poiname")).or_else(|| r.app_msg_location_label.clone());
    r.location_label = opt(xml_attr_text(own, "location", "label"));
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
    r.file_md5 = file_md5(x.0);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::appmsg::{app_message_kind_in, extract_arkme_app_message_meta_in};
    use serde_json::{json, Value};

    /// 微信 4.x 的 app 消息里与消息本身无关的几块样板，其中的元素是占位：文字为 `null`、`-1` 或空。
    const BOILERPLATE: [&str; 5] = [
        "<emotionpageshared><designername>null</designername><title>null</title><desc>null</desc>\
         <iconUrl>null</iconUrl></emotionpageshared>",
        "<finderLiveProductShare><finderObjectID><![CDATA[]]></finderObjectID>\
         <finderUsername><![CDATA[]]></finderUsername><coverUrl><![CDATA[]]></coverUrl></finderLiveProductShare>",
        "<finderShopWindowShare><finderUsername><![CDATA[]]></finderUsername><avatar><![CDATA[]]></avatar>\
         <nickname><![CDATA[]]></nickname><description><![CDATA[]]></description></finderShopWindowShare>",
        "<findernamecard><username /><avatar><![CDATA[]]></avatar><nickname /></findernamecard>",
        "<gameshare><duration>-1</duration></gameshare>",
    ];

    /// 聊天窗口和导出读到的同一组字段，按导出的键名；没有的为 `None`。
    fn both(xml: &str, keys: &[&str]) -> (Vec<Option<Value>>, Vec<Option<Value>>) {
        let x = MsgXml::new(xml);
        let kind = app_message_kind_in(&x, 49).unwrap_or("card");
        let window = serde_json::to_value(parse_type49_message(&x, kind)).unwrap();
        let export = extract_arkme_app_message_meta_in(&x, 49).unwrap_or_default();
        let read = |from: &dyn Fn(&str) -> Option<Value>| keys.iter().map(|k| from(k)).collect();
        (
            read(&|k| window.get(k).cloned()),
            read(&|k| export.get(k).cloned()),
        )
    }

    /// 回复、链接、视频号和视频号直播按微信保存的顺序带着样板时，聊天窗口和导出读到的是这条消息自己的描述、
    /// 来源、缩略图和视频号的各项，不是样板里同名元素的占位（#1693），两边相同（#1263）。
    #[test]
    fn app_fields_skip_the_boilerplate_and_agree_with_the_export() {
        let [emotion, live_product, shop_window, namecard, game] = BOILERPLATE;
        let finder_feed = "<finderFeed><objectId>14</objectId><username>v2_x@finder</username>\
            <nickname>频道</nickname><avatar>https://a.example/h</avatar><desc>视频的描述</desc>\
            <mediaList><media><thumbUrl>https://a.example/t</thumbUrl><coverUrl>https://a.example/c</coverUrl>\
            <videoPlayDuration>1200</videoPlayDuration></media></mediaList><megaVideo><objectId /></megaVideo>\
            </finderFeed>";
        let finder_live = "<finderLive><finderObjectID>15</finderObjectID><finderUsername>v2_y@finder\
            </finderUsername><nickname>主播</nickname><headUrl>https://a.example/l</headUrl><desc>直播的描述</desc>\
            <media><coverUrl>https://a.example/lc</coverUrl></media></finderLive>";
        let keys = [
            "appMsgDesc",
            "appMsgSourceName",
            "appMsgThumbUrl",
            "finderUsername",
            "finderNickname",
            "finderAvatar",
            "finderCoverUrl",
            "finderDuration",
        ];
        let cases = [
            (
                format!(
                    "<msg><appmsg><title>好</title><des /><type>57</type><url /><appattach><totallen>0</totallen>\
                     </appattach>{emotion}{live_product}{shop_window}{namecard}{game}<refermsg><type>49</type>\
                     <svrid>7</svrid><content>&lt;msg&gt;&lt;appmsg&gt;&lt;des&gt;被引用的&lt;/des&gt;\
                     &lt;/appmsg&gt;&lt;/msg&gt;</content></refermsg></appmsg></msg>"
                ),
                [None, None, None, None, None, None, None, None],
            ),
            (
                format!(
                    "<msg><appmsg><title>文章</title><des>摘要</des><type>5</type><url>https://a.example/p</url>\
                     <sourcedisplayname>公众号</sourcedisplayname><appattach><cdnthumburl>3057</cdnthumburl>\
                     </appattach><thumburl /> {emotion}{live_product}{shop_window}{namecard}{game}</appmsg></msg>"
                ),
                [
                    Some(json!("摘要")),
                    Some(json!("公众号")),
                    Some(json!("3057")),
                    None,
                    None,
                    None,
                    None,
                    None,
                ],
            ),
            (
                format!(
                    "<msg><appmsg><title>视频</title><des /><type>51</type><url>https://a.example/f</url>\
                     <appattach /><thumburl /> {emotion}{finder_feed}{live_product}{shop_window}{namecard}{game}\
                     </appmsg></msg>"
                ),
                [
                    Some(json!("视频的描述")),
                    None,
                    Some(json!("https://a.example/t")),
                    Some(json!("v2_x@finder")),
                    Some(json!("频道")),
                    Some(json!("https://a.example/h")),
                    Some(json!("https://a.example/t")),
                    Some(json!(1200)),
                ],
            ),
            (
                format!(
                    "<msg><appmsg><title>直播</title><type>63</type><url>https://a.example/l</url><appattach />\
                     {finder_live}{live_product}{game}</appmsg></msg>"
                ),
                [
                    Some(json!("直播的描述")),
                    None,
                    Some(json!("https://a.example/lc")),
                    Some(json!("v2_y@finder")),
                    Some(json!("主播")),
                    Some(json!("https://a.example/l")),
                    Some(json!("https://a.example/lc")),
                    None,
                ],
            ),
        ];
        for (xml, want) in cases {
            let (window, export) = both(&xml, &keys);
            for (i, key) in keys.iter().enumerate() {
                assert_eq!(window[i], want[i], "聊天窗口的 {key}：{xml}");
                assert_eq!(export[i], want[i], "导出的 {key}：{xml}");
            }
        }
        // 视频号的描述和内容的 id 只有导出有
        let (_, export) = both(
            &format!(
                "<msg><appmsg><title>视频</title><des /><type>51</type>{emotion}{finder_feed}</appmsg></msg>"
            ),
            &["finderDesc", "finderObjectId"],
        );
        assert_eq!(export, [Some(json!("视频的描述")), Some(json!("14"))]);
    }
}
