// 网页按 React 的组件和钩子来写，Vite 构建时由 Preact 渲染（#783）。react-dom 会在首屏 gzip 后占约 66 kB；
// Preact 的兼容层提供网页用到的钩子、portal 和 flushSync，构建因此远在体积上限之内。测试仍用 React：
// Preact 的调度和 Testing Library 的 `act` 刷新的时机不同，为迁就它而改测试，会改变测试断言的内容。

/**
 * 裸模块名，以及各自对应的 Preact 模块。网页的 JSX 编译成对 createElement 的调用（jsxFactory.ts），
 * 两个 JSX 运行时留给按自动运行时编译的依赖。
 */
export const REACT_TO_PREACT: Record<string, string> = {
  'react': 'preact/compat',
  'react/jsx-runtime': 'preact/jsx-runtime',
  'react/jsx-dev-runtime': 'preact/jsx-dev-runtime',
  'react-dom': 'preact/compat',
  'react-dom/client': 'preact/compat/client',
};

/** Vite 的别名。按整个名字匹配，`react` 才不会在轮到 `react/jsx-runtime` 那一项之前把它吞掉。 */
export function viteReactAlias(): { find: RegExp; replacement: string }[] {
  return Object.entries(REACT_TO_PREACT).map(([from, to]) => ({
    find: new RegExp('^' + from.replace('/', '\\/') + '$'),
    replacement: to,
  }));
}
