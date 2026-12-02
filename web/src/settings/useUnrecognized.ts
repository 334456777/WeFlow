// 读取服务端遇到的未识别项（#1533），并记住用户关掉了哪些的提示：关掉之后，同样的形状不再提示，出现新的形状时再提示。
import { useCallback, useEffect, useRef, useState } from 'react';
import { ApiError } from '../api/client';
import { isFinished, type Job } from '../api/jobs';
import { getUnrecognized, shapeKey, type Unrecognized } from '../api/unrecognized';

/** 连上服务端之后多久第一次读取：让打开网页时的读取先完成，服务端也要读过账号才会遇到未识别项。 */
export const FIRST_MS = 5_000;
/** 网页可见时，多久再读一次。 */
export const AGAIN_MS = 60_000;

/** 读到的未识别项，以及要不要提示。 */
export interface UnrecognizedState {
  /** 还没有读到时为 null。 */
  found: Unrecognized | null;
  /** 最近一次读取失败了。 */
  failed: boolean;
  /** 有没有关掉提示的未识别项。 */
  prompting: boolean;
  /** 不再提示现在的这些未识别项。 */
  dismiss(): void;
  reload(): void;
}

const DISMISSED_KEY = 'weflow.unrecognized';

function readDismissed(): ReadonlySet<string> {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(DISMISSED_KEY) ?? '[]');
    return new Set(Array.isArray(kept) ? kept.filter(key => typeof key === 'string') : []);
  } catch {
    return new Set();
  }
}

/**
 * `usable` 时读取未识别项：服务端的过 `FIRST_MS` 读第一次，之后网页可见时每隔 `AGAIN_MS`、有作业结束时再读；
 * 示例服务端（`sample`）的回答不变，只读一次，关掉提示也只在这个页面里记住。`scope` 变化后重新开始。
 */
export function useUnrecognized(usable: boolean, sample: boolean, scope: number, jobs: readonly Job[]): UnrecognizedState {
  const [found, setFound] = useState<Unrecognized | null>(null);
  const [failed, setFailed] = useState(false);
  const [dismissed, setDismissed] = useState(readDismissed);
  const [round, setRound] = useState(0);
  const reload = useCallback(() => setRound(n => n + 1), []);

  useEffect(() => { setFound(null); setFailed(false); }, [usable, sample, scope]);

  // 服务端没有这个命令（比网页旧的 weflow）：不再定时读取
  const missing = useRef(false);
  useEffect(() => { missing.current = false; }, [usable, sample, scope]);

  const asked = useRef(round);
  useEffect(() => {
    if (!usable) return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      try {
        const summary = await getUnrecognized(controller.signal);
        if (controller.signal.aborted) return;
        setFound(Array.isArray(summary?.items) ? summary : null);
        setFailed(!Array.isArray(summary?.items));
      } catch (problem) {
        if (controller.signal.aborted) return;
        missing.current = problem instanceof ApiError && problem.status === 404;
        setFailed(true);
      }
      if (!sample && !missing.current) timer = setTimeout(again, AGAIN_MS);
    };
    const again = () => {
      if (document.visibilityState === 'visible') void read();
      else timer = setTimeout(again, AGAIN_MS);
    };
    // 要求了重读（`reload`）：立刻读；否则是刚连上
    if (sample || asked.current !== round) void read();
    else timer = setTimeout(read, FIRST_MS);
    asked.current = round;
    return () => { controller.abort(); clearTimeout(timer); };
  }, [usable, sample, scope, round]);

  // 导出等作业的命令也会遇到未识别项，服务端在作业结束时并入它们
  const running = useRef(new Set<string>());
  useEffect(() => {
    let ended = false;
    for (const job of jobs) {
      if (!isFinished(job.status)) running.current.add(job.id);
      else if (running.current.delete(job.id)) ended = true;
    }
    if (ended && !sample && !missing.current) reload();
  }, [jobs, sample, reload]);

  const keys = found?.items.map(shapeKey) ?? [];
  const dismiss = () => {
    const next = new Set([...dismissed, ...keys]);
    setDismissed(next);
    if (sample) return;
    try { localStorage.setItem(DISMISSED_KEY, JSON.stringify([...next])); } catch { /* 存不下时只在这个页面里记住 */ }
  };
  return { found, failed, prompting: keys.some(key => !dismissed.has(key)), dismiss, reload };
}
