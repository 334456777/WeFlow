# 每周整理 Claude 在 WeFlow 上的记忆；CLAUDE.md 或 skill（.agents/skills）需要更正，
# 或者记忆里有所有贡献者和各种智能体都适用的流程时，在 worktree 里修改并开 PR。
# `-Register` 建立（或覆盖）计划任务「WeFlow memory weekly」：每周二日本时间 03:00 前后 10 分钟，以当前用户的身份、
# 只在登录时运行，因为 git 和 gh 的凭据存放在 Windows 凭据管理器里。
param([switch]$Register)
$ErrorActionPreference = 'Stop'

if ($Register) {
  # 用无界面的控制台宿主运行：完全没有窗口，不会被误关（默认终端是 Windows Terminal 时，-WindowStyle Hidden
  # 仍然会打开一个窗口）。
  $action = New-ScheduledTaskAction -Execute (Join-Path $env:WINDIR 'System32\conhost.exe') `
    -Argument "--headless `"$((Get-Command pwsh).Source)`" -NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
  # 02:50 加上至多 20 分钟的随机延迟；起始时间写成 +09:00，按日本时间计。
  $trigger = New-ScheduledTaskTrigger -Weekly -DaysOfWeek Tuesday -At '02:50' -RandomDelay (New-TimeSpan -Minutes 20)
  $day = (Get-Date).Date.AddDays(1)
  while ($day.DayOfWeek -ne [DayOfWeek]::Tuesday) { $day = $day.AddDays(1) }
  $trigger.StartBoundary = $day.ToString('yyyy-MM-dd') + 'T02:50:00+09:00'
  $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
  $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -WakeToRun -RunOnlyIfNetworkAvailable `
    -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew -ExecutionTimeLimit (New-TimeSpan -Hours 2)
  Register-ScheduledTask -TaskName 'WeFlow memory weekly' -Action $action -Trigger $trigger -Principal $principal `
    -Settings $settings -Force | Out-Null
  exit 0
}

$PSNativeCommandUseErrorActionPreference = $true   # git、gh、claude 失败时中止这次运行

