// compare.mjs 和 cli.mjs 的测试：用同一环境的两份小的 result.json（bench.py 写出的形状）生成要点、报告、
// HTML 和内存曲线。在这个文件夹里运行 `bun test`。
import { afterAll, describe, expect, test } from 'bun:test';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CURVES_NOTE, highlights, incomparable, inlineHtml, memorySeries, reportBlocks, svgCurves, toHtml } from './compare.mjs';

const MIB = 1024 * 1024;
const ENV = {
  key: 'k1',
  machine: { cpu: 'Test CPU', cpus: 16, memory_gib: 32 },
  method: 2,
  account: { manifest: '0123456789abcdef', layout: 7, seed: 1, messages: 200000, conversations: 300,
    profile: { hash: '3f2a9c', measured: '2026-11-01' } },
  load: { seconds: 90, workers: 4 },
};

/** 一条命令的汇总（bench.py 的 `summarize`）：`walls` 是每次运行的耗时，中位数取 `wall`。 */
function command(wall, walls, { failed = 0, unsupported = false, curve = [[0, 100], [1.2, 180], [2.4, 230]], items = 3001 } = {}) {
  const median = unsupported ? {} : {
    wall_ms: wall, first_batch_ms: null, user_ms: wall * 0.8, kernel_ms: wall * 0.1, peak_working_set: 230 * MIB,
    peak_job_commit: 260 * MIB, peak_threads: 8, read_bytes: 40 * MIB, write_bytes: 12 * MIB, page_faults: 30000,
    items_per_s: items / (wall / 1000),
  };
  return {
    argv: ['chat', 'x'], items, median, failed_runs: failed, unsupported,
    runs: walls.map(w => ({ exit_code: 0, wall_ms: w })).concat(Array.from({ length: failed }, () => ({ exit_code: 1, wall_ms: 5 }))),
    curve: unsupported ? [] : curve,
  };
}

/** 锚点保存的一条命令：只有中位数和各次的耗时。 */
const anchored = (wall, failed = 0) => ({ items: 1, median: { wall_ms: wall }, failed_runs: failed, unsupported: false, walls: [wall] });

function load(rps, p50, quarters, growth) {
  return {
    seconds: 90, workers: 4, started_ms: 80, requests: rps * 90, errors: 0, requests_per_s: rps,
    latency_ms: { p50, p95: p50 * 3, p99: p50 * 6, max: 400 },
    by_route: { search: { n: 900, errors: 0, p50: 12, p95: 30 }, 'messages-any-page': { n: 25000, errors: 0, p50: 2, p95: 6 },
      'new-kind': { n: 10, errors: 1, p50: 9, p95: 9 } },
    working_set_mib: { quarter_medians: quarters, peak: Math.max(...quarters) + 10, growth },
    peak_threads: 20, user_ms: 50000, kernel_ms: 9000, read_bytes: 0, write_bytes: 0, peak_job_commit: 400 * MIB,
    curve: [[0, 150], [45, 190], [90, quarters[3]]],
  };
}

const serveBench = (routes, exit_code = 0) => ({ exit_code, results: { results: routes } });

/** base：v1.0.0，也是锚点。 */
function base() {
  return {
    format: 1, commit: 'a'.repeat(40), ref: 'v1.0.0', version: 'weflow 1.0.0', binary_bytes: 9.5 * MIB,
    measured_at: '2026-11-26T15:00:00+00:00', runs: 5, only: null, env: ENV, os: 'Windows 10.0.26100',
    quiet: { samples: 30, p50_pct: 1.5, p95_pct: 4.2 },
    commands: {
      'export messages html': command(2000, [1950, 2000, 2100]),
      'chat search': command(300, [290, 300, 310]),
      'report annual': command(1000, [950, 1000, 1500]),
      'group ranking': command(400, [390, 400, 410]),
      'chat messages cursor': command(null, [], { unsupported: true }),
      'analytics overall': command(500, [480, 500, 520]),
    },
    load: load(812.4, 3.2, [180, 182, 183, 184], 2),
    serve_bench: serveBench({
      '[api] chat/sessions': { median: 40, note: '' }, '[sub] export': { median: 100 },
      '[api] chat/messages': { median: 10 }, '[api] old route': { median: 7, note: 'warm; status {404: 5}' },
    }),
    anchor: {
      commit: 'a'.repeat(40), binary_bytes: 9.5 * MIB,
      commands: { 'export messages html': anchored(1000), 'chat search': anchored(200), 'report annual': anchored(800),
        'group ranking': anchored(400), 'chat messages cursor': anchored(100), 'analytics overall': anchored(500) },
      load: { requests_per_s: 800, latency_ms: { p50: 3 } },
      serve_bench: serveBench({ '[api] chat/sessions': { median: 40 }, '[sub] export': { median: 100 } }),
    },
  };
}

