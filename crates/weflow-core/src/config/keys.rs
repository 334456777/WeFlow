//! 配置文件中取开关、有范围的数字或几个名称之一的键，每个键只在这里定义一次（#1265）：
//! 接受什么值，没有设置时读成什么。
//!
//! `config set` 按这里的定义检查值；读取方（见解、消息推送、`serve`、进度条）通过 [`Setting::read`] 读取，
//! 值不符合该键的取值时（如手改过的文件中的值）得到默认值。读取方因此不自己保存默认值或范围。

use std::net::IpAddr;

use serde_json::Value;

use super::extra_keys::{as_count, as_number};
use crate::model_api::ModelApiFormat;

/// 读成自身类型的值的键。
pub trait Setting {
    /// 读成的类型。
    type Value;

    /// 键名，即 `config set` 接受的写法。
    fn name(&self) -> &'static str;

    /// 按这个键的读法读取它在配置文件中的值 `value`：`config set` 保存的值；
    /// 没有设置或值不符合该键的取值时为默认值。
    fn read(&self, value: &Value) -> Self::Value;
}

/// 开关，`true` 或 `false`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    /// 键名。
    pub name: &'static str,
    /// 没有设置时读成的值。
    pub default: bool,
}

impl Setting for Switch {
    type Value = bool;

    fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self, value: &Value) -> bool {
        super::as_bool(value.clone(), self.name).unwrap_or(self.default)
    }
}

/// `min` 到 `max` 之间的整数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    /// 键名。
    pub name: &'static str,
    /// 接受的最小值。
    pub min: i64,
    /// 接受的最大值。
    pub max: i64,
    /// 没有设置时读成的值。
    pub default: i64,
}

impl Setting for Count {
    type Value = i64;

    fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self, value: &Value) -> i64 {
        as_count(value, self.name, self.min, self.max).unwrap_or(self.default)
    }
}

/// 配置没有给出默认值的 `min` 到 `max` 之间的整数：没有设置时的含义由读取方决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// 键名。
    pub name: &'static str,
    /// 接受的最小值。
    pub min: i64,
    /// 接受的最大值。
    pub max: i64,
}

/// `least` 到 `most` 之间的数，可以是小数或整数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Number {
    /// 键名。
    pub name: &'static str,
    /// 接受的最小值。
    pub least: f64,
    /// 接受的最大值。
    pub most: f64,
    /// 没有设置时读成的值。
    pub default: f64,
}

impl Setting for Number {
    type Value = f64;

    fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self, value: &Value) -> f64 {
        as_number(value.clone(), self.name, self.least, self.most)
            .ok()
            .and_then(|n| n.as_f64())
            .unwrap_or(self.default)
    }
}

/// 几个名称之一，输入时不分大小写，保存为小写。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    /// 键名。
    pub name: &'static str,
    /// 接受的名称。
    pub names: &'static [&'static str],
    /// 没有设置时读成的值，是 [`Self::names`] 之一。
    pub default: &'static str,
}

impl Choice {
    /// `typed` 去掉首尾空白后不分大小写对应的名称；都不是时为 `None`。
    pub(super) fn find(&self, typed: &str) -> Option<&'static str> {
        let typed = typed.trim().to_ascii_lowercase();
        self.names.iter().copied().find(|name| *name == typed)
    }
}

impl Setting for Choice {
    type Value = &'static str;

    fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self, value: &Value) -> &'static str {
        value
            .as_str()
            .and_then(|typed| self.find(typed))
            .unwrap_or(self.default)
    }
}

/// 模型 API 的接口格式，[`ModelApiFormat::NAMES`] 之一。
///
/// 档案把它保存为文字，手改过的配置文件因此仍能读取。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiFormat {
    /// 键名。
    pub name: &'static str,
}

impl Setting for ApiFormat {
    type Value = ModelApiFormat;

    fn name(&self) -> &'static str {
        self.name
    }

    fn read(&self, value: &Value) -> ModelApiFormat {
        value
            .as_str()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or_default()
    }
}

