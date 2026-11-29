// 回答 @claude 时与 GitHub 打交道的部分：触发事件带来的请求、谁可以提问、为提示词读取的讨论串、👀 表情和回复。
// 读取用作业的只读 GITHUB_TOKEN（GH_TOKEN），Claude Code 的 gh 命令也用它；表情和回复用 GitHub App weflow-bot
// 的令牌，因此由 weflow-bot[bot] 发出。设 CLAUDE_DRY_RUN=1 时，表情和回复只打印、不发出，用于在 Actions 之外试运行。
import { execFileSync } from 'node:child_process';
import { createSign } from 'node:crypto';
import { readFileSync } from 'node:fs';

const API = process.env.GITHUB_API_URL ?? 'https://api.github.com';
const REPO = process.env.GITHUB_REPOSITORY;
const DRY_RUN = process.env.CLAUDE_DRY_RUN === '1';
// 立即从环境变量中取出并删掉：Claude Code 会继承环境变量
const BOT_KEY = process.env.WEFLOW_BOT_PRIVATE_KEY;
delete process.env.WEFLOW_BOT_PRIVATE_KEY;
// weflow-bot 的令牌，只有这个模块持有
let botToken;

/** 这次运行在 GitHub 上的页面，每条回复都链接到它。 */
export const runUrl = `${process.env.GITHUB_SERVER_URL ?? 'https://github.com'}/${REPO}/actions/runs/${process.env.GITHUB_RUN_ID}`;

