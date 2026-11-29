// 用 Claude Agent SDK 回答 issue 或 PR 里对 @claude 的提及（.github/workflows/claude.yml）：给提问处加 👀，
// Claude Code 读仓库和讨论串，回答发在同一处，末尾写上模型和这次运行的链接。Claude Code 使用模型别名 opus
// （手动运行选了 sonnet 时用 sonnet）；别名对应的模型、接口地址和推理强度（effort）来自仓库的 Actions 变量
// （见 applyConfig）。只读规则以外的工具调用一律拒绝，并记为警告。答不出来时回复「没有回答」，运行以失败结束。
//
// 脚本自己安装 SDK（`npm ci`），与加表情、读讨论串同时进行：SDK 带的 Claude Code 二进制有几百 MB；
// 安装失败时也照样回复。
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import {
  canWrite,
  checkoutSha,
  fetchPrHead,
  react,
  readAsk,
  readThread,
  reply,
  runUrl,
  signIn,
} from './github.mjs';
import { instructions, prompt } from './prompt.mjs';

const HERE = fileURLToPath(new URL('.', import.meta.url));
// 作业的 timeout-minutes 是 30：提前放弃，才有时间回复运行失败。
const TIMEOUT_MINUTES = 25;
// GitHub 拒绝超过 65536 个字符的评论。
const MAX_REPLY = 60_000;

// 给 Claude 的工具：读取和搜索、shell、网络和仓库的 skill；没有编辑文件的工具，也没有子智能体。
const TOOLS = ['Read', 'Grep', 'Glob', 'Bash', 'WebFetch', 'WebSearch', 'Skill', 'TodoWrite'];
// 不经询问就能运行的命令。工作目录里的读取和 Claude Code 内置的只读命令（ls、cat、grep、find、只读的 git 等）
// 不需要规则。`gh api` 不在其中：它可以写。
const GH_READS = ['issue view', 'issue list', 'pr view', 'pr diff', 'pr checks', 'pr list', 'run view', 'run list'];
const ALLOWED = [...GH_READS, 'search', 'release view', 'release list'].map((command) => `Bash(gh ${command} *)`);
// canUseTool 总是放行的工具：它们都不写入。其余需要询问的调用一律拒绝。
const OPEN = new Set(['WebFetch', 'WebSearch', 'Skill', 'TodoWrite']);

/**
 * 把仓库的 Actions 变量（claude.yml 以 JSON 放在 CLAUDE_VARS 里传来）变成给 Claude Code 的同名环境变量
 * （ANTHROPIC_BASE_URL、ANTHROPIC_DEFAULT_OPUS_MODEL、CLAUDE_CODE_EFFORT_LEVEL 等），改配置不必改文件。
 * 变量不覆盖工作流或 runner 已经设置的值。仓库没有设置的 API Key secret 传来时是空的，在这里删掉：Claude Code
 * 会把空值当作已经设置。
 */
function applyConfig() {
  for (const name of ['ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN']) {
    if (!process.env[name]) delete process.env[name];
  }
  const vars = JSON.parse(process.env.CLAUDE_VARS || '{}');
  delete process.env.CLAUDE_VARS;
  for (const [name, value] of Object.entries(vars)) {
    if (!(name in process.env)) process.env[name] = value;
  }
}

/** 没有得到回答就结束的运行；`reason` 写进回复。 */
class Unanswered extends Error {
  constructor(reason, detail) {
    super(`${reason}: ${detail}`);
    this.reason = reason;
  }
}

// 工作流命令（::warning:: 等）里的 %、CR 和 LF 要转义。
const escape = (text) => text.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A');
const clip = (text, length) => (text.length > length ? `${text.slice(0, length)}…` : text);

function install() {
  return new Promise((resolve, reject) => {
    // 整条命令作为一个字符串交给 shell，在 Windows 上也能找到 npm.cmd
    const npm = spawn('npm ci --ignore-scripts --loglevel=error', { cwd: HERE, stdio: 'inherit', shell: true });
    npm.on('error', reject);
    npm.on('exit', (code) =>
      code === 0 ? resolve() : reject(new Unanswered('安装 Agent SDK 失败', `npm ci exited with ${code}`)),
    );
  });
}

const denied = new Set();

function logDenied(tool, input, id) {
  if (denied.has(id)) return;
  denied.add(id);
  console.log(`::warning title=被拒绝的工具调用::${escape(`${tool} ${clip(JSON.stringify(input), 1000)}`)}`);
}

function logAssistant(message) {
  const indent = message.parent_tool_use_id ? '    ' : '';
  for (const block of message.message.content) {
    if (block.type === 'text' && block.text.trim()) console.log(`${indent}${clip(block.text.trim(), 2000)}`);
    if (block.type === 'tool_use') console.log(`${indent}→ ${block.name} ${clip(JSON.stringify(block.input), 300)}`);
  }
}