/** head：在 base 之后测量；锚点的命令大多慢了 2%，`analytics overall` 的锚点慢了 20%。 */
function head() {
  return {
    ...base(), commit: 'b'.repeat(40), ref: 'feature@bbbbbbbbbb', version: 'weflow 1.1.0',
    binary_bytes: Math.round(10.4 * MIB), measured_at: '2026-11-27T15:00:00+00:00',
    quiet: { samples: 30, p50_pct: 2.5, p95_pct: 9 },
    commands: {
      'export messages html': command(1500, [1480, 1500, 1530]),
      'chat search': command(305, [295, 305, 315]),
      'report annual': command(1200, [1100, 1200, 1300]),
      'group ranking': command(410, [400, 420], { failed: 2 }),
      'chat messages cursor': command(40, [38, 40, 42], { items: 50 }),
      'analytics overall': command(560, [550, 560, 570]),
      'chat export-stats': command(90, [85, 90, 95]),
    },
    load: load(790.6, 3.4, [180, 190, 205, 215.4], 25.4),
    serve_bench: serveBench({
      '[api] chat/sessions': { median: 20 }, '[sub] export': { median: 130 }, '[api] chat/messages': { median: 10.4 },
      '[api] old route': { median: 6 }, '[api] new route': { median: 3 },
    }),
    anchor: {
      commit: 'a'.repeat(40), binary_bytes: 9.5 * MIB,
      commands: { 'export messages html': anchored(1020), 'chat search': anchored(204), 'report annual': anchored(816),
        'group ranking': anchored(408), 'chat messages cursor': anchored(102), 'analytics overall': anchored(600) },
      load: { requests_per_s: 784, latency_ms: { p50: 3.06 } },
      serve_bench: serveBench({ '[api] chat/sessions': { median: 41 }, '[sub] export': { median: 102 } }),
    },
  };
}

describe('incomparable', () => {
  test('two results of the same environment can be compared', () => {
    expect(incomparable(base(), head())).toBeNull();
  });

  test('what cannot be compared', () => {
    expect(incomparable(null, head())).toBe('缺少结果');
    expect(incomparable({ ...base(), format: 2 }, head())).toBe('无法识别的结果格式');
    expect(incomparable(base(), { ...head(), env: { ...ENV, key: 'k2' } })).toBe('两份结果的环境不同（k1 与 k2），无法比较');
  });
});

