# repovec — 给 git 仓库构建向量空间

把一个 git 仓库的代码按语法结构切块、生成 embedding，存进**一个 SQLite 文件**（默认 `.git/repovec.db`，不污染仓库）。之后可以用自然语言（中英文都行）做语义检索，也可以当 RAG 的检索层用。

- **按语法切块**：tree-sitter 解析 40+ 种语言，块边界落在函数 / impl / class 上；每块带“所在位置”面包屑（如 `impl Store > pub fn search(...)`）一起嵌入
- **增量更新**：以 git blob 哈希判断变化，只重新嵌入改过的文件；删掉的文件自动清理；中途中断下次接着跑
- **混合检索**：向量相似度 + FTS5 trigram 关键词（能搜标识符子串），RRF 融合
- **可选索引提交历史**：`--commits N` 把最近 N 条 commit message + 改动文件列表也放进向量空间
- **embedding 后端可换**：本地 sentence-transformers（默认 `BAAI/bge-m3`）、任何 OpenAI 兼容接口（Ollama / LM Studio / vLLM / 硅基流动 / OpenAI）
- **可视化**：导出到 TensorBoard Embedding Projector 看整个仓库的向量空间

## 安装

```bash
pip install -e ".[st]"     # 本地跑模型（带 sentence-transformers）
pip install -e .           # 只用 Ollama / API 时，不装 torch
```

依赖：Python ≥ 3.9、git、`numpy`、`sqlite-vec`、`tree-sitter-language-pack`。

## 快速开始

```bash
cd ~/code/WeFlow
repovec index                              # 第一次全量，之后每次只处理变更
repovec search "导出聊天记录为 HTML 的模板在哪"
repovec search "retry with backoff" --lang rust -k 5
repovec search "数据库解密" --path 'crates/weflow-core/*' --json   # JSON 给脚本 / LLM 用
repovec stats
```

用 Ollama（推荐在 Mac 上跑，速度快很多）：

```bash
ollama pull bge-m3
repovec index --backend openai --model bge-m3            # 默认连 http://localhost:11434/v1
# 树莓派上建索引、Mac 上算向量：
repovec index --backend openai --model bge-m3 --base-url http://<mac 的 IP>:11434/v1
```

设置会存进索引里，之后不用再写一遍：

- 后端、模型、接口地址：`repovec search` 和增量 `repovec index` 自动沿用。换模型要加 `--rebuild`（不同模型的向量不能混用）
- `--include / --exclude / --commits / --max-chars` 等选择和切块参数：下次不带参数的 `repovec index` 沿用上次的值，适合放进 git hook。想改就重新传，`--include '*'` 恢复为整个仓库

## 选模型 / 在哪跑

| 方案 | 特点 |
|---|---|
| `BAAI/bge-m3`（默认） | 中英文 + 代码都可以，1024 维，8k 上下文；模型 2.2GB，**纯 CPU 很慢** |
| Ollama `bge-m3` | 同一个模型，Mac（Apple Silicon）上快得多，树莓派可远程调用 |
| `Qwen/Qwen3-Embedding-0.6B` | 多语言 + 代码检索更强，体积与 bge-m3 相近 |
| `jinaai/jina-embeddings-v2-base-code` | 代码专用、小（161M），英文查询为主；需要 `--trust-remote-code` |
| `intfloat/multilingual-e5-small` | 小而快（118M，384 维），中文可用，代码效果一般；前缀自动加 |

实测参考（WeFlow 仓库）：

- 全仓库 682 个文件切成 5350 块，切块本身约 7 秒
- bge-m3 在 2 核云 CPU 上约 0.5 块/秒：`weflow-cli/src` 的 515 块 + 150 条提交用了 20 分钟，全仓库要 3 小时左右。所以大仓库请在 GPU / Apple Silicon 上跑（`mps` 自动识别）或者用 Ollama
- 改一个文件后的增量更新约 12 秒，其中约 7 秒是加载模型；没有变更时 0.2 秒内结束（不加载模型），放进 git hook 不拖慢提交
- 检索：每次查询 150–250 ms；5 万块 × 1024 维的暴力扫描约 0.2 秒
- 中文问题搜英文代码：能找到，但排名比英文提问靠后（例如“获取微信数据库的解密密钥”把 `commands/key.rs` 排在第 4，同义的英文提问排第 1）。要精确定位时用英文提问效果更好，或者试试 Qwen3-Embedding

## 命令

```
repovec index [REPO] [--rev HEAD | --worktree] [--include GLOB] [--exclude GLOB]
              [--commits N] [--max-chars 2000] [--min-chars 300] [--rebuild]
              [--backend st|openai|hash] [--model M] [--base-url URL] [--device cpu|cuda|mps]
repovec search QUERY... [-C REPO] [-k 8] [--mode hybrid|vector|fts] [--kind code|commit|all]
               [--lang rust] [--path 'web/*'] [--json] [--full] [-q]
repovec stats [REPO]
repovec export [REPO] [--out DIR] [--format tsv|npy]
```

