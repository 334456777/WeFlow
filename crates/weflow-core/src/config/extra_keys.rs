//! 档案的字段以外 WeFlow 读取的键（#1042、#1149），保存在档案的 `extra` 中：
//! AI 见解、消息推送、统计、原图自动下载和进度条的设置。
//!
//! 每个键只接受一种值。[`Kind::settle`] 拒绝其他种类的值，并把接受的值换成读取方查找的形式：开关为 JSON 布尔值，
//! 计数为整数，模式为小写的名称。开关、计数、数字和模式的范围、名称和默认值见 [`super::keys`] 中它们的定义。

use serde_json::{Number, Value};

use super::keys::{self, Choice, Count};
use super::{as_bool, as_seconds, as_string};
use crate::error::{AppError, AppResult};

/// 一个键接受的值，以及保存的形式。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// `true` 或 `false`，或者 [`as_bool`] 接受的同义的词；保存为 JSON 布尔值。
    Switch,
    /// 秒数，0 或更大的整数（[`as_seconds`]）。
    Seconds,
    /// 计数范围内的整数。
    Count(Count),
    /// 数字范围内的数，可以是小数或整数。
    Number(keys::Number),
    /// 模式的名称之一，不分大小写；保存为小写。
    Choice(Choice),
    /// 会话 ID 组成的 JSON 数组。
    Ids,
    /// 以会话 ID 为键的 JSON 对象。
    ById,
    /// 文字，按输入原样保存。
    Text,
}

/// 各个键及其接受的值，按 `config set --help` 列出的顺序。
pub(super) const KEYS: &[(&str, Kind)] = &[
    ("auto_download_whitelist", Kind::Ids),
    (keys::NO_PROGRESS.name, Kind::Switch),
    ("progress_delay_seconds", Kind::Seconds),
    (
        keys::AI_INSIGHT_FILTER_MODE.name,
        Kind::Choice(keys::AI_INSIGHT_FILTER_MODE),
    ),
    ("ai_insight_filter_list", Kind::Ids),
    (
        keys::AI_INSIGHT_SILENCE_DAYS.name,
        Kind::Count(keys::AI_INSIGHT_SILENCE_DAYS),
    ),
    (
        keys::AI_INSIGHT_SCAN_INTERVAL_HOURS.name,
        Kind::Number(keys::AI_INSIGHT_SCAN_INTERVAL_HOURS),
    ),
    (
        keys::AI_INSIGHT_COOLDOWN_MINUTES.name,
        Kind::Count(keys::AI_INSIGHT_COOLDOWN_MINUTES),
    ),
    (keys::AI_INSIGHT_NOTIFICATION_ENABLED.name, Kind::Switch),
    (keys::AI_INSIGHT_ALLOW_CONTEXT.name, Kind::Switch),
    (
        keys::AI_INSIGHT_CONTEXT_COUNT.name,
        Kind::Count(keys::AI_INSIGHT_CONTEXT_COUNT),
    ),
    (keys::AI_INSIGHT_ALLOW_MOMENTS_CONTEXT.name, Kind::Switch),
    ("ai_insight_moments_bindings", Kind::ById),
    (
        keys::AI_INSIGHT_MOMENTS_CONTEXT_COUNT.name,
        Kind::Count(keys::AI_INSIGHT_MOMENTS_CONTEXT_COUNT),
    ),
    (keys::AI_INSIGHT_ALLOW_SOCIAL_CONTEXT.name, Kind::Switch),
    ("ai_insight_weibo_bindings", Kind::ById),
    ("ai_insight_weibo_cookie", Kind::Text),
    (
        keys::AI_INSIGHT_SOCIAL_CONTEXT_COUNT.name,
        Kind::Count(keys::AI_INSIGHT_SOCIAL_CONTEXT_COUNT),
    ),
    ("ai_insight_system_prompt", Kind::Text),
    (keys::AI_INSIGHT_TELEGRAM_ENABLED.name, Kind::Switch),
    ("ai_insight_telegram_token", Kind::Text),
    ("ai_insight_telegram_chat_ids", Kind::Text),
    (keys::AI_FOOTPRINT_ENABLED.name, Kind::Switch),
    ("ai_footprint_system_prompt", Kind::Text),
    (
        keys::MESSAGE_PUSH_FILTER_MODE.name,
        Kind::Choice(keys::MESSAGE_PUSH_FILTER_MODE),
    ),
    ("message_push_filter_list", Kind::Ids),
    ("analytics_excluded_usernames", Kind::Ids),
];

