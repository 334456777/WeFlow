//! 朋友圈的 arkmejson 导出：动态带上作者、点赞和评论的人的名字。

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::{export_post_json, unique_usernames, ExportHeader};
use crate::contract::{SnsComment, SnsPost};
use crate::error::AppResult;
use crate::services::identity::read_or_absent;
use crate::services::ServiceHub;
use crate::sns::{self, CachedContact, LikeUser, SavedMedia};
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
        let mut people = People {
            wcdb,
            book: self.read_contact_book(wcdb, &unique_usernames(posts))?,
            found: HashMap::new(),
        };
        let mut built = Vec::with_capacity(posts.len());
        for (i, (post, saved)) in posts.iter().zip(saved).enumerate() {
            built.push(arkme_post(&mut people, post, saved)?);
            if (i + 1) % 20 == 0 || i + 1 == posts.len() {
                self.emit_progress("sns-arkme", "building ArkmeJSON", i + 1, posts.len());
            }
        }
        // 读不到账号的 wxid 时各项为空
        let owner = self.my_wxid_cleaned();
        let record_owner = people.of(Some(&owner))?;
        Ok(json!({
            "exportTime": header.export_time,
            "format": "arkmejson",
            "schemaVersion": "1.0.0",
            "recordOwner": person_json(record_owner.as_ref(), &owner, &owner),
            "mediaSelection": { "images": want_media, "livePhotos": want_media, "videos": want_media },
            "totalPosts": posts.len(),
            "filters": header.filters,
            "posts": built
        }))
    }
}

/// arkmejson 导出中的一条动态：json 导出的各项，加上作者和点赞、评论的详情。
///
/// # Errors
/// 读不出联系人时返回数据库层的错误。
fn arkme_post(people: &mut People<'_>, post: &SnsPost, saved: &[SavedMedia]) -> AppResult<Value> {
    let username = post.username.as_str();
    let nickname = not_empty(&post.nickname).unwrap_or(username);
    let author = people.of(Some(username))?;
    let base = export_post_json(post, saved, true);
    let b = base.as_object().cloned().unwrap_or_default();
    let mut o = Map::new();
    for k in ["id", "username", "nickname"] {
        o.insert(k.into(), b.get(k).cloned().unwrap_or(Value::Null));
    }
    o.insert(
        "author".into(),
        person_json(author.as_ref(), username, nickname),
    );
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
    o.insert("likesDetail".into(), like_details(people, post)?.into());
    // 评论在补全动态时已由同一段 XML 解析好：不再解析第二次，否则没有 ID 的评论两次得到的 ID 对不上，
    // 同一条评论会列两遍（#1454）
    let comments: Vec<Value> = post
        .comments
        .iter()
        .map(|c| comment_detail(people, c))
        .collect::<AppResult<_>>()?;
    o.insert("commentsDetail".into(), comments.into());
    Ok(Value::Object(o))
}

/// 一条动态的点赞，每一项带着点赞的人的名字；同一个人的同一个点赞只列一次。
///
/// # Errors
/// 读不出联系人时返回数据库层的错误。
fn like_details(people: &mut People<'_>, post: &SnsPost) -> AppResult<Vec<Value>> {
    let listed = sns::parse_like_users_from_xml(&post.raw_xml);
    let (likes, source) = if listed.is_empty() {
        // XML 里没有列出时只知道昵称
        let named = post.likes.iter().map(|n| LikeUser {
            username: None,
            nickname: Some(n.clone()),
        });
        (named.collect(), "legacy")
    } else {
        (listed, "xml")
    };
    let mut details = Vec::new();
    let mut seen = HashSet::new();
    for like in likes {
        let actor = people.actor(like.nickname.as_deref(), like.username.as_deref())?;
        if !seen.insert((actor.username.clone(), actor.nickname.clone())) {
            continue;
        }
        let mut o = Map::new();
        actor.put(&mut o);
        o.insert("source".into(), json!(source));
        details.push(Value::Object(o));
    }
    Ok(details)
}

/// 一条评论，带着评论的人和被回复的人的名字。
///
/// # Errors
/// 读不出联系人时返回数据库层的错误。
fn comment_detail(people: &mut People<'_>, c: &SnsComment) -> AppResult<Value> {
    let username = c.username.as_deref().and_then(not_empty);
    let actor = people.actor(Some(&c.nickname), username)?;
    let ref_username = c.ref_username.as_deref().and_then(not_empty);
    let replied = people.of(ref_username)?;
    let replied_display = replied.as_ref().map(|p| p.display_name.as_str());
    let mut o = Map::new();
    o.insert("id".into(), json!(c.id));
    actor.put(&mut o);
    o.insert("content".into(), json!(c.content));
    o.insert("refCommentId".into(), json!(c.ref_comment_id));
    let ref_nickname = c.ref_nickname.as_deref().and_then(not_empty);
    put(&mut o, "refNickname", ref_nickname.or(replied_display));
    put_names(&mut o, REPLIED_KEYS, replied.as_ref(), ref_username);
    put(&mut o, "refDisplayName", replied_display);
    if !c.emojis.is_empty() {
        o.insert("emojis".into(), json!(c.emojis));
    }
    o.insert("source".into(), json!("xml"));
    Ok(Value::Object(o))
}

