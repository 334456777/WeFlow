import { act, cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { Job } from '../api/jobs';
import { runJob, useJobs, type JobsState } from './useJobs';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  sessionStorage.clear();
  opened.length = 0;
});

const opened: FakeEventSource[] = [];

class FakeEventSource {
  onerror: ((event: Event) => void) | null = null;
  closed = false;
  private listeners = new Map<string, ((event: MessageEvent) => void)[]>();
  constructor(readonly url: string) { opened.push(this); }
  addEventListener(type: string, listener: (event: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]);
  }
  close() { this.closed = true; }
  emit(type: string, data: unknown) {
    for (const listener of this.listeners.get(type) ?? []) listener(new MessageEvent(type, { data: JSON.stringify(data) }));
  }
}

/** 打开着的事件流的路径。 */
const open = () => opened.filter(s => !s.closed).map(s => s.url.split('?')[0]);

// 作业的 ID 与其他测试文件的不同：这个标签页给作业起的名称保存在模块里，所有测试共用
const job = (id: string, status: Job['status'], more: Partial<Job> = {}): Job =>
  ({ id: 'useJobs-' + id, status, command: ['weflow', '--json', '--progress', 'export', 'messages'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null, ...more });

interface Server {
  /** `GET /jobs` 回答的作业，从旧到新。 */
  jobs(): Job[];
  /** `GET /jobs/<id>` 回答的作业的结果。 */
  results?: Record<string, Job['result']>;
  /** 以 `Prefer: respond-async` 启动的作业。 */
  start?(): Job;
  /** 为 true 的请求等到 `release` 才回答。 */
  hold?(url: string): boolean;
}

/** 模拟服务端；返回收到的请求，以及让等着的请求回答的 `release`。 */
function serve(server: Server) {
  const asked: string[] = [];
  const held: (() => void)[] = [];
  vi.stubGlobal('EventSource', FakeEventSource);
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    asked.push(method + ' ' + url);
    const found = server.jobs().find(j => url === '/jobs/' + j.id);
    const data = method === 'POST' ? server.start?.() : url === '/jobs' ? server.jobs() : found && { ...found, result: server.results?.[found.id] ?? null };
    if (server.hold?.(url)) await new Promise<void>(resolve => held.push(resolve));
    return new Response(JSON.stringify({ success: true, data }), { status: method === 'POST' ? 202 : 200, headers: { 'Content-Type': 'application/json' } });
  }));
  return { asked, release: () => held.splice(0).forEach(resolve => resolve()) };
}

let shown: JobsState;

function Jobs({ scope = 0 }: { scope?: number }) {
  shown = useJobs(true, scope);
  return null;
}

const find = (id: string) => shown.jobs.find(j => j.id === 'useJobs-' + id);
/** 列表里作业的 ID，去掉前面的 `useJobs-`。 */
const ids = () => shown.jobs.map(j => j.id.slice('useJobs-'.length));

