---
name: weflow-issues
description: 在 WeFlow 仓库建 issue、写 issue 与 PR 的正文和评论、加标签、建立依赖和 Development 关联、关闭 issue，以及在 GitHub Project「WeFlow」看板上添加条目、修改 Status 和 Priority、归档已关闭的旧条目的做法和坑。建或关 issue、给 issue 或 PR 加标签与关联、更新或清理看板、在 GitHub 上发评论时使用。
---

# Issue、标签与看板

什么情况要记 issue、看板各个 Status 和 Priority 的含义写在 [CLAUDE.md](../../../CLAUDE.md) 的「Issue 与看板」。标签、关联和看板需要维护者权限。

## 写正文和评论

- 用中文。裸链接两侧留空格，或写成 `[文字](url)`：GitHub 会把紧挨着的中文算进链接。
- 不是指人的 `@` 写在反引号里，如 CSS 的 `@layer`、npm 的 `@types/node`：GitHub 把代码之外的 `@名字` 当成提及，会通知同名的用户；出现在发布说明里时，同名的账号还会被列进发布页的 Contributors。标题也这样写，发版时标题会被写进发布说明。
- 公开的内容只写汇总和结论，隐私的规则见 CLAUDE.md 的「隐私」。
- 工作过程的材料（审计结果、基线、调研、基准数据）写进 issue 评论或 PR 正文，长内容放在 `<details>` 里，不在仓库里新增文档文件。
- 优化、调研类的工作合并后，把试过但没采用的做法（每项的数字和原因）、测出的构成和测量方法评论到对应的 issue，下次接着做时不用重测。

## 标签

- 先 `gh label list` 确认标签名：`gh api repos/334456777/WeFlow/issues/<n>/labels -f "labels[]=<名>"` 遇到不存在的名字会静默新建一个标签。
- `gh pr edit --add-label` 会因 classic projects 停用而报错，PR 同样用上面的 `gh api`。
- 分类只用标签，不设 GitHub 的 Issue Types。

## 依赖与关联

- 依赖（blocked by）只能建在 issue 之间。PR 属于某个 issue（`Refs #N`、「#N 第二步」）时，用 GraphQL 的 `addCloseIssueReferences(input: {issueId, pullRequestIds})` 关联到 issue 的 Development：对已合并的 PR 也有效，不改变 issue 的状态，撤销用 `removeCloseIssueReferences`。每个 issue 最多 10 条手动关联。
- 叠层 PR 只关联第一层，上层从第一层往下看。判断 PR 是不是叠层看 gh stack 的数据（GraphQL `PullRequest.stack { number size }`、`stackEntry { position }`），不看 base 分支：合并后 base 会改回 `main`。
- 查依赖时，除了「依赖」「阻塞」「叠在」，还要查「第 N 步」「第 N 批」「第 N 层」「第 N 部分」这类写法。
- 长期任务 issue 不写进 PR 的关闭关键词或 Development；合并后用 `gh pr view <n> --json closingIssuesReferences` 核对没有误关。

## 关闭

- 关之前核对：评论里写的「已实现」要指到真正起作用的那段代码（读代码确认），标题和正文与最终做完的工作一致。
- 父 issue 按它自己正文的要求判断，做完就关（`gh issue close <n> --reason completed`），评论写做完了什么、哪些子 issue 继续单独跟踪；不因下面还开着长期的子 issue 而留着它。
- 以 not planned 关闭的 issue，看板设为 `Not Planned`，不设 `Done`。

## 看板（Project 3）

- 加入看板：`gh project item-add 3 --owner 334456777 --url <issue 或 PR 的链接> --format json -q .id`，输出条目 id。
- 改一个条目：`gh project item-edit 3 --owner 334456777 --url <链接> --field Status --value "In Review"`，`Priority` 同样写法。
- 批量修改时不用 `--url`：它每次都在背后查一次条目，十几个条目后就触发次级限流（`gh api rate_limit` 仍显示有余量）。用 `item-add` 输出的条目 id 和下面的字段 id 修改，条目之间停几秒：

  ```sh
  gh project item-edit --project-id PVT_kwHOCbIY6c4Bl33L --id <条目 id> \
    --field-id PVTSSF_lAHOCbIY6c4Bl33Lzhki_ws --single-select-option-id <选项 id>
  ```

  | 字段 | id | 选项 |
  |---|---|---|
  | Status | `PVTSSF_lAHOCbIY6c4Bl33Lzhki_ws` | Backlog `d2a1912c`、Todo `c764d01b`、In Progress `5c390812`、In Review `15922e75`、Blocked `55065b91`、Done `0ab8fcb6`、Not Planned `8bd982a2` |
  | Priority | `PVTSSF_lAHOCbIY6c4Bl33LzhkjBqw` | P0 `4a76cddd`、P1 `298728dd`、P2 `85f548b7`、P3 `ba910511` |