# 仓库的根目录：这个脚本在仓库的 scripts\windows\scheduled-tasks 下
$repo   = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$base   = 'main'
$log    = Join-Path $HOME 'claude-memory-weekly.log'
$model  = 'opus'                                   # Claude Code 的别名，指向最新的 Opus
# Claude Code 的项目记忆目录：项目路径里字母和数字以外的字符都换成 -
$memory = Join-Path $HOME ('.claude\projects\' + ($repo -replace '[^A-Za-z0-9]', '-') + '\memory')
$date   = Get-Date -Format yyyyMMdd
$branch = "docs/agents-weekly-$date"
$wt     = Join-Path $repo ".claude\worktrees\agents-weekly-$date"
$target = Join-Path $repo "target\wt-agents-weekly-$date"   # worktree 自己的 CARGO_TARGET_DIR（CLAUDE.md）
# 第 2 步的自查：模型改完后自己运行，脚本再运行一次，以脚本的结果为准
$checkArgs = 'test', '-p', 'weflow-native', '--test', 'docs_consistency'
$check  = "cargo $($checkArgs -join ' ')"
$footer = '🤖 Generated with [Claude Code](https://claude.com/claude-code)'

# 权限规则里的路径写成 ~ 下的相对路径，用正斜杠
function HomeRule([string]$Path) { '~/' + ([IO.Path]::GetRelativePath($HOME, $Path) -replace '\\', '/') }

# 两步共用的只读工具：Bash 和 PowerShell 里的 git 只读子命令，以及接在管道里的几个 shell 命令。
# 不含 git fetch：脚本在第 1 步之前运行它。
$git = 'log', 'show', 'diff', 'status', 'ls-tree', 'ls-files', 'grep'
$readOnly = (@('Read', 'Glob', 'Grep') + ($git | ForEach-Object { "Bash(git ${_}:*)"; "PowerShell(git ${_}:*)" }) +
  ('ls', 'wc', 'head', 'tail' | ForEach-Object { "Bash(${_}:*)" })) -join ','
# 项目的 .claude/settings.local.json 同样作用于这里的运行：它允许的会写文件或执行代码的规则（如 gh、`python -`、
# 编辑仓库外的 target 目录）都要在这里拒绝。拒绝规则优先于允许规则，所以除了各步自己的路径以外，这里的运行只能读。
$denied = 'Bash(gh:*),PowerShell(gh:*),Bash(python:*),PowerShell(python:*)'

# 两步的提示词都带上这一段：dontAsk 模式下，不在允许列表里的命令直接被拒，先写明能用什么，免得模型反复试错。
$commands = @"
能用的只有 Read、Glob、Grep 工具，git 的只读子命令（$($git -join '、')），以及 ls、wc、head、tail；git fetch 已经运行过。每条命令单独运行，可以用管道接 head、tail；不用 cd，不用 && 或 ; 连接几条命令，不加环境变量前缀，也不用 echo、Select-String、foreach。Grep 工具不进入 .agents 这样的隐藏目录，查 skill 用 git grep <词> origin/$base -- .agents。
"@

# 以 dontAsk 模式运行：只有这里列出的工具能用，不论 settings.json 的 defaultMode 是什么。返回整个 JSON 结果。
function Invoke-Claude([string]$Prompt, [string]$Tools, [string[]]$More = @()) {
  $r = claude -p $Prompt --model $model --permission-mode dontAsk --output-format json --allowedTools $Tools `
    --disallowedTools $denied @More 2>> $log | ConvertFrom-Json
  foreach ($d in $r.permission_denials) { "被拒绝：$($d.tool_name) $($d.tool_input | ConvertTo-Json -Compress)" >> $log }
  if ($r.is_error) { throw "claude -p 出错：$($r.result)" }
  # 作答的模型，用于 Co-Authored-By 一行：取输出 token 最多的那个
  $script:served = ($r.modelUsage.PSObject.Properties | Sort-Object { $_.Value.outputTokens } -Descending | Select-Object -First 1).Name
  "模型：$script:served" >> $log
  $r
}

# claude-sonnet-5-5 -> Claude Sonnet 5.5（去掉日期后缀和 [1m]）
function DisplayName([string]$Id) {
  $parts = @(($Id -replace '^claude-', '' -replace '\[.*\]$', '') -split '-' | Where-Object { $_ -notmatch '^\d{8}$' })
  'Claude ' + (Get-Culture).TextInfo.ToTitleCase($parts[0]) + ' ' + ($parts[1..($parts.Count - 1)] -join '.')
}

# 运行 $check，返回是否通过和输出的最后 60 行
function Test-Docs {
  $PSNativeCommandUseErrorActionPreference = $false
  $out = @(cargo @checkArgs 2>&1 | ForEach-Object { "$_" })
  [pscustomobject]@{ Ok = $LASTEXITCODE -eq 0; Tail = ($out | Select-Object -Last 60) -join "`n" }
}

Set-Location $repo
"=== $(Get-Date) ===" >> $log
try {
  git fetch origin $base *>> $log

  # 第 1 步只改记忆，对照 origin/main 判断（共用的工作副本可能落后）。流程从记忆迁进 skill 分两次：这次提议写进
  # skill，PR 进了 origin/main 之后，下一次再删掉与它重复的记忆，PR 等待合并期间内容不会丢。
  $mem = (HomeRule $memory) + '/**'
  $p1 = @"
对照 origin/$base 上的代码、README、CLAUDE.md、``.agents/skills/`` 下的 skill（用 git ls-tree、git show 读 origin/$base 上的版本）和最近一周的提交（git log origin/$base --since='1 week ago'），整理本项目的记忆文件：
- 更正与现状不符的内容，删除过时或重复的条目，并同步 MEMORY.md 的索引。
- 已经写进 origin/$base 上的 CLAUDE.md 或 skill 的内容从记忆里删掉；记忆只留本机的环境、用户的个人情况和偏好、只适用于 Claude Code 的做法，以及尚未写进仓库的内容。
- 只改记忆目录，不改仓库里的任何文件。
然后判断仓库要不要改：origin/$base 上的 CLAUDE.md 或 skill 与现状不符；或者记忆里有适合所有贡献者和各种智能体的流程步骤、易错之处（不含本地路径、个人情况和只适用于 Claude Code 的做法），应写进已有的 skill 或新建一个 skill。这类记忆这次先保留，等 skill 进了 origin/$base 后的下一次整理再删。
需要改仓库时先逐条列出要改的文件和内容，最后一行单独输出 REPO_CHANGES: YES；不需要时最后一行单独输出 REPO_CHANGES: NO。
$commands
"@
  $r1 = (Invoke-Claude $p1 "$readOnly,Edit($mem),Write($mem)" @('--add-dir', $memory)).result
  $r1 >> $log

  # 判断结果是去掉 Markdown 强调后的最后一个非空行；其他内容都算出错
  $verdict = (($r1 -split '\r?\n') | Where-Object { $_.Trim() } | Select-Object -Last 1) -replace '[\s*`]', ''
  if ($verdict -eq 'REPO_CHANGES:NO') { 'CLAUDE.md 和 skill 无需修改' >> $log; exit 0 }
  if ($verdict -ne 'REPO_CHANGES:YES') { throw "最后一行不是判断结果：$verdict" }

  $open = gh pr list --state open --json headRefName --jq '.[].headRefName' |
    Where-Object { $_ -like 'docs/agents-weekly-*' -or $_ -like 'docs/claude-md-weekly-*' }
  if ($open) { "之前的 PR 还没合并（$($open -join ', ')），这次不开新的" >> $log; exit 0 }

  # 第 2 步只改 CLAUDE.md 和 skill，用自己的 worktree、分支和 target 目录
  git worktree add -b $branch $wt "origin/$base" *>> $log
  try {
    Set-Location $wt
    $env:CARGO_TARGET_DIR = $target
    $skills = HomeRule "$wt\.agents\skills"
    # PR 的标题和正文用结构化输出取得，不从回答的文字里截取
    $schema = '{"type":"object","properties":{"title":{"type":"string"},"body":{"type":"string"}},"required":["title","body"],"additionalProperties":false}'
    $answer = @"
最后按给定的格式回答：
- title：PR 标题，写成 ``docs(<scope>): <描述>``，前缀用英文、描述用中文，写这次具体改了什么（scope 如 skills、claude-md）。
- body：PR 正文，用中文按文件列出改了什么、依据是什么；有拿不准、要维护者核对的地方，最后单列一节「需要核对」。不写标题，不写运行的经过（用了哪些命令、哪些被拒绝），不写验证（脚本会补上），也不加 Generated with Claude Code 的署名行。
"@
    $p2 = @"
根据下面的判断结果修改本仓库的 CLAUDE.md 和 ``.agents/skills/`` 下的 skill（新建的 skill 放在 ``.agents/skills/<name>/SKILL.md``），只改这两处，不动 ``.claude/skills`` 这个符号链接。遵守 CLAUDE.md 对写法的要求，尤其是「Skills」一节和隐私规则。
改完运行 ``$check``，有失败就改到通过。CARGO_TARGET_DIR 已经设好，这条命令原样运行，不加前缀。
$commands
$answer

$r1
"@
    $tools = "$readOnly,Edit($(HomeRule "$wt\CLAUDE.md")),Edit($skills/**),Write($skills/**),Bash(${check}:*),PowerShell(${check}:*)"
    $r2 = Invoke-Claude $p2 $tools @('--json-schema', $schema)

    $changed = @(git status --porcelain --untracked-files=all)
    if ($changed) {
      # 以脚本自己运行的结果为准；没通过时把输出交回同一个会话，再改一次
      $docs = Test-Docs
      if (-not $docs.Ok) {
        "$check 没有通过，交回模型修改" >> $log
        $p3 = @"
``$check`` 没有通过，输出的最后部分如下。修改 CLAUDE.md 或 skill 直到它通过，再按同样的格式回答（body 写全部的改动）。

$($docs.Tail)
"@
        $r2 = Invoke-Claude $p3 $tools @('--json-schema', $schema, '--resume', $r2.session_id)
        $docs = Test-Docs
        $changed = @(git status --porcelain --untracked-files=all)
      }
      $pr = $r2.structured_output
      if (-not $pr) { throw '模型没有按格式给出 PR 的标题和正文' }
      "标题：$($pr.title)`n$($pr.body)`n检查：$(if ($docs.Ok) { '通过' } else { "没有通过`n$($docs.Tail)" })" >> $log

      # 只能改 CLAUDE.md 和 .agents/skills 下的文件（未跟踪的文件逐个列出）
      $other = $changed | Where-Object { $_.Substring(3) -ne 'CLAUDE.md' -and $_.Substring(3) -notlike '.agents/skills/*' }
      if ($other) { throw "改动超出 CLAUDE.md 和 .agents/skills：$($other -join '; ')" }

      $title = $pr.title.Trim()
      if ($title -notmatch '^docs\([\w-]+\): \S') {
        "标题不合格式（$title），改用默认的标题" >> $log
        $title = "docs(agents): 每周更正 CLAUDE.md 和 skill（$(Get-Date -Format yyyy-MM-dd)）"
      }
      # 去掉模型自己加的署名行，正文末尾补上验证结果和一行署名
      $body = (($pr.body -split '\r?\n') | Where-Object { $_ -notmatch 'Generated with \[Claude Code\]' }) -join "`n"
      $verify = if ($docs.Ok) { "``$check`` 通过。" } else { "``$check`` 没有通过，见 CI 的 docs-check。" }
      $body = "$($body.Trim())`n`n## 验证`n`n$verify`n`n$footer"

      git add CLAUDE.md .agents/skills
      git commit -m "$title`n`nCo-Authored-By: $(DisplayName $served) <noreply@anthropic.com>" *>> $log
      git push -u origin $branch *>> $log
      $url = gh pr create --base $base --head $branch --title $title --body $body | Select-Object -Last 1
      "PR：$url" >> $log
      # 给 PR 加标签，放进看板并设置 Status 和 Priority
      gh api "repos/334456777/WeFlow/issues/$(Split-Path -Leaf $url)/labels" -f 'labels[]=文档' *>> $log
      gh project item-add 3 --owner 334456777 --url $url *>> $log
      gh project item-edit 3 --owner 334456777 --url $url --field Status --value 'In Review' *>> $log
      gh project item-edit 3 --owner 334456777 --url $url --field Priority --value 'P3' *>> $log
    } else { 'CLAUDE.md 和 skill 无改动' >> $log }
  }
  finally {
    # 回到主工作副本：删掉 worktree、它的 target 目录和本地分支；远程分支留给 PR。
    Set-Location $repo
    Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    & {
      $PSNativeCommandUseErrorActionPreference = $false
      git worktree remove --force $wt *>> $log
      git worktree prune *>> $log
      git branch -D $branch *>> $log
    }
    if (Test-Path $target) { Remove-Item -Recurse -Force $target }
  }
}
catch { "失败：$_" >> $log; exit 1 }
