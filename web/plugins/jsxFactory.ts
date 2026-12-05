// 网页的 JSX 交给 Preact 的 createElement（#783）：`<a b>c</a>` 编译成 `createElement('a', { b }, c)`。
// 自动运行时把子节点写进属性对象（`jsx('a', { b, children: c })`），每个带子节点的元素都多一个 `children:` 键，
// 首屏会多出约 15 kB（gzip 后约 1.4 kB）。图标包同样调用 createElement，两种写法得到的节点相同。
// oxc 的经典运行时不导入工厂函数，这个插件定下它的名字，并给每个可以写 JSX 的文件补上导入。测试不经过 Vite：
// Bun 按 tsconfig 的 `react-jsx` 编译，交给 React。
import type { Plugin } from 'vite';

/** 工厂函数在每个文件里的名字，即 oxc 的 `jsx.pragma`；`jsxFactory.test.ts` 检查网页的代码没有用这个名字。 */
export const JSX_FACTORY = '_jsx';

/** `<>…</>` 的组件在每个文件里的名字，即 oxc 的 `jsx.pragmaFrag`。 */
export const JSX_FRAGMENT = '_Fragment';

/** 补到文件里的导入。 */
export const FACTORY_IMPORT = `import { createElement as ${JSX_FACTORY}, Fragment as ${JSX_FRAGMENT} } from 'preact';`;

/** 补上工厂函数的导入之后的 `code`；`id` 不是 `.jsx`、`.tsx` 文件时为 null。 */
export function withFactory(code: string, id: string): string | null {
  if (!/\.[jt]sx$/.test(id.replace(/[?#].*$/, ''))) return null;
  // 导入写在文件末尾：import 不论写在哪里都先于其他语句生效，原有代码的行和列不变，source map 照旧可用
  return code + '\n' + FACTORY_IMPORT + '\n';
}

export function jsxFactory(): Plugin {
  return {
    name: 'weflow-jsx-factory',
    enforce: 'pre',
    // 开发服务器上 oxc 默认给每个元素加上 `__source`、`__self` 两个属性供 React 报错时用，
    // createElement 会把它们当成元素的属性写到页面上
    config: () => ({ oxc: { jsx: { pragma: JSX_FACTORY, pragmaFrag: JSX_FRAGMENT, development: false } } }),
    transform(code, id) {
      const injected = withFactory(code, id);
      return injected === null ? null : { code: injected, map: null };
    },
  };
}
