// 设了 WEFLOW_DEV_ACCOUNT 的 `bun run dev`（#333）和 `bun run smoke`（#789）所用的合成账号：由 weflow-cli 的 example
// 生成到 target/ 下，再在 127.0.0.1 的空闲端口上启动读它的 `weflow serve`，带它自己的令牌。
// 不读取真实微信账号的任何内容。
import { copyFileSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';

const web = join(import.meta.dir, '..');
const root = join(web, '..');
const exe = process.platform === 'win32' ? '.exe' : '';
/** cargo 的编译目录：与 cargo 一样，设了 `CARGO_TARGET_DIR` 时用它。 */
export const target = process.env.CARGO_TARGET_DIR ? resolve(root, process.env.CARGO_TARGET_DIR) : join(root, 'target');

export const accounts = {
  dev: { example: 'dev_account', dir: 'dev-account', profile: 'debug' },
  // 用 debug 构建生成并加密这么多消息要花很多分钟
  bench: { example: 'bench_account', dir: 'bench-account', profile: 'release' },
} as const;
export type Account = (typeof accounts)[keyof typeof accounts];

function cargo(args: string[]): boolean {
  try {
    return Bun.spawnSync(['cargo', 'build', ...args], { cwd: root, stdio: ['inherit', 'inherit', 'inherit'] }).exitCode === 0;
  } catch (error) {
    console.error(`cargo could not start (${(error as Error).message}): https://rustup.rs`);
    process.exit(1);
  }
}

/** 这些脚本运行的程序复制到这里，每个进程一个文件夹：运行中的程序一直打开着自己的文件，Windows 上这时编译替换不了它，
 * 所以从 target/debug 启动的服务端在停止之前，会让编译到这个 target 的其他 `cargo build` 都在链接时失败。 */
const runs = join(target, 'web-run');
let copies: string | undefined;

/** 编译出的程序 `built` 的副本，供这个进程运行。 */
function runnable(built: string): string {
  if (!copies) {
    sweep();
    copies = join(runs, String(process.pid));
    mkdirSync(copies, { recursive: true });
    const made = copies;
    // 服务端还没退出完时删不掉它的副本，由之后运行的 `sweep` 删除
    process.on('exit', () => {
      try { rmSync(made, { recursive: true, force: true }); } catch {}
    });
  }
  const path = join(copies, basename(built));
  copyFileSync(built, path);
  return path;
}

/** 删除已经结束的进程留下的副本。 */
function sweep() {
  let names: string[];
  try { names = readdirSync(runs); } catch { return; }
  for (const name of names) {
    if (alive(Number(name))) continue;
    try { rmSync(join(runs, name), { recursive: true, force: true }); } catch {}
  }
}

function alive(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM：有这个进程，只是属于别的用户
    return (error as NodeJS.ErrnoException).code === 'EPERM';
  }
}

/** 用 debug 构建编译的 `weflow` 和假模型服务（crates/weflow-fake-model）。 */
const binaries = ['-p', 'weflow-cli', '-p', 'weflow-fake-model', '--bin', 'weflow', '--bin', 'weflow-fake-model'];

/** 编译 `weflow`、假模型服务和账号的生成器，账号还不存在时由生成器生成：返回要运行的程序（一个副本，见 `runs`）
 * 和指向这个账号的 `WEFLOW_HOME` 目录。任何一步失败时退出进程。 */
