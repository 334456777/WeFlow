// src/ 的每个导出项上面都紧挨着一段 JSDoc 注释（`/** … */`），写它是什么、何时返回或显示什么（#915）。
// `bun run jsdoc` 按文件和行列出没有注释的导出项，有一个就失败（CI 运行它）。测试、夹具和生成的 api/contract.gen.ts
// 不检查，重新导出（`export { … } from`、`export * from`、`export type { … }`）也不检查：被导出的项在声明处有注释。
// 检查按行进行，因为 TypeScript 包没有给脚本用的语法树：导出项是以 `export` 开头的行，
// 所以嵌套在别的声明里的声明（如 `declare module` 里的）不算。
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const SRC = fileURLToPath(new URL('../src', import.meta.url));
// 在顶层导出的声明，不是名字的列表
const EXPORT = /^export\s+(?!\{|\*|type\s*\{)/;

function files(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return files(path);
    return /\.tsx?$/.test(entry.name) && !/\.test\.|\.fixture\.|contract\.gen\.ts$/.test(entry.name) ? [path] : [];
  });
}

/** `at` 上面紧挨着的几行是不是一段以 `/**` 开头的注释的结尾。 */
function documented(lines: string[], at: number): boolean {
  if (at === 0 || !lines[at - 1].trimEnd().endsWith('*/')) return false;
  for (let i = at - 1; i >= 0; i--) {
    const start = lines[i].indexOf('/*');
    if (start >= 0) return lines[i].startsWith('/**', start);
  }
  return false;
}

const bare: string[] = [];
for (const path of files(SRC)) {
  const name = relative(SRC, path).replace(/\\/g, '/');
  const lines = readFileSync(path, 'utf8').split(/\r?\n/);
  for (const [i, line] of lines.entries()) {
    if (EXPORT.test(line) && !documented(lines, i)) bare.push(`${name}:${i + 1}: ${line.trim()}`);
  }
}

for (const line of bare.sort()) console.error('no JSDoc: ' + line);
if (bare.length) process.exit(1);
