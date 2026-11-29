import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import { CardStack, loadLayout, type Card } from './CardStack';

const KEY = 'test.cards';
const cards: Card[] = [
  { id: 'a', title: '甲', summary: '一', content: <p>甲的内容</p> },
  { id: 'b', title: '乙', summary: '二', content: <p>乙的内容</p> },
  { id: 'c', title: '丙', content: <p>丙的内容</p> },
];

afterEach(() => {
  cleanup();
  localStorage.clear();
});

const titles = () => screen.getAllByRole('listitem').map(item => item.querySelector('.card-title')?.textContent);

describe('CardStack', () => {
  it('opens and closes a card from its header and remembers it', () => {
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={['b']} label="卡片" />);
    const header = screen.getByRole('button', { name: /乙/ });
    expect(header.getAttribute('aria-expanded')).toBe('false');
    expect(document.getElementById('card-body-b')?.hasAttribute('inert')).toBe(true);

    fireEvent.click(header);
    expect(header.getAttribute('aria-expanded')).toBe('true');
    expect(document.getElementById('card-body-b')?.hasAttribute('inert')).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: /甲/ }));
    expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual({ order: ['a', 'b', 'c'], closed: ['a'] });
  });

  it('moves a card with Alt+arrows, keeps the focus on it and restores the order', () => {
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    const header = screen.getByRole('button', { name: /甲/ });
    header.focus();
    fireEvent.keyDown(header, { key: 'ArrowDown', altKey: true });
    fireEvent.keyDown(header, { key: 'ArrowDown', altKey: true });
    expect(titles()).toEqual(['乙', '丙', '甲']);
    expect(document.activeElement?.id).toBe('card-a');

    fireEvent.keyDown(header, { key: 'ArrowDown', altKey: true });
    fireEvent.keyDown(header, { key: 'ArrowDown' });
    expect(titles()).toEqual(['乙', '丙', '甲']);

    cleanup();
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    expect(titles()).toEqual(['乙', '丙', '甲']);
  });
});

