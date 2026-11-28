// 在所有测试之前加载（bunfig.toml，#361）：happy-dom 提供的 DOM，以及 Vite 会给网页定义的值（plugins/webMeta.ts）。
// happy-dom 有几处行为与测试所依据的不同，在这里调整。
import { afterEach } from 'bun:test';
import { GlobalRegistrator } from '@happy-dom/global-registrator';
import { WEB_META } from '../plugins/webMeta.ts';
import { newScope } from '../src/api/scope.ts';

const { fetch, Request, Response, Headers } = globalThis;
// 测试都按宽屏布局写成：happy-dom 默认按 1024px 宽的窗口回答 matchMedia，应用在这个宽度用窄屏布局
// （max-width: 1100px），所以窗口设得更宽。要测窄屏布局时，在测试里替换 matchMedia。
GlobalRegistrator.register({ url: 'http://localhost:3000/', width: 1920, height: 1080 });
// 用 Bun 自己的 fetch：没有被测试替换的请求立即失败，换成 happy-dom 的 fetch 则会真的发往 localhost:3000
Object.assign(globalThis, { fetch, Request, Response, Headers });

// happy-dom 的 WheelEvent 继承自 UIEvent，没有 MouseEvent 才有的指针位置（clientX 等）
class WheelEvent extends MouseEvent {
  static readonly DOM_DELTA_PIXEL = 0;
  static readonly DOM_DELTA_LINE = 1;
  static readonly DOM_DELTA_PAGE = 2;
  readonly deltaX: number;
  readonly deltaY: number;
  readonly deltaZ: number;
  readonly deltaMode: number;
  constructor(type: string, init: WheelEventInit = {}) {
    super(type, init);
    this.deltaX = init.deltaX ?? 0;
    this.deltaY = init.deltaY ?? 0;
    this.deltaZ = init.deltaZ ?? 0;
    this.deltaMode = init.deltaMode ?? 0;
  }
}
// Testing Library 从文档的 window 上取事件类
Object.assign(globalThis, { WheelEvent });
Object.assign(document.defaultView!, { WheelEvent });

// happy-dom 不给行内元素（span、a、strong、svg 等）计算 display，浏览器给出的是 `inline`；
// 可访问名称会在不是行内的元素两边加空格，`<span>4</span>验证` 的名称就成了 `4 验证` 而不是 `4验证`
const computed = window.getComputedStyle.bind(window);
window.getComputedStyle = (element, pseudo) => {
  const style = computed(element, pseudo);
  if (style.display) return style;
  return new Proxy(style, {
    get(target, key) {
      if (key === 'display') return 'inline';
      if (key === 'getPropertyValue') return (name: string) => (name === 'display' ? 'inline' : target.getPropertyValue(name));
      const value = Reflect.get(target, key, target);
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
};

// 失败的断言里的节点只打印成它的标签：把节点连同它引用的文档整个打印出来要花几秒，长到 waitFor
// 来不及再查一次就超时
Object.defineProperty(Node.prototype, Symbol.for('nodejs.util.inspect.custom'), {
  value(this: Node) {
    if (!(this instanceof Element)) return `${this.nodeName} ${JSON.stringify(this.textContent?.slice(0, 80) ?? '')}`;
    const attributes = [...this.attributes].map(a => ` ${a.name}="${a.value}"`).join('');
    return `<${this.localName}${attributes}>${this.children.length ? '…' : (this.textContent ?? '').slice(0, 80)}</${this.localName}>`;
  },
});

Object.assign(globalThis, { __WEFLOW_WEB__: WEB_META });

// Bun 在同一个进程里运行所有测试文件：页面在视图之间保留的东西（群成员、消息、有消息的日期）
// 会被一个测试留给下一个测试，不论它们在哪个文件里，测试的成败就取决于文件的运行顺序。
// 所以每个测试结束后都开始新的作用域，下一个测试像页面换了账号时那样从头开始（src/api/scope.ts）。
afterEach(() => newScope());
