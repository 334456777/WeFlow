// 按之前的契约写的客户端能否读懂现在的回答（#400）：CI 拿改动的契约与最新发布版的比较。
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, expect, it } from '#test';
import { breaks } from './contract-compat';
import { sandbox, type Sandbox } from './sandbox.fixture';

type Doc = Parameters<typeof breaks>[0];
type Schema = Record<string, unknown> | boolean;

/** 一份契约：每条路由回答 `{success, data}`，`data` 是给出的 schema。 */
function contract(answers: Record<string, Schema>, schemas: Record<string, Schema> = {}, version = '4'): Doc {
  const paths = Object.fromEntries(Object.entries(answers).map(([path, data]) => [path, { get: { responses: { 200: { content: { 'application/json': {
    schema: { type: 'object', required: ['success', 'data'], properties: { success: { const: true }, data } },
  } } } } } }]));
  return { info: { version }, paths, components: { schemas } } as unknown as Doc;
}
/** 只有一条路由 `/api/x` 的两份契约之间的问题。 */
const between = (old: Schema, now: Schema, oldSchemas: Record<string, Schema> = {}, nowSchemas: Record<string, Schema> = oldSchemas) =>
  breaks(contract({ '/api/x': old }, oldSchemas), contract({ '/api/x': now }, nowSchemas));

const SESSION = { type: 'object', required: ['username'], properties: { username: { type: 'string' }, unreadCount: { type: 'integer' } } };

describe('what a client of the earlier contract could read wrong (#400)', () => {
  it('finds nothing in the contract kept in the repository against itself', () => {
    const kept = JSON.parse(readFileSync(fileURLToPath(new URL('../contract/openapi.json', import.meta.url)), 'utf8')) as Doc;
    expect(Object.keys(kept.paths).length).toBeGreaterThan(50);
    expect(breaks(kept, kept)).toEqual([]);
  });

  it('names a route that is no longer described, and lets a new one in', () => {
    const old = contract({ '/api/a': { type: 'string' }, '/api/b': { type: 'string' } });
    const now = contract({ '/api/a': { type: 'string' }, '/api/c': { type: 'integer' } });
    expect(breaks(old, now)).toEqual(['/api/b: is no longer described']);
  });

  it('names a value of a type the client did not expect, a whole number where a number was, but not the other way', () => {
    expect(between({ type: 'integer' }, { type: 'string' })).toEqual(['/api/x.data: may be string, was integer']);
    expect(between({ type: 'integer' }, { type: 'number' })).toEqual(['/api/x.data: may be number, was integer']);
    expect(between({ type: 'number' }, { type: 'integer' })).toEqual([]);
    expect(between({ type: 'string' }, { type: ['string', 'null'] })).toEqual(['/api/x.data: may be null, was string']);
    expect(between({ type: ['string', 'null'] }, { type: 'string' })).toEqual([]);
    expect(between({ type: 'string' }, {})).toEqual(['/api/x.data: may be any type, was string']);
    // 之前什么类型都可以：怎样都读得懂
    expect(between({}, { type: 'object' })).toEqual([]);
  });

  it('names a key that may now be left out, and a new key where none was allowed or of a kind the map did not hold', () => {
    const shown = { type: 'object', additionalProperties: false, required: ['username'], properties: { username: { type: 'string' } } };
    expect(between(shown, { type: 'object', properties: { username: { type: 'string' }, alias: { type: 'string' } } })).toEqual([
      '/api/x.data.username: may be left out', '/api/x.data.alias: is new where no other key was allowed',
    ]);
    // 映射（`BTreeMap<String, T>`）的值按它的类型比较
    expect(between({ type: 'object', additionalProperties: { type: 'integer' } }, { type: 'object', properties: { n: { type: 'string' } } }))
      .toEqual(['/api/x.data.n: may be string, was integer']);
    // 之前允许任何别的键：新的键不影响
    expect(between({ type: 'object', properties: {} }, { type: 'object', properties: { extra: { type: 'string' } } })).toEqual([]);
  });

  it('names a value outside the values there were, and an open value where there were only some', () => {
    expect(between({ enum: ['friend', 'group'] }, { enum: ['friend', 'group', 'official'] })).toEqual(['/api/x.data: may be "official"']);
    expect(between({ enum: ['friend', 'group'] }, { const: 'group' })).toEqual([]);
    expect(between({ const: true }, { type: 'boolean' })).toEqual(['/api/x.data: is no longer one of [true]']);
    // 一个值的类型按值判断
    expect(between({ type: 'integer' }, { const: 'later' })).toEqual(['/api/x.data: may be string, was integer']);
    expect(between({ type: 'number' }, { enum: [1, 2.5] })).toEqual([]);
  });

  it('names bounds that are gone or wider', () => {
    expect(between({ type: 'integer', minimum: 0 }, { type: 'integer' })).toEqual(['/api/x.data: has no minimum 0 any more']);
    expect(between({ type: 'integer', minimum: 0, maximum: 100 }, { type: 'integer', minimum: -1, maximum: 100 })).toEqual(['/api/x.data: has no minimum 0 any more']);
    expect(between({ type: 'integer', maximum: 100 }, { type: 'integer', maximum: 200 })).toEqual(['/api/x.data: has no maximum 100 any more']);
    expect(between({ type: 'integer', minimum: 0 }, { type: 'integer', minimum: 1 })).toEqual([]);
  });

  it('looks into arrays and named types, a type that refers to itself too', () => {
    expect(between({ type: 'array', items: { $ref: '#/components/schemas/Session' } }, { type: 'array', items: { $ref: '#/components/schemas/Session' } },
      { Session: SESSION }, { Session: { ...SESSION, properties: { ...SESSION.properties, unreadCount: { type: 'string' } } } }))
      .toEqual(['/api/x.data[].unreadCount: may be string, was integer']);
    const tree = (leaf: string) => ({ Node: { type: 'object', properties: { name: { type: leaf }, children: { type: 'array', items: { $ref: '#/components/schemas/Node' } } } } });
    expect(between({ $ref: '#/components/schemas/Node' }, { $ref: '#/components/schemas/Node' }, tree('string'), tree('string'))).toEqual([]);
    expect(between({ $ref: '#/components/schemas/Node' }, { $ref: '#/components/schemas/Node' }, tree('string'), tree('integer')))
      .toEqual(['/api/x.data.name: may be integer, was string']);
    // 之前的契约里没有这个名字：当作不接受任何值
    expect(between({ $ref: '#/components/schemas/Gone' }, { type: 'string' })).toEqual(['/api/x.data: had no value']);
  });

  it('compares the branches of a choice one by one when they are as many, else fits each new one into the old ones', () => {
    const parsed = { type: 'object', properties: { kind: { type: 'string' } } };
    const raw = { type: 'object' };
    expect(between({ anyOf: [parsed, raw] }, { anyOf: [{ type: 'object', properties: { kind: { type: 'integer' } } }, raw] }))
      .toEqual(['/api/x.data|0.kind: may be integer, was string']);
    expect(between({ anyOf: [{ type: 'string' }, { type: 'null' }] }, { anyOf: [{ type: 'string' }, { type: 'null' }, { type: 'integer' }] }))
      .toEqual(['/api/x.data|2: fits none of what it was: /api/x.data|2: may be integer, was string; /api/x.data|2: may be integer, was null']);
    expect(between({ oneOf: [{ type: 'string' }, { type: 'integer' }] }, { type: 'integer' })).toEqual([]);
  });

  it('takes true as any value and false as none', () => {
    expect(between(true, { type: 'string' })).toEqual([]);
    expect(between({ type: 'string' }, true)).toEqual(['/api/x.data: may be any value']);
    expect(between(false, false)).toEqual([]);
    expect(between(false, { type: 'string' })).toEqual(['/api/x.data: had no value']);
    expect(between({ type: 'string' }, false)).toEqual([]);
  });
});