/// `key` 接受的值；不是 [`KEYS`] 中的键时为 `None`。
pub(super) fn kind_of(key: &str) -> Option<Kind> {
    KEYS.iter().find(|(k, _)| *k == key).map(|(_, kind)| *kind)
}

/// `key` 是否为 [`KEYS`] 中的键。
pub(super) fn is_extra_key(key: &str) -> bool {
    kind_of(key).is_some()
}

/// `key` 是否为 [`KEYS`] 中保存文字的键：命令行给出的值按原样保存，不按 JSON 解析。
pub(super) fn holds_text(key: &str) -> bool {
    kind_of(key) == Some(Kind::Text)
}

impl Kind {
    /// 把 `value` 换成 `key` 保存的形式。
    ///
    /// # Errors
    /// `value` 不是这种值时返回用法错误，写明 `key` 和它接受的值。
    pub(super) fn settle(self, value: Value, key: &str) -> AppResult<Value> {
        match self {
            Self::Switch => as_bool(value, key).map(Value::Bool),
            Self::Seconds => as_seconds(value, key).map(Value::from),
            Self::Count(count) => as_count(&value, key, count.min, count.max).map(Value::from),
            Self::Number(number) => as_number(value, key, number.least, number.most),
            Self::Choice(choice) => as_choice(&value, key, &choice),
            Self::Ids => as_ids(value, key),
            Self::ById => as_by_id(value, key),
            Self::Text => as_string(value).map(Value::String),
        }
    }
}

