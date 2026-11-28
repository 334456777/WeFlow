// `bun run dev`（#333）：Vite 从这些源码提供的网页，与 `bun run build` 构建出的相同。
// 不设下面两个环境变量时只启动 Vite，后面没有服务端：网页由示例服务端（src/mock，#879）自己回答。
// 设了 WEFLOW_SERVE_URL（在 shell 或 web/.env.local 里）时，代理转给那个服务端并带上 WEFLOW_HTTP_TOKEN，不再启动别的。
// 设了 WEFLOW_DEV_ACCOUNT（同样写在这两处之一）时，在空闲端口上启动读合成账号的 `weflow serve`，它有自己的令牌，
// 由代理加到请求上：`dev`（crates/weflow-cli/examples/dev_account.rs）或基准账号 `bench`
// （crates/weflow-cli/examples/bench_account.rs，#488），规模和多样性与真实账号相当，但其中的 JPEG 不是真正的图片；
// 第一次构建要一两分钟，在 target/bench-account 下占约 2.5 GB。不读取真实微信账号的任何内容。
// 账号的 AI 设置指向一起启动的假模型服务（crates/weflow-fake-model），除非设置里写的是别的服务。
// 参数传给 Vite：`bun run dev --host`。只在 Bun 上运行（#360），Vite 也由 Bun 运行。
import { join } from 'node:path';
import { loadEnv } from 'vite';
import { accounts, buildAccount, startFakeModel, startServe, useFakeModel } from './account.ts';

const web = join(import.meta.dir, '..');

function vite(env) {
  return Bun.spawn([process.execPath, join(web, 'node_modules/vite/bin/vite.js'), ...process.argv.slice(2)], {
    cwd: web, stdio: ['inherit', 'inherit', 'inherit'], env: { ...process.env, ...env },
  });
}

const env = loadEnv('development', web, 'WEFLOW_');
const chosen = Object.hasOwn(accounts, env.WEFLOW_DEV_ACCOUNT ?? '') ? accounts[env.WEFLOW_DEV_ACCOUNT] : null;
if (env.WEFLOW_DEV_ACCOUNT && !chosen) {
  console.error(`WEFLOW_DEV_ACCOUNT=${env.WEFLOW_DEV_ACCOUNT}: use one of ${Object.keys(accounts).join(', ')}`);
  process.exit(1);
}

if (env.WEFLOW_SERVE_URL || !chosen) {
  if (!env.WEFLOW_SERVE_URL) console.log('no weflow serve: the page shows the sample records (WEFLOW_DEV_ACCOUNT=dev serves the synthetic account)');
  const page = vite({});
  // 只结束这个脚本时（不是 Ctrl-C，它会同时到达两个进程）也停掉 Vite
  for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => page.kill(signal));
  process.exit(await page.exited);
} else {
  const { weflow, home } = buildAccount(chosen);
  const model = await startFakeModel().catch(error => {
    console.error(error.message);
    process.exit(1);
  });
  if (useFakeModel(weflow, home, model)) console.log(`fake model API: ${model.openaiBaseUrl} (OpenAI), ${model.anthropicBaseUrl} (Anthropic)`);
  const { serve, url, token } = await startServe(weflow, home, ['--api-only']).catch(error => {
    model.fake.kill();
    console.error(error.message);
    process.exit(1);
  });
  let page = null;
  const stop = code => {
    page?.kill();
    serve.kill();
    model.fake.kill();
    process.exit(code);
  };
  serve.exited.then(code => {
    console.error(`weflow serve stopped (${code}); the page has no server now`);
    stop(code || 1);
  });
  console.log(`weflow serve: the synthetic account (${chosen.example}) on ${url}`);
  page = vite({ WEFLOW_SERVE_URL: url, WEFLOW_HTTP_TOKEN: token });
  page.exited.then(code => stop(code ?? 0));
  for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => stop(0));
}
