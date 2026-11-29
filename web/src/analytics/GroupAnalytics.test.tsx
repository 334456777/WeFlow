import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { Group } from '../api/groups';
import { GroupExport, GroupPicker, GroupStats, MemberView } from './GroupAnalytics';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });
const GROUP: Group = { username: 'room1@chatroom', displayName: '周末徒步群', memberCount: 86 };
const NO_RANGE = { from: '', to: '' };
const BOB = { username: 'wxid_bob', displayName: '阿杰' };

describe('group analytics', () => {
  it('picks a group from the list, found by name', () => {
    const groups: Group[] = [GROUP, { username: 'room2@chatroom', displayName: '家人', memberCount: 6 }];
    const onSelect = vi.fn();
    render(<GroupPicker state={{ status: 'ready', groups }} selected={GROUP} onSelect={onSelect} onRetry={() => {}} />);
    const picker = screen.getByRole('button', { name: /周末徒步群/ });
    // 选择器只写群名和成员数，它本身就是带展开箭头的按钮
    expect(picker.textContent).toBe('周末徒步群86 位成员');
    fireEvent.click(picker);
    expect(screen.getAllByRole('option').map(o => o.textContent)).toEqual(['周末徒步群86 位成员', '家人6 位成员']);
    expect(screen.getByRole('option', { selected: true }).textContent).toContain('周末徒步群');
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索群聊' }), { target: { value: '家' } });
    fireEvent.click(screen.getByRole('option'));
    expect(onSelect).toHaveBeenCalledWith('room2@chatroom');
  });

  it('lists fifty groups, says how many more a search finds, and finds them by name', () => {
    const groups: Group[] = Array.from({ length: 57 }, (_, i) => ({ username: 'room' + i + '@chatroom', displayName: (i % 2 ? '同学群 ' : '工作群 ') + i, memberCount: 100 - i }));
    render(<GroupPicker state={{ status: 'ready', groups }} selected={groups[0]} onSelect={() => {}} onRetry={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: /工作群 0/ }));
    expect(screen.getAllByRole('option')).toHaveLength(50);
    expect(screen.getByText('还有 7 个，搜索群名找到它们。')).toBeTruthy();
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索群聊' }), { target: { value: '同学群 5' } });
    expect(screen.getAllByRole('option').map(o => o.querySelector('.conversation-name')?.textContent)).toEqual(['同学群 5', '同学群 51', '同学群 53', '同学群 55']);
    expect(screen.queryByText(/还有 \d+ 个/)).toBeNull();
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索群聊' }), { target: { value: '家人' } });
    expect(screen.getByText('没有找到。')).toBeTruthy();
  });

  it('shows a group by kind, hour and its most active members over the range, and opens one', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      urls.push(url);
      if (url.startsWith('/api/group/media')) return ok({ typeCounts: [{ type: 1, name: '文本', count: 90 }, { type: 3, name: '图片', count: 10 }], total: 100 });
      if (url.startsWith('/api/group/hours')) return ok({ hourlyDistribution: { 20: 70, 8: 30 } });
      return ok([{ member: BOB, messageCount: 60 }, { member: { username: 'wxid_lin', displayName: '林沐' }, messageCount: 40 }]);
    }));
    const onMember = vi.fn();
    render(<GroupStats group={GROUP} range={{ from: '2026-01-01', to: '' }} onMember={onMember} />);
    await act(async () => {});
    expect(urls.sort()).toEqual([
      '/api/group/hours?chatroom-id=room1%40chatroom&start=2026-01-01',
      '/api/group/media?chatroom-id=room1%40chatroom&start=2026-01-01',
      '/api/group/ranking?chatroom-id=room1%40chatroom&limit=20&start=2026-01-01',
    ]);
    expect(screen.getByLabelText('各类消息的条数').textContent).toContain('文本9090%');
    expect(screen.getByRole('img', { name: '每小时的消息：最多的是20 点，70 条' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '查看阿杰的统计' }));
    expect(onMember).toHaveBeenCalledWith(BOB);
  });

  it('shows a member, their words, and their messages page by page', async () => {
    const urls: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      urls.push(url);
      if (url.startsWith('/api/group/member-messages')) {
        const later = url.includes('cursor=50');
        return ok({ messages: [{ messageKey: later ? 'k2' : 'k1', localType: 1, createTime: later ? 1_700_000_000 : 1_760_000_000, parsedContent: later ? '早些的' : '周六出发' }], hasMore: !later, nextCursor: 50 });
      }
      return ok({
        statistics: { totalMessages: 12, textMessages: 10, imageMessages: 2, voiceMessages: 0, videoMessages: 0, emojiMessages: 0, otherMessages: 0, firstMessageTime: 1_700_000_000, lastMessageTime: 1_760_000_000, activeDays: 5 },
        timeDistribution: { 9: 12 }, commonPhrases: [{ phrase: '好的', count: 4 }], commonEmojis: [{ emoji: '[呲牙]', count: 3 }],
      });
    }));
    const onBack = vi.fn();
    render(<MemberView group={GROUP} member={BOB} range={NO_RANGE} onBack={onBack} />);
    await act(async () => {});
    // 标题只写成员的名字：所在的群就是它上面的群选择器选中的那个
    expect(document.querySelector('.member-head .rank-copy')?.textContent).toBe('阿杰');
    expect(screen.getByLabelText('成员总览').textContent).toContain('发过言的天数5 天');
    expect(screen.getByLabelText('常用语').textContent).toBe('好的4');
    expect(screen.getByLabelText('常用表情').textContent).toBe('[呲牙]3');
    const texts = () => Array.from(document.querySelectorAll('.member-messages li .clamp-3'), li => li.textContent);
    expect(texts()).toEqual(['周六出发']);
    fireEvent.click(screen.getByRole('button', { name: '显示更早的消息' }));
    await act(async () => {});
    expect(urls.at(-1)).toBe('/api/group/member-messages?chatroom-id=room1%40chatroom&username=wxid_bob&limit=50&cursor=50');
    expect(texts()).toEqual(['周六出发', '早些的']);
    expect(screen.queryByRole('button', { name: '显示更早的消息' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '返回「周末徒步群」的统计' }));
    expect(onBack).toHaveBeenCalled();
  });

  it('leaves out the earlier messages of a range left: those of the next range stay as they came', async () => {
    let answerLater: (response: Response) => void = () => {};
    vi.stubGlobal('fetch', vi.fn((url: string) => {
      if (!url.startsWith('/api/group/member-messages')) {
        return Promise.resolve(ok({
          statistics: { totalMessages: 1, textMessages: 1, imageMessages: 0, voiceMessages: 0, videoMessages: 0, emojiMessages: 0, otherMessages: 0, firstMessageTime: 0, lastMessageTime: 0, activeDays: 1 },
          timeDistribution: {}, commonPhrases: [], commonEmojis: [],
        }));
      }
      if (url.includes('cursor=50')) return new Promise<Response>(resolve => { answerLater = resolve; });
      const march = url.includes('start=2026-03-01');
      return Promise.resolve(ok({ messages: [{ messageKey: march ? 'm1' : 'k1', localType: 1, createTime: 1_760_000_000, parsedContent: march ? '三月的' : '一月的' }], hasMore: !march, nextCursor: 50 }));
    }));
    const { rerender } = render(<MemberView group={GROUP} member={BOB} range={{ from: '2026-01-01', to: '2026-01-31' }} onBack={() => {}} />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '显示更早的消息' }));
    rerender(<MemberView group={GROUP} member={BOB} range={{ from: '2026-03-01', to: '2026-03-31' }} onBack={() => {}} />);
    await act(async () => {});
    await act(async () => { answerLater(ok({ messages: [{ messageKey: 'k2', localType: 1, createTime: 1_700_000_000, parsedContent: '一月更早的' }], hasMore: true, nextCursor: 100 })); });
    expect(Array.from(document.querySelectorAll('.member-messages li .clamp-3'), li => li.textContent)).toEqual(['三月的']);
    expect(screen.queryByRole('button', { name: '显示更早的消息' })).toBeNull();
  });

  it('exports the members, and the messages of the member shown over the range, as jobs that keep the file', async () => {
    const calls: { url: string; body: unknown }[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      calls.push({ url, body: JSON.parse(String(init?.body)) });
      return ok({ id: 'j' + calls.length, status: 'queued', command: ['weflow'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null });
    }));
    const { rerender } = render(<GroupExport group={GROUP} member={null} range={NO_RANGE} />);
    // 还没有打开成员时，成员的消息的导出按钮的位置写着怎样打开一个成员
    const hint = '在「最活跃的成员」里点「查看」，可以导出这个成员的消息。';
    expect(screen.queryByRole('button', { name: /的消息$/ })).toBeNull();
    expect(screen.getByText(hint)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '导出成员列表' }));
    await act(async () => {});
    rerender(<GroupExport group={GROUP} member={BOB} range={{ from: '2026-01-01', to: '2026-03-31' }} />);
    expect(screen.queryByText(hint)).toBeNull();
    expect(Array.from(document.querySelectorAll('button'), b => b.textContent)).toEqual(['导出成员列表', '导出阿杰的消息']);
    fireEvent.click(screen.getByRole('button', { name: '导出阿杰的消息' }));
    await act(async () => {});
    expect(calls).toEqual([
      { url: '/group/export-members?return=file', body: { 'chatroom-id': 'room1@chatroom' } },
      { url: '/group/export-member-messages?return=file', body: { 'chatroom-id': 'room1@chatroom', username: 'wxid_bob', start: '2026-01-01', end: '2026-03-31' } },
    ]);
    expect(screen.getByText('已加入任务中心，完成后在那里下载 Excel 文件。')).toBeTruthy();
  });
});
