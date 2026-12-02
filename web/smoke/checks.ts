// 冒烟测试（#789）在构建出的网页上做的检查，服务端读的是 crates/weflow-cli/examples/dev_account.rs 的合成账号：
// 检查 Preact 可能渲染得与 React 不同的页面和交互（#787），按显示的文字和元素个数判断，不比较像素。
// 每项检查开始时，网页刚在它自己的标签页里打开；检查期间页面报出错误时，运行器同样判它失败。
import type { Page } from './cdp.ts';
import { HIDDEN_MS } from '../src/api/presence.ts';

export interface Check {
  name: string;
  /** 在手机屏幕（390 × 844）上检查；不设时用桌面的屏幕。 */
  phone?: boolean;
  run(page: Page, browsing: Browsing): Promise<void>;
}

/** 检查在自己的标签页之外还能做的事。 */
export interface Browsing {
  /** 打开网页的地址：带令牌的 `/ui/`，与 `weflow serve` 打印的相同。 */
  address: string;
  /** 在同一个浏览器的另一个标签页里打开网页，它在最前面，等它连上服务端后返回；随检查的标签页一起关闭。 */
  open(): Promise<Page>;
}

/** 等到 `selector` 匹配的元素个数被 `ok` 接受，返回这个个数。 */
function count(page: Page, what: string, selector: string, ok: (n: number) => boolean): Promise<number> {
  return page.until(what, ok, selector => document.querySelectorAll(selector).length, selector);
}

/** 等到 `tabs`（都在后台）都不再占着事件流（presence.ts）；
 * 过了 `HIDDEN_MS` 很久仍有标签页占着时失败，并说出是哪几个。 */
async function released(tabs: Page[]): Promise<void> {
  const deadline = Date.now() + HIDDEN_MS + 20_000;
  while (tabs.some(tab => tab.streams().length)) {
    if (Date.now() > deadline) {
      const held = tabs.flatMap((tab, i) => tab.streams().length ? [`tab ${i + 1}: ${tab.streams().join(', ')}`] : []);
      throw new Error(`tabs in the background still hold their event streams ${HIDDEN_MS / 1000 + 20} s on: ${held.join('; ')}`);
    }
    await Bun.sleep(200);
  }
}

/** 等到左侧列表（会话、发布者、商户）各行的 `aria-label` 通过 `ok`，按顺序返回它们。 */
function rows(page: Page, what: string, ok: (labels: string[]) => boolean): Promise<(string | null)[]> {
  return page.until(what, labels => ok(labels as string[]),
    () => [...document.querySelectorAll('.conversation-list .conversation-row')].map(row => row.getAttribute('aria-label')));
}

/** 等聊天页从服务端读到会话列表。 */
const conversations = (page: Page) => rows(page, 'the conversations', labels => labels.includes('选择林沐'));

const same = (a: unknown[], b: unknown[]) => a.length === b.length && a.every((value, i) => value === b[i]);

async function navigate(page: Page, label: string, panel: string): Promise<void> {
  await page.click('.sidebar .nav-item', label);
  await page.waitFor(`the ${panel} panel`, panel => document.querySelector(`.main-area > .panel[aria-label="${panel}"]`) !== null, panel);
}

/**
 * 在「设置」的「缓存」里打开一部分缓存的清理计划（`cache clear --dry-run`），路径比计划还长：路径在计划的边缘截断，
 * 计划不比所在的行宽，两个按钮都在可见范围内，各自中心处的元素就是按钮本身（#1072）。最后取消。
 */
