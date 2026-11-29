import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { getBizAccounts } from '../api/biz';
import { emitLive, LIVE_READ_MS } from '../api/live';
import { BizPushes } from './BizPushes';
import { sessionRows, withOfficials } from './sessions';
import { useBizAccounts } from './useBizAccounts';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.useRealTimers(); });

const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { 'Content-Type': 'application/json' } });
const session = { username: 'gh_news', displayName: '每日新闻', summary: '', unreadCount: 0, sortTimestamp: 0, lastTimestamp: 0, lastMsgType: 49 };
const push = (n: number, extra: object = {}) => ({
  localId: n, createTime: 1_760_000_000 - n * 3600, text: '', title: '标题 ' + n, description: '摘要 ' + n, url: 'https://mp.example/' + n, cover: '',
  contentList: [], ...extra,
});

describe('BizPushes (#203)', () => {
  it('shows pushes as article cards, newest first, and pages on', async () => {
    const calls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      calls.push(url);
      const offset = Number(new URL(url, 'http://x').searchParams.get('offset'));
      const pushes = offset === 0
        ? [push(0, { contentList: [
          { title: '标题 0', url: 'https://mp.example/0', cover: '', summary: '' },
          { title: '第二篇', url: 'https://mp.example/0b', cover: '', summary: '' },
        ] }), ...Array.from({ length: 19 }, (_, i) => push(i + 1))]
        : [push(20)];
      return json({ success: true, data: { username: 'gh_news', messages: pushes } });
    }));
    render(<BizPushes session={session} />);
    await screen.findByRole('heading', { name: '每日新闻' });
    expect(calls[0]).toContain('/api/biz/messages?username=gh_news&limit=20&offset=0');
    const cards = document.querySelectorAll('.biz-push');
    expect(cards).toHaveLength(20);
    // 头条链接到它的文章；这次推送的另一篇文章在下面占一行，头条不重复显示
    expect(screen.getByRole('link', { name: '标题 0' }).getAttribute('href')).toBe('https://mp.example/0');
    expect(screen.getByRole('link', { name: '第二篇' }).getAttribute('target')).toBe('_blank');
    expect(cards[0].querySelectorAll('.biz-item')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    await waitFor(() => expect(document.querySelectorAll('.biz-push')).toHaveLength(21));
    expect(calls[1]).toContain('offset=20');
    expect(screen.queryByRole('button', { name: '加载更早的推送' })).toBeNull();
  });

  it('says why there is nothing, and reads again on a live push', async () => {
    vi.useFakeTimers();
    let pushes: object[] = [];
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { messages: pushes } })));
    render(<BizPushes session={session} />);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    expect(screen.getByText(/本机没有这个公众号的推送/)).toBeTruthy();
    pushes = [push(1)];
    act(() => emitLive({ type: 'message.new', sessionId: 'gh_news' }));
    await act(async () => { await vi.advanceTimersByTimeAsync(LIVE_READ_MS); });
    expect(screen.getByRole('link', { name: '标题 1' })).toBeTruthy();
  });

  /** 模拟推送为 `state.pushes`（`push(n)`，最新的在前）的公众号；偏移量为 `state.hold` 的一页在取消前不回答。 */
  function serveFeed(state: { pushes: number[]; hold?: number }) {
    const calls: { offset: number; signal?: AbortSignal }[] = [];
    vi.stubGlobal('fetch', vi.fn((url: string, init: RequestInit = {}) => {
      const offset = Number(new URL(url, 'http://x').searchParams.get('offset'));
      const signal = init.signal ?? undefined;
      calls.push({ offset, signal });
      if (offset === state.hold) return new Promise((_resolve, reject) => signal?.addEventListener('abort', () => reject(signal.reason), { once: true }));
      return Promise.resolve(json({ success: true, data: { username: 'gh_news', messages: state.pushes.slice(offset, offset + 20).map(n => push(n)) } }));
    }));
    return calls;
  }
  const titles = () => Array.from(document.querySelectorAll('.biz-lead-title'), title => title.textContent);
  const settle = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

  it('reads the newest again once for a burst of live pushes, keeping the older ones shown (#201)', async () => {
    vi.useFakeTimers();
    const state = { pushes: Array.from({ length: 45 }, (_, i) => i + 1) };
    const calls = serveFeed(state);
    render(<BizPushes session={session} />);
    await settle();
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    await settle();
    expect(titles()).toHaveLength(40);

    state.pushes = [0, ...state.pushes];
    act(() => { for (let i = 0; i < 3; i++) emitLive({ type: 'message.new', sessionId: 'gh_news' }); });
    emitLive({ type: 'message.new', sessionId: 'gh_other' });
    await settle(LIVE_READ_MS - 1);
    expect(calls).toHaveLength(2);
    // 重读期间列表保持显示，不出现骨架屏
    expect(titles()).toHaveLength(40);
    await settle(1);
    expect(calls.map(c => c.offset)).toEqual([0, 20, 0]);
    expect(titles()).toHaveLength(41);
    expect(titles()[0]).toBe('标题 0');
    expect(new Set(titles()).size).toBe(41);

    // 下一页从列表的末尾接着读
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    await settle();
    expect(calls[3].offset).toBe(41);
    expect(titles()).toHaveLength(46);
    expect(titles().at(-1)).toBe('标题 45');
  });

  it('lets an older page on its way go when the newest is read again', async () => {
    vi.useFakeTimers();
    const state = { pushes: Array.from({ length: 45 }, (_, i) => i + 1), hold: 20 };
    const calls = serveFeed(state);
    render(<BizPushes session={session} />);
    await settle();
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    await settle();
    expect(screen.getByRole('button', { name: /正在加载/ })).toBeTruthy();

    state.pushes = [0, ...state.pushes];
    act(() => emitLive({ type: 'message.new', sessionId: 'gh_news' }));
    await settle(LIVE_READ_MS);
    expect(calls[1].signal?.aborted).toBe(true);
    // 新推送加在已显示的 20 条上面
    expect(titles()).toHaveLength(21);
    expect(titles()[0]).toBe('标题 0');
    expect(titles().at(-1)).toBe('标题 20');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '加载更早的推送' }).disabled).toBe(false);
  });

  it('shows a plain text push as its text, without an article card or a link (#1326)', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { messages: [
      push(1, { text: '降温了，出门记得加一件外套。', title: '', description: '', url: '', cover: '' }),
      push(2),
    ] } })));
    render(<BizPushes session={session} />);
    expect(await screen.findByText('降温了，出门记得加一件外套。')).toBeTruthy();
    const cards = document.querySelectorAll('.biz-push');
    // 纯文字推送只显示原文：没有文章卡片（不出现「无标题」），也没有链接
    expect(cards[0].querySelector('.biz-text')?.textContent).toBe('降温了，出门记得加一件外套。');
    expect(cards[0].querySelector('.biz-lead, a')).toBeNull();
    expect(screen.queryByText('无标题')).toBeNull();
    // 同一页的图文推送仍是文章卡片
    expect(cards[1].querySelector('.biz-text')).toBeNull();
    expect(screen.getByRole('link', { name: '标题 2' }).getAttribute('href')).toBe('https://mp.example/2');
  });

  it('shows an article whose address is not a web page without a link (#818)', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { messages: [push(1, { url: 'javascript:alert(1)' })] } })));
    render(<BizPushes session={session} />);
    expect(await screen.findByText('标题 1')).toBeTruthy();
    expect(screen.queryByRole('link')).toBeNull();
  });

  it('says why the pushes could not be read, and reads them when asked again', async () => {
    const answers = [
      new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message: '公众号消息库被微信占用' } }), { status: 500 }),
      json({ success: true, data: { messages: [push(1)] } }),
    ];
    vi.stubGlobal('fetch', vi.fn(async () => answers.shift()!));
    render(<BizPushes session={session} />);
    expect(screen.getByLabelText('正在读取推送').getAttribute('aria-busy')).toBe('true');
    const failure = await screen.findByRole('alert');
    expect(failure.textContent).toContain('公众号消息库被微信占用');
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    expect(await screen.findByRole('link', { name: '标题 1' })).toBeTruthy();
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('keeps the pushes shown when an older page cannot be read, says why, and tries that page again', async () => {
    let failOlder = true;
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      const offset = Number(new URL(url, 'http://x').searchParams.get('offset'));
      if (offset && failOlder) { failOlder = false; return new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message: '连接中断' } }), { status: 502 }); }
      return json({ success: true, data: { messages: Array.from({ length: offset ? 1 : 20 }, (_, i) => push(offset + i)) } });
    }));
    render(<BizPushes session={session} />);
    await screen.findByRole('link', { name: '标题 0' });
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    expect((await screen.findByRole('alert')).textContent).toBe('连接中断');
    expect(document.querySelectorAll('.biz-push')).toHaveLength(20);
    fireEvent.click(screen.getByRole('button', { name: '加载更早的推送' }));
    await waitFor(() => expect(document.querySelectorAll('.biz-push')).toHaveLength(21));
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('puts a mark in place of a cover that is missing or does not load, without telling WeChat where from', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { messages: [
      push(1, { cover: 'https://mmbiz.qpic.cn/cover1.jpg', contentList: [
        { title: '标题 1', url: 'https://mp.example/1', cover: 'https://mmbiz.qpic.cn/cover1.jpg', summary: '' },
        { title: '第二篇', url: 'https://mp.example/1b', cover: '', summary: '' },
      ] }),
    ] } })));
    render(<BizPushes session={session} />);
    const lead = await screen.findByRole('link', { name: '标题 1' });
    const cover = lead.querySelector('img')!;
    expect([cover.getAttribute('referrerpolicy'), cover.getAttribute('loading')]).toEqual(['no-referrer', 'lazy']);
    // 第二篇没有封面
    expect(screen.getByRole('link', { name: '第二篇' }).querySelector('.biz-cover-missing')).not.toBeNull();
    fireEvent.error(cover);
    expect(lead.querySelector('img')).toBeNull();
    expect(lead.querySelector('.biz-lead-cover.biz-cover-missing')).not.toBeNull();
  });
});

