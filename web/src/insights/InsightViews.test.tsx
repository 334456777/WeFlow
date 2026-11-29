import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { InsightPage } from '../api/insights';
import { InsightClear, InsightContacts, InsightList, InsightsSummary, InsightTrigger } from './InsightViews';
import type { InsightsState } from './useInsights';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const PAGE: InsightPage = {
  records: [
    { id: 'r2', createdAt: Date.now() - 60_000, sessionId: 'wxid_a', displayName: '林沐', triggerReason: 'silence', insight: '好久没和林沐聊了，问问她的旅行？', read: false },
    { id: 'r1', createdAt: Date.now() - 86_400_000 * 3, sessionId: 'wxid_b', displayName: '陈屿', triggerReason: 'activity', insight: '陈屿最近常提到跑步。', read: true },
  ],
  total: 2, todayCount: 1, unreadCount: 1,
  contacts: [{ sessionId: 'wxid_a', displayName: '林沐', count: 1 }, { sessionId: 'wxid_b', displayName: '陈屿', count: 1 }],
};
const READY: InsightsState = { status: 'ready', page: PAGE, more: false, loadingMore: false };

describe('insights', () => {
  it('lists everyone with insights, all first, and searches on Enter', () => {
    const onSelect = vi.fn();
    const onKeyword = vi.fn();
    render(<InsightContacts state={READY} selected={null} onSelect={onSelect} keyword="" onKeyword={onKeyword} onRetry={() => {}} />);
    expect(Array.from(document.querySelectorAll('.conversation-name'), n => n.textContent)).toEqual(['全部见解', '林沐', '陈屿']);
    fireEvent.click(screen.getByRole('button', { name: '只看林沐，1 条' }));
    expect(onSelect).toHaveBeenCalledWith('wxid_a');
    const field = screen.getByRole('searchbox', { name: '搜索见解' });
    fireEvent.change(field, { target: { value: ' 旅行 ' } });
    expect(onKeyword).not.toHaveBeenCalled();
    fireEvent.submit(field.closest('form')!);
    expect(onKeyword).toHaveBeenCalledWith('旅行');
  });

  it('shows each insight, marks an unread one read when it is opened, and reads how it was written when asked', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { success: true, record: { log: {
      endpoint: '', model: 'm1', maxTokens: 0, triggerReason: 'silence', contextCount: 12, systemPrompt: '', userPrompt: '最近的聊天…', rawOutput: '好久没…', durationMs: 2300,
    } } } })));
    const onRead = vi.fn();
    const onChat = vi.fn();
    render(<InsightList state={READY} narrowed={false} canChat={s => s === 'wxid_a'} onRead={onRead} onChat={onChat} onMore={() => {}} />);
    const cards = screen.getAllByRole('article');
    expect(cards.map(c => c.getAttribute('aria-label'))).toEqual(['林沐的见解', '陈屿的见解']);
    expect(cards[0].textContent).toContain('久未联系');
    expect(cards[0].querySelector('[aria-label="未读"]')).toBeTruthy();
    fireEvent.click(cards[0]);
    expect(onRead).toHaveBeenCalledWith('r2');
    fireEvent.click(cards[1]);
    expect(onRead).toHaveBeenCalledTimes(1);
    const chat = (card: HTMLElement) => Array.from(card.querySelectorAll('button')).find(b => b.textContent === '查看聊天')!;
    expect(chat(cards[1]).disabled).toBe(true);
    fireEvent.click(chat(cards[0]));
    expect(onChat).toHaveBeenCalledWith('wxid_a');

    fireEvent.click(cards[0].querySelector('[aria-expanded]')!);
    await act(async () => {});
    expect(cards[0].querySelector('.insight-log')?.textContent).toContain('m1');
    expect(cards[0].querySelector('.insight-log')?.textContent).toContain('2.3 秒');
    expect(screen.getByText('共 2 条')).toBeTruthy();
  });

  it('says how insights are written while there are none, but not when a search finds none', () => {
    const empty: InsightsState = { status: 'ready', page: { ...PAGE, records: [], total: 0, todayCount: 0, unreadCount: 0, contacts: [] }, more: false, loadingMore: false };
    const list = (narrowed: boolean) => <InsightList state={empty} narrowed={narrowed} canChat={() => true} onRead={() => {}} onChat={() => {}} onMore={() => {}} />;
    const said = () => Array.from(document.querySelectorAll('.pane-message p'), p => p.textContent);
    const { rerender } = render(list(false));
    expect(said()).toEqual(['还没有 AI 见解。', '开启 AI 见解后，weflow serve --insight 会在聊天活跃或久未联系时写下见解。']);
    rerender(list(true));
    expect(said()).toEqual(['没有符合条件的见解。']);
  });

  it('counts the insights, and says whether the insight engine writes them by itself', () => {
    const onSettings = vi.fn();
    const note = () => document.querySelector('.card-note')?.textContent;
    const toSettings = () => screen.queryByRole('button', { name: '前往 AI 见解' });
    const { rerender } = render(<InsightsSummary state={READY} engine enabled aiReady onSettings={onSettings} />);
    expect(Array.from(document.querySelectorAll('.info-grid dd'), dd => dd.textContent)).toEqual(['2 条', '1 条', '1 条']);
    expect(note()).toBe('weflow serve 正在运行灵感引擎，会自动写下新的见解。');
    expect(toSettings()).toBeNull();
    // 读不到开关时只按引擎是否运行来说
    rerender(<InsightsSummary state={READY} engine enabled={undefined} aiReady onSettings={onSettings} />);
    expect(note()).toBe('weflow serve 正在运行灵感引擎，会自动写下新的见解。');
    rerender(<InsightsSummary state={READY} engine={false} enabled aiReady={false} onSettings={onSettings} />);
    expect(note()).toBe('灵感引擎没有运行：用 weflow serve --insight 启动后，才会自动写见解。 还没有配置 AI 的 API Key，在设置里填写。');
  });

  it('says no insight is written while 开启 AI 见解 is off, even with the engine running, and leads to the setting', () => {
    const onSettings = vi.fn();
    const note = () => document.querySelector('.card-note')?.textContent;
    const { rerender } = render(<InsightsSummary state={READY} engine enabled={false} aiReady onSettings={onSettings} />);
    expect(note()).toBe('weflow serve 正在运行灵感引擎，但「开启 AI 见解」关着，不会写见解。 在「设置 → AI 见解」里打开「开启 AI 见解」。');
    fireEvent.click(screen.getByRole('button', { name: '前往 AI 见解' }));
    expect(onSettings).toHaveBeenCalledTimes(1);
    rerender(<InsightsSummary state={READY} engine={false} enabled={false} aiReady onSettings={onSettings} />);
    expect(note()).toBe('灵感引擎没有运行：用 weflow serve --insight 启动后，才会自动写见解。 在「设置 → AI 见解」里打开「开启 AI 见解」。');
  });

  it('writes an insight for the conversation chosen, and says why when it cannot', async () => {
    const calls: unknown[] = [];
    let fail = false;
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init?: RequestInit) => {
      calls.push(JSON.parse(String(init?.body)));
      return fail
        ? json({ success: false, error: { code: 'runtime_error', message: '请先填写 API 地址和 Key' } }, 500)
        : json({ success: true, data: { success: true, record: { ...PAGE.records[0], id: 'r3' } } });
    }));
    const onDone = vi.fn();
    render(<InsightTrigger session="wxid_a" name="林沐" onDone={onDone} />);
    fireEvent.click(screen.getByRole('button', { name: '生成见解' }));
    await act(async () => {});
    expect(calls).toEqual([{ 'session-id': 'wxid_a' }]);
    expect(screen.getByText('已为「林沐」写下一条见解。')).toBeTruthy();
    expect(onDone).toHaveBeenCalled();
    fail = true;
    fireEvent.click(screen.getByRole('button', { name: '生成见解' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('请先填写 API 地址和 Key');
  });

  it('says, instead of asking the server, that an empty session list allows no insight (#1078)', async () => {
    let list: string[] = [];
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      urls.push(url);
      if (url.startsWith('/api/config/get')) return json({ success: true, data: url.includes('filter_list') ? list : null });
      return json({ success: false, error: { code: 'runtime_error', message: '未找到任何可触发的私聊会话\n请检查黑白名单模式与选择列表。' } }, 500);
    }));
    const onSettings = vi.fn();
    render(<InsightTrigger session={null} name={null} onDone={() => {}} onSettings={onSettings} />);
    await act(async () => {});
    expect(screen.getByRole('status').textContent).toContain('会话名单是空的');
    fireEvent.click(screen.getByRole('button', { name: '前往 AI 见解' }));
    expect(onSettings).toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: '生成见解' }));
    await act(async () => {});
    expect(urls.some(u => u.startsWith('/insight/trigger'))).toBe(false);

    // 这期间在设置里选了会话：下一次尝试时重读名单、请求服务端，服务端给的原因保留换行
    list = ['wxid_a'];
    fireEvent.click(screen.getByRole('button', { name: '生成见解' }));
    await act(async () => {});
    expect(urls.filter(u => u.startsWith('/insight/trigger'))).toHaveLength(1);
    expect(screen.queryByRole('status')).toBeNull();
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toBe('未找到任何可触发的私聊会话\n请检查黑白名单模式与选择列表。');
    expect(alert.classList.contains('insight-trigger-note')).toBe(true);
  });

  it('says whom it writes the insight for: the conversation chosen, or the first one allowed, and what it takes', async () => {
    vi.stubGlobal('fetch', vi.fn(async (url: string) => json({ success: true, data: url.includes('filter_list') ? ['wxid_a'] : null })));
    const { rerender } = render(<InsightTrigger session="wxid_a" name="林沐" onDone={() => {}} />);
    const lead = () => document.querySelector('.card-note')?.textContent;
    expect(lead()).toBe('为「林沐」立即生成一条见解，要等模型回答，可能需要几十秒。');
    // 名字还没读到时用会话 ID
    rerender(<InsightTrigger session="wxid_b" name={null} onDone={() => {}} />);
    expect(lead()).toBe('为「wxid_b」立即生成一条见解，要等模型回答，可能需要几十秒。');
    rerender(<InsightTrigger session={null} name={null} onDone={() => {}} />);
    await act(async () => {});
    expect(lead()).toBe('为第一个可以写见解的私聊立即生成一条见解，要等模型回答，可能需要几十秒。');
    // 名单里有会话：不提示名单是空的
    expect(screen.queryByRole('status')).toBeNull();
  });

  it('shows the button busy while the model answers, and the message of an answer without a record', async () => {
    let answer = () => {};
    vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>(resolve => { answer = () => resolve(json({ success: true, data: { message: '模型回答 SKIP，没有可说的' } })); })));
    const onDone = vi.fn();
    render(<InsightTrigger session="wxid_a" name="林沐" onDone={onDone} />);
    fireEvent.click(screen.getByRole('button', { name: '生成见解' }));
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '正在生成' }).disabled).toBe(true);
    await act(async () => { answer(); });
    expect(screen.getByText('模型回答 SKIP，没有可说的')).toBeTruthy();
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it('clears the insights of a conversation only after asking', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => { urls.push(url); return json({ success: true, data: { success: true, removed: 1 } }); }));
    const onDone = vi.fn();
    render(<InsightClear session="wxid_a" name="林沐" count={1} onDone={onDone} />);
    fireEvent.click(screen.getByRole('button', { name: '删除「林沐」的 1 条见解' }));
    expect(urls).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: '确认删除' }));
    await act(async () => {});
    expect(urls).toEqual(['/insight/clear?session=wxid_a&yes=true']);
    expect(onDone).toHaveBeenCalled();
    expect(screen.getByText('已删除 1 条。')).toBeTruthy();
  });
});