describe('highlights', () => {
  test('the lines of the release notes', () => {
    expect(highlights(base(), head())).toEqual([
      '二进制体积：9.5 MiB → 10.4 MiB（1.09×）',
      'head 存在运行失败的命令：`group ranking`',
      'base 有 1 条命令标为「还没有」（不作比较）：`chat messages cursor`',
      // 校正后仍超出噪声和 10% 的才算变化；`report annual` 两侧的取值范围重叠，`chat search` 在噪声以内
      '命令耗时变化：`export messages html` 2,000 → 1,500 ms（0.74×，已按锚点校正）；其余 2 条处于噪声范围内',
      '锚点漂移超过 10%、不作结论的命令：`analytics overall`',
      '`weflow serve` 持续负载：每秒请求数 812 → 791，延迟 p50 3.2 → 3.4 ms，工作集 184 → 215 MiB；head 的内存在后半段上升 25 MiB',
      // 有一侧不是每次都回答 200 的路由不比较
      'serve_bench：1 个路由加快 10% 以上，1 个变慢 10% 以上',
    ]);
  });

  test('a machine that drifted between the two measurements', () => {
    const b = base(), h = head();
    for (const [name, e] of Object.entries(h.anchor.commands)) e.median.wall_ms = b.anchor.commands[name].median.wall_ms * 1.08;
    const lines = highlights(b, h);
    expect(lines[1]).toBe('两次测量之间机器漂移 8.0%（以锚点耗时计），以下耗时已按锚点校正，仍需审慎看待');
    // 漂移在 10% 以内的命令按锚点校正后照常比较
    expect(lines).toContain('命令耗时变化：`export messages html` 2,000 → 1,500 ms（0.69×，已按锚点校正）；其余 3 条处于噪声范围内');
  });

  test('nothing to say beyond the noise', () => {
    const b = base(), h = base();
    h.commit = 'c'.repeat(40);
    h.serve_bench = serveBench({ '[api] chat/sessions': { median: 41 }, '[api] old route': { median: 6, note: 'status {404: 5}' } });
    h.load = { ...b.load, working_set_mib: { ...b.load.working_set_mib, growth: 20 } };
    expect(highlights(b, h)).toEqual([
      '二进制体积：9.5 MiB → 9.5 MiB（1.00×）',
      'base 有 1 条命令标为「还没有」（不作比较）：`chat messages cursor`',
      'head 有 1 条命令标为「还没有」（不作比较）：`chat messages cursor`',
      '命令耗时：5 条命令均处于噪声范围内',
      '`weflow serve` 持续负载：每秒请求数 812 → 812，延迟 p50 3.2 → 3.2 ms，工作集 184 → 184 MiB',
      'serve_bench：1 个路由均处于噪声范围内',
    ]);
  });

  test('a side whose every command failed and a load that did not finish', () => {
    const b = base(), h = head();
    for (const e of Object.values(h.commands)) e.failed_runs = 5;
    h.load = undefined;
    h.load_failed = 'weflow serve exited (1) before it listened';
    h.serve_bench = serveBench({ '[api] old route': { median: 1, note: 'status {500: 3}' } }, 1);
    const lines = highlights(b, h);
    expect(lines).toContain('head 的命令全部运行失败，详见报告');
    expect(lines).toContain('`weflow serve` 持续负载未完成，详见报告');
    expect(lines).toContain('serve_bench：没有两侧均可计时的路由，详见报告');
    expect(lines.some(line => line.startsWith('命令耗时'))).toBe(false);
  });
});

