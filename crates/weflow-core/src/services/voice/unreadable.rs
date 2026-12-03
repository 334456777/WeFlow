//! 读不出语音时的预先解码和语音缓存（#1630）：能准备的照样准备，读不出来的不当作没有；账号没有这些数据时不警告。

use serde_json::json;
use weflow_native::fixture::{Fixture, MsgSpec, TestDir, VoiceSpec, T0};

use super::*;
use crate::config::{AppContext, ConfigStore};
use crate::output::captured;

const ME: &str = "wxid_me_ab12";
const BOB: &str = "wxid_bob";
const MEDIA: &str = "message/media_0.db";
const MESSAGES: &str = "message/message_0.db";

/// 合成账号和连到它的服务，与 Bob 的聊天里的语音是 `messages`。
struct World {
    hub: ServiceHub,
    fixture: Fixture,
    _root: TestDir,
}

impl World {
    fn new(tag: &str, messages: Vec<MsgSpec>) -> Self {
        let root = TestDir::new(&format!("weflow-voice-unreadable-{tag}"));
        let fixture = Fixture::new(&root.path().join("data"), ME);
        fixture.session_db(&[]);
        fixture.message_shard(0, &[(BOB, messages)]);
        let ctx = AppContext {
            home_dir: root.path().join("home"),
            config_path: root.path().join("home/config.json"),
            version: "test".into(),
        };
        std::fs::create_dir_all(&ctx.home_dir).unwrap();
        let mut config = ConfigStore::default();
        let profile = config.profiles.get_mut("default").unwrap();
        profile.db_path = Some(fixture.account_dir.to_string_lossy().to_string());
        profile.decrypt_key = Some(fixture.key_hex());
        profile.wxid = Some(ME.into());
        captured::start();
        Self {
            hub: ServiceHub::new(ctx, config),
            fixture,
            _root: root,
        }
    }

    /// 预先准备本地 ID 为 `ids` 的语音。
    fn prepare(&self, ids: &[i64]) -> AppResult<usize> {
        let messages: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "localId": id, "createTime": T0 + id, "serverId": 1000 + id }))
            .collect();
        Ok(self.hub.voice_preload(BOB, &messages)?.prepared)
    }

    /// 消息 `id` 的语音缓存，没给出时间。
    fn cached(&self, id: &str) -> AppResult<bool> {
        Ok(self.hub.voice_resolve_cache(BOB, id, None)?.has_cache)
    }

    /// 在语音缓存中写入文件 `name`。
    fn cache(&self, name: &str) {
        let dir = self.hub.voice_cache_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), b"cached").unwrap();
    }
}

/// Bob 的语音 `id` 的数据。
fn voice(id: i64, data: Vec<u8>) -> VoiceSpec<'static> {
    VoiceSpec {
        chat: BOB,
        create_time: T0 + id,
        local_id: id,
        svr_id: 1000 + id,
        data,
        index: "0",
    }
}

/// 能解码的语音数据。
fn tone() -> Vec<u8> {
    weflow_silk::testenc::encode_tone(24000)
}

/// Bob 的语音消息 `id`。
fn message(id: i64) -> MsgSpec {
    MsgSpec::text(id, BOB, T0 + id, "<msg><voicemsg/></msg>").of_type(34)
}

/// 一批里读不出来的不影响能读的，照样准备；读不出来的给出一条警告，写明条数，同一个原因只写一次。
#[test]
fn voices_that_cannot_be_read_are_warned_of_and_the_others_prepared() {
    let world = World::new("some", vec![]);
    let voices = |ids: [i64; 2]| ids.map(|id| voice(id, tone()));
    world.fixture.media_db(0, &voices([1, 2]));
    world.fixture.media_db(1, &voices([3, 4]));
    world.fixture.damage("message/media_1.db", |page| page > 1);
    assert_eq!(world.prepare(&[3, 1, 4, 2]).unwrap(), 2);
    let warnings = captured::take();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("Preparing 2 of 4 voice messages failed: ")
            && warnings[0].matches("HMAC check failed").count() == 1,
        "{warnings:?}"
    );
    let dir = world.hub.voice_cache_dir();
    for (id, there) in [(1, true), (2, true), (3, false), (4, false)] {
        let file = dir.join(format!("{BOB}_{}_{id}.wav", T0 + id));
        assert_eq!(file.exists(), there, "{id}");
    }
}

