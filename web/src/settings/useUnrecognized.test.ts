// 未识别项的读取和提示（#1533）：什么时候读，关掉的提示怎样记住，读不到和存不下时怎样。
import { act, cleanup, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from '#test';
import type { Job } from '../api/jobs';
import type { UnrecognizedItem } from '../api/unrecognized';
import { AGAIN_MS, FIRST_MS, useUnrecognized } from './useUnrecognized';

beforeEach(() => { vi.useFakeTimers(); });
afterEach(() => {
  cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); localStorage.clear();
  delete (document as { visibilityState?: unknown }).visibilityState;
});

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const kind = (localType: number): UnrecognizedItem => ({ kind: 'localType', localType, count: 1 });
const column: UnrecognizedItem = { kind: 'missingColumn', table: 'Msg_*', column: 'status', count: 1 };

/** 服务端遇到了 `items`；`answer` 换掉它的回答。返回收到的请求。 */
function serve(state: { items: UnrecognizedItem[]; answer?: () => Response }) {
  const asked: string[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    asked.push(url);
    const report = { title: 't', body: 'b', url: 'https://github.com/334456777/WeFlow/issues/new?title=t&body=b', truncated: false };
    return state.answer?.() ?? json({ success: true, data: state.items.length ? { items: state.items, report } : { items: [] } });
  }));
  return asked;
}

const job = (id: string, status: Job['status']) => ({ id, status, command: ['weflow', 'export', 'messages'] }) as Job;

interface Props { usable: boolean; sample: boolean; scope: number; jobs: Job[] }
const hook = (props: Partial<Props> = {}) =>
  renderHook((p: Props) => useUnrecognized(p.usable, p.sample, p.scope, p.jobs), { initialProps: { usable: true, sample: false, scope: 1, jobs: [], ...props } });
const pass = (ms: number) => act(async () => { vi.advanceTimersByTime(ms); });