describe('reportBlocks', () => {
  const blocks = reportBlocks(base(), head());
  const after = (heading, kind) => blocks[blocks.findIndex(b => b.text === heading) + 1][kind];
  const table = heading => blocks.slice(blocks.findIndex(b => b.text === heading)).find(b => b.table);

  test('the two measurements and their environment', () => {
    expect(blocks[0]).toEqual({ h: 1, text: '基准测试：base 与 head' });
    expect(blocks[1].ul).toEqual([
      'base：`v1.0.0`（`aaaaaaaaaa`），测于 2026-11-26 15:00 UTC',
      // 名称里已经有提交，不另写提交
      'head：`feature@bbbbbbbbbb`，测于 2026-11-27 15:00 UTC',
      '环境 `k1`：Test CPU，16 线程，32 GiB，Windows 10.0.26100；测法版本 2',
      '基准账号：种子 1，200,000 条消息，300 个会话，profile `3f2a9c`（测于 2026-11-01）',
    ]);
    expect(after('两次测量的环境', 'p')).toContain('锚点耗时整体变化 2.0%，在 5% 以内。');
    expect(after('两次测量的环境', 'p')).toContain('base 1.5% / 4.2%，head 2.5% / 9%。');
    expect(table('两次测量的环境').rows).toContainEqual(['`analytics overall` 耗时 (ms)', '500', '600', '1.200× ⚠']);
  });

  test('the wall times with the drift of the anchor', () => {
    const walls = blocks.find(b => b.table && b.table.includes('校正后'));
    expect(walls.table).toEqual(['命令', 'base', 'head', 'head / base', '锚点漂移', '校正后']);
    expect(walls.rows).toContainEqual(['`export messages html`', '2,000（1,950–2,100）', '1,500（1,480–1,530）', '0.75× ▼', '1.020×', '0.74× ▼']);
    // 比值偏离超过 10%、取值范围却重叠：多半是有两种耗时的命令
    expect(walls.rows).toContainEqual(['`report annual`', '1,000（950–1,500）', '1,200（1,100–1,300）', '1.20× ▲，取值范围重叠', '1.020×', '1.18× ▲']);
    expect(walls.rows).toContainEqual(['`chat messages cursor`', '还没有', '40（38–42）', '-', '1.020×', '-']);
    // 只在一侧测过的命令不进表格
    expect(walls.rows.map(r => r[0])).not.toContain('`chat export-stats`');
  });

  test('what is left out of the comparison is said', () => {
    const ps = blocks.filter(b => 'p' in b).map(b => b.p);
    expect(ps).toContain('仅一侧测量过的命令，不作比较：`chat export-stats`');
    expect(ps).toContain('**部分运行失败**（不计入中位数）：`group ranking`（head 2 次）');
    expect(ps).toContain('「还没有」表示该版本尚不支持的命令（命令行无法识别该命令、选项或取值），不计为失败，也不作比较：base：`chat messages cursor`');
  });

  test('the sustained load and serve_bench', () => {
    const rows = table('`weflow serve` 持续负载').rows;
    expect(rows[0]).toEqual(['每秒请求数', '812', '791', '0.97×']);
    // 增长量和错误数不算比值
    expect(rows).toContainEqual(['第 2 段至第 4 段的增长 (MiB)', '2', '25', '-']);
    expect(rows).toContainEqual(['错误数', '0', '0', '-']);
    // 路由按查看页的名称排在前面，不认识的排在后面
    expect(blocks.filter(b => b.table && b.table[0] === '路由')[0].rows.map(r => r[0])).toEqual([
      '`/api/chat/messages`，大群任意一页', '`/api/chat/search`，全部会话', '`new-kind`']);
    // 有一侧不是每次都回答 200 的路由注明状态，不算比值
    expect(table('serve_bench').rows).toEqual([
      ['`[api] chat/messages`', '10', '10', '1.04×'],
      ['`[api] chat/sessions`', '40', '20', '0.50× ▼'],
      ['`[api] new route`', '-', '3', '-'],
      ['`[api] old route`', '7（状态 {404: 5}）', '6', '-'],
      ['`[sub] export`', '100', '130', '1.30× ▲'],
    ]);
  });

  test('routes and checks an older weflow does not support', () => {
    const b = base(), h = head();
    const refused = { median: 0.3, note: 'unsupported; status {400: 5}' };
    b.serve_bench = {
      exit_code: 0,
      results: {
        unsupported: ['search in the conversation: not supported by this weflow: unknown parameter `session`'],
        results: { '[api] chat/search': refused, '[sub] image': { median: 0.4, note: 'unsupported; 0/20 ok' } },
      },
    };
    h.serve_bench = serveBench({ '[api] chat/search': { median: 30 }, '[sub] image': { median: 120, note: '20/20 ok' } });
    // 锚点比工具旧：不支持的路由只量到报错的时间，不论机器快慢都差不多
    b.anchor.serve_bench = serveBench({ '[api] chat/sessions': { median: 40 }, '[api] a': refused, '[api] b': refused });
    h.anchor.serve_bench = serveBench({ '[api] chat/sessions': { median: 48 }, '[api] a': refused, '[api] b': refused });
    const blocks = reportBlocks(b, h);
    const at = heading => blocks.slice(blocks.findIndex(x => x.text === heading));
    expect(at('serve_bench').find(x => x.table).rows).toEqual([
      ['`[api] chat/search`', '0.3（不支持）', '30', '-'],
      ['`[sub] image`', '0.4（不支持）', '120', '-'],
    ]);
    expect(at('serve_bench')[1].p).toContain('不计为未通过：base 1 项，head 0 项。');
    // 漂移只看锚点正常回答的路由
    expect(at('两次测量的环境').find(x => x.table).rows).toContainEqual(['serve_bench：1 个路由漂移的中位数', '-', '-', '1.200× ⚠']);
    expect(highlights(b, h)).toContain('serve_bench：没有两侧均可计时的路由，详见报告');
  });

  test('a load that failed on one side', () => {
    const h = head();
    h.load = undefined;
    h.load_failed = 'weflow serve exited (2) before it listened:\nerror: unexpected argument';
    const failed = reportBlocks(base(), h);
    const i = failed.findIndex(b => b.text === '`weflow serve` 持续负载');
    expect(failed[i + 1].p).toBe('未完成或未测量：head：weflow serve exited (2) before it listened: error: unexpected argument');
  });
});

