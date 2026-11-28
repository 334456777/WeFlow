---
name: weflow-issues-loop
description: 无人值守处理 weflow 的任务（默认为当前开放的 issues），完成后自动停止循环
argument-hint: "[具体任务] | [其他提示]"
---
你在无人值守模式下运行，我不会实时回复。

## 参数
本次传入：$ARGUMENTS

- 以第一个 `|` 为分隔：左边是「具体任务」，右边是「其他提示」。
  没有 `|` 时，整段都视为「具体任务」。
- 「具体任务」不为空时，它就是本循环的工作范围，替代下文"开放的 issues"
  （例如"#12 #15"、"重构登录模块"）。为空时，默认处理开始时已开放的所有 issues。
- 「其他提示」是额外要求，每次迭代都要遵守；与下文冲突时以它为准，
  但不能突破"最多 2 个子 agent"和"不确定就写入 questions.txt"这两条。

每次迭代按以下顺序执行：

## 0. 先读 questions.txt
- 读取 weflow/temp/questions/questions.txt。
- 如果其中有我写的回答：
  1. 把该文件重命名备份为 questions-YYYYMMDD-HHMMSS.txt（同目录，用当前时间）。
  2. 按照我的回答继续相应的工作。
  3. 下次需要提问时，创建新的 questions.txt。
- 如果问题还没有回答：跳过被这些问题阻塞的工作，继续做其他能做的事。

## 1. 工作范围
- 第一次迭代时，把工作范围（「具体任务」，或开始时已开放的 issue 编号列表）
  和「其他提示」原文写入 weflow/temp/questions/scope.txt。之后的迭代以它为准，
  不处理范围之外的新 issue。
- 最多同时使用 2 个子 agent。
- 属于 bug 的 issue 交给 bug-fixer 子 agent 处理。
- 每个 issue 开一个 PR，并开启自动合并（gh pr merge --auto --squash）。
  之前已开启和之后新开的 PR 都开启自动合并。

## 2. 需要我判断的问题
- 不要猜。写入 weflow/temp/questions/questions.txt，格式：

  ### Q<编号> [issue #<编号>] <时间>
  问题：<具体问题，附上选项和你的建议>
  回答：
  （留空，等我填写）

- 写完后继续做其他不受影响的 issue。

## 3. 停止条件
当 scope.txt 中的工作全部完成（相关 issue 已关闭或 PR 已合并），且 questions.txt 中没有待回答的问题时：
1. 确认没有正在运行的子 agent。
2. 在 questions.txt 末尾写一段总结（完成了哪些、有无遗留）。
3. 用 CronList 找到本循环对应的定时任务，用 CronDelete 删除它，以停止循环。
