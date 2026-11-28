// `bun run smoke`（#789）：在无头 Chrome 里试用构建出的网页（web/dist，由 `bun run build` 生成），
// 它像发布时一样由 Preact 渲染，服务端是读合成账号的 `weflow serve --ui-dir web/dist`（scripts/account.ts）。
// 先在中文的服务端上运行 smoke/checks.ts 的检查，再运行英文的检查，每项检查在自己的标签页里进行，检查完关闭。
// 失败的检查在 target/web-smoke/ 下留下截图。Chrome 按 smoke/cdp.ts 的方法查找（先看 CHROME，再看通常的安装位置）。
// `bun run smoke <word>...` 只运行名字含其中某个词的检查。
import { existsSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { accounts, buildAccount, startServe, target } from '../scripts/account.ts';
import { Browser, findChrome, type Page, type Problem } from './cdp.ts';
import { checks, englishChecks, type Check } from './checks.ts';

const only = process.argv.slice(2);
const dist = join(import.meta.dir, '../dist');
const out = join(target, 'web-smoke');
if (!existsSync(join(dist, 'index.html'))) {
  console.error('no build in web/dist: run `bun run build` first');
  process.exit(1);
}
mkdirSync(out, { recursive: true });

const DESKTOP = { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false };
const PHONE = { width: 390, height: 844, deviceScaleFactor: 1, mobile: true };

/** 页面可以报出的错误：「图片测试」的 ⑨ 一个文件都没有（dev_account.rs），所以它的缩略图和图片都找不到，
 * 与从没下载过的真实图片一样。 */
const expected = (problem: Problem) => problem.source === 'network' && problem.text.includes('status of 404')
  && /\/api\/chat\/image-data\?session-id=wxid_devpictures&local-id=18&/.test(problem.text);

/** 在新的标签页里运行 `check`，返回它是否通过。检查完关闭这个标签页，它与服务端的连接随之关闭
 * （每个标签页为实时消息开着一条连接，而 Chrome 对一个服务端最多开六条）；检查另外打开的标签页也一起关闭。 */
async function attempt(browser: Browser, server: { url: string; token: string }, check: Check, shot: string): Promise<boolean> {
  const started = performance.now();
  const address = `${server.url}/ui/?token=${server.token}`;
  const tabs: Page[] = [];
  const open = async () => {
    const page = await browser.newPage();
    tabs.push(page);
    await page.send('Emulation.setDeviceMetricsOverride', check.phone ? PHONE : DESKTOP);
    // 不保留之前的检查选过的东西（主题、收起的侧栏、卡片的顺序）
    if (tabs.length === 1) await page.send('Storage.clearDataForOrigin', { origin: server.url, storageTypes: 'local_storage' });
    await page.goto(address);
    await page.waitFor('the page to connect to weflow serve', () => document.querySelector('.connection.ready') !== null);
    return page;
  };
  try {
    await check.run(await open(), { address, open });
    const problems = tabs.flatMap(tab => tab.problems).filter(problem => !expected(problem));
    if (problems.length) throw new Error('the page logged errors:\n' + problems.map(p => `    ${p.source}: ${p.text}`).join('\n'));
    console.log(`✓ ${check.name} (${Math.round(performance.now() - started)} ms)`);
    return true;
  } catch (error) {
    console.error(`✗ ${check.name}\n  ${(error as Error).message}`);
    // 最后打开的标签页在最前面，检查就停在那里
    const page = tabs.at(-1);
    const waiting = (page?.waiting() ?? []).map(url => '    ' + url.replace(/access_token=[^&]*/, 'access_token=…'));
    if (waiting.length) console.error('  requests still waiting:\n' + waiting.join('\n'));
    // 有几个标签页时，列出它们各自占着的连接（#878）
    if (tabs.length > 1) {
      const held = await Promise.all(tabs.map(async (tab, i) =>
        `    tab ${i + 1} (${await tab.visibility()}): ${tab.streams().join(', ') || 'no event stream'}`));
      console.error('  the tabs:\n' + held.join('\n'));
    }
    try {
      if (page) {
        await Bun.write(shot, await page.screenshot());
        console.error(`  screenshot: ${shot}`);
      }
    } catch {
      // 页面已经不在了：前面打印的报错说明了原因
    }
    return false;
  } finally {
    for (const tab of tabs) await tab.close();
  }
}

const { weflow, home } = buildAccount(accounts.dev);
const browser = await Browser.launch(findChrome(), join(out, 'profile'));
let failed = 0, run = 0;
try {
  for (const [lang, all] of [['zh', checks], ['en', englishChecks]] as const) {
    const list = all.filter(check => !only.length || only.some(word => check.name.includes(word)));
    if (!list.length) continue;
    const { serve, url, token } = await startServe(weflow, home, ['--ui-dir', dist, '--no-browser'], { WEFLOW_LANG: lang });
    try {
      for (const check of list) {
        run += 1;
        if (!await attempt(browser, { url, token }, check, join(out, `${lang}-${all.indexOf(check) + 1}.png`))) failed += 1;
      }
    } finally {
      serve.kill();
      await serve.exited;
    }
  }
} finally {
  await browser.close();
}
console.log(failed ? `${failed} of ${run} checks failed` : `all ${run} checks passed`);
process.exit(failed ? 1 : 0);
