---
name: upstream-forks
description: 用 [patch.crates-io] 固定在 fork 上的 heic-rs 与 sha2：fork 上的分支、提给上游的两项（heic-rs#18 提速、范围检查的私下报告）与它们停下时的状态，以及换回 crates.io 的条件
metadata:
  type: project
---

固定的提交写在根 `Cargo.toml` 的 `[patch.crates-io]`（heic-rs d65a571，含 #1552 的范围检查 #1545；sha2 e717fee），`fuzz/Cargo.toml` 要同步（CLAUDE.md 已写）。换回 crates.io 的步骤和「fork 上有不向上游提交的改动时先问维护者」见 skill `weflow-upgrade`。

## heic-rs

fork `334456777/heic-rs`，分支 `perf/hevc-decode-speed`：在 4:2:2、4:4:4 帧内解码的修复（分支 `fix/hevc-rext-chroma-intra`，#559、#560）之上叠了提速（#1118、#1123、#1181）和范围检查（#1545）。

- 4:2:2、4:4:4 的修复：上游 PR https://github.com/tbraun96/heic-rs/pull/15 已于 2026-11-20 合并，crates.io 的 0.1.5 已发布（是否含全部修复没有核对）。
- 提速中不含 `unsafe` 的部分：分支 `perf/hevc-safe-decode`，上游 PR https://github.com/tbraun96/heic-rs/pull/18 ，2026-12-04 时等审查。
- 范围检查：2026-12-04 按上游的 SECURITY.md 私下报告，附了移到上游最新 `main` 的补丁（本地分支 `fix/hevc-syntax-ranges`，没有推送）；fork 的 d65a571 里同样的检查已经公开。
- 不提给上游的：亮度去块的 SSE2 和随它提高的 MSRV（1.87）。上游不收 `unsafe`、MSRV 1.85、每个 .rs 最多 250 行；换回 crates.io 后失去这一项（真实 WXGF 上约占 heic-rs 全部函数时间的 4.6%）。
- 上游示例文件的耗时（单线程，ms，上游 main / 不含 SSE2 / fork d65a571）：photo-2048 46.3 / 37.1 / 36.6，checker-1024 8.8 / 7.0 / 7.0，gradient-512 3.3 / 2.7 / 2.8，grid-422-10bit 1.11 / 0.96 / 0.95。
- 几个 heic-rs 的 worktree 不能共用 `CARGO_TARGET_DIR`：cargo 会把另一个当成没改过。`cargo +1.87` 会自动下载工具链，查完要 `rustup toolchain uninstall`。
- rust_h265 仍保留（0.4.0），只管 heic-rs 没实现的 Rext 工具。

上游发版满 3 天后才能换回：根 `Cargo.toml` 和 `fuzz/Cargo.toml` 的 `rev` 一起改，同步 Wiki「发布与 CI」#第三方依赖补丁；换回之前在真实账号上核对 `decoded_jpegs_sha256`，并测一次 WXGF 的 CPU 时间。

## sha2

fork `334456777/hashes`，分支 `weflow/sha2-0.11.1-avx2-bmi`（#535、#577、#608）：运行时选用的 SHA-512 AVX2 后端同时启用 BMI1/BMI2。上游 RustCrypto/hashes#940 已于 2026-11-09 合并，列在 0.11.2 下；2026-11-19 时 crates.io 仍是 0.11.1。

WeFlow 已停止更新（[[project-status]]），这两项不会再由维护者跟进。
