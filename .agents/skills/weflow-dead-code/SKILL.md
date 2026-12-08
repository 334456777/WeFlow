---
name: weflow-dead-code
description: 查找和删除 WeFlow 的死代码：库 crate 里没有调用方的公开项（pub 改 pub(crate)、加 #[deprecated] 找使用位置）、只在部分平台或架构编译的项、pub enum 的变体、Cargo 依赖的包名与库名、WebUI 走不到的代码、导出项、CSS 类名和不在 tsconfig 里的脚本、命令 API 的路由，以及删之前核对有意保留的项。全仓库查死代码、删没有调用方的代码或走不到的分支时使用。
---

# 查找和删除死代码

删除在自己的 worktree 和分支上做，开 PR 到合并的步骤见 [weflow-pr](../weflow-pr/SKILL.md)。下面为了查找而做的改动（把 `pub` 全改成 `pub(crate)`、加 `#[deprecated]`）只做在用完即删的副本里（`git worktree add --detach`），每份副本用自己的 `CARGO_TARGET_DIR`（见 [CLAUDE.md](../../../CLAUDE.md#代码与工作副本) 的「代码与工作副本」），不提交。

## Rust

clippy 的 `-D warnings` 已经报出私有项和 `pub(crate)` 项里的死代码，下面几类编译器不报，要另外查。

### 库 crate 的公开项

1. 在一份副本里把这个 crate 的 `pub` 全改成 `pub(crate)`（批量的机械替换，可以用脚本），运行 `cargo check -p <crate> --lib`，报为未使用的就是 crate 自己用不到的公开项。
2. 在另一份副本里给这些项加 `#[deprecated(note = "ID<n>")]`（每项一个编号），运行 `cargo check --workspace --all-targets`。弃用警告按编译器的解析给出每一项在生产代码、测试和示例里的使用位置，同名的项不会混在一起，比按名字搜准确。只在其他平台编译的代码里的使用位置，本机的编译器看不到：对其他平台的目标也各运行一次（Windows 上检查 macOS 的两个目标、在 WSL 里检查 Linux，见 [weflow-cross-platform](../weflow-cross-platform/SKILL.md)），Linux 和 Windows 的 arm64 按[下一节](#只在部分平台或架构编译的项)查调用方。
3. 按使用位置处理：
   - 哪里都没用到的删掉。
   - 只在本 crate 的单元测试里用到的收紧可见性，或者放进 `#[cfg(test)]`。
   - 集成测试和示例各自是一个 crate，它们用到的项只能保持 `pub`：先按下面的[「删之前」](#删之前)看是不是有意保留的测试入口。
4. 改完从第 1 步再查一遍：删掉一项后，只被它用到的项也会变成死代码。

### 只在部分平台或架构编译的项

`#[cfg(target_os = …)]`、`#[cfg(target_arch = …)]` 下的项只在对应的目标上编译，本机的编译器既看不到它们，也看不到它们的调用方：

- 按名字找出调用方，逐个查。
- 按 [weflow-cross-platform](../weflow-cross-platform/SKILL.md) 在各个平台上跑 clippy，Windows 上也能检查 macOS 的两个目标。
- CI 不编译 Linux 和 Windows 的 arm64（只有 `release.yml` 编译它们），只在这两种目标上编译的代码只能按调用方查。

### `pub enum` 的变体

公开枚举的变体没有人构造时编译器也不报，单独筛一遍：按名字找构造每个变体的地方，只出现在 `match` 里、从不构造的变体对应走不到的分支。由 serde 反序列化得到的变体（契约、配置）在代码里看不到构造的地方，不算没用到。

### Cargo 依赖

按库名在代码里搜，不按包名：两者可以不同（`md-5` 的库名是 `md5`），包名里的 `-` 在代码里写成 `_`。

## WebUI（`web/`）

- 走不到的代码和没用到的标签：在 `web/` 下运行 `bun --bun tsc --noEmit --allowUnreachableCode false --allowUnusedLabels false`。`tsconfig.json` 已开 `noUnusedLocals` 和 `noUnusedParameters`，这两项不用另加。
- 导出项：tsc 不报没有人导入的导出项。按名字跨文件统计每个导出项在其他文件里出现的次数，生成的 `src/api/contract.gen.ts` 不算在内。
- CSS 类名：每个类名对照脚本（`.ts`、`.tsx`）里的字符串查有没有用到。用模板字符串或拼接生成的类名搜不到全名，会被误报成没用到，删之前看一遍拼接类名的地方。
- `tsconfig.json` 的 `include` 逐个列出 `scripts/` 下检查的文件，不在里面的脚本（如 `scripts/dev.mjs`）tsc 不检查，要单独看。

## 命令 API 的路由

判断某条路由在不在、处理它的代码是不是死代码，用 `weflow serve` 实际返回的 `/openapi.json`，不用 `web/contract/openapi.json` 的快照，取法见 [weflow-contract](../weflow-contract/SKILL.md#坑)。

## 删之前

先看这一项的文档注释、`git log -S <名字>` 和对应的 issue，弄清为什么加它。有的项没有调用方、在生产代码里走不到，也是有意保留的，不删。例如：

- `weflow-native` 的 `msg_row::odd_cell_count`：诊断用的计数器，读到整数列里存了其他类型的单元格时计数。
- `weflow-core` 的 `group_members_full`：只被端到端测试调用的测试入口。
- `.github/scripts/bench.py` 的 `env` 模式：手动查看基准的环境和环境键。
- `.github/scripts/release-changelog.sh` 识别「Merge pull request #N」的那一支：补发旧版本时才用到。
