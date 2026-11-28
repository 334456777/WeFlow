//! 桌面版给配置键取的名称，WeFlow 7.0.0 及更早的版本也接受它们（#1021）。
//! 配置文件中的这些名称在读取时换成键自己的名称；命令中用到它们时报错，并给出键自己的名称。

use crate::error::{AppError, AppResult};

/// 桌面版的每个名称，以及它对应的键。
pub(super) const RENAMED: &[(&str, &str)] = &[
    ("dbPath", "db_path"),
    ("decryptKey", "decrypt_key"),
    ("myWxid", "wxid"),
    ("imageXorKey", "image_xor_key"),
    ("imageAesKey", "image_aes_key"),
    ("cachePath", "cache_path"),
    ("httpApiToken", "http_api_token"),
    ("aiModelApiFormat", "ai_model_api_format"),
    ("aiModelApiBaseUrl", "ai_model_api_base_url"),
    ("aiModelApiKey", "ai_model_api_key"),
    ("aiModelApiModel", "ai_model_api_model"),
    ("aiModelApiMaxTokens", "ai_model_api_max_tokens"),
    ("aiInsightApiBaseUrl", "ai_model_api_base_url"),
    ("aiInsightApiKey", "ai_model_api_key"),
    ("aiInsightApiModel", "ai_model_api_model"),
    ("aiInsightEnabled", "ai_insight_enabled"),
    ("aiInsightAllowContext", "ai_insight_allow_context"),
    ("aiInsightContextCount", "ai_insight_context_count"),
    (
        "aiInsightAllowMomentsContext",
        "ai_insight_allow_moments_context",
    ),
    (
        "aiInsightMomentsContextCount",
        "ai_insight_moments_context_count",
    ),
    ("aiInsightMomentsBindings", "ai_insight_moments_bindings"),
    (
        "aiInsightAllowSocialContext",
        "ai_insight_allow_social_context",
    ),
    (
        "aiInsightSocialContextCount",
        "ai_insight_social_context_count",
    ),
    ("aiInsightWeiboBindings", "ai_insight_weibo_bindings"),
    ("aiInsightWeiboCookie", "ai_insight_weibo_cookie"),
    ("aiInsightSilenceDays", "ai_insight_silence_days"),
    ("aiInsightCooldownMinutes", "ai_insight_cooldown_minutes"),
    (
        "aiInsightScanIntervalHours",
        "ai_insight_scan_interval_hours",
    ),
    ("aiInsightFilterMode", "ai_insight_filter_mode"),
    ("aiInsightFilterList", "ai_insight_filter_list"),
    (
        "aiInsightNotificationEnabled",
        "ai_insight_notification_enabled",
    ),
    ("aiInsightTelegramEnabled", "ai_insight_telegram_enabled"),
    ("aiInsightTelegramToken", "ai_insight_telegram_token"),
    ("aiInsightTelegramChatIds", "ai_insight_telegram_chat_ids"),
    ("aiInsightSystemPrompt", "ai_insight_system_prompt"),
    ("aiFootprintEnabled", "ai_footprint_enabled"),
    ("aiFootprintSystemPrompt", "ai_footprint_system_prompt"),
    ("messagePushFilterMode", "message_push_filter_mode"),
    ("messagePushFilterList", "message_push_filter_list"),
    ("autoDownloadWhitelist", "auto_download_whitelist"),
    ("analyticsExcludedUsernames", "analytics_excluded_usernames"),
    ("progressDelaySeconds", "progress_delay_seconds"),
    ("currentProfile", "current_profile"),
    ("configPath", "config_path"),
];

/// 桌面版的名称对应的键；其他名称为 `None`。
fn renamed(name: &str) -> Option<&'static str> {
    RENAMED
        .iter()
        .find(|(old, _)| *old == name)
        .map(|(_, new)| *new)
}

/// 拒绝桌面版的名称，不论是单独写的还是写在档案之后（`work.dbPath`）。
///
/// # Errors
/// `key` 是桌面版的名称时返回用法错误，给出键自己的名称。
pub fn refuse_renamed(key: &str) -> AppResult<()> {
    let bare = key.rsplit_once('.').map_or(key, |(_, k)| k);
    match renamed(bare) {
        Some(new) => Err(AppError::usage(format!(
            "there is no key `{bare}`; it is written `{new}`"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_of_the_desktop_app_is_told_the_key() {
        let err = refuse_renamed("work.dbPath").unwrap_err();
        assert_eq!(err.code, "invalid_arguments");
        assert!(err.message.contains("`db_path`"), "{}", err.message);
        assert!(refuse_renamed("aiInsightAllowContext").is_err());
        for key in [
            "db_path",
            "work.db_path",
            "ai_insight_allow_context",
            "my_own_setting",
        ] {
            assert!(refuse_renamed(key).is_ok(), "{key}");
        }
    }

    #[test]
    fn every_name_is_one_of_the_desktop_app_and_every_key_is_snake_case() {
        for (old, new) in RENAMED {
            assert!(old.chars().any(|c| c.is_ascii_uppercase()), "{old}");
            assert!(
                new.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{new}"
            );
        }
    }
}
