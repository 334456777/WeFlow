// Vite 把每个 import() 包在一个辅助函数里，先预加载被导入的 chunk 需要的东西，即它自己的导入和 CSS（#783）。
// 网页的 import() 加载的 chunk 没有要预加载的东西：英文翻译（src/i18n）、示例服务端（src/mock，只从网页的代码导入类型）
// 和皮肤的样式表（src/skin.ts，以文字形式）什么都不导入；
// 皮肤的脚本（skin.ts 的 `runtime`，#1733）只导入首屏已经加载的 chunk（入口和它静态导入的 chunk，如页面的 Preact）。
// 所以这个辅助函数只会调用导入，却在首屏 gzip 后占约 0.6 kB。构建换上只调用导入的辅助函数；
// 用 import() 加载的 chunk 有东西要预加载，或者 Vite 的辅助函数不再来自这里替换的模块时，构建失败。
// 导入首屏的 chunk 只许皮肤的脚本这样做，其余的 chunk 仍然什么都不导入：示例服务端导入了网页的代码时，这里照样报出。
import type { Plugin, Rolldown } from 'vite';

/** Vite 取得这个辅助函数的模块。 */
export const PRELOAD_HELPER = '\0vite/preload-helper.js';

/** 皮肤的脚本的入口模块：src/styles/skins/<id>/runtime.ts(x)。 */
const SKIN_RUNTIME = /[\\/]src[\\/]styles[\\/]skins[\\/][^\\/]+[\\/]runtime\.tsx?$/;

/** 用 import() 加载、又导入了别的 chunk 或者 CSS 的 chunk：只调用导入的辅助函数不会预加载它们需要的东西。
 * 皮肤的脚本导入首屏已经加载的 chunk 不算。 */
export function needsPreload(bundle: Rolldown.OutputBundle): string[] {
  const chunks = Object.values(bundle).flatMap(file => (file.type === 'chunk' ? [file] : []));
  const byName = new Map(chunks.map(chunk => [chunk.fileName, chunk]));
  // 首屏加载的 chunk：入口和它们静态导入的 chunk（与 sizeBudget.ts 计算体积的范围相同）
  const initial = new Set<string>();
  const visit = (name: string) => {
    if (initial.has(name)) return;
    initial.add(name);
    for (const next of byName.get(name)?.imports ?? []) visit(next);
  };
  for (const chunk of chunks) if (chunk.isEntry) visit(chunk.fileName);
  const loaded = new Set(chunks.flatMap(chunk => chunk.dynamicImports));
  const allowed = (chunk: Rolldown.OutputChunk) => (SKIN_RUNTIME.test(chunk.facadeModuleId ?? '') ? initial : new Set<string>());
  return chunks
    .filter(chunk => loaded.has(chunk.fileName) && !initial.has(chunk.fileName)
      && (chunk.imports.some(name => !allowed(chunk).has(name)) || (chunk.viteMetadata?.importedCss.size ?? 0) > 0))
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
