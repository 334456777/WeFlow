//! 生成基准测试工作流用的基准账号（#259、#488）：与真实账号同样大、同样多样的合成账号，
//! 由种子决定（见 `weflow_native::fixture::bench`）。
//!
//! 用法：`bench_account <work dir> --weflow <weflow binary> [--seed N] [--group-messages N] [--conversations N]`
//!                      [--shards N] [--no-media] [--profile <profile.json>]
//!
//! `<work dir>/data` 放账号，`<work dir>/home` 是指向它的 WeFlow home，
//! `<work dir>/manifest.json` 记录账号里有什么（会话、各类型的消息数、写出的文件）。
//! 只在选项或 `LAYOUT` 变了、或者账号不在时才重新生成；标准输出打印 home 的路径。
//! 默认：种子 1，一个 200000 条消息的群，300 个其他会话，2 个消息数据库，
//! 以及图片、视频和文件的目录（约 2 GB，`--no-media` 不生成）。
//! `--profile` 用校准出的 profile（`account_profile_probe --calibrate`，#605）代替默认的分布；
//! manifest 只记下它的哈希和测量的日期，从不记下其中的内容。
#![expect(
    clippy::cast_possible_truncation,
    reason = "探针和基准的数据都是放得下的小值"
)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};
use weflow_native::fixture::bench::{self, BenchSpec};
use weflow_native::sqlcipher::testutil::KEY;

const USAGE: &str =
    "usage: bench_account <work dir> --weflow <weflow binary> [--seed N] [--group-messages N] \
                     [--conversations N] [--shards N] [--no-media] [--profile <profile.json>]";
/// `bench::build` 生成的内容有任何变化时加 1，之前生成的账号就会重新生成。
const LAYOUT: u32 = 5;

fn number(args: &mut impl Iterator<Item = String>, name: &str) -> Result<u64> {
    args.next()
        .ok_or_else(|| anyhow!("{name} needs a value"))?
        .parse()
        .with_context(|| format!("{name} takes a number"))
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let work = PathBuf::from(args.next().ok_or_else(|| anyhow!(USAGE))?);
    std::fs::create_dir_all(&work)?;
    // home 里记下账号的路径：用绝对路径，从哪里运行都能找到
    let work = std::path::absolute(&work)?;
    let mut spec = BenchSpec::default();
    let mut exe = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--weflow" => exe = args.next().map(PathBuf::from),
            "--seed" => spec.seed = number(&mut args, &arg)?,
            "--group-messages" => spec.group_messages = number(&mut args, &arg)? as usize,
            "--conversations" => spec.conversations = number(&mut args, &arg)? as usize,
            "--shards" => spec.shards = number(&mut args, &arg)? as usize,
            "--no-media" => spec.media = false,
            "--profile" => {
                let path = PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow!("--profile needs a file"))?,
                );
                spec.profile = bench::Profile::load(&path)?;
            }
            other => return Err(anyhow!("unknown argument {other}\n{USAGE}")),
        }
    }
    let exe = exe.ok_or_else(|| anyhow!(USAGE))?;
    let (data, home) = (work.join("data"), work.join("home"));
    let (stamp, manifest) = (work.join("spec.json"), work.join("manifest.json"));
    let wanted = json!({
        "layout": LAYOUT,
        "seed": spec.seed,
        "group_messages": spec.group_messages,
        "conversations": spec.conversations,
        "shards": spec.shards,
        "media": spec.media,
        "profile": spec.profile.hash()?,
    });
    let built = std::fs::read(&stamp)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    if built.as_ref() != Some(&wanted) || !data.exists() || !home.exists() {
        let started = Instant::now();
        let _ = std::fs::remove_file(&stamp);
        let made = bench::build(&data, &spec).context("build the account")?;
        std::fs::write(&manifest, serde_json::to_vec_pretty(&made)?)?;
        let _ = std::fs::remove_dir_all(&home);
        for (key, value) in [
            (
                "db_path",
                bench::account_dir(&data).to_string_lossy().to_string(),
            ),
            ("wxid", bench::ACCOUNT_DIR.to_string()),
            ("decrypt_key", weflow_native::db::hex(&KEY)),
            ("image_xor_key", bench::IMAGE_XOR_KEY.to_string()),
            ("image_aes_key", bench::IMAGE_AES_KEY.to_string()),
            // 基准测试的服务不能挂钩本机上真正的微信（原图自动下载）
            ("serve_image_auto_download", "false".to_string()),
        ] {
            let out = Command::new(&exe)
                .env("WEFLOW_HOME", &home)
                .env("WEFLOW_LANG", "en")
                .stdin(Stdio::null())
                .args(["config", "set", key, &value])
                .output()?;
            ensure!(
                out.status.success(),
                "config set {key} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::fs::write(&stamp, serde_json::to_vec(&wanted)?)?;
        eprintln!(
            "built the benchmark account in {:.1} s: {} messages",
            started.elapsed().as_secs_f64(),
            made["messages"]
        );
    }
    println!("{}", home.display());
    Ok(())
}
