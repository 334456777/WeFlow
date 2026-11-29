import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { ServeOptions } from './ServeOptions';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });

function serve(saved: Record<string, unknown>, refuse?: string) {
  const calls: { method: string; url: string; body?: unknown }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    const body = init?.body ? JSON.parse(String(init.body)) : undefined;
    calls.push({ method, url, body });
    if (url.startsWith('/api/config/get')) return ok(saved[new URL(url, 'http://x').searchParams.get('key')!] ?? null);
    if (refuse && body?.key === refuse) return json({ success: false, error: { code: 'invalid_arguments', message: `invalid value for ${refuse}` } }, 400);
    return ok({});
  }));
  return calls;
}

describe('the options weflow serve starts with (#406)', () => {
  it('saves only what changed, a default as nothing, and warns of an address beyond this machine', async () => {
    const calls = serve({ serve_port: 8080, serve_open_browser: false });
    render(<ServeOptions onAi={() => {}} />);
    await act(async () => {});
    expect((screen.getByPlaceholderText('18108') as HTMLInputElement).value).toBe('8080');
    const browser = screen.getByRole('checkbox', { name: '启动时在浏览器中打开网页' }) as HTMLInputElement;
    expect(browser.checked).toBe(false);
    const save = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);

    fireEvent.change(screen.getByPlaceholderText('127.0.0.1'), { target: { value: '0.0.0.0' } });
    expect(screen.getByText('监听本机以外的地址时，持有令牌的人可以在这台机器上运行任何 weflow 命令。')).toBeTruthy();
    fireEvent.change(screen.getByPlaceholderText('18108'), { target: { value: '' } });
    fireEvent.click(browser);
    fireEvent.click(screen.getByRole('checkbox', { name: '运行灵感引擎' }));
    fireEvent.click(save);
    await act(async () => {});
    expect(calls.filter(c => c.method !== 'GET')).toEqual([
      { method: 'PUT', url: '/config/set', body: { key: 'serve_host', value: '0.0.0.0' } },
      { method: 'DELETE', url: '/config/unset?key=serve_port', body: undefined },
      { method: 'DELETE', url: '/config/unset?key=serve_open_browser', body: undefined },
      { method: 'PUT', url: '/config/set', body: { key: 'serve_insight', value: 'true' } },
    ]);
    expect(screen.getByText('已保存，重启 weflow serve 后生效。')).toBeTruthy();
    expect(save.disabled).toBe(true);
  });

  it('reads and writes the image auto-download whitelist as a JSON array', async () => {
    const calls = serve({ auto_download_whitelist: ['a', 'b'] });
    render(<ServeOptions onAi={() => {}} />);
    await act(async () => {});
    const field = screen.getByPlaceholderText('会话 ID，用逗号分隔') as HTMLInputElement;
    expect(field.value).toBe('a,b');
    fireEvent.change(field, { target: { value: 'a, b ,c' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(calls.filter(c => c.method !== 'GET')).toEqual([
      { method: 'PUT', url: '/config/set', body: { key: 'auto_download_whitelist', value: '["a","b","c"]' } },
    ]);
    fireEvent.change(field, { target: { value: '' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(calls.filter(c => c.method !== 'GET').at(-1)).toEqual({ method: 'DELETE', url: '/config/unset?key=auto_download_whitelist', body: undefined });
  });

  it('checks the numbers, and shows what the server refused', async () => {
    serve({}, 'serve_host');
    render(<ServeOptions onAi={() => {}} />);
    await act(async () => {});
    const save = screen.getByRole('button', { name: '保存' }) as HTMLButtonElement;
    fireEvent.change(screen.getByPlaceholderText('1'), { target: { value: '0' } });
    expect(screen.getByText('要填 1 到 65535 的整数。')).toBeTruthy();
    expect(save.disabled).toBe(true);
    fireEvent.change(screen.getByPlaceholderText('1'), { target: { value: '2' } });
    fireEvent.change(screen.getByPlaceholderText('127.0.0.1'), { target: { value: 'localhost' } });
    fireEvent.click(save);
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('invalid value for serve_host');
  });

  it('keeps what was saved before the server refused one, and saves only the rest when tried again', async () => {
    const writes: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith('/api/config/get')) return ok(null);
      const { key, value } = JSON.parse(String(init?.body)) as { key: string; value: string };
      writes.push(key + '=' + value);
      // 这台机器上 9000 端口已被占用
      if (key === 'serve_port' && value === '9000') return json({ success: false, error: { code: 'invalid_arguments', message: '端口 9000 已被占用' } }, 400);
      return ok({});
    }));
    render(<ServeOptions onAi={() => {}} />);
    await act(async () => {});
    // 监听地址在端口之前保存
    fireEvent.change(screen.getByPlaceholderText('127.0.0.1'), { target: { value: 'localhost' } });
    fireEvent.change(screen.getByPlaceholderText('18108'), { target: { value: '9000' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('端口 9000 已被占用');
    expect(writes).toEqual(['serve_host=localhost', 'serve_port=9000']);
    fireEvent.change(screen.getByPlaceholderText('18108'), { target: { value: '9001' } });
    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await act(async () => {});
    expect(writes).toEqual(['serve_host=localhost', 'serve_port=9000', 'serve_port=9001']);
    expect(screen.getByText('已保存，重启 weflow serve 后生效。')).toBeTruthy();
  });

  it('says why the options could not be read, without a form to save', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: false, error: { code: 'config_error', message: '配置文件不是有效的 JSON' } }, 500)));
    render(<ServeOptions onAi={() => {}} />);
    expect(screen.getByLabelText('正在读取启动选项').getAttribute('aria-busy')).toBe('true');
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('配置文件不是有效的 JSON');
    expect(screen.queryByRole('button', { name: '保存' })).toBeNull();
    expect(screen.queryByPlaceholderText('127.0.0.1')).toBeNull();
  });
});
