//! 用生产代码的取钥路径只读地检查 `kvcomm`：从给出的目录收集候选 code，在配置的账号上验证图片密钥。
//! 用法：`image_code_probe <PRIVATE CLI config> <kvcomm directory> [...]`
//! 只打印诊断（候选 code 的个数、扫描的统计）和验证结果的布尔值，从不打印 code、账号标识或密钥。
use std::path::{Path, PathBuf};
use weflow_core::config::{resolve_account_dir, ConfigStore};
use weflow_core::image_keys::{acquire_image_keys, DEFAULT_SCAN_BUDGET};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let config_path = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("private config required"))?;
    let config = ConfigStore::load(Path::new(&config_path))?;
    let profile = config
        .profile(None)
        .ok_or_else(|| anyhow::anyhow!("profile required"))?;
    let directories: Vec<PathBuf> = args.map(PathBuf::from).collect();
    let account = resolve_account_dir(
        profile.db_path.as_deref().unwrap_or(""),
        profile.wxid.as_deref().unwrap_or(""),
    );
    let result = acquire_image_keys(
        &directories,
        &account,
        profile.wxid.as_deref(),
        DEFAULT_SCAN_BUDGET,
    )?;
    println!(
        "{}",
        serde_json::json!({
            "candidate_codes": result.collection["candidate_codes"],
            "scan": result.scan,
            "xor_verified": result.xor_verified,
            "verified": result.verified,
        })
    );
    Ok(())
}
