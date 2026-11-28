// 冒烟测试（#789）用到的一小部分 Chrome DevTools Protocol，经 Bun 自己的 WebSocket 发送：以无头模式、
// 用单独的 profile 启动 Chrome，在其中打开标签页，用真实的输入事件操作（构建出的网页由 Preact 渲染，它监听原生事件），
// 并收集页面报出的错误。
import { mkdirSync, rmSync } from 'node:fs';

type Message = { id?: number; method?: string; params?: any; result?: any; error?: { message: string }; sessionId?: string };

/** Chrome 通常所在的位置：先看 `CHROME`，再看各系统上稳定版的安装位置；都找不到时抛出异常。 */
export function findChrome(): string {
  const candidates = [
    process.env.CHROME,
    ...(process.platform === 'win32'
      ? [process.env.PROGRAMFILES, process.env['PROGRAMFILES(X86)'], process.env.LOCALAPPDATA]
        .filter(Boolean).map(dir => dir + '\\Google\\Chrome\\Application\\chrome.exe')
      : process.platform === 'darwin'
        ? ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome']
        : ['google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser'].map(name => Bun.which(name))),
  ];
  const found = candidates.find(path => path && Bun.file(path).size > 0);
  if (!found) throw new Error('Chrome not found: set CHROME to its executable');
  return found;
}

export class Browser {
  private next = 1;
  private readonly waiting = new Map<number, { resolve: (value: any) => void; reject: (error: Error) => void; method: string }>();
  private readonly listeners = new Set<(message: Message) => void>();

  private constructor(private readonly process: Bun.Subprocess, private readonly socket: WebSocket, private readonly profile: string) {
    socket.addEventListener('message', event => {
      const message: Message = JSON.parse(String(event.data));
      if (message.id !== undefined) {
        const call = this.waiting.get(message.id);
        this.waiting.delete(message.id);
        if (message.error) call?.reject(new Error(`${call.method}: ${message.error.message}`));
        else call?.resolve(message.result);
      } else {
        for (const listener of this.listeners) listener(message);
      }
    });
    socket.addEventListener('close', () => {
      for (const call of this.waiting.values()) call.reject(new Error(`${call.method}: Chrome went away`));
      this.waiting.clear();
    });
  }

  /** 以无头模式启动 Chrome，调试端口由它自己选，`profile` 里是空的 profile（关闭时删除），另加 `flags`。 */
  static async launch(chrome: string, profile: string, flags: string[] = []): Promise<Browser> {
    rmSync(profile, { recursive: true, force: true });
    mkdirSync(profile, { recursive: true });
    const process = Bun.spawn([
      chrome, '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`,
      '--no-first-run', '--no-default-browser-check', '--disable-background-networking', '--disable-extensions',
      '--disable-sync', '--password-store=basic', '--use-mock-keychain', '--mute-audio', ...flags, 'about:blank',
    ], { stdin: 'ignore', stdout: 'ignore', stderr: 'pipe' });
    // Chrome 把调试端点的地址写在 stderr 上；其余输出读出后丢弃
    const address = await new Promise<string>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('Chrome did not open its debugging port')), 30_000);
      (async () => {
        let text = '';
        for await (const chunk of process.stderr.pipeThrough(new TextDecoderStream())) {
          text += chunk;
          const found = /DevTools listening on (ws:\/\/\S+)/.exec(text);
          if (found) {
            clearTimeout(timer);
            resolve(found[1]);
            text = '';
          }
        }
      })().catch(reject);
      process.exited.then(code => reject(new Error(`Chrome stopped (${code}) before its debugging port opened`)));
    });
    const socket = new WebSocket(address);
    await new Promise((resolve, reject) => {
      socket.addEventListener('open', resolve, { once: true });
      socket.addEventListener('error', () => reject(new Error('cannot connect to Chrome at ' + address)), { once: true });
    });
    return new Browser(process, socket, profile);
  }

  send<T = any>(method: string, params: object = {}, sessionId?: string): Promise<T> {
    const id = this.next++;
    return new Promise<T>((resolve, reject) => {
      this.waiting.set(id, { resolve, reject, method });
      this.socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
    });
  }

  on(listener: (message: Message) => void): () => void {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  /**
   * 新开一个标签页，在同一条连接上附加到它。`isolated` 时，标签页有自己的窗口和浏览器上下文，存储和连接都是自己的，
   * 不论开着多少别的标签页都处于显示状态（一个窗口里只有最前面的标签页可见）；上下文随标签页一起关闭。
   */
  async newPage({ isolated = false } = {}): Promise<Page> {
    const context = isolated ? (await this.send('Target.createBrowserContext')).browserContextId as string : undefined;
    const { targetId } = await this.send('Target.createTarget', { url: 'about:blank', ...(context ? { browserContextId: context, newWindow: true } : {}) });
    const { sessionId } = await this.send('Target.attachToTarget', { targetId, flatten: true });
    const page = new Page(this, targetId, sessionId, context);
    await page.init();
    return page;
  }

  async close(): Promise<void> {
    try {
      await Promise.race([this.send('Browser.close'), Bun.sleep(5_000)]);
    } catch {
      // 已经不在了
    }
    this.socket.close();
    this.process.kill();
    await this.process.exited;
    // Chrome 的辅助进程可能还会占用 profile 的文件一小会儿
    for (let attempt = 0; attempt < 10; attempt++) {
      try {
        rmSync(this.profile, { recursive: true, force: true });
        return;
      } catch {
        await Bun.sleep(200);
      }
    }
  }
}

