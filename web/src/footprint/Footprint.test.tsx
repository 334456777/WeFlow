import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { presetRanges, rangeOf, timeline, type Footprint } from '../api/footprint';
import type { Contact } from '../api/contacts';
import { setLang } from '../i18n';
import { FootprintAi, FootprintExport, FootprintPage, FootprintRanges, FootprintView, mentionText } from './Footprint';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const t = (d: number, h: number, m = 0) => new Date(2026, 9, d, h, m).getTime() / 1000;
const DATA: Footprint = {
  summary: { private_inbound_people: 4, private_replied_people: 3, private_outbound_people: 5, private_reply_rate: 0.75, mention_count: 2, mention_group_count: 1 },
  private_sessions: [{
    session_id: 'wxid_a', incoming_count: 3, outgoing_count: 2, replied: true, first_incoming_ts: t(20, 9), first_reply_ts: t(20, 9, 5),
    latest_ts: t(20, 9, 30), anchor_local_id: 11,
  }],
  private_segments: [
    { session_id: 'wxid_a', segment_index: 1, start_ts: t(20, 9), end_ts: t(20, 9, 30), duration_sec: 1800, incoming_count: 3, outgoing_count: 2, message_count: 5, replied: true, first_incoming_ts: t(20, 9), first_reply_ts: t(20, 9, 5), anchor_local_id: 11 },
    { session_id: 'wxid_b', segment_index: 1, start_ts: t(19, 22), end_ts: t(19, 22), duration_sec: 0, incoming_count: 1, outgoing_count: 0, message_count: 1, replied: false, first_incoming_ts: t(19, 22), first_reply_ts: 0, anchor_local_id: 7 },
  ],
  mentions: [{ session_id: 'room@chatroom', local_id: 99, create_time: t(20, 8), sender_username: 'wxid_c', message_content: 'wxid_c:\n@我 周六几点集合？', source: '' }],
  mention_groups: [{ session_id: 'room@chatroom', count: 2, latest_ts: t(20, 8) }],
  diagnostics: { scanned_dbs: 2, elapsed_ms: 5, private_session_count: 2, group_session_count: 1 },
};
const CONTACTS: Record<string, Contact> = {
  wxid_a: { username: 'wxid_a', displayName: '林沐', type: 'friend' },
  wxid_b: { username: 'wxid_b', displayName: '陈屿', type: 'friend' },
  wxid_c: { username: 'wxid_c', displayName: '阿杰', type: 'friend' },
  'room@chatroom': { username: 'room@chatroom', displayName: '周末徒步群', type: 'group' },
};
const names = (u: string) => CONTACTS[u];

