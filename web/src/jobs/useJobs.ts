// `weflow serve` 的作业（#211），所有页面共用：`GET /jobs` 的列表、从事件流读到的正在运行的作业的进度，
// 以及这个标签页启动各个作业时给的名称。有作业在运行时只开一个事件流 `GET /jobs/events`（#1351），
// 它带来所有作业的进度，按作业的 ID 合并；作业结束时它发来 `finished`，据此立刻重读列表。
// 不给每个作业各开一个事件流：浏览器对一个服务端的连接数有限（见 presence.ts），而 `--max-tasks` 可以设得很大。
// 有作业在排队时反复重读列表，从中看到排队的作业开始运行。
// 页面放开长连接时（#799，见 presence.ts）既不跟踪也不重读；重新可见后重读列表，重新跟踪正在运行的作业。
import { useEffect, useSyncExternalStore } from 'react';
import { ApiError, apiReason, sampling, type Params } from '../api/client';
import { dropJob, getJob, isFinished, jobsEventsUrl, listJobs, startJob, type Job, type JobProgressEvent } from '../api/jobs';
import { onPresence, present } from '../api/presence';
import { t } from '../i18n';

/** 有作业在排队或运行时，重读列表的间隔。 */
const POLL_MS = 2000;
/** 示例服务端的作业（#896）不发事件，它们的列表在页面里就能读到，所以重读得更频繁。 */
const SAMPLE_POLL_MS = 400;
/** 启动作业后多久重读列表，以便看到它离开队列。 */
const START_MS = 300;
const LABELS_KEY = 'weflow.jobs';

/** 服务端的作业，即任务中心显示的内容。 */
export interface JobsState {
  /** 最新的在前。 */
  jobs: Job[];
  /** 这个标签页启动作业时给它起的名称，如 `导出 林沐 · HTML`。 */
  labels: Record<string, string>;
  error?: string;
}

let state: JobsState = { jobs: [], labels: readLabels() };
const listeners = new Set<() => void>();
let users = 0;
let timer: ReturnType<typeof setTimeout> | undefined;
let stream: EventSource | null = null;
let reading: Promise<void> | null = null;
/** 读取列表期间又要求重读：读到的列表可能早于这次要求，读完后再读一次。 */
let again = false;
/**
 * `useJobs` 从空列表开始的次数，换了服务端或账号时加一。读取记下开始时的次数，
 * 读完时次数变了，读到的就属于上一个服务端或账号，不写进列表（#1503）。
 */
let resets = 0;

function readLabels(): Record<string, string> {
  try { return JSON.parse(sessionStorage.getItem(LABELS_KEY) ?? '{}') as Record<string, string>; } catch { return {}; }
}

function set(next: Partial<JobsState>) {
  state = { ...state, ...next };
  if (next.labels) { try { sessionStorage.setItem(LABELS_KEY, JSON.stringify(next.labels)); } catch { /* 写不进去时，刷新页面后名称就没有了 */ } }
  for (const listener of [...listeners]) listener();
}

/** 回答是不是作业：其他种类的服务端可能回答任何内容。 */
const isJob = (value: unknown): value is Job =>
  typeof value === 'object' && value !== null && typeof (value as Job).id === 'string' && Array.isArray((value as Job).command);

/** 把 `job` 放进列表，替换它的旧副本并保留已经知道的结果；没有旧副本时加在最前面。 */
function merge(job: Job) {
  if (!isJob(job)) return;
  const old = state.jobs.find(j => j.id === job.id);
  const merged = { ...old, ...job, result: job.result ?? old?.result };
  set({ jobs: old ? state.jobs.map(j => (j.id === job.id ? merged : j)) : [merged, ...state.jobs] });
}

/** 已经结束、还要另外读出结果的作业：这个标签页启动的，以及失败的（显示原因）。列表和 `finished` 事件里都没有结果。 */
const wantsResult = (job: Job) => isFinished(job.status) && !job.result && (Boolean(state.labels[job.id]) || job.status === 'failed');

/**
 * 重读列表，然后跟踪正在运行的作业，还有作业没结束时继续定期重读；同时调用时共用同一次读取，
 * 换了服务端或账号以后另起一次。
 */