/** 页面报出的错误、抛出的异常，或者页面的一个失败的请求。 */
export type Problem = { source: string; text: string };

export class Page {
  /** 打开页面以来的错误：console.error 和 console.assert、未捕获的异常和加载失败。 */
  readonly problems: Problem[] = [];
  private loaded = Promise.withResolvers<void>();
  /** 已经发出、还没有回答的请求，以 id 为键：地址和请求的种类（`Fetch`、`EventSource`、`Image` 等）。 */
  private readonly requests = new Map<string, { url: string; type: string }>();
  private readonly unlisten: () => void;

  constructor(private readonly browser: Browser, private readonly targetId: string, private readonly sessionId: string,
    private readonly context?: string) {
    this.unlisten = browser.on(message => {
      if (message.sessionId !== sessionId) return;
      const params = message.params;
      switch (message.method) {
        case 'Network.requestWillBeSent':
          this.requests.set(params.requestId, { url: params.request.url, type: params.type });
          break;
        case 'Network.loadingFinished':
        case 'Network.loadingFailed':
          this.requests.delete(params.requestId);
          break;
        case 'Runtime.consoleAPICalled':
          if (params.type === 'error' || params.type === 'assert') {
            this.problems.push({ source: 'console.' + params.type, text: params.args.map(describe).join(' ') });
          }
          break;
        case 'Runtime.exceptionThrown': {
          const details = params.exceptionDetails;
          this.problems.push({ source: 'exception', text: details.exception?.description ?? details.text });
          break;
        }
        case 'Log.entryAdded':
          if (params.entry.level === 'error') this.problems.push({ source: params.entry.source, text: `${params.entry.text} ${params.entry.url ?? ''}`.trim() });
          break;
        case 'Page.loadEventFired':
          this.loaded.resolve();
          break;
      }
    });
  }

  send<T = any>(method: string, params: object = {}): Promise<T> {
    return this.browser.send<T>(method, params, this.sessionId);
  }

  async init(): Promise<void> {
    await Promise.all(['Page.enable', 'Runtime.enable', 'Log.enable', 'Network.enable'].map(method => this.send(method)));
  }

  /** 页面上还在等回答的请求，不含事件流：一项检查一直等不到结果时，可能就是在等它们。 */
  waiting(): string[] {
    return [...this.requests.values()].filter(request => request.type !== 'EventSource').map(request => request.url);
  }

  /** 页面开着的事件流的路径，每条占用 Chrome 与服务端之间六条连接中的一条（#799）。 */
  streams(): string[] {
    return [...this.requests.values()].filter(request => request.type === 'EventSource').map(request => new URL(request.url).pathname);
  }

  /** `document.visibilityState`；页面一秒内没有回答（被冻结或已经关闭）时为 `unknown`。 */
  async visibility(): Promise<string> {
    try {
      return await Promise.race([this.eval(() => document.visibilityState as string), Bun.sleep(1_000).then(() => 'unknown')]);
    } catch {
      return 'unknown';
    }
  }