- `--rev`：索引某个提交 / 分支 / tag（默认 HEAD，只看已提交内容）
- `--worktree`：索引磁盘上的当前文件，包括未提交的改动和未被忽略的新文件
- `--kind`：默认只搜代码；`commit` 只搜提交记录（需要先 `index --commits N`），`all` 两者一起
- 默认跳过：二进制 / 图片 / 音视频、lock 文件、LICENSE、> 512KB 的文件、> 64KB 的 json/yaml/csv、压缩过的 js/css/html，以及 `node_modules vendor third_party dist build target` 等目录（`--no-default-excludes` 关掉）
- 仓库根目录放一个 `.repovecignore`（一行一个 glob）可以长期排除某些路径

### 提交后自动更新

```sh
# .git/hooks/post-commit（也可以复制成 post-merge / post-checkout），记得 chmod +x
#!/bin/sh
(repovec index >/dev/null 2>&1 &)
```

同一个索引同时只会有一个更新进程，重复触发的会直接退出。

## 给 AI 用：MCP 服务

`repovec mcp` 是 stdio MCP 服务，提供一个 `search` 工具。模型在第一次搜索时加载（GPU 上约 10 秒），之后每次查询约 0.1 秒，空闲 `--idle-secs`（默认 900）秒后卸载；每次搜索前最多每分钟检查一次 `--rev` 是否前进，前进了就在进程内增量更新索引，不需要 git hook。

```bash
pip install -e ".[st,mcp]"
claude mcp add --scope user weflow-code -e HF_HUB_OFFLINE=1 -- repovec mcp -C <仓库路径> --rev origin/main --name WeFlow
```

- `REPOVEC_GRAMMAR_DIR`：tree-sitter 语法文件的缓存目录（tree-sitter-language-pack 1.x 在第一次用到某种语言时联网下载语法）；语法加载失败时会在 stderr 打警告，并退回按行切块
- `HF_HOME`：模型缓存目录；模型下载完后设 `HF_HUB_OFFLINE=1`，启动时不再联网
- CUDA 上自动用半精度

## Python API（接到自己的 RAG 里）

```python
import os
from repovec import RepoIndex

idx = RepoIndex(os.path.expanduser("~/code/WeFlow"))   # 自动读取索引里保存的模型设置
idx.build()                               # 增量更新
for h in idx.search("消息去重逻辑", k=5):
    print(h.path, h.start_line, h.end_line, h.score)
    print(h.content)                      # 原始代码块，可直接拼进 prompt
```

`Hit` 字段：`path kind lang start_line end_line context symbols content score vec_score fts_rank`。

## 看看向量空间长什么样

```bash
repovec export --out weflow-vec           # 生成 vectors.tsv + metadata.tsv
```

打开 <https://projector.tensorflow.org> → Load，分别上传两个文件，用 PCA / UMAP / t-SNE 看，按 `dir` 或 `lang` 上色，能看到各个 crate / 模块自己聚成团。`--format npy` 导出 numpy 矩阵 + jsonl 元数据，方便自己做聚类分析。

## 实现说明

**切块**：sibling 节点贪心打包到 `max_chars` 以内；单个节点太大就递归进它的子节点；过小的相邻块再合并（`min_chars`）。块按整行对齐、互不重叠、覆盖整个文件。Markdown 按标题层级切，面包屑是标题路径。解析失败或不认识的语言退化成按空行切的行窗口。

**嵌入文本** = `File: 路径` + `Scope: 面包屑` + 代码本身。展示和关键词检索用原始代码。

**存储**（一个 SQLite 文件）：

| 表 | 内容 |
|---|---|
| `files` | 路径 → blob 哈希（增量更新的依据） |
| `chunks` | 路径、行号、面包屑、符号、代码 |
| `vectors` | float32 向量（已归一化） |
| `chunks_fts` | FTS5 trigram 索引（外部内容表，触发器同步） |
| `meta` | 模型、维度、切块参数、最后索引的提交 |

向量检索优先用 sqlite-vec 的 C 函数，加载不了扩展（比如某些 macOS 自带 Python）时自动退回 numpy，同一个 db 文件在哪都能用。检索是精确的暴力扫描，几万块以内都是毫秒到百毫秒级。

**混合排序**：向量 top-N 与 BM25 top-N 做 Reciprocal Rank Fusion（k=60）。中文自然语言问题主要靠向量；精确的函数名、报错字符串主要靠关键词。

## 测试

```bash
pip install -e ".[test]" && pytest -q     # 用离线 hash 后端，不需要下载模型
```