/// `serve_host` 和 `serve --host` 接受的监听地址（#1265）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenHost<'a> {
    /// IP 地址。
    Ip(IpAddr),
    /// 主机名，`serve` 启动时解析。
    Name(&'a str),
}

/// 把 `host` 读成监听地址：IPv4 地址、带或不带方括号的 IPv6 地址（`::1`、`[::1]`），或者主机名；首尾的空白不算。
///
/// # Errors
/// 两者都不是（为空，或含 `[`、`]`、`/`）时返回原因，用在报错中地址的后面。
pub fn listen_host(host: &str) -> Result<ListenHost<'_>, &'static str> {
    let host = host.trim();
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(ListenHost::Ip(ip));
    }
    if bare.is_empty() || bare.contains(['[', ']', '/']) {
        return Err("not an IP address or a host name");
    }
    Ok(ListenHost::Name(bare))
}

/// `no_progress`：是否不显示自动进度条。
pub const NO_PROGRESS: Switch = Switch {
    name: "no_progress",
    default: false,
};

/// `image_xor_key`：图片 XOR 密钥。
pub const IMAGE_XOR_KEY: Bounds = Bounds {
    name: "image_xor_key",
    min: 0,
    max: 255,
};

/// `ai_model_api_format`：模型 API 的接口格式；不是另一种格式的名称时为 `openai`。
pub const AI_MODEL_API_FORMAT: ApiFormat = ApiFormat {
    name: "ai_model_api_format",
};

/// `ai_model_api_max_tokens`：单次回复的 token 上限，最大 2,000,000，远超模型实际回复的长度。
/// 默认值给简短的回复和模型可能先做的推理都留出余量，推理也计入同一个上限。
pub const AI_MODEL_API_MAX_TOKENS: Count = Count {
    name: "ai_model_api_max_tokens",
    min: 1,
    max: 2_000_000,
    default: 4096,
};

/// `ai_insight_enabled`：是否开启 AI 见解。
pub const AI_INSIGHT_ENABLED: Switch = Switch {
    name: "ai_insight_enabled",
    default: false,
};

/// `ai_insight_filter_mode`：见解只处理名单中的会话（`whitelist`），或者排除名单中的会话（`blacklist`）。
pub const AI_INSIGHT_FILTER_MODE: Choice = Choice {
    name: "ai_insight_filter_mode",
    names: &["whitelist", "blacklist"],
    default: "whitelist",
};

/// `ai_insight_silence_days`：会话多少天没有消息后算作静默。
pub const AI_INSIGHT_SILENCE_DAYS: Count = Count {
    name: "ai_insight_silence_days",
    min: 1,
    max: 365,
    default: 3,
};

/// `ai_insight_scan_interval_hours`：两次静默扫描之间相隔的小时数。
pub const AI_INSIGHT_SCAN_INTERVAL_HOURS: Number = Number {
    name: "ai_insight_scan_interval_hours",
    least: 0.1,
    most: 168.0,
    default: 4.0,
};

/// `ai_insight_cooldown_minutes`：活动触发的冷却时间（分钟），即同一个会话的新消息隔多久才再次询问模型；
/// 0 表示不冷却。
pub const AI_INSIGHT_COOLDOWN_MINUTES: Count = Count {
    name: "ai_insight_cooldown_minutes",
    min: 0,
    max: 10_080,
    default: 120,
};

/// `ai_insight_notification_enabled`：`serve --insight` 是否输出它写下的见解。
pub const AI_INSIGHT_NOTIFICATION_ENABLED: Switch = Switch {
    name: "ai_insight_notification_enabled",
    default: true,
};

/// `ai_insight_allow_context`：是否把最近的聊天内容随问题发给模型。
pub const AI_INSIGHT_ALLOW_CONTEXT: Switch = Switch {
    name: "ai_insight_allow_context",
    default: false,
};

/// `ai_insight_context_count`：随问题发送多少条最近的聊天内容。
pub const AI_INSIGHT_CONTEXT_COUNT: Count = Count {
    name: "ai_insight_context_count",
    min: 1,
    max: 1000,
    default: 40,
};

