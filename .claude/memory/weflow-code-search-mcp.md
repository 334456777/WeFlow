---
name: weflow-code-search-mcp
description: 语义代码搜索 MCP（weflow-code，工具 mcp__weflow-code__search）：由仓库的 repovec/ 提供，向量加 BM25 的混合检索；何时用、实测效果、注册与排查
metadata:
  type: reference
---

仓库根目录的 `repovec/` 是给 git 仓库建向量索引的工具（维护期间只在本机用，2026-12-12 随项目停止更新开源进仓库）。按它的 README 安装、建索引，再注册为用户级 MCP 服务 `weflow-code`，就有工具 `mcp__weflow-code__search`。没有注册时这个工具不存在，直接用 Grep。

**何时用**：不知道标识符的概念问题（「群昵称的规则在哪」「任务中心怎么丢掉旧列表」），英文提问略好，中文也行；`path`（GLOB，如 `web/src/*`）、`lang`、`kind=commit`（提交记录，适合「为什么这样改」）可以缩小范围。查确切的标识符、报错文字、正则仍用 Grep。结果的行号是 origin/main 的，改之前打开文件确认。

**实测**（22 个真实问题）：混合检索前 3 名命中 18/22、前 10 名 22/22、MRR 0.68；每次查询约 0.1 秒，每个会话第一次搜索要加载模型约 10 秒；Grep 按自然关键词会命中 2～70 个文件。

**做法与排查**：bge-m3 嵌入（GPU 上半精度），tree-sitter 按语法切块，索引存在 `.git/repovec.db`（SQLite）。服务每次搜索前最多每分钟检查一次 origin/main，前进了就在进程内增量更新；空闲 15 分钟卸载模型。
- 虚拟环境（`repovec/.venv`）、模型缓存（`HF_HOME`）和语法缓存（`REPOVEC_GRAMMAR_DIR`）都在 `repovec/` 下被忽略的目录里；搬目录后要重新 `pip install -e` 生成 `repovec.exe`，并先停掉占用它的 MCP 进程、搬完重新 `claude mcp add`。
- 搜索失败时返回 `search failed: …` 和处理办法。先用 `repovec stats` 看 `last_rev` 是否落后 origin/main，再跑一次 `index`。`database is locked` 多半是已结束会话留下的孤儿服务进程占着写锁。沙箱里的 shell 写不了 `%TEMP%` 时 SQLite 会报 `unable to open database file`，所以用了 `temp_store=MEMORY`。
- 测试：在 `repovec/` 里 `.venv/Scripts/python -m pytest -q`（设 `REPOVEC_GRAMMAR_DIR`）。
