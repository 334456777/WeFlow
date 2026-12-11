// 脚本测试的沙箱（#1744）：建它的用例结束时删掉，一个用例建了几个都不留在临时目录里。
import { existsSync } from 'node:fs';
import { describe, expect, it } from '#test';
import { sandbox } from './sandbox.fixture';

describe('the sandboxes of the script tests (#1744)', () => {
  const made: string[] = [];

  it('are there while the test that made them runs', () => {
    made.push(sandbox('jsdoc.ts', {}).dir, sandbox('jsdoc.ts', {}).dir);
    expect(made.filter(dir => !existsSync(dir))).toEqual([]);
  });

  it('are gone once it finishes, however many it made', () => {
    expect(made).toHaveLength(2);
    expect(made.filter(existsSync)).toEqual([]);
  });
});
