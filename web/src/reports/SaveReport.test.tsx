import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { reportHtml, reportSvg, withoutPictures } from './reportFiles';
import { SaveReport } from './SaveReport';

afterEach(() => {
  cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); document.body.innerHTML = '';
  for (const name of ['style', 'data-theme', 'data-skin']) document.documentElement.removeAttribute(name);
});

function report(): HTMLElement {
  const article = document.createElement('article');
  article.className = 'report';
  article.setAttribute('aria-label', '2025 年的年度报告');
  article.innerHTML = '<img class="avatar" src="https://wx.qlogo.cn/x" data-initial="林"><strong>12,345</strong><span>a < b & "c"</span>';
  document.body.append(article);
  return article;
}

describe('saving a report', () => {
  it('leaves the pictures out, their initials in their place', () => {
    const copy = withoutPictures(report());
    expect(copy.querySelector('img')).toBeNull();
    expect(copy.querySelector('.avatar-initial')?.textContent).toBe('林');
    expect(document.querySelector('article img')).toBeTruthy();
  });

  it('makes a page of its own in the colours of the theme in use', () => {
    document.documentElement.style.setProperty('--page-bg', '#25282c');
    const html = reportHtml(report(), 'WeFlow <2025>');
    expect(html).toMatch(/^<!doctype html>/);
    expect(html).toContain('<title>WeFlow &lt;2025&gt;</title>');
    expect(html).toContain('--page-bg: #25282c');
    expect(html).toContain('<article class="report" aria-label="2025 年的年度报告">');
    expect(html).not.toContain('qlogo');
    expect(html).toContain('a &lt; b &amp; "c"');
  });

  it('names the theme and the skin in use on the copy’s root, where a skin’s rules look for them (#830)', () => {
    Object.assign(document.documentElement.dataset, { theme: 'dark', skin: 'neumorphism' });
    expect(reportHtml(report(), 'x')).toContain('<html lang="zh-CN" data-theme="dark" data-skin="neumorphism"><head>');
    expect(reportSvg(report(), 600).svg).toMatch(/^<svg xmlns="http:\/\/www.w3.org\/2000\/svg" data-theme="dark" data-skin="neumorphism" width="600"/);
  });

  it('draws it as an SVG of XHTML, the size it takes', () => {
    const { svg, height } = reportSvg(report(), 600);
    expect(svg).toMatch(/^<svg xmlns="http:\/\/www.w3.org\/2000\/svg" width="600" height="\d+"><foreignObject/);
    expect(svg).toContain('<div xmlns="http://www.w3.org/1999/xhtml"');
    expect(svg).not.toContain('qlogo');
    expect(height).toBeGreaterThan(0);
    expect(document.body.children).toHaveLength(1);
  });

  it('hands the page to the browser named after the report, and says when it is not there yet', async () => {
    const saved = downloads();
    let shown: HTMLElement | null = null;
    render(<SaveReport report="annual:2025" find={() => shown} />);
    fireEvent.click(screen.getByRole('button', { name: '保存为网页' }));
    expect(screen.getByRole('alert').textContent).toBe('报告还没有生成好。');
    shown = report();
    fireEvent.click(screen.getByRole('button', { name: '保存为网页' }));
    await act(async () => {});
    expect(saved).toEqual(['WeFlow 2025 年的年度报告.html']);
    expect(screen.getByText(DONE)).toBeTruthy();
  });

  it('saves nothing while no report is shown, and lets go of what it said once another one is (#1077)', async () => {
    const saved = downloads();
    const article = report();
    const card = (key: string | null) => <SaveReport report={key} find={() => (key ? article : null)} />;
    const disabled = () => ['保存为图片', '保存为网页'].map(name => (screen.getByRole('button', { name }) as HTMLButtonElement).disabled);
    const { rerender } = render(card(null));
    expect(disabled()).toEqual([true, true]);
    rerender(card('annual:2025'));
    expect(disabled()).toEqual([false, false]);
    fireEvent.click(screen.getByRole('button', { name: '保存为网页' }));
    await act(async () => {});
    expect(screen.getByText(DONE)).toBeTruthy();
    // 换到双人报告、还没选好友：没有可以保存的，也不显示对年度报告的提示
    rerender(card(null));
    expect(disabled()).toEqual([true, true]);
    expect(screen.queryByText(DONE)).toBeNull();
    // 换回年度报告时，之前的提示不再出现
    rerender(card('annual:2025'));
    expect(screen.queryByText(DONE)).toBeNull();
    // 再保存一次，然后换到另一年
    fireEvent.click(screen.getByRole('button', { name: '保存为网页' }));
    await act(async () => {});
    expect(screen.getByText(DONE)).toBeTruthy();
    rerender(card('annual:2024'));
    expect(screen.queryByText(DONE)).toBeNull();
    expect(saved).toHaveLength(2);
  });
});