- `gh project item-list` 的开销很大，需要时只调用一次，结果重复使用。超出 `--limit` 的条目（最近加入的那些）被直接截掉，不报错：用 `-q '{total: .totalCount, n: (.items | length)}'` 核对两者相等。阶段性收尾时用一次 `gh project item-list 3 --owner 334456777 --limit 1000 --format json` 对照 issue 和 PR 的开关状态，以 GitHub 上的状态为准修正看板。
- `item-list` 里没有的 issue 或 PR 可能是已归档的，不一定是漏加：先按下面的[归档旧条目](#归档旧条目)查它的 `projectItems`，已归档的不再 `item-add`，否则会把它恢复。
- 开始做某个 issue 时，把它和它的父 issue 一起设为 `In Progress`。
- 重写 Status 字段的选项会清空所有条目的 Status，选项的 id 也会变：改选项后重新查 id，并给每个条目重新设置。

## 归档旧条目

清理看板时，把关闭满 14 天、Status 为 `Done` 或 `Not Planned` 的条目归档，其余的不动。归档的条目仍属于看板，在 Project 的 Archived items 里可以查看和恢复，但 `item-list`、GraphQL 的 `ProjectV2.items` 和它们的 `totalCount` 都不包含它们。

- `item-list` 的输出没有关闭时间，用 GraphQL 分页列出条目：每页最多 100 个，`hasNextPage` 为真时把 `endCursor` 传给下一页（`gh api graphql -F query=@<查询文件> -F cursor=<endCursor>`）。还开着的 issue 和 PR 的 `closedAt` 为空。

  ```graphql
  query($cursor: String) {
    node(id: "PVT_kwHOCbIY6c4Bl33L") {
      ... on ProjectV2 {
        items(first: 100, after: $cursor) {
          pageInfo { hasNextPage endCursor }
          nodes {
            id
            status: fieldValueByName(name: "Status") { ... on ProjectV2ItemFieldSingleSelectValue { name } }
            content { ... on Issue { number closedAt } ... on PullRequest { number closedAt } }
          }
        }
      }
    }
  }
  ```

- 归档用 `archiveProjectV2Item`，一个请求里用别名放多个条目，每批 25 个、批之间停几秒：

  ```sh
  gh api graphql -f query='mutation {
    a0: archiveProjectV2Item(input: {projectId: "PVT_kwHOCbIY6c4Bl33L", itemId: "<条目 id>"}) { item { isArchived } }
    a1: archiveProjectV2Item(input: {projectId: "PVT_kwHOCbIY6c4Bl33L", itemId: "<条目 id>"}) { item { isArchived } }
  }'
  ```

  - Windows 上 `jq -r` 输出的每行末尾带 `\r`：从它的输出取条目 id 拼进 mutation 之前先 `tr -d '\r'`，否则报 `Expected string or block string, but it was malformed`。
  - 某一批偶尔返回 HTML 的错误页（`invalid character '<'`），这一批里的条目可能已经部分归档：失败的批等 30 秒左右重试，对已归档的条目再归档不报错；中断后等一会儿重新分页列出，按还没归档的重新分批，不照原来的 id 列表往下接。

- 恢复用 `unarchiveProjectV2Item`，参数相同。对已归档的 issue 或 PR 再 `item-add` 也会恢复它，条目 id 和 Status 不变：只想查条目 id 或是否已归档时不用 `item-add`，查 issue 或 PR 的 `projectItems`（默认包含已归档的条目）：

  ```sh
  gh api graphql -f query='{ repository(owner: "334456777", name: "WeFlow") { issueOrPullRequest(number: <n>) {
    ... on Issue { projectItems(first: 5) { nodes { id isArchived project { number } } } }
    ... on PullRequest { projectItems(first: 5) { nodes { id isArchived project { number } } } } } } }'
  ```
