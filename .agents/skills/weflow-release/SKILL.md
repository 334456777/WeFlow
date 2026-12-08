---
name: weflow-release
description: 发布 weflow 和 WebUI 的新版本（维护者）：定版本号并问要不要跑 bench、发版前在真实账号上对比上一版与这一版的 --json 输出、发版 PR、写发布说明（notes）并先给维护者确认、推送 web-v tag、运行 release.yml、发布后检查 PGO 训练的警告、给 Wiki 打 tag，以及维护 PGO 训练清单、补发旧版本和修改发版工作流时的坑。要发版、打 tag、发布 rc 或补发旧版本，或删改 CLI 参数和 API 必填参数时使用。
---

# 发版

步骤和原因见 Wiki [发布与 CI#发版步骤](https://github.com/334456777/WeFlow/wiki/发布与-CI#发版步骤)，版本号和 tag 的规则见 [CLAUDE.md](../../../CLAUDE.md) 的「版本与 tag」。下面是执行时要做的事和容易出错的地方。

## 先问维护者

1. 看现有的 tag、发布和上次发布以来的提交：`git tag --sort=-v:refname | head`、`gh release list`（Latest 与 rc 以它为准）、`git log <上一个 tag>..origin/main --oneline`。按 SemVer 判断升哪一位：删改命令、参数、配置键等不兼容的改动升主版本号。
2. 把版本号和理由告诉维护者，同时说明下面的「发版前对比」要在真实账号上跑，问这一版要不要跑 bench（`release.yml` 手动运行时的 `bench` 选项，默认不开），并附一句判断：这一版有没有明显影响性能的改动。确认后再继续。
3. API 版本：比较最新 `web-v*` tag 中 `web/package.json` 的 `weflow.apiVersion` 和 `origin/main` 上的 `API_VERSION`，规则见 CLAUDE.md。

## 发版前对比

每个碰后端的 PR 合并前单独验证过，但它们合在一起以后的行为，只有在发版前对比一次才看得到（[#1537](https://github.com/334456777/WeFlow/issues/1537)，Wiki [发布与 CI#发版步骤](https://github.com/334456777/WeFlow/wiki/发布与-CI#发版步骤) 的第 2 步）。开出发版 PR 之前，在本机的真实账号上做：

1. 编出上一个发布版（它的 tag）和这次要发布的 `origin/main` 两个二进制，各用单独的 `CARGO_TARGET_DIR`（[weflow-perf](../weflow-perf/SKILL.md#新旧二进制)）。
2. 按 [weflow-real-account](../weflow-real-account/SKILL.md#改动前后对比) 的禁忌和隔离的配置，用 `compare_commands.py` 跑 [`release_commands.txt`](../weflow-real-account/scripts/release_commands.txt)。导出再按同一节的第 4 步逐字节比较，至少各取一个会话导出 `json` 和 `html`。
3. 有不同的行先用旧二进制和它自己比几次：自己和自己也不同的是这条命令的结果不稳定，单独建 bug issue，不算这一版的差异。其余每一处不同都要对上这一版里的某个 PR（预期的改动）。对不上的当作 bug：建 issue、修好以后重新对比，再发版。
4. 汇总写进发版 PR 的正文：比较了几条、相同和不同的条数，每处不同对应哪个 PR。只写汇总。

## 发版 PR

- 改根 `Cargo.toml` 的 `[workspace.package] version`，运行 `cargo update -w` 刷新 `Cargo.lock`；有网页改动时改 `web/package.json` 的 `version`。
  - `fuzz/` 是单独的工作区，它的 `Cargo.lock` 也记着这几个 crate 的版本，`cargo update -w` 不改它：运行 `cargo update --manifest-path fuzz/Cargo.toml -p weflow-core -p weflow-native -p weflow-silk`，否则 CI 的「Check the fuzz targets」因 `--locked` 失败。
- 新网页依赖这一版 weflow 才有的功能或 API 时，把 `weflow.minBackendVersion` 提到这一版。在发版 PR 里改，不提前改：`main` 上编出的 weflow 报告的版本是 `X.Y.Z-N-g<提交>`，按 SemVer 比上一版 `X.Y.Z` 还小，提前改会让开发页和 `--ui-dir` 判定为不兼容。
- 开出 PR 后加 `Release` 标签，做法见 [weflow-issues](../weflow-issues/SKILL.md#标签)。历次的发版 PR 都带这个标签，查找时用 `gh pr list --state all --label Release`。
- 这个 PR 自己的 CI 全部通过后再合并，只改版本号的 PR 也一样：版本号会改变 `serve_api` 测试的行为（[#381](https://github.com/334456777/WeFlow/pull/381)）。

## 发布说明（notes）

`release.yml` 的 `notes` 放在更新日志的最前面，写什么见 Wiki [发布与 CI#发布说明](https://github.com/334456777/WeFlow/wiki/发布与-CI#发布说明)，措辞参照上一版（`gh release view <上一个 tag> --json body -q .body`）。

- 发版之前写好 `notes`，请维护者同意合并发版 PR 时把全文给维护者看。维护者确认或改过之后，运行 `release.yml` 时填的就是确认过的那一份。
- 不是指人的 `@` 写在反引号里（见 [weflow-issues](../weflow-issues/SKILL.md#写正文和评论)），否则同名的账号会被列进发布页的 Contributors。发布后手动修改发布说明时也一样。

## 发布

1. 在发版 PR 的合并提交上打附注 tag 并推送，`git cat-file -t` 应输出 `tag`；等 `web-release.yml` 完成。网页必须先于 weflow 发布。

   ```sh
   git tag -a web-vX.Y.Z -m "WeFlow WebUI X.Y.Z" <合并提交>
   git push origin web-vX.Y.Z
   ```

2. 运行 `release.yml`，tag 由 github-actions[bot] 建在 `main` 的最新提交上。`notes` 填维护者确认过的那一份（见上面的[发布说明](#发布说明notes)）。要跑 bench 时加 `-f bench=true`，`bench_base` 留空即与上一版比较。

   ```sh
   gh workflow run release.yml --ref main -f tag=vX.Y.Z -f notes="…"
   ```

3. 发布完成后，在各平台 `build` job 的日志里查 `PGO training run failed` 和 `PGO serve training` 两种警告：单条训练失败、`serve` 的某条读取路由没有被调用或每次回答都是空的，都只给警告，发布照常完成，那部分代码按冷代码优化。有就修训练清单。
4. 在 Wiki 仓库的最新提交上打与版本同名的附注 tag 并推送。

## PGO 训练清单

CLI 命令和参数写死在 `.github/scripts/pgo-build.sh`，`serve` 的读取路由由 `pgo-serve.py` 从 `/openapi.json` 自动取，必填参数按名字填写，会话列表 `sessions` 填合成账号的前 30 个会话。`bench.yml` 测的是普通编译版，发现不了训练清单的失效。

- `pgo-serve.py` 训练结束时检查覆盖：没有被调用的 GET 路由（需要的参数没有值，或媒体路由在账号里找不到有文件的消息）、每次回答都是空的路由，各发一条 `PGO serve training` 警告。不会被训练的路由登记在脚本的 `SKIPPED`，合成账号里本来就没有内容可读的路由登记在 `EMPTY_OK`，都写明原因；合成账号补上了相应的内容后，把它从 `EMPTY_OK` 去掉。
- 不带会话就回答空对象的 CLI 读取（`chat counts`、`chat statuses`、`chat export-stats`），`pgo-build.sh` 里要写上会话。`run` 只在命令失败时警告，不检查回答是不是空的。
- 删改 CLI 子命令或参数、改 `/api/` 路由必填参数的名字时，同步修改这两个脚本，并在本地运行一次，确认没有警告（Windows 上约 10 分钟）：

  ```sh
  bash .github/scripts/pgo-build.sh x86_64-pc-windows-msvc .exe
  ```

- 训练覆盖所有常用功能，不常用的功能可以少训练；会联网的功能（表情、朋友圈媒体和 HTML 的头像、AI）不进训练。

## 坑

- 补发旧版本、`null == false` 为真：见 Wiki [发布与 CI#补发旧版本](https://github.com/334456777/WeFlow/wiki/发布与-CI#补发旧版本)。改了发版的构建或检查，先用 `test.<名称>` 试跑（[发布与 CI#试跑](https://github.com/334456777/WeFlow/wiki/发布与-CI#试跑)）。
- `web-release.yml` 的「Check that the version is not published yet」只在 GHCR 明确回答没有这个版本时才放行：日志里出现 `cannot tell whether … is published` 说明查询本身出错（网络、登录、5xx，脚本已重试三次），看日志里 oras 的报错，处理后重新运行；此时没有推送任何东西。
- Windows 的 Git Bash 会把 `origin/x:.github/y`、`/users/...` 这类参数改写成本地路径：设 `MSYS_NO_PATHCONV=1`，`gh api` 的端点不以 `/` 开头。
- 「Write the changelog」一步失败并带有 `could not read … for the changelog` 的 `::error::` 时，是读某个 PR 的 GitHub 调用重试三次后仍失败（网络、限流、5xx），不是更新日志的内容有问题：稍后重新运行失败的作业。编号不是 PR（直接推送的提交标题以 issue 编号结尾）的会跳过，不算失败。
- `gh run download` 不覆盖已有的文件，重新下载前先清空目录。
- 推送历史 tag 又不想触发工作流时，先 `gh workflow disable Release`，推完再 `gh workflow enable Release`；禁用期间的事件直接丢弃。
