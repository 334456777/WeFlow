// AI 设置里为哪些会话写见解的名单（#1078）：读不到私聊时重试，私聊很多时只列出一部分。
import { useState } from 'react';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { InsightSessions as Sessions } from '../api/settings';
import { InsightSessions } from './InsightSessions';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

/** 十二位可以写见解的私聊：好友 1 到好友 12。 */
const PEOPLE = Array.from({ length: 12 }, (_, i) => ({ username: 'wxid_' + (i + 1), displayName: '好友 ' + (i + 1), wechatId: 'friend' + (i + 1) }));

/** 表单里的名单：用 `onChange` 改它，再画出来，就像 AiSetting 那样。 */
function Form({ initial, saved }: { initial: Sessions; saved: string[] }) {
  const [value, setValue] = useState(initial);
  return <InsightSessions value={value} saved={saved} onChange={setValue} />;
}

const listed = () => Array.from(screen.getByRole('group', { name: '名单里的会话' }).querySelectorAll('label'), row => [row.textContent, row.querySelector('input')!.checked]);

describe('the conversations the insights are written for (#1078)', () => {
  it('says why the conversations could not be read, and reads them again', async () => {
    const answers = [json({ success: false, error: { code: 'runtime_error', message: '联系人数据库被微信占用' } }, 500), json({ success: true, data: PEOPLE.slice(0, 2) })];
    const fetch = vi.fn(async () => answers.shift()!);
    vi.stubGlobal('fetch', fetch);
    render(<Form initial={{ mode: 'whitelist', list: [] }} saved={[]} />);
    expect(screen.getByLabelText('正在读取私聊').getAttribute('aria-busy')).toBe('true');
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('联系人数据库被微信占用');
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    await act(async () => {});
    expect(listed()).toEqual([['好友 1', false], ['好友 2', false]]);
    expect(fetch).toHaveBeenCalledTimes(2);
  });

  it('lists the saved ones first and a few more, says how many more a search finds, and keeps one ticked in sight', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: PEOPLE })));
    // 名单里还有一个已经不在候选列表里的会话，也列出来以便取消
    render(<Form initial={{ mode: 'whitelist', list: ['wxid_12', 'wxid_gone'] }} saved={['wxid_12', 'wxid_gone']} />);
    await act(async () => {});
    expect(listed()).toEqual([
      ['好友 12', true], ['wxid_gone', true],
      ...PEOPLE.slice(0, 8).map(p => [p.displayName, false]),
    ]);
    expect(screen.getByText('还有 3 个，搜索名字或微信号找到他们。')).toBeTruthy();
    expect(screen.getByText('只为选中的 2 个私聊写见解。')).toBeTruthy();

    // 搜到列表外的一个，勾上；清空搜索后它仍在列表里
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索私聊' }), { target: { value: 'friend10' } });
    expect(listed()).toEqual([['好友 10', false]]);
    fireEvent.click(within(screen.getByRole('group', { name: '名单里的会话' })).getByRole('checkbox'));
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索私聊' }), { target: { value: '' } });
    expect(listed()).toContainEqual(['好友 10', true]);
    expect(screen.getByText('还有 2 个，搜索名字或微信号找到他们。')).toBeTruthy();
    expect(screen.getByText('只为选中的 3 个私聊写见解。')).toBeTruthy();
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索私聊' }), { target: { value: '没有这个人' } });
    expect(screen.getByText('没有找到。')).toBeTruthy();
  });

  it('says what the list means in each mode, and warns when it allows none', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: PEOPLE.slice(0, 2) })));
    render(<Form initial={{ mode: 'whitelist', list: [] }} saved={[]} />);
    await act(async () => {});
    const meaning = () => document.querySelector('.setting-row .setting-copy p')?.textContent;
    expect(meaning()).toBe(' 还没有选会话：灵感引擎不会写见解，「生成见解」只为在灵感信箱里选中的会话写。');
    expect(document.querySelector('.setting-row .setting-warning')).not.toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '选中的会话除外' }));
    expect(meaning()).toBe('为所有私聊写见解。');
    fireEvent.click(screen.getAllByRole('checkbox')[0]);
    expect(meaning()).toBe('为选中的 1 个以外的所有私聊写见解。');
  });
});
