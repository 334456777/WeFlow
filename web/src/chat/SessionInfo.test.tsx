// 操作控制台的「会话资料」卡片（#200）：对方、消息总数和首条、最新消息的时间，群聊的成员和一个成员的统计；
// 来了实时消息后重读（#201）。
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ChatSession } from '../api/chat';
import { emitLive, LIVE_COMMAND_MS } from '../api/live';
import { SessionInfo } from './SessionInfo';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.useRealTimers(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });
const failed = (message: string) => json({ success: false, error: { code: 'runtime_error', message } }, 500);
const chat = (username: string, displayName: string) =>
  ({ username, displayName, summary: '', unreadCount: 0, sortTimestamp: 1_792_400_000, lastTimestamp: 1_792_400_000, lastMsgType: 1 }) as ChatSession;

/** 服务端：`answers` 按路径给出依次的回答（用完后重复最后一个）。返回请求过的路径。 */
function serve(answers: Record<string, Response[]>) {
  const asked: string[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    const path = url.split('?')[0];
    asked.push(path);
    const list = answers[path];
    if (!list) return ok(null);
    return (list.length > 1 ? list.shift()! : list[0]).clone();
  }));
  return asked;
}

/** 卡片里的各项：名称和值。 */
const facts = () => Object.fromEntries(Array.from(document.querySelectorAll('.info-grid > div'), row => [row.querySelector('dt')!.textContent, row.querySelector('dd')!.textContent]));
const settle = (ms = 0) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

const LIN = { wxid: 'wxid_lin', displayName: '沐沐', remark: '林沐', nickName: '沐沐', alias: 'linmu_design', messageCount: 1234 };
const TIMES = { firstMessageTime: 1_700_000_000, latestMessageTime: 1_792_400_000, messageTables: [] };

describe('the details of a conversation (#200)', () => {
  it('reads nothing until the card opens, then shows who it is with, how many messages and when', async () => {
    vi.useFakeTimers();
    const asked = serve({ '/api/chat/detail': [ok(LIN)], '/chat/detail': [ok(TIMES)] });
    const { rerender } = render(<SessionInfo session={chat('wxid_lin', '林沐')} active={false} />);
    await settle();
    expect(asked).toEqual([]);
    rerender(<SessionInfo session={chat('wxid_lin', '林沐')} active />);
    // 读到之前，值的位置先占着
    expect(screen.getAllByRole('img', { name: '正在读取' })).toHaveLength(3);
    await settle();
    expect(asked).toEqual(['/api/chat/detail', '/chat/detail']);
    expect(document.querySelector('.info-content h4')?.textContent).toBe('林沐');
    expect(document.querySelector('.info-content p')?.textContent).toBe('私聊 · 微信号 linmu_design · 沐沐');
    expect(facts()).toMatchObject({ 消息总数: '1,234 条', ID: 'wxid_lin' });
    expect(facts().首条消息).toBe(new Date(1_700_000_000_000).toLocaleString('zh-CN', { dateStyle: 'medium', timeStyle: 'short' }));
  });

  it('reads the count and the times again once after a burst of its live messages, keeping them shown meanwhile and when that fails', async () => {
    vi.useFakeTimers();
    const asked = serve({
      '/api/chat/detail': [ok(LIN), ok({ ...LIN, messageCount: 1236 }), failed('数据库被占用')],
      '/chat/detail': [ok(TIMES), ok({ ...TIMES, latestMessageTime: 1_792_400_600 }), failed('数据库被占用')],
    });
    render(<SessionInfo session={chat('wxid_lin', '林沐')} />);
    await settle();
    // 别的会话的消息不重读
    act(() => emitLive({ type: 'message.new', sessionId: 'wxid_zhou' }));
    await settle(LIVE_COMMAND_MS);
    expect(asked).toHaveLength(2);

    act(() => { emitLive({ type: 'message.new', sessionId: 'wxid_lin' }); emitLive({ type: 'message.new', sessionId: 'wxid_lin' }); });
    await settle(LIVE_COMMAND_MS - 1);
    expect(asked).toHaveLength(2);
    expect(facts().消息总数).toBe('1,234 条');
    await settle(1);
    expect(asked).toHaveLength(4);
    expect(facts().消息总数).toBe('1,236 条');
    expect(facts().最新消息).toBe(new Date(1_792_400_600_000).toLocaleString('zh-CN', { dateStyle: 'medium', timeStyle: 'short' }));

    // 中断后恢复也重读；这次读不到，仍显示之前的值，不报错
    act(() => emitLive({ type: 'resumed' }));
    await settle(LIVE_COMMAND_MS);
    expect(asked).toHaveLength(6);
    expect(facts().消息总数).toBe('1,236 条');
    expect(screen.queryByRole('alert')).toBeNull();
  });

  it('says why a part could not be read, shows what it can meanwhile, and reads that part again', async () => {
    const asked = serve({
      '/api/chat/detail': [ok(LIN)],
      '/chat/detail': [failed('同时读取的太多了'), ok(TIMES)],
    });
    render(<SessionInfo session={chat('wxid_lin', '林沐')} />);
    await act(async () => {});
    await act(async () => {});
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toBe('同时读取的太多了 重试');
    expect(facts()).toMatchObject({ 消息总数: '1,234 条', 首条消息: '—' });
    fireEvent.click(within(alert).getByRole('button', { name: '重试' }));
    await act(async () => {});
    await act(async () => {});
    expect(screen.queryByRole('alert')).toBeNull();
    expect(facts().首条消息).not.toBe('—');
    // 只重读失败的那一部分
    expect(asked).toEqual(['/api/chat/detail', '/chat/detail', '/chat/detail']);
  });
});

