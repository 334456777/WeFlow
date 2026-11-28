//! 按两家官方 SDK 的做法决定哪些失败重试、等待多久：连接中断、408、409、429 和 5xx（包括 Anthropic 的 529）
//! 最多再试两次，等待服务在 `retry-after-ms` 或 `retry-after` 中要求的时间，没有要求时按较短的指数退避等待。
//! 额度或余额用完时不重试：等待不会让它恢复。
use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};

use super::{ModelApiFormat, StatusError};

/// 第一次请求之后最多重试的次数，与两家 SDK 的 `max_retries` 相同。
pub(super) const MAX_RETRIES: u32 = 2;

/// 服务没有要求等待时，第一次重试前的等待时间；之后每次翻倍。
const FIRST_BACKOFF: Duration = Duration::from_millis(500);

/// 退避的最长等待时间。
const LONGEST_BACKOFF: Duration = Duration::from_secs(8);

/// 服务要求的等待时间中会照做的最长时间；更长时不再等待，直接以这个错误结束请求，报错提示稍后再试。
const LONGEST_REQUESTED: Duration = Duration::from_secs(60);

/// 429 是否表示额度、余额或消费上限已用完（等待不会恢复）：错误中提到其中之一，或者是 Anthropic 的 429，
/// 它在达到消费上限时不带 `retry-after`。`asked` 表示回答给出了等待时间。
pub(super) fn used_up(format: ModelApiFormat, failure: &StatusError, asked: bool) -> bool {
    failure.status == 429
        && (failure.out_of_quota() || (format == ModelApiFormat::Anthropic && !asked))
}

/// 失败是否是暂时性的、值得重试。
pub(super) fn worth_retrying(failure: &StatusError) -> bool {
    match failure.status {
        408 | 409 | 500..=599 => true,
        429 => !failure.used_up,
        _ => false,
    }
}

/// 回答要求的等待时间：`retry-after-ms`（毫秒），没有时为 `retry-after`（秒数或 HTTP 日期）。
pub(super) fn requested_wait(headers: &HeaderMap) -> Option<Duration> {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    if let Some(ms) = text("retry-after-ms").and_then(|v| v.parse::<f64>().ok()) {
        return seconds(ms / 1000.0);
    }
    let after = text(RETRY_AFTER.as_str())?;
    if let Ok(secs) = after.parse::<f64>() {
        return seconds(secs);
    }
    let at = chrono::DateTime::parse_from_rfc2822(after).ok()?;
    let ms = (at.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_milliseconds();
    Some(Duration::from_millis(u64::try_from(ms).unwrap_or(0)))
}

/// `secs` 秒的时长，最多 10⁹ 秒；不是有限的非负数时为 `None`。
fn seconds(secs: f64) -> Option<Duration> {
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(1e9)))
}

/// 第 `retries + 1` 次重试前的等待时间：回答要求了等待时照做，但超过 [`LONGEST_REQUESTED`] 时不重试（`None`）；
/// 没有要求时按退避。
pub(super) fn pause(asked: Option<Duration>, retries: u32) -> Option<Duration> {
    match asked {
        Some(wait) if wait > LONGEST_REQUESTED => None,
        Some(wait) => Some(wait),
        None => Some(backoff(retries)),
    }
}

/// 第 `retries + 1` 次重试前的退避时间：[`FIRST_BACKOFF`] 每次翻倍，最多 [`LONGEST_BACKOFF`]，
/// 再随机缩短至多四分之一，使一起失败的客户端不会同时重试。
pub(super) fn backoff(retries: u32) -> Duration {
    let full = FIRST_BACKOFF
        .saturating_mul(2u32.saturating_pow(retries))
        .min(LONGEST_BACKOFF);
    full.mul_f64(1.0 - 0.25 * rand::random::<f64>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn failure(status: u16, body: &str) -> StatusError {
        StatusError::read(status, body, None)
    }

    /// 与请求时一样标记了是否用完的 `failure`。
    fn read(format: ModelApiFormat, status: u16, body: &str, asked: bool) -> StatusError {
        let mut failure = failure(status, body);
        failure.used_up = used_up(format, &failure, asked);
        failure
    }

    #[test]
    fn transient_statuses_are_retried() {
        for status in [408, 409, 429, 500, 502, 503, 529] {
            assert!(
                worth_retrying(&read(ModelApiFormat::OpenAi, status, "{}", false)),
                "{status}"
            );
        }
        for status in [400, 401, 402, 403, 404, 413, 422] {
            assert!(
                !worth_retrying(&read(ModelApiFormat::OpenAi, status, "{}", true)),
                "{status}"
            );
        }
    }

    #[test]
    fn a_used_up_quota_is_not_retried() {
        let quota = r#"{"error":{"message":"quota","type":"insufficient_quota","code":"insufficient_quota"}}"#;
        assert!(!worth_retrying(&read(
            ModelApiFormat::OpenAi,
            429,
            quota,
            true
        )));
        // Anthropic 的消费上限：不带 retry-after 的 429
        let limit = r#"{"type":"error","error":{"type":"rate_limit_error","message":"limit"}}"#;
        let spent = read(ModelApiFormat::Anthropic, 429, limit, false);
        assert!(spent.used_up && !worth_retrying(&spent));
        assert!(spent.to_string().contains("used up"), "{spent}");
        assert!(worth_retrying(&read(
            ModelApiFormat::Anthropic,
            429,
            limit,
            true
        )));
    }

    #[test]
    fn the_requested_pause_is_read_and_bounded() {
        let mut headers = HeaderMap::new();
        assert_eq!(requested_wait(&headers), None);
        headers.insert(RETRY_AFTER, HeaderValue::from_static("2"));
        assert_eq!(requested_wait(&headers), Some(Duration::from_secs(2)));
        headers.insert("retry-after-ms", HeaderValue::from_static("150"));
        assert_eq!(requested_wait(&headers), Some(Duration::from_millis(150)));
        headers.remove("retry-after-ms");
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2015 07:28:00 GMT"),
        );
        assert_eq!(
            requested_wait(&headers),
            Some(Duration::ZERO),
            "a date gone by"
        );
        headers.insert(RETRY_AFTER, HeaderValue::from_static("soon"));
        assert_eq!(requested_wait(&headers), None);

        assert_eq!(pause(Some(Duration::from_secs(61)), 0), None);
        assert_eq!(pause(Some(Duration::ZERO), 1), Some(Duration::ZERO));
    }

    #[test]
    fn the_backoff_doubles_up_to_its_limit() {
        for retries in 0..10 {
            let full = FIRST_BACKOFF
                .saturating_mul(2u32.saturating_pow(retries))
                .min(LONGEST_BACKOFF);
            let wait = backoff(retries);
            assert!(
                wait <= full && wait >= full.mul_f64(0.75),
                "{retries}: {wait:?}"
            );
        }
    }
}
