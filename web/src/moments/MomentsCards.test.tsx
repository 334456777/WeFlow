// 朋友圈页的卡片和发布者列表（#202）：按文字和日期筛选、清除筛选，统计的总数，以及按名称搜索发布者。
import { useState } from 'react';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, resetZone, vi } from '#test';
import { NO_FILTER, type SnsFilter } from '../api/sns';
import { MomentPeople } from './MomentPeople';
import { filterSummary, MomentsFilter, MomentsStats } from './MomentsCards';
import type { MomentPerson } from './useMomentPeople';

beforeEach(() => {
  process.env.TZ = 'Asia/Shanghai';
  vi.useFakeTimers({ toFake: ['Date'], now: new Date(2026, 9, 20, 10) });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.useRealTimers(); resetZone(); });

/** 筛选卡片，筛选条件由页面持有；记下每次提交的条件。 */
function Filter({ changes }: { changes: SnsFilter[] }) {
  const [filter, setFilter] = useState<SnsFilter>({ ...NO_FILTER, username: 'wxid_lin' });
  return <MomentsFilter filter={filter} onChange={next => { changes.push(next); setFilter(next); }} />;
}

const day = (n: number) => screen.getByRole('gridcell', { name: new RegExp('^2026年10月' + n + '日') });

describe('the filter of the Moments (#202)', () => {
  it('filters by words and by whole days in the page\'s time zone, keeping the poster picked, and clears both', () => {
    const changes: SnsFilter[] = [];
    render(<Filter changes={changes} />);
    expect(screen.queryByRole('button', { name: '清除筛选' })).toBeNull();
    fireEvent.change(screen.getByRole('searchbox', { name: '朋友圈里的文字' }), { target: { value: ' 山顶 ' } });
    fireEvent.click(screen.getByRole('button', { name: /^开始日期/ }));
    fireEvent.click(day(3));
    fireEvent.click(day(5));
    // 选好日期还没有生效，提交后才生效
    expect(changes).toEqual([]);
    fireEvent.click(screen.getByRole('button', { name: '筛选' }));
    // 从 3 日 0 点到 5 日的最后一秒（北京时间）
    expect(changes).toEqual([{ username: 'wxid_lin', keyword: '山顶', start: new Date(2026, 9, 3).getTime() / 1000, end: new Date(2026, 9, 6).getTime() / 1000 - 1 }]);
    expect(changes[0].start).toBe(Date.UTC(2026, 9, 2, 16) / 1000);
    expect(filterSummary(changes[0])).toBe('「山顶」 · 按日期');

    fireEvent.click(screen.getByRole('button', { name: '清除筛选' }));
    expect(changes.at(-1)).toEqual({ username: 'wxid_lin', keyword: '', start: 0, end: 0 });
    expect(screen.getByRole<HTMLInputElement>('searchbox', { name: '朋友圈里的文字' }).value).toBe('');
    expect(screen.getByRole('button', { name: /^开始日期/ }).textContent).toBe('选择日期');
    expect(screen.queryByRole('button', { name: '清除筛选' })).toBeNull();
    expect(filterSummary(changes.at(-1)!)).toBe('全部');
  });

  it('filters by a start day alone, with no end', () => {
    const changes: SnsFilter[] = [];
    render(<Filter changes={changes} />);
    fireEvent.click(screen.getByRole('button', { name: /^开始日期/ }));
    fireEvent.click(day(8));
    fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
    fireEvent.click(screen.getByRole('button', { name: '筛选' }));
    // 只选了开始那一天时，范围就是这一天
    expect(changes.at(-1)).toMatchObject({ keyword: '', start: new Date(2026, 9, 8).getTime() / 1000, end: new Date(2026, 9, 9).getTime() / 1000 - 1 });
  });
});

