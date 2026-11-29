// 从两份基准结果生成发布说明里的几行要点（#602），供 release-bench-notes.sh 使用。
// 用法：node cli.mjs <基线的 result.json> <新版的 result.json> --out <目录>
// 写出 <目录>/highlights.md；两份结果不能比较时以 2 退出。
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { highlights, incomparable } from './compare.mjs';

const args = process.argv.slice(2);
const at = args.indexOf('--out');
const out = at < 0 ? null : args.splice(at, 2)[1];
if (args.length !== 2 || !out) {
  console.error('usage: node cli.mjs <base result.json> <head result.json> --out <dir>');
  process.exit(1);
}
const [base, head] = args.map(path => JSON.parse(readFileSync(path, 'utf8')));
const why = incomparable(base, head);
if (why) {
  console.error(why);
  process.exit(2);
}
mkdirSync(out, { recursive: true });
writeFileSync(join(out, 'highlights.md'), highlights(base, head).map(line => `- ${line}\n`).join(''));
