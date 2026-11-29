// 导出页里已选会话的导出（#211、#342）：格式和媒体的芯片、每个会话一个作业，以及中途没能加入时的提示。
import { useState } from 'react';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ChatSession } from '../api/chat';
import { BatchExport, DEFAULT_BATCH, SessionsExport, type BatchOptions } from './ExportCards';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const session = (username: string, displayName: string) =>
  ({ username, displayName, summary: '', unreadCount: 0, sortTimestamp: 1, lastTimestamp: 1, lastMsgType: 1 }) as ChatSession;
const PICKED = [session('wxid_lin', '林沐'), session('team@chatroom', 'WeFlow 开发群'), session('wxid_zhou', '周舟')];
const job = (id: string) => ({ id, status: 'queued', command: ['weflow', 'export', 'messages'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null });

/** 服务端依次回答每个导出：`answers` 里给 `ok` 的加入，给文字的以这个原因拒绝。 */
function serve(answers: ('ok' | string)[]) {
  const started: { url: string; body: Record<string, unknown> }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
    const answer = answers.shift() ?? 'ok';
    if (answer !== 'ok') return json({ success: false, error: { code: 'busy', message: answer } }, 429);
    started.push({ url, body });
    return json({ success: true, data: job('j' + started.length) }, 202);
  }));
  return started;
}

/** 导出卡片，选项保存在卡片外面，就像导出页那样。 */
function Card({ picked = PICKED, initial = DEFAULT_BATCH }: { picked?: ChatSession[]; initial?: BatchOptions }) {
  const [options, setOptions] = useState(initial);
  return <BatchExport picked={picked} options={options} onChange={setOptions} />;
}

const chips = (group: string) => within(screen.getByRole('group', { name: group })).getAllByRole('button').map(chip => [chip.textContent, chip.getAttribute('aria-pressed')]);

describe('the export of the conversations picked (#211)', () => {
  it('picks formats and media with the chips, and exports each conversation as a job with them', async () => {
    const started = serve(['ok', 'ok', 'ok']);
    render(<Card />);
    expect(chips('导出格式（可多选）').filter(([, on]) => on === 'true')).toEqual([['HTML', 'true']]);
    fireEvent.click(screen.getByRole('button', { name: 'JSON' }));
    // 写出相同扩展名的两种只能选一种
    fireEvent.click(screen.getByRole('button', { name: 'Arkme JSON' }));
    fireEvent.click(screen.getByRole('button', { name: 'Excel' }));
    expect(chips('导出格式（可多选）').filter(([, on]) => on === 'true').map(([name]) => name)).toEqual(['HTML', 'Excel', 'Arkme JSON']);
    // 选了 Excel 才有精简列
    fireEvent.click(screen.getByRole('checkbox', { name: 'Excel 精简列' }));
    fireEvent.click(within(screen.getByRole('group', { name: '附带的媒体（可多选）' })).getByRole('button', { name: '文件' }));
    fireEvent.click(within(screen.getByRole('group', { name: '附带的媒体（可多选）' })).getByRole('button', { name: '图片' }));
    expect(chips('附带的媒体（可多选）')).toEqual([['图片', 'true'], ['语音', 'false'], ['视频', 'false'], ['表情', 'false'], ['文件', 'true'], ['头像', 'false']]);
    fireEvent.click(screen.getByRole('button', { name: '备注' }));

    fireEvent.click(screen.getByRole('button', { name: '导出 3 个会话' }));
    await act(async () => {});
    expect(started.map(s => [s.url, s.body['session-id']])).toEqual([
      ['/export/messages?return=file', 'wxid_lin'], ['/export/messages?return=file', 'team@chatroom'], ['/export/messages?return=file', 'wxid_zhou'],
    ]);
    expect(started[0].body).toEqual({
      'session-id': 'wxid_lin', format: ['html', 'excel', 'arkme-json'], 'display-name': 'remark', media: ['image', 'file'], 'excel-compact': true, zip: true,
    });
    expect(screen.getByRole('status').textContent).toBe('已加入 3 个导出任务，在任务中心查看进度和下载文件。');
  });

  it('says how many were added when the server turns one away, and that none began when it turns away the first', async () => {
    const started = serve(['ok', '同时运行的任务太多了，等一个结束再试。']);
    render(<Card />);
    fireEvent.click(screen.getByRole('button', { name: '导出 3 个会话' }));
    await act(async () => {});
    // 后面的不再尝试
    expect(started).toHaveLength(1);
    expect(screen.getByRole('alert').textContent).toBe('已加入 1 个，其余没有开始：同时运行的任务太多了，等一个结束再试。');
    // 改了选项，提示就不再说的是现在的选项
    fireEvent.click(screen.getByRole('button', { name: 'TXT' }));
    expect(screen.queryByRole('alert')).toBeNull();

    cleanup();
    serve(['weflow serve 正在重启']);
    render(<Card />);
    fireEvent.click(screen.getByRole('button', { name: '导出 3 个会话' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('导出没有开始：weflow serve 正在重启');
  });

  it('asks for a format, and for conversations, before it can export', () => {
    serve([]);
    render(<Card />);
    // 最后一种格式也能取消，之后等着选格式（#353）
    fireEvent.click(screen.getByRole('button', { name: 'HTML' }));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '选择导出格式' }).disabled).toBe(true);
    cleanup();
    render(<Card picked={[]} />);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '先在左侧选择会话' }).disabled).toBe(true);
  });
});

describe('the export of the list of conversations (#211)', () => {
  it('exports the ones picked, or all of them, and says why it did not begin', async () => {
    const started = serve(['ok', 'ok', '导出目录不能写入']);
    const { rerender } = render(<SessionsExport picked={PICKED.slice(0, 2)} />);
    expect(screen.getByText('把已选的 2 个会话的列表导出为 JSON。')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '导出会话列表' }));
    await act(async () => {});
    expect(started.at(-1)).toEqual({ url: '/export/sessions?return=file', body: { session: ['wxid_lin', 'team@chatroom'] } });
    expect(screen.getByRole('status').textContent).toBe('已加入任务中心。');
    rerender(<SessionsExport picked={[]} />);
    expect(screen.getByText('把全部会话的列表导出为 JSON。')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '导出会话列表' }));
    await act(async () => {});
    expect(started.at(-1)).toEqual({ url: '/export/sessions?return=file', body: {} });
    fireEvent.click(screen.getByRole('button', { name: '导出会话列表' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('导出目录不能写入');
  });
});
