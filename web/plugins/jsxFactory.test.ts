import { join } from 'node:path';
import { resolveConfig, transformWithOxc } from 'vite';
import { describe, expect, it } from '#test';
import { FACTORY_IMPORT, JSX_FACTORY, JSX_FRAGMENT, jsxFactory, withFactory } from './jsxFactory';

const web = join(import.meta.dir, '..');

describe('the JSX factory (#783)', () => {
  it('adds the import after the code of a file that can hold JSX, and leaves other files alone', () => {
    const code = 'export const a = <b />;';
    for (const id of ['/src/App.tsx', 'C:\\web\\src\\App.tsx', '/src/App.tsx?v=1a2b', '/lib/view.jsx']) {
      const injected = withFactory(code, id);
      // 原有的代码一个字符都没有移动
      expect(injected?.startsWith(code + '\n')).toBe(true);
      expect(injected?.slice(code.length).trim()).toBe(FACTORY_IMPORT);
    }
    for (const id of ['/src/format.ts', '/src/i18n/en.ts', '/src/app.css', '/node_modules/@phosphor-icons/react/dist/csr/Gear.es.js', '/src/tsx']) {
      expect(withFactory(code, id)).toBeNull();
    }
    expect(FACTORY_IMPORT).toBe("import { createElement as _jsx, Fragment as _Fragment } from 'preact';");
  });

  it('runs before the JSX is compiled, on those files alone', () => {
    const plugin = jsxFactory();
    expect(plugin).toMatchObject({ name: 'weflow-jsx-factory', enforce: 'pre' });
    const transform = plugin.transform as (code: string, id: string) => { code: string; map: null } | null;
    expect(transform('<a />', '/src/a.tsx')).toEqual({ code: '<a />\n' + FACTORY_IMPORT + '\n', map: null });
    expect(transform('1', '/src/a.ts')).toBeNull();
  });

  it('compiles the JSX of the page into calls of createElement, with the children as arguments', async () => {
    const source = 'export const view = (rows: string[]) => <><ul className="list" key="k">{rows.map(row => <li>{row}</li>)}<li /></ul></>;';
    // 用 vite.config.ts 解析出的设置编译：@vitejs/plugin-react 定下经典运行时，jsxFactory 定下工厂函数的名字。
    // 开发服务器和构建编译出的相同
    for (const command of ['build', 'serve'] as const) {
      const config = await resolveConfig({ root: web, configFile: join(web, 'vite.config.ts'), logLevel: 'silent' }, command, 'development');
      expect(config.oxc).toMatchObject({ jsx: { runtime: 'classic', pragma: JSX_FACTORY, pragmaFrag: JSX_FRAGMENT, development: false } });
      const jsx = { ...(config.oxc as { jsx: object }).jsx, refresh: false };
      const compiled = (await transformWithOxc(withFactory(source, 'view.tsx')!, 'view.tsx', { jsx })).code.replace(/\/\* @__PURE__ \*\/\s*/g, '').replace(/\s+/g, ' ');
      expect(compiled).toContain(
        '_jsx(_Fragment, null, _jsx("ul", { className: "list", key: "k" }, rows.map((row) => _jsx("li", null, row)), _jsx("li", null)))');
      expect(compiled).toContain('import { createElement as _jsx, Fragment as _Fragment } from "preact"');
      // 子节点不在属性对象里，也没有 React 的开发模式给元素加的属性
      for (const absent of ['children', 'jsx-runtime', '__source', '__self']) expect(compiled).not.toContain(absent);
    }
  }, 30_000);

  it('finds no other use of the names of the factory in the code of the page', async () => {
    // 经典运行时照字面写出这两个名字：文件里另有同名的变量时，JSX 会调用到它
    const used: string[] = [];
    for await (const path of new Bun.Glob('**/*.{ts,tsx}').scan({ cwd: join(web, 'src') })) {
      if (/\b(?:_jsx|_Fragment)\b/.test(await Bun.file(join(web, 'src', path)).text())) used.push(path);
    }
    expect(used).toEqual([]);
  });
});