  /** 在这个标签页里打开 `url`；15 秒内没有加载完时失败（它的请求可能在排队等连接）。 */
  async goto(url: string): Promise<void> {
    this.loaded = Promise.withResolvers<void>();
    this.requests.clear();
    const shown = url.replace(/token=[^&]*/, 'token=…');
    const { errorText } = await this.send('Page.navigate', { url });
    if (errorText) throw new Error(`cannot open ${shown}: ${errorText}`);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const late = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${shown} did not load in 15 s`)), 15_000);
    });
    try {
      await Promise.race([this.loaded.promise, late]);
    } finally {
      clearTimeout(timer);
    }
  }

  /** 在页面里运行 `fn(...args)` 得到的值（是 promise 时等它完成）；页面里抛出异常时失败。 */
  async eval<T, A extends unknown[] = []>(fn: (...args: A) => T | Promise<T>, ...args: A): Promise<T> {
    const { result, exceptionDetails } = await this.send('Runtime.evaluate', {
      expression: `(${fn})(...${JSON.stringify(args)})`, returnByValue: true, awaitPromise: true,
    });
    if (exceptionDetails) throw new Error('in the page: ' + (exceptionDetails.exception?.description ?? exceptionDetails.text));
    return result.value as T;
  }

  /**
   * 在页面里反复运行 `fn(...args)`（是 promise 时等它完成），直到 `ok` 接受它的值，返回这个值。
   * 十秒后仍不接受时失败，报出 `what` 和最后一次的值，即页面实际给出的内容。
   */
  async until<T, A extends unknown[] = []>(what: string, ok: (value: T) => boolean, fn: (...args: A) => T | Promise<T>, ...args: A): Promise<T> {
    const deadline = Date.now() + 10_000;
    for (;;) {
      const value = await this.eval(fn, ...args);
      if (ok(value)) return value;
      if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}; the page had ${JSON.stringify(value)}`);
      await Bun.sleep(50);
    }
  }

  /** 用 {@link until} 等到值为真，返回这个值。 */
  waitFor<T, A extends unknown[] = []>(what: string, fn: (...args: A) => T | Promise<T>, ...args: A): Promise<NonNullable<T>> {
    return this.until(what, Boolean, fn, ...args) as Promise<NonNullable<T>>;
  }

  /** `selector` 匹配的每个元素的可见文字，按文档中的顺序。 */
  texts(selector: string): Promise<string[]> {
    return this.eval(selector => [...document.querySelectorAll<HTMLElement>(selector)].map(element => element.innerText.trim()), selector);
  }

  /** 等到 `selector` 匹配的元素的文字通过 `ok`，返回这些文字。 */
  untilTexts(what: string, selector: string, ok: (texts: string[]) => boolean): Promise<string[]> {
    return this.until(what, ok, selector => [...document.querySelectorAll<HTMLElement>(selector)].map(element => element.innerText.trim()), selector);
  }

  /**
   * 用鼠标点击 `selector` 匹配的元素中，第一个文字或 `aria-label` 含有 `text` 的元素的中心，等它停在原处、
   * 那一点没有被盖住时才点：不在视野里的元素先滚动过去（列表可能把它滚回去，所以一直重新测量，直到它停住）。
   */
  async click(selector: string, text?: string): Promise<void> {
    await this.clickAt(await this.point(selector, text));
  }

  /** 用鼠标点击 `point` 处，不论那里是什么。 */
  async clickAt(point: { x: number; y: number }): Promise<void> {
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point });
    await this.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
    await this.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'left', clickCount: 1 });
  }

  /** 把鼠标移到元素的中心并停在那里，元素的找法与 {@link click} 相同。 */
  async hover(selector: string, text?: string): Promise<void> {
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...await this.point(selector, text) });
  }

  /** 在元素的中心按下左键并按住不放，元素的找法与 {@link click} 相同。 */
  async hold(selector: string, text?: string): Promise<void> {
    const point = await this.point(selector, text);
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point });
    await this.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'left', clickCount: 1 });
  }

  /** 把 {@link hold} 按住的键移到 `at` 再松开：按下的那个元素不会收到点击。 */
  async letGo(at: { x: number; y: number }): Promise<void> {
    await this.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...at, button: 'left', buttons: 1 });
    await this.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...at, button: 'left', clickCount: 1 });
  }

  /**
   * {@link click} 点击元素的位置：元素的中心。等元素 50 毫秒内不再移动（列表可能正平滑地滚向获得焦点的元素，#844）、
   * 中心没有被盖住时才返回。
   */
  point(selector: string, text?: string): Promise<{ x: number; y: number }> {
    return this.waitFor(`${selector}${text ? ` with 「${text}」` : ''} to click`, async (selector, text) => {
      const element = [...document.querySelectorAll<HTMLElement>(selector)]
        .find(element => !text || (element.textContent ?? '').includes(text) || element.getAttribute('aria-label')?.includes(text));
      if (!element) return null;
      const was = element.getBoundingClientRect();
      await new Promise(resolve => setTimeout(resolve, 50));
      const box = element.getBoundingClientRect();
      if (!box.width || !box.height) return null;
      if (box.x !== was.x || box.y !== was.y) return null;
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      const hit = document.elementFromPoint(x, y);
      if (hit && element.contains(hit)) return { x, y };
      if (y < 0 || y > innerHeight || x < 0 || x > innerWidth || !hit) element.scrollIntoView({ block: 'center', inline: 'center' });
      return null;
    }, selector, text ?? '');
  }

  /** 在 `selector` 匹配的元素中心转动鼠标滚轮：`deltaY` 小于 0 时向上滚。 */
  async wheel(selector: string, deltaY: number): Promise<void> {
    const point = await this.waitFor(`${selector} to scroll`, selector => {
      const box = document.querySelector(selector)?.getBoundingClientRect();
      return box?.width ? { x: box.x + box.width / 2, y: box.y + box.height / 2 } : null;
    }, selector);
    await this.send('Input.dispatchMouseEvent', { type: 'mouseWheel', ...point, deltaX: 0, deltaY });
  }

  /** 像输入法提交文字那样，把 `text` 输入获得焦点的元素。 */
  async type(text: string): Promise<void> {
    await this.send('Input.insertText', { text });
  }

  /** 按下再松开一个键：Enter 提交表单，Backspace 删除选中的内容。 */
  async press(key: 'Escape' | 'Enter' | 'Backspace'): Promise<void> {
    const code = { Escape: 27, Enter: 13, Backspace: 8 }[key];
    const text = key === 'Enter' ? { text: '\r' } : {};
    await this.send('Input.dispatchKeyEvent', { type: text.text ? 'keyDown' : 'rawKeyDown', key, code: key, windowsVirtualKeyCode: code, ...text });
    await this.send('Input.dispatchKeyEvent', { type: 'keyUp', key, code: key, windowsVirtualKeyCode: code });
  }

  /** 像人那样清空 `selector` 匹配的输入框：选中其中的内容再删除。 */
  async clear(selector: string): Promise<void> {
    await this.click(selector);
    await this.eval(selector => document.querySelector<HTMLInputElement>(selector)?.select(), selector);
    await this.press('Backspace');
  }

  /** 视口的 PNG 截图，或者只截其中的 `clip` 区域（以 CSS 像素计）。 */
  async screenshot(clip?: { x: number; y: number; width: number; height: number }): Promise<Uint8Array> {
    const { data } = await this.send('Page.captureScreenshot', { format: 'png', ...(clip ? { clip: { ...clip, scale: 1 } } : {}) });
    return Uint8Array.fromBase64(data);
  }

  /** 关闭标签页，页面的连接随之关闭；独立的标签页连同它的上下文一起关闭。 */
  async close(): Promise<void> {
    this.unlisten();
    try {
      await this.browser.send('Target.closeTarget', { targetId: this.targetId });
      if (this.context) await this.browser.send('Target.disposeBrowserContext', { browserContextId: this.context });
    } catch {
      // 已经不在了
    }
  }
}

function describe(arg: { type: string; value?: unknown; description?: string }): string {
  return arg.value !== undefined ? String(arg.value) : arg.description ?? arg.type;
}
