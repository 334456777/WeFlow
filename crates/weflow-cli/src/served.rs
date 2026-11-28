//! `weflow serve` 在子进程中运行命令时设置的环境变量，每个说明命令的 stdin 有什么用途。
//! 服务（`serve_api::child`）设置它们，命令读取它们。

/// 命令的 stdin 传来服务派生出的页密钥时设置（见 `serve_api::child::spawn`）。
pub(crate) const KEYS_ON_STDIN: &str = "WEFLOW_KEYS_ON_STDIN";

/// 命令在 stdin 结束后会自行结束时设置（见 `serve_api::child::ends_by_itself`）。
pub(crate) const CANCEL_ON_STDIN: &str = "WEFLOW_CANCEL_ON_STDIN";