describe('dragging a card by its header', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    document.documentElement.style.removeProperty('--duration-panel');
  });

  /**
   * happy-dom 不排版：卡片按在列中的顺序每张高 80px、上下相隔 20px 排开，拖动的卡片再加上它的 `translateY`。
   * 同时记下每张卡片播放的动画。
   */
  function layOut() {
    const original = HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (!this.dataset.card) return original.call(this);
      const index = Array.from(this.parentElement!.children).indexOf(this);
      const shift = Number(/translateY\((-?[\d.]+)px\)/.exec(this.style.transform)?.[1] ?? 0);
      return new DOMRect(0, index * 100 + shift, 300, 80);
    });
    const played: { card: string; from: string }[] = [];
    vi.spyOn(Element.prototype, 'animate').mockImplementation(function (this: HTMLElement, frames: Keyframe[] | PropertyIndexedKeyframes | null) {
      played.push({ card: this.dataset.card!, from: String((frames as Keyframe[])[0].transform) });
      return {} as Animation;
    });
    return played;
  }

  const card = (title: string) => screen.getByRole('button', { name: new RegExp(title) }).closest<HTMLElement>('[data-card]')!;
  const move = (clientY: number) => act(() => { window.dispatchEvent(new PointerEvent('pointermove', { clientY })); });
  const release = () => act(() => { window.dispatchEvent(new PointerEvent('pointerup')); });

  it('follows the pointer once it has moved past a few pixels, passes the cards whose middle it crosses, and stays open', () => {
    layOut();
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    const header = screen.getByRole('button', { name: /甲/ });
    // 在甲的中间按下（甲在 0 到 80px 之间）
    fireEvent.pointerDown(header, { clientY: 40, button: 0, pointerType: 'mouse' });
    // 手抖一下不算拖动
    move(42);
    expect(card('甲').classList.contains('dragging')).toBe(false);
    expect(card('甲').style.transform).toBe('');

    // 往下拖过乙的中线（140px）：甲排到乙后面，仍在指针下面
    move(150);
    expect(titles()).toEqual(['乙', '甲', '丙']);
    expect(card('甲').classList.contains('dragging')).toBe(true);
    expect(card('甲').getBoundingClientRect().top).toBe(150 - 40);
    move(270);
    expect(titles()).toEqual(['乙', '丙', '甲']);
    // 往回拖：甲的中线还在丙的中线（140px）下面时不动，越过后排回丙前面
    move(160);
    expect(titles()).toEqual(['乙', '丙', '甲']);
    move(120);
    expect(titles()).toEqual(['乙', '甲', '丙']);

    release();
    expect(card('甲').classList.contains('dragging')).toBe(false);
    expect(card('甲').style.transform).toBe('');
    // 松开后的那次点击不收起卡片，之后的点击照常收起
    fireEvent.click(header);
    expect(header.getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(header);
    expect(header.getAttribute('aria-expanded')).toBe('false');
    expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual({ order: ['b', 'a', 'c'], closed: ['a'] });
    // 松开后指针再移动不再拖着它
    move(300);
    expect(titles()).toEqual(['乙', '甲', '丙']);
  });

  it('leaves the cards in place for a touch, which scrolls the page, and for another button', () => {
    layOut();
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    const header = screen.getByRole('button', { name: /甲/ });
    fireEvent.pointerDown(header, { clientY: 40, button: 0, pointerType: 'touch' });
    move(270);
    fireEvent.pointerDown(header, { clientY: 40, button: 2, pointerType: 'mouse' });
    move(270);
    release();
    expect(titles()).toEqual(['甲', '乙', '丙']);
    expect(card('甲').style.transform).toBe('');
  });

  it('slides the other cards from where they were, and drops the dragged one into place, over the panel duration', () => {
    const played = layOut();
    document.documentElement.style.setProperty('--duration-panel', '300ms');
    render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    // 用键盘移动：两张卡片都从原来的位置滑到新的位置
    fireEvent.keyDown(screen.getByRole('button', { name: /甲/ }), { key: 'ArrowDown', altKey: true });
    expect(played).toEqual([{ card: 'b', from: 'translateY(100px)' }, { card: 'a', from: 'translateY(-100px)' }]);

    // 拖动：被越过的卡片滑过去，拖着的卡片不滑；松开时它从指针下面落到位
    played.length = 0;
    fireEvent.pointerDown(screen.getByRole('button', { name: /甲/ }), { clientY: 140, button: 0, pointerType: 'mouse' });
    move(260);
    expect(titles()).toEqual(['乙', '丙', '甲']);
    expect(played).toEqual([{ card: 'c', from: 'translateY(100px)' }]);
    release();
    expect(played).toEqual([{ card: 'c', from: 'translateY(100px)' }, { card: 'a', from: 'translateY(20px)' }]);
  });

  it('stops following the pointer when the stack goes away mid-drag', () => {
    layOut();
    const { unmount } = render(<CardStack cards={cards} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    fireEvent.pointerDown(screen.getByRole('button', { name: /甲/ }), { clientY: 40, button: 0, pointerType: 'mouse' });
    move(150);
    const removed = vi.spyOn(window, 'removeEventListener');
    unmount();
    expect(removed.mock.calls.map(([type]) => type)).toEqual(expect.arrayContaining(['pointermove', 'pointerup', 'pointercancel']));
  });
});

describe('hidden cards', () => {
  it('are left out, keep their place while the others move, and come back there', () => {
    const { rerender } = render(<CardStack cards={cards} hidden={['b']} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    expect(titles()).toEqual(['甲', '丙']);
    const header = screen.getByRole('button', { name: /丙/ });
    fireEvent.keyDown(header, { key: 'ArrowUp', altKey: true });
    expect(titles()).toEqual(['丙', '甲']);
    expect(JSON.parse(localStorage.getItem(KEY)!).order).toEqual(['c', 'b', 'a']);
    rerender(<CardStack cards={cards} hidden={[]} storageKey={KEY} defaultClosed={[]} label="卡片" />);
    expect(titles()).toEqual(['丙', '乙', '甲']);
  });
});

describe('loadLayout', () => {
  it('drops unknown cards, appends new ones and ignores a broken entry', () => {
    localStorage.setItem(KEY, JSON.stringify({ order: ['c', 'gone', 'a'], closed: ['gone', 'c'] }));
    expect(loadLayout(KEY, ['a', 'b', 'c'], [])).toEqual({ order: ['c', 'a', 'b'], closed: ['c'] });
    localStorage.setItem(KEY, '{broken');
    expect(loadLayout(KEY, ['a', 'b'], ['b'])).toEqual({ order: ['a', 'b'], closed: ['b'] });
  });
});
