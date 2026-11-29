import { afterEach, describe, expect, it, vi } from '#test';
import { canFly, fly, FRAME_NAME, frameFlight, frameVars, inSight, MEDIA_NAME, thumbnailOf } from './previewMotion';

afterEach(() => { document.body.innerHTML = ''; Reflect.deleteProperty(document, 'startViewTransition'); vi.restoreAllMocks(); });

// happy-dom 不加载图片：按浏览器的说法把图片标成已经加载
function loaded(img: HTMLImageElement, width: number, height: number) {
  Object.defineProperty(img, 'complete', { value: true });
  Object.defineProperty(img, 'naturalWidth', { value: width });
  Object.defineProperty(img, 'naturalHeight', { value: height });
  return img;
}

describe('the preview flying from its thumbnail (#194)', () => {
  it('finds the loaded thumbnail of the control it opens from', () => {
    document.body.innerHTML = '<button id="a"><img></button><button id="b"><span><img></span></button><button id="c">no picture</button>';
    const [first, second] = Array.from(document.querySelectorAll('img'));
    // 还没加载：没有可以飞的图片，也没有确定预览大小用的形状
    expect(thumbnailOf(document.getElementById('a'))).toBeNull();
    loaded(second, 240, 180);
    expect(thumbnailOf(document.getElementById('c'), second.parentElement, document.getElementById('a'))).toBe(second);
    loaded(first, 120, 160);
    expect(thumbnailOf(document.getElementById('a'), second)).toBe(first);
    expect(thumbnailOf(null, undefined)).toBeNull();
  });

  it('flies back only to a thumbnail still on the page and at least partly on the screen', () => {
    document.body.innerHTML = '<img id="thumb">';
    const thumb = document.getElementById('thumb')!;
    const at = (x: number, y: number, width: number, height: number) => vi.spyOn(thumb, 'getBoundingClientRect').mockReturnValue(new DOMRect(x, y, width, height));
    at(40, 300, 160, 120);
    expect(inSight(thumb)).toBe(true);
    // 只有一角还在屏幕的左上角
    at(-150, -100, 160, 120);
    expect(inSight(thumb)).toBe(true);
    // 滚出了屏幕的上方、下方、左边和右边
    for (const [x, y] of [[40, -130], [40, window.innerHeight], [-170, 300], [window.innerWidth, 300]]) {
      at(x, y, 160, 120);
      expect(inSight(thumb)).toBe(false);
    }
    // 不显示（如所在的面板收起了）
    at(0, 0, 0, 0);
    expect(inSight(thumb)).toBe(false);
    // 已经不在页面上
    at(40, 300, 160, 120);
    thumb.remove();
    expect(inSight(thumb)).toBe(false);
  });

  it('flies only where the browser can and no less motion is asked for', () => {
    expect(canFly(false)).toBe(false);
    Object.defineProperty(document, 'startViewTransition', { configurable: true, value: () => ({}) });
    expect(canFly(false)).toBe(true);
    expect(canFly(true)).toBe(false);
  });

  it('names the thumbnail before the change and what it turned into after, then neither', async () => {
    document.body.innerHTML = '<img id="from"><img id="to" hidden>';
    const from = document.getElementById('from')!;
    const to = document.getElementById('to')!;
    const seen: string[] = [];
    let done!: () => void;
    Object.defineProperty(document, 'startViewTransition', {
      configurable: true,
      value: (update: () => void) => {
        seen.push('before: ' + from.style.viewTransitionName);
        update();
        seen.push('after: ' + from.style.viewTransitionName + ' / ' + to.style.viewTransitionName);
        return { finished: new Promise<void>(resolve => { done = resolve; }) };
      },
    });
    const change = vi.fn(() => { to.hidden = false; });
    const flight = fly(from, change, () => (to.hidden ? null : to));
    expect(change).toHaveBeenCalledTimes(1);
    expect(seen).toEqual(['before: ' + MEDIA_NAME, 'after:  / ' + MEDIA_NAME]);
    done();
    expect(await flight).toBe(true);
    expect(to.style.viewTransitionName).toBe('');
    expect(from.style.viewTransitionName).toBe('');
  });

  it('leaves the names to a flight that cuts it short (#844)', async () => {
    document.body.innerHTML = '<img id="media"><img id="thumb">';
    const media = document.getElementById('media')!;
    const thumb = document.getElementById('thumb')!;
    const ends: (() => void)[] = [];
    Object.defineProperty(document, 'startViewTransition', {
      configurable: true,
      value: (update: () => void) => {
        update();
        return { finished: new Promise<void>(resolve => { ends.push(resolve); }) };
      },
    });
    // 正飞回缩略图，落地之前又从同一个缩略图打开
    const back = fly(media, () => {}, () => thumb);
    expect(thumb.style.viewTransitionName).toBe(MEDIA_NAME);
    const again = fly(thumb, () => {}, () => media);
    ends[0]();
    expect(await back).toBe(false);
    expect(media.style.viewTransitionName).toBe(MEDIA_NAME);
    ends[1]();
    expect(await again).toBe(true);
    expect([media.style.viewTransitionName, thumb.style.viewTransitionName]).toEqual(['', '']);
  });
});

describe('the frame flying with the picture (#339)', () => {
  it('scales and shifts the frame so that its picture lies on the thumbnail', () => {
    const frame = { left: 100, top: 80, width: 440, height: 420 };
    const media = { left: 120, top: 130, width: 400, height: 300 };
    const thumb = { left: 10, top: 500, width: 100, height: 75 };
    const vars = frameVars(frame, media, thumb);
    expect(vars).toMatchObject({ '--frame-w': '440px', '--frame-h': '420px', '--frame-sx': '0.25', '--frame-sy': '0.25', '--frame-tx': '-5px', '--frame-ty': '-12.5px' });
    // 开始时框的位置和大小与缩略图相同，缩放后框的截图里的图片正好从这个位置的左上角开始
    const at = (axis: 'x' | 'y') => {
      const [corner, offset, scale] = axis === 'x' ? [thumb.left, media.left - frame.left, 0.25] : [thumb.top, media.top - frame.top, 0.25];
      return corner + parseFloat(vars['--frame-t' + axis]) + offset * scale;
    };
    expect([at('x'), at('y')]).toEqual([thumb.left, thumb.top]);
    expect(media.width * 0.25).toBe(thumb.width);
  });

  it('keeps the marks of a frame flight begun before the last one ended (#844)', () => {
    document.body.innerHTML = '<section id="frame"><img id="media"></section>';
    const frame = document.getElementById('frame')!;
    const media = document.getElementById('media')!;
    const root = document.documentElement;
    const thumb = new DOMRect(10, 20, 100, 75);
    const opened = frameFlight('open', frame, media, thumb);
    // 还在飞进来时就关闭：打开的那次飞行结束时，关闭的标记保留
    const closed = frameFlight('close', frame, media, thumb);
    opened();
    expect(root.dataset.flight).toBe('close');
    expect(root.style.getPropertyValue('--fly-x')).toBe('10px');
    expect(frame.style.viewTransitionName).toBe(FRAME_NAME);
    closed();
    expect(root.dataset.flight).toBeUndefined();
    expect(root.style.getPropertyValue('--fly-x')).toBe('');
    expect(frame.style.viewTransitionName).toBe('');
  });
});