describe('useBizAccounts (#203)', () => {
  const accounts = (rows: object[]) => json({ success: true, data: { accounts: rows } });

  it('reads the accounts once the filter is chosen, newest first as conversations, and again for another account', async () => {
    const answers = [
      accounts([{ username: 'gh_old', nick_name: '旧闻', lastTime: 1_700_000_000 }, { username: 'gh_new', nick_name: '新闻', small_head_url: 'https://wx.example/n.jpg', lastTime: 1_760_000_000 }]),
      accounts([{ username: 'gh_b', nick_name: '乙', lastTime: 1 }]),
    ];
    const fetch = vi.fn(async () => answers.shift()!);
    vi.stubGlobal('fetch', fetch);
    const { result, rerender } = renderHook(({ enabled, scope }) => useBizAccounts(enabled, scope), { initialProps: { enabled: false, scope: 1 } });
    await act(async () => {});
    expect(result.current).toEqual([]);
    expect(fetch).not.toHaveBeenCalled();
    rerender({ enabled: true, scope: 1 });
    await act(async () => {});
    expect(result.current.map(s => [s.username, s.displayName, s.sortTimestamp, s.avatarUrl])).toEqual([
      ['gh_new', '新闻', 1_760_000_000, 'https://wx.example/n.jpg'], ['gh_old', '旧闻', 1_700_000_000, undefined],
    ]);
    // 读过之后来回切换筛选不再读取
    rerender({ enabled: false, scope: 1 });
    rerender({ enabled: true, scope: 1 });
    expect(fetch).toHaveBeenCalledTimes(1);
    // 换了账号：之前的公众号不再列出，读到新的为止
    rerender({ enabled: true, scope: 2 });
    expect(result.current).toEqual([]);
    await act(async () => {});
    expect(result.current.map(s => s.username)).toEqual(['gh_b']);
  });

  it('lists none when they cannot be read, and reads them when the filter is chosen again', async () => {
    const answers = [new Response('{}', { status: 500 }), accounts([{ username: 'gh_a', nick_name: '甲', lastTime: 1 }])];
    vi.stubGlobal('fetch', vi.fn(async () => answers.shift()!));
    const { result, rerender } = renderHook(({ enabled }) => useBizAccounts(enabled, 1), { initialProps: { enabled: true } });
    await act(async () => {});
    expect(result.current).toEqual([]);
    rerender({ enabled: false });
    rerender({ enabled: true });
    await act(async () => {});
    expect(result.current.map(s => s.username)).toEqual(['gh_a']);
  });
});

