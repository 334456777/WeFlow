//! 在已配置的账号上只读地统计内置 WXGF 解码器的覆盖面（#494）：解密账号 `msg/attach` 下的每个图片 `.dat`，
//! 对每张 WXGF 图片像图片服务那样逐个尝试候选的流，统计解不了的原因。
//! `decoded_jpegs_sha256` 是所有解码出的 JPEG 合起来的一个哈希，用来判断两个构建写出的文件是否相同。
//! `decoded_shapes` 把解码出的图片按它是哪个文件（普通图、原图或缩略图）和 `.dat` 的大小分组汇总：
//! 文件、流和画面的大小、宽高比、每千个亮度样本的比特数、色度和 profile，
//! 基准账号的 WXGF 图片按这些数字挑选尺寸和码率（#1221）。
//! 用法：`wxgf_coverage_probe <isolated config.json>`
//! 标准输出只有汇总的计数。不打印密钥、标识、文件名、图片或本机路径，也不写任何文件。

use anyhow::{Context, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use weflow_core::config::{resolve_account_dir, ConfigStore};
use weflow_core::hevc::{self, Unsupported};
use weflow_core::image as img;

/// 一个 `.dat` 文件的检查结果。
enum Outcome {
    NotDecrypted,
    NotWxgf,
    Embedded,
    Decoded {
        candidate: usize,
        /// JPEG 的 SHA-256。
        jpeg: [u8; 32],
        samples: Option<u64>,
        took: Duration,
        shape: Shape,
    },
    Failed(Unsupported),
    NoCandidate,
}

/// 解码出的一张 WXGF 图片的形态，供基准账号的图片参照（#1221）：它是图片的哪个文件，文件和流的大小，
/// 画面的尺寸、色度和 profile。
struct Shape {
    /// `normal`、`hd`（`_h.dat`）或 `thumb`（`_t.dat`）。
    variant: &'static str,
    file_bytes: u64,
    stream_bytes: u64,
    width: u64,
    height: u64,
    /// `420`、`422`、`444` 或 `gray`，取自 JPEG；认不出时为 `other`，读不到 JPEG 的尺寸时为 `unread`。
    chroma: &'static str,
    /// 第一个 SPS 的 `general_profile_idc`（1 为 Main，2 为 Main 10，3 为 Main Still Picture，4 为范围扩展）。
    profile: Option<u8>,
}

/// 基线 JPEG 的（高，宽，色度），取自它的 SOF0 段。
fn jpeg_shape(jpg: &[u8]) -> Option<(u64, u64, &'static str)> {
    let sof = jpg.windows(2).position(|w| w == [0xFF, 0xC0])? + 2;
    let seg = jpg.get(sof..sof + 12)?;
    let height = u64::from(u16::from_be_bytes([seg[3], seg[4]]));
    let width = u64::from(u16::from_be_bytes([seg[5], seg[6]]));
    let chroma = match (seg[7], seg[9]) {
        (1, _) => "gray",
        (_, 0x22) => "420",
        (_, 0x21) => "422",
        (_, 0x11) => "444",
        _ => "other",
    };
    Some((height, width, chroma))
}

/// Annex-B 流中第一个 SPS 的 `general_profile_idc`。
fn profile_idc(stream: &[u8]) -> Option<u8> {
    let at = stream.windows(5).position(|w| w == [0, 0, 1, 0x42, 0x01])? + 5;
    Some(stream.get(at + 1)? & 0x1f)
}

fn examine(path: &Path, xor_key: u8, aes_key: Option<&[u8; 16]>) -> Outcome {
    let Ok(decrypted) = weflow_core::decrypt::decrypt_file(path, xor_key, aes_key) else {
        return Outcome::NotDecrypted;
    };
    let data = decrypted.data;
    if !img::is_wxgf(&data) {
        return Outcome::NotWxgf;
    }
    if img::wxgf_embedded_image(&data).is_some() {
        return Outcome::Embedded;
    }
    let candidates = img::wxgf_hevc_candidates(&data);
    let mut first_failure = None;
    for (k, (_, stream)) in candidates.iter().enumerate() {
        let start = Instant::now();
        match hevc::decode_to_jpeg(stream) {
            Ok(jpg) => {
                let took = start.elapsed();
                let stem = path.file_stem().map(|s| s.to_string_lossy().to_string());
                let variant = match stem.as_deref() {
                    Some(s) if s.ends_with("_h") => "hd",
                    Some(s) if s.ends_with("_t") => "thumb",
                    _ => "normal",
                };
                let (height, width, chroma) = jpeg_shape(&jpg).unwrap_or((0, 0, "unread"));
                return Outcome::Decoded {
                    candidate: k,
                    jpeg: Sha256::digest(&jpg).into(),
                    samples: hevc::coded_luma_samples(stream),
                    took,
                    shape: Shape {
                        variant,
                        file_bytes: std::fs::metadata(path).map_or(0, |m| m.len()),
                        stream_bytes: stream.len() as u64,
                        width,
                        height,
                        chroma,
                        profile: profile_idc(stream),
                    },
                };
            }
            Err(e) => {
                first_failure.get_or_insert(e);
            }
        }
    }
    first_failure.map_or(Outcome::NoCandidate, Outcome::Failed)
}

#[derive(Default)]
struct Tally {
    files: usize,
    not_decrypted: usize,
    not_wxgf: usize,
    embedded: usize,
    decoded: usize,
    by_candidate: BTreeMap<usize, usize>,
    no_candidate: usize,
    failures: BTreeMap<String, usize>,
    max_samples: u64,
    times: Vec<Duration>,
    jpegs: Vec<[u8; 32]>,
    shapes: Vec<Shape>,
}

/// [`shapes`] 按 `.dat` 的大小分组时的分界，每组从一个分界到下一个。
const FILE_BUCKETS: &[u64] = &[
    0, 20_000, 50_000, 100_000, 200_000, 500_000, 1_000_000, 2_000_000,
];

/// `v` 的个数 `n`、中位数、第 10 和第 90 百分位数，以及最大值。
fn spread(mut v: Vec<u64>) -> serde_json::Value {
    v.sort_unstable();
    let at = |q: f64| {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "算的是列表的下标"
        )]
        v.get(((v.len().saturating_sub(1)) as f64 * q).round() as usize)
            .copied()
    };
    json!({"n": v.len(), "p10": at(0.1), "p50": at(0.5), "p90": at(0.9), "max": v.last()})
}