/// 全部读不出来时是错误，不另外警告；有的已经在缓存中时照样计入它们，给出警告。
#[test]
fn voices_none_of_which_can_be_read_are_an_error() {
    let world = World::new("all", vec![]);
    world
        .fixture
        .media_db(0, &[voice(1, tone()), voice(2, tone())]);
    let whole = world.fixture.damage(MEDIA, |page| page > 1);
    let why = world.prepare(&[1, 2]).unwrap_err();
    assert_eq!(why.code, "native_error", "{why}");
    assert!(
        why.message
            .contains("media_0.db is damaged or incomplete: HMAC check failed"),
        "{why}"
    );
    assert!(captured::take().is_empty());

    world.cache(&format!("{BOB}_{}_5.wav", T0 + 5));
    assert_eq!(world.prepare(&[1, 5]).unwrap(), 1);
    let warnings = captured::take();
    assert!(
        warnings.len() == 1 && warnings[0].starts_with("Preparing 1 of 2 voice messages failed: "),
        "{warnings:?}"
    );

    world.fixture.overwrite(MEDIA, &whole);
    assert_eq!(world.prepare(&[1, 2]).unwrap(), 2);
    assert!(captured::take().is_empty());
}

/// 解码不了的语音和写不进缓存的语音也不当作没有，账号里没有的语音不算失败。
#[test]
fn voices_that_cannot_be_decoded_or_saved_are_warned_of() {
    let world = World::new("decode", vec![]);
    world
        .fixture
        .media_db(0, &[voice(1, tone()), voice(2, b"not silk".to_vec())]);
    assert_eq!(world.prepare(&[1, 2, 9]).unwrap(), 1);
    let warnings = captured::take();
    assert!(
        warnings.len() == 1
            && warnings[0].starts_with("Preparing 1 of 3 voice messages failed: SILK decode"),
        "{warnings:?}"
    );

    let dir = world.hub.voice_cache_dir();
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(&dir, b"a file").unwrap();
    let why = world.prepare(&[1]).unwrap_err();
    assert_eq!(why.code, "runtime_error", "{why}");
    assert!(why.message.contains("failed to write"), "{why}");
}

/// 账号没有媒体库、没有语音的表或列时按没有语音处理，不警告；后面的媒体库里有的照样准备（#1640）。
#[test]
fn an_account_without_voices_has_none_to_prepare() {
    let world = World::new("absent", vec![]);
    assert_eq!(world.prepare(&[1]).unwrap(), 0);
    for sql in [
        "create table Other(x);",
        "create table Name2Id(user_name text primary key);
         insert into Name2Id values ('wxid_bob');
         create table VoiceInfo(chat_name_id integer, local_id integer);",
    ] {
        world.fixture.db_from(MEDIA, sql);
        assert_eq!(world.prepare(&[1]).unwrap(), 0, "{sql}");
    }
    world.fixture.media_db(1, &[voice(1, tone())]);
    assert_eq!(world.prepare(&[1]).unwrap(), 1);
    assert!(captured::take().is_empty());
}

/// 没给时间的语音要查消息自己的时间：消息读不出来时是错误，不回答成没有缓存；给了时间就不查。
#[test]
fn a_cached_voice_whose_message_cannot_be_read_is_an_error() {
    let world = World::new("cache", vec![message(1)]);
    world.cache(&format!("{BOB}_{}_1.wav", T0 + 1));
    assert!(world.cached("1").unwrap());
    world.fixture.damage(MESSAGES, |page| page > 1);
    let why = world.cached("1").unwrap_err();
    assert_eq!(why.code, "native_error", "{why}");
    let given = world.hub.voice_resolve_cache(BOB, "1", Some(T0 + 1));
    assert!(given.unwrap().has_cache);
    // 不是消息 ID 的没有消息可查
    assert!(!world.cached("x").unwrap());
}

/// 账号没有这个会话的消息、消息表缺列，以及几条语音都有这个本地 ID 时，仍按不带时间的文件名找。
#[test]
fn a_voice_without_a_known_time_is_looked_up_without_one() {
    let world = World::new("cache-absent", vec![message(1)]);
    world.cache(&format!("{BOB}_7.wav"));
    assert!(world.cached("7").unwrap());
    world.fixture.message_shard(1, &[(BOB, vec![message(7)])]);
    let again = MsgSpec::text(7, BOB, T0 + 90, "<msg><voicemsg/></msg>").of_type(34);
    world.fixture.message_shard(0, &[(BOB, vec![again])]);
    assert!(world.cached("7").unwrap());
    std::fs::remove_file(world.fixture.db_storage().join("message/message_1.db")).unwrap();
    world
        .fixture
        .message_shard_lacking(0, &[(BOB, vec![message(7)])], &["status"]);
    assert!(world.cached("7").unwrap());
    assert!(captured::take().is_empty());
}
