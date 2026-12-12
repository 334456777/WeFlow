<!-- WeFlow 维护期间 Claude Code 项目记忆的公开版本（截至 2026-12-12，已去掉本机路径和个人情况）。用法见 project-status.md。 -->

## 项目状态
- [WeFlow 已停止更新](project-status.md) — 最后一版 v8.2.0 与 WebUI 0.9.2（2026-12-12）；PR、Issue、基准 runner、计划任务、虚拟机都已关停；这份目录怎么用
- [fork 依赖](upstream-forks.md) — heic-rs、sha2 固定在 fork 上；提给上游的两项停下时的状态；换回 crates.io 的条件

## 沟通与工作方式
- [回复一律用中文](reply-in-chinese.md) — 包括进度说明、回合末总结和 wrap_up；压缩后最容易漂移成英文
- [停顿处用 PushNotification 通知](notify-on-stop.md) — 真正停下才通知、小事自己决定；汇报写在正文，通知只一行
- [文件限制在工作区内](files-stay-in-workspace.md) — 临时文件放工作区 temp/ 或 target/ 子目录；收尾时 temp 里其他会话的旧文件也删
- [同类清理一起改完，不逐处问](finish-cleanups-without-asking.md) — 按已定规则清理时查遍同类位置一并改
- [通用流程写进 skill](procedures-go-to-skills.md) — 正本 .agents/skills；记忆只留本机、个人、Claude Code 专用的做法
- [写 Rust 先加载 best-practices skill](rust-best-practices-skill.md) — 每次写或改 Rust 前加载并按清单检查
- [子代理同时最多一个](one-subagent-at-a-time.md) — 一个结束后再派下一个；已在跑的不中途停
- [PR 的 Auto-fix 直接开](auto-fix-on-by-default.md) — 开 PR 后 set_monitor 开 Auto-fix，不问；合并仍要逐个同意；自动合并后在后台等到合并再清理
- [独占测量时让其他会话暂停](exclusive-measurement-sessions.md) — SendMessage 请暂停、等空闲、测完通知继续

## 仓库与流程
- [修 bug 的智能体在 Claude Code 里的做法](bug-loop-in-claude-code.md) — 交 bug、自己当它时的循环、子代理、停止与归档；全仓库找 bug 的循环
- [云端会话做不了的事](cloud-branch-limits.md) — 只编译 Linux、推不了 Wiki、删不了分支、用不了 gh project
- [worktree 会话推 Wiki](worktree-session-wiki-push.md) — EnterWorktree 的会话只能对自己的 worktree 运行 git
- [每周整理记忆的计划任务](memory-weekly-task.md) — claude-memory-weekly.ps1 的两步、权限与 dontAsk、为什么只在登录时运行；已停用
- [2026-11 死代码审计](dead-code-audit-2026-11.md) — 做法在 skill weflow-dead-code，这里补有意保留的项

## 真实数据与验证
- [Windows 上的真实账号](real-account-windows.md) — 数据与配置的默认位置；流程见 weflow-real-account
- [WSL 里的 Linux 微信](linux-wechat-in-wsl.md) — 重启要用户点登录、root 模拟 sudo、WSLg 没有可用终端、~/.sys1og.conf 是微信建的
- [reims-vgpu 的 macOS 虚拟机](macos-vm-reims-vgpu.md) — 建机、QMP、SSH、关 SIP、压缩 qcow2、取钥、登录与同网络验证；Apple Silicon 在 #999

## 基准与本机环境
- [基准机器](bench-machine.md) — 配一台同样的性能测试机器：账户、runner、目录与权限、Defender、两个计划任务；2026-12-12 的关停步骤
- [编译缓存](build-caches.md) — target 联接、worktree 的 target、sccache 与 sccache-wrap、WSL 编译与压缩 vhdx
- [Windows 开发环境](windows-dev-environment.md) — scoop 工具、python 垫片、低完整性标签、TaskStop 留下子进程、ETW 与 sudo、卸载 ADK 弄坏 Rust 链接

## WebUI 与工具
- [远程开发页](remote-dev-page.md) — 默认只起 Vite 用示例数据，监听 0.0.0.0 的固定端口；合成账号要用户明确要求
- [WebUI 设计系统 artifact](weflow-design-system-artifact.md) — 地址与建法；不写 namespace、主题名带 Dark/Night、预览自己画表面
- [语义代码搜索 MCP](weflow-code-search-mcp.md) — 仓库的 repovec/ 提供；概念问题用它，标识符用 Grep
