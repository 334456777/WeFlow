// Vite 把每个 import() 包在一个辅助函数里，先预加载被导入的 chunk 需要的东西，即它自己的导入和 CSS（#783）。
// 网页的 import() 加载的 chunk 两者都没有：英文翻译（src/i18n）、示例服务端（src/mock，只从网页的代码导入类型）
// 和皮肤的样式表（src/skin.ts，以文字形式），所以这个辅助函数只会调用导入，却在首屏 gzip 后占约 0.6 kB。
// 构建换上只调用导入的辅助函数；用 import() 加载的 chunk 有东西要预加载，或者 Vite 的辅助函数不再来自这里替换的模块时，
// 构建失败。
import type { Plugin, Rolldown } from 'vite';

/** Vite 取得这个辅助函数的模块。 */
export const PRELOAD_HELPER = '\0vite/preload-helper.js';

/** 用 import() 加载、又导入了其他 chunk 或 CSS 的 chunk：只调用导入的辅助函数不会预加载它们需要的东西。 */
export function needsPreload(bundle: Rolldown.OutputBundle): string[] {
  const chunks = Object.values(bundle).flatMap(file => (file.type === 'chunk' ? [file] : []));
  const loaded = new Set(chunks.flatMap(chunk => chunk.dynamicImports));
  return chunks
    .filter(chunk => loaded.has(chunk.fileName) && (chunk.imports.length > 0 || (chunk.viteMetadata?.importedCss.size ?? 0) > 0))
    .map(chunk => chunk.fileName);
}

export function plainImport(): Plugin {
  let replaced = false;
  return {
    name: 'weflow-plain-import',
    apply: 'build',
    enforce: 'pre',
    load(id) {
      if (id !== PRELOAD_HELPER) return null;
      replaced = true;
      return 'export const __vitePreload = load => load();';
    },
    generateBundle(_, bundle) {
      const dynamic = Object.values(bundle).some(file => file.type === 'chunk' && file.dynamicImports.length > 0);
      if (dynamic && !replaced) this.error('Vite no longer takes its preload helper from ' + JSON.stringify(PRELOAD_HELPER) + ': update plugins/plainImport.ts');
      const needs = needsPreload(bundle);
      if (needs.length) this.error(needs.join(', ') + ' has imports or CSS to preload: remove plugins/plainImport.ts');
    },
  };
}