/// `ai_insight_allow_moments_context`：是否把绑定的会话的朋友圈发给模型。
pub const AI_INSIGHT_ALLOW_MOMENTS_CONTEXT: Switch = Switch {
    name: "ai_insight_allow_moments_context",
    default: false,
};

/// `ai_insight_moments_context_count`：发送多少条朋友圈。
pub const AI_INSIGHT_MOMENTS_CONTEXT_COUNT: Count = Count {
    name: "ai_insight_moments_context_count",
    min: 1,
    max: 20,
    default: 5,
};

/// `ai_insight_allow_social_context`：是否把绑定的 UID 的公开微博发给模型。
pub const AI_INSIGHT_ALLOW_SOCIAL_CONTEXT: Switch = Switch {
    name: "ai_insight_allow_social_context",
    default: false,
};

/// `ai_insight_social_context_count`：发送多少条微博。
pub const AI_INSIGHT_SOCIAL_CONTEXT_COUNT: Count = Count {
    name: "ai_insight_social_context_count",
    min: 1,
    max: 5,
    default: 3,
};

/// `ai_insight_telegram_enabled`：是否同时把见解推送到 Telegram。
pub const AI_INSIGHT_TELEGRAM_ENABLED: Switch = Switch {
    name: "ai_insight_telegram_enabled",
    default: false,
};

/// `ai_footprint_enabled`：`insight footprint-summary` 是否调用模型。
pub const AI_FOOTPRINT_ENABLED: Switch = Switch {
    name: "ai_footprint_enabled",
    default: false,
};

/// `message_push_filter_mode`：推送所有会话（`all`）、只推送名单中的会话（`whitelist`），
/// 或者排除名单中的会话（`blacklist`）。
pub const MESSAGE_PUSH_FILTER_MODE: Choice = Choice {
    name: "message_push_filter_mode",
    names: &["all", "whitelist", "blacklist"],
    default: "all",
};

/// `serve_port`：`serve` 的监听端口，取值与 `--port` 相同；0 表示由系统选择一个空闲端口。
pub const SERVE_PORT: Bounds = Bounds {
    name: "serve_port",
    min: 0,
    max: u16::MAX as i64,
};

/// `serve_max_tasks`：`serve` 同时运行的任务数。
pub const SERVE_MAX_TASKS: Bounds = Bounds {
    name: "serve_max_tasks",
    min: 1,
    max: u16::MAX as i64,
};

/// `serve_max_reads`：`serve` 同时运行的其他命令数。
pub const SERVE_MAX_READS: Bounds = Bounds {
    name: "serve_max_reads",
    min: 1,
    max: u16::MAX as i64,
};

/// `serve_max_media`：`serve` 的命令 API 的 `/api/` 媒体路由（图片、语音、视频和朋友圈的媒体）同时处理的请求数。
pub const SERVE_MAX_MEDIA: Bounds = Bounds {
    name: "serve_max_media",
    min: 1,
    max: u16::MAX as i64,
};

/// 这里定义的开关，供逐个处理（`config set --help` 写出它们的默认值）。
pub const SWITCHES: &[Switch] = &[
    NO_PROGRESS,
    AI_INSIGHT_ENABLED,
    AI_INSIGHT_NOTIFICATION_ENABLED,
    AI_INSIGHT_ALLOW_CONTEXT,
    AI_INSIGHT_ALLOW_MOMENTS_CONTEXT,
    AI_INSIGHT_ALLOW_SOCIAL_CONTEXT,
    AI_INSIGHT_TELEGRAM_ENABLED,
    AI_FOOTPRINT_ENABLED,
];

/// 这里定义的计数。
pub const COUNTS: &[Count] = &[
    AI_MODEL_API_MAX_TOKENS,
    AI_INSIGHT_SILENCE_DAYS,
    AI_INSIGHT_COOLDOWN_MINUTES,
    AI_INSIGHT_CONTEXT_COUNT,
    AI_INSIGHT_MOMENTS_CONTEXT_COUNT,
    AI_INSIGHT_SOCIAL_CONTEXT_COUNT,
];

