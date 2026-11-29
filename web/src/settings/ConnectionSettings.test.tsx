// 设置的「连接状态」和侧栏底部的连接（#214、#221）：每种状态的说法、服务端的运行方式，以及这个标签页的令牌。
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { Backend, Health } from '../api/backend';
import { setToken } from '../api/client';
import { Connection } from '../shell/Connection';
import { ConnectionSettings } from './ConnectionSettings';

afterEach(() => { cleanup(); setToken(null); vi.useRealTimers(); });

const HEALTH: Health = { status: 'ok', apiVersion: '4', version: '7.0.0', data: 'a' };

/** 设置里 weflow serve 那一组的状态、说明和它旁边的字，以及运行方式。 */
function shown(backend: Backend) {
  render(<ConnectionSettings backend={backend} recheck={() => {}} />);
  const group = document.querySelector('.settings-group')!;
  const [state, running] = Array.from(group.querySelectorAll('.setting-row'));
  const result = {
    state: state.querySelector('h4')?.textContent, text: state.querySelector('.setting-copy p')?.textContent,
    side: state.querySelector('.setting-control')?.textContent, running: running?.querySelector('p')?.textContent,
    warning: group.querySelector('.setting-warning')?.textContent,
    // 侧栏底部悬停时的说明
    badge: render(<Connection backend={backend} realtime={false} />).container.querySelector('.connection')?.getAttribute('title'),
  };
  cleanup();
  return result;
}

describe('the connection in the settings (#214)', () => {
  it('says in a sentence what the state means, or the version once the server has said it', () => {
    expect(shown({ state: 'checking' })).toMatchObject({ state: '正在连接', text: '正在检查 weflow serve。', badge: '正在检查 weflow serve。' });
    expect(shown({ state: 'offline' })).toMatchObject({ state: '未连接', text: '没有找到 weflow serve，请先运行 weflow serve。' });
    expect(shown({ state: 'offline', held: true })).toMatchObject({
      state: '已断开', text: '与 weflow serve 的连接断开了，正在重新连接；页面上是断开前读到的记录。', side: undefined,
    });
    expect(shown({ state: 'unauthorized', health: HEALTH })).toMatchObject({
      state: '需要令牌', text: 'weflow 7.0.0 · API 4', side: '适用于这个网页', badge: 'weflow serve 在运行，但拒绝了这个标签页的令牌。',
    });
    expect(shown({ state: 'incompatible', health: { ...HEALTH, apiVersion: '3', version: '6.0.0' }, reason: 'weflow serve 的 API 版本是 3，这个网页需要 4', advice: '请升级 weflow' })).toMatchObject({
      state: '版本不兼容', text: 'weflow 6.0.0 · API 3', side: '不适用于这个网页',
      warning: 'weflow serve 的 API 版本是 3，这个网页需要 4。请升级 weflow', badge: 'weflow serve 的 API 版本是 3，这个网页需要 4。',
    });
    expect(shown({ state: 'ready', health: HEALTH })).toMatchObject({ state: '已连接', text: 'weflow 7.0.0 · API 4', side: '适用于这个网页', badge: '已连接 weflow serve。' });
  });

  it('says how the server runs, with what it gives of it', () => {
    expect(shown({ state: 'ready', health: { ...HEALTH, limits: { maxTasks: 2, maxReads: 8, maxMedia: 4 }, insight: true } }).running)
      .toBe('同时运行任务 2 个 · 读取 8 个 · 媒体解码 4 个 · 灵感引擎已开启');
    expect(shown({ state: 'ready', health: { ...HEALTH, limits: { maxTasks: 1 } } }).running).toBe('同时运行任务 1 个');
    expect(shown({ state: 'ready', health: { ...HEALTH, insight: false } }).running).toBe('灵感引擎未开启');
    // 较早的服务端什么都不说
    expect(shown({ state: 'ready', health: HEALTH }).running).toBeUndefined();
  });

  it('says whether this tab keeps a token, clears it, and follows a token set elsewhere', () => {
    render(<ConnectionSettings backend={{ state: 'unauthorized', health: HEALTH }} recheck={() => {}} />);
    const note = () => document.querySelectorAll('.settings-group')[1].querySelector('.settings-group-head p')?.textContent;
    expect(note()).toBe('没有保存令牌：从 weflow serve 启动时给出的地址打开网页，可自动连接。粘贴的令牌只保存在这个标签页里。');
    expect(screen.queryByRole('button', { name: '清除' })).toBeNull();
    act(() => setToken('t0ken'));
    expect(note()).toBe('这个标签页保存了令牌，关闭后清除。');
    fireEvent.click(screen.getByRole('button', { name: '清除' }));
    expect(sessionStorage.getItem('weflow.token')).toBeNull();
    expect(note()).toMatch(/^没有保存令牌/);
    expect(screen.queryByRole('button', { name: '清除' })).toBeNull();
  });

  it('asks for another check when pressed', () => {
    const recheck = vi.fn();
    render(<ConnectionSettings backend={{ state: 'offline' }} recheck={recheck} />);
    fireEvent.click(screen.getByRole('button', { name: '重新检测' }));
    expect(recheck).toHaveBeenCalledTimes(1);
  });
});

describe('the connection at the foot of the sidebar (#221)', () => {
  it('fades once it has stayed connected for 3 s, and shows again at once when the state changes', () => {
    vi.useFakeTimers();
    const { container, rerender } = render(<Connection backend={{ state: 'ready', health: HEALTH }} realtime />);
    const badge = () => container.querySelector('.connection')!;
    expect(badge().textContent).toBe('实时');
    act(() => { vi.advanceTimersByTime(2999); });
    expect(badge().classList.contains('quiet')).toBe(false);
    act(() => { vi.advanceTimersByTime(1); });
    expect(badge().classList.contains('quiet')).toBe(true);
    rerender(<Connection backend={{ state: 'offline', held: true }} realtime />);
    expect(badge().classList.contains('quiet')).toBe(false);
    expect(badge().textContent).toBe('已断开');
    // 回来之后又要等满 3 秒；不接收实时消息时写「已连接」
    rerender(<Connection backend={{ state: 'ready', health: HEALTH }} realtime={false} />);
    expect(badge().textContent).toBe('已连接');
    act(() => { vi.advanceTimersByTime(1000); });
    expect(badge().classList.contains('quiet')).toBe(false);
  });
});
