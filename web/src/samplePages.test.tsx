// 没有连上服务端时各页面的读取（#879、#896）：每一步列出页面向示例服务端请求了什么（不列 `fields`），
// 以及页面显示的示例记录。示例服务端在整个测试运行期间保留改动（见 mock/server.test.ts）：
// 这里只改其他测试不读的东西。
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { App } from './App';
import type { Method, Params, SampleAnswer } from './api/client';
import { presetRanges } from './api/footprint';
import { threads } from './mock/chats';
import { timeline } from './mock/moments';
import { DEV, ME } from './mock/people';
import { server } from './mock/server';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
});

/** 没有服务端：事件流连不上，网页的请求也都发不出去。 */
class NoServer {
  onerror: ((event: Event) => void) | null = null;
  constructor(readonly url: string) {
    queueMicrotask(() => { if (!url.startsWith('/jobs/')) this.onerror?.(new Event('error')); });
  }
  addEventListener() {}
  close() {}
}

/** 示例服务端回答的请求：列表里的写法，以及回答。 */
let asked: { line: string; route: string; answer: SampleAnswer }[] = [];

/** 请求的参数写成查询参数：列表的每个值各写一次，空的参数和 `fields` 不写。 */
function query(params: Params): string {
  const words = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (key === 'fields' || value === undefined || value === null || value === '') continue;
    for (const item of Array.isArray(value) ? value : [value]) words.append(key, String(item));
  }
  return decodeURIComponent(words.toString());
}

/** 示例服务端本来的回答。 */
const ANSWER = server.answer;

/** 打开网页，等它从示例服务端读到会话列表、打开最新的会话。返回网页的 fetch 和记下请求的 spy。 */
async function start() {
  asked = [];
  const spy = vi.spyOn(server, 'answer').mockImplementation((method: Method, path: string, params: Params, async: boolean) => {
    const reply = ANSWER.call(server, method, path, params, async);
    const words = query(params);
    asked.push({ line: method + ' ' + path + (words ? (path.includes('?') ? '&' : '?') + words : ''), route: method + ' ' + path.split('?')[0], answer: reply });
    return reply;
  });
  vi.stubGlobal('EventSource', NoServer);
  const fetch = vi.fn(async (_url: string) => { throw new TypeError('没有服务端'); });
  vi.stubGlobal('fetch', fetch);
  render(<App />);
  // 示例服务端是第一次加载时才编译的单独模块，负载高时要等好几秒
  await waitFor(() => expect(document.querySelector('.message-pane')?.textContent).toContain('改成讲 WeFlow 自己的'), { timeout: 10_000 });
  return Object.assign(fetch, { answers: spy });
}

/** `step` 让页面向示例服务端发出的请求，从它开始到页面安静下来为止。 */
async function requestsOf(step: () => void, until?: () => void): Promise<string[]> {
  const from = asked.length;
  await act(async () => { step(); });
  if (until) await waitFor(until, { timeout: 5000 });
  await act(async () => {});
  await act(async () => {});
  return asked.slice(from).map(a => a.line);
}

/** 最后一次请求 `route` 时示例服务端回答的数据。 */
function answered<T>(route: string): T {
  const last = asked.filter(a => a.route === route).at(-1);
  if (!last || !('data' in last.answer)) throw new Error('没有回答 ' + route);
  return last.answer.data as T;
}

const nav = (name: string) => () => { fireEvent.click(within(screen.getByRole('navigation', { name: '主导航' })).getByRole('button', { name })); };
const card = (id: string) => document.querySelector<HTMLElement>(`[data-card="${id}"]`)!;
/** 设置的某个分组（#776），不管名称旁边显示的状态是什么。 */
const settingsSection = (name: string) => () => {
  fireEvent.click(within(screen.getByRole('navigation', { name: '设置分组' })).getByRole('button', { name: new RegExp('^' + name) }));
};
/** 一组名称和值（`<dt>`、`<dd>`）。 */
const facts = (root: Element) => Object.fromEntries(Array.from(root.querySelectorAll('dl > div'), row => [row.querySelector('dt')!.textContent, row.querySelector('dd')!.textContent]));