describe('saving a report as a picture', () => {
  /**
   * 浏览器画图片用到的部分（happy-dom 既不加载图片也不画画布）：图片按 `drawn` 加载或失败；画布按 `context`
   * 给出 2D 上下文，`toBlob` 交出 `png`。返回加载过的图片地址、画布的大小和画在上面的东西。
   */
  function canvas({ drawn = true, context = true, png = new Blob([new Uint8Array([0x89, 0x50, 0x4e, 0x47])], { type: 'image/png' }) as Blob | null } = {}) {
    const seen = { sources: [] as string[], size: [] as number[], calls: [] as unknown[][] };
    vi.stubGlobal('Image', class {
      decoding = '';
      onload?: () => void;
      onerror?: () => void;
      set src(value: string) { seen.sources.push(value); queueMicrotask(() => (drawn ? this.onload?.() : this.onerror?.())); }
    });
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockImplementation(function (this: HTMLCanvasElement) {
      seen.size = [this.width, this.height];
      return context ? {
        scale: (...args: unknown[]) => seen.calls.push(['scale', ...args]),
        drawImage: (_picture: unknown, ...args: unknown[]) => seen.calls.push(['drawImage', ...args]),
      } as unknown as CanvasRenderingContext2D : null;
    } as typeof HTMLCanvasElement.prototype.getContext);
    vi.spyOn(HTMLCanvasElement.prototype, 'toBlob').mockImplementation((done, type) => { seen.calls.push(['toBlob', type]); done(png); });
    return seen;
  }

  /** 报告在页面上宽 `width`、高 `height`（happy-dom 不排版）。 */
  function laidOut(article: HTMLElement, width: number, height: number) {
    Object.defineProperties(article, { clientWidth: { value: width }, scrollHeight: { value: height } });
    return article;
  }

  it('draws the report at twice its size, the pictures left out, and hands the PNG to the browser', async () => {
    const seen = canvas();
    const made: Blob[] = [];
    vi.spyOn(URL, 'createObjectURL').mockImplementation(blob => { made.push(blob as Blob); return 'blob:x'; });
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const saved: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) { saved.push(this.download); });
    const article = laidOut(report(), 700, 900);
    render(<SaveReport report="annual:2025" find={() => article} />);
    fireEvent.click(screen.getByRole('button', { name: '保存为图片' }));
    // 画好之前两个按钮都不能按，正在保存的转圈
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '保存为网页' }).disabled).toBe(true);
    expect(screen.getByRole('button', { name: '保存为图片' }).querySelector('.spin')).not.toBeNull();
    expect(await screen.findByText(DONE)).toBeTruthy();

    // 报告 700 像素宽，四周各留 24 像素；高度按报告排版后的高度
    const svg = decodeURIComponent(seen.sources[0].replace(/^data:image\/svg\+xml;charset=utf-8,/, ''));
    expect(svg).toMatch(/^<svg xmlns="http:\/\/www.w3.org\/2000\/svg" width="748" height="948"><foreignObject/);
    expect(svg).toContain('<strong>12,345</strong>');
    expect(svg).not.toContain('qlogo');
    expect(seen.size).toEqual([1496, 1896]);
    expect(seen.calls).toEqual([['scale', 2, 2], ['drawImage', 0, 0, 748, 948], ['toBlob', 'image/png']]);
    expect(saved).toEqual(['WeFlow 2025 年的年度报告.png']);
    expect(made[0].type).toBe('image/png');
    expect([...new Uint8Array(await made[0].arrayBuffer())]).toEqual([0x89, 0x50, 0x4e, 0x47]);
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '保存为网页' }).disabled).toBe(false);
  });

  it('keeps a narrow report as wide as a phone, and a wide one at the width of the page', async () => {
    const seen = canvas();
    downloads();
    const narrow = laidOut(report(), 200, 600);
    const { rerender } = render(<SaveReport report="annual:2025" find={() => narrow} />);
    fireEvent.click(screen.getByRole('button', { name: '保存为图片' }));
    await screen.findByText(DONE);
    expect(seen.calls).toContainEqual(['drawImage', 0, 0, 408, 648]);
    const wide = laidOut(report(), 1600, 600);
    rerender(<SaveReport report="annual:2024" find={() => wide} />);
    fireEvent.click(screen.getByRole('button', { name: '保存为图片' }));
    await waitFor(() => expect(seen.calls).toContainEqual(['drawImage', 0, 0, 928, 648]));
  });

  it('says why when the browser cannot draw it', async () => {
    downloads();
    const article = laidOut(report(), 700, 900);
    const cases: [Parameters<typeof canvas>[0], string][] = [
      [{ drawn: false }, '没能画出这份报告。'],
      [{ context: false }, '浏览器不能生成图片。'],
      [{ png: null }, '浏览器不能生成图片。'],
    ];
    for (const [browser, why] of cases) {
      vi.restoreAllMocks();
      const saved = downloads();
      canvas(browser);
      cleanup();
      render(<SaveReport report="annual:2025" find={() => article} />);
      fireEvent.click(screen.getByRole('button', { name: '保存为图片' }));
      expect((await screen.findByRole('alert')).textContent).toBe(why);
      expect(saved).toEqual([]);
      // 可以再试
      expect(screen.getByRole<HTMLButtonElement>('button', { name: '保存为图片' }).disabled).toBe(false);
    }
  });
});

const DONE = '已交给浏览器下载。头像换成了名字的第一个字。';

/** 此后交给浏览器下载的文件名。 */
function downloads(): string[] {
  const saved: string[] = [];
  // 用 spy 而不是直接赋值：所有测试文件共用同一个 `URL` 对象，`restoreAllMocks` 会把 spy 还原（#931）
  vi.spyOn(URL, 'createObjectURL').mockImplementation(() => 'blob:x');
  vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) { saved.push(this.download); });
  return saved;
}