/// 解码出的图片按它是哪个文件、按 `.dat` 文件的大小分组汇总：大小、每千个亮度样本的比特数、色度和 profile。
/// 不含能区分各张图片的内容。
fn shapes(shapes: &[Shape]) -> serde_json::Value {
    let summary = |of: &[&Shape]| {
        let mut chroma: BTreeMap<&str, usize> = BTreeMap::new();
        let mut profiles: BTreeMap<String, usize> = BTreeMap::new();
        for s in of {
            *chroma.entry(s.chroma).or_default() += 1;
            *profiles
                .entry(s.profile.map_or("unread".to_string(), |p| p.to_string()))
                .or_default() += 1;
        }
        let luma = |s: &&Shape| s.width * s.height;
        json!({
            "file_bytes": spread(of.iter().map(|s| s.file_bytes).collect()),
            "stream_bytes": spread(of.iter().map(|s| s.stream_bytes).collect()),
            "luma_samples": spread(of.iter().map(luma).collect()),
            "long_side": spread(of.iter().map(|s| s.width.max(s.height)).collect()),
            "aspect_permille": spread(of.iter().map(|s| s.width.max(s.height) * 1000 / s.width.min(s.height).max(1)).collect()),
            "stream_bits_per_kilo_luma": spread(of.iter().map(|s| s.stream_bytes * 8000 / luma(s).max(1)).collect()),
            "stream_permille_of_file": spread(of.iter().map(|s| s.stream_bytes * 1000 / s.file_bytes.max(1)).collect()),
            "chroma": chroma,
            "profile_idc": profiles,
        })
    };
    let mut by_variant = serde_json::Map::new();
    for variant in ["normal", "hd", "thumb"] {
        let of: Vec<&Shape> = shapes.iter().filter(|s| s.variant == variant).collect();
        if !of.is_empty() {
            by_variant.insert(variant.to_string(), summary(&of));
        }
    }
    let mut by_file_bytes = serde_json::Map::new();
    for (i, from) in FILE_BUCKETS.iter().enumerate() {
        let to = FILE_BUCKETS.get(i + 1).copied().unwrap_or(u64::MAX);
        let of: Vec<&Shape> = shapes
            .iter()
            .filter(|s| (*from..to).contains(&s.file_bytes))
            .collect();
        by_file_bytes.insert(
            from.to_string(),
            json!({
                "n": of.len(),
                "luma_samples": spread(of.iter().map(|s| s.width * s.height).collect()),
                "stream_bits_per_kilo_luma": spread(of.iter().map(|s| s.stream_bytes * 8000 / (s.width * s.height).max(1)).collect()),
            }),
        );
    }
    json!({"by_variant": by_variant, "by_file_bytes_from": by_file_bytes})
}

