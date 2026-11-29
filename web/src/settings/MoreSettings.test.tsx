import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { CacheSetting } from './MoreSettings';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const ok = (data: unknown) => json({ success: true, data });

function serve(answer: (method: string, url: string) => Response | undefined) {
  const calls: { method: string; url: string; body?: unknown }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    calls.push({ method, url, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    return answer(method, url) ?? ok({});
  }));
  return calls;
}

describe('settings', () => {
  it('lists the cache by part, and clears one after showing what goes', async () => {
    let images = 3 * 1024 * 1024;
    const calls = serve((_method, url) => {
      if (url === '/api/cache/list') return ok([{ part: 'images', paths: ['C:/c/Images'], bytes: images, files: 12 }, { part: 'voices', paths: ['C:/c/Voices'], bytes: 0, files: 0 }]);
      if (url === '/cache/clear?images=true&dry-run=true') return ok({ dryRun: true, paths: [{ path: 'C:/c/Images', bytes: images }], bytes: images, profileKeys: [] });
      if (url === '/cache/clear?images=true&yes=true') { images = 0; return ok({ removedPaths: ['C:/c/Images'], freedBytes: 3 }); }
    });
    render(<CacheSetting />);
    await act(async () => {});
    expect(document.querySelector('.cache-list')?.textContent).toContain('3.0 MB · 12 个文件');
    expect((screen.getByRole('button', { name: '清理语音' }) as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: '清理图片' }));
    await act(async () => {});
    const plan = screen.getByRole('group', { name: '将要清理的内容' });
    expect(plan.textContent).toContain('C:/c/Images');
    // 显示在按下的按钮那一行下面，而不是整个列表后面（#346）
    expect(plan.closest('li')).toBe(screen.getByRole('button', { name: '清理图片' }).closest('li'));
    expect(calls.some(c => c.url.includes('yes=true'))).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: '确认清理' }));
    await act(async () => {});
    expect(calls.filter(c => c.url.startsWith('/cache/clear')).map(c => c.method + ' ' + c.url)).toEqual([
      'DELETE /cache/clear?images=true&dry-run=true', 'DELETE /cache/clear?images=true&yes=true',
    ]);
    expect(document.querySelector('.cache-list')?.textContent).toContain('图片');
    expect(screen.getByText(/^已清理图片/).closest('li')).toBe(screen.getByRole('button', { name: '清理图片' }).closest('li'));
    expect((screen.getByRole('button', { name: '清理图片' }) as HTMLButtonElement).disabled).toBe(true);
  });

  it('says so under the list when the cache cannot be read', async () => {
    serve(() => json({ success: false, error: { code: 'runtime_error', message: '缓存目录拒绝访问' } }, 500));
    render(<CacheSetting />);
    expect(screen.getByLabelText('正在读取缓存').getAttribute('aria-busy')).toBe('true');
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toBe('缓存目录拒绝访问');
    expect(document.querySelectorAll('.cache-list li')).toHaveLength(0);
    expect(screen.getByText('共 0 B')).toBeTruthy();
  });

  it('says why under the part when what goes cannot be read, or clearing it fails, and keeps it', async () => {
    let answered = 0;
    const calls = serve((_method, url) => {
      if (url === '/api/cache/list') return ok([{ part: 'voices', paths: ['C:/c/Voices'], bytes: 2048, files: 3 }, { part: 'sns', paths: ['C:/c/Sns'], bytes: 4096, files: 5 }]);
      if (url === '/cache/clear?voices=true&dry-run=true') return json({ success: false, error: { code: 'runtime_error', message: '语音缓存正在被另一个命令使用' } }, 409);
      if (url === '/cache/clear?sns=true&dry-run=true') return ok({ dryRun: true, paths: [{ path: 'C:/c/Sns', bytes: 4096 }], bytes: 4096, profileKeys: [] });
      if (url === '/cache/clear?sns=true&yes=true') { answered += 1; return json({ success: false, error: { code: 'runtime_error', message: '有文件正被占用' } }, 500); }
    });
    render(<CacheSetting />);
    await act(async () => {});
    const row = (title: string) => screen.getByRole('button', { name: '清理' + title }).closest('li')!;
    fireEvent.click(screen.getByRole('button', { name: '清理语音' }));
    await act(async () => {});
    expect(row('语音').querySelector('[role="alert"]')?.textContent).toBe('语音缓存正在被另一个命令使用');
    expect(screen.queryByRole('group', { name: '将要清理的内容' })).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: '清理朋友圈' }));
    await act(async () => {});
    // 换了一部分：上一部分的提示不再显示
    expect(row('语音').querySelector('[role="alert"]')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '确认清理' }));
    await act(async () => {});
    expect(answered).toBe(1);
    expect(row('朋友圈').querySelector('[role="alert"]')?.textContent).toBe('有文件正被占用');
    // 没清理成功：清单还在，大小不变，也没有重新读取
    expect(screen.getByRole('group', { name: '将要清理的内容' }).closest('li')).toBe(row('朋友圈'));
    expect(row('朋友圈').querySelector('.cache-size')?.textContent).toBe('4.0 KB · 5 个文件');
    expect(calls.filter(c => c.url === '/api/cache/list')).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: '取消' }));
    expect(screen.queryByRole('group', { name: '将要清理的内容' })).toBeNull();
  });
});
