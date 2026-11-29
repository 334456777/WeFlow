import { describe, expect, it } from '#test';
import { previewSize } from './PreviewMedia';

describe('the size of a preview (#194)', () => {
  it('sizes the preview by the thumbnail and shows it until the picture comes', () => {
    const style = previewSize({ src: '/t?x="1"', aspect: 4 / 3 });
    expect(style.aspectRatio).toBe(String(4 / 3));
    expect(style.width).toBe('min(960px, 100vw - var(--preview-room-x), (100dvh - var(--preview-room-y)) * 1.3333)');
    expect(style.background).toBe('url("/t?x=\\"1\\"") center / contain no-repeat');
  });
});
