// 液态玻璃皮肤的脚本（#1733）：把按钮、控件和可选的项（styles/roles.css 的角色）画成 Liquid Glass UI 的玻璃。
//
// 玻璃来自 web/vendor/liquid-glass，是 Liquid Glass UI（github.com/bilalgursen/liquid-glass，MIT，许可在同一目录）
// 原样复制的三个文件：GlassLayer 放进一个元素，共用的 WebGL2 引擎就把这个元素画成一块玻璃。
// 清玻璃先把元素背后的页面画成一张图（dom-snapshot.ts），弯折、磨砂、着色后画在元素下面；着色玻璃取元素自己的底色。
// 玻璃在指针下鼓起，按下时变大，按住拖动时跟着指针拉长，边缘有光和投影。
// 库的规则是不改写引擎和着色器，外观就是那些常数。
//
// 页面的元素由页面自己的组件渲染，这里不改页面的代码：观察页面，按角色找出要画成玻璃的元素，给每个元素一个 GlassLayer。
// 它们都渲染在一个不在页面上的根里，经 portal 放进各自的元素，排在元素原有的子节点之后
// （玻璃的 canvas 绝对定位、不占位置，也不影响页面的组件更新元素原有的子节点）；元素离开页面或不再是这些角色时取下。
//
// 玻璃画出第一帧之前，以及浏览器没有 WebGL2 时，元素是皮肤样式表给的样子，即库里各组件自己的 CSS 外观；
// 画出以后元素带 `data-glass-ready`，库的样式（GLASS_CSS，见下文）去掉元素的底色、边框和阴影，改由玻璃来画。
import { options, type VNode } from 'preact';
import { Fragment } from 'react';
import { createPortal } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { GlassLayer, type GlassMaterial } from '../../../../vendor/liquid-glass/glass-layer';
import type { SkinStop } from '../../../skin';

/**
 * 库的许可全文（vendor/liquid-glass/LICENSE）。MIT 要求随代码附上它；构建压缩代码时注释都被去掉，
 * 所以它作为这个脚本的一项导出（`import()` 加载的模块的导出都会保留），和库的代码打包在同一个文件里。
 */
export { default as LIQUID_GLASS_LICENSE } from '../../../../vendor/liquid-glass/LICENSE?raw';

/** 画成玻璃的元素：按钮、控件和可选的项。资源页的格子除外：缩略图铺满格子，玻璃只剩一圈边，格子又多。 */
export const GLASS_HOSTS = ':is(.primary-button, .as-button, .secondary-button, .icon-button, .as-control, .chip, .as-option):not(.resource-open)';

/** 其中画成着色玻璃的：主要操作、选中的可选项和打开着的控件，玻璃取元素的底色（角色的 `-bg` 令牌）。其余是清玻璃。 */
export const TINTED = ':is(.primary-button, .as-button), :is(.chip, .as-option):is([aria-pressed="true"], .selected),'
  + ' :is(.secondary-button, .icon-button, .as-control):is(.on, .shown, .playing)';

/** 元素该画成哪种玻璃；不画成玻璃时为 null。 */
export function materialOf(element: Element): GlassMaterial | null {
  if (!element.isConnected || !element.matches(GLASS_HOSTS)) return null;
  return element.matches(TINTED) ? 'tinted' : 'clear';
}

/** 不画任何东西的组件：换下被放进 <head> 的 `<style>`。 */
const Hoisted = () => null;

/**
 * React 19 把 `<style href precedence>` 放进 <head>，同一个 `href` 只放一次（GlassLayer 用它放库的样式）；
 * Preact 会照原样把它渲染在原处，每块玻璃里各一份。这里在 Preact 创建这样的节点时把样式放进 <head>，节点本身不渲染。
 * 返回撤下这个处理的函数。测试由 React 渲染，React 自己会这样做，这个处理不起作用。
 */
export function hoistStyles(): () => void {
  const before = options.vnode;
  const hook = (vnode: VNode) => {
    const props = vnode.props as { href?: unknown; precedence?: unknown; children?: unknown };
    if (vnode.type === 'style' && typeof props.href === 'string' && props.precedence !== undefined) {
      if (!document.head.querySelector(`style[data-href="${CSS.escape(props.href)}"]`)) {
        const style = document.createElement('style');
        style.dataset.href = props.href;
        style.dataset.precedence = String(props.precedence);
        style.textContent = String(props.children ?? '');
        document.head.append(style);
      }
      (vnode as { type: unknown }).type = Hoisted;
    }
    before?.(vnode);
  };
  options.vnode = hook;
  return () => { if (options.vnode === hook) options.vnode = before; };
}