describe('official accounts in the list (#203)', () => {
  it('reads the accounts followed from their contact rows', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: { accounts: [
      { username: 'gh_a', nick_name: '甲', remark: '', big_head_url: 'https://wx.example/a.jpg', lastTime: 1_760_000_000 },
      { username: 'gh_b', alias: 'b', lastTime: null },
      { nick_name: 'no name' },
    ] } })));
    expect(await getBizAccounts()).toEqual([
      { username: 'gh_a', name: '甲', avatarUrl: 'https://wx.example/a.jpg', lastTime: 1_760_000_000 },
      { username: 'gh_b', name: 'b', avatarUrl: undefined, lastTime: 0 },
    ]);
  });

  it('adds the ones without a conversation under 「公众号」 only, and finds them by name', () => {
    const listed = [{ ...session }, { ...session, username: 'wxid_x', displayName: '林沐', sortTimestamp: 1_760_000_000 }];
    const officials = [{ ...session }, { ...session, username: 'gh_more', displayName: '城市手记' }];
    expect(withOfficials(listed, officials).map(s => s.username)).toEqual(['gh_news', 'wxid_x', 'gh_more']);
    expect(sessionRows(listed, {}, 'official', '', false, officials).map(r => r.id)).toEqual(['gh_news', 'gh_more']);
    expect(sessionRows(listed, {}, 'all', '', false, officials).map(r => r.id)).toEqual(['gh_news', 'wxid_x']);
    expect(sessionRows(listed, {}, 'official', '城市', false, officials).map(r => r.id)).toEqual(['gh_more']);
  });
});