/// 一个人的各个名字。
#[derive(Clone, Debug)]
struct Person {
    username: String,
    /// 微信号。
    alias: Option<String>,
    remark: Option<String>,
    nick_name: Option<String>,
    /// 依次取备注、昵称、微信号和通讯录里的显示名，都没有时是用户名，所以不为空。
    display_name: String,
}

/// 动态里出现的人，每个人的联系人只读一次。
struct People<'a> {
    wcdb: &'a Wcdb,
    /// 发动态的人的显示名。
    book: HashMap<String, CachedContact>,
    found: HashMap<String, Person>,
}

impl People<'_> {
    /// 用户名为 `username` 的人的各个名字；没有给出用户名时为 `None`。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn of(&mut self, username: Option<&str>) -> AppResult<Option<Person>> {
        let Some(username) = username.map(str::trim).filter(|u| !u.is_empty()) else {
            return Ok(None);
        };
        if let Some(person) = self.found.get(username) {
            return Ok(Some(person.clone()));
        }
        let contact = read_or_absent(self.wcdb.contact(username))?.unwrap_or_default();
        let pick = |text: &str| not_empty(text.trim()).map(str::to_string);
        let (alias, remark, nick_name) = (
            pick(&contact.alias),
            pick(&contact.remark),
            pick(&contact.nick_name),
        );
        let known = self.book.get(username);
        let display_name = [&remark, &nick_name, &alias]
            .into_iter()
            .find_map(Option::as_deref)
            .or_else(|| known?.display_name.as_deref().and_then(not_empty))
            .unwrap_or(username)
            .to_string();
        let person = Person {
            username: username.to_string(),
            alias,
            remark,
            nick_name,
            display_name,
        };
        self.found.insert(username.to_string(), person.clone());
        Ok(Some(person))
    }

    /// 点赞或评论的人，`nickname` 和 `username` 是动态里写的。
    ///
    /// # Errors
    /// 读不出联系人时返回数据库层的错误。
    fn actor(&mut self, nickname: Option<&str>, username: Option<&str>) -> AppResult<Actor> {
        let person = self.of(username)?;
        let display = person.as_ref().map(|p| p.display_name.as_str());
        let known = person.as_ref().map(|p| p.username.as_str());
        Ok(Actor {
            nickname: nickname
                .and_then(not_empty)
                .or(display)
                .or(username)
                .unwrap_or_default()
                .to_string(),
            username: known.or(username).map(str::to_string),
            person,
        })
    }
}

/// 点赞或评论的一个人。
struct Actor {
    /// 动态里写的昵称，没有时是联系人的显示名，再没有就是用户名。
    nickname: String,
    username: Option<String>,
    person: Option<Person>,
}

impl Actor {
    /// 把他的昵称、各个名字和显示名写进 `o`；联系人表里没有他时，显示名是他的昵称。
    fn put(&self, o: &mut Map<String, Value>) {
        let person = self.person.as_ref();
        o.insert("nickname".into(), json!(self.nickname));
        put_names(o, NAME_KEYS, person, self.username.as_deref());
        let display = person.map_or(&self.nickname, |p| &p.display_name);
        o.insert("displayName".into(), json!(display));
    }
}

/// 一个人的用户名（两个键）、微信号（两个键）、备注和昵称的键。
const NAME_KEYS: [&str; 6] = [
    "username", "wxid", "alias", "wechatId", "remark", "nickName",
];

/// 被回复的人的各个名字的键，次序与 [`NAME_KEYS`] 相同。
const REPLIED_KEYS: [&str; 6] = [
    "refUsername",
    "refWxid",
    "refAlias",
    "refWechatId",
    "refRemark",
    "refNickName",
];

/// 用 `keys` 把一个人的各个名字写进 `o`，没有的不写；没有 `person` 时用户名是 `username`。
fn put_names(
    o: &mut Map<String, Value>,
    keys: [&str; 6],
    person: Option<&Person>,
    username: Option<&str>,
) {
    let username = person.map(|p| p.username.as_str()).or(username);
    let alias = person.and_then(|p| p.alias.as_deref());
    let remark = person.and_then(|p| p.remark.as_deref());
    let nick_name = person.and_then(|p| p.nick_name.as_deref());
    let names = [username, username, alias, alias, remark, nick_name];
    for (key, name) in keys.into_iter().zip(names) {
        put(o, key, name);
    }
}

/// 一个人的各个名字和显示名，用户名总是写出；没有 `person` 时是给出的 `username` 和 `display_name`。
fn person_json(person: Option<&Person>, username: &str, display_name: &str) -> Value {
    let mut o = Map::new();
    put_names(&mut o, NAME_KEYS, person, Some(username));
    let display = person.map_or(display_name, |p| p.display_name.as_str());
    o.insert("displayName".into(), json!(display));
    Value::Object(o)
}

/// 有 `value` 时写进 `o`。
fn put(o: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value {
        o.insert(key.into(), json!(v));
    }
}

/// `text` 不为空时是它自己。
fn not_empty(text: &str) -> Option<&str> {
    Some(text).filter(|t| !t.is_empty())
}