describe('useJobs', () => {
  it('follows the jobs running at once on one stream, by their ids, and reads the list again when one ends (#1351)', async () => {
    let jobs = [job('a', 'running'), job('b', 'running')];
    const { asked } = serve({ jobs: () => jobs });
    render(<Jobs />);
    await act(async () => {});
    expect(open()).toEqual(['/jobs/events']);
    const [stream] = opened;
    act(() => {
      stream.emit('progress', { id: 'useJobs-b', progress: { type: 'progress', current: 2, total: 4 } });
      stream.emit('progress', { id: 'useJobs-a', progress: { type: 'progress', current: 1, total: 3 } });
    });
    expect([find('a')?.progress?.current, find('b')?.progress?.current]).toEqual([1, 2]);

    // 一个作业结束：立即重读列表，另一个仍在运行，事件流不变
    jobs = [job('a', 'succeeded'), job('b', 'running')];
    const reads = () => asked.filter(request => request === 'GET /jobs').length;
    const before = reads();
    await act(async () => { stream.emit('finished', jobs[0]); });
    expect(reads()).toBe(before + 1);
    expect([find('a')?.status, find('b')?.status]).toEqual(['succeeded', 'running']);
    expect(open()).toEqual(['/jobs/events']);
    // 列表先读到了它结束，迟到的进度不让它回到运行中
    act(() => { stream.emit('progress', { id: 'useJobs-a', progress: { type: 'progress', current: 3, total: 3 } }); });
    expect(find('a')?.status).toBe('succeeded');

    // 没有作业在运行时关闭事件流
    jobs = [job('a', 'succeeded'), job('b', 'succeeded')];
    await act(async () => { stream.emit('finished', jobs[1]); });
    expect(open()).toEqual([]);
    expect(opened).toHaveLength(1);
  });

  it('lets the stream go while the page lets go of its connections, and opens it again once back (#799)', async () => {
    serve({ jobs: () => [job('c', 'running')] });
    render(<Jobs />);
    await act(async () => {});
    expect(open()).toEqual(['/jobs/events']);
    act(() => { window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true })); });
    expect(open()).toEqual([]);
    await act(async () => { window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true })); });
    expect(open()).toEqual(['/jobs/events']);
    expect(opened).toHaveLength(2);
  });

  it('shows a job this tab started as ended together with its result, so a failure says why at once', async () => {
    let jobs: Job[] = [];
    let holding = false;
    const server = serve({
      jobs: () => jobs,
      start: () => { jobs = [job('d', 'running')]; return jobs[0]; },
      results: { 'useJobs-d': { success: false, error: { code: 'runtime_error', message: '磁盘空间不足' } } },
      hold: url => holding && url === '/jobs/useJobs-d',
    });
    render(<Jobs />);
    await act(async () => {});
    await act(async () => { await runJob('导出 林沐 · HTML', 'POST', 'export/messages', {}); });
    expect(open()).toEqual(['/jobs/events']);

    // 结果还没读到时仍显示运行中
    jobs = [job('d', 'failed', { httpStatus: 500 })];
    holding = true;
    await act(async () => { opened[0].emit('finished', jobs[0]); });
    expect(find('d')?.status).toBe('running');
    await act(async () => { server.release(); });
    expect([find('d')?.status, find('d')?.result?.error?.message]).toEqual(['failed', '磁盘空间不足']);
    expect(open()).toEqual([]);
  });

  it('reads the list again when the server or account changes mid-read, and drops the late answer (#1503)', async () => {
    // 上一个服务端只有已结束的作业：不会定期重读，它的列表混进来就一直显示
    let jobs = [job('e', 'succeeded')];
    let holding = true;
    const server = serve({ jobs: () => jobs, hold: url => holding && url === '/jobs' });
    const { rerender } = render(<Jobs scope={0} />);
    await act(async () => {});
    jobs = [job('f', 'succeeded')];
    holding = false;
    rerender(<Jobs scope={1} />);
    await act(async () => {});
    expect(server.asked.filter(request => request === 'GET /jobs')).toHaveLength(2);
    expect(ids()).toEqual(['f']);
    await act(async () => { server.release(); });
    expect(ids()).toEqual(['f']);
  });

  it('drops the result it was reading for the last server or account (#1503)', async () => {
    // 失败的作业要读出结果，与结束的状态一起换上：结果还没读到时换了服务端
    let jobs = [job('g', 'failed')];
    let holding = true;
    const server = serve({
      jobs: () => jobs,
      results: { 'useJobs-g': { success: false, error: { code: 'runtime_error', message: '磁盘空间不足' } } },
      hold: url => holding && url === '/jobs/useJobs-g',
    });
    const { rerender } = render(<Jobs scope={0} />);
    await act(async () => {});
    expect(server.asked).toContain('GET /jobs/useJobs-g');
    jobs = [job('h', 'succeeded')];
    holding = false;
    rerender(<Jobs scope={1} />);
    await act(async () => {});
    expect(ids()).toEqual(['h']);
    await act(async () => { server.release(); });
    expect(ids()).toEqual(['h']);
  });

  it('closes the event stream of the last server or account, so its late events cannot reach the new list (#1503)', async () => {
    let jobs = [job('i', 'running')];
    serve({ jobs: () => jobs });
    const { rerender } = render(<Jobs scope={0} />);
    await act(async () => {});
    expect(open()).toEqual(['/jobs/events']);
    jobs = [job('j', 'running')];
    rerender(<Jobs scope={1} />);
    await act(async () => {});
    // 关闭后的 EventSource 不派发事件，上一个服务端迟到的进度和结束改不了新的列表
    expect(opened[0].closed).toBe(true);
    expect(open()).toEqual(['/jobs/events']);
    expect(ids()).toEqual(['j']);
  });
});
