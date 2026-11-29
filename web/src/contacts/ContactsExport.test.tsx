// 通讯录的导出卡片（#205、#708）：选格式和种类、HTML 附带头像，以及导出没有开始时的提示。
import { useState } from 'react';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { ContactsExport, DEFAULT_CONTACTS_EXPORT } from './ContactCards';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

function Card({ ready = true }: { ready?: boolean }) {
  const [options, setOptions] = useState(DEFAULT_CONTACTS_EXPORT);
  return <ContactsExport options={options} onChange={setOptions} ready={ready} />;
}

describe('the contacts export card (#205)', () => {
  it('says why the export did not begin, and begins it when tried again', async () => {
    const answers = [
      json({ success: false, error: { code: 'busy', message: '同时运行的任务太多了，等一个结束再试。' } }, 429),
      json({ success: true, data: { id: 'c1', status: 'queued', command: ['weflow', 'export', 'contacts'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null } }, 202),
    ];
    const bodies: unknown[] = [];
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init?: RequestInit) => { bodies.push(JSON.parse(String(init?.body))); return answers.shift()!; }));
    render(<Card />);
    fireEvent.click(screen.getByRole('button', { name: '导出通讯录' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('同时运行的任务太多了，等一个结束再试。');
    // 换了选项后，提示不再说的是现在的选项
    fireEvent.click(within(screen.getByRole('group', { name: '导出格式' })).getByRole('button', { name: 'HTML' }));
    expect(screen.queryByRole('alert')).toBeNull();
    fireEvent.click(within(screen.getByRole('group', { name: '附带的媒体' })).getByRole('button', { name: '头像' }));
    expect(screen.getByText('本机没有的头像会联网下载，联系人多时要等一会儿')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '导出通讯录' }));
    await act(async () => {});
    expect(screen.getByRole('status').textContent).toBe('已加入任务中心。');
    expect(bodies).toEqual([{ format: 'excel', parsed: true }, { format: 'html', parsed: true, media: ['avatar'], zip: true }]);
  });

  it('waits for the contacts, and for at least one kind', () => {
    vi.stubGlobal('fetch', vi.fn());
    const { rerender } = render(<Card ready={false} />);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '导出通讯录' }).disabled).toBe(true);
    rerender(<Card />);
    const kinds = within(screen.getByRole('group', { name: '导出哪些联系人' }));
    for (const kind of ['好友', '群聊', '公众号', '曾经的好友']) fireEvent.click(kinds.getByRole('button', { name: kind }));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '至少选一类' }).disabled).toBe(true);
    expect(fetch).not.toHaveBeenCalled();
  });
});