async function clearPlanInView(page: Page, phone: boolean): Promise<void> {
  if (phone) {
    await page.click('.mobile-tab', '更多');
    await page.click('dialog.nav-sheet .nav-sheet-item', '设置');
    await page.waitFor('the settings panel', () => document.querySelector('.main-area > .panel[aria-label="设置"]') !== null);
  } else {
    await navigate(page, '设置', '设置');
  }
  await page.click('.settings-nav-row', '缓存');
  // 合成账号有文件的第一部分缓存，先滚到视野里：手机上它的按钮在面板可见区域的下面，中心却仍在视口里，
  // `click` 会把它当成被盖住，不会滚过去
  const part = '.cache-list > li > .secondary-button:not(:disabled)';
  await page.waitFor('a part with files', part => document.querySelector(part) !== null, part);
  await page.eval(part => document.querySelector(part)!.scrollIntoView({ block: 'center', behavior: 'instant' }), part);
  await page.click(part);
  await count(page, 'the clear plan', '.cache-list .clear-plan .account-path', n => n > 0);
  // 合成账号在 target 文件夹下，路径不会太长；真实账号的路径可能比任何屏幕都长
  await page.eval(() => {
    const deeper = Array.from({ length: 16 }, (_, i) => `a-folder-of-a-long-name-${i}`).join('/');
    for (const path of document.querySelectorAll('.cache-list .clear-plan .account-path')) path.textContent += '/' + deeper;
    // 把按钮滚到面板的中间，面板只能上下滚动
    const actions = document.querySelector('.cache-list .clear-plan-actions')!, pane = actions.closest('.message-pane')!;
    const box = actions.getBoundingClientRect(), shown = pane.getBoundingClientRect();
    pane.scrollBy({ top: box.top + box.height / 2 - (shown.top + shown.height / 2), behavior: 'instant' });
  });
  const inView = (b: { left: number; top: number; right: number; bottom: number; hit: boolean }, shown: { left: number; top: number; right: number; bottom: number }) =>
    b.hit && b.left >= shown.left && b.right <= shown.right && b.top >= shown.top && b.bottom <= shown.bottom;
  const plan = await page.until('the plan as wide as its row, its path cut short, both buttons in view',
    p => p.within && p.cut && p.buttons.length === 2 && p.buttons.every(b => inView(b, p.shown)), () => {
    const plan = document.querySelector('.cache-list .clear-plan')!;
    // 页面上可见的范围：视口，再按计划外面每个会裁掉溢出内容的框缩小
    let shown = { left: 0, top: 0, right: innerWidth, bottom: innerHeight };
    for (let box = plan.parentElement; box; box = box.parentElement) {
      if (getComputedStyle(box).overflowX === 'visible') continue;
      const r = box.getBoundingClientRect();
      shown = { left: Math.max(shown.left, r.left), top: Math.max(shown.top, r.top), right: Math.min(shown.right, r.right), bottom: Math.min(shown.bottom, r.bottom) };
    }
    const row = plan.parentElement!.getBoundingClientRect(), own = plan.getBoundingClientRect();
    return {
      shown: { left: Math.floor(shown.left), top: Math.floor(shown.top), right: Math.ceil(shown.right), bottom: Math.ceil(shown.bottom) },
      within: own.right <= row.right + 0.5,
      cut: [...plan.querySelectorAll('.account-path')].every(path => path.scrollWidth > path.clientWidth),
      buttons: [...plan.querySelectorAll('.clear-plan-actions button')].map(button => {
        const r = button.getBoundingClientRect();
        const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
        return { label: button.textContent, left: r.left, top: r.top, right: r.right, bottom: r.bottom, hit: Boolean(hit && button.contains(hit)) };
      }),
    };
  });
  if (plan.buttons.map(b => b.label).join() !== '取消,确认清理') throw new Error('the plan’s buttons: ' + JSON.stringify(plan.buttons));
  await page.click('.cache-list .clear-plan-actions button', '取消');
  await count(page, 'the plan gone', '.cache-list .clear-plan', n => n === 0);
}

/** 「图片测试」里消息 `id` 的图片上打开预览的按钮（dev_account.rs：① 是 2，⑧ 是 16）。 */
export const picture = (id: number) => `.message-row:has(img.message-thumb[src*="local-id=${id}&"]) button[aria-label="预览图片"]`;

