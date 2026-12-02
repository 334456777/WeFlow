// 设置里的未识别内容（#1533）：报告的全文原样显示，复制它，链接只由用户点开；示例的报告不能提交。
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from '#test';
import { App } from '../App';
import type { Unrecognized } from '../api/unrecognized';
import { UnrecognizedReport } from './UnrecognizedReport';
import type { UnrecognizedState } from './useUnrecognized';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); localStorage.clear(); sessionStorage.clear(); });

const SAMPLES = JSON.parse(readFileSync(new URL('../../contract/samples.json', import.meta.url), 'utf8')) as { UnrecognizedSummary: Unrecognized[] };
const [none, met] = SAMPLES.UnrecognizedSummary;
const report = met.report!;

function show(state: Partial<UnrecognizedState> = {}, sample = false) {
  const full: UnrecognizedState = { found: met, failed: false, prompting: true, dismiss: vi.fn(), reload: vi.fn(), ...state };
  const { rerender } = render(<UnrecognizedReport state={full} sample={sample} />);
  return { ...full, rerender: (next: Partial<UnrecognizedState>) => rerender(<UnrecognizedReport state={{ ...full, ...next }} sample={sample} />) };
}

/** 换掉浏览器的剪贴板；返回写进去的文字。 */
function clipboard(write?: (text: string) => Promise<void>): string[] {
  const copied: string[] = [];
  vi.stubGlobal('navigator', Object.create(navigator, {
    clipboard: { value: write ? { writeText: write } : { writeText: async (text: string) => { copied.push(text); } } },
  }));
  return copied;
}

describe('the report of what was not recognized (#1533)', () => {
  it('shows the whole text the server wrote, copies it, and links to the issue it filled in', async () => {
    const copied = clipboard();
    const { reload } = show();
    expect(reload).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText('报告的全文').textContent).toBe(report.body);
    expect(screen.getByText('4 种')).toBeTruthy();
    const link = screen.getByRole('link', { name: '在 GitHub 上提交' });
    expect([link.getAttribute('href'), link.getAttribute('target'), link.getAttribute('rel')]).toEqual([report.url, '_blank', 'noopener noreferrer']);
    fireEvent.click(screen.getByRole('button', { name: '复制全文' }));
    await act(async () => {});
    expect(copied).toEqual([report.body]);
    expect(screen.getByText('已复制报告的全文。')).toBeTruthy();
    // 这份报告的链接截断了
    expect(screen.getByRole('note').textContent).toContain('粘贴');
  });

  it('says how to copy when the browser does not allow it', async () => {
    clipboard(async () => { throw new DOMException('denied', 'NotAllowedError'); });
    show({ found: { ...met, report: { ...report, truncated: false } } });
    expect(screen.queryByRole('note')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '复制全文' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('浏览器不允许复制，请在报告里选中全文再复制。');
  });

  it('stops the prompt when told to, and keeps the report there', () => {
    const { dismiss, rerender } = show();
    fireEvent.click(screen.getByRole('button', { name: '不再提示' }));
    expect(dismiss).toHaveBeenCalledTimes(1);
    rerender({ prompting: false });
    expect(screen.queryByRole('button', { name: '不再提示' })).toBeNull();
    expect(screen.getByText('不再提示这些内容，出现别的未识别内容时再提示。')).toBeTruthy();
    expect(screen.getByLabelText('报告的全文')).toBeTruthy();
  });

  it('is not to be submitted when it is a sample, or when its link is no web page', () => {
    show({}, true);
    expect(screen.queryByRole('link')).toBeNull();
    expect((screen.getByRole('button', { name: '在 GitHub 上提交' }) as HTMLButtonElement).disabled).toBe(true);
    cleanup();
    show({ found: { ...met, report: { ...report, url: 'javascript:alert(1)' } } });
    expect(screen.queryByRole('link')).toBeNull();
  });

  it('says when there is nothing, while it is read, and when it cannot be read', () => {
    show({ found: none, prompting: false });
    expect(screen.getByText('没有未识别的内容')).toBeTruthy();
    cleanup();
    show({ found: null });
    expect(screen.getByLabelText('正在读取未识别的内容')).toBeTruthy();
    cleanup();
    const { reload } = show({ found: null, failed: true });
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    expect(reload).toHaveBeenCalledTimes(2);
  });
});

const HEALTH = { status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: __WEFLOW_WEB__.minBackendVersion, data: 'a', platform: 'linux' };

class Server {
  onerror: ((event: Event) => void) | null = null;
  private listeners = new Map<string, ((event: MessageEvent) => void)[]>();
  constructor(readonly url: string) {
    queueMicrotask(() => { if (!url.startsWith('/jobs/')) for (const listener of this.listeners.get('hello') ?? []) listener(new MessageEvent('hello', { data: JSON.stringify(HEALTH) })); });
  }
  addEventListener(type: string, listener: (event: MessageEvent) => void) { this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]); }
  close() {}
}

describe('the mark in the navigation (#1533)', () => {
  it('points to the settings and their section, and goes once the prompt is dismissed', async () => {
    vi.stubGlobal('EventSource', Server);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => new Response(JSON.stringify({ success: true, data: url === '/db/unrecognized' ? met : [] }), { headers: { 'Content-Type': 'application/json' } })));
    render(<App />);
    await act(async () => {});
    const settings = screen.getByRole('button', { name: '设置' });
    expect(settings.querySelector('.nav-mark')).toBeNull();
    fireEvent.click(settings);
    const nav = within(screen.getByRole('navigation', { name: '设置分组' }));
    fireEvent.click(nav.getByRole('button', { name: /^未识别的内容/ }));
    await act(async () => {});
    const row = nav.getByRole('button', { name: /^未识别的内容/ });
    expect(row.textContent).toBe('未识别的内容4 种');
    expect(row.querySelector('.nav-mark')).toBeTruthy();
    expect(settings.querySelector('.nav-mark')).toBeTruthy();
    expect(settings.getAttribute('aria-description')).toBe('有未识别的内容');
    expect(settings.title).toBe('设置：有未识别的内容');
    const section = within(screen.getByRole('region', { name: '未识别的内容' }));
    // 预览就是服务端写的报告，别处来的文字不会进来
    expect(section.getByLabelText('报告的全文').textContent).toBe(report.body);
    fireEvent.click(section.getByRole('button', { name: '不再提示' }));
    expect(document.querySelector('.nav-mark')).toBeNull();
    expect(settings.getAttribute('aria-description')).toBeNull();
  });
});
