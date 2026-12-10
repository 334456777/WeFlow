import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, onTestFinished, vi } from '#test';
import { App } from './App';
import { setToken } from './api/client';
import { SKIN_KEY, SKINS, type Skin } from './skin';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  localStorage.clear();
});

/** 服务端的事件流（`/health/events`）：发出带 `serving` 的 `hello`，没有服务端时报错。 */
let serving: object | null = null;
const opened: FakeEventSource[] = [];

class FakeEventSource {
  onerror: ((event: Event) => void) | null = null;
  closed = false;
  private listeners = new Map<string, ((event: MessageEvent) => void)[]>();
  constructor(readonly url: string) {
    opened.push(this);
    queueMicrotask(() => {
      // 作业的事件只在测试发出时才来
      if (this.closed || url.startsWith('/jobs/')) return;
      if (serving) this.emit('hello', serving);
      else this.fail();
    });
  }
  addEventListener(type: string, listener: (event: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]);
  }
  close() { this.closed = true; }
  emit(type: string, data: unknown) {
    for (const listener of this.listeners.get(type) ?? []) listener(new MessageEvent(type, { data: JSON.stringify(data) }));
  }
  fail() { this.onerror?.(new Event('error')); }
}

/** 模拟回答 `health` 的服务端；为 null 时没有服务端。 */
function serve(health: object | null) {
  serving = health;
  vi.stubGlobal('EventSource', FakeEventSource);
}

async function renderWith(health: object | null) {
  serve(health);
  render(<App />);
  await act(async () => {});
}

/** 让页面的定时器在 `ms` 内做的事发生在 `act()` 里，而不是测试后面的某个时刻。 */
const settle = (ms: number) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)); });

const json = (body: unknown) => new Response(JSON.stringify(body), { headers: { 'Content-Type': 'application/json' } });
const HEALTH = { status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: __WEFLOW_WEB__.minBackendVersion, data: 'a' };

/** 按列表里的名称打开设置的某个分组（#776），不管名称旁边显示的状态是什么。 */
function openSettings(section: string) {
  fireEvent.click(screen.getByRole('button', { name: '设置' }));
  fireEvent.click(within(screen.getByRole('navigation', { name: '设置分组' })).getByRole('button', { name: new RegExp('^' + section) }));
}

