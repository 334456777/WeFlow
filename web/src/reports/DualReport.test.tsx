import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { messageText, type DualMessage, type DualReport } from '../api/reports';
import { DualReportView, FriendPicker } from './DualReport';
import { ReportsPage } from './ReportsPage';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const at = (y: number, m: number, d: number, h = 9) => new Date(y, m - 1, d, h, 30).getTime();
const message = (content: string, isSentByMe: boolean, createTime: number, localType = 1): DualMessage =>
  ({ content, isSentByMe, createTime, createTimeStr: '', localType });
const REPORT: DualReport = {
  year: 2025, selfName: '我自己', friendUsername: 'wxid_a', friendName: '林沐',
  firstChat: message('你好', false, at(2019, 5, 5)),
  firstChatMessages: [message('你好', false, at(2019, 5, 5)), message('<msg><img md5="x"/></msg>', true, at(2019, 5, 5, 10), 3)],
  yearFirstChat: { ...message('新年好', true, at(2025, 1, 1, 0)), friendName: '林沐', firstThreeMessages: [message('新年好', true, at(2025, 1, 1, 0))] },
  stats: { totalMessages: 3200, totalWords: 41000, imageCount: 120, voiceCount: 30, emojiCount: 410 },
  topPhrases: [{ phrase: '哈哈', count: 90 }], myExclusivePhrases: [{ phrase: '好嘞', count: 20 }], friendExclusivePhrases: [],
  heatmap: Array.from({ length: 7 }, (_, w) => Array.from({ length: 24 }, (_, h) => (w === 2 && h === 22 ? 50 : 1))),
  initiative: { initiated: 30, received: 10 },
  response: { avg: 95, fastest: 3, slowest: 7200, count: 400 },
  monthly: { '2025-01': 300, '2025-03': 200 },
  streak: { days: 12, startDate: '2025-02-01', endDate: '2025-02-12' },
};

