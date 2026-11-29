// 页面打开后才读取、离开再回来时保留的一次读取：聊天分析的私聊统计和群聊列表、通讯录的联系人列表。
import { useCallback, useEffect, useRef, useState } from 'react';
import { ApiError } from './api/client';

/** 读取的状态：还没读、正在读、已读到（读到的各项与 `status` 并列），或者失败的原因。 */
export type PageRead<T extends object> =
  | { status: 'idle' }
  | { status: 'loading' }
  | ({ status: 'ready' } & T)
  | { status: 'error'; message: string };

/**
 * `enabled` 时用 `read` 读取，换了服务端或账号（`scope`）或者调用返回的函数后重读；同一作用域里离开页面
 * （`enabled` 变为 false）再回来时保留已读到的结果。读完之前就离开了页面：取消这次读取，下次打开时重新读取。
 * `read` 的第二个参数表示这次读取是调用返回的函数引起的。失败的原因取服务端的说明，没有时为 `failed`。
 */
export function usePageRead<T extends object>(enabled: boolean, scope: number, read: (signal: AbortSignal, again: boolean) => Promise<T>,
  failed: string): [PageRead<T>, () => void] {
  const [state, setState] = useState<PageRead<T>>({ status: 'idle' });
  const [round, setRound] = useState(0);
  const again = useRef(false);
  const reload = useCallback(() => { again.current = true; setRound(n => n + 1); }, []);
  const latest = useRef({ read, failed });
  latest.current = { read, failed };
  // 已经开始的那次读取的作用域和轮次
  const started = useRef<string | null>(null);
  useEffect(() => {
    const key = scope + ':' + round;
    if (!enabled || started.current === key) return;
    started.current = key;
    const controller = new AbortController();
    const { signal } = controller;
    let done = false;
    setState({ status: 'loading' });
    const fresh = again.current;
    again.current = false;
    latest.current.read(signal, fresh).then(value => {
      if (signal.aborted) return;
      done = true;
      setState({ status: 'ready', ...value });
    }, problem => {
      if (signal.aborted) return;
      done = true;
      started.current = null;
      setState({ status: 'error', message: problem instanceof ApiError && problem.message ? problem.message : latest.current.failed });
    });
    return () => {
      if (done) return;
      controller.abort();
      if (started.current === key) started.current = null;
    };
  }, [enabled, scope, round]);
  return [state, reload];
}