/** 对讨论串运行 Claude Code，返回回答和写出回答的模型。 */
async function answer(query, ask, thread) {
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), TIMEOUT_MINUTES * 60_000);
  const alias = ask.model ?? 'opus';
  let model = alias;
  let result;
  try {
    const messages = query({
      prompt: prompt(ask, thread),
      options: {
        model: alias,
        cwd: process.env.GITHUB_WORKSPACE,
        // 默认分支的 CLAUDE.md 和 skill
        settingSources: ['project'],
        systemPrompt: { type: 'preset', preset: 'claude_code', append: instructions(checkoutSha(), thread.pr) },
        tools: TOOLS,
        allowedTools: ALLOWED,
        // 每个需要询问权限的调用都交给它决定，因为没有人在场回答
        canUseTool: async (tool, input, { toolUseID }) => {
          if (OPEN.has(tool)) return { behavior: 'allow', updatedInput: input };
          logDenied(tool, input, toolUseID);
          return {
            behavior: 'deny',
            message: `这次运行只能读，这个 ${tool} 调用不在允许的范围内。换只读的办法，或在回答里写明需要维护者做什么。`,
          };
        },
        abortController: abort,
        stderr: (data) => process.stderr.write(data),
      },
    });
    for await (const message of messages) {
      if (message.type === 'system' && message.subtype === 'init') {
        model = message.model;
        const effort = message.effort ?? process.env.CLAUDE_CODE_EFFORT_LEVEL ?? 'default';
        console.log(`Claude Code ${message.claude_code_version}, model ${message.model}, effort ${effort}`);
      } else if (message.type === 'assistant') {
        logAssistant(message);
      } else if (message.type === 'result') {
        result = message;
      }
    }
  } catch (err) {
    // 结果出错后 SDK 还会抛出异常；结果比异常说得更清楚
    if (!abort.signal.aborted && !result) throw err;
    console.log(`::warning::${escape(err.message)}`);
  } finally {
    clearTimeout(timer);
  }
  if (abort.signal.aborted) throw new Unanswered(`超过 ${TIMEOUT_MINUTES} 分钟`, 'timed out');
  if (!result) throw new Unanswered('运行出错', 'Claude Code ended without a result');
  // 以这份列表为准：其中还有被规则拒绝、而不是被 canUseTool 拒绝的调用
  for (const d of result.permission_denials ?? []) logDenied(d.tool_name, d.tool_input, d.tool_use_id);
  console.log(
    `${result.num_turns} turns in ${Math.round(result.duration_ms / 1000)} s; models ${Object.keys(result.modelUsage).join(', ')}`,
  );
  if (result.subtype !== 'success') {
    const reason = result.subtype === 'error_max_turns' ? '对话轮数到了上限' : '运行出错';
    throw new Unanswered(reason, `${result.subtype} ${(result.errors ?? []).join('; ')}`);
  }
  if (result.is_error) {
    const reason = result.api_error_status ? `模型接口返回 HTTP ${result.api_error_status}` : '运行出错';
    throw new Unanswered(reason, result.result);
  }
  if (!result.result.trim()) throw new Unanswered('回答是空的', 'empty result');
  // `deepseek-flash[1m]` 这样的模型名带着 Claude Code 表示 1M 上下文窗口的后缀，去掉它
  return { text: result.result.trim(), model: model.replace(/\[[^\]]*\]$/, '') };
}

function withFooter(text, model) {
  const body = text.length > MAX_REPLY ? `${text.slice(0, MAX_REPLY)}\n\n……（回答太长，后面的部分在运行记录里）` : text;
  return `${body}\n\n<sub>${model} · [运行记录](${runUrl})</sub>`;
}

async function main() {
  const ask = readAsk();
  applyConfig();
  try {
    const [allowed] = await Promise.all([canWrite(ask.author), signIn()]);
    if (!allowed) {
      console.log(`@${ask.author} can't write to the repository: not answering`);
      return;
    }
    const installed = install();
    // 在下面 await；这里只是不让在那之前发生的失败成为未处理的 rejection
    installed.catch(() => {});
    await react(ask).catch((err) => console.log(`::warning::${escape(`no 👀: ${err.message}`)}`));
    if (!process.env.ANTHROPIC_API_KEY && !process.env.ANTHROPIC_AUTH_TOKEN) {
      throw new Unanswered('没有设置 API Key', 'neither the ANTHROPIC_API_KEY nor the ANTHROPIC_AUTH_TOKEN secret is set');
    }
    const thread = await readThread(ask);
    if (thread.pr) fetchPrHead(thread.pr);
    console.log(`::group::prompt\n${prompt(ask, thread)}\n::endgroup::`);
    await installed;
    const { query } = await import('@anthropic-ai/claude-agent-sdk');
    const { text, model } = await answer(query, ask, thread);
    console.log(`::group::answer\n${text}\n::endgroup::`);
    await reply(ask, withFooter(text, model));
  } catch (err) {
    console.log(`::error::${escape(err.stack ?? String(err))}`);
    const reason = err instanceof Unanswered ? err.reason : '运行出错';
    // 没有 weflow-bot 的令牌时（如登录失败），无法以它的身份回复
    await reply(ask, `没有回答（${reason}），详见[运行记录](${runUrl})。`).catch((e) =>
      console.log(`::error::${escape(`no reply: ${e.message}`)}`),
    );
    process.exitCode = 1;
  }
}

await main();
// 遗留的句柄或子进程（提前失败后的 npm）不能让作业一直挂到超时
process.exit();
