//! 朋友圈的 arkmejson 导出：动态带上作者、点赞和评论的人的名字。

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::{export_post_json, unique_usernames, ExportHeader};
use crate::contract::SnsPost;
use crate::error::AppResult;
use crate::services::identity::read_or_absent;
use crate::services::ServiceHub;
use crate::sns::{self, CachedContact, SavedMedia};
use weflow_native::wcdb::Wcdb;

impl ServiceHub {
    /// arkmejson 导出的内容：动态带上作者和点赞、评论的人的名字，以及这份记录属于哪个账号。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    pub(super) fn arkme_json(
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
