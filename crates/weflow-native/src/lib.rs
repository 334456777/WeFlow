//! WeFlow 的只读数据库层：用纯 Rust 和内置的 SQLite 读取微信的 SQLCipher 数据库。
//!
//! [`cipher_vfs`] 和 [`sqlcipher`] 在 SQLite 读取页时解密，[`db::Account`] 是一个账号的句柄，[`session`]、[`msg`]、
//! [`contact`]、[`sns`]、[`media`]、[`stats`] 和 [`report`] 各查询一个领域。[`schema`] 检查读取要用的表和列是否都在，
//! [`anomaly`] 报告读取时遇到的、与预期不同的数据，[`packed_info`] 读出消息行的 `packed_info_data` 中用到的字段。
//! [`wcdb::Wcdb`] 是业务层调用的门面，[`wxkey`] 从正在运行的微信取得数据库密钥，[`wechat_version`] 读出它的版本。

pub mod anomaly;
mod cell;
pub mod cipher_vfs;
pub mod contact;
pub mod db;
pub mod entities;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixture;
#[cfg(fuzzing)]
pub mod fuzzing;
pub mod hex;
pub mod image_key_scan;
mod kdf;
mod leaf_scan;
#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64")))]
pub mod linux_key_helper;
#[cfg(any(test, target_os = "macos"))]
pub mod macos_key_helper;
pub mod media;
pub mod msg;
pub mod msg_row;
pub mod packed_info;
pub mod quote;
pub mod report;
#[cfg(any(test, feature = "test-fixtures"))]
pub mod row_digest;
pub mod schema;
pub mod session;
mod sha512x4;
mod shared_file;
pub mod sns;
pub mod sqlcipher;
pub mod stats;
pub mod wcdb;
pub mod wechat_version;
#[cfg(any(test, all(windows, target_arch = "x86_64")))]
pub mod windows_db_key;
pub mod wxkey;
mod zstd_frame;

/// 性质测试（#502）的配置：跑 `cases` 个用例，设了 `PROPTEST_CASES` 时按它的数目跑（用来跑得比 CI 多）。
/// 失败时打印最小的输入，不保存到源码目录里。
#[cfg(test)]
pub(crate) fn property_cases(cases: u32) -> proptest::test_runner::Config {
    let mut config = proptest::test_runner::Config::default();
    if std::env::var_os("PROPTEST_CASES").is_none() {
        config.cases = cases;
    }
    config.failure_persistence = None;
    config
}
