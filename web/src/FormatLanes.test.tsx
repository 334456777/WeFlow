// 同时写出几种格式的导出作业在任务中心里的进度（#628）。
import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it } from '#test';
import type { Job, JobProgress } from './api/jobs';
import { TaskCenter } from './jobs/TaskCenter';

afterEach(() => { cleanup(); });

const NAMES = new Map([['wxid_lin', '林沐']]);

/** 导出和林沐的聊天记录的作业，写出 `formats` 这几种格式。 */
const exporting = (formats: string[], status: Job['status'], progress: JobProgress | null): Job => ({
  id: 'j-' + formats.join('-'), status, createdAt: 1_792_400_000_000, startedAt: 1_792_400_001_000, finishedAt: null, exitCode: null, httpStatus: null,
  command: ['weflow', '--json', '--progress', 'export', 'messages', '--session-id', 'wxid_lin', ...formats.flatMap(f => ['--format', f])],
  progress, file: null,
});

const lanes = () => screen.queryByRole('list', { name: '各个格式的进度' });

describe('the lanes of an export writing several formats at once (#628)', () => {
  it('shows a lane for each format, the ones written solid, in place of the one bar', () => {
    const job = exporting(['html', 'txt', 'chatlab-jsonl'], 'running', {
      stage: 'export messages', message: '正在导出', current: 120, total: 300, percent: 40,
      formats: [{ name: 'html', done: true }, { name: 'txt', done: false }, { name: 'chatlab-jsonl', done: false }],
    });
    render(<TaskCenter jobs={{ jobs: [job], labels: {} }} names={NAMES} />);
    const list = lanes()!;
    expect(within(list).getAllByRole('listitem').map(lane => [lane.textContent, lane.className])).toEqual([
      ['HTML', 'done'], ['TXT', ''], ['ChatLab JSONL', ''],
    ]);
    expect(list.querySelectorAll('.format-lane-bar')).toHaveLength(3);
    // 各条进度条代替整个作业的那一条
    expect(screen.queryByRole('progressbar')).toBeNull();
  });

  it('names a format this page does not know as the server does', () => {
    const job = exporting(['html', 'markdown'], 'running', {
      stage: 'export messages', message: '正在导出', percent: 10, formats: [{ name: 'html', done: false }, { name: 'markdown', done: false }],
    });
    render(<TaskCenter jobs={{ jobs: [job], labels: {} }} names={NAMES} />);
    expect(within(lanes()!).getAllByRole('listitem').map(lane => lane.textContent)).toEqual(['HTML', 'markdown']);
  });

  it('shows the one bar for an export of one format, and no lanes once the export has ended', () => {
    const one = exporting(['html'], 'running', { stage: 'export messages', message: '正在导出', percent: 40 });
    const { rerender } = render(<TaskCenter jobs={{ jobs: [one], labels: {} }} names={NAMES} />);
    expect(lanes()).toBeNull();
    expect(screen.getByRole('progressbar').getAttribute('aria-valuenow')).toBe('40');

    const done = { ...exporting(['html', 'txt'], 'succeeded', null), finishedAt: 1_792_400_009_000, exitCode: 0, file: { name: 'export.zip', size: 2048 } };
    rerender(<TaskCenter jobs={{ jobs: [done], labels: {} }} names={NAMES} />);
    expect(lanes()).toBeNull();
    expect(screen.getByRole('link', { name: '下载文件' }).getAttribute('download')).toBe('export.zip');
  });

  it('says under a finished export what it could not write in full (#1534)', () => {
    const whole = { ...exporting(['html'], 'succeeded', null), file: { name: 'a.html', size: 2048 }, result: { success: true, data: { count: 3, unparsed: 0 } } };
    const { rerender } = render(<TaskCenter jobs={{ jobs: [whole], labels: {} }} names={NAMES} />);
    expect(screen.queryByText(/没有读出来/)).toBeNull();
    rerender(<TaskCenter jobs={{ jobs: [{ ...whole, result: { success: true, data: { count: 3, unparsed: 2 } } }], labels: {} }} names={NAMES} />);
    expect(screen.getByText('2 条的内容没有读出来')).toBeTruthy();
  });
});
