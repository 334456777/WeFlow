// 设置的「命令控制台」分组（#217）：CLI 工具在下面的命令控制台里打开它们的命令。
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { App } from '../App';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); });

const HEALTH = { status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: __WEFLOW_WEB__.minBackendVersion, data: 'a', platform: 'windows' };

class Server {
  onerror: ((event: Event) => void) | null = null;
  private listeners = new Map<string, ((event: MessageEvent) => void)[]>();
  constructor(readonly url: string) {
    queueMicrotask(() => { if (!url.startsWith('/jobs/')) for (const listener of this.listeners.get('hello') ?? []) listener(new MessageEvent('hello', { data: JSON.stringify(HEALTH) })); });
  }
  addEventListener(type: string, listener: (event: MessageEvent) => void) { this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]); }
  close() {}
}

const json = (body: unknown) => new Response(JSON.stringify(body), { headers: { 'Content-Type': 'application/json' } });

/** `weflow serve` 写出的 `/openapi.json` 里这两个工具的命令。 */
const DOC = {
  paths: {
    '/db/test': { get: { operationId: 'db_test', tags: ['db'], summary: '打开数据库并显示概要', 'x-weflow-command': 'db test', parameters: [] } },
    '/image/auto-download/start': { post: {
      operationId: 'image_auto_download_start', tags: ['image'], summary: '开始自动下载原图', 'x-weflow-command': 'image auto-download start', parameters: [],
    } },
    '/chat/sessions': { get: { operationId: 'chat_sessions', tags: ['chat'], summary: '会话列表', 'x-weflow-command': 'chat sessions', parameters: [] } },
  },
};

describe('the CLI tools of the settings (#217)', () => {
  it('lists each tool with its command, and opens its form in the console below', async () => {
    vi.stubGlobal('EventSource', Server);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => (url === '/openapi.json' ? json(DOC) : json({ success: true, data: [] }))));
    render(<App />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    fireEvent.click(within(screen.getByRole('navigation', { name: '设置分组' })).getByRole('button', { name: /^命令控制台/ }));
    // 设置的分组，里面是工具和同名的命令控制台
    const [section, commandConsole] = screen.getAllByRole('region', { name: '命令控制台' });
    expect(section.contains(commandConsole)).toBe(true);
    await waitFor(() => expect(within(section).getByRole('list', { name: '命令' })).toBeTruthy());
    const tools = Array.from(section.querySelectorAll('.advanced-tools .setting-row'), row => row.textContent);
    expect(tools).toEqual([
      '打开数据库用当前档案的目录和密钥打开数据库，显示概要。weflow db test在控制台打开',
      '原图自动下载微信下载聊天图片时改为下载原图，只支持 Windows。weflow image auto-download start在控制台打开',
    ]);
    expect(within(section).queryByRole('form')).toBeNull();

    const open = within(section).getAllByRole('button', { name: '在控制台打开' });
    fireEvent.click(open[1]);
    expect(await within(section).findByRole('form', { name: '运行 image auto-download start' })).toBeTruthy();
    expect(within(section).getByRole('button', { name: /image auto-download start/ }).getAttribute('aria-pressed')).toBe('true');
    // 它是 POST：可以作为任务运行
    expect(within(section).getByRole<HTMLInputElement>('checkbox', { name: '作为任务运行' }).checked).toBe(false);

    fireEvent.click(open[0]);
    const form = await within(section).findByRole('form', { name: '运行 db test' });
    expect(within(form).getByText('这条命令没有参数。')).toBeTruthy();
    expect(within(form).queryByRole('checkbox', { name: '作为任务运行' })).toBeNull();
    // 再按同一个工具仍打开它，不会因为已经选过而没有反应
    fireEvent.click(within(section).getByRole('button', { name: /chat sessions/ }));
    fireEvent.click(open[0]);
    expect(await within(section).findByRole('form', { name: '运行 db test' })).toBeTruthy();
  });
});