export function buildAccount(chosen: Account): { weflow: string; home: string } {
  // 用 debug 构建：`cargo build` 已经编译过，改动后重新编译也快
  // debug 账号只运行一次 cargo；基准账号的生成器用 release 编译，所以单独运行一次
  const builds = chosen.profile === 'release'
    ? [binaries, ['-p', 'weflow-cli', '--example', chosen.example, '--release']]
    : [[...binaries, '--example', chosen.example]];
  if (!builds.every(cargo)) {
    console.error('cargo build failed');
    process.exit(1);
  }
  const weflow = runnable(join(target, 'debug/weflow' + exe));
  const generator = join(target, `${chosen.profile}/examples/${chosen.example}${exe}`);
  const account = Bun.spawnSync([generator, join(target, chosen.dir), '--weflow', weflow], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  if (account.exitCode !== 0) process.exit(1);
  return { weflow, home: account.stdout.toString().trim() };
}

/** 在空闲端口上用随机令牌启动读 `WEFLOW_HOME` 目录 `home` 的 `weflow serve`（参数为 `args`，环境变量另加 `env`），
 * 等它启动后返回。 */
export async function startServe(weflow: string, home: string, args: string[], env: Record<string, string> = {}) {
  const probe = Bun.listen({ hostname: '127.0.0.1', port: 0, socket: { data() {} } });
  const port = probe.port;
  probe.stop(true);
  const token = crypto.getRandomValues(new Uint8Array(16)).toHex();
  const serve = Bun.spawn([weflow, '--json', 'serve', ...args, '--port', String(port)], {
    env: { ...process.env, ...env, WEFLOW_HOME: home, WEFLOW_HTTP_TOKEN: token }, stdio: ['ignore', 'ignore', 'pipe'],
  });
  // 一直读到 stderr 结束，服务端就不会因为管道写满而等待；它报的错误打印出来
  const started = Promise.withResolvers<void>();
  serve.exited.then(code => started.reject(new Error(`weflow serve stopped (${code}) before it started`)));
  (async () => {
    let rest = '';
    for await (const chunk of serve.stderr.pipeThrough(new TextDecoderStream())) {
      const lines = (rest + chunk).split(/\r?\n/);
      rest = lines.pop()!;
      for (const line of lines) {
        if (!line) continue;
        try {
          const event = JSON.parse(line);
          if (event.type === 'server_started') started.resolve();
          else if (event.level === 'error' || event.type === 'error') console.error('weflow serve:', event.message ?? line);
        } catch {
          console.error('weflow serve:', line);
        }
      }
    }
  })();
  await started.promise;
  return { serve, url: `http://127.0.0.1:${port}`, token };
}

/** 在 127.0.0.1 的空闲端口上启动假模型服务，等它启动后返回它的进程和地址。 */
export async function startFakeModel() {
  const fake = Bun.spawn([runnable(join(target, 'debug/weflow-fake-model' + exe))], { stdio: ['ignore', 'pipe', 'inherit'] });
  // 它只打印一行地址，之后不再输出
  const reader = fake.stdout.pipeThrough(new TextDecoderStream()).getReader();
  let line = '';
  while (!line.includes('\n')) {
    const { value, done } = await reader.read();
    if (done) throw new Error('weflow-fake-model stopped before it started');
    line += value;
  }
  reader.releaseLock();
  const started: { openaiBaseUrl: string; anthropicBaseUrl: string; key: string } = JSON.parse(line);
  return { fake, ...started };
}

/** 把 `WEFLOW_HOME` 目录 `home` 的 AI 设置指向假模型服务（OpenAI 格式，`fake-chat`），改了时返回 true。
 * 设置里写的是别的服务时不改；127.0.0.1 上的地址算作之前启动的假模型服务，它的端口每次运行都不同。 */
export function useFakeModel(weflow: string, home: string, fake: { openaiBaseUrl: string; key: string }) {
  const config = (...args: string[]) => Bun.spawnSync([weflow, '--json', 'config', ...args], {
    env: { ...process.env, WEFLOW_HOME: home }, stdio: ['ignore', 'pipe', 'pipe'],
  });
  const read = (key: string): unknown => {
    try { return JSON.parse(config('get', key).stdout.toString()).data; } catch { return null; }
  };
  const base = read('ai_model_api_base_url');
  if (typeof base === 'string' && base.trim() && !base.startsWith('http://127.0.0.1:')) return false;
  const settings: [string, string][] = [['ai_model_api_base_url', fake.openaiBaseUrl], ['ai_model_api_key', fake.key]];
  // 保留开发者选的接口格式和模型
  if (!read('ai_model_api_model')) settings.push(['ai_model_api_model', 'fake-chat']);
  // 同一个地址也提供 Anthropic 格式：地址以 /v1 结尾时，weflow 请求的是 /v1/messages
  for (const [key, value] of settings) config('set', key, value);
  return true;
}
