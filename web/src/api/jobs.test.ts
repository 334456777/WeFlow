import { describe, expect, it } from '#test';
import { describeCommand, jobDetail, jobLosses, type Job } from './jobs';

const job = (status: Job['status'], more: Partial<Job> = {}): Job =>
  ({ id: 'j', status, command: ['weflow', '--json', '--progress', 'export', 'messages', '--format', 'html', 'wxid_a'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null, ...more });

describe('task centre', () => {
  it('names a job by its command, and by the conversation it exports when known', () => {
    expect(describeCommand(job('queued').command)).toBe('导出聊天记录');
    expect(describeCommand(job('queued').command, new Map([['wxid_a', '林沐']]))).toBe('导出聊天记录 · 林沐');
    expect(describeCommand(['weflow', '--json', 'backup', 'create'])).toBe('备份数据库');
    expect(describeCommand(['weflow', '--json', 'cache', 'clear'])).toBe('cache clear');
  });

  it('says how far a job is, why it failed, or what it wrote', () => {
    expect(jobDetail(job('running', { progress: { message: '正在导出消息', current: 5, total: 10, percent: 50 } }))).toBe('正在导出消息 · 5 / 10 · 50%');
    expect(jobDetail(job('running'))).toBe('正在运行');
    const lanes = (...done: boolean[]) => ({ formats: done.map((d, i) => ({ name: 'f' + i, done: d })), message: '正在写出各个格式', current: 1, total: 2, percent: 50 });
    expect(jobDetail(job('running', { progress: lanes(true, false) }))).toBe('正在写出各个格式 · 1 / 2 · 50%');
    expect(jobDetail(job('running', { progress: lanes(true, true) }))).toBe('正在打包');
    expect(jobDetail(job('failed', { result: { success: false, error: { message: 'no such session' } } }))).toBe('no such session');
    expect(jobDetail(job('failed', { httpStatus: 500 }))).toBe('命令没有完成（HTTP 500）');
    expect(jobDetail(job('succeeded', { file: { name: 'a.html', size: 3350170 } }))).toBe('a.html · 3.2 MB');
  });

  it('says what an export could not write in full (#1534)', () => {
    const losses = (data: Record<string, unknown>) => jobLosses(job('succeeded', { result: { success: true, data } }));
    expect(losses({ count: 9, unparsed: 2, truncated: 1, media: { requested: 5, exported: 2, missing: 3 } }))
      .toBe('2 条的内容没有读出来 · 1 处文字截断 · 3 个媒体文件缺失');
    // 几种格式一起导出：每种格式各有计数，不相加
    expect(losses({ out: 'a.zip', files: [{ unparsed: 2, leftOut: 4 }, { unparsed: 2, truncated: 1 }], media: { missing: 1 } }))
      .toBe('2 条的内容没有读出来 · 1 处文字截断 · 4 条引用回复没有写出 · 1 个媒体文件缺失');
    // 朋友圈和媒体的导出
    expect(losses({ postCount: 3, unparsed: 1, mediaMissing: 2 })).toBe('1 条的内容没有读出来 · 2 个媒体文件缺失');
    expect(losses({ found: 3, missing: 2, files: [{ fileName: 'a.jpg' }] })).toBe('2 个媒体文件缺失');
    expect(losses({ count: 9, unparsed: 0, truncated: 0, media: { missing: 0 } })).toBe('');
    expect(losses({})).toBe('');
    expect(jobLosses(job('succeeded'))).toBe('');
    expect(jobLosses(job('running', { result: { success: true, data: { unparsed: 1 } } }))).toBe('');
  });
});
