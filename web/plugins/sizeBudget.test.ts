import type { Rolldown } from 'vite';
import { describe, expect, it } from '#test';
import { BUDGET, sizeBudget, type Budget } from './sizeBudget';

type Chunk = { fileName: string; code: string; isEntry?: boolean; imports?: string[]; dynamicImports?: string[] };

/** 构建生成 `chunks` 和一个样式表时运行插件，返回它报的信息和错误。 */
function build(chunks: Chunk[], budget?: Budget) {
  const bundle = Object.fromEntries([
    ...chunks.map(c => [c.fileName, { type: 'chunk', isEntry: false, imports: [], dynamicImports: [], ...c }]),
    ['app.css', { type: 'asset', fileName: 'app.css', source: 'body{}' }],
  ]) as unknown as Rolldown.OutputBundle;
  const said: { info: string[]; error: string | null } = { info: [], error: null };
  const plugin = sizeBudget(budget);
  const generate = plugin.generateBundle as (this: { info(message: string): void; error(message: string): never }, options: unknown, bundle: Rolldown.OutputBundle) => void;
  try {
    generate.call({ info: message => { said.info.push(message); }, error(message: string): never { throw new Error(message); } }, {}, bundle);
  } catch (problem) {
    said.error = (problem as Error).message;
  }
  return said;
}

const code = (bytes: number) => 'x'.repeat(bytes);
const gzipped = (...parts: string[]) => parts.reduce((n, part) => n + Bun.gzipSync(new TextEncoder().encode(part), { level: 9 }).length, 0);

describe('the size budget of the first load (#159)', () => {
  it('counts the entries and what they import, each once, and leaves out the chunks loaded later', () => {
    const entry = code(3000);
    const shared = 'export const shared = ' + JSON.stringify('一'.repeat(500)) + ';';
    const said = build([
      { fileName: 'index.js', code: entry, isEntry: true, imports: ['shared.js'], dynamicImports: ['en.js'] },
      { fileName: 'other.js', code: 'other', isEntry: true, imports: ['shared.js'] },
      { fileName: 'shared.js', code: shared },
      // 英文和示例服务端用到时才下载
      { fileName: 'en.js', code: code(900_000) },
    ]);
    const js = 3000 + 5 + new TextEncoder().encode(shared).length;
    expect(said.error).toBeNull();
    expect(said.info).toEqual([`the page loads ${(js / 1000).toFixed(1)} kB of JavaScript (${(gzipped(entry, 'other', shared) / 1000).toFixed(1)} kB gzip) before it shows; the budget is 700.0 kB (200.0 kB gzip)`]);
  });

  it('fails the build over either budget', () => {
    expect(build([{ fileName: 'index.js', code: code(2000), isEntry: true }], { js: 1500, gzip: 1000 }).error)
      .toMatch(/^the page loads 2\.0 kB of JavaScript \([\d.]+ kB gzip\) before it shows, over the budget of 1\.5 kB \(1\.0 kB gzip\) in plugins\/sizeBudget\.ts$/);
    // 很难压缩的代码只超出 gzip 的上限
    let seed = 1;
    const noise = Array.from({ length: 4000 }, () => { seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648; return String.fromCharCode(33 + (seed >> 16) % 90); }).join('');
    expect(build([{ fileName: 'index.js', code: noise, isEntry: true }], { js: 100_000, gzip: 1000 }).error).toMatch(/over the budget of 100\.0 kB \(1\.0 kB gzip\)/);
    expect(BUDGET).toEqual({ js: 700_000, gzip: 200_000 });
  });
});
