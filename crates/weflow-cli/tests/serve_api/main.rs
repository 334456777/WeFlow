//! 命令 API（`weflow serve`）的服务测试：在合成的加密账号上起真正的服务进程、发真正的 HTTP 请求，
//! 并直接运行同样的命令作对照。
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "测试辅助函数用 panic 让测试失败"
)]
#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "测试的数值确定放得下，或者本来就要回绕"
)]

mod biz;
#[cfg(unix)]
#[path = "../browser/mod.rs"]
mod browser;
mod check;
mod commands;
mod common;
mod contract;
mod events;
mod exports;
mod in_process;
mod jobs;
mod media;
mod outputs;
mod report;
mod server;
#[path = "../stop/mod.rs"]
mod stop;
mod summary;
mod terminal;
mod usage;
