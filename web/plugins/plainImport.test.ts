import type { Rolldown } from 'vite';
import { describe, expect, it } from '#test';
import { needsPreload, plainImport, PRELOAD_HELPER } from './plainImport';

type Chunk = { fileName: string; module?: string; imports?: string[]; dynamicImports?: string[]; css?: string[] };

/** 名为 index.js 的 chunk 是入口；`module` 是 chunk 的入口模块。 */
const bundleOf = (chunks: Chunk[]) => Object.fromEntries(chunks.map(c => [c.fileName, {
  type: 'chunk', fileName: c.fileName, facadeModuleId: c.module ?? null, isEntry: c.fileName === 'index.js',
  imports: c.imports ?? [], dynamicImports: c.dynamicImports ?? [],
  viteMetadata: { importedCss: new Set(c.css ?? []), importedAssets: new Set() },
}])) as unknown as Rolldown.OutputBundle;

/** 皮肤的脚本的入口模块。 */
const RUNTIME = '/web/src/styles/skins/glass/runtime.tsx';

describe('the plain import() helper (#783)', () => {
  it('passes a chunk loaded with import() that needs nothing else', () => {
    expect(needsPreload(bundleOf([{ fileName: 'index.js', dynamicImports: ['en.js'] }, { fileName: 'en.js' }]))).toEqual([]);
  });

  it('passes a skin’s script that imports only chunks the page has loaded already (#1733)', () => {
    expect(needsPreload(bundleOf([
      { fileName: 'index.js', dynamicImports: ['skin.js'], imports: ['vendor.js'] },
      { fileName: 'vendor.js' },
      { fileName: 'skin.js', module: RUNTIME, imports: ['index.js', 'vendor.js'] },
    ]))).toEqual([]);
  });

  it('names a chunk loaded with import() that imports a chunk or CSS, but for a skin’s script importing the page’s', () => {
    expect(needsPreload(bundleOf([
      { fileName: 'index.js', dynamicImports: ['a.js', 'b.js', 'c.js', 'd.js'], imports: ['shared.js'] },
      { fileName: 'shared.js' },
      { fileName: 'lazy.js' },
      { fileName: 'a.js', module: '/web/src/mock/server.ts', imports: ['shared.js'] },
      { fileName: 'b.js', css: ['b.css'] },
      { fileName: 'c.js', module: RUNTIME, imports: ['index.js', 'lazy.js'] },
      { fileName: 'd.js', module: RUNTIME, imports: ['index.js'] },
    ]))).toEqual(['a.js', 'b.js', 'c.js']);
  });
});

describe('the plugin that replaces the preload helper (#783)', () => {
  /** 像 Vite 那样运行插件：可能加载辅助函数，然后生成 `chunks`；返回加载的代码和构建报的错。 */
  function build(chunks: Chunk[], { loadsHelper = true } = {}) {
    const plugin = plainImport();
    const load = plugin.load as (id: string) => string | null;
    const generate = plugin.generateBundle as (this: { error(message: string): never }, options: unknown, bundle: Rolldown.OutputBundle) => void;
    const loaded = { helper: loadsHelper ? load(PRELOAD_HELPER) : null, other: load('/src/main.tsx') };
    let error: string | null = null;
    try {
      generate.call({ error(message: string): never { throw new Error(message); } }, {}, bundleOf(chunks));
    } catch (problem) {
      error = (problem as Error).message;
    }
    return { loaded, error };
  }

  it('gives Vite a helper that only calls the import, for the helper\'s module alone, in the build only', () => {
    expect(plainImport()).toMatchObject({ name: 'weflow-plain-import', apply: 'build', enforce: 'pre' });
    const { loaded, error } = build([{ fileName: 'index.js', dynamicImports: ['en.js'] }, { fileName: 'en.js' }]);
    expect(loaded).toEqual({ helper: 'export const __vitePreload = load => load();', other: null });
    expect(error).toBeNull();
  });

  it('fails the build when Vite takes its helper from elsewhere, or a chunk loaded with import() needs preloading', () => {
    expect(build([{ fileName: 'index.js', dynamicImports: ['en.js'] }, { fileName: 'en.js' }], { loadsHelper: false }).error)
      .toBe('Vite no longer takes its preload helper from "\\u0000vite/preload-helper.js": update plugins/plainImport.ts');
    // 没有 import() 时用不到辅助函数，不必替换
    expect(build([{ fileName: 'index.js' }], { loadsHelper: false }).error).toBeNull();
    expect(build([{ fileName: 'index.js', dynamicImports: ['skin.js'] }, { fileName: 'skin.js', css: ['skin.css'] }]).error)
      .toBe('skin.js has imports or CSS to preload: remove plugins/plainImport.ts');
  });
});
