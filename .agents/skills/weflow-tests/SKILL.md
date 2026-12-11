---
name: weflow-tests
description: 给 WeFlow 的 Rust 代码写测试：选哪一层、用合成账号写端到端测试（tests/common、fixture 缺表时怎样补）、TestDir 与绑定的顺序、性质测试（proptest、property_cases、PROPTEST_CASES）、假模型服务、Kani 证明（只在 Linux 或 WSL、先 ulimit -v）、用 cargo-fuzz 做模糊测试（fuzz/、种子语料、崩溃变成回归测试），以及测试辅助代码的 lint 和平台限定。写或改 Rust 测试、复现 bug、给解析或分页加性质测试、跑 Kani 或模糊测试时使用。
---

# 写 Rust 测试

测试的分层、合成账号、假模型服务、测试目录、性质测试和 Kani 的设计见 Wiki [测试与基准](https://github.com/334456777/WeFlow/wiki/测试与基准)，单个测试的命令见 [CLAUDE.md](../../../CLAUDE.md) 的「命令」。网页的测试见 [weflow-web-feature](../weflow-web-feature/SKILL.md#测试和检查)，serve 的测试见 [weflow-contract](../weflow-contract/SKILL.md#坑) 和 [weflow-cli-command](../weflow-cli-command/SKILL.md#测试)。

## 选哪一层

| 要测什么 | 写在哪里 |
|---|---|
| 一个函数的输入输出、解析、格式 | 被测函数所在模块的 `#[cfg(test)] mod tests` |
| 对任意输入都应成立的性质（分页、解密、解码、导出无损） | 同一个 `mod tests` 里的 proptest |
| 从加密数据库读到服务的结果 | `crates/weflow-core/tests/<领域>_e2e.rs`，用合成账号 |
| 运行中的 `weflow serve` | `crates/weflow-cli/tests/serve_api/` |
| 有界输入下的内存安全和算术 | `weflow-native` 的 `#[cfg(kani)] mod proofs` |

修 bug 时先写一个在修复前失败的测试，放在最低能复现它的那一层；修完查同类的位置，见 [CLAUDE.md](../../../CLAUDE.md) 的「修 bug」。

## 端到端测试和合成账号

- `tests/common` 提供 `mock_hub`（标准账号）、`custom_hub`（在闭包里用 `Fixture` 自己建库）、`hub_for_account` 等。标准账号不够用时用 `custom_hub`，不改 `Fixture::standard`：别的测试依赖它的内容。
- 合成账号缺少要测的表或列时，在 `weflow_native::fixture` 里加 `XxxSpec` 和建库的方法（参照 `session_db`、`message_shard`），表结构照真实账号的写，可以先用 `schema_probe` 查，见 [weflow-real-account](../weflow-real-account/SKILL.md#调研表结构)。网页开发和冒烟测试用的合成账号也要用到时，同步改 `crates/weflow-cli/examples/dev_account.rs`。
- 返回账号或 hub 的辅助函数把 `TestDir` 放在元组第一位：`let (root, hub) = common::mock_hub("tag")`。后绑定的变量先被丢弃，所以 hub 先关闭打开的文件，目录后删除；反过来写在 Windows 上会删不掉目录。
- 程序的语言（`weflow_core::locale`）在一个进程里只能设一次，`tests/common` 建 hub 时设成英文：测中文界面的输出另写一个测试程序（如 `tests/export_zh_e2e.rs`），在建任何 hub 之前设成中文。
- 要写文件时用 `TestDir` 或 `common::temp_dir` 建自己的目录，不自己拼 `std::env::temp_dir()` 下的路径。要看测试留下的文件时设 `WEFLOW_KEEP_TEST_DIRS`，看完手动删除。
- `TestDir` 不放进静态变量（`LazyLock`、`OnceLock`、`thread_local!`）：静态变量不会被丢弃，每运行一次就在临时目录里留下一个，`weflow-native` 的 `tests/test_dirs.rs` 检查。性质测试的用例要共用一个账号时，在 `#[test]` 函数里建账号，用 `proptest::test_runner::TestRunner::new(crate::property_cases(n))` 跑用例（参照 `report/footprint.rs` 的 `any_mention_list_names_the_owner_or_does_not`）。
- 测 AI 见解和模型接口时，用 `weflow_fake_model::FakeModel::start()` 在进程内启动假模型服务，用模型名切换场景（限流、过载、拒绝回答等），场景表见 Wiki [测试与基准#假模型服务](https://github.com/334456777/WeFlow/wiki/测试与基准#假模型服务)。不连真实的模型服务。

## 性质测试

- 测试名以 `any_` 开头，写成一句断言（如 `any_page_decrypts_to_its_plain_bytes`）。
- 用 `#![proptest_config(crate::property_cases(<用例数>))]` 设用例数：CI 用这个较小的数，本地设 `PROPTEST_CASES` 调高。
- 失败时打印缩小后的最小输入，但不写回源码目录：要保留这个用例，把它写成一个普通的单元测试。

## Kani 证明

- 只能在 Linux 或 macOS 上运行，Windows 上在 WSL 里运行（target 目录放在 WSL 自己的磁盘上，见 [weflow-cross-platform](../weflow-cross-platform/SKILL.md#windows-上用-wsl)）。不在 CI 中运行。
- 运行前必须先 `ulimit -v <KB>`，按机器内存的一半左右限制：CBMC 的问题规模失控时会占用几十 GB 内存。

  ```sh
  ulimit -v <KB>
  cargo kani -p weflow-native --lib
  ```

  全部证明约 9 分钟；只跑一个时加 `--harness <名字>`。
- 每个证明的输入上限写在它的注释里；`#[kani::unwind(n)]` 要比循环的最大次数多 1。加了新证明后在 Wiki [测试与基准#Kani 证明](https://github.com/334456777/WeFlow/wiki/测试与基准#kani-证明)的覆盖范围里补上。

## 模糊测试

[`fuzz/`](../../../fuzz/Cargo.toml) 是 cargo-fuzz 的目标，每个目标是 `fuzz_targets/` 下的一个文件，开头的 `//!` 写明输入的格式和检查的性质。

- 只能在 Linux 或 macOS 上运行，Windows 上在 WSL 里运行。CI 不运行它，只在 Linux 的 `make ci` 之后编译（[`ci.yml`](../../../.github/workflows/ci.yml) 的 `Check the fuzz targets`，[#1573](https://github.com/334456777/WeFlow/issues/1573)）：改了它用到的接口、或根目录的依赖变了而 `fuzz/Cargo.lock` 没有同步，在那里报告。本地的检查命令相同：`RUSTFLAGS="--cfg fuzzing" cargo check --locked --manifest-path fuzz/Cargo.toml --all-targets`，Windows 上在 WSL 里运行。WSL 里把仓库复制到 WSL 自己的磁盘上再编译（见 [weflow-cross-platform](../weflow-cross-platform/SKILL.md#windows-上用-wsl)），命令前加 `RUSTC_WRAPPER=`。
- `fuzz/` 是单独的工作区：命令都在 `fuzz/` 下运行，rustup 才会用 `fuzz/rust-toolchain.toml` 的 nightly（在仓库根目录运行时用的是稳定版，`-Zsanitizer` 报错）。第一次运行前 `cargo install cargo-fuzz --locked`。
- 种子语料由 `cargo run --release --example seeds` 生成，写到 `fuzz/corpus/<目标>/seed-*`：来自基准账号的生成器和测试数据，不放真实数据。语料和崩溃的输入（`fuzz/artifacts/`）不进仓库。

  ```sh
  cd fuzz
  cargo run --release --example seeds
  cargo fuzz list
  cargo fuzz run <目标> -- -max_total_time=600
  ```

  几个目标可以同时各开一个进程运行（先 `cargo fuzz build`，否则它们互相等编译的锁）。精简语料用 `cargo fuzz cmin <目标>`。
- 默认的构建带溢出检查和调试断言，跑到第一个崩溃就停。崩溃在别处修、暂时修不了时，加 `-fork=2 -ignore_crashes=1` 继续找别的崩溃；要知道发布的构建会不会崩溃，加 `-O`（没有溢出检查，与发布的相同，用单独的 `--target-dir`）。
- 跑出崩溃时：`cargo fuzz run <目标> artifacts/<目标>/crash-…` 复现（加 `RUST_BACKTRACE=1`），`cargo fuzz tmin <目标> <文件>` 缩小输入，再确认缩小后的输入仍在同一处崩溃。把缩小后的字节写成被测函数所在模块的普通 `#[test]`（Windows 上也能运行）再修；不属于手上工作或出在依赖里的，建 `bug` 标签的 issue，写上输入的十六进制。
- 改了 `fuzz/` 后用稳定版的 clippy 检查，`fuzzing` 模块要设了 `cfg(fuzzing)` 才编译：`RUSTFLAGS="--cfg fuzzing" cargo +<根目录的版本> clippy --target-dir <另一个目录> --all-targets -- -D warnings`。
- 目标只能用公开的接口；要用模块内部的函数时，加到 `weflow-native` 的 `fuzzing` 模块里转交，它只在 `cfg(fuzzing)` 下编译，普通构建的接口不变。
- `fuzz/Cargo.toml` 的 `[patch.crates-io]` 与根目录的相同，`fuzz/Cargo.lock` 单独记录依赖的版本：根目录的补丁或依赖变了时同步改这两个文件，否则模糊测试用的是另一份依赖。
- 内置的 C 代码（SILK SDK、SQLite、zstd）没有插桩：libFuzzer 看不到其中的覆盖，AddressSanitizer 也不检查它们的内存访问，只有让进程崩溃的输入才会报告。

## lint 和平台

- 集成测试、示例和构建脚本各自是一个 crate，开头要有 `//!`（`missing_docs`）。
- `unwrap`、`expect` 只在 `#[test]` 函数和 `#[cfg(test)]` 模块里允许（[`clippy.toml`](../../../clippy.toml)）。`tests/common` 这类辅助模块里的普通函数不算测试，要在模块开头写 `#![expect(clippy::unwrap_used, reason = "…")]`。
- 开头写了 `#![cfg(...)]` 的测试文件只在部分平台编译（如 `insight_e2e.rs` 只在 Linux），改了它用到的接口要在那个平台上编译，见 [weflow-cross-platform](../weflow-cross-platform/SKILL.md)。
- 测试依赖路径分隔符、`cfg!(windows)` 或符号链接时，也要在另一个平台上运行一次。
