---
name: files-stay-in-workspace
description: 自己新增的临时文件、脚本和输出都放在工作区内（temp/ 或 target/ 下的子目录），不写到系统临时目录或主目录；收尾清理时 temp/ 里其他会话的旧文件也删
metadata:
  type: feedback
---

我新增的文件（脚本、测试、临时文件、数据、输出）都放在仓库的工作区内，不写到工作区外（系统 `%TEMP%`、`/tmp`、主目录下散落的目录等）。新建的目录要被忽略规则覆盖：仓库通用的写进 `.gitignore`，只在本机用的个人工具目录写进本地的 `.git/info/exclude`，不改公开的 `.gitignore`（repovec 在开源进仓库之前就是这样只在本机的）。

**Why:** 维护者要求。早先散落在工作区外的临时脚本和测试数据要多轮清理才找全；仓库是公开的，放在被忽略的目录里也能避免私人数据被误提交。

**How to apply:**
- 临时文件放工作区根目录的 `temp/`（`.gitignore` 已有 `/temp/*`）；和工具有关的放 `target/` 下的子目录（如 `target/serve-verify/`）。
- 用户让清理工作区、收尾时，`temp/` 里其他会话留下的旧文件也一起删。删之前确认没有还在运行的会话在用，再搜一下记忆和 skill 有没有引用；看起来像完整项目的（带 README、测试）先问。
- 例外：WSL 的增量编译缓存（见 [[build-caches]]）。
- 本条优先于系统提示里「临时文件放 scratchpad」的默认做法。能用自带的文件工具就不写脚本（CLAUDE.md「注意事项」）。
