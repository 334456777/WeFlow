// 网页显示之前最多加载多少 JavaScript（#159）：入口 chunk 和它静态导入的 chunk。超过上限时构建失败，
// 让网页变重的改动因此要说明这一点，有意地提高上限。网页由 Preact 渲染（plugins/reactAlias.ts，#783）；
// 只 react-dom 一项就会占去 gzip 上限中的约 66 kB。
import type { Plugin } from 'vite';

const utf8 = new TextEncoder();

export interface Budget {
  /** minify 之后的字节数。 */
  js: number;
  /** 像发送时那样用 gzip 压缩之后的字节数。 */
  gzip: number;
}

export const BUDGET: Budget = { js: 700_000, gzip: 200_000 };

// 与 Vite 的算法相同：1 kB 是 1000 字节
const kb = (bytes: number) => (bytes / 1000).toFixed(1) + ' kB';

export function sizeBudget(budget: Budget = BUDGET): Plugin {
  return {
    name: 'weflow-size-budget',
    apply: 'build',
    generateBundle(_, bundle) {
      const chunks = new Map(Object.values(bundle).flatMap(f => (f.type === 'chunk' ? [[f.fileName, f] as const] : [])));
      // 入口和它们静态导入的 chunk，每个只算一次
      const initial = new Set<string>();
      const visit = (name: string) => {
        if (initial.has(name)) return;
        initial.add(name);
        for (const next of chunks.get(name)?.imports ?? []) visit(next);
      };
      for (const chunk of chunks.values()) if (chunk.isEntry) visit(chunk.fileName);
      let js = 0;
      let gzip = 0;
      for (const name of initial) {
        const code = chunks.get(name)?.code ?? '';
        const bytes = utf8.encode(code);
        js += bytes.length;
        // 用 Bun 的 zlib：构建在 Bun 上运行（#357），上限按它的结果定；Node 的 zlib 压出来约多 0.3%
        gzip += Bun.gzipSync(bytes, { level: 9 }).length;
      }
      const sizes = 'the page loads ' + kb(js) + ' of JavaScript (' + kb(gzip) + ' gzip) before it shows';
      if (js > budget.js || gzip > budget.gzip) {
        this.error(sizes + ', over the budget of ' + kb(budget.js) + ' (' + kb(budget.gzip) + ' gzip) in plugins/sizeBudget.ts');
      }
      this.info(sizes + '; the budget is ' + kb(budget.js) + ' (' + kb(budget.gzip) + ' gzip)');
    },
  };
}