describe('the pages while no server is connected, answered by the sample server (#879)', () => {
  it('footprint: the range picked, the names of the people in it, and an AI summary of it (#209)', async () => {
    const fetch = await start();
    const [today, , , lastWeek] = presetRanges();
    expect((await requestsOf(nav('我的足迹'), () => expect(screen.getByRole('region', { name: '总览' })).toBeTruthy())).sort()).toEqual([
      'GET api/chat/contacts?parsed=true',
      `GET api/insight/footprint?start=${today.from}&end=${today.to}`,
    ]);
    expect(await requestsOf(() => { fireEvent.click(within(screen.getByRole('group', { name: '时间范围' })).getByRole('button', { name: '上周' })); },
      () => expect(screen.getByRole('button', { name: '上周' }).getAttribute('aria-pressed')).toBe('true'))).toEqual([
      `GET api/insight/footprint?start=${lastWeek.from}&end=${lastWeek.to}`,
    ]);
    // 显示的是示例服务端按示例的会话统计的上周
    const week = answered<{ summary: Record<string, number>; private_segments: { session_id: string }[]; mentions: unknown[] }>('GET api/insight/footprint');
    const s = week.summary;
    await waitFor(() => expect(facts(screen.getByRole('region', { name: '总览' }))).toEqual({
      给我发消息的人: `${s.private_inbound_people} 人`,
      我回复了: `${s.private_replied_people} 人 · ${Math.round(s.private_reply_rate * 100)}%`,
      我主动联系: `${s.private_outbound_people} 人`,
      '@我': `${s.mention_count} 次`,
      涉及群聊: `${s.mention_group_count} 个`,
    }));
    // 时间线上是联系人列表里的名字，不是微信号
    const events = screen.getByRole('region', { name: '联络时间线' }).querySelectorAll('.footprint-event');
    expect(events).toHaveLength(week.private_segments.length + week.mentions.length);
    expect(screen.getByRole('region', { name: '联络时间线' }).textContent).not.toContain('wxid_sample_');

    // AI 总结用的是选的范围
    const ai = card('footprint-ai');
    expect(await requestsOf(() => { fireEvent.click(within(ai).getByRole('button', { name: '总结「上周」' })); },
      () => expect(within(ai).getByLabelText('AI 足迹总结')).toBeTruthy())).toEqual([expect.stringMatching(/^POST insight\/footprint-summary\?payload-json=\{"range_label":"上周","summary":\{/)]);
    expect(within(ai).getByLabelText('AI 足迹总结').textContent).toMatch(/^上周上周里，大部分对话都围绕 WeFlow：.*（示例数据）$/);
    // 什么都没有发给服务端
    expect(fetch.mock.calls.filter(([url]) => String(url).includes('/api/'))).toEqual([]);
  }, 15_000);

  it('database backup: what the sample backup holds and what it misses (#212)', async () => {
    await start();
    await requestsOf(nav('数据库备份'));
    const path = screen.getByRole<HTMLInputElement>('textbox', { name: '备份的路径' });
    expect(path.value).toBe('weflow-backup.zip');
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '查看' })); },
      () => expect(screen.getByLabelText('备份的内容')).toBeTruthy())).toEqual(['GET backup/inspect?path=weflow-backup.zip']);
    const manifest = screen.getByLabelText('备份的内容');
    expect(facts(manifest)).toMatchObject({
      账号: ME, 'WeFlow 版本': '6.0.0',
      数据库: '8 个 · 325.8 MB', 图片: '24 个 · 6.0 MB', 视频: '1 个 · 6.0 MB', 文件: '3 个 · 4.9 MB', 表情: '6 个 · 259.3 KB',
    });
    expect(manifest.querySelector('.backup-gap')?.textContent).toBe('1 个文件读不了，没有备份进去：msg/attach/9f2c/2026-11/Img/0025.dat');
    // 恢复要先填文件夹
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '恢复' }).disabled).toBe(true);
  }, 15_000);

  it('insight mailbox: how one insight was written, read as it opens (#210)', async () => {
    await start();
    await requestsOf(nav('灵感信箱'), () => expect(screen.getByRole('article', { name: '陈屿的见解' })).toBeTruthy());
    const insight = screen.getByRole('article', { name: '陈屿的见解' });
    // 已读的见解：点开生成过程不再标为已读
    expect(await requestsOf(() => { fireEvent.click(within(insight).getByRole('button', { name: '生成过程' })); },
      () => expect(insight.querySelector('.insight-log')).not.toBeNull())).toEqual(['GET api/insight/get?id=sample-insight-4']);
    expect(facts(insight)).toEqual({
      模型: 'sample-model', 用时: '1.8 秒', 上下文: '20 条消息',
      提示: '和「陈屿」最近 20 条消息（示例数据，不是真实的聊天）……',
      模型原文: '陈屿提到基准测试的机器今晚维护，下周想试 PGO。可以把 WebUI 常用的几个读取加进 pgo-build.sh 的训练清单。',
    });
    expect(await requestsOf(() => { fireEvent.click(within(insight).getByRole('button', { name: '收起生成过程' })); })).toEqual([]);
    expect(insight.querySelector('.insight-log')).toBeNull();
  }, 15_000);

  it('group analytics: the messages of the first group by kind and hour, its members, and one member\'s messages (#207)', async () => {
    await start();
    await requestsOf(nav('聊天分析'), () => expect(document.querySelector('.analytics-page')?.textContent).toContain('聊得最多的人'));
    expect(await requestsOf(() => { fireEvent.click(within(screen.getByRole('group', { name: '分析哪种聊天' })).getByRole('button', { name: '群聊' })); },
      () => expect(screen.getByRole('region', { name: '最活跃的成员' })).toBeTruthy())).toEqual([
      'GET api/group/list',
      `GET api/group/media?chatroom-id=${DEV}`,
      `GET api/group/hours?chatroom-id=${DEV}`,
      `GET api/group/ranking?chatroom-id=${DEV}&limit=20`,
    ]);
    // 按示例里开发群的消息统计
    const said = threads.get(DEV)!.filter(m => m.senderUsername);
    expect(document.querySelector('.group-picker')?.textContent).toBe('WeFlow 开发群7 位成员');
    expect(screen.getByRole('region', { name: '消息类型' }).querySelector('h2')?.textContent).toBe(`消息类型 共 ${said.length} 条`);
    const hours = answered<{ hourlyDistribution: Record<string, number> }>('GET api/group/hours').hourlyDistribution;
    expect(Object.values(hours).reduce((a, b) => a + b, 0)).toBe(said.length);
    const ranked = Array.from(screen.getByRole('region', { name: '最活跃的成员' }).querySelectorAll('.rank-line'), line => line.textContent);
    const chen = said.filter(m => m.senderUsername === 'wxid_sample_chenyu');
    expect(ranked).toContain(`陈屿${chen.length} 条`);

    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '查看陈屿的统计' })); },
      () => expect(document.querySelector('.member-messages')).not.toBeNull())).toEqual([
      `GET api/group/member?chatroom-id=${DEV}&username=wxid_sample_chenyu`,
      `GET api/group/member-messages?chatroom-id=${DEV}&username=wxid_sample_chenyu&limit=50`,
    ]);
    // 成员的消息，最新的在前
    expect(Array.from(document.querySelectorAll('.member-messages .clamp-3'), m => m.textContent)).toEqual(chen.map(m => m.parsedContent).reverse());
    expect(facts(screen.getByRole('region', { name: '成员总览' }))).toMatchObject({ 消息: `${chen.length} 条` });
    // 不到一页：没有更早的消息可以读
    expect(screen.queryByRole('button', { name: '显示更早的消息' })).toBeNull();
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '返回「WeFlow 开发群」的统计' })); },
      () => expect(screen.getByRole('region', { name: '最活跃的成员' })).toBeTruthy())).toEqual([
      `GET api/group/media?chatroom-id=${DEV}`,
      `GET api/group/hours?chatroom-id=${DEV}`,
      `GET api/group/ranking?chatroom-id=${DEV}&limit=20`,
    ]);
  }, 15_000);

  it('dual report: a friend picked from the people chatted with, this year and all years (#208)', async () => {
    await start();
    const year = new Date().getFullYear();
    await requestsOf(nav('年度报告'), () => expect(document.querySelector('article.report')).not.toBeNull());
    expect(await requestsOf(() => { fireEvent.click(within(screen.getByRole('group', { name: '哪种报告' })).getByRole('button', { name: '双人' })); },
      () => expect(screen.getByText('选一位好友，生成你们两个人的报告。')).toBeTruthy())).toEqual([]);
    expect((await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '选择一位好友' })); },
      () => expect(screen.getByRole('listbox', { name: '好友' })).toBeTruthy())).sort()).toEqual([
      'GET api/analytics/exclude-candidates',
      'GET api/analytics/rankings?limit=20',
    ]);
    // 聊得最多的在前，然后是其他人
    const friends = Array.from(screen.getByRole('listbox', { name: '好友' }).querySelectorAll('.conversation-name'), name => name.textContent);
    expect(friends.slice(0, 3)).toEqual(['小鹿', '林沐', '陈屿']);
    expect(friends).toContain('大兵');
    expect(new Set(friends).size).toBe(friends.length);

    expect(await requestsOf(() => { fireEvent.click(within(screen.getByRole('listbox', { name: '好友' })).getByRole('option', { name: '阿杰' })); },
      () => expect(screen.getByRole('article', { name: `阿远和阿杰的 ${year} 年双人报告` })).toBeTruthy())).toEqual([
      `POST report/dual/generate?friend=wxid_sample_ajie&year=${year}`,
    ]);
    const report = screen.getByRole('article', { name: `阿远和阿杰的 ${year} 年双人报告` });
    expect(within(report).getByRole('region', { name: '总览' }).querySelector('.report-big')?.textContent).toBe('1,190');
    expect(Array.from(within(report).getByRole('list', { name: '最早的几条消息' }).querySelectorAll('.clamp-3'), m => m.textContent)).toEqual(['404 的兄弟们拉个群？', '拉！', '我来建']);
    expect(Array.from(within(report).getByRole('list', { name: `${year} 年最早的几条消息` }).querySelectorAll('.clamp-3'), m => m.textContent)).toEqual(['新年快乐，今年乒乓球赢你', '做梦 😏']);
    // 全部年份的报告按这些年统计
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '全部年份' })); },
      () => expect(screen.getByRole('article', { name: '阿远和阿杰的双人报告' })).toBeTruthy())).toEqual([
      'POST report/dual/generate?friend=wxid_sample_ajie&year=0',
    ]);
    expect(screen.getByRole('article', { name: '阿远和阿杰的双人报告' }).querySelector('.report-big')?.textContent).toBe('3,094');
  }, 15_000);

  it('Moments: who posts, named by the whole contact table, and one poster\'s posts (#202)', async () => {
    await start();
    const posts = (who: string) => timeline.filter(p => p.username === who).length;
    expect((await requestsOf(nav('朋友圈'), () => expect(screen.getByRole('button', { name: /^全部朋友圈/ })).toBeTruthy())).sort()).toEqual([
      'GET api/chat/contacts',
      'GET api/sns/post-counts?prefer-cache=true',
      'GET api/sns/stats?prefer-cache=true',
      'GET api/sns/timeline?limit=20&offset=0',
    ]);
    expect(screen.getByRole('button', { name: `全部朋友圈，${timeline.length} 条` })).toBeTruthy();
    // 名字按联系人表取：有备注时用备注，没有时用昵称；账号本人是「我」
    expect(screen.getByRole('button', { name: `只看小鹿，${posts('wxid_sample_xiaolu')} 条` })).toBeTruthy();
    expect(screen.getByRole('button', { name: `只看陈老师（书法），${posts('wxid_sample_teacherchen')} 条` })).toBeTruthy();
    expect(screen.getByRole('button', { name: `只看何夕，${posts('wxid_sample_hexi')} 条` })).toBeTruthy();
    expect(screen.getByRole('button', { name: `只看我，${posts(ME)} 条` })).toBeTruthy();
    expect(facts(card('moments-stats'))).toEqual({
      朋友圈: `${timeline.length} 条`, 发布者: `${new Set(timeline.map(p => p.username)).size} 人`, 我发的: `${posts(ME)} 条`,
    });

    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: /^只看小鹿/ })); },
      () => expect(document.querySelectorAll('.moment-text')).toHaveLength(posts('wxid_sample_xiaolu')))).toEqual([
      'GET api/sns/timeline?limit=20&offset=0&user=wxid_sample_xiaolu',
    ]);
    expect(Array.from(document.querySelectorAll('.moment-text'), p => p.textContent)).toContain('收到花了 🌷 某人这次真的没加班');
  }, 15_000);

  it('cache settings: the size of each part, and one part cleared after showing what goes (#213)', async () => {
    await start();
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    expect(await requestsOf(settingsSection('缓存'), () => expect(document.querySelector('.cache-list')).not.toBeNull())).toEqual(['GET api/cache/list']);
    const row = (title: string) => screen.getByRole('button', { name: '清理' + title }).closest('li')!;
    expect(row('表情').querySelector('.cache-size')?.textContent).toBe('17.0 MB · 214 个文件');
    expect(row('图片').querySelector('.cache-size')?.textContent).toBe('393.0 MB · 1,284 个文件');
    // 没有文件的部分不能清理
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '清理旧的运行时' }).disabled).toBe(true);

    // 这里清理的表情缓存，其他测试都不读
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '清理表情' })); },
      () => expect(screen.getByRole('group', { name: '将要清理的内容' })).toBeTruthy())).toEqual(['DELETE cache/clear?emojis=true&dry-run=true']);
    expect(screen.getByRole('group', { name: '将要清理的内容' }).textContent).toContain('C:\\Users\\sample\\AppData\\Local\\weflow\\cache\\emojis');
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '确认清理' })); },
      () => expect(row('表情').textContent).toContain('已清理表情，释放 17.0 MB。'))).toEqual([
      'DELETE cache/clear?emojis=true&yes=true',
      'GET api/cache/list',
    ]);
    expect(row('表情').querySelector('.cache-size')?.textContent).toBe('0 B');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '清理表情' }).disabled).toBe(true);
    expect(row('图片').querySelector('.cache-size')?.textContent).toBe('393.0 MB · 1,284 个文件');
  }, 15_000);

  it('AI settings: a test of the sample model, and the models its service lists (#210)', async () => {
    await start();
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    await requestsOf(settingsSection('AI 见解'), () => expect(screen.getByRole('button', { name: '测试连接' })).toBeTruthy());
    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '测试连接' })); },
      () => expect(document.querySelector('.ai-probe.ok')).not.toBeNull())).toEqual(['POST insight/test']);
    const probe = document.querySelector('.ai-probe.ok')!;
    expect(probe.querySelector('.ai-probe-facts')?.textContent).toBe('sample-model · 0.8 秒');
    expect(probe.querySelector('blockquote')?.textContent).toBe('连接成功');
    expect(probe.querySelector('code')?.textContent).toBe('https://api.example.com/v1/chat/completions');

    expect(await requestsOf(() => { fireEvent.click(screen.getByRole('button', { name: '获取模型列表' })); },
      () => expect(screen.getByRole('group', { name: '服务提供的模型（3 个）' })).toBeTruthy())).toEqual(['GET insight/models']);
    const models = screen.getByRole('group', { name: '服务提供的模型（3 个）' });
    expect(within(models).getAllByRole('button').map(b => [b.textContent, b.getAttribute('aria-pressed')])).toEqual([
      ['sample-model示例模型', 'true'], ['sample-model-mini示例模型 Mini', 'false'], ['sample-reasoner示例推理模型', 'false'],
    ]);
    // 选一个只改表单，保存之前不写进设置
    expect(await requestsOf(() => { fireEvent.click(within(models).getByRole('button', { name: /sample-reasoner/ })); })).toEqual([]);
    expect(screen.getByLabelText<HTMLInputElement>('模型').value).toBe('sample-reasoner');
    expect(screen.getByText('有未保存的修改。')).toBeTruthy();
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '测试连接' }).disabled).toBe(true);
  }, 15_000);

  it('a voice message plays the sample\'s sound, one at a time (#879)', async () => {
    await start();
    const media = vi.spyOn(server, 'media');
    const sounds: { src: string; paused: boolean; element: { onplaying?: () => void; onended?: () => void } }[] = [];
    vi.stubGlobal('Audio', class {
      currentTime = 0;
      onplaying?: () => void;
      onended?: () => void;
      onerror?: () => void;
      constructor(readonly src: string) { sounds.push({ src, paused: true, element: this }); }
      play() { sounds.find(s => s.element === this)!.paused = false; return Promise.resolve(); }
      pause() { sounds.find(s => s.element === this)!.paused = true; }
    });
    const zhou = threads.get(DEV)!.find(m => m.localType === 34)!;
    fireEvent.click(screen.getByRole('button', { name: '播放语音，6″' }));
    expect(media).toHaveBeenCalledWith('api/chat/voice-data', expect.objectContaining({
      'session-id': DEV, 'local-id': zhou.localId, 'server-id': zhou.serverId, sender: 'wxid_sample_zhouzhou',
    }));
    // 一段 1.2 秒、8 kHz 的 WAV
    const wav = Uint8Array.from(atob(sounds[0].src.replace(/^data:audio\/wav;base64,/, '')), c => c.charCodeAt(0));
    const view = new DataView(wav.buffer);
    expect([String.fromCharCode(...wav.slice(0, 4)), String.fromCharCode(...wav.slice(8, 12))]).toEqual(['RIFF', 'WAVE']);
    expect([view.getUint32(24, true), view.getUint32(40, true)]).toEqual([8000, 8000 * 1.2 * 2]);
    expect(screen.getByRole('button', { name: '播放语音，6″' }).classList.contains('loading')).toBe(true);
    act(() => sounds[0].element.onplaying?.());
    const playing = screen.getByRole('button', { name: '暂停语音，6″' });
    fireEvent.click(playing);
    expect(sounds[0].paused).toBe(true);
    expect(screen.getByRole('button', { name: '播放语音，6″' }).classList.contains('idle')).toBe(true);
    // 再按一次从头播放同一段，播放完回到开始的样子
    fireEvent.click(screen.getByRole('button', { name: '播放语音，6″' }));
    expect(sounds).toHaveLength(1);
    act(() => sounds[0].element.onplaying?.());
    act(() => sounds[0].element.onended?.());
    expect(screen.getByRole('button', { name: '播放语音，6″' }).classList.contains('idle')).toBe(true);
  }, 15_000);

  it('says in its own words why a read failed that the server did not answer, unless it shows the page\'s own errors (#1421)', async () => {
    const { answers } = await start();
    // 示例服务端自己出了错（不是服务端回答的失败）
    answers.mockImplementation((method, path, params, async) => {
      if (path === 'api/cache/list' || path === 'insight/footprint-summary') throw new TypeError("Cannot read properties of undefined (reading 'bytes')");
      return ANSWER.call(server, method, path, params, async);
    });
    // 缓存用 apiReason：只有服务端给的原因才照原样显示，其余的用页面自己的话
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    await requestsOf(settingsSection('缓存'), () => expect(screen.getByRole('alert')).toBeTruthy());
    expect(screen.getByRole('alert').textContent).toBe('读不到缓存。');
    // 足迹的 AI 总结用 errorReason：页面和 api 代码的错误也照原样显示
    await requestsOf(nav('我的足迹'), () => expect(screen.getByRole('region', { name: '总览' })).toBeTruthy());
    const ai = card('footprint-ai');
    await requestsOf(() => { fireEvent.click(within(ai).getByRole('button', { name: /^总结/ })); }, () => expect(within(ai).getByRole('alert')).toBeTruthy());
    expect(within(ai).getByRole('alert').textContent).toBe("Cannot read properties of undefined (reading 'bytes')");
  }, 15_000);

  it('settings that need a server say so and lead to the connection (#776)', async () => {
    await start();
    fireEvent.click(screen.getByRole('button', { name: '设置' }));
    const rows = within(screen.getByRole('navigation', { name: '设置分组' }));
    // 示例服务端能回答的分组照常显示状态，需要真的服务端的标为连接后可用
    expect(rows.getByRole('button', { name: /^命令控制台/ }).textContent).toBe('命令控制台连接后可用');
    expect(rows.getByRole('button', { name: /^缓存/ }).textContent).toBe('缓存各部分的大小和清理');
    settingsSection('命令控制台')();
    const section = screen.getByRole('region', { name: '命令控制台' });
    expect(section.querySelector('.setting-copy')?.textContent).toBe('未连接连接 weflow serve 后才能使用。');
    fireEvent.click(within(section).getByRole('button', { name: '查看连接状态' }));
    expect(rows.getByRole('button', { name: /^连接状态/ }).getAttribute('aria-current')).toBe('true');
    expect(screen.getByRole('region', { name: '连接状态' })).toBeTruthy();
    expect(section.closest('.settings-detail')?.hasAttribute('hidden')).toBe(true);
  }, 15_000);
});
