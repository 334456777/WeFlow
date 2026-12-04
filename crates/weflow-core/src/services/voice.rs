//! 语音消息：通过 `wcdb` 门面从媒体数据库中取出 SILK 数据，用内置的 SILK SDK 解码，
//! 封装成 24 kHz 单声道的 WAV，缓存在磁盘上。
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::identity::read_or_absent;
use super::*;
use crate::api::sanitize_file_name;
use crate::chat_msg;
use crate::insight::fill;
use crate::locale::tr;
use crate::message::row::unsigned_token;
use weflow_native::media::VoiceRequest;
use weflow_native::msg::Gaps;

const VOICE_SAMPLE_RATE: i32 = 24000;

/// 语音消息的 `local_type`。
const VOICE: i64 = 34;

/// `wcdb` 门面返回的十六进制或 base64 字符串的字节；为空或解不开时为 `None`。
fn decode_voice_blob(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    weflow_native::hex::decode(trimmed.as_bytes()).or_else(|| {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .ok()
    })
}

/// 16 位 PCM 的 WAV 文件：文件头，后接 `pcm`。
fn create_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    // WAV 文件头里的大小是 32 位的；语音消息远远达不到 4 GiB
    let data_len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&data_len.saturating_add(36).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// 解码后的语音缓存所用的文件名：会话、发送时间（知道时）和消息 ID。会话和消息 ID 由请求给出，
/// 文件名不能用的字符换成 `_`（[`sanitize_file_name`]），文件总在缓存的文件夹里。
fn voice_cache_key(session_id: &str, msg_id: &str, create_time: Option<i64>) -> String {
    let key = match create_time.filter(|t| *t != 0) {
        Some(t) => format!("{session_id}_{t}_{msg_id}"),
        None => format!("{session_id}_{msg_id}"),
    };
    sanitize_file_name(&key, "voice")
}

/// 读语音数据时依次试的用户名：发送者、会话和账号 `my`，去掉空的和重复的。
fn voice_candidates(sender: &str, session_id: &str, my: &str) -> Vec<String> {
    let mut c: Vec<String> = Vec::new();
    for v in [sender, session_id, my] {
        if !v.is_empty() && !c.iter().any(|x| x == v) {
            c.push(v.to_string());
        }
    }
    c
}