describe('my footprint', () => {
  it('offers today, yesterday, this week and last week, weeks from Monday', () => {
    expect(presetRanges(new Date(2026, 9, 21, 15))).toEqual([
      { preset: 'today', label: '今天', from: '2026-10-21', to: '2026-10-21' },
      { preset: 'yesterday', label: '昨天', from: '2026-10-20', to: '2026-10-20' },
      { preset: 'thisWeek', label: '本周', from: '2026-10-19', to: '2026-10-21' },
      { preset: 'lastWeek', label: '上周', from: '2026-10-12', to: '2026-10-18' },
    ]);
    // 周日是它所在一周的最后一天
    expect(presetRanges(new Date(2026, 9, 25, 15))[2]).toEqual({ preset: 'thisWeek', label: '本周', from: '2026-10-19', to: '2026-10-25' });
    expect(rangeOf({ preset: 'lastWeek' }, new Date(2026, 9, 21, 15))).toEqual({ label: '上周', from: '2026-10-12', to: '2026-10-18' });
    expect(rangeOf({ from: '2026-10-01', to: '2026-10-03' })).toEqual({ label: '2026-10-01 至 2026-10-03', from: '2026-10-01', to: '2026-10-03' });
    expect(rangeOf({ from: '2026-10-01', to: '2026-10-01' }).label).toBe('2026-10-01');
  });

  it('names a preset in the page\'s language, and keeps it picked when the language changes', async () => {
    const onChoice = vi.fn();
    const { rerender } = render(<FootprintRanges choice={{ preset: 'today' }} onChoice={onChoice} />);
    expect(screen.getByRole('button', { name: '今天' }).getAttribute('aria-pressed')).toBe('true');
    await setLang('en');
    try {
      rerender(<FootprintRanges choice={{ preset: 'today' }} onChoice={onChoice} />);
      expect(screen.getByRole('button', { name: 'Today' }).getAttribute('aria-pressed')).toBe('true');
      expect(screen.getByRole('button', { name: 'Custom' }).getAttribute('aria-pressed')).toBe('false');
      expect(screen.queryAllByRole('button', { name: /footprint/i })).toEqual([]);
      expect(rangeOf({ preset: 'thisWeek' }).label).toBe('This week');
      fireEvent.click(screen.getByRole('button', { name: 'Yesterday' }));
      expect(onChoice).toHaveBeenLastCalledWith({ preset: 'yesterday' });
    } finally {
      await setLang('zh');
    }
  });

  it('reads today again once the day has turned', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => { urls.push(url); return json({ success: true, data: url.startsWith('/api/chat/contacts') ? [] : DATA }); }));
    vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 9, 21, 23, 59) });
    try {
      const props = { choice: { preset: 'today' } as const, onChoice: () => {}, keyword: '', onKeyword: () => {}, onOpen: () => {}, onData: () => {} };
      const { rerender } = render(<FootprintPage {...props} />);
      await act(async () => {});
      expect(urls.at(-1)).toBe('/api/insight/footprint?start=2026-10-21&end=2026-10-21');
      vi.setSystemTime(new Date(2026, 9, 22, 0, 1));
      rerender(<FootprintPage {...props} />);
      await act(async () => {});
      expect(urls.at(-1)).toBe('/api/insight/footprint?start=2026-10-22&end=2026-10-22');
      expect(screen.getByRole('button', { name: '今天' }).getAttribute('aria-pressed')).toBe('true');
    } finally {
      vi.useRealTimers();
    }
  });

  it('puts the chats and the mentions in the order they happened, and takes the sender line off a group message', () => {
    expect(timeline(DATA).map(e => e.at)).toEqual([t(19, 22), t(20, 8), t(20, 9)]);
    expect(mentionText('wxid_c:\n@我 周六几点集合？')).toBe('@我 周六几点集合？');
    expect(mentionText('@我 没有前缀')).toBe('@我 没有前缀');
  });

  it('shows the numbers and the timeline by day, narrows it, and opens a message', () => {
    const onOpen = vi.fn();
    const onKeyword = vi.fn();
    const { rerender } = render(<FootprintView data={DATA} keyword="" onKeyword={onKeyword} names={names} onOpen={onOpen} />);
    expect(screen.getByLabelText('总览').textContent).toContain('我回复了3 人 · 75%');
    expect(screen.getByLabelText('@我的群').querySelector('ul')?.textContent).toBe('周末徒步群2');
    const items = Array.from(document.querySelectorAll('.footprint-timeline > li'), li => li.textContent);
    expect(items).toHaveLength(5);
    expect(items[1]).toContain('陈屿');
    expect(items[1]).toContain('没有回复');
    expect(items[3]).toContain('阿杰：@我 周六几点集合？');
    expect(items[4]).toContain('收到 3 · 发出 2 · 30 分钟 · 已回复');
    fireEvent.click(screen.getByRole('button', { name: '打开周末徒步群里的这条消息' }));
    expect(onOpen).toHaveBeenCalledWith('room@chatroom', 99, t(20, 8));
    fireEvent.change(screen.getByRole('searchbox', { name: '筛选时间线' }), { target: { value: '集合' } });
    expect(onKeyword).toHaveBeenCalledWith('集合');
    rerender(<FootprintView data={DATA} keyword="集合" onKeyword={onKeyword} names={names} onOpen={onOpen} />);
    expect(document.querySelectorAll('.footprint-event')).toHaveLength(1);
    rerender(<FootprintView data={DATA} keyword="没有的人" onKeyword={onKeyword} names={names} onOpen={onOpen} />);
    expect(screen.getByText('没有符合的联络。')).toBeTruthy();
  });

  it('reads the range picked, and a range of its own from the calendar', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => { urls.push(url); return json({ success: true, data: url.startsWith('/api/chat/contacts') ? [] : DATA }); }));
    const onChoice = vi.fn();
    const onData = vi.fn();
    const { rerender } = render(<FootprintPage choice={{ from: '2026-10-19', to: '2026-10-21' }} onChoice={onChoice} keyword="" onKeyword={() => {}} onOpen={() => {}} onData={onData} />);
    await act(async () => {});
    expect(urls).toContain('/api/insight/footprint?start=2026-10-19&end=2026-10-21');
    expect(onData).toHaveBeenLastCalledWith(DATA);
    expect(screen.getByRole('button', { name: '自定义' }).getAttribute('aria-pressed')).toBe('true');
    rerender(<FootprintPage choice={{ preset: 'yesterday' }} onChoice={onChoice} keyword="" onKeyword={() => {}} onOpen={() => {}} onData={onData} />);
    await act(async () => {});
    const yesterday = rangeOf({ preset: 'yesterday' });
    fireEvent.click(screen.getByRole('button', { name: '自定义' }));
    expect(onChoice).toHaveBeenCalledWith({ from: yesterday.from, to: yesterday.to });
  });

  it('asks the AI with names and counts only, and offers to turn the summary on when it is off', async () => {
    const bodies: { url: string; body: unknown }[] = [];
    let off = true;
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith('/api/chat/contacts')) return json({ success: true, data: Object.values(CONTACTS) });
      bodies.push({ url, body: JSON.parse(String(init?.body)) });
      if (url.startsWith('/config/set')) { off = false; return json({ success: true, data: {} }); }
      return off
        ? json({ success: false, error: { code: 'runtime_error', message: '请先在设置中开启「AI 足迹总结」' } }, 500)
        : json({ success: true, data: { success: true, insight: '这周和林沐聊得最多。' } });
    }));
    render(<FootprintAi range={{ label: '本周', from: '2026-10-19', to: '2026-10-21' }} data={DATA} aiReady />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '总结「本周」' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('请先在设置中开启「AI 足迹总结」');
    fireEvent.click(screen.getByRole('button', { name: '开启 AI 足迹总结' }));
    await act(async () => {});
    expect(bodies[1]).toEqual({ url: '/config/set', body: { key: 'ai_footprint_enabled', value: 'true' } });
    fireEvent.click(screen.getByRole('button', { name: '总结「本周」' }));
    await act(async () => {});
    const sent = JSON.parse((bodies[2].body as Record<string, string>)['payload-json']);
    expect(sent.range_label).toBe('本周');
    expect(sent.private_segments[0]).toEqual({ session_id: 'wxid_a', display_name: '林沐', incoming_count: 3, outgoing_count: 2, message_count: 5, replied: true });
    expect(sent.mention_groups).toEqual([{ session_id: 'room@chatroom', display_name: '周末徒步群', count: 2 }]);
    expect(JSON.stringify(sent)).not.toContain('集合');
    expect(screen.getByLabelText('AI 足迹总结').textContent).toBe('本周这周和林沐聊得最多。');
  });

  it('says the AI gave no summary, in the words of the page or of the server, and that turning it on failed', async () => {
    const answers = [
      json({ success: true, data: { message: '' } }),
      json({ success: true, data: { message: '模型回答 SKIP，这段时间没有可总结的' } }),
      json({ success: false, error: { code: 'runtime_error', message: 'AI 足迹总结未开启' } }, 400),
      json({ success: false, error: { code: 'config_error', message: '配置文件被占用' } }, 500),
    ];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => (url.startsWith('/api/chat/contacts') ? json({ success: true, data: [] }) : answers.shift()!)));
    render(<FootprintAi range={{ label: '本周', from: '2026-10-19', to: '2026-10-21' }} data={DATA} aiReady />);
    await act(async () => {});
    const ask = async () => { fireEvent.click(screen.getByRole('button', { name: '总结「本周」' })); await act(async () => {}); };
    // 回答里没有总结：页面自己的说法
    await ask();
    expect(screen.getByRole('alert').textContent).toBe('AI 没有给出总结。');
    expect(screen.queryByLabelText('AI 足迹总结')).toBeNull();
    await ask();
    expect(screen.getByRole('alert').textContent).toBe('模型回答 SKIP，这段时间没有可总结的');
    expect(screen.queryByRole('button', { name: '开启 AI 足迹总结' })).toBeNull();
    // 没有开启：给出开启的按钮，开启失败时说为什么
    await ask();
    fireEvent.click(screen.getByRole('button', { name: '开启 AI 足迹总结' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('配置文件被占用');
  });

  it('says where in the settings to fill in the API key while there is none', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: [] })));
    render(<FootprintAi range={{ label: '本周', from: '2026-10-19', to: '2026-10-21' }} data={DATA} aiReady={false} />);
    await act(async () => {});
    expect(screen.getByText('还没有填写 AI 的 API Key，先到「设置 → AI 见解」里填写。')).toBeTruthy();
  });

  it('exports the range as JSON, kept by the server', async () => {
    const calls: { url: string; body: unknown }[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      calls.push({ url, body: JSON.parse(String(init?.body)) });
      return json({ success: true, data: { id: 'j1', status: 'queued', command: ['weflow'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null } }, 202);
    }));
    render(<FootprintExport range={{ label: '上周', from: '2026-10-12', to: '2026-10-18' }} />);
    fireEvent.click(screen.getByRole('button', { name: '导出「上周」为 JSON' }));
    await act(async () => {});
    expect(calls).toEqual([{ url: '/export/footprint?return=file', body: { format: 'json', start: '2026-10-12', end: '2026-10-18' } }]);
  });

  it('exports the timeline as CSV or Excel once chosen', async () => {
    const formats: unknown[] = [];
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init?: RequestInit) => {
      formats.push(JSON.parse(String(init?.body)).format);
      return json({ success: true, data: { id: 'j1', status: 'queued', command: ['weflow'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null } }, 202);
    }));
    render(<FootprintExport range={{ label: '上周', from: '2026-10-12', to: '2026-10-18' }} />);
    const group = screen.getByRole('group', { name: '导出格式' });
    expect(screen.getByRole('button', { name: 'JSON' }).getAttribute('aria-pressed')).toBe('true');
    for (const [label, format] of [['CSV', 'csv'], ['Excel', 'excel']]) {
      fireEvent.click(within(group).getByRole('button', { name: label }));
      expect(screen.getByText('时间线：每段私聊、每条 @我 的消息各占一行。')).toBeTruthy();
      fireEvent.click(screen.getByRole('button', { name: `导出「上周」为 ${label}` }));
      await act(async () => {});
      expect(formats.at(-1)).toBe(format);
    }
  });
});