/// 这里定义的数字。
pub const NUMBERS: &[Number] = &[AI_INSIGHT_SCAN_INTERVAL_HOURS];

/// 这里定义的模式。
pub const CHOICES: &[Choice] = &[AI_INSIGHT_FILTER_MODE, MESSAGE_PUSH_FILTER_MODE];

/// 这里定义的有范围的整数，配置没有给出它们的默认值。
pub const BOUNDED: &[Bounds] = &[
    IMAGE_XOR_KEY,
    SERVE_PORT,
    SERVE_MAX_TASKS,
    SERVE_MAX_READS,
    SERVE_MAX_MEDIA,
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::config::extra_keys::{self, Kind};
    use crate::config::ConfigStore;

    /// 这里定义的全部键。
    fn described() -> Vec<&'static str> {
        let mut names = vec![AI_MODEL_API_FORMAT.name];
        names.extend(SWITCHES.iter().map(|s| s.name));
        names.extend(COUNTS.iter().map(|c| c.name));
        names.extend(NUMBERS.iter().map(|n| n.name));
        names.extend(CHOICES.iter().map(|c| c.name));
        names.extend(BOUNDED.iter().map(|b| b.name));
        names
    }

    /// 每个定义都是 `config set` 列出的键；档案的其他键的表（`extra_keys::KEYS`）按这里的定义检查它们，
    /// 不另有自己的范围或名称。
    #[test]
    fn every_description_is_a_key_config_set_takes() {
        let described = described();
        for name in &described {
            assert!(crate::config::is_known_key(name), "{name}");
        }
        for (key, kind) in extra_keys::KEYS {
            let named = match kind {
                Kind::Count(count) => Some(count.name),
                Kind::Number(number) => Some(number.name),
                Kind::Choice(choice) => Some(choice.name),
                _ => None,
            };
            if let Some(name) = named {
                assert_eq!(name, *key);
            }
            if matches!(
                kind,
                Kind::Count(_) | Kind::Number(_) | Kind::Choice(_) | Kind::Switch
            ) {
                assert!(described.contains(key), "{key} has no description");
            }
        }
        for choice in CHOICES {
            assert!(choice.names.contains(&choice.default), "{}", choice.name);
        }
        for count in COUNTS {
            assert!(
                (count.min..=count.max).contains(&count.default),
                "{}",
                count.name
            );
        }
    }

    /// 键读到的是 `config set` 保存的值；没有设置，或者值不符合该键的取值时（手改过的文件可能这样），读到默认值。
    #[test]
    fn a_setting_reads_what_set_keeps_else_its_default() {
        let mut store = ConfigStore::default();
        let hand_written = |store: &mut ConfigStore, key: &str, value: Value| {
            store.profile_mut(None).extra.insert(key.to_string(), value);
        };

        assert_eq!(store.setting(None, &AI_INSIGHT_SILENCE_DAYS), 3);
        store
            .set_key_from_text(None, AI_INSIGHT_SILENCE_DAYS.name, "7")
            .unwrap();
        assert_eq!(store.setting(None, &AI_INSIGHT_SILENCE_DAYS), 7);
        for bad in [
            json!(0),
            json!(-5),
            json!(1.5),
            json!("abc"),
            json!(366),
            json!(null),
        ] {
            hand_written(&mut store, AI_INSIGHT_SILENCE_DAYS.name, bad.clone());
            assert_eq!(store.setting(None, &AI_INSIGHT_SILENCE_DAYS), 3, "{bad}");
        }
        hand_written(&mut store, AI_INSIGHT_SILENCE_DAYS.name, json!(" 9 "));
        assert_eq!(store.setting(None, &AI_INSIGHT_SILENCE_DAYS), 9);

        assert_eq!(store.setting(None, &AI_INSIGHT_SCAN_INTERVAL_HOURS), 4.0);
        store
            .set_key_from_text(None, AI_INSIGHT_SCAN_INTERVAL_HOURS.name, "0.5")
            .unwrap();
        assert_eq!(store.setting(None, &AI_INSIGHT_SCAN_INTERVAL_HOURS), 0.5);
        for bad in [json!(0), json!(0.05), json!(169), json!("x")] {
            hand_written(&mut store, AI_INSIGHT_SCAN_INTERVAL_HOURS.name, bad.clone());
            assert_eq!(
                store.setting(None, &AI_INSIGHT_SCAN_INTERVAL_HOURS),
                4.0,
                "{bad}"
            );
        }

        assert!(store.setting(None, &AI_INSIGHT_NOTIFICATION_ENABLED));
        assert!(!store.setting(None, &AI_INSIGHT_ALLOW_CONTEXT));
        store
            .set_key_from_text(None, AI_INSIGHT_NOTIFICATION_ENABLED.name, "off")
            .unwrap();
        assert!(!store.setting(None, &AI_INSIGHT_NOTIFICATION_ENABLED));
        hand_written(&mut store, AI_INSIGHT_ALLOW_CONTEXT.name, json!("maybe"));
        assert!(!store.setting(None, &AI_INSIGHT_ALLOW_CONTEXT));

        assert_eq!(store.setting(None, &MESSAGE_PUSH_FILTER_MODE), "all");
        store
            .set_key_from_text(None, MESSAGE_PUSH_FILTER_MODE.name, "Blacklist")
            .unwrap();
        assert_eq!(store.setting(None, &MESSAGE_PUSH_FILTER_MODE), "blacklist");
        hand_written(
            &mut store,
            AI_INSIGHT_FILTER_MODE.name,
            json!(" BLACKLIST "),
        );
        assert_eq!(store.setting(None, &AI_INSIGHT_FILTER_MODE), "blacklist");
        hand_written(&mut store, AI_INSIGHT_FILTER_MODE.name, json!("all"));
        assert_eq!(store.setting(None, &AI_INSIGHT_FILTER_MODE), "whitelist");

        assert_eq!(
            store.setting(None, &AI_MODEL_API_FORMAT),
            ModelApiFormat::default()
        );
        store
            .set_key_from_text(None, AI_MODEL_API_FORMAT.name, "anthropic")
            .unwrap();
        assert_eq!(
            store.setting(None, &AI_MODEL_API_FORMAT),
            ModelApiFormat::Anthropic
        );
        store.profile_mut(None).ai_model_api_format = Some("gemini".into());
        assert_eq!(
            store.setting(None, &AI_MODEL_API_FORMAT),
            ModelApiFormat::default()
        );

        assert_eq!(store.setting(None, &AI_MODEL_API_MAX_TOKENS), 4096);
        store
            .set_key_from_text(None, AI_MODEL_API_MAX_TOKENS.name, "512")
            .unwrap();
        assert_eq!(store.setting(None, &AI_MODEL_API_MAX_TOKENS), 512);
        store
            .set_key_from_text(None, AI_MODEL_API_MAX_TOKENS.name, "2000000")
            .unwrap();
        assert_eq!(store.setting(None, &AI_MODEL_API_MAX_TOKENS), 2_000_000);
        for refused in ["0", "2000001", "abc"] {
            assert!(
                store
                    .set_key_from_text(None, AI_MODEL_API_MAX_TOKENS.name, refused)
                    .is_err(),
                "{refused}"
            );
        }
    }

    /// 监听地址是 IP 地址（IPv6 地址可以带或不带方括号）或者主机名。
    #[test]
    fn a_listen_host_is_an_address_or_a_name() {
        let ip = |text: &str| ListenHost::Ip(text.parse().unwrap());
        assert_eq!(listen_host("127.0.0.1"), Ok(ip("127.0.0.1")));
        assert_eq!(listen_host(" 0.0.0.0 "), Ok(ip("0.0.0.0")));
        assert_eq!(listen_host("::1"), Ok(ip("::1")));
        assert_eq!(listen_host("[::1]"), Ok(ip("::1")));
        assert_eq!(listen_host("localhost"), Ok(ListenHost::Name("localhost")));
        for bad in ["", "  ", "[localhost", "a/b", "[::1"] {
            assert!(listen_host(bad).is_err(), "{bad:?}");
        }
    }
}