/// 消息 `item` 的 `serverId`：整数，或者写成文字的整数（前后可以有空白）；其他写法当作没有，为 0。
fn server_id(item: &Value) -> i64 {
    match item.get("serverId") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// 会话中本地 ID 为 `local_id` 的语音消息：多个消息库可能都有这个本地 ID，先按发送时间、再按语音类型选出一条。
/// 没有，或者有几条而选不出一条时为 `None`。由 `gaps` 决定缺少要用的表或列的消息库怎么办。
///
/// # Errors
///
/// 消息读不出来时返回数据库层的错误。
fn voice_message(
    wcdb: &weflow_native::wcdb::Wcdb,
    session_id: &str,
    local_id: i64,
    create_time: Option<i64>,
    gaps: Gaps,
) -> AppResult<Option<MsgRow>> {
    match chat::message_by_local_id(wcdb, session_id, local_id, create_time, Some(VOICE), gaps) {
        Err(e) if e.code == "native_error" => Err(e),
        found => Ok(found.ok().flatten()),
    }
}

/// `row` 是否是语音消息：查找时只在一个本地 ID 对应多条消息时才优先选语音，找到的那条不一定是。
fn is_voice(row: &MsgRow) -> bool {
    row.local_type & 0xFFFF_FFFF == VOICE
}

/// 为 `total` 条语音中没准备好的 `failed`（缓存的文件名和原因）给出一条警告，同一个原因只写一次。
fn warn_unprepared(failed: &[(&str, AppError)], total: usize) {
    let failures = failed.iter().map(|(key, why)| (*key, why.message.as_str()));
    let causes = ReadFailures::default().read_all_but((), failures);
    if causes.is_empty() {
        return;
    }
    let template = tr(
        "Preparing {count} of {total} voice messages failed: {message}",
        "{total} 条语音中有 {count} 条没有准备好：{message}",
    );
    let vars = [
        ("count", failed.len().to_string()),
        ("total", total.to_string()),
        ("message", causes.join(tr("; ", "；"))),
    ];
    crate::output::warn(&fill(template, &vars));
}

impl ServiceHub {
    /// 解码后的语音存放的目录：缓存目录下的 `Voices`。
    pub fn voice_cache_dir(&self) -> PathBuf {
        self.cache_base().join("Voices")
    }

    /// 媒体数据库中一条语音消息的 SILK 数据。
    ///
    /// 候选的用户名先用不含自己的集合，再用完整的集合。没有这条语音时为 `None`。
    ///
    /// # Errors
    ///
    /// 媒体数据库读不出来时返回数据库层的错误。
    fn voice_silk_from_media_db(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        create_time: i64,
        local_id: i64,
        svr_id: &str,
        candidates: &[String],
    ) -> AppResult<Option<Vec<u8>>> {
        let my = self.my_wxid_cleaned();
        let ct = crate::num::saturating_i32(create_time.max(0));
        let lid = crate::num::saturating_i32(local_id.max(0));
        let svr: i64 = svr_id.parse().unwrap_or(0);
        let mut plans: Vec<Vec<String>> = Vec::new();
        if candidates.is_empty() {
            plans.push(Vec::new());
        } else {
            let strict: Vec<String> = if my.is_empty() {
                candidates.to_vec()
            } else {
                candidates.iter().filter(|c| **c != my).cloned().collect()
            };
            if !strict.is_empty() && strict.len() != candidates.len() {
                plans.push(strict);
            }
            plans.push(candidates.to_vec());
        }
        for plan in plans {
            let hex = read_or_absent(wcdb.voice_data(ct, lid, svr, &plan))?;
            if let Some(bytes) = decode_voice_blob(&hex).filter(|b| !b.is_empty()) {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    fn silk_to_wav(silk: &[u8]) -> AppResult<Vec<u8>> {
        let pcm = weflow_silk::decode(silk, VOICE_SAMPLE_RATE)
            .map_err(|e| AppError::runtime(format!("SILK decode failed: {e}")))?;
        Ok(create_wav(&pcm, VOICE_SAMPLE_RATE as u32, 1))
    }

    /// 语音消息的 WAV 数据，有缓存时取缓存。
    ///
    /// # Errors
    ///
    /// 消息 ID 无效或消息不是语音时返回用法错误；找不到消息的时间或语音数据时返回 `not_found`；
    /// SILK 解码失败时返回运行时错误；账号没有配置好时返回配置错误，数据库打不开或读不出来时返回数据库层的错误。
    pub fn voice_data(
        &self,
        session_id: &str,
        msg_id: &str,
        create_time: Option<i64>,
        server_id: Option<&str>,
        sender: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let local_id = crate::api::js_parse_int(msg_id)
            .ok_or_else(|| AppError::usage("invalid message id"))?;
        let wcdb = self.open_wcdb()?;
        self.voice_data_of(&wcdb, session_id, local_id, create_time, server_id, sender)
    }

    /// 用已经打开的数据库 `wcdb` 读取 [`voice_data`](Self::voice_data)：导出许多条语音时只打开一次数据库，
    /// 而不是每条语音打开一次。
    pub(super) fn voice_data_with(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        session_id: &str,
        msg_id: &str,
        create_time: Option<i64>,
        server_id: Option<&str>,
        sender: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let local_id = crate::api::js_parse_int(msg_id)
            .ok_or_else(|| AppError::usage("invalid message id"))?;
        self.voice_data_of(wcdb, session_id, local_id, create_time, server_id, sender)
    }

    /// 通过 `wcdb` 读取消息 `local_id` 的 [`voice_data`](Self::voice_data)。
    fn voice_data_of(
        &self,
        wcdb: &weflow_native::wcdb::Wcdb,
        session_id: &str,
        local_id: i64,
        create_time: Option<i64>,
        server_id: Option<&str>,
        sender: Option<&str>,
    ) -> AppResult<Vec<u8>> {
        let mut create_time = create_time.filter(|t| *t != 0);
        let mut sender: Option<String> = sender.filter(|s| !s.is_empty()).map(str::to_string);
        let mut server = server_id.and_then(unsigned_token).unwrap_or_default();
        let strong = create_time.is_some_and(|t| t > 0) && !server.is_empty();
        if !strong {
            // 几条消息都有这个本地 ID、选不出一条时，用调用方给的值
            let found = voice_message(wcdb, session_id, local_id, create_time, Gaps::Fail)?;
            if let Some(row) = found {
                // 找到的那条就是要的消息，不论它是什么类型
                if !is_voice(&row) {
                    return Err(AppError::usage("the message is not a voice message"));
                }
                let owner = self.owner();
                let table_name = weflow_native::msg::table_name_for(session_id);
                let m = chat_msg::map_msg_row(row, &table_name, &owner);
                // 找到的就是这条语音：用它的时间、发送者和服务器 ID 替换调用方给的值，它没有的才沿用调用方的
                create_time = Some(m.create_time).filter(|t| *t != 0).or(create_time);
                sender = m.sender_username.filter(|s| !s.is_empty()).or(sender);
                if !m.server_id_raw.is_empty() && m.server_id_raw != "0" {
                    server = m.server_id_raw;
                }
            }
        }
        // 调用方没给时间时，时间取自语音消息；这时仍然没有时间，说明没找到这条消息（#822）
        let create_time =
            create_time.ok_or_else(|| AppError::not_found("message timestamp not found"))?;

        let key = voice_cache_key(session_id, &local_id.to_string(), Some(create_time));
        let cache_file = self.voice_cache_dir().join(format!("{key}.wav"));
        if let Ok(bytes) = std::fs::read(&cache_file) {
            if !bytes.is_empty() {
                return Ok(bytes);
            }
        }
        let candidates = voice_candidates(
            sender.as_deref().unwrap_or(""),
            session_id,
            &self.my_wxid_cleaned(),
        );
        let silk = self
            .voice_silk_from_media_db(wcdb, create_time, local_id, &server, &candidates)?
            .ok_or_else(|| {
                AppError::not_found(
                    "voice data not found\nPlay the voice message in WeChat once first.",
                )
            })?;
        let wav = Self::silk_to_wav(&silk)?;
        if std::fs::create_dir_all(self.voice_cache_dir()).is_ok() {
            let _ = crate::fs_atomic::write_atomically(&cache_file, &wav);
        }
        Ok(wav)
    }

    /// 只从缓存中取消息解码后的语音（`chat voice-cache`），不做解码。
    ///
    /// 先找 [`voice_data`](Self::voice_data) 和 [`voice_preload`](Self::voice_preload) 按消息的发送时间写下的
    /// WAV（时间取 `create_time`，没有时按本地 ID 查语音消息自己的时间），再找不带时间的键下的文件（#1203）。
    ///
    /// # Errors
    ///
    /// 要查语音消息的时间时：账号没有配置好时返回配置错误，数据库打不开或读不出来时返回数据库层的错误。
    pub fn voice_resolve_cache(
        &self,
        session_id: &str,
        msg_id: &str,
        create_time: Option<i64>,
    ) -> AppResult<crate::contract::VoiceCache> {
        let create_time = match create_time.filter(|t| *t > 0) {
            Some(given) => Some(given),
            None => self.voice_time(session_id, msg_id)?,
        };
        let dir = self.voice_cache_dir();
        let cached = create_time
            .map(Some)
            .into_iter()
            .chain([None])
            .map(|t| dir.join(format!("{}.wav", voice_cache_key(session_id, msg_id, t))))
            .find_map(|file| std::fs::read(file).ok().filter(|b| !b.is_empty()));
        Ok(match cached {
            Some(bytes) => {
                use base64::Engine;
                crate::contract::VoiceCache {
                    has_cache: true,
                    data: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
                }
            }
            None => crate::contract::VoiceCache {
                has_cache: false,
                data: None,
            },
        })
    }

    /// 语音消息 `msg_id` 自己的发送时间；`msg_id` 不是消息 ID、账号里没有这条语音或它没有时间时为 `None`。
    ///
    /// # Errors
    ///
    /// 同 [`voice_resolve_cache`](Self::voice_resolve_cache)。
    fn voice_time(&self, session_id: &str, msg_id: &str) -> AppResult<Option<i64>> {
        let Some(local_id) = crate::api::js_parse_int(msg_id) else {
            return Ok(None);
        };
        let wcdb = self.open_wcdb()?;
        let found = voice_message(&wcdb, session_id, local_id, None, Gaps::Skip)?;
        let time = found.filter(is_voice).and_then(|row| row.create_time);
        Ok(time.filter(|t| *t > 0))
    }

    /// 把读到的语音数据 `voice` 解码，写成缓存目录 `dir` 中的 `<key>.wav`；账号里没有这条语音时不写，为 `false`。
    ///
    /// # Errors
    ///
    /// 语音数据没有读出来时返回数据库层的错误，SILK 解码失败或写不进文件时返回运行时错误。
    fn prepare_voice(
        dir: &Path,
        key: &str,
        voice: anyhow::Result<Option<String>>,
    ) -> AppResult<bool> {
        let silk = read_or_absent(voice)?.and_then(|hex| decode_voice_blob(&hex));
        let Some(silk) = silk.filter(|b| !b.is_empty()) else {
            return Ok(false);
        };
        let wav = Self::silk_to_wav(&silk)?;
        std::fs::create_dir_all(dir)
            .and_then(|()| {
                crate::fs_atomic::write_atomically(&dir.join(format!("{key}.wav")), &wav)
            })
            // 写不进的原因说的是目录，不是哪一条语音
            .map_err(|e| AppError::runtime(format!("failed to write {}: {e}", dir.display())))?;
        Ok(true)
    }

    /// 分批解码并缓存一组语音消息，返回缓存中已有和新写入的条数。
    ///
    /// 某条语音读不出来、解码失败或写不进缓存时照样准备其余的，给出警告（#1630）；账号里没有的语音不算失败。
    ///
    /// # Errors
    ///
    /// 账号没有配置好时返回配置错误，数据库打不开时返回数据库层的错误；一条也没准备好、也没有哪一条是账号里没有的时，
    /// 返回其中第一条的错误。
    pub fn voice_preload(
        &self,
        session_id: &str,
        messages: &[Value],
    ) -> AppResult<crate::contract::VoicesPrepared> {
        let session_id = session_id.trim();
        if session_id.is_empty() || messages.is_empty() {
            return Ok(crate::contract::VoicesPrepared { prepared: 0 });
        }
        let wcdb = self.open_wcdb()?;
        let dir = self.voice_cache_dir();
        let my = self.my_wxid_cleaned();
        let mut seen = std::collections::HashSet::new();
        let (mut keys, mut requests) = (Vec::new(), Vec::new());
        for item in messages {
            let n = |k: &str| {
                item.get(k)
                    .map(|v| {
                        v.as_str()
                            .and_then(crate::api::js_parse_int)
                            .or_else(|| v.as_f64().map(crate::num::saturating_i64))
                            .unwrap_or(0)
                    })
                    .unwrap_or(0)
                    .max(0)
            };
            let (local_id, create_time) = (n("localId"), n("createTime"));
            if local_id == 0 || create_time == 0 {
                continue;
            }
            let key = voice_cache_key(session_id, &local_id.to_string(), Some(create_time));
            if !seen.insert(key.clone()) {
                continue;
            }
            if std::fs::metadata(dir.join(format!("{key}.wav"))).is_ok_and(|m| m.len() > 0) {
                continue;
            }
            let sender = item
                .get("senderWxid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            keys.push(key);
            requests.push(VoiceRequest {
                create_time,
                local_id,
                svr_id: server_id(item),
                candidates: voice_candidates(&sender, session_id, &my),
            });
        }
        let mut prepared = seen.len() - keys.len();
        let mut failed: Vec<(&str, AppError)> = Vec::new();
        for (keys, requests) in keys.chunks(48).zip(requests.chunks(48)) {
            let voices = wcdb
                .voice_data_batch(requests)
                .map_err(AppError::from_native)?;
            // 读取层的回答与请求一一对应、顺序相同
            for (key, voice) in keys.iter().zip(voices) {
                match Self::prepare_voice(&dir, key, voice) {
                    Ok(true) => prepared += 1,
                    Ok(false) => {}
                    Err(why) => failed.push((key, why)),
                }
            }
        }
        if !failed.is_empty() && failed.len() == seen.len() {
            return Err(failed.swap_remove(0).1);
        }
        warn_unprepared(&failed, seen.len());
        Ok(crate::contract::VoicesPrepared { prepared })
    }
}

#[cfg(test)]
mod unreadable;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blobs_decode_from_hex_and_base64() {
        assert_eq!(decode_voice_blob("0aFF"), Some(vec![0x0a, 0xff]));
        assert_eq!(decode_voice_blob("  0aff  "), Some(vec![0x0a, 0xff]));
        assert_eq!(
            decode_voice_blob("AQID"),
            Some(vec![1, 2, 3]),
            "odd-length / non-hex falls back to base64"
        );
        assert_eq!(decode_voice_blob(""), None);
        assert_eq!(
            decode_voice_blob("+fAA"),
            Some(vec![0xf9, 0xf0, 0x00]),
            "a sign is a base64 character, not a hex digit"
        );
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意字节写成的十六进制（大写小写都一样）读回的就是它；写成的 base64 中有不是十六进制数字的字符时也读回它。
        #[test]
        fn any_voice_blob_reads_back(
            bytes in proptest::collection::vec(proptest::num::u8::ANY, 1..32),
        ) {
            use base64::Engine;
            let hex = weflow_native::db::hex(&bytes);
            proptest::prop_assert_eq!(decode_voice_blob(&hex), Some(bytes.clone()));
            proptest::prop_assert_eq!(decode_voice_blob(&hex.to_uppercase()), Some(bytes.clone()));
            let base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            if !base64.bytes().all(|b| b.is_ascii_hexdigit()) {
                proptest::prop_assert_eq!(decode_voice_blob(&base64), Some(bytes), "{}", base64);
            }
        }
    }

    #[test]
    fn wav_header_matches_the_desktop_layout() {
        let wav = create_wav(&[1, 2, 3, 4], 24000, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 40);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 48000);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(&wav[44..], &[1, 2, 3, 4]);
        assert_eq!(wav.len(), 48);
    }

    #[test]
    fn cache_keys_include_the_timestamp_when_known() {
        assert_eq!(
            voice_cache_key("wxid_bob", "7", Some(1700000000)),
            "wxid_bob_1700000000_7"
        );
        assert_eq!(voice_cache_key("wxid_bob", "7", None), "wxid_bob_7");
        assert_eq!(voice_cache_key("wxid_bob", "7", Some(0)), "wxid_bob_7");
        assert_eq!(
            voice_cache_key("12345@chatroom", "7", Some(1)),
            "12345@chatroom_1_7"
        );
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 会话和消息 ID 由请求给出：不论是什么，缓存的文件都是语音文件夹的直接下级（#1661）。
        #[test]
        fn any_cached_voice_is_a_file_of_the_folder(
            session in r"([.][.]|[a-b./\\: ]){0,8}|.{0,8}",
            id in r"([.][.]|[0-9./\\:]){0,8}",
            time in proptest::option::of(0i64..3),
        ) {
            let name = format!("{}.wav", voice_cache_key(&session, &id, time));
            proptest::prop_assert!(weflow_native::db::is_plain_name(&name), "{}", name);
        }
    }
}