describe('App', () => {
  it('shows the workspace with the sample records while no backend is connected (#879)', async () => {
    const fetch = vi.fn();
    vi.stubGlobal('fetch', fetch);
    await renderWith(null);
    expect(screen.getByRole('navigation', { name: '主导航' })).toBeTruthy();
    expect(screen.getByRole('region', { name: '操作控制台' })).toBeTruthy();
    expect(screen.queryByText('操作控制台')).toBeNull();
    // 示例服务端像真的服务端一样回答：打开最新的会话，消息也用同样的方式读取。
    // 示例服务端是第一次加载时才编译的单独模块，负载高时要等好几秒
    await waitFor(() => expect(document.querySelector('.message-pane')?.textContent).toContain('改成讲 WeFlow 自己的'), { timeout: 10_000 });
    expect(screen.getByRole('button', { name: '选择WeFlow 开发群' }).getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByRole('button', { name: '选择林沐' }).textContent).toContain('收到 👌');
    expect(Array.from(document.querySelectorAll('.card-title'), title => title.textContent)).toEqual(['导出', '任务中心', '搜索', '会话资料', '媒体文件']);
    expect(screen.getByText('示例数据 · 连接 weflow serve 后显示真实会话')).toBeTruthy();
    expect(document.querySelector('[data-card="export"] .badge')?.textContent).toBe('示例数据');
    // 没有读取发给服务端
    expect(fetch.mock.calls.filter(([url]) => String(url).includes('/api/'))).toEqual([]);
  }, 15_000);

  it('searches the sample conversations, and exports one as a job of the sample server (#879, #896)', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择WeFlow 开发群' })).toBeTruthy());
    const field = screen.getByRole('searchbox', { name: '搜索此会话的消息' });
    fireEvent.change(field, { target: { value: 'Kani' } });
    fireEvent.click(screen.getByRole('button', { name: '搜索' }));
    await waitFor(() => expect(document.querySelectorAll('.search-results .search-result')).toHaveLength(1));
    expect(document.querySelector('.search-results')?.textContent).toContain('WAL 解析的 Kani 证明');
    // 作业在页面里运行几秒钟，显示在任务中心；它交回的文件说明示例数据不会被导出
    fireEvent.click(screen.getByRole('button', { name: '开始导出' }));
    await waitFor(() => expect(document.querySelector('[data-card="tasks"] .task-list')?.textContent).toContain('导出 WeFlow 开发群 · HTML'));
    const card = document.querySelector<HTMLElement>('[data-card="export"]')!;
    const link = await waitFor(() => within(card).getByRole('link', { name: '下载文件' }), { timeout: 8000 });
    expect(link.getAttribute('href')).toMatch(/^blob:/);
    expect(link.getAttribute('download')).toBe('WeFlow 示例数据说明.txt');
    const note = await (await fetch(link.getAttribute('href')!)).text();
    expect(note).toContain('连接 weflow serve 后才能导出真实记录');
    expect(note).toContain('任务：导出聊天记录 · WeFlow 开发群');
  }, 15_000);

  it('shows the search of all conversations as it was once the chat page is opened again (#1077)', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择WeFlow 开发群' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '全部会话' }));
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索全部会话的消息' }), { target: { value: 'WeFlow' } });
    fireEvent.click(screen.getByRole('button', { name: '搜索' }));
    await waitFor(() => expect(document.querySelector('.search-results .results-count')?.textContent).toMatch(/^(找到|已显示) \d+ 条记录（全部会话）/));
    // 比较的是搜索结果本身而不是发送者：群里的名字要等读到群成员之后才出现
    const shown = () => [document.querySelector('.search-results .results-count')!.textContent, Array.from(document.querySelectorAll('.search-result time'), time => time.textContent)];
    const hits = shown();
    fireEvent.click(screen.getByRole('button', { name: '资源浏览' }));
    await waitFor(() => expect(screen.queryByRole('searchbox', { name: '搜索全部会话的消息' })).toBeNull());
    fireEvent.click(screen.getByRole('button', { name: '聊天' }));
    const field = await waitFor(() => screen.getByRole<HTMLInputElement>('searchbox', { name: '搜索全部会话的消息' }));
    expect([field.value, field.placeholder]).toEqual(['WeFlow', '搜索全部会话的消息']);
    expect(screen.getByRole('button', { name: '全部会话' }).getAttribute('aria-pressed')).toBe('true');
    expect(shown()).toEqual(hits);
  }, 15_000);

  it('lets go of a search of one conversation once another is opened from another page (#1077)', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择WeFlow 开发群' })).toBeTruthy());
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索此会话的消息' }), { target: { value: 'WeFlow' } });
    fireEvent.click(screen.getByRole('button', { name: '搜索' }));
    await waitFor(() => expect(document.querySelector('.search-results .results-count')?.textContent).toMatch(/^(找到|已显示) \d+ 条记录（当前会话）/));
    fireEvent.click(screen.getByRole('button', { name: '通讯录' }));
    fireEvent.click(await screen.findByRole('button', { name: '查看林沐' }));
    fireEvent.click(within(await screen.findByRole('article', { name: '林沐的资料' })).getByRole('button', { name: '查看聊天记录' }));
    await waitFor(() => expect(screen.getByRole('button', { name: '选择林沐' }).getAttribute('aria-pressed')).toBe('true'));
    // 之前的结果属于那个群：标着林沐的卡片下面不留任何结果
    expect(screen.getByRole<HTMLInputElement>('searchbox', { name: '搜索此会话的消息' }).placeholder).toBe('搜索林沐的消息');
    expect(document.querySelector('.search-results .search-result')).toBeNull();
  }, 15_000);

  it('saves only a report that is shown, and says nothing of the one before (#1077)', async () => {
    vi.spyOn(URL, 'createObjectURL').mockImplementation(() => 'blob:x');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
    onTestFinished(() => vi.restoreAllMocks());
    await renderWith(null);
    fireEvent.click(screen.getByRole('button', { name: '年度报告' }));
    const disabled = () => ['保存为图片', '保存为网页'].map(name => screen.getByRole<HTMLButtonElement>('button', { name }).disabled);
    await waitFor(() => expect(document.querySelector('article.report')).toBeTruthy());
    await waitFor(() => expect(disabled()).toEqual([false, false]));
    fireEvent.click(screen.getByRole('button', { name: '保存为网页' }));
    const done = '已交给浏览器下载。头像换成了名字的第一个字。';
    await waitFor(() => expect(screen.getByText(done)).toBeTruthy());
    // 双人报告还没选好友：没有可以保存的报告
    fireEvent.click(screen.getByRole('button', { name: '双人' }));
    await waitFor(() => expect(screen.getByText('选一位好友，生成你们两个人的报告。')).toBeTruthy());
    expect(disabled()).toEqual([true, true]);
    expect(screen.queryByText(done)).toBeNull();
  }, 15_000);

  it('shows the sample on every page that shows records, said to be the sample (#879)', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择WeFlow 开发群' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '通讯录' }));
    await waitFor(() => expect(screen.getByRole('button', { name: '查看林沐' })).toBeTruthy());
    expect(screen.getByText('示例数据 · 连接 weflow serve 后显示真实记录')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '灵感信箱' }));
    await waitFor(() => expect(screen.getByRole('article', { name: '林沐的见解' }).textContent).toContain('bun run shots'));
    fireEvent.click(screen.getByRole('button', { name: '聊天分析' }));
    await waitFor(() => expect(document.querySelector('.analytics-page')?.textContent).toContain('聊得最多的人'));
    expect(screen.getByText('示例数据 · 连接 weflow serve 后显示真实记录')).toBeTruthy();
  });

  it('keeps official accounts in the chat list rather than a sidebar entry of their own', async () => {
    await renderWith(null);
    const nav = screen.getByRole('navigation', { name: '主导航' });
    expect(Array.from(nav.querySelectorAll('.nav-label'), label => label.textContent)).toEqual(['聊天', '朋友圈', '微信支付', '通讯录', '资源浏览', '聊天分析', '年度报告', '我的足迹', '灵感信箱', '导出', '数据库备份', '设置']);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择WeFlow 开发群' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '公众号' }));
    await waitFor(() => expect(Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent))
      .toEqual(['微信支付', '书法日课', '健康生活小贴士', 'WeFlow 更新日志', 'Rust 编程手记', '界面设计观察']));
    // 最新一次是纯文字推送的公众号，预览是推送的原文（#1326）
    expect(document.querySelector('.conversation-row[data-row-id="gh_sample_health"] .conversation-preview')?.textContent)
      .toBe('降温了，出门记得加一件外套，晚上泡脚水别太烫。');
  });

  it('lists the conversations of a running backend', async () => {
    const calls: string[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      calls.push(url);
      if (url.startsWith('/api/chat/sessions')) {
        return json({ success: true, data: [
          { username: 'wxid_a', displayName: '林沐', summary: '你好', unreadCount: 1, sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1, messageCountHint: 42 },
          { username: 'g@chatroom', displayName: '家人群', summary: '晚饭', unreadCount: 0, sortTimestamp: 1750000000, lastTimestamp: 1750000000, lastMsgType: 1 },
        ] });
      }
      if (url.startsWith('/api/chat/statuses')) return json({ success: true, data: { 'g@chatroom': { isFolded: true, isMuted: true } } });
      if (url.startsWith('/api/chat/messages')) {
        return json({ success: true, data: [
          { _cursor: 'c.0', localId: 3, localType: 25769803825, appMsgKind: 'file', createTime: 1760000000, isSend: 1, senderUsername: 'wxid_me', parsedContent: '[文件] 计划.pdf', fileName: '计划.pdf', fileSize: 2048 },
          { _cursor: 'c.1', localId: 2, localType: 10000, createTime: 1759999990, isSend: 0, senderUsername: null, parsedContent: '"林沐" 撤回了一条消息' },
          { _cursor: 'c.2', localId: 1, localType: 1, createTime: 1759999900, isSend: 0, senderUsername: 'wxid_a', parsedContent: '你好' },
        ] });
      }
      throw new TypeError('unexpected ' + url);
    }));
    render(<App />);
    await act(async () => {});
    // 实时消息默认开启
    expect(screen.getByRole('status').textContent).toBe('实时');
    expect(Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent)).toEqual(['林沐', '折叠的群聊']);
    expect(calls).toContain('/api/chat/statuses?sessions=wxid_a&sessions=g%40chatroom');
    // 打开第一个会话；会话资料和媒体文件要等卡片展开才读取（#200）。
    expect(screen.getByRole('button', { name: '选择林沐' }).getAttribute('aria-pressed')).toBe('true');
    expect(Array.from(document.querySelectorAll('.card-title'), title => title.textContent)).toEqual(['导出', '任务中心', '搜索', '会话资料', '媒体文件']);
    expect(calls.filter(url => /detail|resources|group\//.test(url))).toEqual([]);
    // 打开的会话可以在服务端导出（#211）
    expect(screen.getByRole('button', { name: '开始导出' })).toHaveProperty('disabled', false);
    expect(document.querySelector('[data-card="info"] .card-summary')?.textContent).toBe('约 42 条');
    // 它的消息，最早的在前：一条文字，中间一条系统提示，最后是我发的一个文件。
    await act(async () => {});
    const rows = Array.from(document.querySelectorAll('.message-pane .message-row'));
    expect(rows.map(row => row.className)).toEqual(['message-row incoming', 'message-row system', 'message-row outgoing']);
    expect(rows[0].textContent).toContain('你好');
    expect(rows[1].textContent).toBe('"林沐" 撤回了一条消息');
    expect(rows[2].textContent).toContain('计划.pdf');
    expect(rows[2].textContent).toContain('2.0 KB');
    expect(calls.find(url => url.startsWith('/api/chat/messages'))).toContain('session-id=wxid_a');
  });

  it('keeps the records read while the server is gone, and reads them again once it is back', async () => {
    const calls: string[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      calls.push(url);
      if (url.startsWith('/api/chat/sessions')) {
        return json({ success: true, data: [{ username: 'wxid_a', displayName: '周舟', summary: '你好', unreadCount: 0, sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1 }] });
      }
      if (url.startsWith('/api/chat/messages')) {
        return json({ success: true, data: [{ _cursor: 'c.0', localId: 1, localType: 1, createTime: 1760000000, isSend: 0, senderUsername: 'wxid_a', parsedContent: '你好' }] });
      }
      return json({ success: true, data: {} });
    }));
    render(<App />);
    await act(async () => {});
    await act(async () => {});
    const shown = () => ({
      names: Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent),
      messages: Array.from(document.querySelectorAll('.message-pane .message-row'), row => row.textContent),
    });
    const before = shown();
    expect(before.names).toEqual(['周舟']);
    expect(before.messages[0]).toContain('你好');

    // 服务端停止：已读到的记录保留，状态显示已断开；不换成示例数据
    serving = null;
    act(() => opened.filter(stream => !stream.closed).at(-1)!.fail());
    expect(screen.getByRole('status').textContent).toBe('已断开');
    expect(shown()).toEqual(before);
    expect(screen.queryByText('示例数据 · 连接 weflow serve 后显示真实会话')).toBeNull();
    expect(Array.from(document.querySelectorAll('.card-title'), title => title.textContent)).toEqual(['导出', '任务中心', '搜索', '会话资料', '媒体文件']);
    // 这期间失败的重连不改变任何内容
    await settle(1300);
    expect(shown()).toEqual(before);

    // 服务端恢复：所有内容重读，与任何恢复的服务端一样（scope.ts）
    const read = calls.filter(url => url.startsWith('/api/chat/sessions')).length;
    serving = HEALTH;
    // 等第 2 次重连：断开后 2.4～3.6 秒（retryDelay），机器忙时还会晚一点，不按固定时长等（#1442）
    await waitFor(() => expect(screen.getByRole('status').textContent).toBe('实时'), { timeout: 8000 });
    await act(async () => {});
    expect(calls.filter(url => url.startsWith('/api/chat/sessions')).length).toBeGreaterThan(read);
    expect(shown().names).toEqual(['周舟']);
  }, 15_000);

  it('says why the conversations could not be read and tries again', async () => {
    let fail = true;
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      if (url.startsWith('/api/chat/sessions')) {
        return fail
          ? new Response(JSON.stringify({ success: false, error: { code: 'config_error', message: 'no account' } }), { status: 409 })
          : json({ success: true, data: [] });
      }
      return json({ success: true, data: {} });
    }));
    render(<App />);
    await act(async () => {});
    expect(screen.getByRole('alert').textContent).toContain('weflow 还没有配置账号');
    fail = false;
    fireEvent.click(screen.getByRole('button', { name: '重试' }));
    await act(async () => {});
    expect(screen.getByText('这个账号还没有会话。')).toBeTruthy();
  });

  it('says when there is no backend or an incompatible one', async () => {
    await renderWith(null);
    expect(screen.getByRole('status').textContent).toBe('未连接');
    cleanup();
    await renderWith({ status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: '5.0.0-rc.3', data: 'a' });
    expect(screen.getByRole('status').textContent).toBe('版本不兼容');
  });

  it('switches between the conversations and the settings', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择陈屿' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '选择陈屿' }));
    await waitFor(() => expect(screen.getByText('pgo-build.sh 的训练清单可以加上 WebUI 常用的几个读取', { selector: '.message-bubble' })).toBeTruthy());
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    // 连接状态排在最前，需要服务端的分组标明这一点（#776）
    expect(screen.getByRole('region', { name: '连接状态' }).textContent).toContain('weflow serve');
    const sections = screen.getByRole('navigation', { name: '设置分组' });
    expect(Array.from(sections.querySelectorAll('.conversation-name'), name => name.textContent)).toEqual(['连接状态', '账号', '外观与浏览', '启动选项', 'AI 见解', '缓存', '网页版本', '命令控制台', '未识别的内容']);
    // 没有服务端：示例服务端把服务端的设置保存在页面里（#896），所以这些分组可以用；
    // 命令控制台需要服务端
    expect(within(sections).getByRole('button', { name: /^启动选项/ }).textContent).toContain('地址、端口和并发');
    expect(within(sections).getByRole('button', { name: /^命令控制台/ }).textContent).toContain('连接后可用');
    fireEvent.click(within(sections).getByRole('button', { name: /^启动选项/ }));
    await waitFor(() => expect(within(screen.getByRole('region', { name: '启动选项' })).getByPlaceholderText('18108')).toBeTruthy());
    fireEvent.click(within(sections).getByRole('button', { name: /^连接状态/ }));
    expect(screen.getByRole('region', { name: '连接状态' })).toBeTruthy();
    expect(screen.queryByRole('region', { name: '启动选项' })).toBeNull();
  });

  it('keeps the sample server\'s settings in the page: saved, read again, gone on reload (#896)', async () => {
    await renderWith(null);
    await waitFor(() => expect(screen.getByRole('button', { name: '选择陈屿' })).toBeTruthy());
    openSettings('启动选项');
    const port = await waitFor(() => within(screen.getByRole('region', { name: '启动选项' })).getByPlaceholderText('18108'));
    fireEvent.change(port, { target: { value: '18200' } });
    fireEvent.click(within(screen.getByRole('region', { name: '启动选项' })).getByRole('button', { name: '保存' }));
    await waitFor(() => expect(screen.getByRole('region', { name: '启动选项' }).textContent).toContain('已保存，重启 weflow serve 后生效。'));
    expect((within(screen.getByRole('region', { name: '启动选项' })).getByPlaceholderText('18108') as HTMLInputElement).value).toBe('18200');
  });

  it('exports the open conversation as a job of the server: progress, cancel, then the file to save (#211)', async () => {
    const job = (id: string, status: string, more: object = {}) =>
      ({ id, status, command: ['weflow', '--json', '--progress', 'export', 'messages'], createdAt: 1760000000000, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null, file: null, ...more });
    let jobs: ReturnType<typeof job>[] = [];
    const started: { url: string; init?: RequestInit }[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith('/api/chat/sessions')) {
        return json({ success: true, data: [{ username: 'wxid_a', displayName: '林沐', summary: '你好', unreadCount: 0, sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1 }] });
      }
      if (url.startsWith('/export/messages')) {
        started.push({ url, init });
        const next = job('j' + started.length, 'running');
        jobs = [...jobs, next];
        return json({ success: true, data: next });
      }
      if (url === '/jobs') return json({ success: true, data: jobs });
      if (url.startsWith('/jobs/') && init?.method === 'DELETE') {
        const id = url.split('/')[2];
        jobs = jobs.map(j => (j.id === id ? { ...j, status: 'cancelled' } : j));
        return json({ success: true, data: jobs.find(j => j.id === id) });
      }
      // `GET /jobs/<id>`：成功的作业带着结果
      const one = jobs.find(j => url === '/jobs/' + j.id);
      if (one) return json({ success: true, data: { ...one, result: one.status === 'succeeded' ? { success: true, data: { out: '/srv/林沐.html' } } : null } });
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    const side = () => screen.getByRole('button', { name: /取消导出|再次导出/, hidden: true });
    expect(side().hasAttribute('inert')).toBe(true);

    // `export messages` 的所有格式都可以选（#279），并且可以多选，这里取消了 HTML（#342）
    const exportCard = within(document.querySelector<HTMLElement>('[data-card="export"]')!);
    fireEvent.click(exportCard.getByRole('button', { name: 'TXT' }));
    fireEvent.click(exportCard.getByRole('button', { name: 'HTML' }));
    expect(exportCard.getByRole('button', { name: 'TXT' }).getAttribute('aria-pressed')).toBe('true');
    expect(exportCard.getByRole('button', { name: 'HTML' }).getAttribute('aria-pressed')).toBe('false');
    // 最后一个格式也能取消：按钮提示选择格式，点了也不会开始导出（#353）
    fireEvent.click(exportCard.getByRole('button', { name: 'TXT' }));
    expect(screen.getByRole('button', { name: '选择导出格式' })).toHaveProperty('disabled', true);
    expect(document.querySelector('[data-card="export"] .card-summary')?.textContent).toBe('未选择格式');
    fireEvent.click(screen.getByRole('button', { name: '选择导出格式' }));
    await act(async () => {});
    expect(started).toEqual([]);
    fireEvent.click(exportCard.getByRole('button', { name: 'TXT' }));
    // 不选就不附带媒体（#342），每种媒体分开选择（#694）
    for (const name of ['图片', '语音', '视频', '表情', '文件', '头像']) expect(exportCard.getByRole('button', { name }).getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(screen.getByRole('button', { name: '开始导出' }));
    await act(async () => {});
    // 服务端的作业，保留它写出的文件
    expect(started[0].url).toBe('/export/messages?return=file');
    expect((started[0].init?.headers as Record<string, string>).Prefer).toBe('respond-async');
    // 只有一个文件，不用打包
    expect(JSON.parse(String(started[0].init?.body))).toEqual({ 'session-id': 'wxid_a', format: ['txt'] });
    expect(screen.getByRole('button', { name: '正在导出' }).getAttribute('aria-disabled')).toBe('true');
    expect(side().hasAttribute('inert')).toBe(false);
    // 进度来自所有作业共用的事件流（#1351），任务中心里也显示
    const jobEvents = () => opened.find(source => source.url.startsWith('/jobs/events') && !source.closed)!;
    act(() => { jobEvents().emit('progress', { id: 'j1', progress: { type: 'progress', message: '正在导出消息', current: 5, total: 10, percent: 50 } }); });
    expect(screen.getByRole('progressbar', { name: '导出 林沐 · TXT的进度' }).getAttribute('aria-valuenow')).toBe('50');

    fireEvent.click(screen.getByRole('button', { name: '取消导出' }));
    await act(async () => {});
    expect(screen.getByRole('button', { name: '开始导出' })).toBeTruthy();
    expect(side().hasAttribute('inert')).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: '开始导出' }));
    await act(async () => {});
    const done = job('j2', 'succeeded', { file: { name: '林沐.html', size: 2048 } });
    jobs = jobs.map(j => (j.id === 'j2' ? done : j));
    await act(async () => { jobEvents().emit('finished', done); });
    const links = screen.getAllByRole('link', { name: '下载文件' });
    expect(links).toHaveLength(2);
    expect(links[0].getAttribute('href')).toBe('/jobs/j2/file');
    expect(side().getAttribute('aria-label')).toBe('再次导出');
    expect(screen.getByText(/林沐\.html · 2\.0 KB/)).toBeTruthy();
    // 删除已结束的作业时连同它在服务端的文件一起删除：一个是取消的，一个是完成的
    const deletes = screen.getAllByRole('button', { name: '删除' });
    expect(deletes.map(button => button.getAttribute('title'))).toEqual(['删除这个任务和它在服务端的文件', '删除这个任务']);
  });

  it('lists the contacts by kind, searches them, shows one and opens its conversation, and exports them (#205)', async () => {
    const calls: string[] = [];
    const started: { url: string; body: Record<string, unknown> }[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      calls.push(url);
      if (url.startsWith('/api/chat/sessions')) {
        return json({ success: true, data: [
          { username: 'wxid_a', displayName: '林沐', summary: '', unreadCount: 0, sortTimestamp: 3, lastTimestamp: 3, lastMsgType: 1 },
          { username: 'wxid_b', displayName: '陈屿', summary: '', unreadCount: 0, sortTimestamp: 2, lastTimestamp: 2, lastMsgType: 1 },
        ] });
      }
      if (url.startsWith('/api/chat/contacts')) {
        return json({ success: true, data: [
          { username: 'wxid_b', displayName: '小陈', remark: '小陈', nickname: '陈屿', alias: 'chenyu', region: '中国 上海', detailDescription: '慢慢走', labels: ['同学'], type: 'friend' },
          { username: 'g@chatroom', displayName: '家人群', type: 'group' },
          { username: 'wxid_c', displayName: '秋秋', nickname: '秋秋', type: 'friend' },
          { username: 'gh_x', displayName: '城市手记', detailDescription: '一条小街', type: 'official' },
        ] });
      }
      if (url.startsWith('/export/')) {
        started.push({ url, body: JSON.parse(String(init?.body)) });
        return json({ success: true, data: { id: 'c1', status: 'queued', command: ['weflow', 'export', 'contacts'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null } });
      }
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    expect(calls.some(url => url.startsWith('/api/chat/contacts'))).toBe(false);
    fireEvent.click(within(screen.getByRole('navigation', { name: '主导航' })).getByRole('button', { name: '通讯录' }));
    await act(async () => {});
    expect(calls.filter(url => url.startsWith('/api/chat/contacts'))).toEqual(['/api/chat/contacts?parsed=true']);
    expect(Array.from(document.querySelectorAll('.card-title'), t => t.textContent)).toEqual(['任务中心', '通讯录统计', '导出通讯录']);
    // 先列出好友，并显示每类的个数
    const names = () => Array.from(document.querySelectorAll('.conversation-name'), n => n.textContent);
    expect(names()).toEqual(['小陈', '秋秋']);
    expect(screen.getByRole('button', { name: '群聊 1 个' })).toBeTruthy();
    expect(document.querySelector('.conversation-preview')?.textContent).toBe('陈屿 · 中国 上海');
    fireEvent.click(screen.getByRole('button', { name: '公众号 1 个' }));
    expect(names()).toEqual(['城市手记']);
    // 搜索查找全部种类
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索联系人' }), { target: { value: 'CHENYU' } });
    expect(names()).toEqual(['小陈']);

    fireEvent.click(screen.getByRole('button', { name: '查看小陈' }));
    const card = screen.getByRole('article', { name: '小陈的资料' });
    expect(card.textContent).toContain('微信号chenyu');
    expect(card.textContent).toContain('签名慢慢走');
    expect(card.textContent).toContain('同学');

    // 只导出好友和群聊，格式为 Excel
    fireEvent.click(within(document.querySelector<HTMLElement>('[data-card="contacts-export"]')!).getByRole('button', { name: '公众号' }));
    fireEvent.click(within(document.querySelector<HTMLElement>('[data-card="contacts-export"]')!).getByRole('button', { name: '曾经的好友' }));
    fireEvent.click(document.querySelector<HTMLButtonElement>('[data-card="contacts-export"] .primary-button')!);
    await act(async () => {});
    expect(started).toEqual([{ url: '/export/contacts?return=file', body: { format: 'excel', parsed: true, kind: ['friend', 'group'] } }]);
    expect(document.querySelector('.jobs .task strong')?.textContent).toBe('导出通讯录 · 好友、群聊 · Excel');
    // 启动作业 300 毫秒后重读作业列表
    await settle(350);

    // 打开与他的会话
    fireEvent.click(within(card).getByRole('button', { name: '查看聊天记录' }));
    await act(async () => {});
    expect(screen.getByRole('button', { name: '选择陈屿' }).getAttribute('aria-pressed')).toBe('true');
  });

  it('exports the conversations picked on the export page, one job each, with the options chosen (#211)', async () => {
    const started: { url: string; body: Record<string, unknown> }[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      if (url.startsWith('/api/chat/sessions')) {
        return json({ success: true, data: [
          { username: 'wxid_a', displayName: '林沐', summary: '', unreadCount: 0, sortTimestamp: 3, lastTimestamp: 3, lastMsgType: 1 },
          { username: 'g@chatroom', displayName: '家人群', summary: '', unreadCount: 0, sortTimestamp: 2, lastTimestamp: 2, lastMsgType: 1 },
          { username: 'g2@chatroom', displayName: '同学群', summary: '', unreadCount: 0, sortTimestamp: 1, lastTimestamp: 1, lastMsgType: 1 },
        ] });
      }
      if (url.startsWith('/export/')) {
        const body = JSON.parse(String(init?.body));
        started.push({ url, body });
        return json({ success: true, data: { id: 'j' + started.length, status: 'queued', command: ['weflow', 'export'], createdAt: 0, startedAt: null, finishedAt: null, exitCode: null, httpStatus: null, progress: null } });
      }
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    fireEvent.click(within(screen.getByRole('navigation', { name: '主导航' })).getByRole('button', { name: '导出' }));
    await act(async () => {});
    expect(Array.from(document.querySelectorAll('.card-title'), t => t.textContent)).toEqual(['任务中心', '批量导出', '导出会话列表']);
    expect(screen.getByRole('button', { name: '先在左侧选择会话' })).toHaveProperty('disabled', true);
    // 一次全选群聊，再在列表旁边取消其中一个
    fireEvent.click(screen.getByRole('button', { name: '群聊' }));
    fireEvent.click(screen.getByRole('checkbox', { name: '全选当前列出的会话' }));
    expect(screen.getByRole('heading', { name: '已选 2 个会话' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '不导出同学群' }));
    fireEvent.click(screen.getByRole('button', { name: '全部' }));
    fireEvent.click(screen.getByRole('checkbox', { name: '导出林沐' }));
    // 没有格式：选格式之前不能导出（#353）
    fireEvent.click(screen.getByRole('button', { name: 'HTML' }));
    expect(screen.getByRole('button', { name: '选择导出格式' })).toHaveProperty('disabled', true);
    fireEvent.click(screen.getByRole('button', { name: 'HTML' }));
    // 再加上 Excel，用精简列、按备注显示名称：两种格式，打包成 zip（#342）
    fireEvent.click(screen.getByRole('button', { name: 'Excel' }));
    fireEvent.click(screen.getByRole('checkbox', { name: 'Excel 精简列' }));
    fireEvent.click(screen.getByRole('button', { name: '备注' }));
    fireEvent.click(screen.getByRole('button', { name: '导出 2 个会话' }));
    await act(async () => {});
    expect(started.map(s => s.url)).toEqual(['/export/messages?return=file', '/export/messages?return=file']);
    expect(started.map(s => s.body['session-id'])).toEqual(['wxid_a', 'g@chatroom']);
    expect(started[0].body).toEqual({ 'session-id': 'wxid_a', format: ['html', 'excel'], 'display-name': 'remark', 'excel-compact': true, zip: true });
    expect(screen.getByText('已加入 2 个导出任务，在任务中心查看进度和下载文件。')).toBeTruthy();
    expect(Array.from(document.querySelectorAll('.jobs .task strong'), n => n.textContent)).toEqual(['导出 家人群 · HTML、Excel', '导出 林沐 · HTML、Excel']);
    // 启动作业 300 毫秒后重读作业列表
    await settle(350);
    // 导出已选会话的列表
    fireEvent.click(document.querySelector<HTMLButtonElement>('[data-card="sessions-export"] .secondary-button')!);
    await act(async () => {});
    expect(started[2]).toEqual({ url: '/export/sessions?return=file', body: { session: ['wxid_a', 'g@chatroom'] } });
    await settle(350);
  });

  it('follows the reduce-motion switch on the root element', async () => {
    await renderWith(null);
    openSettings('外观与浏览');
    fireEvent.click(screen.getByRole('checkbox', { name: '减少动画' }));
    expect(document.documentElement.classList.contains('reduced-motion')).toBe(true);
    fireEvent.click(screen.getByRole('checkbox', { name: '减少动画' }));
    expect(document.documentElement.classList.contains('reduced-motion')).toBe(false);
  });
  it('hides a steady connection after 3 s, shows it again when it is lost, and keeps showing no connection', async () => {
    vi.useFakeTimers();
    onTestFinished(() => { vi.useRealTimers(); });
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async () => json({ success: true, data: [] })));
    render(<App />);
    await act(async () => { await vi.advanceTimersByTimeAsync(0); });
    const status = () => document.querySelector('.connection')!;
    expect(status().textContent).toBe('实时');
    expect(status().classList.contains('quiet')).toBe(false);

    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(status().classList.contains('quiet')).toBe(true);

    // 服务端停止：事件流断开，重新连接也失败
    serving = null;
    await act(async () => { opened[opened.length - 1].fail(); });
    expect(status().textContent).toBe('已断开');
    expect(status().classList.contains('quiet')).toBe(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(60000); });
    expect(status().classList.contains('quiet')).toBe(false);
  });

  it('shows live messages in the list and the open conversation, and stops them when turned off (#201)', async () => {
    let newest = 1760000000;
    let read = 0;
    const said = (n: number) => ({ _cursor: 'c.' + n, localId: n, localType: 1, createTime: 1760000000 + n, isSend: 0, senderUsername: 'wxid_a', parsedContent: 'm' + n });
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      if (url.startsWith('/api/chat/sessions')) {
        read++;
        return json({ success: true, data: [
          { username: 'wxid_b', displayName: '陈屿', summary: 'b', sortTimestamp: 1760000001, lastTimestamp: 1760000001, lastMsgType: 1 },
          { username: 'wxid_a', displayName: '林沐', summary: 'm' + (newest - 1760000000), sortTimestamp: newest, lastTimestamp: newest, lastMsgType: 1 },
        ].sort((x, y) => y.sortTimestamp - x.sortTimestamp) });
      }
      if (url.startsWith('/api/chat/statuses')) return json({ success: true, data: {} });
      if (url.startsWith('/api/chat/messages')) {
        const after = new URL(url, 'http://x').searchParams.get('after');
        const last = newest - 1760000000;
        if (after) {
          const from = Number(after.split('.')[1]);
          return json({ success: true, data: Array.from({ length: last - from }, (_, i) => said(last - i)) });
        }
        return json({ success: true, data: Array.from({ length: last + 1 }, (_, i) => said(last - i)).slice(0, 50) });
      }
      return json({ success: true, data: null });
    }));
    render(<App />);
    await act(async () => {});
    const stream = opened[opened.length - 1];
    expect(stream.url).toContain('/api/push/messages');
    expect(Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent)).toEqual(['陈屿', '林沐']);
    // 林沐发了两条：列表把这个会话移到最上面，两条只重读一次
    newest += 2;
    const before = read;
    await act(async () => {
      stream.emit('message.new', { sessionId: 'wxid_a' });
      stream.emit('message.new', { sessionId: 'wxid_a' });
      await new Promise(resolve => setTimeout(resolve, 700));
    });
    expect(read).toBe(before + 1);
    expect(Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent)).toEqual(['林沐', '陈屿']);
    // 打开会话后显示这些消息；再来一条时加在最后一条下面
    fireEvent.click(screen.getByRole('button', { name: /选择林沐/ }));
    await act(async () => {});
    const texts = () => Array.from(document.querySelectorAll('.message-pane .message-row .message-body'), body => body.textContent);
    expect(texts()).toEqual(['m0', 'm1', 'm2']);
    newest += 1;
    await act(async () => { stream.emit('message.new', { sessionId: 'wxid_a' }); await new Promise(resolve => setTimeout(resolve, 20)); });
    expect(texts()).toEqual(['m0', 'm1', 'm2', 'm3']);
    // 消息到达 500 毫秒后重读列表
    await settle(600);

    // 关掉之后只从 `/health/events` 读连接状态
    openSettings('外观与浏览');
    fireEvent.click(screen.getByRole('checkbox', { name: '实时消息' }));
    await act(async () => {});
    expect(opened[opened.length - 1].url).toBe('/health/events');
    expect(stream.closed).toBe(true);
    expect(screen.getByRole('status').textContent).toBe('已连接');
    expect(localStorage.getItem('weflow.live')).toBe('off');
  });

  it('asks for the token when the server refuses it, and goes on with the one typed (#214)', async () => {
    let accepted = 'right';
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      const bearer = new Headers(init?.headers).get('Authorization');
      if (bearer !== 'Bearer ' + accepted) return new Response(JSON.stringify({ success: false, error: { code: 'unauthorized', message: 'invalid or missing access token' } }), { status: 401 });
      if (url.startsWith('/api/chat/sessions')) return json({ success: true, data: [{ username: 'wxid_a', displayName: '林沐', summary: '你好', sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1 }] });
      return json({ success: true, data: url.startsWith('/api/chat/messages') ? [] : {} });
    }));
    render(<App />);
    await act(async () => {});
    await act(async () => {});
    expect(screen.getByRole('status').textContent).toBe('需要令牌');
    expect(screen.getByRole('alert').textContent).toContain('?token=');
    // 输入的令牌只保存在这个标签页里，之后不再显示出来
    fireEvent.change(screen.getByLabelText('令牌'), { target: { value: ' right ' } });
    fireEvent.click(screen.getByRole('button', { name: '连接' }));
    expect(sessionStorage.getItem('weflow.token')).toBe('right');
    expect(localStorage.getItem('weflow.token')).toBeNull();
    expect((screen.queryByLabelText('令牌') as HTMLInputElement | null)?.value ?? '').toBe('');
    await act(async () => {});
    await act(async () => {});
    expect(opened[opened.length - 1].url).toContain('access_token=right');
    expect(screen.getByRole('status').textContent).toBe('实时');
    expect(Array.from(document.querySelectorAll('.conversation-name'), name => name.textContent)).toEqual(['林沐']);
    act(() => setToken(null));
  });

  it('says in the settings what the server is, whether it suits the page, and what to do when not (#214)', async () => {
    await renderWith({ ...HEALTH, limits: { maxTasks: 1, maxReads: 4, maxMedia: 4 }, insight: true });
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    const text = () => screen.getByRole('region', { name: '设置' }).textContent ?? '';
    expect(text()).toContain(`weflow ${__WEFLOW_WEB__.minBackendVersion} · API ${__WEFLOW_WEB__.apiVersion}`);
    expect(text()).toContain('适用于这个网页');
    expect(text()).toContain('同时运行任务 1 个 · 读取 4 个 · 媒体解码 4 个 · 灵感引擎已开启');
    expect(text()).toContain('没有保存令牌');
    cleanup();
    await renderWith({ status: 'ok', apiVersion: __WEFLOW_WEB__.apiVersion, version: '5.0.0-rc.3', data: 'a' });
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    expect(text()).toContain('不适用于这个网页');
    expect(text()).toContain('weflow web use');
  });

  it('brings another page in, the console with it when its cards change, and another item\'s detail (#776)', async () => {
    await renderWith(HEALTH);
    const root = document.documentElement.style;
    root.setProperty('--duration-base', '200ms');
    const animated: Element[] = [];
    const animate = Element.prototype.animate;
    Element.prototype.animate = function (this: Element) { animated.push(this); return {} as Animation; };
    onTestFinished(() => { Element.prototype.animate = animate; root.removeProperty('--duration-base'); });
    const taken = () => animated.splice(0);
    const consolePanel = document.querySelector('.console')!;

    // 进入设置时操作控制台保留它的卡片：只有面板播放进入动画
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    expect(taken()).toEqual([screen.getByRole('region', { name: '设置' })]);
    // 换一个分组：播放的是详情，而不是面板
    fireEvent.click(screen.getByRole('button', { name: /^外观与浏览/ }));
    const detail = taken();
    expect(detail.length).toBeGreaterThan(0);
    expect(detail.every(element => element.classList.contains('settings-detail'))).toBe(true);
    // 换到卡片不同的页面：面板和操作控制台都播放
    fireEvent.click(screen.getByRole('button', { name: '通讯录' }));
    expect(taken()).toEqual([screen.getByRole('region', { name: '通讯录' }), consolePanel]);
  });

  it('keeps what was typed in a section while another is open, and reads a section as it first opens (#776)', async () => {
    const asked: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      asked.push(url);
      return json({ success: true, data: url.startsWith('/api/config/get') ? null : [] });
    }));
    await renderWith(HEALTH);
    const reads = () => asked.filter(url => url.includes('key=ai_model_api_model')).length;
    expect(reads()).toBe(0);
    openSettings('AI 见解');
    await act(async () => {});
    expect(reads()).toBe(1);
    fireEvent.change(screen.getByPlaceholderText('模型名称'), { target: { value: 'm2' } });
    expect(screen.getByText('有未保存的修改。')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /^外观与浏览/ }));
    expect(screen.queryByRole('region', { name: 'AI 见解' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /^AI 见解/ }));
    await act(async () => {});
    expect((screen.getByPlaceholderText('模型名称') as HTMLInputElement).value).toBe('m2');
    expect(reads()).toBe(1);

    // 见解引擎是启动选项，两边的开关旁边都有前往另一边的按钮
    fireEvent.click(screen.getByRole('button', { name: '前往启动选项' }));
    await act(async () => {});
    expect(screen.getByRole('region', { name: '启动选项' }).textContent).toContain('运行灵感引擎');
    fireEvent.click(screen.getByRole('button', { name: '前往 AI 见解' }));
    expect(screen.getByRole('region', { name: 'AI 见解' })).toBeTruthy();

    // 离开设置后重新打开，设置会重读
    fireEvent.click(screen.getByRole('button', { name: '聊天' }));
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    await act(async () => {});
    expect(screen.getByRole('region', { name: 'AI 见解' })).toBeTruthy();
    expect((screen.getByPlaceholderText('模型名称') as HTMLInputElement).value).toBe('');
    expect(reads()).toBe(2);
  });

  it('opens the account setup by itself when the account is not set up, once a tab, and from the settings (#216)', async () => {
    let complete = false;
    vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url === '/api/config/profiles') return json({ success: true, data: [{ name: 'default', current: true, wxid: complete ? 'wxid_a' : null, dbPath: complete ? 'D:/x' : null, decryptKey: complete, imageKeys: false, complete }] });
      if (url === '/api/db/detect') return json({ success: true, data: { candidates: [] } });
      return json({ success: true, data: [] });
    }));
    await renderWith(HEALTH);
    const dialog = () => document.querySelector<HTMLElement>('dialog.setup-dialog');
    expect(dialog()?.textContent).toContain('数据库目录');
    expect(document.querySelector('.setup-step[aria-current="step"]')?.textContent).toBe('1数据库目录');
    fireEvent.click(screen.getByRole('button', { name: '关闭配置向导', hidden: true }));
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 400)); });
    expect(dialog()?.textContent).toBe('');
    expect(sessionStorage.getItem('weflow.setup')).toBe('dismissed');

    // 设置显示账号配置到了哪一步（分组列表里也显示），并能再次打开配置向导
    openSettings('账号');
    expect(screen.getByRole('button', { name: /^账号/ }).textContent).toBe('账号default · 还没有配置');
    expect(screen.getByRole('button', { name: /^连接状态/ }).textContent).toBe(`连接状态已连接 · ${__WEFLOW_WEB__.minBackendVersion}`);
    expect(screen.getByRole('region', { name: '账号' }).textContent).toContain('default当前未选择账号还没有配置');
    fireEvent.click(screen.getByRole('button', { name: '配置向导' }));
    await act(async () => {});
    expect(dialog()?.textContent).toContain('数据库目录');

    // 发现账号已经配置好的标签页不打开配置向导
    cleanup();
    sessionStorage.clear();
    complete = true;
    await renderWith(HEALTH);
    expect(dialog()?.textContent).toBe('');
    openSettings('账号');
    // 设置在打开时读取要显示的内容
    await act(async () => {});
    expect(screen.getByRole('region', { name: '账号' }).textContent).toContain('default当前wxid_aD:/x已配置，没有图片密钥');
  });

  it('shows the Moments of a running backend: who posts, their posts, and the cards of the page (#202)', async () => {
    const asked: string[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      asked.push(url);
      if (url.startsWith('/api/sns/post-counts')) return json({ success: true, data: { wxid_a: 2, wxid_b: 1 } });
      if (url.startsWith('/api/chat/contacts')) return json({ success: true, data: [{ username: 'wxid_a', remark: '林沐' }, { username: 'wxid_b', nick_name: '小周' }] });
      if (url.startsWith('/api/sns/timeline')) {
        const only = new URL(url, 'http://x').searchParams.get('user');
        const posts = [
          { id: '1', username: 'wxid_a', nickname: '林沐', createTime: 1760000000, type: 2, contentDesc: '海边' },
          { id: '2', username: 'wxid_b', nickname: '小周', createTime: 1759990000, type: 2, contentDesc: '加班' },
        ].filter(p => !only || p.username === only);
        return json({ success: true, data: { timeline: posts } });
      }
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '朋友圈' }));
    await act(async () => {});
    const people = screen.getByRole('region', { name: '朋友圈浏览' });
    expect(Array.from(people.querySelectorAll('.conversation-name'), n => n.textContent)).toEqual(['全部朋友圈', '林沐', '小周']);
    expect(Array.from(document.querySelectorAll('.moment-text'), n => n.textContent)).toEqual(['海边', '加班']);
    // 操作控制台显示这个页面自己的卡片
    expect(Array.from(document.querySelectorAll('.card-title'), t => t.textContent)).toEqual(['筛选朋友圈', '朋友圈统计']);
    // 只看一个发布者
    fireEvent.click(screen.getByRole('button', { name: '只看小周，1 条' }));
    await act(async () => {});
    expect(asked.at(-1)).toContain('user=wxid_b');
    expect(Array.from(document.querySelectorAll('.moment-text'), n => n.textContent)).toEqual(['加班']);
  });

  it('shows the WeChat Pay records of a running backend: all pages, by payee, with their totals (#204)', async () => {
    const asked: string[] = [];
    const at = (day: number) => Math.floor(new Date(2026, 9, day, 9).getTime() / 1000);
    const record = (localId: number, title: string, description: string, merchantName: string, day: number) =>
      ({ localId, createTime: at(day), title, description, merchantName, merchantIcon: '', timestamp: at(day) });
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      asked.push(url);
      if (url.startsWith('/api/biz/pay-records')) {
        const offset = Number(new URL(url, 'http://x').searchParams.get('offset'));
        return json({ success: true, data: offset === 0
          ? { records: [record(3, '微信支付凭证', '付款金额¥28.00\n支付方式零钱\n交易状态支付成功', '街角咖啡', 12)], hasMore: true }
          : { records: [record(2, '退款到账', '退款金额¥5.00\n退款方式零钱', '街角咖啡', 11), record(1, '微信支付凭证', '付款金额：¥12.50', '出行服务', 2)], hasMore: false } });
      }
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '微信支付' }));
    await act(async () => {});
    // 两页都读了
    expect(asked.filter(u => u.startsWith('/api/biz/pay-records'))).toHaveLength(2);
    const list = screen.getByRole('region', { name: '微信支付浏览' });
    expect(Array.from(list.querySelectorAll('.conversation-name'), n => n.textContent)).toEqual(['全部商户', '街角咖啡', '出行服务']);
    expect(Array.from(document.querySelectorAll('.pay-amount'), n => n.textContent)).toEqual(['-28.00', '+5.00', '-12.50']);
    expect(Array.from(document.querySelectorAll('.card-title'), t => t.textContent)).toEqual(['筛选支付记录', '合计', '导出支付记录']);
    // 只看一个收款方：金额减去了退款
    fireEvent.click(screen.getByRole('button', { name: '只看街角咖啡，2 笔' }));
    expect(Array.from(document.querySelectorAll('.pay-amount'), n => n.textContent)).toEqual(['-28.00', '+5.00']);
    expect(within(list).getByRole('button', { name: '只看街角咖啡，2 笔' }).textContent).toContain('¥23.00');
    // 筛选卡片里，选中的商户与时间范围各占一行，标签在前
    const rows = document.querySelectorAll('[data-card="pay-filter"] .search-date-row');
    expect(Array.from(rows, row => row.querySelector('.field-label')?.textContent)).toEqual(['时间范围', '商户']);
    expect(rows[1].textContent).toBe('商户街角咖啡');
    fireEvent.click(within(list).getByRole('button', { name: /^全部商户/ }));
    expect(document.querySelectorAll('[data-card="pay-filter"] .search-date-row')).toHaveLength(1);
  });

  it('switches the colour theme from the settings and remembers it (#252)', async () => {
    await renderWith(HEALTH);
    openSettings('外观与浏览');
    await act(async () => {});
    const themes = screen.getByRole('group', { name: '颜色主题' });
    expect(within(themes).getByRole('button', { name: '跟随系统' }).getAttribute('aria-pressed')).toBe('true');
    fireEvent.click(within(themes).getByRole('button', { name: '深色' }));
    expect(document.documentElement.dataset.theme).toBe('dark');
    expect(localStorage.getItem('weflow.theme')).toBe('dark');
    fireEvent.click(within(themes).getByRole('button', { name: '跟随系统' }));
    expect(localStorage.getItem('weflow.theme')).toBeNull();
    expect(document.documentElement.dataset.theme).toBe('light');
  });

  it('switches the skin from the settings, and says when one has one theme only (#830)', async () => {
    const paper: Skin = { id: 'paper', label: '纸', themes: ['light'], sheet: async () => ({ default: '' }) };
    SKINS.push(paper);
    onTestFinished(() => {
      SKINS.splice(SKINS.indexOf(paper), 1); localStorage.removeItem(SKIN_KEY); delete document.documentElement.dataset.skin;
      document.head.querySelectorAll('style[data-skin]').forEach(sheet => sheet.remove());
    });
    await renderWith(HEALTH);
    openSettings('外观与浏览');
    await act(async () => {});
    const skins = screen.getByRole('group', { name: '皮肤' });
    expect(within(skins).getAllByRole('button').map(button => button.textContent)).toEqual(['新拟态', '贴纸', 'Liquid Glass', '纸']);
    expect(within(skins).getByRole('button', { name: '新拟态' }).getAttribute('aria-pressed')).toBe('true');
    await act(async () => fireEvent.click(within(skins).getByRole('button', { name: '纸' })));
    expect(within(skins).getByRole('button', { name: '纸' }).getAttribute('aria-pressed')).toBe('true');
    expect(document.documentElement.dataset.skin).toBe('paper');
    expect(localStorage.getItem(SKIN_KEY)).toBe('paper');
    expect(screen.getByText('「纸」只有浅色，选另一种颜色主题时也是浅色。')).toBeTruthy();
  });

  it('shows the details, members and media of a real conversation once their cards open (#200)', async () => {
    const calls: string[] = [];
    const members = Array.from({ length: 1500 }, (_, i) => ({ username: 'wxid_m' + i, displayName: '成员' + i, groupNickname: i === 8 ? '小七' : '', isOwner: i === 0, isFriend: i % 2 === 0 }));
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      calls.push(url);
      const path = url.split('?')[0];
      if (path === '/api/chat/sessions') return json({ success: true, data: [{ username: 'g@chatroom', displayName: '家人群', summary: '晚饭', sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1 }] });
      if (path === '/api/chat/statuses') return json({ success: true, data: {} });
      if (path === '/api/chat/messages') {
        const around = url.includes('after=') || url.includes('before=');
        return json({ success: true, data: around ? [] : [{ _cursor: 'c.9', localId: 9, localType: 1, createTime: 1760000000, isSend: 0, senderUsername: 'wxid_m1', parsedContent: '晚饭' }] });
      }
      if (path === '/api/chat/detail') return json({ success: true, data: { wxid: 'g@chatroom', displayName: '家人群', messageCount: 12345 } });
      if (path === '/chat/detail') return json({ success: true, data: { firstMessageTime: 1600000000, latestMessageTime: 1760000000, messageTables: [] } });
      if (path === '/api/group/members') return json({ success: true, data: { members } });
      if (path === '/api/group/member') {
        return json({ success: true, data: { statistics: { totalMessages: 321, textMessages: 300, imageMessages: 21, voiceMessages: 0, videoMessages: 0, emojiMessages: 0, otherMessages: 0, firstMessageTime: 1600000000, lastMessageTime: 1760000000, activeDays: 42 }, timeDistribution: { 21: 50 }, commonPhrases: [{ phrase: '好的', count: 9 }], commonEmojis: [] } });
      }
      if (path === '/api/chat/resources') {
        return json({ success: true, data: { items: [{ localId: 5, createTime: 1750000000, localType: 25769803825, resourceType: 'file', fileName: '旅行计划.pdf', fileSize: 4096 }], hasMore: false, nextCursor: null } });
      }
      if (path === '/api/chat/message') return json({ success: true, data: { _cursor: 'c.5', localId: 5, localType: 25769803825, appMsgKind: 'file', createTime: 1750000000, isSend: 1, senderUsername: 'wxid_me', parsedContent: '[文件] 旅行计划.pdf', fileName: '旅行计划.pdf', fileSize: 4096 } });
      return json({ success: true, data: null });
    }));
    render(<App />);
    await act(async () => {});

    fireEvent.click(screen.getByRole('button', { name: /^会话资料/ }));
    await act(async () => {});
    const info = document.querySelector('[data-card="info"]')!;
    expect(info.textContent).toContain('12,345 条');
    expect(info.textContent).toContain('2020');
    expect(screen.getByRole('region', { name: '群成员' }).textContent).toContain('1500');
    // 一千多个成员：只画出看得见的那些
    expect(document.querySelectorAll('.member-row').length).toBeLessThan(60);
    fireEvent.change(screen.getByRole('searchbox', { name: '搜索群成员' }), { target: { value: '小七' } });
    expect(Array.from(document.querySelectorAll('.member-row'), row => row.getAttribute('aria-label'))).toEqual(['小七，好友']);
    fireEvent.click(screen.getByRole('button', { name: '小七，好友' }));
    await act(async () => {});
    expect(calls).toContain('/api/group/member?chatroom-id=g%40chatroom&username=wxid_m8');
    const stats = screen.getByRole('region', { name: '小七的群内统计' });
    expect(stats.textContent).toContain('321 条');
    expect(stats.textContent).toContain('21:00 – 22:00');
    expect(stats.textContent).toContain('好的');
    fireEvent.click(screen.getByRole('button', { name: '返回群成员' }));
    expect(screen.getByRole('region', { name: '群成员' })).toBeTruthy();

    // 媒体文件卡片：点文件打开会话并定位到那条消息
    fireEvent.click(screen.getByRole('button', { name: /^媒体文件/ }));
    await act(async () => {});
    expect(calls.find(url => url.startsWith('/api/chat/resources'))).toBe('/api/chat/resources?session=g%40chatroom&type=image&type=video&type=file&limit=60');
    fireEvent.click(screen.getByRole('button', { name: /^旅行计划\.pdf/ }));
    await act(async () => {});
    expect(calls).toContain('/api/chat/message?session-id=g%40chatroom&local-id=5&create-time=1750000000&parsed=true');
    await act(async () => {});
    expect(document.querySelector('.message-pane')!.textContent).toContain('旅行计划.pdf');
  });

  it('opens a chat of the footprint at its message in the chat page (#415)', async () => {
    const calls: string[] = [];
    serve(HEALTH);
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      calls.push(url);
      if (url.startsWith('/api/chat/sessions')) return json({ success: true, data: [{ username: 'wxid_a', displayName: '林沐', summary: '', unreadCount: 0, sortTimestamp: 1760000000, lastTimestamp: 1760000000, lastMsgType: 1 }] });
      if (url.startsWith('/api/insight/footprint')) {
        return json({ success: true, data: {
          summary: { private_inbound_people: 1, private_replied_people: 1, private_outbound_people: 1, private_reply_rate: 1, mention_count: 0, mention_group_count: 0 },
          private_sessions: [], mentions: [], mention_groups: [], diagnostics: { truncated: false },
          private_segments: [{ session_id: 'wxid_a', segment_index: 0, start_ts: 1760000000, end_ts: 1760000100, incoming_count: 1, outgoing_count: 1, message_count: 2, replied: true, anchor_local_id: 7, anchor_create_time: 1760000000 }],
        } });
      }
      if (url.startsWith('/api/chat/message?')) return json({ success: true, data: { _cursor: 'c.7', localId: 7, localType: 1, createTime: 1760000000, isSend: 0, senderUsername: 'wxid_a', parsedContent: '那天的话' } });
      return json({ success: true, data: [] });
    }));
    render(<App />);
    await act(async () => {});
    fireEvent.click(screen.getByRole('button', { name: '我的足迹' }));
    // 用 Testing Library 的 `waitFor` 而不是 vi 的：它让页面和足迹的读取在 `act()` 里完成
    fireEvent.click(await waitFor(() => screen.getByRole('button', { name: /^打开和.*的这段聊天$/ })));
    await act(async () => {});
    await act(async () => {});
    // 换到聊天页时不放弃查找：会话在那条消息附近打开
    expect(calls).toContain('/api/chat/message?session-id=wxid_a&local-id=7&create-time=1760000000&parsed=true');
    expect(calls.some(url => url.startsWith('/api/chat/messages') && url.includes('before=c.7'))).toBe(true);
    expect(document.querySelector('.message-pane')!.textContent).toContain('那天的话');
  });

  it('folds the sidebar from its bottom-left button and remembers it', async () => {
    await renderWith(null);
    fireEvent.click(screen.getByRole('button', { name: '收起侧边栏' }));
    expect(screen.getByRole('main').classList.contains('sidebar-collapsed')).toBe(true);
    expect(localStorage.getItem('weflow.sidebar')).toBe('folded');
    cleanup();
    await renderWith(null);
    expect(screen.getByRole('main').classList.contains('sidebar-collapsed')).toBe(true);
    fireEvent.click(screen.getByRole('button', { name: '展开侧边栏' }));
    expect(screen.getByRole('main').classList.contains('sidebar-collapsed')).toBe(false);
  });
});