describe('the check CI runs against the contract of the latest release (#400)', () => {
  let box: Sandbox | null = null;
  afterEach(() => { box?.remove(); box = null; });

  /** 现在的契约是 `now`、最新发布版的是 `released` 时运行检查。 */
  function check(released: Doc | null, now: Doc) {
    box = sandbox('contract-compat.ts', { 'contract/openapi.json': JSON.stringify(now), ...(released ? { 'released.json': JSON.stringify(released) } : {}) });
    return released ? box.run(join(box.dir, 'released.json')) : box.run();
  }
  const sessions = (type: string, version = '4') => contract({ '/api/chat/sessions': { type: 'array', items: { type: 'object', properties: { unreadCount: { type } } } } }, {}, version);

  it('passes answers read as they were, and fails changes that could be read wrong under the same API version', () => {
    expect(check(sessions('integer'), sessions('integer'))).toEqual({ code: 0, out: 'the answers of API 4 read as those of API 4 did\n', err: '' });
    expect(check(sessions('integer'), sessions('string'))).toEqual({
      code: 1, out: '',
      err: "a client of API 4 could read these answers wrong; raise apiVersion (the wiki's command API page):\n  /api/chat/sessions.data[].unreadCount: may be string, was integer\n",
    });
  });

  it('lists what a new API version changes, without failing, and asks for the contract to compare with', () => {
    expect(check(sessions('integer'), sessions('string', '5'))).toEqual({
      code: 0, out: 'API 4 → 5, which changes:\n  /api/chat/sessions.data[].unreadCount: may be string, was integer\n', err: '',
    });
    expect(check(null, sessions('integer'))).toEqual({ code: 2, out: '', err: 'usage: bun scripts/contract-compat.ts <earlier contract/openapi.json>\n' });
  });
});
