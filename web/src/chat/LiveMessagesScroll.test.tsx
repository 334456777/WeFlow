// 聊天窗口里消息的位置（#198、#199、#201）：在上方阅读时下面来的实时消息只计数，回到最新消息；跳转到搜索结果时
// 停在那里并标出它；更早的一页加到上方时，原来最上面的消息留在原处，窗口滚到最顶端时也是（#159）。
import { useRef } from 'react';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ChatSession } from '../api/chat';
import { emitLive } from '../api/live';
import type { ParsedMessage } from '../api/messages';
import { FEEDBACK_MS } from '../motion';
import { LiveMessages } from './LiveMessages';
import { forgetMessages, type Jump } from './useMessages';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.useRealTimers(); forgetMessages(); });

const SESSION = { username: 'wxid_lin', displayName: '林沐', summary: '', unreadCount: 0, sortTimestamp: 1, lastTimestamp: 1, lastMsgType: 1 } as ChatSession;
const NOON = new Date(2026, 9, 19, 12).getTime() / 1000;
/** 第 `id` 条消息（从 1 数起，越大越新），每条相隔一分钟。 */
const message = (id: number) => ({
  _cursor: 'm' + id, localId: id, serverId: String(7000 + id), localType: 1, createTime: NOON + id * 60, isSend: id % 3 === 0 ? 1 : 0,
  senderUsername: id % 3 === 0 ? 'wxid_me' : 'wxid_lin', parsedContent: '第 ' + id + ' 条',
}) as ParsedMessage;

/** 有 `chat.count` 条消息的会话，按 `chat messages` 的方式一页页回答，最新的在前。返回读过的页。 */
function serve(chat: { count: number }) {
  const pages: string[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    const query = new URL(url, 'http://x').searchParams;
    const limit = Number(query.get('limit'));
    const id = (key: string) => Number(query.get(key)!.slice(1));
    let ids = Array.from({ length: chat.count }, (_, i) => i + 1);
    if (query.has('before')) { ids = ids.filter(n => n < id('before')).slice(-limit); pages.push('before m' + id('before')); }
    else if (query.has('after')) { ids = ids.filter(n => n > id('after')).slice(0, limit); pages.push('after m' + id('after')); }
    else { ids = ids.slice(-limit); pages.push('newest'); }
    return new Response(JSON.stringify({ success: true, data: ids.reverse().map(message) }), { headers: { 'Content-Type': 'application/json' } });
  }));
  return pages;
}

const ROW = 60;
const HEIGHT = 600;

/**
 * 消息区的排版（happy-dom 不排版）：每条消息高 60px、从上往下排，窗口高 600px，`scrollTop` 不超出内容；
 * 返回窗口，以及某条消息在屏幕上的位置。
 */
function layOut(pane: HTMLElement) {
  let top = 0;
  const rows = () => Array.from(pane.querySelectorAll<HTMLElement>('.message-row'));
  Object.defineProperties(pane, {
    clientHeight: { configurable: true, get: () => HEIGHT },
    scrollHeight: { configurable: true, get: () => Math.max(HEIGHT, rows().length * ROW) },
    scrollTop: { configurable: true, get: () => top, set: (value: number) => { top = Math.max(0, Math.min(value, pane.scrollHeight - HEIGHT)); } },
  });
  pane.scrollTo = ((options: ScrollToOptions) => { pane.scrollTop = options.top ?? 0; }) as typeof pane.scrollTo;
  const original = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this === pane) return new DOMRect(0, 0, 800, HEIGHT);
    const index = rows().indexOf(this);
    return index >= 0 ? new DOMRect(0, index * ROW - top, 800, ROW) : original.call(this);
  });
}

let pane: HTMLElement;
/** 聊天页的消息区和它里面的消息。 */
function Chat({ jump = null }: { jump?: Jump | null }) {
  const scroller = useRef<HTMLElement | null>(null);
  return <section className="message-pane scroll-area" ref={element => {
    if (element && element !== pane) { pane = element; layOut(element); }
    scroller.current = element;
  }}><LiveMessages session={SESSION} scroller={scroller} jump={jump} onPreview={() => {}} /></section>;
}

/** 用户滚动到 `top`：先有操作（滚轮），然后浏览器滚动并发出 `scroll`。 */
function scrollTo(top: number) {
  fireEvent.wheel(pane, { deltaY: top - pane.scrollTop });
  pane.scrollTop = top;
  fireEvent.scroll(pane);
}
/** 某条消息在屏幕上的位置。 */
const onScreen = (cursor: string) => pane.querySelector<HTMLElement>(`[data-key="${cursor}"]`)!.getBoundingClientRect().top;
const bottom = () => pane.scrollHeight - pane.clientHeight;
const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });

describe('where the messages are in the chat window', () => {
  it('counts the live messages that come below while reading above, and goes back to the newest', async () => {
    const chat = { count: 30 };
    serve(chat);
    render(<Chat />);
    await act(async () => {});
    // 打开时显示最新的消息
    expect(pane.scrollTop).toBe(bottom());
    expect(screen.queryByRole('button', { name: /新消息|回到最新消息/ })).toBeNull();

    scrollTo(300);
    expect(screen.getByRole('button', { name: '回到最新消息' })).toBeTruthy();
    chat.count = 32;
    await act(async () => { emitLive({ type: 'message.new', sessionId: 'wxid_lin' }); });
    await act(async () => {});
    expect(pane.querySelectorAll('.message-row')).toHaveLength(32);
    // 窗口不动，按钮说下面来了几条
    expect(pane.scrollTop).toBe(300);
    expect(screen.getByRole('button', { name: '2 条新消息' })).toBeTruthy();
    chat.count = 33;
    await act(async () => { emitLive({ type: 'message.new', sessionId: 'wxid_lin' }); });
    await act(async () => {});
    expect(screen.getByRole('button', { name: '3 条新消息' })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: '3 条新消息' }));
    expect(pane.scrollTop).toBe(bottom());
    fireEvent.scroll(pane);
    expect(screen.queryByRole('button', { name: /新消息|回到最新消息/ })).toBeNull();
    // 停在底部时来的消息不计数，窗口跟着最新的消息
    chat.count = 34;
    await act(async () => { emitLive({ type: 'message.new', sessionId: 'wxid_lin' }); });
    await act(async () => {});
    expect(pane.scrollTop).toBe(bottom());
    expect(screen.queryByRole('button', { name: /新消息/ })).toBeNull();
  });

  it('stops at a search hit in the middle of the window, marks it for a while, and goes back to the newest', async () => {
    vi.useFakeTimers();
    const pages = serve({ count: 80 });
    render(<Chat jump={{ sessionId: 'wxid_lin', target: { at: 'message', message: message(40) }, seq: 1 }} />);
    await settle();
    expect(pages.sort()).toEqual(['after m40', 'before m40']);
    // 前后各读 25 条；它在窗口中间
    const rows = pane.querySelectorAll('.message-row');
    expect([rows[0].getAttribute('data-key'), rows[rows.length - 1].getAttribute('data-key')]).toEqual(['m15', 'm65']);
    expect(onScreen('m40')).toBe((HEIGHT - ROW) / 2);
    const hit = pane.querySelector('[data-key="m40"]')!;
    expect(hit.classList.contains('highlighted')).toBe(true);
    await act(async () => { await vi.advanceTimersByTimeAsync(FEEDBACK_MS); });
    expect(hit.classList.contains('highlighted')).toBe(false);

    // 下面还有更新的消息：回到最新消息时重新读最新的一页
    fireEvent.click(screen.getByRole('button', { name: '回到最新消息' }));
    await settle();
    expect(pages.at(-1)).toBe('newest');
    expect(pane.querySelector('.message-row:last-of-type')?.getAttribute('data-key')).toBe('m80');
    expect(pane.scrollTop).toBe(bottom());
    expect(screen.queryByRole('button', { name: '回到最新消息' })).toBeNull();
  });

  it('keeps the message that was on top in place as older ones come above it, even from the very top (#159)', async () => {
    const pages = serve({ count: 80 });
    render(<Chat />);
    await act(async () => {});
    expect(pane.querySelector('.message-row')?.getAttribute('data-key')).toBe('m31');
    // 拖着滚动条一下到了最顶端，更早的一页还没到
    scrollTo(0);
    await act(async () => {});
    await act(async () => {});
    expect(pages).toEqual(['newest', 'before m31']);
    expect(pane.querySelector('.message-row')?.getAttribute('data-key')).toBe('m1');
    // 原来最上面的消息还在屏幕的同一处，窗口也离开了顶端，继续往上才会再读
    expect(onScreen('m31')).toBe(0);
    expect(pane.scrollTop).toBe(30 * ROW);
    expect(screen.getByText('没有更早的消息了')).toBeTruthy();
  });
});