let counted = 0;
const keys = new WeakMap<Element, number>();
/** 每个元素自己的键：同一个元素的玻璃在每次渲染里都是同一个组件。 */
const keyOf = (element: Element) => {
  let key = keys.get(element);
  if (key === undefined) keys.set(element, key = ++counted);
  return key;
};

/** 每个元素的玻璃，经 portal 放进元素。减少动画时玻璃不鼓起，也不随指针拉长。 */
function Glasses({ hosts, still }: { hosts: [HTMLElement, GlassMaterial][]; still: boolean }) {
  return <>{hosts.map(([host, material]) => <Fragment key={keyOf(host)}>
    {createPortal(<GlassLayer material={material} swell={!still} pull={!still} />, host)}
  </Fragment>)}</>;
}

/** 开始把页面上的这些元素画成玻璃，返回停止的函数：取下所有玻璃和设在元素上的属性。 */
export default function start(): SkinStop {
  const html = document.documentElement;
  const unhoist = hoistStyles();
  const root = createRoot(document.createElement('div'));
  const hosts = new Map<HTMLElement, GlassMaterial>();
  let still = html.classList.contains('reduced-motion');

  /** 按元素现在的样子登记、改换或取下它的玻璃；有变化时为 true。 */
  const check = (element: HTMLElement): boolean => {
    const material = materialOf(element);
    if (material === (hosts.get(element) ?? null)) return false;
    if (material) {
      hosts.set(element, material);
      element.setAttribute('data-glass-host', '');
    } else {
      hosts.delete(element);
      element.removeAttribute('data-glass-host');
    }
    return true;
  };
  /** 检查加到页面上的一棵子树。 */
  const scan = (node: Node): boolean => {
    if (!(node instanceof HTMLElement)) return false;
    let changed = check(node);
    for (const element of node.querySelectorAll<HTMLElement>(GLASS_HOSTS)) changed = check(element) || changed;
    return changed;
  };
  const draw = () => root.render(<Glasses hosts={[...hosts]} still={still} />);

  /*
   * 玻璃只在自己有变化时（指针、大小、滚动）才重画背后的图。新的页面进来时，玻璃画第一帧的那一刻页面还在淡入
   * （图里的面板是半透明的），之后就一直是那张图：等页面上这时在播的动画和过渡都结束，让每块玻璃按它的约定
   * （`glass-measure` 事件）重新量一次、画一次，背后的图随之重拍。一直循环的动画（流动的光晕、加载的骨架屏）不等。
   */
  let settling = 0;
  const settle = () => {
    const turn = ++settling;
    requestAnimationFrame(() => {
      const finite = (document.getAnimations?.() ?? [])
        .filter(animation => animation.playState === 'running' && Number.isFinite(Number(animation.effect?.getComputedTiming().endTime)));
      void Promise.allSettled(finite.map(animation => animation.finished)).then(() => {
        if (turn !== settling) return;
        for (const host of hosts.keys()) host.dispatchEvent(new Event('glass-measure'));
      });
    });
  };

  scan(document.body);
  draw();
  settle();
  const watch = new MutationObserver(records => {
    let changed = false;
    for (const record of records) {
      if (record.type === 'attributes') changed = (record.target instanceof HTMLElement && check(record.target)) || changed;
      else for (const node of record.addedNodes) changed = scan(node) || changed;
    }
    for (const host of hosts.keys()) if (!host.isConnected) changed = check(host) || changed;
    if (!changed) return;
    draw();
    settle();
  });
  // 类名和 aria-pressed 决定元素是不是这些角色、选没选中（见上文）
  watch.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'aria-pressed'] });
  // 「减少动画」的设置是 <html> 上的类名（shell/preferences.ts）
  const motion = new MutationObserver(() => {
    const now = html.classList.contains('reduced-motion');
    if (now === still) return;
    still = now;
    draw();
  });
  motion.observe(html, { attributes: true, attributeFilter: ['class'] });

  return () => {
    settling += 1;
    watch.disconnect();
    motion.disconnect();
    root.unmount();
    for (const host of hosts.keys()) host.removeAttribute('data-glass-host');
    hosts.clear();
    unhoist();
  };
}
