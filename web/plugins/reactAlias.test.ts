import { join } from 'node:path';
import { describe, expect, it } from '#test';
import { REACT_TO_PREACT, viteReactAlias } from './reactAlias';

const src = join(import.meta.dir, '..', 'src');

/** 按 Vite 的方式用别名解析一个导入：第一条匹配的别名把匹配的部分换掉；没有匹配的原样不变。 */
function resolve(name: string): string {
  const alias = viteReactAlias().find(entry => entry.find.test(name));
  return alias ? name.replace(alias.find, alias.replacement) : name;
}

describe('the aliases from React to Preact (#783)', () => {
  it('sends each name the page imports to its own Preact module, matching the whole name only', () => {
    for (const [from, to] of Object.entries(REACT_TO_PREACT)) expect(resolve(from)).toBe(to);
    // `react` 不会吞掉 `react/jsx-runtime` 的前缀，`react-dom` 也不会吞掉 `react-dom/client`
    expect(viteReactAlias().find(entry => entry.find.test('react/jsx-runtime'))?.replacement).toBe('preact/jsx-runtime');
    expect(viteReactAlias()[0].find.test('react/jsx-runtime')).toBe(false);
    expect(viteReactAlias().find(entry => entry.find.source.startsWith('^react-dom$'))!.find.test('react-dom/client')).toBe(false);
    // 别的包原样解析
    for (const other of ['react-is', 'preact/compat', 'reactive', '@phosphor-icons/react', 'react/']) expect(resolve(other)).toBe(other);
  });
});

describe('the imports from React (#783)', () => {
  it('names what the page takes from react and react-dom', async () => {
    // `React.StrictMode` 读的是 preact/compat 的默认导出，它包含整个兼容层，构建就会保留 lazy、Suspense、hydrate
    // 等其余部分
    const whole = /^import\s+(?!type\b)(?:\w+|\*\s*as\s+\w+)\s*(?:,\s*\{[^}]*\})?\s*from\s*['"]react(?:-dom)?(?:\/[\w-]+)?['"]/m;
    const offending: string[] = [];
    for await (const path of new Bun.Glob('**/*.{ts,tsx}').scan({ cwd: src })) {
      if (/\.test\.tsx?$/.test(path)) continue;
      if (whole.test(await Bun.file(join(src, path)).text())) offending.push(path);
    }
    expect(offending).toEqual([]);
    expect(whole.test("import React from 'react';")).toBe(true);
    expect(whole.test("import * as ReactDOM from 'react-dom/client';")).toBe(true);
    expect(whole.test("import { StrictMode } from 'react';")).toBe(false);
    expect(whole.test("import type { ReactNode } from 'react';")).toBe(false);
  });
});