/// 报错中显示的 `value`：文字不带引号。
fn shown(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `min` 到 `max` 之间的整数：JSON 整数，或者含一个整数的文字；其他值返回用法错误。
pub(super) fn as_count(value: &Value, key: &str, min: i64, max: i64) -> AppResult<i64> {
    let n = match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    n.filter(|n| (min..=max).contains(n)).ok_or_else(|| {
        let text = shown(value);
        AppError::usage(format!(
            "invalid value '{text}' for {key}; use a whole number from {min} to {max}"
        ))
    })
}

/// `least` 到 `most` 之间的数：JSON 数字原样保存，含一个数的文字换成数字；其他值返回用法错误。
pub(super) fn as_number(value: Value, key: &str, least: f64, most: f64) -> AppResult<Value> {
    let number = match &value {
        Value::Number(n) => Some(n.clone()),
        Value::String(s) => s.trim().parse::<f64>().ok().and_then(Number::from_f64),
        _ => None,
    };
    number
        .filter(|n| n.as_f64().is_some_and(|f| (least..=most).contains(&f)))
        .map(Value::Number)
        .ok_or_else(|| {
            let text = shown(&value);
            AppError::usage(format!(
                "invalid value '{text}' for {key}; use a number from {least} to {most}"
            ))
        })
}

/// `choice` 的名称之一，不分大小写，换成 `choice` 中的写法。
fn as_choice(value: &Value, key: &str, choice: &Choice) -> AppResult<Value> {
    let text = shown(value);
    if let Some(name) = choice.find(&text) {
        return Ok(Value::String(name.to_string()));
    }
    Err(AppError::usage(format!(
        "invalid value '{text}' for {key}; use {}",
        either(choice.names)
    )))
}

/// 把 `names` 写成英文句子中的列举：`a, b or c`。
fn either(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// `value` 本身或者文字中的 JSON，是 `fits` 接受的类型时返回它；网页把列表写成文字发来时，保存的因此仍是列表。
fn as_json(value: Value, fits: impl Fn(&Value) -> bool) -> Option<Value> {
    let value = match value {
        Value::String(text) => serde_json::from_str(&text).ok()?,
        other => other,
    };
    fits(&value).then_some(value)
}

/// 会话 ID 组成的 JSON 数组（[`as_json`]）；其他值返回用法错误。
fn as_ids(value: Value, key: &str) -> AppResult<Value> {
    as_json(value, |v| {
        v.as_array()
            .is_some_and(|ids| ids.iter().all(Value::is_string))
    })
    .ok_or_else(|| {
        AppError::usage(format!(
            "invalid value for {key}; use a JSON array of conversation ids, such as [\"wxid_a\",\"123@chatroom\"]"
        ))
    })
}

/// 以会话 ID 为键的 JSON 对象（[`as_json`]）；其他值返回用法错误。
fn as_by_id(value: Value, key: &str) -> AppResult<Value> {
    as_json(value, Value::is_object).ok_or_else(|| {
        AppError::usage(format!(
            "invalid value for {key}; use a JSON object keyed by conversation id"
        ))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::ConfigStore;

    /// 这些开关接受 `config set` 对其他开关接受的词，并保存为 JSON 布尔值，因为读取方与布尔值比较：
    /// 保存为文字的 `yes` 会被读成关闭（#1149）。
    #[test]
    fn a_switch_is_kept_as_a_boolean() {
        let mut store = ConfigStore::default();
        for key in [
            "ai_insight_allow_context",
            "ai_insight_notification_enabled",
            "ai_footprint_enabled",
        ] {
            for (typed, on) in [("yes", true), ("1", true), ("TRUE", true), ("on", true)]
                .into_iter()
                .chain([("no", false), ("0", false), ("off", false)])
            {
                store.set_key_from_text(None, key, typed).unwrap();
                assert_eq!(store.get_key(None, key), json!(on), "{key}={typed}");
            }
            let err = store.set_key_from_text(None, key, "maybe").unwrap_err();
            assert_eq!(err.code, "invalid_arguments");
            assert!(err.message.contains(key), "{}", err.message);
        }
    }

    /// 计数和数字超出范围时被拒绝，并保存为数字：静默天数为 `-5` 时每个会话都算静默，
    /// `abc` 则会不声不响地按默认值处理（#1149）。
    #[test]
    fn a_number_out_of_its_range_is_refused() {
        let mut store = ConfigStore::default();
        for (key, typed, kept) in [
            ("ai_insight_silence_days", "7", json!(7)),
            ("ai_insight_silence_days", "\"7\"", json!(7)),
            ("ai_insight_cooldown_minutes", "0", json!(0)),
            ("ai_insight_context_count", "80", json!(80)),
            ("ai_insight_moments_context_count", "20", json!(20)),
            ("ai_insight_scan_interval_hours", "0.5", json!(0.5)),
            ("ai_insight_scan_interval_hours", "4", json!(4)),
            ("ai_insight_scan_interval_hours", "\"2.5\"", json!(2.5)),
        ] {
            store.set_key_from_text(None, key, typed).unwrap();
            assert_eq!(store.get_key(None, key), kept, "{key}={typed}");
        }
        for (key, bad) in [
            ("ai_insight_silence_days", "-5"),
            ("ai_insight_silence_days", "0"),
            ("ai_insight_silence_days", "abc"),
            ("ai_insight_silence_days", "1.5"),
            ("ai_insight_cooldown_minutes", "-1"),
            ("ai_insight_context_count", "0"),
            ("ai_insight_moments_context_count", "21"),
            ("ai_insight_social_context_count", "6"),
            ("ai_insight_scan_interval_hours", "-1"),
            ("ai_insight_scan_interval_hours", "0"),
            ("ai_insight_scan_interval_hours", "NaN"),
            ("ai_insight_scan_interval_hours", "[1]"),
        ] {
            let err = store.set_key_from_text(None, key, bad).unwrap_err();
            assert_eq!(err.code, "invalid_arguments", "{key}={bad}");
            assert!(
                err.message.contains(key) && err.message.contains(" from "),
                "{key}={bad}: {}",
                err.message
            );
        }
        // 原来的值保留
        assert_eq!(store.get_key(None, "ai_insight_silence_days"), json!(7));
    }

    /// 模式接受不分大小写的名称，保存为小写，因为读取方与小写的名称比较；
    /// 其他名称被拒绝，不当作默认值（#1149）。
    #[test]
    fn a_mode_takes_only_its_names() {
        let mut store = ConfigStore::default();
        store
            .set_key_from_text(None, "ai_insight_filter_mode", "Blacklist")
            .unwrap();
        assert_eq!(
            store.get_key(None, "ai_insight_filter_mode"),
            json!("blacklist")
        );
        store
            .set_key_from_text(None, "message_push_filter_mode", " ALL ")
            .unwrap();
        assert_eq!(
            store.get_key(None, "message_push_filter_mode"),
            json!("all")
        );
        let err = store
            .set_key_from_text(None, "ai_insight_filter_mode", "BLACKLISTX")
            .unwrap_err();
        assert!(
            err.message.ends_with("use whitelist or blacklist"),
            "{}",
            err.message
        );
        let err = store
            .set_key_from_text(None, "message_push_filter_mode", "some")
            .unwrap_err();
        assert!(
            err.message.ends_with("use all, whitelist or blacklist"),
            "{}",
            err.message
        );
        assert!(store
            .set_key_from_text(None, "ai_insight_filter_mode", "all")
            .is_err());
    }

    /// 列表和绑定接受 JSON，可以是 JSON 值，也可以是它的文字；其他值被拒绝，不当作空列表（#1149）。
    #[test]
    fn a_list_takes_a_json_array_of_ids() {
        let mut store = ConfigStore::default();
        for key in [
            "ai_insight_filter_list",
            "message_push_filter_list",
            "analytics_excluded_usernames",
            "auto_download_whitelist",
        ] {
            store
                .set_key_from_text(None, key, r#"["wxid_a","1@chatroom"]"#)
                .unwrap();
            assert_eq!(store.get_key(None, key), json!(["wxid_a", "1@chatroom"]));
            store.set_key(None, key, json!("[\"wxid_b\"]")).unwrap();
            assert_eq!(store.get_key(None, key), json!(["wxid_b"]));
            store.set_key_from_text(None, key, "[]").unwrap();
            for bad in ["wxid_a", "[1]", "{}", "5"] {
                let err = store.set_key_from_text(None, key, bad).unwrap_err();
                assert!(
                    err.message.contains(key) && err.message.contains("JSON array"),
                    "{key}={bad}: {}",
                    err.message
                );
            }
        }
        store
            .set_key_from_text(
                None,
                "ai_insight_moments_bindings",
                r#"{"wxid_a":{"enabled":true}}"#,
            )
            .unwrap();
        assert_eq!(
            store.get_key(None, "ai_insight_moments_bindings"),
            json!({"wxid_a": {"enabled": true}})
        );
        let err = store
            .set_key_from_text(None, "ai_insight_weibo_bindings", "[]")
            .unwrap_err();
        assert!(err.message.contains("JSON object"), "{}", err.message);
    }

    /// 提示词、令牌、Cookie 和聊天 ID 是文字，按输入原样保存：Telegram 群组的聊天 ID 是负数。
    #[test]
    fn a_text_is_kept_as_typed() {
        let mut store = ConfigStore::default();
        for (key, typed) in [
            ("ai_insight_telegram_chat_ids", "-1001234567890"),
            ("ai_insight_telegram_token", "123456:abc"),
            ("ai_insight_system_prompt", "true"),
            ("ai_footprint_system_prompt", "[\"x\"]"),
        ] {
            store.set_key_from_text(None, key, typed).unwrap();
            assert_eq!(store.get_key(None, key), json!(typed), "{key}");
        }
        assert!(store
            .set_key(None, "ai_insight_weibo_cookie", json!(["x"]))
            .is_err());
    }

    /// `set_key` 开始检查这些键之前写的文件，读取时值换成 `set_key` 保存的形式；
    /// 不符合取值的值原样保留，留给文件的所有者查看。
    #[test]
    fn the_values_of_an_old_file_are_read_as_set_keeps_them() {
        let dir = weflow_native::fixture::TestDir::new("weflow-config-extra-keys");
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            json!({
                "current_profile": "a",
                "profiles": { "a": { "extra": {
                    "ai_insight_allow_context": "yes",
                    "ai_insight_notification_enabled": 0,
                    "ai_insight_context_count": "30",
                    "ai_insight_filter_mode": "BlackList",
                    "message_push_filter_mode": "Whitelist",
                    "message_push_filter_list": "[\"wxid_a\"]",
                    "ai_insight_telegram_chat_ids": -100,
                    "ai_insight_silence_days": -5,
                    "aiInsightCooldownMinutes": 30,
                    "my_own": "yes"
                } } }
            })
            .to_string(),
        )
        .unwrap();
        let store = ConfigStore::load(&path).unwrap();
        for (key, read) in [
            ("ai_insight_allow_context", json!(true)),
            ("ai_insight_notification_enabled", json!(false)),
            ("ai_insight_context_count", json!(30)),
            ("ai_insight_filter_mode", json!("blacklist")),
            ("message_push_filter_mode", json!("whitelist")),
            ("message_push_filter_list", json!(["wxid_a"])),
            ("ai_insight_telegram_chat_ids", json!("-100")),
            ("ai_insight_silence_days", json!(-5)),
            ("ai_insight_cooldown_minutes", json!(30)),
            ("my_own", json!("yes")),
        ] {
            assert_eq!(store.get_key(None, key), read, "{key}");
        }
    }

    /// 每个键都是蛇形写法，只列出一次，并且都不是档案的字段。
    #[test]
    fn every_key_is_listed_once() {
        for (i, (key, _)) in KEYS.iter().enumerate() {
            assert!(
                key.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{key}"
            );
            assert!(!KEYS[..i].iter().any(|(k, _)| k == key), "{key}");
            assert!(!super::super::is_profile_key(key), "{key}");
        }
    }
}