describe('HTML', () => {
  test('code and bold are kept, everything else is escaped', () => {
    expect(inlineHtml('`a<b>` 和 **粗体** & "q"')).toBe('<code>a&lt;b&gt;</code> 和 <strong>粗体</strong> &amp; &quot;q&quot;');
  });

  test('each kind of block', () => {
    expect(toHtml([{ h: 2, text: '`x`' }, { p: 'p' }, { ul: ['1', '<2>'] }, { table: ['h', '**b**'], rows: [['c', 'd']] }])).toBe(
      '<h2><code>x</code></h2>\n<p>p</p>\n<ul><li>1</li><li>&lt;2&gt;</li></ul>\n'
      + '<div class="scroll"><table><thead><tr><th>h</th><th><strong>b</strong></th></tr></thead>'
      + '<tbody><tr><td>c</td><td>d</td></tr></tbody></table></div>');
  });

  test('a whole report has no tag that did not come from a block', () => {
    const html = toHtml(reportBlocks(base(), head()));
    const tags = new Set([...html.matchAll(/<\/?([a-z0-9]+)/g)].map(m => m[1]));
    expect([...tags].sort()).toEqual(['code', 'div', 'h1', 'h2', 'h3', 'li', 'p', 'strong', 'table', 'tbody', 'td', 'th', 'thead', 'tr', 'ul']);
  });
});

describe('memory curves', () => {
  test('a chart per command both sides ran and one for the load', () => {
    const charts = memorySeries(base(), head());
    expect(charts.map(([title]) => title)).toEqual(['`export messages html`', '`chat search`', '`report annual`', '`group ranking`',
      '`chat messages cursor`', '`analytics overall`', '`weflow serve` 持续负载']);
    // 还没有这条命令的一侧没有曲线
    expect(charts[4][1].map(([side]) => side)).toEqual(['head']);
    expect(charts[6][1]).toEqual([['base', [[0, 150], [45, 190], [90, 184]]], ['head', [[0, 150], [45, 190], [90, 215.4]]]]);
    expect(CURVES_NOTE).toContain('300');
  });

  test('both axes start at 0 and end on a round number', () => {
    const svg = svgCurves([['base', [[0, 100], [1.2, 180], [2.4, 230]]], ['head', [[0, 100], [2, 150]]]]);
    expect(svg.startsWith('<svg viewBox="0 0 720 200" role="img" aria-label="工作集随时间变化">')).toBe(true);
    const labels = [...svg.matchAll(/>([^<]+)<\/text>/g)].map(m => m[1]);
    expect(labels).toEqual(['0 MiB', '100 MiB', '200 MiB', '300 MiB', '0 s', '1 s', '2 s', '3 s']);
    // 横轴到 3 s、纵轴到 300 MiB：左边距 64、右边距 24、下边距 24、上边距 10
    expect(svg).toContain('<polyline fill="none" class="base" stroke-width="1.5" points="64.0,120.7 316.8,76.4 569.6,48.7"><title>base</title></polyline>');
    expect(svg).toContain('class="head"');
  });

  test('no samples', () => {
    expect(svgCurves([])).toBe('<p>无采样数据。</p>');
    expect(svgCurves([['base', []]])).toBe('<p>无采样数据。</p>');
  });
});

describe('cli.mjs', () => {
  const dir = mkdtempSync(join(tmpdir(), 'compare-test-'));
  afterAll(() => rmSync(dir, { recursive: true, force: true }));
  const write = (name, value) => {
    const path = join(dir, name);
    writeFileSync(path, JSON.stringify(value));
    return path;
  };
  const cli = (...args) => spawnSync(process.execPath, [join(import.meta.dir, 'cli.mjs'), ...args], { encoding: 'utf8' });

  test('writes the highlights of two results', () => {
    const out = join(dir, 'out');
    const done = cli(write('base.json', base()), write('head.json', head()), '--out', out);
    expect(done.status).toBe(0);
    expect(readFileSync(join(out, 'highlights.md'), 'utf8')).toBe(highlights(base(), head()).map(line => `- ${line}\n`).join(''));
  });

  test('results that cannot be compared and a wrong command line', () => {
    const other = write('other.json', { ...head(), env: { ...ENV, key: 'k2' } });
    const done = cli(write('base.json', base()), other, '--out', join(dir, 'never'));
    expect(done.status).toBe(2);
    expect(done.stderr).toContain('两份结果的环境不同（k1 与 k2），无法比较');
    const wrong = cli(write('base.json', base()));
    expect(wrong.status).toBe(1);
    expect(wrong.stderr).toContain('usage: node cli.mjs');
  });
});
