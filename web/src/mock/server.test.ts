import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from '#test';
import type { DualReport, Job, ProfileSummary, UnrecognizedSummary } from '../api/contract.gen';
import type { Params, SampleAnswer } from '../api/client';
import type { SearchHit } from '../api/messages';
import { savedKey } from '../api/setup';
import { safeUrl } from '../links';
import { server } from './server';

// 示例服务端在页面（这里是整个测试运行）打开期间保留改动，其他测试文件也用它：
// 每个测试读取自己改过的东西，而不是示例数据一开始的样子。
afterEach(() => { vi.useRealTimers(); });

/** 回答里的数据；回答没有数据时抛出错误，错误信息里带上整个回答。 */
const data = <T>(answer: SampleAnswer): T => {
  if (!('data' in answer)) throw new Error('no data: ' + JSON.stringify(answer));
  return answer.data as T;
};
const ask = <T>(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, params: Params = {}) => data<T>(server.answer(method, path, params, false));
/** 按 `Prefer: respond-async` 的要求启动一个作业。 */
const start = (path: string, params: Params) => data<Job>(server.answer('POST', path, params, true));
const at = (ms: number) => vi.setSystemTime(ms);

const CONTRACT = JSON.parse(readFileSync(new URL('../../contract/openapi.json', import.meta.url), 'utf8'));
/** 契约里类型 `type` 的字段 `field` 的说明中，第一段反引号里的格式，如 `MM/DD HH:MM`。 */
const documentedFormat = (type: string, field: string): string =>
  String(CONTRACT.components.schemas[type].properties[field].description).split('`')[1];
/** `value` 是否符合 `format`：格式里的 Y、M、D、H、S 各对应一位数字，其余字符原样对应。 */
const fits = (value: string, format: string) =>
  value.length === format.length && [...format].every((c, i) => ('YMDHS'.includes(c) ? /\d/.test(value[i]) : c === value[i]));

