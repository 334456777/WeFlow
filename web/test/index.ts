// 测试以 `#test` 导入的模块（#361）：`bun:test` 的内容，以及一个 `vi`，补上测试用到而 Bun 的 `vi` 没有的 Vitest 方法
// （stubGlobal、unstubAllGlobals、setSystemTime、advanceTimersByTimeAsync、waitFor、只模拟 Date 的假定时器）。
import { setSystemTime as setTime, vi as bunVi } from 'bun:test';

export { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, onTestFinished, test } from 'bun:test';

const realSetTimeout = globalThis.setTimeout;
// 测试所在的时区：`bun test` 把它设成 UTC，但不写进 `process.env.TZ`
const startZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
const fake = { useFakeTimers: bunVi.useFakeTimers, useRealTimers: bunVi.useRealTimers };
const stubbed = new Map<string, PropertyDescriptor | undefined>();
let dateOnly = false;

/**
 * 把时区设回测试开始时的时区，供设置了 `process.env.TZ` 的测试在 `afterEach` 里调用（#1087）。
 * `bun test` 下 `process.env.TZ` 读出来是 `undefined`：把它赋回去会设成字符串 `"undefined"`，进程仍停在最后设置的时区；
 * 删掉它则让进程回到系统的时区，而不是测试用的 UTC。
 */
export function resetZone() {
  process.env.TZ = startZone;
}

/** 让已经排队的 promise 回调运行完，以及它们接着排队的回调（最多 20 轮）。 */
async function settle() {
  for (let i = 0; i < 20; i++) await Promise.resolve();
}

export const vi = Object.assign(bunVi, {
  stubGlobal(name: string, value: unknown) {
    if (!stubbed.has(name)) stubbed.set(name, Object.getOwnPropertyDescriptor(globalThis, name));
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true, enumerable: true });
    return vi;
  },
  unstubAllGlobals() {
    for (const [name, original] of stubbed) {
      if (original) Object.defineProperty(globalThis, name, original);
      else delete (globalThis as Record<string, unknown>)[name];
    }
    stubbed.clear();
    return vi;
  },
  /** `{ toFake: ['Date'] }` 只模拟时钟，定时器仍是真的；其他写法模拟全部 */
  useFakeTimers(options?: { toFake?: string[]; now?: number | Date }) {
    dateOnly = !!options?.toFake?.length && options.toFake.every(name => name === 'Date');
    if (dateOnly) setTime(options?.now ?? new Date());
    else fake.useFakeTimers.call(bunVi, options?.now === undefined ? undefined : { now: options.now });
    return vi;
  },
  useRealTimers() {
    if (dateOnly) setTime();
    else fake.useRealTimers.call(bunVi);
    dateOnly = false;
    return vi;
  },
  setSystemTime(now: number | Date) {
    setTime(now);
    return vi;
  },
  /** 与 Vitest 的同名方法相同：`ms` 之内到期的定时器依次触发，每次之间让它们排队的 promise 回调运行完 */
  async advanceTimersByTimeAsync(ms: number) {
    await settle();
    if (ms === 0) bunVi.advanceTimersByTime(0);
    for (let i = 0; i < ms; i++) {
      bunVi.advanceTimersByTime(1);
      await settle();
    }
    await settle();
    return vi;
  },
  /**
   * 反复调用 `callback` 直到它不再抛出异常（或 reject），返回它的结果；每 `interval` 毫秒一次，最多 `timeout` 毫秒。
   * 全部定时器都是假的时，每一轮把假时钟推进 `interval`，超时按推进的总时长计算：这时 `setTimeout`（连同上面存下的）
   * 不推进就不会到期，`performance.now()` 也停着（#1436）。
   */
  async waitFor<T>(callback: () => T | Promise<T>, options: { timeout?: number; interval?: number } = {}): Promise<T> {
    const { timeout = 1000, interval = 50 } = options;
    const faked = !dateOnly && bunVi.isFakeTimers();
    const end = performance.now() + timeout;
    let advanced = 0;
    for (;;) {
      try {
        return await callback();
      } catch (error) {
        if (faked ? advanced >= timeout : performance.now() >= end) throw error;
        if (faked) {
          await vi.advanceTimersByTimeAsync(interval);
          advanced += interval;
        } else {
          await new Promise(resolve => realSetTimeout(resolve, interval));
        }
      }
    }
  },
});
