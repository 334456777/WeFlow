// 设置页的账号分组（#215、#216）：服务端给不出档案时，说读不到，可以重试（#1478），也能打开配置向导。
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { App } from '../App';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); localStorage.clear(); sessionStorage.clear(); });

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

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
const broken = () => json({ success: false, error: { code: 'config_error', message: '配置文件不是有效的 JSON' } }, 500);

/** 打开设置的账号分组，`profiles` 是服务端对 `config profiles` 的回答。 */
async function accounts(profiles: () => Response) {
  vi.stubGlobal('EventSource', Server);
  vi.stubGlobal('fetch', vi.fn(async (url: string) => (url.startsWith('/api/config/profiles') ? profiles() : json({ success: true, data: [] }))));
  render(<App />);
  await act(async () => {});
  fireEvent.click(screen.getByRole('button', { name: '设置' }));
  const nav = within(screen.getByRole('navigation', { name: '设置分组' }));
  fireEvent.click(nav.getByRole('button', { name: /^账号/ }));
  await act(async () => {});
  return { row: nav.getByRole('button', { name: /^账号/ }), section: screen.getByRole('region', { name: '账号' }) };
}

describe('the accounts of the settings when the profiles cannot be read (#215)', () => {
  it('says the profiles could not be read, and opens the setup from there', async () => {
    const { row, section } = await accounts(broken);
    expect(row.textContent).toBe('账号读不到账号配置');
    expect(section.querySelector('.setting-copy h4')?.textContent).toBe('读不到账号配置');
    // 没有档案可列，也没有骨架屏
    expect(section.querySelector('.account-list')).toBeNull();
    expect(within(section).queryByLabelText('正在读取账号配置')).toBeNull();
    fireEvent.click(within(section).getByRole('button', { name: '配置向导' }));
    await act(async () => {});
    const dialog = document.querySelector<HTMLDialogElement>('dialog.setup-dialog')!;
    expect(dialog.open).toBe(true);
    expect(within(dialog).getByRole('heading', { name: '账号配置' })).toBeTruthy();
  });

  it('says the same when the answer is not a list of profiles', async () => {
    const { section } = await accounts(() => json({ success: true, data: { profiles: 'default' } }));
    expect(section.querySelector('.setting-copy h4')?.textContent).toBe('读不到账号配置');
  });

  it('reads the profiles again on retry, and lists them once they are read (#1478)', async () => {
    let answer = broken;
    let reads = 0;
    const { row, section } = await accounts(() => { reads += 1; return answer(); });
    const before = reads;
    answer = () => json({ success: true, data: [{ name: 'default', current: true, wxid: 'wxid_a', dbPath: 'D:/x', decryptKey: true, imageKeys: true, complete: true }] });
    fireEvent.click(within(section).getByRole('button', { name: '重试' }));
    // 重新读取期间显示骨架屏，不再说读不到
    expect(within(section).getByLabelText('正在读取账号配置')).toBeTruthy();
    expect(within(section).queryByText('读不到账号配置')).toBeNull();
    await act(async () => {});
    expect(reads).toBe(before + 1);
    expect([...section.querySelectorAll('.account-list .account-id')].map(id => id.textContent)).toEqual(['wxid_a']);
    expect(within(section).queryByRole('button', { name: '重试' })).toBeNull();
    expect(row.textContent).toBe('账号default · 已配置');
  });
});
