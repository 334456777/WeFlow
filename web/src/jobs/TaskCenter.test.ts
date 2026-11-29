import { describe, expect, it } from '#test';
import type { Job } from '../api/jobs';
import { jobsSummary } from './TaskCenter';

const job = (status: Job['status'], more: Partial<Job> = {}): Job =>
  ({ id: 'j', status, command: ['weflow', '--json', '--progress', 'export', 'messages', '--format', 'html', 'wxid_a'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null, ...more });

describe('task centre', () => {
  it('sums up what runs and waits', () => {
    expect(jobsSummary({ jobs: [job('running'), job('queued'), job('queued')], labels: {} })).toBe('1 个运行中 · 2 个排队');
    expect(jobsSummary({ jobs: [job('succeeded')], labels: {} })).toBe('1 个任务');
    expect(jobsSummary({ jobs: [], labels: {} })).toBe('没有任务');
  });
});