describe('the numbers of the Moments (#202)', () => {
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

  it('reads the numbers when its card opens, and leaves out my posts when the server does not know them', async () => {
    const fetch = vi.fn(async () => json({ success: true, data: { totalPosts: 1234, totalFriends: 56, myPosts: null } }));
    vi.stubGlobal('fetch', fetch);
    const { rerender } = render(<MomentsStats scope={1} active={false} />);
    await act(async () => {});
    expect(fetch).not.toHaveBeenCalled();
    rerender(<MomentsStats scope={1} active />);
    expect(screen.getByLabelText('正在统计朋友圈').getAttribute('aria-busy')).toBe('true');
    await act(async () => {});
    const numbers = Array.from(document.querySelectorAll('dl > div'), row => row.textContent);
    expect(numbers).toEqual(['朋友圈1,234 条', '发布者56 人']);
  });

  it('says it could not read them, keeps the numbers of this account it has, and drops those of another', async () => {
    const answers = [json({ success: true, data: { totalPosts: 3, totalFriends: 2, myPosts: 1 } }), json({ success: false, error: { code: 'busy', message: 'busy' } }, 429)];
    vi.stubGlobal('fetch', vi.fn(async () => answers.shift() ?? json({ success: false, error: { code: 'busy', message: 'busy' } }, 429)));
    const { rerender } = render(<MomentsStats scope={1} active />);
    await act(async () => {});
    rerender(<MomentsStats scope={1} active={false} />);
    rerender(<MomentsStats scope={1} active />);
    await act(async () => {});
    // 重读失败：仍是这个账号读到过的数字
    expect(screen.queryByRole('alert')).toBeNull();
    expect(document.querySelector('dl')?.textContent).toContain('我发的1 条');
    rerender(<MomentsStats scope={2} active />);
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('读取朋友圈统计失败。');
  });
});

describe('the posters beside the Moments (#202)', () => {
  const PEOPLE: MomentPerson[] = [
    { username: 'wxid_lin', name: '林沐', posts: 5 }, { username: 'wxid_chen', name: '陈屿', posts: 3 }, { username: 'wxid_me', name: '我', posts: 2 },
  ];
  const rows = () => Array.from(document.querySelectorAll('.conversation-row'), row => row.getAttribute('aria-label'));

  it('lists all the posts first, then each poster, finds posters by name or username, and says when none matches', () => {
    const onSelect = vi.fn();
    render(<MomentPeople state={{ status: 'ready', people: PEOPLE }} selected="wxid_chen" onSelect={onSelect} onRetry={() => {}} />);
    expect(rows()).toEqual(['全部朋友圈，10 条', '只看林沐，5 条', '只看陈屿，3 条', '只看我，2 条']);
    expect(screen.getByRole('button', { name: '只看陈屿，3 条' }).getAttribute('aria-pressed')).toBe('true');
    const search = screen.getByRole('searchbox', { name: '搜索发布者' });
    // 搜索时不列出「全部朋友圈」
    fireEvent.change(search, { target: { value: 'WXID_LIN' } });
    expect(rows()).toEqual(['只看林沐，5 条']);
    fireEvent.change(search, { target: { value: '陈' } });
    fireEvent.click(screen.getByRole('button', { name: '只看陈屿，3 条' }));
    expect(onSelect).toHaveBeenCalledWith('wxid_chen');
    fireEvent.change(search, { target: { value: '没有这个人' } });
    expect(screen.getByText('没有名称匹配的发布者。')).toBeTruthy();
    fireEvent.change(search, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: '全部朋友圈，10 条' }));
    expect(onSelect).toHaveBeenLastCalledWith(null);
  });

  it('says why the posters could not be read, and when there are no Moments on this computer', () => {
    const onRetry = vi.fn();
    const { rerender } = render(<MomentPeople state={{ status: 'error', message: '朋友圈数据库被占用' }} selected={null} onSelect={() => {}} onRetry={onRetry} />);
    expect(screen.getByRole('alert').textContent).toBe('朋友圈数据库被占用重试');
    fireEvent.click(within(screen.getByRole('alert')).getByRole('button', { name: '重试' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    rerender(<MomentPeople state={{ status: 'ready', people: [] }} selected={null} onSelect={() => {}} onRetry={onRetry} />);
    // 没有人发过朋友圈：列表里只有「全部朋友圈」
    expect(rows()).toEqual(['全部朋友圈，0 条']);
    rerender(<MomentPeople state={{ status: 'loading' }} selected={null} onSelect={() => {}} onRetry={onRetry} />);
    expect(screen.getByLabelText('正在读取发布者').getAttribute('aria-busy')).toBe('true');
  });
});