describe('the sample server (#896)', () => {
  it('keeps settings in the page: the startup options, a new profile set up step by step, the account cleared', () => {
    ask('PUT', 'config/set', { key: 'serve_max_media', value: '3' });
    expect(ask('GET', 'api/config/get', { key: 'serve_max_media' })).toBe('3');
    ask('DELETE', 'config/unset', { key: 'serve_max_media' });
    expect(ask('GET', 'api/config/get', { key: 'serve_max_media' })).toBeNull();

    // 新加的档案是空的：设置好之前无法打开数据库
    ask('PUT', 'config/set', { key: 'current_profile', value: 'work' });
    const added = ask<ProfileSummary[]>('GET', 'api/config/profiles').find(p => p.current)!;
    expect(added).toMatchObject({ name: 'work', complete: false, decryptKey: false });
    expect(server.answer('GET', 'api/db/test', {}, false)).toEqual({ failed: { status: 400, code: 'config_error', message: '当前档案没有设置 db_path 或 wxid' } });
    const [dir] = ask<{ candidates: { path: string; exists: boolean }[] }>('GET', 'api/db/detect').candidates.filter(c => c.exists);
    const [account] = ask<{ accounts: { wxid: string }[] }>('GET', 'api/db/wxid', { root: dir.path }).accounts;
    ask('PUT', 'config/set', { key: 'db_path', value: dir.path });
    ask('PUT', 'config/set', { key: 'wxid', value: account.wxid });
    ask('POST', 'key/image', { save: true });
    expect(server.answer('GET', 'api/db/test', {}, false)).toMatchObject({ failed: { message: '当前档案没有设置 decrypt_key' } });
    ask('PUT', 'config/set', { key: 'decrypt_key', value: 'ab'.repeat(32) });
    expect(ask('GET', 'api/db/test')).toHaveProperty('accountDir');
    expect(ask<ProfileSummary[]>('GET', 'api/config/profiles').find(p => p.current)).toMatchObject({ complete: true, imageKeys: true });

    // 清除账号会把它从档案里去掉
    expect(ask<{ profileKeys: string[] }>('DELETE', 'cache/clear-account', { 'dry-run': true }).profileKeys).toEqual(['db_path', 'wxid', 'decrypt_key', 'image_xor_key', 'image_aes_key']);
    expect(ask('DELETE', 'cache/clear-account', { yes: true })).toHaveProperty('removedPaths');
    expect(ask<ProfileSummary[]>('GET', 'api/config/profiles').find(p => p.current)).toMatchObject({ complete: false, dbPath: null });
    ask('PUT', 'config/set', { key: 'current_profile', value: 'default' });
    expect(ask<ProfileSummary[]>('GET', 'api/config/profiles').map(p => [p.name, p.current, p.complete])).toEqual([['default', true, true], ['work', false, false]]);
  });

  it('leaves the people out of the statistics, and writes, reads and clears insights', () => {
    const before = ask<{ username: string }[]>('GET', 'api/analytics/rankings', { limit: 50 });
    expect(ask('PUT', 'analytics/excluded', { set: ['wxid_sample_xiaolu'] })).toEqual(['wxid_sample_xiaolu']);
    expect(ask('GET', 'api/analytics/excluded')).toEqual(['wxid_sample_xiaolu']);
    expect(ask<{ username: string }[]>('GET', 'api/analytics/rankings', { limit: 50 }).map(r => r.username)).toEqual(before.map(r => r.username).filter(u => u !== 'wxid_sample_xiaolu'));
    expect(ask('PUT', 'analytics/excluded', { set: '' })).toEqual([]);

    const unread = () => ask<{ unreadCount: number; total: number }>('GET', 'insight/records');
    const { unreadCount, total } = unread();
    expect(ask('PUT', 'insight/mark-read', { id: 'sample-insight-9' })).toEqual({ id: 'sample-insight-9' });
    expect(server.answer('PUT', 'insight/mark-read', { id: 'none' }, false)).toMatchObject({ failed: { status: 404, code: 'not_found' } });
    expect(unread()).toMatchObject({ unreadCount: unreadCount - 1, total });
    const made = ask<{ record: { sessionId: string; insight: string; read: boolean } }>('POST', 'insight/trigger', { 'session-id': 'wxid_sample_ajie' });
    expect(made.record).toMatchObject({ sessionId: 'wxid_sample_ajie', read: false });
    expect(made.record.insight).toContain('阿杰');
    expect(unread()).toMatchObject({ total: total + 1 });
    expect(ask('DELETE', 'insight/clear', { session: 'wxid_sample_ajie' })).toEqual({ removed: 2 });
  });

  it('ranks every chat and every member for a limit of 0, as the commands do (#1047)', () => {
    const chats = ask<{ username: string }[]>('GET', 'api/analytics/rankings', { limit: 50 });
    expect(ask<unknown[]>('GET', 'api/analytics/rankings', { limit: 1 })).toHaveLength(1);
    expect(ask<unknown[]>('GET', 'api/analytics/rankings', { limit: 0 })).toHaveLength(chats.length);

    const [group] = ask<{ username: string }[]>('GET', 'api/group/list');
    const members = ask<unknown[]>('GET', 'api/group/ranking', { 'chatroom-id': group.username, limit: 50 });
    expect(members.length).toBeGreaterThan(1);
    expect(ask<unknown[]>('GET', 'api/group/ranking', { 'chatroom-id': group.username, limit: 1 })).toHaveLength(1);
    expect(ask<unknown[]>('GET', 'api/group/ranking', { 'chatroom-id': group.username, limit: 0 })).toHaveLength(members.length);
  });

  it('runs jobs one after another, hands back a note for the file asked for, and cancels or forgets them', async () => {
    // 排在其他测试启动的作业之后，那时它们都已结束
    vi.useFakeTimers({ toFake: ['Date'], now: Date.now() + 3_600_000 });
    const t0 = Date.now();
    const listed = (id: string) => ask<Job[]>('GET', 'jobs').find(j => j.id === id)!;
    const first = start('export/messages?return=file', { 'session-id': 'wxid_sample_linmu', format: ['html', 'txt'], start: '2026-11-01' });
    const second = start('export/contacts?return=file', { format: 'excel' });
    expect(first).toMatchObject({ status: 'running', file: null });
    expect(first.command).toEqual(['weflow', '--json', '--progress', 'export', 'messages', '--session-id', 'wxid_sample_linmu', '--format', 'html', '--format', 'txt', '--start', '2026-11-01']);
    expect(second.status).toBe('queued');

    at(t0 + 800);
    expect(listed(first.id).progress).toMatchObject({ message: '正在导出', percent: expect.any(Number), formats: [{ name: 'html' }, { name: 'txt' }] });

    // 第一个结束后第二个才开始；第一个交回的说明写着要求了什么，以及示例数据不会导出
    at(t0 + 10_000);
    const done = listed(first.id);
    const next = listed(second.id);
    expect(done).toMatchObject({ status: 'succeeded', exitCode: 0, file: { name: 'WeFlow 示例数据说明.txt' } });
    expect(next.status).toBe('succeeded');
    expect(next.startedAt).toBe(done.finishedAt);
    const note = await (await fetch(server.media('jobs/' + done.id + '/file', {}))).text();
    expect(note).toBe('这是 WeFlow 网页的示例数据，连接 weflow serve 后才能导出真实记录。\n\n任务：导出聊天记录 · 林沐\n格式：html、txt\n时间范围：2026-11-01 至 最新\n');
    expect(ask<Job>('GET', 'jobs/' + done.id).result).toEqual({ success: true, data: { out: 'WeFlow 示例数据说明.txt' } });

    // 不带 `return=file` 的作业不交回文件；尚未结束的作业被取消，已经结束的被删掉
    const key = start('key/db', { save: true });
    expect(ask<Job>('DELETE', 'jobs/' + key.id).status).toBe('cancelled');
    ask('DELETE', 'jobs/' + done.id);
    expect(server.answer('GET', 'jobs/' + done.id, {}, false)).toMatchObject({ failed: { status: 404 } });
    expect(ask<Job[]>('GET', 'jobs').filter(j => [first.id, second.id, key.id].includes(j.id)).map(j => j.status)).toEqual(['succeeded', 'cancelled']);
  });

  it('saves the database key once its job has succeeded, as a job the page knows by its command (#1138)', () => {
    vi.useFakeTimers({ toFake: ['Date'], now: Date.now() + 7_200_000 });
    const t0 = Date.now();
    ask('PUT', 'config/set', { key: 'current_profile', value: 'keyed-by-job' });
    const keyed = () => ask<ProfileSummary[]>('GET', 'api/config/profiles').find(p => p.current)!.decryptKey;
    expect(keyed()).toBe(false);
    const job = start('key/db', { save: true });
    expect(savedKey(job)).toBe('db');
    at(t0 + 1000);
    expect(ask<Job>('GET', 'jobs/' + job.id).status).toBe('running');
    expect(keyed()).toBe(false);
    at(t0 + 10_000);
    expect(ask<Job>('GET', 'jobs/' + job.id)).toMatchObject({ status: 'succeeded', result: { success: true, data: { saved: ['decrypt_key'] } } });
    expect(keyed()).toBe(true);
    ask('PUT', 'config/set', { key: 'current_profile', value: 'default' });
  });

  it('reports what it did not recognize, each shape a row, without a link to submit it', () => {
    const { items, report } = ask<UnrecognizedSummary>('GET', 'db/unrecognized');
    const rows = report!.body.split('\n').filter(line => line.startsWith('| `'));
    expect(rows.map(row => row.split('`')[1].split(' ')[0])).toEqual(items.map(item => item.kind));
    for (const [i, item] of items.entries()) expect(rows[i]).toContain(`| ${item.count} |`);
    expect(safeUrl(report!.url)).toBeUndefined();
  });

  it('finds a voice by the text it was transcribed to, as the server does (#1719)', () => {
    const hits = ask<SearchHit[]>('GET', 'api/chat/search', { keyword: '鼠标悬停', parsed: 'true' });
    expect(hits.map(h => [h._session_id, h.localType, h.voiceTranscript])).toEqual([
      ['wxid_sample_linmu', 34, '按下去的阴影也重，鼠标悬停的时候最明显'],
    ]);
  });

  it('refuses the page\'s versions, which need a server', () => {
    expect(server.answer('GET', 'web/list', {}, false)).toEqual({ refused: true });
  });

  it('answers a dual report as the server does: the times in the contract\'s format, the sender only on the first chat', () => {
    const format = documentedFormat('DualMessage', 'createTimeStr');
    expect(documentedFormat('YearFirstChat', 'createTimeStr')).toBe(format);
    const friend = 'wxid_sample_xiaolu';
    const report = ask<DualReport>('POST', 'report/dual/generate', { friend, year: new Date().getFullYear() });
    const year = report.yearFirstChat!;
    const messages = [...report.firstChatMessages, ...year.firstThreeMessages];
    expect([report.firstChat!, year, ...messages].map(m => m.createTimeStr).filter(s => !fits(s, format))).toEqual([]);
    expect(report.firstChat!.senderUsername).toBe(friend);
    expect(messages.filter(m => m.senderUsername !== undefined)).toEqual([]);
    // 所有年份的报告没有「这一年」的第一次聊天
    expect(ask<DualReport>('POST', 'report/dual/generate', { friend, year: 0 }).yearFirstChat).toBeNull();
  });
});
