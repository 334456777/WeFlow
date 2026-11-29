// 页面打开后才读取的一次读取（#1419）：聊天分析的私聊统计、群聊列表和通讯录都用它。
import { act, renderHook } from '@testing-library/react';
import { describe, expect, it, vi } from '#test';
import { ApiError } from './api/client';
import { usePageRead } from './usePageRead';

/** 每次读取：它的信号、是不是重读引起的，以及交出结果或失败的函数。 */
function reads() {
  const started: { signal: AbortSignal; again: boolean; done(value: { n: number }): void; fail(problem: unknown): void }[] = [];
  const read = vi.fn((signal: AbortSignal, again: boolean) => new Promise<{ n: number }>((done, fail) => { started.push({ signal, again, done, fail }); }));
  return { started, read };
}

function page(read: (signal: AbortSignal, again: boolean) => Promise<{ n: number }>, enabled = false, scope = 1) {
  return renderHook(({ enabled, scope }) => usePageRead(enabled, scope, read, '读取群聊失败'), { initialProps: { enabled, scope } });
}

describe('a read of a page as it opens (#1419)', () => {
  it('reads only once the page opens, and keeps what it read while the page is left and opened again', async () => {
    const { started, read } = reads();
    const { result, rerender } = page(read);
    expect(result.current[0]).toEqual({ status: 'idle' });
    expect(read).not.toHaveBeenCalled();

    rerender({ enabled: true, scope: 1 });
    expect(result.current[0]).toEqual({ status: 'loading' });
    await act(async () => { started[0].done({ n: 1 }); });
    expect(result.current[0]).toEqual({ status: 'ready', n: 1 });

    rerender({ enabled: false, scope: 1 });
    rerender({ enabled: true, scope: 1 });
    expect(read).toHaveBeenCalledTimes(1);
    expect(result.current[0]).toEqual({ status: 'ready', n: 1 });
  });

  it('reads again for another server or account, and when asked, saying which reads were asked for', async () => {
    const { started, read } = reads();
    const { result, rerender } = page(read, true);
    await act(async () => { started[0].done({ n: 1 }); });
    rerender({ enabled: true, scope: 2 });
    expect(result.current[0]).toEqual({ status: 'loading' });
    await act(async () => { started[1].done({ n: 2 }); });
    act(() => result.current[1]());
    await act(async () => { started[2].done({ n: 3 }); });
    expect(result.current[0]).toEqual({ status: 'ready', n: 3 });
    expect(started.map(s => s.again)).toEqual([false, false, true]);
    // 换了账号之后的读取不算重读
    rerender({ enabled: true, scope: 3 });
    expect(started[3].again).toBe(false);
  });

  it('gives up a read when the page is left before it comes, and reads afresh when the page opens again', async () => {
    const { started, read } = reads();
    const { result, rerender } = page(read, true);
    rerender({ enabled: false, scope: 1 });
    expect(started[0].signal.aborted).toBe(true);
    rerender({ enabled: true, scope: 1 });
    expect(read).toHaveBeenCalledTimes(2);
    // 放弃的那次读取这时才回来：不显示它
    await act(async () => { started[0].done({ n: 1 }); });
    expect(result.current[0]).toEqual({ status: 'loading' });
    await act(async () => { started[1].done({ n: 2 }); });
    expect(result.current[0]).toEqual({ status: 'ready', n: 2 });
    // 读完之后离开不取消什么
    rerender({ enabled: false, scope: 1 });
    expect(started[1].signal.aborted).toBe(false);
  });

  it('says why it failed, in the server\'s words or its own, and tries again once the page opens again', async () => {
    const { started, read } = reads();
    const { result, rerender } = page(read, true);
    await act(async () => { started[0].fail(new ApiError(500, 'runtime_error', '数据库被微信占用')); });
    expect(result.current[0]).toEqual({ status: 'error', message: '数据库被微信占用' });
    rerender({ enabled: false, scope: 1 });
    rerender({ enabled: true, scope: 1 });
    expect(read).toHaveBeenCalledTimes(2);
    await act(async () => { started[1].fail(new TypeError('Failed to fetch')); });
    expect(result.current[0]).toEqual({ status: 'error', message: '读取群聊失败' });
    act(() => result.current[1]());
    await act(async () => { started[2].done({ n: 1 }); });
    expect(result.current[0]).toEqual({ status: 'ready', n: 1 });
  });

  it('reads with the function of the last render', async () => {
    const first = vi.fn(async () => ({ n: 1 }));
    const second = vi.fn(async () => ({ n: 2 }));
    const { result, rerender } = renderHook(({ read, enabled }) => usePageRead(enabled, 1, read, '读取失败'), { initialProps: { read: first, enabled: false } });
    rerender({ read: second, enabled: true });
    await act(async () => {});
    expect(first).not.toHaveBeenCalled();
    expect(result.current[0]).toEqual({ status: 'ready', n: 2 });
  });
});
