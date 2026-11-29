// 侧栏的收起（#130）：用按钮收起并记在这个浏览器里，窗口较窄时总是收起、没有按钮。
import { act, cleanup, render, renderHook, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { Sidebar, useSidebarFold } from './Sidebar';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); localStorage.clear(); });

/** 浏览器按窗口的宽度回答媒体查询；`resize` 改变宽度并通知监听的查询。 */
function windowOf(width: number) {
  const lists: { query: string; list: { matches: boolean }; listeners: (() => void)[] }[] = [];
  const matches = (query: string) => { const max = /max-width: (\d+)px/.exec(query); return max ? width <= Number(max[1]) : false; };
  vi.stubGlobal('matchMedia', (query: string) => {
    const entry = { query, listeners: [] as (() => void)[], list: { matches: matches(query) } };
    lists.push(entry);
    return Object.assign(entry.list, {
      media: query,
      addEventListener: (_type: string, listener: () => void) => entry.listeners.push(listener),
      removeEventListener: (_type: string, listener: () => void) => { entry.listeners = entry.listeners.filter(l => l !== listener); },
    });
  });
  return {
    resize(to: number) {
      width = to;
      act(() => { for (const entry of lists) { entry.list.matches = matches(entry.query); entry.listeners.forEach(listener => listener()); } });
    },
  };
}

describe('the fold of the sidebar (#130)', () => {
  it('folds in a narrow window whatever was chosen, and goes back to the choice once it is wide again', () => {
    const screenOf = windowOf(1400);
    const { result } = renderHook(() => useSidebarFold());
    expect(result.current).toMatchObject({ folded: false, narrow: false });
    screenOf.resize(1000);
    expect(result.current).toMatchObject({ folded: true, narrow: true });
    screenOf.resize(1400);
    act(() => result.current.toggle());
    expect(result.current.folded).toBe(true);
    expect(localStorage.getItem('weflow.sidebar')).toBe('folded');
    act(() => result.current.toggle());
    expect(localStorage.getItem('weflow.sidebar')).toBe('open');
    expect(result.current.folded).toBe(false);
  });

  it('keeps the choice for the page only when the browser keeps nothing', () => {
    windowOf(1400);
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new DOMException('blocked', 'SecurityError'); });
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new DOMException('blocked', 'SecurityError'); });
    const { result } = renderHook(() => useSidebarFold());
    expect(result.current.folded).toBe(false);
    act(() => result.current.toggle());
    expect(result.current.folded).toBe(true);
  });

  it('has no button to fold it while the window is narrow', () => {
    windowOf(1000);
    const fold = { folded: true, narrow: true, toggle: vi.fn() };
    const { rerender } = render(<Sidebar section="chat" onSelect={() => {}} fold={fold} backend={{ state: 'checking' }} realtime />);
    expect(screen.queryByRole('button', { name: '展开侧边栏' })).toBeNull();
    rerender(<Sidebar section="chat" onSelect={() => {}} fold={{ ...fold, narrow: false }} backend={{ state: 'checking' }} realtime />);
    expect(screen.getByRole('button', { name: '展开侧边栏' }).getAttribute('aria-expanded')).toBe('false');
  });
});