describe('dual report', () => {
  it('names what a message is when it is not text, an app message by the kind the server gives (#1263)', () => {
    const app = (localType: number, appMsgKind?: string) => ({ ...message('<msg/>', true, 0, localType), appMsgKind });
    expect(messageText(message('hi', true, 0))).toBe('hi');
    expect(messageText(message('<msg/>', true, 0, 47))).toBe('[表情]');
    expect(messageText(message('<msg/>', true, 0, 10000))).toBe('[系统消息]');
    expect(messageText(app(244813135921, 'quote'))).toBe('[引用回复]');
    expect(messageText(app(5 * 2 ** 32 + 49, 'link'))).toBe('[链接]');
    expect(messageText(app(6 * 2 ** 32 + 49, 'file'))).toBe('[文件]');
    // 转账不论用哪种消息类型保存都是转账；拍一拍即使种类是 `card` 也不当作卡片
    expect(messageText(app(49, 'transfer'))).toBe('[转账]');
    expect(messageText(app(2000 * 2 ** 32 + 49, 'transfer'))).toBe('[转账]');
    expect(messageText(app(62 * 2 ** 32 + 49, 'card'))).toBe('[系统消息]');
    // 聊天窗口当作文字显示的种类没有自己的标签
    expect(messageText(app(49, 'announcement'))).toBe('[消息]');
    expect(messageText(app(49))).toBe('[消息]');
  });

  it('tells the two of us: how it began, the year, the moments and the words', () => {
    render(<DualReportView report={REPORT} />);
    expect(screen.getByRole('article').getAttribute('aria-label')).toBe('我自己和林沐的 2025 年双人报告');
    expect(screen.getByLabelText('总览').textContent).toContain('2025 年，你和林沐聊了3,200条消息，写下 41,000 个字');
    const first = screen.getByLabelText('最早的几条消息').querySelectorAll('li');
    expect(Array.from(first, li => li.className)).toEqual(['', 'mine']);
    expect(first[1].textContent).toMatch(/^我自己 · 2019\/5\/5.*\[图片\]$/);
    expect(screen.getByLabelText('2025 年最早的几条消息').textContent).toContain('新年好');
    const moments = screen.getByLabelText('值得记住的').textContent!;
    expect(moments).toContain('由你开场75%');
    expect(moments).toContain('最快 3 秒，最慢 2 小时，共 400 次回复。');
    expect(screen.getByRole('img', { name: '最常聊天的是周三 22 点，50 条' })).toBeTruthy();
    expect(Array.from(screen.getByLabelText('每个月').querySelectorAll('.chart-ticks span'), s => s.textContent)).toEqual(['1月', '', '']);
    expect(screen.getByLabelText('只有你常说').textContent).toBe('好嘞20');
    expect(screen.queryByLabelText('只有 TA 常说')).toBeNull();
  });

  it('picks a friend from those talked to most, then everyone else, read once it is opened', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      urls.push(url);
      return json({ success: true, data: url.startsWith('/api/analytics/rankings')
        ? [{ username: 'wxid_b', displayName: '陈屿', messageCount: 9, sentCount: 4, receivedCount: 5, lastMessageTime: 0 }]
        : [{ username: 'wxid_a', displayName: '林沐', wechatId: 'linmu' }, { username: 'wxid_b', displayName: '陈屿' }] });
    }));
    const onSelect = vi.fn();
    const { rerender } = render(<FriendPicker selected={null} onSelect={onSelect} />);
    expect(urls).toEqual([]);
    // 选择器只有一行：选好友之前是「选择一位好友」，之后是好友的名字
    expect(screen.getByRole('button', { name: /选择一位好友/ }).textContent).toBe('选择一位好友');
    fireEvent.click(screen.getByRole('button', { name: /选择一位好友/ }));
    await act(async () => {});
    expect(urls).toEqual(['/api/analytics/rankings?limit=20', '/api/analytics/exclude-candidates']);
    expect(screen.getAllByRole('option').map(o => o.textContent)).toEqual(['陈陈屿', '林林沐']);
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索好友' }), { target: { value: 'LINMU' } });
    fireEvent.click(screen.getByRole('option'));
    expect(onSelect).toHaveBeenCalledWith({ username: 'wxid_a', displayName: '林沐', wechatId: 'linmu' });
    rerender(<FriendPicker selected={{ username: 'wxid_a', displayName: '林沐' }} onSelect={onSelect} />);
    expect(screen.getByRole('button', { name: '林沐' }).textContent).toBe('林林沐');
  });

  it('lists fifty people, says how many more a search finds, and says why the people could not be read', async () => {
    const everyone = Array.from({ length: 63 }, (_, i) => ({ username: 'wxid_' + i, displayName: '好友 ' + i, wechatId: 'friend' + i }));
    let failing = true;
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      if (!url.startsWith('/api/analytics/rankings')) return json({ success: true, data: everyone });
      if (failing) { failing = false; return json({ success: false, error: { code: 'runtime_error', message: '统计缓存损坏' } }, 500); }
      return json({ success: true, data: [] });
    }));
    render(<FriendPicker selected={null} onSelect={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: /选择一位好友/ }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('统计缓存损坏');
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    await act(async () => {});
    expect(screen.getAllByRole('option')).toHaveLength(50);
    expect(screen.getByText('还有 13 位，搜索名字或微信号找到 TA。')).toBeTruthy();
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索好友' }), { target: { value: 'friend6' } });
    expect(screen.getAllByRole('option').map(o => o.textContent)).toEqual(['好好友 6', '好好友 60', '好好友 61', '好好友 62']);
    expect(screen.queryByText(/还有 \d+ 位/)).toBeNull();
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索好友' }), { target: { value: '没有这个人' } });
    expect(screen.getByText('没有找到。')).toBeTruthy();
  });

  it('reads the dual report of the year with the friend picked', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      urls.push((init?.method ?? 'GET') + ' ' + url + (init?.body ? ' ' + init.body : ''));
      return json({ success: true, data: url.startsWith('/api/report/annual/years') ? { years: [2025] } : REPORT });
    }));
    const shown: (string | null)[] = [];
    const page = (friend: { username: string; displayName: string } | null) =>
      <ReportsPage mode="dual" year={null} onYear={() => {}} friend={friend} onFriend={() => {}} onShown={key => shown.push(key)} />;
    const { rerender } = render(page(null));
    await act(async () => {});
    expect(screen.getByText('选一位好友，生成你们两个人的报告。')).toBeTruthy();
    // 没有选好友就没有可以保存的报告（#1077）
    expect(shown.every(key => key === null)).toBe(true);
    rerender(page({ username: 'wxid_a', displayName: '林沐' }));
    await act(async () => {});
    expect(urls).toEqual(['GET /api/report/annual/years', 'POST /report/dual/generate {"friend":"wxid_a","year":2025}']);
    expect(screen.getByRole('article').getAttribute('aria-label')).toBe('我自己和林沐的 2025 年双人报告');
    expect(shown.at(-1)).toBe('dual:wxid_a:2025');
  });
});