fn main() -> Result<()> {
    let config_path = std::env::args()
        .nth(1)
        .context("usage: wxgf_coverage_probe <isolated config.json>")?;
    let config = ConfigStore::load(Path::new(&config_path))?;
    let profile = config.profile(None).context("no profile")?;
    let xor_key = profile
        .image_xor_key
        .and_then(|k| u8::try_from(k).ok())
        .context("no image XOR key configured")?;
    let aes_key = profile
        .image_aes_key
        .as_deref()
        .and_then(weflow_core::decrypt::parse_aes_key);
    let account = resolve_account_dir(
        profile.db_path.as_deref().unwrap_or(""),
        profile.wxid.as_deref().unwrap_or(""),
    );
    let files: Vec<PathBuf> = walkdir::WalkDir::new(account.join("msg").join("attach"))
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(walkdir::DirEntry::into_path)
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("dat")))
        .collect();

    let started = Instant::now();
    let tally = Mutex::new(Tally {
        files: files.len(),
        ..Tally::default()
    });
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let chunk = files.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for part in files.chunks(chunk) {
            let tally = &tally;
            let aes_key = aes_key.as_ref();
            s.spawn(move || {
                for path in part {
                    let outcome = examine(path, xor_key, aes_key);
                    let mut t = tally.lock().unwrap_or_else(PoisonError::into_inner);
                    match outcome {
                        Outcome::NotDecrypted => t.not_decrypted += 1,
                        Outcome::NotWxgf => t.not_wxgf += 1,
                        Outcome::Embedded => t.embedded += 1,
                        Outcome::NoCandidate => t.no_candidate += 1,
                        Outcome::Decoded {
                            candidate,
                            jpeg,
                            samples,
                            took,
                            shape,
                        } => {
                            t.decoded += 1;
                            *t.by_candidate.entry(candidate).or_default() += 1;
                            t.max_samples = t.max_samples.max(samples.unwrap_or(0));
                            t.times.push(took);
                            t.jpegs.push(jpeg);
                            t.shapes.push(shape);
                        }
                        Outcome::Failed(e) => *t.failures.entry(format!("{e:?}")).or_default() += 1,
                    }
                }
            });
        }
    });
    let mut t = tally.into_inner().unwrap_or_else(PoisonError::into_inner);
    t.times.sort();
    // 先排序，哈希就与线程找到它们的顺序无关：不显示任何图片就能比较两个构建
    t.jpegs.sort_unstable();
    let digest: String = Sha256::digest(t.jpegs.concat())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let ms = |percent: usize| {
        t.times
            .get(t.times.len().saturating_sub(1) * percent / 100)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "dat_files": t.files,
            "not_decrypted": t.not_decrypted,
            "not_wxgf": t.not_wxgf,
            "wxgf_with_embedded_image": t.embedded,
            "wxgf_decoded": t.decoded,
            "decoded_by_candidate_index": t.by_candidate,
            "wxgf_without_candidate_stream": t.no_candidate,
            "wxgf_not_decoded_by_reason": t.failures,
            "largest_decoded_luma_samples": t.max_samples,
            "decoded_jpegs_sha256": digest,
            "decode_ms": { "median": ms(50), "p99": ms(99), "max": ms(100) },
            "decoded_shapes": shapes(&t.shapes),
            "threads": threads,
            "elapsed_s": started.elapsed().as_secs_f64(),
        }))?
    );
    Ok(())
}
