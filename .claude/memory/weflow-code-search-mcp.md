---
name: weflow-code-search-mcp
description: 维护期间本机用的语义代码搜索 MCP（weflow-code，工具 mcp__weflow-code__search）：向量加 BM25 的混合检索、何时用、实测效果；工具 repovec 只在本机，不在仓库里
metadata:
  type: reference
---

维护期间本机用一个自己写的工具 repovec 给仓库建了向量索引，注册为用户级 MCP 服务 `weflow-code`，工具 `mcp__weflow-code__search`。repovec 不在仓库里（维护者 2026-12-01 决定只在本机用），没有它时这个工具不存在，直接用 Grep。

**何时用**：不知道标识符的概念问题（「群昵称的规则在哪」「任务中心怎么丢掉旧列表」），英文提问略好，中文也行；`path`（GLOB，如 `web/src/*`）、`lang`、`kind=commit`（提交记录，适合「为什么这样改」）可以缩小范围。查确切的标识符、报错文字、正则仍用 Grep。结果的行号是 origin/main 的，改之前打开文件确认。

**实测**（22 个真实问题）：混合检索前 3 名命中 18/22、前 10 名 22/22、MRR 0.68；每次查询约 0.1 秒，每个会话第一次搜索要加载模型约 10 秒；Grep 按自然关键词会命中 2～70 个文件。

**做法**：bge-m3 嵌入（GPU 半精度），tree-sitter 按语法切块，索引存在 `.git/repovec.db`（SQLite），服务每次搜索前最多每分钟检查一次 origin/main，前进了就在进程内增量更新；空闲 15 分钟卸载模型。`database is locked` 多半是已结束会话留下的孤儿服务进程占着写锁。