describe('the reads of what was not recognized (#1533)', () => {
  it('come a while after the server is connected, then each minute while the page is visible, and stop with the page', async () => {
    const asked = serve({ items: [] });
    const { result, unmount } = hook();
    await pass(FIRST_MS - 1);
    expect(asked).toEqual([]);
    expect(result.current.found).toBeNull();
    await pass(1);
    expect(asked).toEqual(['/db/unrecognized']);
    expect(result.current).toMatchObject({ found: { items: [] }, failed: false, prompting: false });

    await pass(AGAIN_MS);
    expect(asked.length).toBe(2);
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
    await pass(AGAIN_MS * 3);
    expect(asked.length).toBe(2);
    delete (document as { visibilityState?: unknown }).visibilityState;
    await pass(AGAIN_MS);
    expect(asked.length).toBe(3);
    unmount();
    await pass(AGAIN_MS * 3);
    expect(asked.length).toBe(3);
  });

  it('start over with another account, and are none without a server', async () => {
    const state = { items: [kind(1)] };
    const asked = serve(state);
    const { result, rerender } = hook();
    await pass(FIRST_MS);
    expect(result.current.prompting).toBe(true);
    rerender({ usable: true, sample: false, scope: 2, jobs: [] });
    expect(result.current.found).toBeNull();
    await pass(FIRST_MS);
    expect(asked.length).toBe(2);
    rerender({ usable: false, sample: false, scope: 2, jobs: [] });
    expect(result.current).toMatchObject({ found: null, prompting: false });
    await pass(AGAIN_MS * 2);
    expect(asked.length).toBe(2);
  });

  it('come again at once when asked for, and when a job ends', async () => {
    const asked = serve({ items: [] });
    const { result, rerender } = hook({ jobs: [job('a', 'succeeded'), job('b', 'running')] });
    await pass(0);
    // 第一次看到时就已经结束的作业不算
    expect(asked).toEqual([]);
    await act(async () => { result.current.reload(); });
    expect(asked.length).toBe(1);
    await act(async () => { rerender({ usable: true, sample: false, scope: 1, jobs: [job('a', 'succeeded'), job('b', 'failed')] }); });
    expect(asked.length).toBe(2);
    await act(async () => { rerender({ usable: true, sample: false, scope: 1, jobs: [job('b', 'failed')] }); });
    expect(asked.length).toBe(2);
  });

  it('end on a server without the command, and go on after a failure of one that has it', async () => {
    const state: { items: UnrecognizedItem[]; answer?: () => Response } = { items: [kind(1)], answer: () => json({ success: false, error: { code: 'not_found', message: 'no such command' } }, 404) };
    const asked = serve(state);
    const { result, rerender } = hook();
    await pass(FIRST_MS);
    expect(result.current).toMatchObject({ found: null, failed: true, prompting: false });
    await pass(AGAIN_MS * 3);
    expect(asked.length).toBe(1);

    state.answer = () => json({ success: false, error: { code: 'runtime_error', message: 'x' } }, 500);
    rerender({ usable: true, sample: false, scope: 2, jobs: [] });
    await pass(FIRST_MS);
    expect(asked.length).toBe(2);
    state.answer = undefined;
    await pass(AGAIN_MS);
    expect(result.current).toMatchObject({ failed: false, prompting: true });
    // 回答不是汇总
    state.answer = () => json({ success: true, data: [] });
    await pass(AGAIN_MS);
    expect(result.current).toMatchObject({ found: null, failed: true });
  });

  it('are one of the sample server, whose answer does not change', async () => {
    const asked = serve({ items: [kind(1)] });
    const { result } = hook({ sample: true });
    await pass(0);
    expect(asked.length).toBe(1);
    expect(result.current.prompting).toBe(true);
    await pass(AGAIN_MS * 3);
    expect(asked.length).toBe(1);
    // 示例的提示只在这个页面里关掉
    act(() => result.current.dismiss());
    expect(result.current.prompting).toBe(false);
    expect(localStorage.getItem('weflow.unrecognized')).toBeNull();
  });
});

describe('the prompt of what was not recognized (#1533)', () => {
  it('once dismissed, comes back only for another shape, in this page and the next', async () => {
    const state = { items: [kind(1), column] };
    serve(state);
    const { result, unmount } = hook();
    await pass(FIRST_MS);
    expect(result.current.prompting).toBe(true);
    act(() => result.current.dismiss());
    expect(result.current.prompting).toBe(false);
    expect(JSON.parse(localStorage.getItem('weflow.unrecognized')!)).toEqual(['localType 1   ', 'missingColumn   Msg_* status']);
    // 次数和标签名变了、少了几种，都是同样的形状
    state.items = [{ ...kind(1), count: 9, tags: ['msg'] }];
    await pass(AGAIN_MS);
    expect(result.current.prompting).toBe(false);
    unmount();

    const next = hook();
    state.items = [kind(1), column];
    await pass(FIRST_MS);
    expect(next.result.current.prompting).toBe(false);
    state.items = [kind(1), kind(2), column];
    await pass(AGAIN_MS);
    expect(next.result.current.prompting).toBe(true);
    act(() => next.result.current.dismiss());
    expect(next.result.current.prompting).toBe(false);
  });

  it('is dismissed for the page only when the browser keeps nothing, and shows after what it kept is broken', async () => {
    localStorage.setItem('weflow.unrecognized', '{"not": "a list"');
    serve({ items: [kind(1)] });
    const { result, unmount } = hook();
    await pass(FIRST_MS);
    expect(result.current.prompting).toBe(true);
    unmount();

    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new DOMException('blocked', 'SecurityError'); });
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('blocked', 'SecurityError'); });
    const blocked = hook();
    await pass(FIRST_MS);
    expect(blocked.result.current.prompting).toBe(true);
    act(() => blocked.result.current.dismiss());
    expect(blocked.result.current.prompting).toBe(false);
  });
});
