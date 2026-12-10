import { act } from '@testing-library/react';
import { afterEach, describe, expect, it } from '#test';
import start, { LIQUID_GLASS_LICENSE, materialOf } from './runtime';

/** 页面上的一个元素，加在 body 里。 */
function element(html: string): HTMLElement {
  const box = document.createElement('div');
  box.innerHTML = html;
  const made = box.firstElementChild as HTMLElement;
  document.body.append(made);
  return made;
}

let stop: (() => void) | null = null;
afterEach(() => {
  act(() => stop?.());
  stop = null;
  document.body.innerHTML = '';
  document.documentElement.classList.remove('reduced-motion');
});

describe('the liquid glass skin’s script (#1733)', () => {
  it('carries the library’s license with its code', () => {
    expect(LIQUID_GLASS_LICENSE).toContain('MIT License');
    expect(LIQUID_GLASS_LICENSE).toContain('The above copyright notice and this permission notice shall be included');
  });

  it('makes buttons, controls and options glass, tinted for the main action, a choice made and a control open', () => {
    const panel = element('<div class="panel"></div>');
    panel.innerHTML = '<button class="primary-button">导出</button><button class="secondary-button">取消</button>'
      + '<button class="icon-button on">⋯</button><button class="chip" aria-pressed="false">TXT</button>'
      + '<button class="chip" aria-pressed="true">HTML</button><button class="as-option selected">页</button>'
      + '<button class="resource-open as-control">图</button><button class="nav-item">聊天</button><span class="badge">3</span>';
    expect([...panel.children].map(materialOf)).toEqual(['tinted', 'clear', 'tinted', 'clear', 'tinted', 'tinted', null, null, null]);
    expect(materialOf(document.createElement('button'))).toBeNull();
  });

  it('puts glass in each of them, follows the page, and takes all of it away when stopped', async () => {
    const panel = element('<div class="panel"><button class="primary-button">导出</button><button class="chip">TXT</button><button class="nav-item">聊天</button></div>');
    const [main, chip, row] = [...panel.children] as HTMLElement[];
    await act(async () => { stop = start(); });
    expect([main, chip, row].map(el => el.hasAttribute('data-glass-host'))).toEqual([true, true, false]);
    // 玻璃的 canvas 排在元素原有的子节点之后，元素原有的内容不变
    expect(main.lastElementChild?.tagName).toBe('CANVAS');
    expect(main.textContent).toBe('导出');

    const added = document.createElement('button');
    added.className = 'icon-button';
    await act(async () => { panel.append(added); });
    expect(added.hasAttribute('data-glass-host')).toBe(true);
    expect(added.querySelector('canvas')).not.toBeNull();

    await act(async () => { chip.className = 'plain'; });
    expect(chip.hasAttribute('data-glass-host')).toBe(false);
    expect(chip.querySelector('canvas')).toBeNull();

    await act(async () => { main.remove(); });
    expect(main.querySelector('canvas')).toBeNull();

    act(() => stop!());
    stop = null;
    expect(document.querySelectorAll('[data-glass-host], canvas')).toHaveLength(0);
  });
});
