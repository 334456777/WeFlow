// `bun run shots`（#827）：给构建出的网页（web/dist，由 `bun run build` 生成）截图，判断改样式是否改变了画出的样子。
// 在无头 Chrome 里截 smoke/scenes.ts 的各个场景，服务端是读合成账号的 `weflow serve --ui-dir web/dist`
// （scripts/account.ts），浅色和深色主题各截一次，每个场景在自己的浏览器上下文的标签页里打开。截图前先等页面稳定：
// 字体和图片加载完，过渡结束，循环的动画（转圈、加载占位的扫光）停在开头。
//
//   bun run shots <name> [--skin <id>] [<word>...]
//                                       截图到 target/web-shots/<name>/（有 <word> 时只截名字含其中某个词的场景），
//                                       皮肤用 src/skin.ts 里的 <id>（不写时用默认皮肤）
//   bun run shots --compare <a> <b>     逐像素比较 <a> 和 <b>；标出差异的图写到 target/web-shots/<a>-vs-<b>/
//
// 截图随机器而不同（字体、Chrome 的版本），所以比较的两套截图要在同一台机器上、同一天截（日期按与今天的相对关系显示），
// 并由同一个 weflow 提供服务（见下面的 `pinned`）。
//
// 一套截图只属于一个皮肤，记在它的 `skin` 文件里：往里面补截另一个皮肤的场景会失败；
// 两套截图的皮肤不同时，--compare 会说明。
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { accounts, buildAccount, startServe, target } from '../scripts/account.ts';
import { Browser, findChrome, type Page } from './cdp.ts';
import { compare } from './compare.ts';
import { REST, scenes, type Scene, type Shoot } from './scenes.ts';

const DESKTOP = { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false };
const PHONE = { width: 390, height: 844, deviceScaleFactor: 1, mobile: true };
/** 同时截图的标签页数，每个在自己的窗口里。 */
const AT_ONCE = 3;
/** 每次都用同样的方式绘制：单线程的软件绘制，sRGB 色彩。否则圆角阴影的边缘每次会在一两个像素上差一点颜色。 */
const STEADY = ['--disable-gpu', '--num-raster-threads=1', '--disable-partial-raster', '--force-color-profile=srgb'];
/** 网页保存所选皮肤的键，即 skin.ts 的 SKIN_KEY。这里另写一遍，因为 skin.ts 不能在页面之外加载
 * （它导入的 i18n 模块在加载时设置文档的标题）。 */
const SKIN_KEY = 'weflow.skin';
/** 一套截图里记录皮肤的文件。 */
const SKIN_FILE = 'skin';

const out = join(target, 'web-shots');
const args = process.argv.slice(2);

