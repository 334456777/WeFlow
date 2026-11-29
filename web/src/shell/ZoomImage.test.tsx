import { cleanup, fireEvent, render } from '@testing-library/react';
import { afterEach, describe, expect, it } from '#test';
import { FIT, keep, zoomAt, ZoomImage } from './ZoomImage';

afterEach(cleanup);

// happy-dom 没有布局：让图片在 1 倍时为 400 × 300
function sized() {
  const proto = HTMLElement.prototype;
  const saved = [Object.getOwnPropertyDescriptor(proto, 'offsetWidth'), Object.getOwnPropertyDescriptor(proto, 'offsetHeight')];
  Object.defineProperty(proto, 'offsetWidth', { configurable: true, get() { return this.tagName === 'IMG' ? 400 : 0; } });
  Object.defineProperty(proto, 'offsetHeight', { configurable: true, get() { return this.tagName === 'IMG' ? 300 : 0; } });
  return () => {
    for (const [name, d] of [['offsetWidth', saved[0]], ['offsetHeight', saved[1]]] as const) {
      if (d) Object.defineProperty(proto, name, d); else Reflect.deleteProperty(proto, name);
    }
  };
}

describe('zooming a picture', () => {
  it('keeps the point under the pointer where it is, and the picture inside the frame', () => {
    const v = zoomAt(FIT, 2, 100, 50, 400, 300);
    // 中心右边 100px 的点原来在图片里 100px 处；放大 2 倍后变成 200px，所以图片移动 -100
    expect(v).toEqual({ scale: 2, x: -100, y: -50 });
    expect(zoomAt(v, 4, 100, 50, 400, 300)).toEqual({ scale: 4, x: -300, y: -150 });
    // 放大 2 倍后宽高共增加 400 × 300，每个方向最多移动其中的一半，即 200 × 150
    expect(keep({ scale: 2, x: 500, y: -500 }, 400, 300)).toEqual({ scale: 2, x: 200, y: -150 });
    expect(zoomAt(v, 0.5, 0, 0, 400, 300)).toEqual(FIT);
    expect(zoomAt(FIT, 100, 0, 0, 400, 300).scale).toBe(8);
  });

  it('zooms with the wheel, pans only past 4px, and goes back to fit on a double click', () => {
    const restore = sized();
    try {
      const { container } = render(<ZoomImage src="/a.jpg" alt="图片" onError={() => {}} />);
      const frame = container.querySelector('.zoom-frame') as HTMLElement;
      const img = container.querySelector('img')!;
      fireEvent.wheel(frame, { deltaY: -500, clientX: 0, clientY: 0 });
      const scale = Number(/scale\(([\d.]+)\)/.exec(img.style.transform)![1]);
      expect(scale).toBeCloseTo(Math.exp(0.75), 5);
      expect(frame.classList.contains('zoomed')).toBe(true);
      const before = img.style.transform;
      fireEvent.pointerDown(frame, { button: 0, clientX: 100, clientY: 100, pointerId: 1 });
      fireEvent.pointerMove(frame, { clientX: 102, clientY: 102, pointerId: 1 });
      expect(img.style.transform).toBe(before);
      fireEvent.pointerMove(frame, { clientX: 130, clientY: 110, pointerId: 1 });
      expect(img.style.transform).not.toBe(before);
      fireEvent.pointerUp(frame, { pointerId: 1 });
      fireEvent.doubleClick(frame, { clientX: 0, clientY: 0 });
      expect(img.style.transform).toBe('translate(0px, 0px) scale(1)');
    } finally { restore(); }
  });
});
