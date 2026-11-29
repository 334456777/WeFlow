// `bun run jsdoc`（#915）：src/ 的每个导出项上面都要紧挨着一段 `/** … */`，列出没有的，有一个就失败。
import { afterEach, describe, expect, it } from '#test';
import { sandbox, type Sandbox } from './sandbox.fixture';

let box: Sandbox | null = null;
afterEach(() => { box?.remove(); box = null; });

describe('the JSDoc of every export of src/ (#915)', () => {
  it('passes exports documented right above them, in one line or several', () => {
    box = sandbox('jsdoc.ts', {
      'src/format.ts': [
        '/** 一行的说明。 */',
        'export const n = 1;',
        '/**',
        ' * 几行的说明。',
        ' */',
        'export function f() {}',
        '/** 类型也算。 */',
        'export interface Shape { a: number }',
        // 重新导出不检查：被导出的项在声明处有注释
        "export { n as m } from './other';",
        "export * from './other';",
        "export type { Other } from './other';",
        'declare module "x" {',
        '  export const inner: number;',
        '}',
      ].join('\n'),
    });
    expect(box.run()).toEqual({ code: 0, out: '', err: '' });
  });

  it('lists the exports without one by file and line, in order, and fails', () => {
    box = sandbox('jsdoc.ts', {
      'src/b/page.tsx': [
        '// 一行普通注释',
        'export function Page() {}',
        '/* 不是 JSDoc 的块注释 */',
        'export const a = 1;',
        '/** 隔了一行空行 */',
        '',
        'export const b = 2;',
      ].join('\r\n'),
      'src/a.ts': 'export default function main() {}\n',
      // 测试、夹具和生成的契约类型不检查
      'src/a.test.ts': 'export const x = 1;\n',
      'src/api/console.fixture.ts': 'export const DOC = {};\n',
      'src/api/contract.gen.ts': 'export type T = 1;\n',
      'src/readme.md': 'export nothing\n',
    });
    const { code, err } = box.run();
    expect(code).toBe(1);
    expect(err).toBe([
      'no JSDoc: a.ts:1: export default function main() {}',
      'no JSDoc: b/page.tsx:2: export function Page() {}',
      'no JSDoc: b/page.tsx:4: export const a = 1;',
      'no JSDoc: b/page.tsx:7: export const b = 2;',
      '',
    ].join('\n'));
  });
});
