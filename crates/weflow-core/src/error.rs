//! 每个服务调用返回的错误、它的退出码，以及失败的回答中的 `error` 对象。

use serde::Serialize;
use serde_json::Value;
use thiserror::Error;

/// 出了什么错（失败的回答中的 `error`）：`code` 是失败的种类，`message` 是给人看的说明，
/// `details` 是某些错误码附带的信息。
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
#[schemars(rename = "Error")]
pub struct ErrorPayload {
    /// 失败的种类，供程序区分。
    #[schemars(extend("examples" = [
        "invalid_arguments", "unauthorized", "invalid_host", "not_found", "method_not_allowed",
        "config_error", "busy", "user_interrupt", "runtime_error", "native_error"
    ]))]
    pub code: String,
    /// 给人看的错误说明，语言与这次运行的相同。
    pub message: String,
    /// 某些错误码在说明之外附带的信息；没有时省略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// [`AppError`] 的各个字段，通过它读写。
#[derive(Debug, Clone)]
pub struct AppErrorInner {
    /// 失败的种类，同 [`ErrorPayload::code`]。
    pub code: String,
    /// 给人看的错误说明，语言与这次运行的相同。
    pub message: String,
    /// 因这个错误而失败的命令的进程退出码。
    pub exit_code: i32,
    /// 某些错误码附带的信息，同 [`ErrorPayload::details`]。
    pub details: Option<Value>,
    /// 是不是因为账号里没有要读的数据（[`is_missing`](weflow_native::anomaly::is_missing)），
    /// 由 [`AppError::from_native`] 判断；回答中不带。
    pub missing: bool,
}

/// 每个服务调用的错误。
///
/// 内容放在 `Box` 中，使 `Result<T, AppError>` 只有一个指针宽，而不是超过 128 字节；
/// 字段仍通过 `Deref`、`DerefMut` 读写（`err.exit_code`、`err.details = …`），但不能这样移出：
/// 用 [`AppError::into_message`]。
#[derive(Debug, Clone, Error)]
#[error("{}: {}", .0.code, .0.message)]
pub struct AppError(Box<AppErrorInner>);

impl std::ops::Deref for AppError {
    type Target = AppErrorInner;

    fn deref(&self) -> &AppErrorInner {
        &self.0
    }
}

impl std::ops::DerefMut for AppError {
    fn deref_mut(&mut self) -> &mut AppErrorInner {
        &mut self.0
    }
}

/// 服务调用的结果。
pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    /// 种类为 `code`、以退出码 `exit_code` 结束命令的错误；`message` 译成这次运行的语言。
    pub fn new(code: impl Into<String>, message: impl Into<String>, exit_code: i32) -> Self {
        Self(Box::new(AppErrorInner {
            code: code.into(),
            message: crate::locale::localize(message.into()),
            exit_code,
            details: None,
            missing: false,
        }))
    }

    /// 执行过程中的失败（`runtime_error`，退出码 1）。
    pub fn runtime(message: impl Into<String>) -> Self {
        Self::new("runtime_error", message, 1)
    }

    /// 要找的东西（消息、记录、文件）不存在时的 [`runtime`](Self::runtime) 错误：`failureKind` 为 `not_found`，
    /// 命令 API 以 404 回答（#822）。
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::runtime(message).with_details(serde_json::json!({ "failureKind": "not_found" }))
    }

    /// 参数无法按给出的样子使用（`invalid_arguments`，退出码 2）。
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new("invalid_arguments", message, 2)
    }

    /// 配置缺失或有误，例如账号没有密钥（`config_error`，退出码 3）。
    pub fn config(message: impl Into<String>) -> Self {
        Self::new("config_error", message, 3)
    }

    /// 数据库层的失败（`native_error`，退出码 4）。
    pub fn native(message: impl Into<String>) -> Self {
        Self::new("native_error", message, 4)
    }

    /// 数据库层的错误（[`native`](Self::native)），说明中带有每一层上下文和最底层的错误。
    pub fn from_native(err: anyhow::Error) -> Self {
        let mut error = Self::native(format!("{err:#}"));
        error.missing = weflow_native::anomaly::is_missing(&err);
        error
    }

    /// 加上 `details` 的这个错误（见 [`AppErrorInner::details`]）。
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// 移出错误说明（字段不能通过 `Deref` 移出）。
    pub fn into_message(self) -> String {
        self.0.message
    }

    /// 失败的回答中的 `error` 对象。
    pub fn payload(&self) -> ErrorPayload {
        ErrorPayload {
            code: self.code.clone(),
            message: self.message.clone(),
            details: self.details.clone(),
        }
    }
}

