// `bun run contract`（#399）：按契约写出 src/api/contract.gen.ts，`--check` 时只检查；遇到不认识的 schema 写法时报错。
import { afterEach, describe, expect, it } from '#test';
import { sandbox, type Sandbox } from './sandbox.fixture';

let box: Sandbox | null = null;
afterEach(() => { box?.remove(); box = null; });

/** 只有 `schemas` 和回答 `answers`（命令名到 `data` 的 schema）的契约。 */
function contract(schemas: Record<string, unknown>, answers: Record<string, unknown> = {}) {
  const paths = Object.fromEntries(Object.entries(answers).map(([command, data]) => ['/api/' + command.replace(' ', '/'), { get: {
    'x-weflow-command': command,
    responses: { 200: { content: { 'application/json': { schema: { type: 'object', properties: { success: { const: true }, data } } } } } },
  } }]));
  return JSON.stringify({ info: { version: '9' }, paths, components: { schemas } });
}

/** 按 `doc` 运行脚本，返回它的结果和写出的类型。 */
function generate(doc: string, ...args: string[]) {
  box = sandbox('contract.ts', { 'contract/openapi.json': doc, 'src/api/.keep': '' });
  const result = box.run(...args);
  let written = '';
  try { written = box.read('src/api/contract.gen.ts'); } catch { /* 没有写出 */ }
  return { ...result, written };
}

describe('the types of the contract (#399)', () => {
  it('writes each schema as a TypeScript type, its descriptions as JSDoc, and the data of each command', () => {
    const { code, written } = generate(contract({
      Session: {
        type: 'object', description: '会话列表的一行。', required: ['username'],
        properties: {
          username: { type: 'string', description: '对方的 wxid。' },
          unreadCount: { type: 'integer', format: 'int64', minimum: 0 },
          'last-sender': { type: ['string', 'null'], description: '最后一条消息的发送者。\n\n群聊才有；*/ 不会结束注释。' },
          kind: { enum: ['friend', 'group'] },
          pinned: { const: true },
          tags: { type: 'array', items: { anyOf: [{ type: 'string' }, { type: 'integer' }] } },
          counts: { type: 'object', additionalProperties: { type: 'integer' } },
          row: { type: 'object' },
          none: { type: 'object', additionalProperties: false },
          any: true,
          never: false,
          next: { anyOf: [{ $ref: '#/components/schemas/Session' }, { type: 'null' }] },
        },
      },
      Ids: { type: 'array', items: { type: 'integer' }, description: '用户名' },
    }, { 'chat sessions': { type: 'array', items: { $ref: '#/components/schemas/Session' }, description: '会话，最新的在前。' } }));
    expect(code).toBe(0);
    expect(written).toBe([
      '// 由 scripts/contract.ts 按 contract/openapi.json 生成（#399），不要手改。',
      '// weflow-cli 重写契约之后，`bun run contract` 重新写出这个文件。',
      '',
      '/** 契约的 API 版本，即 `/health` 的 `apiVersion`。 */',
      'export const CONTRACT_API_VERSION = "9";',
      '',
      '/** 会话列表的一行。 */',
      'export interface Session {',
      '  /** 对方的 wxid。 */',
      '  username: string;',
      '  unreadCount?: number;',
      '  /**',
      '   * 最后一条消息的发送者。',
      '   *',
      '   * 群聊才有；* / 不会结束注释。',
      '   */',
      '  "last-sender"?: string | null;',
      '  kind?: "friend" | "group";',
      '  pinned?: true;',
      '  tags?: (string | number)[];',
      '  counts?: Record<string, number>;',
      '  row?: Record<string, unknown>;',
      '  none?: Record<string, never>;',
      '  any?: unknown;',
      '  never?: never;',
      '  next?: Session | null;',
      '}',
      '',
      '/** 用户名 */',
      'export type Ids = number[];',
      '',
      '/** 契约描述的每条命令的回答中的 `data`，以命令名为键。 */',
      'export interface Answers {',
      '  /** 会话，最新的在前。 */',
      '  "chat sessions": Session[];',
      '}',
      '',
    ].join('\n'));
  });

  it('checks only, failing while the written types are not what the contract says', () => {
    const doc = contract({ Name: { type: 'string' } });
    const first = generate(doc);
    expect(first.code).toBe(0);
    expect(box!.run('--check')).toMatchObject({ code: 0, err: '' });
    box!.write('src/api/contract.gen.ts', first.written.replace('string', 'number'));
    expect(box!.run('--check')).toMatchObject({ code: 1, err: 'src/api/contract.gen.ts is not what contract/openapi.json says: run `bun run contract`\n' });
    // 只检查，不改写
    expect(box!.read('src/api/contract.gen.ts')).toContain('number');
    // 用 CRLF 换行的检出也算相同
    box!.write('src/api/contract.gen.ts', first.written.replace(/\n/g, '\r\n'));
    expect(box!.run('--check').code).toBe(0);
  });

  it('refuses what schemars does not write, rather than guess what it means', () => {
    const refused = (schemas: Record<string, unknown>, answers?: Record<string, unknown>) => {
      const { code, err, written } = generate(contract(schemas, answers));
      expect(code).toBe(1);
      expect(written).toBe('');
      // 报错的那一行（Bun 写成 `error: …`），不是它前面引出的源码
      return /^(?:error|Error): (contract\/openapi\.json, .*)$/m.exec(err)?.[1];
    };
    expect(refused({ Code: { type: 'string', pattern: '^[a-z]+$' } })).toBe('contract/openapi.json, components.schemas.Code: cannot read `pattern`');
    expect(refused({ Pair: { type: 'tuple' } })).toBe('contract/openapi.json, components.schemas.Pair: cannot read the type "tuple"');
    expect(refused({ List: { type: 'array' } })).toBe('contract/openapi.json, components.schemas.List: an array without `items`');
    expect(refused({ Mixed: { type: 'object', properties: { a: { type: 'string' } }, additionalProperties: { type: 'integer' } } }))
      .toBe('contract/openapi.json, components.schemas.Mixed: `additionalProperties` with a schema beside `properties`');
    expect(refused({ Far: { $ref: 'other.json#/Thing' } })).toBe('contract/openapi.json, components.schemas.Far: a $ref outside components/schemas: other.json#/Thing');
    expect(refused({ Gone: { type: 'object', properties: { x: { $ref: '#/components/schemas/Missing' } } } })).toBe('contract/openapi.json, components.schemas.Gone.x: no schema Missing');
    expect(refused({}, { 'chat sessions': undefined })).toBe('contract/openapi.json, /api/chat/sessions: no `data` in its answer');
  });
});
