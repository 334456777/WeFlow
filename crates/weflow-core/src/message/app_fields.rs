//! app 消息自己的 XML（[`MsgXml::own`](super::xml::MsgXml::own)）中各字段的读法，聊天窗口（`chat_msg/app.rs`）
//! 和导出的元数据（`appmsg.rs`）都用这一份（#1263）。
//!
//! 微信 4.x 的 app 消息在 `<appmsg>` 里带着几块与这条消息无关的样板，如 `<emotionpageshared>`、`<findernamecard>`、
//! `<finderShopWindowShare>`、`<finderLiveProductShare>`、`<gameshare>`：其中的 `<desc>`、`<title>`、`<avatar>`、
//! `<nickname>`、`<finderUsername>`、`<coverUrl>`、`<duration>` 等是占位，文字为 `null`、`-1` 或空。
//! 描述不按名字找 `<desc>`，视频号的各项先读视频号自己的那一块（[`finder_block`]），不会读到这些占位（#1693）。

use super::xml::xml_text;
use crate::api::js_parse_int;

/// `own` 中 `tags` 里第一个有文字的元素的文字，解码成给人读的形式（[`xml_text`]，#1199）；都没有时为空字符串。
/// 每个名字只看第一个这样命名的元素，名字不区分大小写。
pub(super) fn first_non_empty(own: &str, tags: &[&str]) -> String {
    tags.iter()
        .map(|t| xml_text(own, t))
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

/// 视频号消息里写着这条视频号内容的那一块的内容：视频（`<type>` 51）是 `<finderFeed>`，直播是 `<finderLive>`；
/// 都没有时为 `None`。
fn finder_block(own: &str) -> Option<&str> {
    crate::xml::tag_inner(own, "finderFeed").or_else(|| crate::xml::tag_inner(own, "finderLive"))
}

/// 视频号的一项：[`finder_block`] 里第一个有文字的 `in_block`；没有这一块或其中没有时，在整条 XML 中找 `named`
/// 里第一个有文字的（不在这一块里的写法）。
fn finder_text(own: &str, in_block: &[&str], named: &[&str]) -> String {
    finder_block(own)
        .map(|block| first_non_empty(block, in_block))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| first_non_empty(own, named))
}

/// 描述：`<des>`；为空时取视频号的描述（[`finder_desc`]）。其他块里的 `<desc>`、`<description>` 是占位，
/// 不读（#1693）。
pub(crate) fn desc(own: &str) -> String {
    let des = xml_text(own, "des");
    if des.is_empty() {
        finder_desc(own)
    } else {
        des
    }
}

/// 视频号的描述：[`finder_block`] 里的 `<desc>`；没有时为空字符串。
pub(crate) fn finder_desc(own: &str) -> String {
    finder_block(own)
        .map(|block| xml_text(block, "desc"))
        .unwrap_or_default()
}

/// 来源的名称：`<sourcename>`，没有时为 `<sourcedisplayname>`（链接和小程序写在这里）。
pub(crate) fn source_name(own: &str) -> String {
    first_non_empty(own, &["sourcename", "sourcedisplayname"])
}

/// 缩略图或封面的地址：依次取 `<thumburl>`、`<cdnthumburl>`、`<cover>`、`<coverurl>`、`<thumb_url>`。
pub(crate) fn thumb(own: &str) -> String {
    first_non_empty(
        own,
        &["thumburl", "cdnthumburl", "cover", "coverurl", "thumb_url"],
    )
}

/// 歌曲本身的地址：`<musicurl>`，没有时为 `<playurl>`；`<songalbumurl>` 是封面，不算（#1170）。
pub(crate) fn music_url(own: &str) -> String {
    first_non_empty(own, &["musicurl", "playurl"])
}

/// 数据的地址：`<dataurl>`，没有时为 `<lowurl>`。
pub(crate) fn data_url(own: &str) -> String {
    first_non_empty(own, &["dataurl", "lowurl"])
}

/// 视频号账号的用户名：[`finder_block`] 里的 `<username>`（直播写作 `<finderUsername>`），没有时为
/// `<finderusername>`、`<finder_username>`、`<finderuser>`。
pub(crate) fn finder_username(own: &str) -> String {
    finder_text(
        own,
        &["username", "finderUsername"],
        &["finderusername", "finder_username", "finderuser"],
    )
}

/// 视频号账号的名称：[`finder_block`] 里的 `<nickname>`，没有时为 `<findernickname>`、`<finder_nickname>`。
pub(crate) fn finder_nickname(own: &str) -> String {
    finder_text(own, &["nickname"], &["findernickname", "finder_nickname"])
}

/// 视频号账号头像的地址：[`finder_block`] 里的 `<avatar>`（直播写作 `<headUrl>`），没有时为第一个 `<avatar>`。
pub(crate) fn finder_avatar(own: &str) -> String {
    finder_text(own, &["avatar", "headUrl"], &["avatar"])
}

/// 视频号视频的封面：[`finder_block`] 里的 `<thumbUrl>`、`<coverUrl>`，没有时在整条 XML 中按这两个名字找。
pub(crate) fn finder_cover(own: &str) -> String {
    const NAMES: &[&str] = &["thumbUrl", "coverUrl"];
    finder_text(own, NAMES, NAMES)
}

/// 视频号视频的时长，单位为秒：[`finder_block`] 里的 `<videoPlayDuration>`，没有时为 `<videoPlayDuration>`、
/// `<duration>`；不是正整数时为 `None`（`<gameshare>` 里的 `<duration>` 是 `-1`）。
pub(crate) fn finder_duration(own: &str) -> Option<i64> {
    let text = finder_text(
        own,
        &["videoPlayDuration"],
        &["videoPlayDuration", "duration"],
    );
    js_parse_int(&text).filter(|n| *n > 0)
}

/// 视频号内容的 id：[`finder_block`] 里的 `<objectId>`（直播写作 `<finderObjectID>`），没有时为
/// `<finderobjectid>`、`<finder_objectid>`、`<objectid>`、`<object_id>`。
pub(crate) fn finder_object_id(own: &str) -> String {
    finder_text(
        own,
        &["objectId", "finderObjectID"],
        &["finderobjectid", "finder_objectid", "objectid", "object_id"],
    )
}
