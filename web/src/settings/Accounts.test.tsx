import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { Profile } from '../api/setup';
import { Accounts, AccountsSkeleton } from './Accounts';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const PROFILES: Profile[] = [
  { name: 'default', current: true, wxid: 'wxid_a', dbPath: 'D:/xwechat_files', decryptKey: true, imageKeys: true, aiKey: false, complete: true },
  { name: 'work', current: false, wxid: 'wxid_w', dbPath: null, decryptKey: false, imageKeys: false, aiKey: false, complete: false },
];

function serve() {
  const calls: { method: string; url: string; body?: unknown }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    calls.push({ method: init?.method ?? 'GET', url, body: init?.body ? JSON.parse(String(init.body)) : undefined });
    if (url.startsWith('/cache/clear-account?dry-run=true')) return json({ success: true, data: { dryRun: true, paths: [{ path: 'C:/weflow/cache/Images/wxid_a', bytes: 2048 }], bytes: 2048, profileKeys: ['db_path', 'wxid', 'decrypt_key'] } });
    return json({ success: true, data: {} });
  }));
  return calls;
}

describe('Accounts', () => {
  it('lists each profile with its account and state, and switches to another', async () => {
    const calls = serve();
    const onChanged = vi.fn();
    render(<Accounts profiles={PROFILES} onChanged={onChanged} onSetup={() => {}} />);
    const rows = Array.from(document.querySelectorAll('.account'), row => row.textContent);
    expect(rows).toEqual(['default当前wxid_aD:/xwechat_files已配置配置向导', 'workwxid_w还没有配置切换']);
    fireEvent.click(screen.getByRole('button', { name: '切换' }));
    await act(async () => {});
    expect(calls).toEqual([{ method: 'PUT', url: '/config/set', body: { key: 'current_profile', value: 'work' } }]);
    expect(onChanged).toHaveBeenCalled();
  });

  it('adds a profile with a new name, then opens the setup', async () => {
    const calls = serve();
    const onSetup = vi.fn();
    render(<Accounts profiles={PROFILES} onChanged={() => {}} onSetup={onSetup} />);
    fireEvent.click(screen.getByRole('button', { name: '添加账号' }));
    const field = screen.getByRole('textbox', { name: '新档案的名称' });
    const submit = screen.getByRole('button', { name: '添加并配置' }) as HTMLButtonElement;
    for (const [typed, why] of [['work', '已经有这个档案了。'], ['a.b', '档案名称只能包含文字、数字、- 和 _。']]) {
      fireEvent.change(field, { target: { value: typed } });
      expect(submit.disabled).toBe(true);
      expect(screen.getByText(why)).toBeTruthy();
    }
    fireEvent.change(field, { target: { value: ' 家里 ' } });
    fireEvent.click(submit);
    await act(async () => {});
    expect(calls).toEqual([{ method: 'PUT', url: '/config/set', body: { key: 'current_profile', value: '家里' } }]);
    expect(onSetup).toHaveBeenCalled();
  });

  it('shows what clearing the account removes before it does, and clears only when confirmed', async () => {
    const calls = serve();
    render(<Accounts profiles={PROFILES} onChanged={() => {}} onSetup={() => {}} />);
    fireEvent.click(screen.getByRole('button', { name: '清除账号数据' }));
    await act(async () => {});
    const plan = screen.getByRole('group', { name: '将要清除的内容' });
    expect(plan.textContent).toContain('共 2.0 KB');
    expect(plan.textContent).toContain('C:/weflow/cache/Images/wxid_a');
    expect(plan.textContent).toContain('db_path、wxid、decrypt_key');
    expect(calls.map(c => c.method + ' ' + c.url)).toEqual(['DELETE /cache/clear-account?dry-run=true']);
    fireEvent.click(screen.getByRole('button', { name: '确认清除' }));
    await act(async () => {});
    expect(calls.map(c => c.method + ' ' + c.url)).toEqual(['DELETE /cache/clear-account?dry-run=true', 'DELETE /cache/clear-account?yes=true']);
    expect(screen.queryByRole('group', { name: '将要清除的内容' })).toBeNull();
  });

  it('says why switching, adding or clearing did not happen, under the part it is about, and changes nothing', async () => {
    const failing: Record<string, string> = {
      'PUT /config/set': '配置文件被另一个程序占用',
      'DELETE /cache/clear-account?yes=true': '缓存目录拒绝访问',
    };
    let planned = false;
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      const key = (init?.method ?? 'GET') + ' ' + url;
      if (key === 'DELETE /cache/clear-account?dry-run=true') {
        if (!planned) { planned = true; return json({ success: false, error: { code: 'runtime_error', message: '读不了缓存目录' } }, 500); }
        return json({ success: true, data: { dryRun: true, paths: [], bytes: 0, profileKeys: ['db_path', 'wxid'] } });
      }
      return json({ success: false, error: { code: 'config_error', message: failing[key] } }, 500);
    }));
    const onChanged = vi.fn();
    const onSetup = vi.fn();
    render(<Accounts profiles={PROFILES} onChanged={onChanged} onSetup={onSetup} />);
    const [profiles, danger] = Array.from(document.querySelectorAll<HTMLElement>('.settings-group'));
    const alert = (group: HTMLElement) => group.querySelector('[role="alert"]')?.textContent;

    fireEvent.click(screen.getByRole('button', { name: '切换' }));
    await act(async () => {});
    expect(alert(profiles)).toBe('配置文件被另一个程序占用');

    fireEvent.click(screen.getByRole('button', { name: '添加账号' }));
    fireEvent.change(screen.getByRole('textbox', { name: '新档案的名称' }), { target: { value: 'home' } });
    fireEvent.click(screen.getByRole('button', { name: '添加并配置' }));
    await act(async () => {});
    // 没加上：表单留着，可以再试，也不打开配置向导
    expect(alert(profiles)).toBe('配置文件被另一个程序占用');
    expect(screen.getByRole<HTMLInputElement>('textbox', { name: '新档案的名称' }).value).toBe('home');
    expect(onSetup).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: '取消' }));

    // 读不到将要清除的内容：不给确认的按钮
    fireEvent.click(screen.getByRole('button', { name: '清除账号数据' }));
    await act(async () => {});
    expect(alert(danger)).toBe('读不了缓存目录');
    expect(alert(profiles)).toBeUndefined();
    expect(screen.queryByRole('group', { name: '将要清除的内容' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: '清除账号数据' }));
    await act(async () => {});
    expect(screen.getByRole('group', { name: '将要清除的内容' }).textContent).toContain('没有需要删除的文件，只会移除档案里的账号和密钥。');
    fireEvent.click(screen.getByRole('button', { name: '确认清除' }));
    await act(async () => {});
    expect(alert(danger)).toBe('缓存目录拒绝访问');
    // 没清除：清单留着，可以再确认一次
    expect(screen.getByRole('group', { name: '将要清除的内容' })).toBeTruthy();
    expect(onChanged).not.toHaveBeenCalled();
  });

  it('keeps the place of the accounts while they are read', () => {
    render(<AccountsSkeleton />);
    const wait = screen.getByLabelText('正在读取账号配置');
    expect(wait.getAttribute('aria-busy')).toBe('true');
    expect(wait.querySelectorAll('.account .skeleton')).toHaveLength(8);
  });
});