/// 运行时错误，写出每一层上下文和最底层的错误（`{:#}`，#816）：`create <path>: <why>`，
/// 而 `to_string` 只给出最外层的上下文。把错误转换成 [`AppError`] 时都这样写。
impl From<anyhow::Error> for AppError {
    fn from(value: anyhow::Error) -> Self {
        Self::runtime(format!("{value:#}"))
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    use serde_json::json;

    use super::*;

    #[test]
    fn constructors_set_code_and_exit_code() {
        for (err, code, exit) in [
            (AppError::runtime("boom 1"), "runtime_error", 1),
            (AppError::usage("boom 2"), "invalid_arguments", 2),
            (AppError::config("boom 3"), "config_error", 3),
            (AppError::native("boom 4"), "native_error", 4),
            (AppError::new("custom", "boom 5", 9), "custom", 9),
        ] {
            assert_eq!(err.code, code);
            assert_eq!(err.exit_code, exit);
            assert!(err.details.is_none());
        }
    }

    #[test]
    fn display_is_code_then_message() {
        let err = AppError::native("boom 6");
        assert_eq!(err.to_string(), "native_error: boom 6");
        assert!(format!("{err:?}").contains("boom 6"));
        let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(AppError::config("boom 7"));
        assert_eq!(boxed.to_string(), "config_error: boom 7");
    }

    #[test]
    fn payload_copies_every_field_and_skips_missing_details() {
        let plain = AppError::runtime("boom 8").payload();
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            json!({ "code": "runtime_error", "message": "boom 8" })
        );
        let detailed = AppError::usage("boom 9").with_details(json!({ "field": "x" }));
        assert_eq!(
            serde_json::to_value(detailed.payload()).unwrap(),
            json!({ "code": "invalid_arguments", "message": "boom 9", "details": { "field": "x" } })
        );
    }

    #[test]
    fn fields_can_be_read_and_written_through_deref() {
        let mut err = AppError::runtime("boom 10");
        err.exit_code = 42;
        err.code = "changed".into();
        err.details = Some(json!(1));
        assert_eq!((err.exit_code, err.code.as_str()), (42, "changed"));
        assert_eq!(err.details.as_ref(), Some(&json!(1)));
        assert_eq!(err.into_message(), "boom 10");
    }

    #[test]
    fn converts_from_anyhow() {
        let err: AppError = anyhow::anyhow!("boom 11").into();
        assert_eq!((err.code.as_str(), err.exit_code), ("runtime_error", 1));
        assert_eq!(err.message, "boom 11");
    }

    #[test]
    fn native_errors_keep_their_context() {
        let err = AppError::from_native(anyhow::anyhow!("disk I/O error").context("while reading"));
        assert_eq!((err.code.as_str(), err.exit_code), ("native_error", 4));
        assert_eq!(err.message, "while reading: disk I/O error");
        assert!(!err.missing);
        let absent = anyhow::anyhow!("no such table: SnsTimeLine").context("while reading");
        assert!(AppError::from_native(absent).missing);
    }

    #[test]
    fn results_stay_one_pointer_wide() {
        // 守住装箱的目的：错误类型大了，服务中的每个 Result 都会变大。
        assert_eq!(size_of::<AppError>(), size_of::<usize>());
        assert_eq!(size_of::<AppResult<()>>(), size_of::<usize>());
        assert!(size_of::<AppResult<String>>() <= 3 * size_of::<usize>());
    }

    #[test]
    fn is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<AppError>();
    }
}
