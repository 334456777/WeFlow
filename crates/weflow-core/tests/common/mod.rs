//! 端到端测试的辅助代码：连到合成账号的 `ServiceHub`，账号由真正加密的数据库组成（`weflow_native::fixture`）；
//! 测试要下载的地址指向 [`http`] 中的本机 HTTP 服务。
//!
//! # Panics
//!
//! 辅助函数建不了目录、写不出合成账号或配置时 panic，让调用它的测试失败。
#![allow(dead_code, reason = "每个测试 crate 只用到其中几个辅助函数，各不相同")]
#![expect(clippy::unwrap_used, reason = "测试辅助函数用 panic 让测试失败")]

pub mod http;

use std::path::Path;

use weflow_core::config::{AppContext, ConfigStore};
use weflow_core::services::ServiceHub;
use weflow_native::fixture::{Fixture, TestDir};

/// 测试自己的目录 `weflow-e2e-<tag>-<随机后缀>`，丢弃时删除。
pub fn temp_dir(tag: &str) -> TestDir {
    TestDir::new(&format!("weflow-e2e-{tag}"))
}

/// 返回放输出的临时根目录，以及连到标准合成账号的 hub。根目录放在前面，这样 `let (root, hub) = …`
/// 先丢弃 hub（连同它打开的文件），再删除目录。
pub fn mock_hub(tag: &str) -> (TestDir, ServiceHub) {
    mock_hub_with(tag, |_| {})
}

/// 同 [`mock_hub`]，另用 `tweak` 修改默认的档案（密钥、缓存路径等）。
pub fn mock_hub_with(
    tag: &str,
    tweak: impl FnOnce(&mut weflow_core::config::ProfileConfig),
) -> (TestDir, ServiceHub) {
    let root = temp_dir(tag);
    let fixture = Fixture::standard(&root.join("data"));
    let hub = hub_for(&root, &fixture, tweak);
    (root, hub)
}

/// 连到由 `build` 从零建起的账号的 hub（账号为 `wxid_me_ab12`，密钥用 `Fixture` 的）。
pub fn custom_hub(tag: &str, build: impl FnOnce(&Fixture)) -> (TestDir, ServiceHub, Fixture) {
    custom_hub_with(tag, build, |_| {})
}

/// 同 [`custom_hub`]，另用 `tweak` 修改默认的档案。
pub fn custom_hub_with(
    tag: &str,
    build: impl FnOnce(&Fixture),
    tweak: impl FnOnce(&mut weflow_core::config::ProfileConfig),
) -> (TestDir, ServiceHub, Fixture) {
    let root = temp_dir(tag);
    let fixture = Fixture::new(&root.join("data"), "wxid_me_ab12");
    build(&fixture);
    let hub = hub_for(&root, &fixture, tweak);
    (root, hub, fixture)
}

fn hub_for(
    root: &Path,
    fixture: &Fixture,
    tweak: impl FnOnce(&mut weflow_core::config::ProfileConfig),
) -> ServiceHub {
    hub_for_account(
        root,
        &fixture.account_dir,
        &fixture.key_hex(),
        "wxid_me_ab12",
        tweak,
    )
}

/// 弄坏 `rel` 处数据库除第一页以外的每一页：表结构读得出来，表里的内容读不出来。
pub fn damage(f: &Fixture, rel: &str) {
    let path = f.db_storage().join(rel);
    let mut bytes = std::fs::read(&path).unwrap();
    for page in bytes
        .chunks_mut(weflow_native::sqlcipher::PAGE_SIZE)
        .skip(1)
    {
        page[100] ^= 0xff;
    }
    std::fs::write(&path, bytes).unwrap();
}

/// 连到 `account_dir` 中账号的 hub，`wxid` 是账号目录的名字，输出放在 `root` 下。
pub fn hub_for_account(
    root: &Path,
    account_dir: &Path,
    key_hex: &str,
    wxid: &str,
    tweak: impl FnOnce(&mut weflow_core::config::ProfileConfig),
) -> ServiceHub {
    // 测试比较的是英文的文字，不能随运行测试的机器的语言而变
    weflow_core::locale::set(weflow_core::locale::Lang::En);
    let ctx = AppContext {
        home_dir: root.join("home"),
        config_path: root.join("home/config.json"),
        version: "test".into(),
    };
    std::fs::create_dir_all(&ctx.home_dir).unwrap();
    let mut config = ConfigStore::default();
    let profile = config.profiles.get_mut("default").unwrap();
    profile.db_path = Some(account_dir.to_string_lossy().to_string());
    profile.decrypt_key = Some(key_hex.into());
    profile.wxid = Some(wxid.into());
    tweak(profile);
    ServiceHub::new(ctx, config)
}