describe('the members of a group in its details (#200)', () => {
  const MEMBERS = { chatroomId: 'team@chatroom', count: 3, members: [
    { username: 'wxid_ayuan', displayName: '阿远', groupNickname: '', isOwner: true, isFriend: false, messageCount: 30 },
    { username: 'wxid_lin', displayName: '沐沐', remark: '林沐', groupNickname: '设计担当', isOwner: false, isFriend: true, messageCount: 20 },
    { username: 'wxid_zhou', displayName: '周舟', alias: 'zhouzhou', groupNickname: '', isOwner: false, isFriend: false, messageCount: 5 },
  ] };

  it('lists the members by their group nickname, finds them, and shows one member\'s numbers', async () => {
    serve({
      '/api/chat/detail': [ok({ wxid: 'team@chatroom', displayName: 'WeFlow 开发群', messageCount: 500 })],
      '/chat/detail': [ok(TIMES)],
      '/api/group/members': [ok(MEMBERS)],
      '/api/group/member': [ok({
        statistics: { totalMessages: 20, textMessages: 15, imageMessages: 3, voiceMessages: 1, videoMessages: 0, emojiMessages: 1, otherMessages: 0,
          firstMessageTime: 1_700_000_000, lastMessageTime: 1_792_400_000, activeDays: 9, messageTypeCounts: {} },
        timeDistribution: { 9: 2, 21: 12, 22: 6 }, commonPhrases: [{ phrase: '好看', count: 4 }], commonEmojis: [],
      })],
    });
    render(<SessionInfo session={chat('team@chatroom', 'WeFlow 开发群')} />);
    const members = await screen.findByRole('region', { name: '群成员' });
    await act(async () => {});
    expect(members.querySelector('h5')?.textContent).toBe('群成员 3');
    expect(within(members).getAllByRole('button').map(b => b.getAttribute('aria-label'))).toEqual(['阿远，群主', '设计担当，好友', '周舟']);
    // 群昵称之外，另写备注或名字
    expect(within(members).getByRole('button', { name: '设计担当，好友' }).querySelector('small')?.textContent).toBe('林沐');
    fireEvent.change(within(members).getByRole('searchbox', { name: '搜索群成员' }), { target: { value: 'ZHOUZHOU' } });
    expect(within(members).getAllByRole('button').map(b => b.getAttribute('aria-label'))).toEqual(['周舟']);
    fireEvent.change(within(members).getByRole('searchbox', { name: '搜索群成员' }), { target: { value: '没有这个人' } });
    expect(within(members).getByText('没有匹配的成员。')).toBeTruthy();
    fireEvent.change(within(members).getByRole('searchbox', { name: '搜索群成员' }), { target: { value: '林沐' } });

    fireEvent.click(within(members).getByRole('button', { name: '设计担当，好友' }));
    const member = await screen.findByRole('region', { name: '设计担当的群内统计' });
    await act(async () => {});
    expect(member.querySelector('.info-content p')?.textContent).toBe('好友 · 沐沐 · wxid_lin');
    const numbers = Object.fromEntries(Array.from(member.querySelectorAll('.info-grid > div'), row => [row.querySelector('dt')!.textContent, row.querySelector('dd')!.textContent]));
    expect(numbers).toMatchObject({ 群内消息: '20 条', 活跃天数: '9 天', '文字 / 图片': '15 / 3', '语音 / 视频 / 表情': '1 / 0 / 1', 最常发言: '21:00 – 22:00' });
    expect(member.querySelector('.member-phrases li')?.textContent).toBe('好看4');
    fireEvent.click(within(member).getByRole('button', { name: '返回群成员' }));
    expect(screen.getByRole('region', { name: '群成员' })).toBeTruthy();
  });

  it('says why the members could not be read, and reads them again', async () => {
    serve({
      '/api/chat/detail': [ok({ wxid: 'team@chatroom', displayName: 'WeFlow 开发群', messageCount: 500 })],
      '/chat/detail': [ok(TIMES)],
      '/api/group/members': [failed('群成员表被占用'), ok(MEMBERS)],
    });
    render(<SessionInfo session={chat('team@chatroom', 'WeFlow 开发群')} />);
    const members = await screen.findByRole('region', { name: '群成员' });
    const alert = await within(members).findByRole('alert');
    expect(alert.textContent).toBe('群成员表被占用 重试');
    fireEvent.click(within(alert).getByRole('button', { name: '重试' }));
    expect(await within(members).findByRole('button', { name: '阿远，群主' })).toBeTruthy();
  });
});