if (args[0] === '--compare') {
  const [before, after] = args.slice(1);
  if (!before || !after) usage();
  const browser = await Browser.launch(findChrome(), join(out, 'profile'));
  try {
    const { same, differences } = await compare(browser, join(out, before), join(out, after), join(out, `${before}-vs-${after}`));
    const [a, b] = [before, after].map(set => skinOf(join(out, set)));
    if (a && b && a !== b) console.log(`${before} is in the skin ${a}, ${after} in ${b}`);
    for (const { file, text } of differences) console.log(`✗ ${file}: ${text}`);
    console.log(differences.length
      ? `${differences.length} of ${same + differences.length} shots differ; where: ${join(out, `${before}-vs-${after}`)}`
      : `all ${same} shots are the same`);
    process.exitCode = differences.length ? 1 : 0;
  } finally {
    await browser.close();
  }
} else {
  const [name, ...rest] = args;
  if (!name || !/^[\w-]+$/.test(name) || name === 'profile') usage();
  const at = rest.indexOf('--skin');
  const skin = at < 0 ? undefined : rest[at + 1];
  if (at >= 0 && !/^[\w-]+$/.test(skin ?? '')) usage();
  await shoot(name, at < 0 ? rest : rest.toSpliced(at, 2), skin).catch((error: Error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}

function usage(): never {
  console.error('usage: bun run shots <name> [--skin <id>] [<word>...] | bun run shots --compare <name> <name>');
  process.exit(2);
}

/** `dir` 里的截图所用的皮肤；没有 `skin` 文件时为 undefined。 */
function skinOf(dir: string): string | undefined {
  const file = join(dir, SKIN_FILE);
  return existsSync(file) ? readFileSync(file, 'utf8').trim() : undefined;
}

type Variant = { scheme: 'light' | 'dark'; contrast: boolean };

async function shoot(name: string, only: string[], skin: string | undefined): Promise<void> {
  const dist = join(import.meta.dir, '../dist');
  if (!existsSync(join(dist, 'index.html'))) {
    console.error('no build in web/dist: run `bun run build` first');
    process.exit(1);
  }
  const dir = join(out, name);
  const jobs = scenes
    .filter(scene => !only.length || only.some(word => scene.name.includes(word)))
    .flatMap(scene => variants(scene).map(variant => ({ scene, variant })));
  if (!jobs.length) {
    console.error('no scene has any of the words ' + only.join(', '));
    process.exit(2);
  }

  const { weflow: built, home } = buildAccount(accounts.dev);
  const weflow = pinned(built);
  console.log('served by ' + Bun.spawnSync([weflow, '--version']).stdout.toString().trim() + ' (' + weflow + ')');
  const browser = await Browser.launch(findChrome(), join(out, 'profile'), STEADY);
  // 同时截的几个场景（如两种主题的年度报告）各自启动任务：默认只能同时运行一个，后到的会被拒绝
  const { serve, url, token } = await startServe(weflow, home,
    ['--ui-dir', dist, '--no-browser', '--max-tasks', String(AT_ONCE)], { WEFLOW_LANG: 'zh' });
  const address = `${url}/ui/?token=${token}`;
  const started = performance.now();
  let failed = 0, shots = 0, next = 0;
  try {
    // 先在一个标签页里试这个皮肤：网页没有这个皮肤时只失败一次，而且是在动这套截图之前
    const probe = await browser.newPage({ isolated: true });
    const shown = await open(probe, address, skin).finally(() => probe.close());
    const kept = skinOf(dir);
    // 截全部场景时从头开始；只截部分场景时只替换这些场景的截图，皮肤要与这套截图相同
    if (only.length && kept && kept !== shown) throw new Error(`the shots in ${dir} are in the skin ${kept}: shoot ${shown} into a set of its own`);
    if (!only.length) rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });
    for (const { scene, variant } of jobs) {
      for (const file of readdirSync(dir)) if (file.startsWith(scene.name + '.') && file.endsWith(`.${suffix(variant)}.png`)) rmSync(join(dir, file));
    }
    writeFileSync(join(dir, SKIN_FILE), shown + '\n');
    console.log('in the skin ' + shown);
    const worker = async () => {
      while (next < jobs.length) {
        const { scene, variant } = jobs[next++];
        try {
          const taken = await run(browser, address, skin, scene, variant, dir);
          shots += taken;
          console.log(`✓ ${scene.name} (${suffix(variant)})`);
        } catch (error) {
          failed += 1;
          console.error(`✗ ${scene.name} (${suffix(variant)})\n  ${(error as Error).message}`);
        }
      }
    };
    await Promise.all(Array.from({ length: AT_ONCE }, worker));
  } finally {
    serve.kill();
    await serve.exited;
    await browser.close();
  }
  console.log(`${shots} shots in ${dir} (${Math.round((performance.now() - started) / 1000)} s)` + (failed ? `; ${failed} of ${jobs.length} scenes failed` : ''));
  process.exitCode = failed ? 1 : 0;
}

/**
 * 每套截图的服务端都用的 weflow：第一套截图时编译的 weflow 的副本，放在 target/web-shots/ 下（删掉后，
 * 下一套截图会复制一份新的）。重新编译的 weflow 在设置里显示另一个版本号和构建时间，这不是网页的变化，
 * 而截图只用来比较网页。
 */
function pinned(built: string): string {
  const path = join(out, basename(built));
  if (!existsSync(path)) {
    // 还没在这个 target 目录里截过图时，没有 target/web-shots/
    mkdirSync(out, { recursive: true });
    copyFileSync(built, path);
  }
  return path;
}

function variants(scene: Scene): Variant[] {
  const contrast = scene.contrast ? [false, true] : [false];
  return contrast.flatMap(contrast => (['light', 'dark'] as const).map(scheme => ({ scheme, contrast })));
}

function suffix(variant: Variant): string {
  return variant.scheme + (variant.contrast ? '-contrast' : '');
}

/**
 * 在 `page`（自己的上下文里的标签页，还没有保存任何东西）里用皮肤 `skin` 打开网页，不写时用默认皮肤；
 * 等它连上 weflow serve，返回它显示的皮肤。显示的不是要求的皮肤时失败（src/skin.ts 里没有的皮肤，
 * 或者样式表取不到的皮肤，都会让网页保持默认皮肤）。
 */
async function open(page: Page, address: string, skin: string | undefined): Promise<string> {
  // 在页面的第一个脚本读取之前写进去：index.html 在第一次绘制之前设好皮肤
  if (skin) await page.send('Page.addScriptToEvaluateOnNewDocument', { source: `localStorage.setItem(${JSON.stringify(SKIN_KEY)}, ${JSON.stringify(skin)});` });
  await page.goto(address);
  await page.waitFor('the page to connect to weflow serve', () => document.querySelector('.connection.ready') !== null);
  // main.tsx 在皮肤换上之后才绘制页面，所以现在生效的就是它
  const shown = await page.eval(() => document.documentElement.dataset.skin ?? '');
  if (skin && shown !== skin) throw new Error(`the page shows the skin ${shown}, not ${skin}: no skin ${skin} in src/skin.ts, or its sheet could not be fetched`);
  return shown;
}

