// 连着服务端时，聊天分析的群聊列表和通讯录在读取中、读不到和读到空列表时的样子（#207、#205、#1419）。
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { App } from '../App';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });

const HEALTH = { status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: __WEFLOW_WEB__.minBackendVersion, data: 'a' };

/** 回答 `hello` 的服务端事件流。 */
class Server {
  onerror: ((event: Event) => void) | null = null;
  private listeners = new Map<string, ((event: MessageEvent) => void)[]>();
  constructor(readonly url: string) {
    queueMicrotask(() => { if (!url.startsWith('/jobs/')) this.emit('hello', HEALTH); });
  }
  addEventListener(type: string, listener: (event: MessageEvent) => void) { this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]); }
  close() {}
  emit(type: string, data: unknown) { for (const listener of this.listeners.get(type) ?? []) listener(new MessageEvent(type, { data: JSON.stringify(data) })); }
}

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });
const failed = (message: string) => json({ success: false, error: { code: 'runtime_error', message } }, 500);

/** 私聊的统计：和林沐的 1000 条消息。 */
const PRIVATE: Record<string, Response> = {
  '/api/analytics/overall': ok({
    totalMessages: 1000, textMessages: 900, imageMessages: 100, voiceMessages: 0, videoMessages: 0, emojiMessages: 0, otherMessages: 0,
    sentMessages: 400, receivedMessages: 600, firstMessageTime: 1_700_000_000, lastMessageTime: 1_790_000_000, activeDays: 120, messageTypeCounts: { 1: 900, 3: 100 },
  }),
  '/api/analytics/rankings': ok([{ username: 'wxid_lin', displayName: '林沐', wechatId: 'linmu', messageCount: 1000, sentCount: 400, receivedCount: 600, lastMessageTime: 1_790_000_000 }]),
  '/api/analytics/time': ok({ hourlyDistribution: { 21: 1000 }, weekdayDistribution: { 5: 1000 }, monthlyDistribution: { '2026-09': 400, '2026-10': 600 } }),
};

/** 服务端：`answers` 按地址的开头依次给出回答（用完后重复最后一个），给 `null` 的那次一直等到 `release`。 */
function serve(answers: Record<string, (Response | null)[]>) {
  const asked: string[] = [];
  const held: (() => void)[] = [];
  vi.stubGlobal('EventSource', Server);
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    asked.push(url);
    const key = Object.keys(answers).find(prefix => url.startsWith(prefix));
    if (!key) return Object.entries(PRIVATE).find(([prefix]) => url.startsWith(prefix))?.[1].clone() ?? ok([]);
    const list = answers[key];
    const next = list.length > 1 ? list.shift()! : list[0];
    if (next === null) {
      await new Promise<void>(resolve => held.push(resolve));
      return answers[key].length ? answers[key][0]! : ok([]);
    }
    return next.clone();
  }));
  return { asked, release: () => held.splice(0).forEach(resolve => resolve()) };
}

const open = (page: string) => fireEvent.click(within(screen.getByRole('navigation', { name: '主导航' })).getByRole('button', { name: page }));
const mode = (name: string) => fireEvent.click(within(screen.getByRole('group', { name: '分析哪种聊天' })).getByRole('button', { name }));

describe('the group list of the chat analytics (#207)', () => {
  it('is read once its tab opens, says why it could not be, and is read again, here to find no group', async () => {
    const server = serve({ '/api/group/list': [failed('群聊的数据库被微信占用'), null, ok([])] });
    render(<App />);
    await act(async () => {});
    open('聊天分析');
    await act(async () => {});
    expect(server.asked.filter(url => url.startsWith('/api/group/'))).toEqual([]);

    mode('群聊');
    const failure = await screen.findByRole('alert');
    expect(failure.querySelector('strong')?.textContent).toBe('读取失败');
    expect(failure.querySelector('p')?.textContent).toBe('群聊的数据库被微信占用');
    fireEvent.click(within(failure).getByRole('button', { name: '重试' }));
    await waitFor(() => expect(screen.getByLabelText('正在读取群聊').getAttribute('aria-busy')).toBe('true'));
    await act(async () => { server.release(); });
    expect(await screen.findByText('没有群聊。')).toBeTruthy();
    // 没有群：导出卡片等着选群
    expect(within(document.querySelector<HTMLElement>('[data-card="group-export"]')!).getByText('先选一个群聊。')).toBeTruthy();
    expect(server.asked.filter(url => url.startsWith('/api/group/'))).toEqual(['/api/group/list', '/api/group/list']);

    // 来回切换不再读取
    mode('私聊');
    mode('群聊');
    await act(async () => {});
    expect(server.asked.filter(url => url.startsWith('/api/group/'))).toHaveLength(2);
    expect(screen.getByText('没有群聊。')).toBeTruthy();
  });
});

describe('the contact list (#205)', () => {
  it('says why it could not be read, and reads it afresh when asked', async () => {
    const server = serve({
      '/api/chat/contacts': [failed('联系人数据库读取失败'), ok([{ username: 'wxid_lin', displayName: '林沐', type: 'friend' }])],
    });
    render(<App />);
    await act(async () => {});
    open('通讯录');
    const failure = await screen.findByRole('alert');
    expect(failure.querySelector('p')?.textContent).toBe('联系人数据库读取失败');
    fireEvent.click(within(failure).getByRole('button', { name: '重试' }));
    await waitFor(() => expect(Array.from(document.querySelectorAll('.conversation-name'), n => n.textContent)).toEqual(['林沐']));
    expect(server.asked.filter(url => url.startsWith('/api/chat/contacts'))).toEqual(['/api/chat/contacts?parsed=true', '/api/chat/contacts?parsed=true']);
  });
});