export const checks: Check[] = [
  {
    name: 'records: the conversation list, a conversation, older messages on scrolling up',
    async run(page) {
      await rows(page, 'the conversations', labels => ['选择图片测试', '选择周末爬山群', '选择林沐', '选择微信支付'].every(l => labels.includes(l)));
      // 最新的会话已经打开：每种情况一条说明加一张图片，除了没有文件的 ⑨，缩略图都已解码
      await count(page, 'the messages of 图片测试', '[aria-label="图片测试的记录"] .message-row', n => n === 18);
      await page.until('8 thumbnails decoded', n => n === 8,
        () => [...document.querySelectorAll<HTMLImageElement>('img.message-thumb')].filter(img => img.complete && img.naturalWidth > 0).length);

      // 群聊：先是最新的 50 条消息，再往上一页一页地加载更早的，直到 240 条中的第一条
      await page.click('.conversation-row', '周末爬山群');
      const pane = '[aria-label="周末爬山群的记录"]';
      await count(page, 'the latest page of the group', `${pane} .message-row`, n => n === 50);
      const deadline = Date.now() + 20_000;
      while (await page.eval(pane => document.querySelectorAll(`${pane} .message-row`).length, pane) < 240) {
        if (Date.now() > deadline) throw new Error('scrolling up did not load the 240 messages of the group');
        await page.wheel(pane, -3000);
        await Bun.sleep(100);
      }
      await page.untilTexts('the start of the group', `${pane} .history-edge`, texts => texts[0] === '没有更早的消息了');
      const first = await page.texts(`${pane} .message-row`);
      if (!first[0]) throw new Error('the first message of the group is empty');
    },
  },
  {
    name: 'conversation search: by name and by kind',
    async run(page) {
      await rows(page, 'the conversations', labels => labels.length >= 10);
      await page.click('input[aria-label="搜索会话"]');
      await page.type('林');
      await rows(page, 'only 林沐', labels => same(labels, ['选择林沐']));
      await page.clear('input[aria-label="搜索会话"]');
      await rows(page, 'every conversation again', labels => labels.length >= 10);
      await page.click('.session-filter button', '群聊');
      await rows(page, 'only the group', labels => same(labels, ['选择周末爬山群']));
      await page.click('.session-filter button', '公众号');
      await rows(page, 'only the WeChat Pay account', labels => same(labels, ['选择微信支付']));
      await page.click('.session-filter button', '全部');
      await rows(page, 'every conversation again', labels => labels.length >= 10);
    },
  },
  {
    name: 'sidebar: folded and unfolded, its links working folded',
    async run(page) {
      const state = () => ({
        folded: document.querySelector('main.workspace')!.classList.contains('sidebar-collapsed'),
        label: document.querySelector('.sidebar-toggle')!.getAttribute('aria-label'),
        width: Math.round(document.querySelector('.sidebar')!.getBoundingClientRect().width),
      });
      await page.click('.sidebar-toggle');
      await page.until('the sidebar folded', s => s.folded && s.label === '展开侧边栏' && s.width < 100, state);
      await navigate(page, '朋友圈', '朋友圈浏览');
      await page.click('.sidebar-toggle');
      await page.until('the sidebar unfolded', s => !s.folded && s.label === '收起侧边栏' && s.width > 150, state);
    },
  },
  {
    name: 'settings: the colour theme, light, dark and the system’s',
    async run(page) {
      await navigate(page, '设置', '设置');
      await page.click('.settings-nav-row', '外观与浏览');
      const theme = () => {
        const [r, g, b] = getComputedStyle(document.documentElement).backgroundColor.match(/\d+/g)!.map(Number);
        return {
          theme: document.documentElement.dataset.theme,
          pressed: document.querySelector('.theme-group button[aria-pressed="true"]')?.textContent,
          light: (r + g + b) / 3 > 128,
          saved: localStorage.getItem('weflow.theme'),
        };
      };
      await page.click('.theme-group button', '深色');
      await page.until('the dark theme', t => t.theme === 'dark' && t.pressed === '深色' && !t.light && t.saved === 'dark', theme);
      await page.click('.theme-group button', '浅色');
      await page.until('the light theme', t => t.theme === 'light' && t.pressed === '浅色' && t.light && t.saved === 'light', theme);
      await page.click('.theme-group button', '跟随系统');
      await page.until('the system’s theme (light)', t => t.theme === 'light' && t.pressed === '跟随系统' && t.saved === null, theme);
      // 系统换成深色，页面收到变化后跟着换
      await page.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: 'dark' }] });
      await page.until('the system’s theme (dark)', t => t.theme === 'dark' && !t.light, theme);
    },
  },
  {
    // 什么都不保存：账号的设置保持开发者留下的样子
    name: 'AI settings: the private chats the insights are written for, ticked and unticked again (#1078)',
    async run(page) {
      await navigate(page, '设置', '设置');
      await page.click('.settings-nav-row', 'AI 见解');
      const state = () => ({
        ticked: Object.fromEntries([...document.querySelectorAll('.insight-session-list .checkbox')]
          .map(row => [row.textContent, (row.querySelector('input') as HTMLInputElement).checked])),
        // 读取设置期间没有保存按钮
        unsaved: (document.querySelector('.ai-form button[type="submit"]') as HTMLButtonElement | null)?.disabled === false,
      });
      const before = await page.until('the private chats', s => '周舟' in s.ticked && !s.unsaved, state);
      await page.click('.insight-session-list .checkbox', '周舟');
      await page.until('周舟 ticked or unticked, to be saved', s => s.ticked['周舟'] === !before.ticked['周舟'] && s.unsaved, state);
      await page.click('.insight-session-list .checkbox', '周舟');
      await page.until('周舟 as saved, nothing to save', s => s.ticked['周舟'] === before.ticked['周舟'] && !s.unsaved, state);
    },
  },
  {
    // 合成账号里没有未识别的内容：先看服务端自己的回答，再换成遇到了两种的回答
    name: 'unrecognized content: none here; met, it is marked, its report shown and linked, the mark gone once dismissed (#1533)',
    async run(page) {
      const marks = () => [...document.querySelectorAll('.nav-mark')].map(mark => mark.closest('button')!.textContent);
      await navigate(page, '设置', '设置');
      await page.click('.settings-nav-row', '未识别的内容');
      await page.untilTexts('nothing unrecognized', '.settings-detail:not([hidden]) h4', texts => texts.includes('没有未识别的内容'));
      await page.until('no mark', m => m.length === 0, marks);

      await page.eval(() => {
        const real = window.fetch;
        const items = [{ kind: 'localType', localType: 12345, count: 2 }, { kind: 'oddCell', count: 1 }];
        const report = { title: 't', body: 'the report\n'.repeat(60), url: 'https://github.com/334456777/WeFlow/issues/new?title=t&body=b', truncated: true };
        window.fetch = Object.assign((input: RequestInfo | URL, init?: RequestInit) => String(input) === '/db/unrecognized'
          ? Promise.resolve(new Response(JSON.stringify({ success: true, data: { items, report } }), { headers: { 'Content-Type': 'application/json' } }))
          : real(input, init), real);
      });
      // 离开设置再回来，分区重新打开、重新读取
      await navigate(page, '微信支付', '微信支付浏览');
      await navigate(page, '设置', '设置');
      await page.until('the settings and their section marked', m => m.length === 2 && m[0] === '设置' && m[1]!.startsWith('未识别的内容'), marks);
      const shown = await page.until('the report', s => s.text.startsWith('the report') && s.href !== null, () => {
        const pane = document.querySelector('.settings-detail:not([hidden])')!, link = pane.querySelector('a');
        return { text: pane.querySelector('.console-output')?.textContent ?? '', href: link?.getAttribute('href') ?? null, target: link?.target, rel: link?.rel };
      });
      if (!shown.href!.startsWith('https://github.com/334456777/WeFlow/issues/new?') || shown.target !== '_blank' || shown.rel !== 'noopener noreferrer') throw new Error('the link: ' + JSON.stringify(shown));
      await page.click('.settings-detail:not([hidden]) button', '不再提示');
      await page.until('the marks gone', m => m.length === 0, marks);
    },
  },
  {
    name: 'settings: a clear plan of the cache, its long path cut short, both its buttons in view (#1072)',
    run: page => clearPlanInView(page, false),
  },
  {
    name: 'phone: a clear plan of the cache, its long path cut short, both its buttons in view (#1072)',
    phone: true,
    run: page => clearPlanInView(page, true),
  },
  {
    // 默认以外的皮肤还没下载完时，index.html 隐藏页面，由 skin.ts 显示；这里保存的皮肤不存在，所以立即显示
    name: 'a skin kept that this page does not have: the default skin, the page shown before the first paint gives up (#830)',
    async run(page, browsing) {
      await page.eval(() => localStorage.setItem('weflow.skin', 'gone'));
      try {
        await page.goto(browsing.address);
        await page.until('the default skin, shown within 2.5 s', s => s.skin === 'neumorphism' && !s.pending && s.shown && s.at < 2500, () => ({
          skin: document.documentElement.dataset.skin,
          pending: 'skinPending' in document.documentElement.dataset,
          shown: getComputedStyle(document.body).visibility === 'visible',
          at: performance.now(),
        }));
        await conversations(page);
        // 皮肤的样式表还没下载完时，页面什么都不显示
        const hidden = await page.eval(() => {
          document.documentElement.dataset.skinPending = '';
          const visibility = getComputedStyle(document.body).visibility;
          delete document.documentElement.dataset.skinPending;
          return visibility;
        });
        if (hidden !== 'hidden') throw new Error('the page shows while a skin is pending: ' + hidden);
      } finally {
        await page.eval(() => localStorage.removeItem('weflow.skin'));
      }
    },
  },
  {
    // 不依赖已登记的皮肤：给页面加上外形层的属性和检查自己的令牌（styles/roles.css）
    name: 'shapes: a button drawn by its layer, clipped there and not itself, its hover too; chips turned each its own way (#831)',
    async run(page) {
      await conversations(page);
      await page.eval(() => {
        document.documentElement.dataset.shapes = '';
        const style = document.createElement('style');
        style.id = 'shapes-check';
        style.textContent = ':root { --button-clip: polygon(0 0, 100% 4px, 100% 100%, 0 calc(100% - 4px)); '
          + '--button-drop: drop-shadow(0 2px 2px rgb(0 0 0 / .3)); --option-tilt: 3deg; --row-hover-track: none; }';
        document.head.append(style);
      });
      try {
        const look = () => {
          const shadow = (name: string) => {
            const probe = document.body.appendChild(document.createElement('div'));
            probe.style.boxShadow = `var(${name})`;
            const value = getComputedStyle(probe).boxShadow;
            probe.remove();
            return value;
          };
          const button = document.querySelector('.primary-button')!;
          const own = getComputedStyle(button), layer = getComputedStyle(button, '::before');
          return {
            own: [own.position, own.isolation, own.clipPath, own.backgroundColor, own.boxShadow, own.filter.startsWith('drop-shadow')].join(' '),
            layer: [layer.content, layer.clipPath.startsWith('polygon'), layer.backgroundColor !== 'rgba(0, 0, 0, 0)'].join(' '),
            lift: layer.boxShadow === shadow('--button-shadow') ? 'rest' : layer.boxShadow === shadow('--button-shadow-hover') ? 'hover' : layer.boxShadow,
            // 导出卡片里并排的格式芯片
            turns: [...document.querySelector('.chip')!.parentElement!.querySelectorAll(':scope > .chip')].map(chip => parseFloat(getComputedStyle(chip).rotate)),
            hollow: getComputedStyle(document.querySelector('.hover-hollow')!).display,
          };
        };
        // 外形层接手阴影时，按钮自己的阴影是淡出的
        const drawn = await page.until('the button drawn by its layer, not itself', s => s.lift === 'rest'
          && s.own === 'relative isolate none rgba(0, 0, 0, 0) none true' && s.layer === '"" true true', look);
        if (drawn.turns.length < 5 || drawn.turns.some(turn => !(Math.abs(turn) <= 3)) || new Set(drawn.turns).size < drawn.turns.length) {
          throw new Error('the chips’ turns: ' + drawn.turns.join(', '));
        }
        if (drawn.hollow !== 'none') throw new Error('the hover hollow of a skin without one: ' + drawn.hollow);
        await page.hover('.primary-button');
        await page.until('the button’s hover on its layer', s => s.lift === 'hover', look);
      } finally {
        await page.eval(() => {
          delete document.documentElement.dataset.shapes;
          document.getElementById('shapes-check')?.remove();
        });
      }
    },
  },
  {
    // 不依赖已登记的皮肤：给页面加上检查自己的装饰和进入动画的令牌（Backdrop.tsx、motion.ts 的 pageIn）
    name: 'decoration: under the page and out of the way, another at each page turn, the skin’s page-in; still with reduced motion (#832)',
    async run(page) {
      await conversations(page);
      // 新拟态没有装饰层
      const none = await page.eval(() => document.querySelectorAll('.backdrop').length);
      if (none) throw new Error(`${none} decoration layers under neumorphism`);
      await page.eval(() => {
        const style = document.createElement('style');
        style.id = 'backdrop-check';
        style.textContent = ':root { --backdrop-count: 2; --page-in: probe-in 400ms linear; } @keyframes probe-in { from { opacity: .5; } }';
        document.head.append(style);
      });
      const state = () => {
        const layer = document.querySelector<HTMLElement>('.backdrop');
        const look = layer && getComputedStyle(layer);
        const panel = document.querySelector('.main-area > .panel')!;
        return {
          layer: layer && look ? [layer.getAttribute('aria-hidden'), look.position, look.zIndex, look.pointerEvents].join(' ') : 'none',
          turn: layer?.dataset.turn,
          playing: panel.getAnimations().some(animation => (animation as CSSAnimation).animationName === 'probe-in'),
          // 动画放完后交还给样式表
          own: (panel as HTMLElement).style.animation,
          page: panel.getAttribute('aria-label'),
        };
      };
      try {
        // 装饰层在下一次换页时出现，显示第二张装饰
        await page.click('.sidebar .nav-item', '朋友圈');
        const shown = await page.until('the next decoration, the page brought in by the skin', s => s.page === '朋友圈浏览' && s.turn === '1' && s.playing, state);
        if (shown.layer !== 'true fixed -1 none') throw new Error('the decoration: ' + shown.layer);
        await page.until('the page in, its animation given back', s => !s.playing && s.own === '', state);
        await page.click('.sidebar .nav-item', '微信支付');
        await page.until('the decoration after it, the first again, the page in', s => s.page === '微信支付浏览' && s.turn === '0' && !s.playing, state);
        // 减少动画时：不播放动画，装饰也不换
        await page.send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'reduce' }] });
        await page.click('.sidebar .nav-item', '聊天');
        const still = await page.until('the records again', s => Boolean(s.page?.endsWith('记录浏览')), state);
        if (still.turn !== '0' || still.playing) throw new Error('with reduced motion: ' + JSON.stringify(still));
      } finally {
        await page.eval(() => document.getElementById('backdrop-check')?.remove());
      }
    },
  },
  {
    name: 'picture preview: opened, the one before, closed with Escape and the close button, opened as it flies back',
    async run(page) {
      await count(page, 'the messages of 图片测试', '[aria-label="图片测试的记录"] .message-row', n => n === 18);
      const preview = () => {
        const dialog = document.querySelector<HTMLDialogElement>('dialog.preview-dialog')!;
        const img = dialog.querySelector<HTMLImageElement>('.preview-stage img');
        return {
          open: dialog.open,
          place: dialog.querySelector('header .num')?.textContent?.trim() ?? null,
          decoded: Boolean(img?.complete && img.naturalWidth > 0),
          src: img?.getAttribute('src') ?? '',
        };
      };
      await page.click(picture(16));
      await page.until('⑧ in the preview', p => p.open && p.place === '8 / 9' && p.decoded && p.src.includes('local-id=16&'), preview);
      await page.click('dialog.preview-dialog button[aria-label="上一个"]');
      await page.until('⑦ in the preview', p => p.open && p.place === '7 / 9' && p.decoded && p.src.includes('local-id=14&'), preview);
      await page.press('Escape');
      await page.until('the preview closed', p => !p.open, preview);
      await page.click(picture(16));
      await page.until('⑧ in the preview again', p => p.open && p.place === '8 / 9' && p.decoded, preview);
      // ⑧ 飞回缩略图；飞行途中点缩略图会再次打开它（#844）
      const thumb = await page.eval(selector => {
        const box = document.querySelector(selector)!.getBoundingClientRect();
        return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
      }, picture(16));
      await page.click('dialog.preview-dialog button[aria-label="关闭预览"]');
      await page.until('⑧ flying back', p => !p.open, preview);
      await page.clickAt(thumb);
      await page.until('⑧ opened as it flew back', p => p.open && p.place === '8 / 9' && p.decoded, preview);
      await page.click('dialog.preview-dialog button[aria-label="关闭预览"]');
      await page.until('the preview closed', p => !p.open, preview);
    },
  },
  {
    name: 'Moments: the timeline, filtered by poster',
    async run(page) {
      await navigate(page, '朋友圈', '朋友圈浏览');
      const posts = (what: string, ok: (texts: string[]) => boolean) => page.untilTexts(what, 'article.moment .moment-text', ok);
      await posts('the three posts', texts => same(texts, ['山顶的风很大，但是值得', '周末的书店', '新学的菜，第一次就成功了']));
      await rows(page, 'the posters', labels => same(labels, ['全部朋友圈，3 条', '只看陈一苇，1 条', '只看林沐，1 条', '只看我，1 条']));
      await page.click('.conversation-row', '只看林沐');
      await posts('林沐’s post', texts => same(texts, ['山顶的风很大，但是值得']));
      await page.click('.conversation-row', '全部朋友圈');
      await posts('the three posts again', texts => texts.length === 3);
    },
  },
  {
    name: 'WeChat Pay: the merchants, the payments and their total',
    async run(page) {
      await navigate(page, '微信支付', '微信支付浏览');
      await rows(page, 'the merchants', labels => same(labels, ['全部商户，6 笔', '只看山野户外用品，2 笔', '只看周末书店，1 笔', '只看楼下面馆，1 笔', '只看街角便利店，1 笔', '只看城市地铁，1 笔']));
      const payments = (what: string, ok: (labels: string[]) => boolean) => page.until(what, labels => ok(labels as string[]),
        () => [...document.querySelectorAll('.payments .pay-card')].map(card => card.getAttribute('aria-label')));
      await payments('the six notices', labels => labels.length === 6 && labels[0] === '楼下面馆，28.00 元');
      await page.untilTexts('the refund', '.payments .pay-amount.refund', texts => same(texts, ['+89.00']));
      await page.untilTexts('the total of six', '#card-pay-summary .card-summary', texts => same(texts, ['6 笔']));
      await page.click('.conversation-row', '山野户外用品');
      await payments('the two of 山野户外用品', labels => labels.length === 2 && labels.every(l => l.startsWith('山野户外用品')));
      await page.untilTexts('the total of two', '#card-pay-summary .card-summary', texts => same(texts, ['2 笔']));
      // 筛选卡片里与时间范围并列的一行显示选中的商户
      await page.untilTexts('the merchant in the filter card', '#card-body-pay-filter .pay-filter-merchant', texts => same(texts, ['山野户外用品']));
    },
  },
  {
    name: 'calendar popover: opened, another month, a day picked, closed with Escape',
    async run(page) {
      const start = '#card-body-export .date-field[aria-label^="开始日期"]';
      await page.click(start);
      const title = () => document.querySelector('.calendar-popover .calendar-title')?.textContent ?? null;
      const shown = await page.waitFor('the calendar', title);
      await count(page, 'today in the calendar', '.calendar-popover td.calendar-day.today', n => n === 1);
      await page.click('.calendar-popover button[aria-label="上一个月"]');
      await page.until('the month before', t => t !== null && t !== shown, title);
      await page.click('.calendar-popover td.calendar-day:not([aria-disabled="true"])');
      await page.until('the start date picked', (label: string | null) => label !== null && !label.includes('未选择'),
        start => document.querySelector(start)?.getAttribute('aria-label') ?? null, start);
      if (await page.eval(() => document.querySelector('.calendar-popover') === null)) await page.click(start);
      await page.waitFor('the calendar open', () => document.querySelector('.calendar-popover') !== null);
      await page.press('Escape');
      await page.waitFor('the calendar closed', () => document.querySelector('.calendar-popover') === null);
    },
  },
  {
    name: 'console: cards opened and closed, a search in the conversation',
    async run(page) {
      await page.untilTexts('the cards', '.console .card-title', texts => same(texts, ['导出', '任务中心', '搜索', '会话资料', '媒体文件']));
      const collapsed = (id: string) => page.eval(id => document.getElementById('card-' + id)!.closest('.card')!.classList.contains('collapsed'), id);
      await page.click('#card-info');
      await page.untilTexts('the conversation’s facts', '#card-body-info .info-grid dd', texts => texts[0] === '18 条');
      if (await collapsed('info')) throw new Error('the info card did not open');
      await page.click('#card-search');
      await page.click('input[aria-label="搜索此会话的消息"]');
      await page.type('原图');
      await page.press('Enter');
      await page.untilTexts('the results', '.search-results .search-result', texts => texts.length === 5 && texts.every(t => t.includes('原图')));
      await page.untilTexts('their count', '.search-results .results-count', texts => texts[0]?.startsWith('找到 5 条记录'));
      await page.click('#card-info');
      await page.until('the info card closed', Boolean, id => document.getElementById('card-' + id)!.closest('.card')!.classList.contains('collapsed'), 'info');
    },
  },
  {
    // 周舟的会话最后是两张链接卡片（dev_account.rs）：Preact 把任何地址原样交给 href
    name: 'link cards: a web page opens in a new tab, javascript: is no link (#818)',
    async run(page) {
      const policy = await page.eval(async () => (await fetch(location.pathname)).headers.get('content-security-policy') ?? '');
      if (!/script-src 'self' 'sha256-[A-Za-z0-9+/]+=*';/.test(policy) || !policy.includes("frame-ancestors 'none'")) {
        throw new Error('the page is sent without its Content-Security-Policy: ' + policy);
      }
      await conversations(page);
      await page.click('.conversation-row', '周舟');
      const pane = '[aria-label="周舟的记录"]';
      await count(page, 'the two link cards', `${pane} .link-bubble`, n => n === 2);
      const links = await page.eval(pane => [...document.querySelectorAll(`${pane} a`)].map(a => [a.getAttribute('href'), a.getAttribute('target')]), pane);
      if (JSON.stringify(links) !== JSON.stringify([['https://example.com/route', '_blank']])) throw new Error('the links of the chat: ' + JSON.stringify(links));
    },
  },
  {
    name: 'phone: a conversation and back, the tabs at the bottom',
    phone: true,
    async run(page) {
      const visible = (selector: string) => page.eval(selector => (document.querySelector(selector)?.getBoundingClientRect().width ?? 0) > 0, selector);
      await rows(page, 'the conversations', labels => labels.length >= 10);
      if (await visible('.sidebar')) throw new Error('the sidebar shows on a phone');
      await page.click('.conversation-row', '林沐');
      await page.waitFor('林沐’s messages in full width', () => {
        const pane = document.querySelector('[aria-label="林沐的记录"]')?.getBoundingClientRect();
        return pane && pane.width > 300 && document.querySelectorAll('[aria-label="林沐的记录"] .message-row').length > 0;
      });
      await page.click('button[aria-label="返回对话列表"]');
      await page.waitFor('the list again', () => (document.querySelector('.session-pane')?.getBoundingClientRect().width ?? 0) > 300);
      await page.click('.mobile-tab', '朋友圈');
      await count(page, 'the posts', 'article.moment', n => n === 3);
    },
  },
  {
    // Chrome 对同一个服务端最多开六条连接，所有标签页共用，而每个页面都占着一条事件流：
    // 在后台的页面过一会儿就放开它（src/api/presence.ts）
    name: 'tabs: eight in one browser, the newest still reads its records (#799)',
    async run(page, browsing) {
      await conversations(page);
      // 五个标签页占五条事件流，留一条连接给请求；在第一个放开事件流之前打开第六个，它就要等，最长等 HIDDEN_MS（#878）
      const tabs = [page];
      for (let n = 2; n <= 5; n++) {
        const tab = await browsing.open();
        await conversations(tab);
        tabs.push(tab);
      }
      // 最新的标签页后面的四个在隐藏 HIDDEN_MS 之后放开事件流；机器忙时 Chrome 会放慢后台标签页的定时器，放开得更晚
      await released(tabs.slice(0, -1));
      for (let n = 6; n <= 8; n++) await conversations(await browsing.open());
    },
  },
  {
    // 离开的页面进入往返缓存（back/forward cache），在那里不占事件流
    name: 'the page left and opened again, seven times in one tab (#799)',
    async run(page, browsing) {
      await conversations(page);
      for (let n = 0; n < 7; n++) {
        await page.goto(browsing.address);
        await page.waitFor('the page to connect to weflow serve', () => document.querySelector('.connection.ready') !== null);
        await conversations(page);
      }
    },
  },
];

/** 在语言为英文的服务端上运行：网页显示英文，英文的 chunk 已经加载。 */
export const englishChecks: Check[] = [
  {
    name: 'English: the navigation, a page and the console',
    async run(page) {
      await page.until('the links in English', labels => ['Chats', 'Moments', 'WeChat Pay', 'Contacts', 'Settings'].every(l => labels.includes(l)),
        () => [...document.querySelectorAll('.sidebar .nav-item')].map(item => item.getAttribute('aria-label')));
      await page.untilTexts('the cards in English', '.console .card-title', texts => texts.includes('Tasks'));
      await page.click('.sidebar .nav-item', 'Moments');
      await count(page, 'the posts', 'article.moment', n => n === 3);
      const chinese = await page.eval(() => /[一-鿿]/.test(document.querySelector('.sidebar')!.textContent ?? ''));
      if (chinese) throw new Error('the sidebar has Chinese in it');
    },
  },
];