/** 在自己的上下文里新开标签页，用皮肤 `skin` 运行场景，返回截了几张。 */
async function run(browser: Browser, address: string, skin: string | undefined, scene: Scene, variant: Variant, dir: string): Promise<number> {
  const page = await browser.newPage({ isolated: true });
  let taken = 0;
  try {
    await page.send('Emulation.setDeviceMetricsOverride', scene.phone ? PHONE : DESKTOP);
    await page.send('Emulation.setEmulatedMedia', {
      features: [
        { name: 'prefers-color-scheme', value: variant.scheme },
        { name: 'prefers-contrast', value: variant.contrast ? 'more' : 'no-preference' },
        { name: 'prefers-reduced-motion', value: 'no-preference' },
      ],
    });
    await open(page, address, skin);
    const shoot: Shoot = async (label, around) => {
      // 截整个视口时先把鼠标移开所有控件；只截一部分时，鼠标留在场景放下的位置
      if (!around) await page.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...REST });
      const left = await settle(page);
      if (left.length) console.warn(`  ${scene.name}${label ? ' ' + label : ''}: loading placeholders still on the page, in ${[...new Set(left)].join(', ')}`);
      const clip = around && await page.eval(({ selector, text, margin = 24 }) => {
        const element = [...document.querySelectorAll<HTMLElement>(selector)]
          .find(element => !text || (element.textContent ?? '').includes(text) || element.getAttribute('aria-label')?.includes(text));
        const box = element?.getBoundingClientRect();
        if (!box) return null;
        const x = Math.max(0, Math.floor(box.left - margin)), y = Math.max(0, Math.floor(box.top - margin));
        return { x, y, width: Math.min(innerWidth, Math.ceil(box.right + margin)) - x, height: Math.min(innerHeight, Math.ceil(box.bottom + margin)) - y };
      }, around);
      if (around && !clip) throw new Error(`nothing to shoot: no ${around.selector}`);
      await Bun.write(join(dir, `${scene.name}${label ? '.' + label : ''}.${suffix(variant)}.png`), await page.screenshot(clip || undefined));
      taken += 1;
    };
    await scene.run(page, shoot);
    return taken;
  } finally {
    await page.close();
  }
}

/**
 * 等到页面上没有东西还在自己变化：字体和视野里的图片加载完，所有过渡和有限次的动画结束，没有因滚动显示的滚动条，
 * 连接状态的标签已经淡出，没有提示条，折叠的卡片之外没有加载占位（或者已经过了五秒）；这几项前后各查一次。
 * 输入框失去焦点（光标会闪烁），无限循环的动画停在开头，再等页面画出一帧。返回剩下的加载占位（各自所在元素的类名）：
 * 有占位的截图不可信，它们随时可能消失。
 */
async function settle(page: Page): Promise<string[]> {
  await page.eval(() => document.fonts.ready.then(() => true));
  await page.eval(() => {
    const field = document.activeElement;
    if (field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) field.blur();
  });
  await calm(page);
  const deadline = Date.now() + 5_000;
  let placeholders: string[];
  // 折叠的卡片把内容（包括加载占位）留在看不见的地方，也不为它读取数据
  const left = () => [...document.querySelectorAll('.skeleton')].filter(element => !element.closest('.card.collapsed'))
    .map(element => element.parentElement?.className || element.className);
  while ((placeholders = await page.eval(left)).length && Date.now() < deadline) await Bun.sleep(100);
  await Bun.sleep(150);
  await calm(page);
  await page.eval(() => {
    for (const animation of document.getAnimations()) {
      if (animation.effect?.getComputedTiming().iterations !== Infinity) continue;
      animation.pause();
      animation.currentTime = 0;
    }
    return new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  return placeholders;
}

/**
 * 最多等三十秒（图片由 debug 构建解码，几个标签页同时在截），直到没有东西自己在变化；否则失败，并报出还在变化的东西。
 * 视野外的图片不算：懒加载的图片在视野外不会加载。
 */
async function calm(page: Page): Promise<void> {
  const changing = () => {
    const name = (element: Element | null | undefined) => element ? element.tagName.toLowerCase() + '.' + [...element.classList].join('.') : '?';
    const loading = [...document.images].find(img => {
      const box = img.getBoundingClientRect();
      return !img.complete && box.bottom > 0 && box.top < innerHeight && box.right > 0 && box.left < innerWidth;
    });
    if (loading) return 'a picture loading: ' + loading.getAttribute('src')?.replace(/access_token=[^&]*/, 'access_token=…');
    const shown = document.querySelector('.scrollbar.active, .connection:not(.quiet), .toast');
    if (shown) return name(shown);
    const moving = document.getAnimations().find(a => a.effect?.getComputedTiming().iterations !== Infinity && (a.playState === 'running' || a.pending));
    if (moving) return `${(moving as CSSTransition).transitionProperty ?? (moving as CSSAnimation).animationName ?? 'an animation'} of ${name((moving.effect as KeyframeEffect | null)?.target)}`;
    return '';
  };
  const deadline = Date.now() + 30_000;
  for (;;) {
    const what = await page.eval(changing);
    if (!what) return;
    if (Date.now() > deadline) throw new Error('the page did not settle: ' + what);
    await Bun.sleep(100);
  }
}
