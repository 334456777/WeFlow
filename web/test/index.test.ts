import { afterEach, describe, expect, it, resetZone, vi } from '#test';

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

describe('resetZone (#1087)', () => {
  it('puts the process back in the time zone it started in', () => {
    const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;
    const started = zone();
    const offset = new Date(2026, 0, 1).getTimezoneOffset();
    // 换一个与测试所在时区不同的时区，不论测试在哪个时区运行
    process.env.TZ = offset === 480 ? 'Asia/Tokyo' : 'America/Los_Angeles';
    expect(new Date(2026, 0, 1).getTimezoneOffset()).not.toBe(offset);
    resetZone();
    expect(zone()).toBe(started);
    expect(new Date(2026, 0, 1).getTimezoneOffset()).toBe(offset);
  });
});

describe('the globals a test stubs (#361)', () => {
  it('puts back each global as it was, the ones that were not there gone, however often each was stubbed', () => {
    const fetch = globalThis.fetch;
    vi.stubGlobal('fetch', () => 'first');
    vi.stubGlobal('fetch', () => 'second');
    vi.stubGlobal('weflowOnlyInTests', 42);
    expect((globalThis.fetch as unknown as () => string)()).toBe('second');
    expect((globalThis as Record<string, unknown>).weflowOnlyInTests).toBe(42);
    vi.unstubAllGlobals();
    expect(globalThis.fetch).toBe(fetch);
    expect('weflowOnlyInTests' in globalThis).toBe(false);
    // 没有替换过时什么都不做
    vi.unstubAllGlobals();
    expect(globalThis.fetch).toBe(fetch);
  });
});

describe('the fake timers of the tests (#361)', () => {
  it('fakes only the clock when asked for Date alone, leaving the timers real', async () => {
    vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 9, 20, 10) });
    expect(new Date().getFullYear()).toBe(2026);
    expect(Date.now()).toBe(new Date(2026, 9, 20, 10).getTime());
    // 真的定时器照常到期
    const fired = await new Promise<boolean>(resolve => setTimeout(() => resolve(true), 5));
    expect(fired).toBe(true);
    vi.setSystemTime(new Date(2026, 9, 21));
    expect(new Date().getDate()).toBe(21);
    // 换回真的时钟
    vi.useRealTimers();
    expect(Math.abs(Date.now() - performance.timeOrigin - performance.now())).toBeLessThan(60_000);
  });

  it('runs the timers due within the time, letting the promises they queue run between them', async () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    setTimeout(() => { seen.push('a'); void Promise.resolve().then(() => { seen.push('a then'); setTimeout(() => seen.push('b'), 10); }); }, 10);
    setTimeout(() => seen.push('late'), 100);
    await vi.advanceTimersByTimeAsync(20);
    // 第一个定时器排队的 promise 再排的定时器（第 20 毫秒到期）也在这段时间里
    expect(seen).toEqual(['a', 'a then', 'b']);
    await vi.advanceTimersByTimeAsync(0);
    expect(seen).toEqual(['a', 'a then', 'b']);
    await vi.advanceTimersByTimeAsync(80);
    expect(seen).toEqual(['a', 'a then', 'b', 'late']);
  });
});

describe('waitFor (#361)', () => {
  it('tries again until the check passes, and gives its value', async () => {
    let tries = 0;
    const value = await vi.waitFor(() => { tries += 1; if (tries < 3) throw new Error('还没到'); return 'done'; }, { interval: 1 });
    expect([value, tries]).toEqual(['done', 3]);
    // 异步的检查也一样
    let ready = false;
    setTimeout(() => { ready = true; }, 5);
    expect(await vi.waitFor(async () => { if (!ready) throw new Error('还没到'); return 7; }, { interval: 1 })).toBe(7);
  });

  it('gives up with the last failure after the time allowed', async () => {
    const started = performance.now();
    await expect(vi.waitFor(() => { throw new Error('一直不成立'); }, { timeout: 30, interval: 5 })).rejects.toThrow('一直不成立');
    expect(performance.now() - started).toBeGreaterThanOrEqual(25);
  });

  it('waits with real timers while only the clock is fake', async () => {
    vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 9, 20) });
    let done = false;
    setTimeout(() => { done = true; }, 10);
    await vi.waitFor(() => { if (!done) throw new Error('定时器还没到'); }, { interval: 5 });
    expect(done).toBe(true);
  });

  it('moves the fake clock on while every timer is fake, and gives up after the time allowed on it (#1436)', async () => {
    vi.useFakeTimers();
    try {
      let done = false;
      setTimeout(() => { done = true; }, 1000);
      let tries = 0;
      await vi.waitFor(() => { tries += 1; if (!done) throw new Error('定时器还没到'); }, { interval: 500, timeout: 5000 });
      expect([done, tries]).toEqual([true, 3]);
      // 超时按推进的假时间算：30 毫秒，每次 5 毫秒，共试 7 次
      tries = 0;
      await expect(vi.waitFor(() => { tries += 1; throw new Error('一直不成立'); }, { timeout: 30, interval: 5 }))
        .rejects.toThrow('一直不成立');
      expect(tries).toBe(7);
    } finally {
      vi.useRealTimers();
    }
  });
});