export function refreshJobs(): Promise<void> {
  if (reading) return reading;
  const begun = resets;
  reading = (async () => {
    let read: Partial<JobsState>;
    try {
      const listed = await listJobs();
      const known = new Map(state.jobs.map(j => [j.id, j]));
      // 要结果的作业先读出结果，与结束的状态一起换上：看到作业结束的地方（如配置向导）当即就要说明结果
      const jobs = await Promise.all((Array.isArray(listed) ? listed : []).filter(isJob).map(listedJob => {
        const job = { ...listedJob, result: known.get(listedJob.id)?.result };
        return wantsResult(job) ? getJob(job.id).then(found => (isJob(found) ? found : job), () => job) : job;
      }));
      read = { jobs: jobs.reverse(), error: undefined };
    } catch (problem) {
      read = { error: apiReason(problem, t('读取任务列表失败')) };
    }
    // 读取期间换了服务端或账号：读到的作业或错误属于上一个服务端或账号，新的列表由另起的读取填上
    if (begun !== resets) return;
    reading = null;
    set(read);
    if (again) {
      again = false;
      void refreshJobs();
    } else follow();
  })();
  return reading;
}

/** 重读列表；正在读时，读完后再读一次。 */
function reread() {
  if (reading) again = true;
  else void refreshJobs();
}

/**
 * 跟踪正在运行的作业；`soon` 表示刚启动了作业，很快就重读列表。没有页面在用、页面放开了长连接、没有作业在运行，
 * 或者作业来自示例服务端（#896，不发事件）时，关闭事件流。
 */
function follow(soon = false) {
  clearTimeout(timer);
  if (!users || !present()) { closeStream(); return; }
  const sample = sampling();
  if (sample || !state.jobs.some(j => j.status === 'running')) closeStream();
  else if (!stream && typeof EventSource !== 'undefined') openStream();
  if (state.jobs.some(j => !isFinished(j.status))) timer = setTimeout(() => { void refreshJobs(); }, soon ? START_MS : sample ? SAMPLE_POLL_MS : POLL_MS);
}

function openStream() {
  const source = new EventSource(jobsEventsUrl());
  stream = source;
  // 连上时先收到每个运行中的作业此刻的进度，之后是各个作业的新进度
  source.addEventListener('progress', event => {
    try {
      const { id, progress } = JSON.parse((event as MessageEvent).data) as JobProgressEvent;
      const job = state.jobs.find(j => j.id === id);
      // 列表可能比事件流先读到作业结束：结束了的作业不会回到运行中
      if (job && !isFinished(job.status)) merge({ ...job, status: 'running', progress });
    } catch { /* 不是 JSON */ }
  });
  source.addEventListener('finished', event => {
    try {
      const job = JSON.parse((event as MessageEvent).data) as Job;
      // 要结果的作业由重读连同结果一起换上
      if (!wantsResult(job)) merge(job);
    } catch { /* 不是 JSON */ }
    reread();
  });
  // 事件流出错时关闭它：每隔几秒重读的列表仍会告诉作业的进度和结束，重读后再打开
  source.onerror = () => { if (stream === source) closeStream(); };
}

function closeStream() {
  stream?.close();
  stream = null;
}

/** 以名称 `label` 把 `method path` 作为作业启动；`file` 为 true 时，作业成功后可以下载它写出的文件。 */
export async function runJob(label: string, method: 'POST' | 'GET', path: string, params: Params, file = true): Promise<Job> {
  const job = await startJob(method, path, params, file);
  set({ labels: { ...state.labels, [job.id]: label } });
  merge(job);
  follow(true);
  return job;
}

/** 取消没有结束的作业，或者让服务端忘掉已经结束的作业。 */
export async function removeJob(id: string): Promise<void> {
  const job = state.jobs.find(j => j.id === id);
  try {
    const ended = await dropJob(id);
    if (job && isFinished(job.status)) {
      const { [id]: _, ...labels } = state.labels;
      set({ jobs: state.jobs.filter(j => j.id !== id), labels });
    } else merge(ended);
  } catch (problem) {
    // 服务端已经忘掉了这个作业
    if (problem instanceof ApiError && problem.status === 404) set({ jobs: state.jobs.filter(j => j.id !== id) });
    else throw problem;
  }
  void refreshJobs();
}

const subscribe = (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; };
const snapshot = () => state;

/** `enabled` 期间读取的作业；换了服务端或账号（`scope`）时从空列表开始。 */
export function useJobs(enabled: boolean, scope: number): JobsState {
  useEffect(() => {
    if (!enabled) return;
    users += 1;
    // 从空列表开始：之前开始的读取可能读的是上一个服务端或账号，`refreshJobs` 不沿用它，它读到的也不写进列表
    resets += 1;
    reading = null;
    set({ jobs: [], error: undefined });
    const off = onPresence(here => { if (here) void refreshJobs(); else follow(); });
    void refreshJobs();
    return () => { off(); users -= 1; follow(); };
  }, [enabled, scope]);
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}

/** 列表里 ID 为 `id` 的作业；没有时为 undefined。 */
export const findJob = (jobs: JobsState, id: string | null | undefined) => (id ? jobs.jobs.find(j => j.id === id) : undefined);
