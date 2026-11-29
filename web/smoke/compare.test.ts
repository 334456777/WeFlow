// 逐像素比较两套截图（`bun run shots --compare`，#827）。比较本来在 Chrome 里解码图片、在画布上比较；
// 这里的页面就在测试里运行同一段比较，图片用一种只有尺寸和 RGBA 像素的格式代替 PNG，解码和画布按这种格式工作。
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from '#test';
import type { Browser } from './cdp.ts';
import { compare } from './compare.ts';

/** 宽 `width`、高 `height` 的图片，像素按行给出（RGBA），`note` 是不影响像素的附加字节（PNG 里的元数据）。 */
const picture = (width: number, height: number, pixels: number[][], note = 0) =>
  new Uint8Array([width, height, ...pixels.flat(), note]);
const decode = (bytes: Uint8Array) => ({ width: bytes[0], height: bytes[1], data: new Uint8ClampedArray(bytes.slice(2, 2 + bytes[0] * bytes[1] * 4)) });

/** 浏览器里比较用到的解码和画布，按上面的格式工作。 */
function canvasOfThisFormat() {
  vi.stubGlobal('createImageBitmap', async (blob: Blob) => decode(new Uint8Array(await blob.arrayBuffer())));
  vi.stubGlobal('OffscreenCanvas', class {
    pixels = new Uint8ClampedArray(0);
    constructor(readonly width: number, readonly height: number) {}
    getContext() {
      return {
        clearRect: () => { this.pixels = new Uint8ClampedArray(this.width * this.height * 4); },
        drawImage: (bitmap: { data: Uint8ClampedArray }) => { this.pixels = Uint8ClampedArray.from(bitmap.data); },
        getImageData: () => ({ data: Uint8ClampedArray.from(this.pixels) }),
        createImageData: (width: number, height: number) => ({ width, height, data: new Uint8ClampedArray(width * height * 4) }),
        putImageData: (image: { data: Uint8ClampedArray }) => { this.pixels = Uint8ClampedArray.from(image.data); },
      };
    }
    async convertToBlob() { return new Blob([new Uint8Array([this.width, this.height, ...this.pixels])]); }
  });
}

/** 在测试里运行页面代码的浏览器，记下打开和关闭的页面数。 */
function browser() {
  const pages = { opened: 0, closed: 0 };
  const fake = {
    newPage: async () => {
      pages.opened += 1;
      return { eval: async (fn: (...args: unknown[]) => unknown, ...args: unknown[]) => fn(...args), close: async () => { pages.closed += 1; } };
    },
  } as unknown as Browser;
  return { fake, pages };
}

let root = '';
beforeEach(() => { root = mkdtempSync(join(tmpdir(), 'weflow-shots-')); canvasOfThisFormat(); });
afterEach(() => { rmSync(root, { recursive: true, force: true }); vi.unstubAllGlobals(); });

const RED = [255, 0, 0, 255];
const WHITE = [255, 255, 255, 255];
const BLACK = [0, 0, 0, 255];
/** 浅灰副本里白色像素的颜色。 */
const PALE = [255, 255, 255, 255];
const shots = (dir: string, files: Record<string, Uint8Array>) => {
  mkdirSync(join(root, dir), { recursive: true });
  for (const [name, bytes] of Object.entries(files)) writeFileSync(join(root, dir, name), bytes);
};

describe('comparing two sets of shots (#827)', () => {
  it('counts the same shots, names the changed ones by where, how many and how much, and marks the change', async () => {
    const flat = picture(3, 2, Array(6).fill(WHITE));
    shots('a', {
      'chat.png': flat,
      'dark.png': picture(3, 2, Array(6).fill(WHITE)),
      'moments.png': flat,
      'gone.png': flat,
      'small.png': picture(3, 2, Array(6).fill(WHITE)),
      'notes.txt': new Uint8Array([1]),
    });
    shots('b', {
      'chat.png': flat,
      // 字节不同（元数据），像素相同
      'dark.png': picture(3, 2, Array(6).fill(WHITE), 9),
      // 第一行第二个变黑，第二行第三个变灰
      'moments.png': picture(3, 2, [WHITE, BLACK, WHITE, WHITE, WHITE, [235, 235, 235, 255]]),
      'new.png': flat,
      'small.png': picture(4, 2, Array(8).fill(WHITE)),
    });
    // 上一次比较留下的图先清掉
    shots('marks', { 'old.png': flat });
    const { fake, pages } = browser();
    const result = await compare(fake, join(root, 'a'), join(root, 'b'), join(root, 'marks'));
    expect(result).toEqual({
      same: 2,
      differences: [
        { file: 'gone.png', text: 'only before' },
        { file: 'moments.png', text: '2 pixels changed in 1,0–2,1, by 255 at most' },
        { file: 'new.png', text: 'only after' },
        { file: 'small.png', text: 'size 3×2 → 4×2' },
      ],
    });
    expect(pages).toEqual({ opened: 1, closed: 1 });
    expect(readdirSync(join(root, 'marks'))).toEqual(['moments.png']);
    // 改变的像素标红，其余是第二张的浅灰副本
    const marked = decode(new Uint8Array(readFileSync(join(root, 'marks', 'moments.png'))));
    const pixel = (i: number) => [...marked.data.slice(i * 4, i * 4 + 4)];
    expect([0, 1, 2, 3, 4, 5].map(pixel)).toEqual([PALE, RED, PALE, PALE, PALE, RED]);
  });

  it('shades the unchanged pixels by their brightness', async () => {
    shots('a', { 'x.png': picture(2, 1, [BLACK, [0, 0, 0, 255]]) });
    shots('b', { 'x.png': picture(2, 1, [BLACK, [10, 10, 10, 255]]) });
    const { fake } = browser();
    expect((await compare(fake, join(root, 'a'), join(root, 'b'), join(root, 'marks'))).differences).toEqual([{ file: 'x.png', text: '1 pixels changed in 1,0–1,0, by 10 at most' }]);
    const marked = decode(new Uint8Array(readFileSync(join(root, 'marks', 'x.png'))));
    // 黑色像素是最深的灰
    expect([...marked.data.slice(0, 4)]).toEqual([200, 200, 200, 255]);
  });

  it('leaves no marks when nothing changed, and says which set of shots is missing', async () => {
    shots('a', { 'x.png': picture(1, 1, [WHITE]) });
    shots('b', { 'x.png': picture(1, 1, [WHITE]) });
    const { fake, pages } = browser();
    expect(await compare(fake, join(root, 'a'), join(root, 'b'), join(root, 'marks'))).toEqual({ same: 1, differences: [] });
    expect(existsSync(join(root, 'marks'))).toBe(false);
    await expect(compare(fake, join(root, 'a'), join(root, 'none'), join(root, 'marks'))).rejects.toThrow('no shots in ' + join(root, 'none'));
    // 目录不存在时不打开页面
    expect(pages.opened).toBe(1);
  });
});
