import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { DOC } from '../api/console.fixture';
import { setLang } from '../i18n';
import { CommandConsole } from './CommandConsole';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.useRealTimers(); });

const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json', ...headers } });

function serve() {
  const calls: { method: string; url: string; body?: unknown; prefer?: string }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const headers = (init?.headers ?? {}) as Record<string, string>;
    calls.push({ method: init?.method ?? 'GET', url, body: init?.body ? JSON.parse(String(init.body)) : undefined, prefer: headers.Prefer });
    if (url === '/openapi.json') return json(DOC);
    // `?std=in` 直接回答命令行本身，不包在 `{success, data}` 里
    if (url.includes('std=in')) return json({ argv: ['weflow', '--json', 'chat', 'messages', '--session-id', 'wxid_a'], stdin: null });
    if (url.startsWith('/chat/messages')) return json({ success: true, data: [{ localId: 1 }] }, 200, { 'X-WeFlow-Exit-Code': '0' });
    if (url.startsWith('/export/contacts')) return json({ success: true, data: { id: 'j1', status: 'queued', command: ['weflow', 'export', 'contacts'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null } }, 202);
    return json({ success: true, data: [] });
  }));
  return calls;
}

describe('CommandConsole', () => {
  it('lists the commands by tag, finds them by words, and runs one from its form', async () => {
    const calls = serve();
    render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    const list = screen.getByRole('list', { name: '命令' });
    expect(Array.from(list.querySelectorAll('h4'), h => h.textContent)).toEqual(['chat', 'export', 'lang']);
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索命令' }), { target: { value: '导出 通讯录' } });
    expect(Array.from(list.querySelectorAll('.command-item code'), c => c.textContent)).toEqual(['export contacts']);
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索命令' }), { target: { value: '' } });

    fireEvent.click(within(list).getByRole('button', { name: /chat messages/ }));
    const form = screen.getByRole('form', { name: '运行 chat messages' });
    // 先显示缺了什么，填好后显示等价的命令行
    expect(within(form).getByLabelText('等价的命令行').textContent).toBe('请填写 session-id。');
    expect((within(form).getByRole('button', { name: '运行' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.change(within(form).getByLabelText(/session-id/), { target: { value: 'wxid_a' } });
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 300)); });
    expect(within(form).getByLabelText('等价的命令行').textContent).toBe('weflow --json chat messages --session-id wxid_a');
    expect(calls.some(c => c.url === '/chat/messages?session-id=wxid_a&std=in')).toBe(true);

    fireEvent.click(within(form).getByRole('button', { name: '运行' }));
    await act(async () => {});
    const answer = screen.getByLabelText('运行结果');
    expect(answer.textContent).toContain('HTTP 200');
    expect(answer.textContent).toContain('退出码 0');
    expect(answer.querySelector('pre')?.textContent).toContain('"localId": 1');
  });

  it('offers to leave out a choice, naming its default in the page\'s language', async () => {
    const doc = { paths: { '/chat/export': { get: {
      operationId: 'chat_export', tags: ['chat'], summary: '导出', 'x-weflow-command': 'chat export',
      parameters: [
        { name: 'format', in: 'query', schema: { type: 'string', enum: ['html', 'json'], default: 'html' } },
        { name: 'order', in: 'query', schema: { type: 'string', enum: ['asc', 'desc'] } },
      ],
    } } } };
    vi.stubGlobal('fetch', vi.fn(async () => json(doc)));
    const { rerender } = render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    rerender(<CommandConsole pick="chat export" onPicked={() => {}} />);
    await act(async () => {});
    const form = screen.getByRole('form', { name: '运行 chat export' });
    const first = (name: RegExp) => (within(form).getByLabelText(name) as HTMLSelectElement).options[0].textContent;
    expect(first(/^format/)).toBe('（默认：html）');
    expect(first(/^order/)).toBe('（默认）');
    await setLang('en');
    try {
      rerender(<CommandConsole pick={null} onPicked={() => {}} />);
      expect(first(/^format/)).toBe('(default: html)');
      expect(first(/^order/)).toBe('(default)');
    } finally {
      await setLang('zh');
    }
  });

  it('runs a command that writes a file as a job', async () => {
    const calls = serve();
    const onPicked = vi.fn();
    const { rerender } = render(<CommandConsole pick={null} onPicked={onPicked} />);
    await act(async () => {});
    rerender(<CommandConsole pick="export contacts" onPicked={onPicked} />);
    await act(async () => {});
    expect(onPicked).toHaveBeenCalled();
    const form = screen.getByRole('form', { name: '运行 export contacts' });
    expect((within(form).getByRole('checkbox', { name: '作为任务运行' }) as HTMLInputElement).checked).toBe(true);
    fireEvent.change(within(form).getByLabelText(/^out/), { target: { value: 'contacts.json' } });
    fireEvent.click(within(form).getByRole('button', { name: '加入任务' }));
    await act(async () => {});
    expect(calls.find(c => c.url.startsWith('/export/contacts?return=file'))).toMatchObject({ method: 'POST', prefer: 'respond-async', body: { out: 'contacts.json' } });
    expect(within(form).getByText(/已加入任务中心/)).toBeTruthy();
  });

  it('lists a command whose method follows its parameters once for each method, each with its own form', async () => {
    serve();
    render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    const items = screen.getAllByRole('button', { name: /chat group-hint/ });
    expect(items.map(item => item.querySelector('.command-method')?.textContent)).toEqual(['GET', 'PUT']);
    fireEvent.click(items[1]);
    const form = screen.getByRole('form', { name: '运行 chat group-hint' });
    expect(form.querySelector('.badge')?.textContent).toBe('PUT');
    expect(within(form).getByLabelText('等价的命令行').textContent).toBe('请填写 chatroom-id。 请填写 set。');
    fireEvent.click(items[0]);
    expect(screen.getByRole('form', { name: '运行 chat group-hint' }).querySelector('.badge')?.textContent).toBe('GET');
    expect(within(screen.getByRole('form', { name: '运行 chat group-hint' })).getByLabelText('等价的命令行').textContent).toBe('请填写 chatroom-id。');
  });

  it('shows only the start of a very long answer, and says how long it is', async () => {
    const rows = Array.from({ length: 6000 }, (_, i) => ({ localId: i, parsedContent: '一条很长的消息'.repeat(4) }));
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      if (url === '/openapi.json') return json(DOC);
      if (url.includes('std=in')) return json({ argv: ['weflow', '--json', 'chat', 'messages'], stdin: null });
      return json({ success: true, data: rows });
    }));
    render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    fireEvent.click(screen.getAllByRole('button', { name: /chat messages/ })[0]);
    const form = screen.getByRole('form', { name: '运行 chat messages' });
    fireEvent.change(within(form).getByLabelText(/session-id/), { target: { value: 'wxid_a' } });
    fireEvent.click(within(form).getByRole('button', { name: '运行' }));
    await act(async () => {});
    const length = JSON.stringify({ success: true, data: rows }, null, 2).length;
    expect(screen.getByLabelText('运行结果').querySelector('pre')?.textContent).toHaveLength(200_000);
    expect(screen.getByText(`只显示前 200,000 个字符，共 ${length.toLocaleString('zh-CN')} 个。`)).toBeTruthy();
  });

  it('stops waiting for an answer that does not come, and says why a job did not start', async () => {
    const signals: AbortSignal[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url === '/openapi.json') return json(DOC);
      if (url.includes('std=in')) return json({ argv: ['weflow', 'x'], stdin: null });
      if (url.startsWith('/chat/messages')) {
        signals.push(init!.signal!);
        return new Promise<Response>((_resolve, reject) => init!.signal!.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError'))));
      }
      if (url.startsWith('/export/contacts')) return json({ success: false, error: { code: 'busy', message: '同时运行的任务太多了，等一个结束再试。' } }, 429);
      return json({ success: true, data: [] });
    }));
    render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    fireEvent.click(screen.getAllByRole('button', { name: /chat messages/ })[0]);
    const form = screen.getByRole('form', { name: '运行 chat messages' });
    fireEvent.change(within(form).getByLabelText(/session-id/), { target: { value: 'wxid_a' } });
    fireEvent.click(within(form).getByRole('button', { name: '运行' }));
    await act(async () => {});
    expect(within(form).getByRole<HTMLButtonElement>('button', { name: '正在运行' }).disabled).toBe(true);
    fireEvent.click(within(form).getByRole('button', { name: '不再等待' }));
    await act(async () => {});
    expect(signals[0].aborted).toBe(true);
    // 是自己不再等的：不说没有收到回复
    expect(within(form).queryByRole('alert')).toBeNull();
    expect(within(form).queryByRole('button', { name: '不再等待' })).toBeNull();
    expect(within(form).getByRole('button', { name: '运行' })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /export contacts/ }));
    const job = screen.getByRole('form', { name: '运行 export contacts' });
    fireEvent.change(within(job).getByLabelText(/^out/), { target: { value: 'contacts.json' } });
    fireEvent.click(within(job).getByRole('button', { name: '加入任务' }));
    await act(async () => {});
    expect(within(job).getByRole('alert').textContent).toBe('同时运行的任务太多了，等一个结束再试。');
  });

  it('says why the commands could not be read, and reads them again', async () => {
    let status = 401;
    vi.stubGlobal('fetch', vi.fn(async (url: string) => (url === '/openapi.json' && status !== 200 ? new Response('', { status }) : json(DOC))));
    render(<CommandConsole pick={null} onPicked={() => {}} />);
    await act(async () => {});
    // 读取 `/openapi.json` 的代码自己写的原因
    expect(screen.getByRole('alert').textContent).toContain('令牌不对，读不到命令列表。');
    status = 503;
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toContain('读不到命令列表（HTTP 503）。');
    status = 200;
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    await act(async () => {});
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByRole('list', { name: '命令' })).toBeTruthy();
  });
});