async function call(method, path, body, token = process.env.GH_TOKEN) {
  const response = await fetch(path.startsWith('https://') ? path : `${API}${path}`, {
    method,
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${token}`,
      'User-Agent': 'weflow-claude',
      'X-GitHub-Api-Version': '2022-11-28',
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!response.ok) throw new Error(`${method} ${path}: HTTP ${response.status} ${await response.text()}`);
  return { data: response.status === 204 ? null : await response.json(), link: response.headers.get('link') };
}

const get = async (path) => (await call('GET', path)).data;

async function getAll(path) {
  const items = [];
  let next = `${path}${path.includes('?') ? '&' : '?'}per_page=100`;
  while (next) {
    const { data, link } = await call('GET', next);
    items.push(...data);
    next = link?.match(/<([^>]+)>;\s*rel="next"/)?.[1];
  }
  return items;
}

/**
 * @typedef {object} Ask
 * @property {number} number 提问所在的 issue 或 PR
 * @property {string} author 提问者的登录名
 * @property {string | null} question 提及 `@claude` 的文字；提问就是 issue 本身时为 null
 * @property {string | null} reactOn 提及 `@claude` 的那条内容的 reactions 接口；评审和手动运行没有
 * @property {number | null} reviewRoot 提问所在讨论串的顶层评审评论，回复发在它下面
 * @property {number | null} reviewId 在正文里提问的那次评审
 * @property {string | null} model 手动运行选的模型别名（opus 或 sonnet）
 */

/**
 * 从启动这次运行的事件中读出请求。
 * @returns {Ask}
 */
export function readAsk() {
  const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  const ask = { question: null, reactOn: null, reviewRoot: null, reviewId: null, model: null };
  switch (process.env.GITHUB_EVENT_NAME) {
    case 'issue_comment':
      return {
        ...ask,
        number: event.issue.number,
        author: event.comment.user.login,
        question: event.comment.body,
        reactOn: `/repos/${REPO}/issues/comments/${event.comment.id}/reactions`,
      };
    case 'pull_request_review_comment':
      return {
        ...ask,
        number: event.pull_request.number,
        author: event.comment.user.login,
        question: event.comment.body,
        reactOn: `/repos/${REPO}/pulls/comments/${event.comment.id}/reactions`,
        reviewRoot: event.comment.in_reply_to_id ?? event.comment.id,
      };
    case 'pull_request_review':
      return {
        ...ask,
        number: event.pull_request.number,
        author: event.review.user.login,
        question: event.review.body,
        reviewId: event.review.id,
      };
    case 'issues':
      return {
        ...ask,
        number: event.issue.number,
        author: event.issue.user.login,
        reactOn: `/repos/${REPO}/issues/${event.issue.number}/reactions`,
      };
    case 'workflow_dispatch':
      return {
        ...ask,
        number: Number(event.inputs.number),
        author: process.env.GITHUB_ACTOR,
        question: event.inputs.prompt,
        model: event.inputs.model || null,
      };
    default:
      throw new Error(`unexpected event ${process.env.GITHUB_EVENT_NAME}`);
  }
}

/** `login` 能否推送到仓库：只回答能推送的用户。 */
export async function canWrite(login) {
  const { permission } = await get(`/repos/${REPO}/collaborators/${encodeURIComponent(login)}/permission`);
  return permission === 'admin' || permission === 'write';
}

/**
 * 以 GitHub App weflow-bot 的身份登录，它的 Client ID 是变量 WEFLOW_BOT_CLIENT_ID，私钥是 secret
 * WEFLOW_BOT_PRIVATE_KEY：用私钥签名的 JWT 换来应用安装的令牌，这个令牌只能写本仓库的 issue 和 PR。
 */
export async function signIn() {
  if (DRY_RUN) return;
  const id = process.env.WEFLOW_BOT_CLIENT_ID;
  if (!id || !BOT_KEY) throw new Error('the WEFLOW_BOT_CLIENT_ID variable or the WEFLOW_BOT_PRIVATE_KEY secret is not set');
  const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  const now = Math.floor(Date.now() / 1000);
  // GitHub 只接受有效期不超过 10 分钟的 JWT；签发时间提前一分钟，以容忍时钟偏差
  const unsigned = `${part({ alg: 'RS256', typ: 'JWT' })}.${part({ iat: now - 60, exp: now + 540, iss: id })}`;
  const jwt = `${unsigned}.${createSign('RSA-SHA256').update(unsigned).sign(BOT_KEY, 'base64url')}`;
  const { data: installation } = await call('GET', `/repos/${REPO}/installation`, undefined, jwt);
  const { data } = await call(
    'POST',
    `/app/installations/${installation.id}/access_tokens`,
    { repositories: [REPO.split('/')[1]], permissions: { issues: 'write', pull_requests: 'write' } },
    jwt,
  );
  botToken = data.token;
}

function post(path, body) {
  if (!botToken) throw new Error('not signed in as weflow-bot');
  return call('POST', path, body, botToken);
}

/** 给提问的内容加上 👀，让提问者知道已经开始处理。 */
export async function react(ask) {
  if (!ask.reactOn) return;
  if (DRY_RUN) return console.log(`[dry run] 👀 on ${ask.reactOn}`);
  await post(ask.reactOn, { content: 'eyes' });
}

/** 读取 issue 或 PR、按顺序排列的评论，以及在评审中提问时的评审讨论串或这次评审的行内评论。 */
export async function readThread(ask) {
  const issue = await get(`/repos/${REPO}/issues/${ask.number}`);
  const comments = await getAll(`/repos/${REPO}/issues/${ask.number}/comments`);
  const pr = issue.pull_request ? await get(`/repos/${REPO}/pulls/${ask.number}`) : null;
  let review = [];
  if (ask.reviewRoot) {
    review = (await getAll(`/repos/${REPO}/pulls/${ask.number}/comments`)).filter(
      (c) => c.id === ask.reviewRoot || c.in_reply_to_id === ask.reviewRoot,
    );
  } else if (ask.reviewId) {
    review = await getAll(`/repos/${REPO}/pulls/${ask.number}/reviews/${ask.reviewId}/comments`);
  }
  return { issue, comments, pr, review };
}

/** 工作目录里检出的提交。 */
export const checkoutSha = () => execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();

/**
 * 把 PR 的 head 取到本地分支 `pr`，只取对象、不检出它的文件，
 * PR 新增或改动的 CLAUDE.md、设置和 skill 因此不会被 Claude Code 读到。
 */
export function fetchPrHead(pr) {
  const depth = String(Math.min(Math.max(pr.commits, 1), 250));
  execFileSync('git', ['fetch', '--no-tags', `--depth=${depth}`, 'origin', `+refs/pull/${pr.number}/head:refs/heads/pr`], {
    stdio: 'inherit',
  });
}

/** 把 `body` 发在提问的地方：评审讨论串下，或者作为 issue 或 PR 的评论。 */
export async function reply(ask, body) {
  const [path, what] = ask.reviewRoot
    ? [`/repos/${REPO}/pulls/${ask.number}/comments/${ask.reviewRoot}/replies`, `review thread ${ask.reviewRoot}`]
    : [`/repos/${REPO}/issues/${ask.number}/comments`, `#${ask.number}`];
  if (DRY_RUN) return console.log(`[dry run] reply on ${what}:\n${body}`);
  const { data } = await post(path, { body });
  console.log(`replied: ${data.html_url}`);
}
