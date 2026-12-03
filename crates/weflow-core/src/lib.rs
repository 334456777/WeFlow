//! WeFlow 的业务层，位于命令行（`weflow-cli`）和只读数据库层（`weflow-native`）之间。
//!
//! [`services::ServiceHub`] 为每个命令服务，`services` 下每个领域一个模块；[`reads`] 是命令行与命令 API
//! 共用的类型化读取，[`contract`] 是命令 API 回答的类型。导出（`export*`、[`message`]）、消息推送（[`push`]）、
//! 配置（[`config`]）以及图片、视频和语音的解码与它们并列。

pub mod api;
pub mod backup;
pub mod biz;
pub mod chat_msg;
pub mod collate;
pub mod colour;
pub mod config;
pub mod contact_extra;
pub mod contract;
pub mod dates;
pub mod decrypt;
pub mod error;
pub mod export;
pub mod export_msg;
mod fs_atomic;
pub mod hevc;
pub mod http_client;
pub mod image;
pub mod image_download;
pub mod image_keys;
pub mod insight;
pub mod isaac64;
mod jpeg;
pub mod keys;
pub mod locale;
pub mod media;
pub mod message;
pub mod messages_zh;
pub mod model_api;
pub mod num;
pub mod output;
pub mod output_file;
pub mod owner;
pub mod percent;
pub mod private_files;
pub mod process;
pub mod push;
mod read_failures;
pub mod reads;
pub mod render;
pub mod serve_files;
pub mod services;
pub mod sns;
pub mod status;
pub mod sudo_caller;
pub mod sync;
#[cfg(test)]
mod test_http;
pub mod unrecognized;
pub mod video;
pub mod webui;
pub mod weibo;
pub mod xml;
mod zip_time;

pub use config::{AppContext, ConfigStore, ProfileConfig};
pub use error::{AppError, AppResult};

/// `weflow serve` 交给它运行的命令的页密钥，命令不必再派生一遍。
pub mod page_keys {
    pub use weflow_native::sqlcipher::{export_keys, import_keys};
}

/// 性质测试的配置（#502）：`cases` 个用例，设置了 `PROPTEST_CASES` 时用它给的数（以便比 CI 跑得多）。
/// 失败时打印最小的输入，不保存到源码树中。
#[cfg(test)]
pub(crate) fn property_cases(cases: u32) -> proptest::test_runner::Config {
    let mut config = proptest::test_runner::Config::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config.failure_persistence = None;
    config
}
