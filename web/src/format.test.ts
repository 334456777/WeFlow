import { describe, expect, it } from '#test';
import { formatDayHeading, formatDuration, formatFileSize, formatSize } from './format';
import { setLang } from './i18n';

describe('formatting', () => {
  it('writes sizes, durations and day headings', async () => {
    expect([0, 900, 2_483_200, 5 * 1024 ** 3].map(formatFileSize)).toEqual(['', '900 B', '2.4 MB', '5.0 GB']);
    expect(formatSize(512)).toBe('512 B');
    expect([7, 42, 75].map(formatDuration)).toEqual(['7″', '42″', '1′15″']);
    const now = new Date('2026-10-16T10:00:00');
    expect(['2026-10-16', '2026-10-15', '2026-10-12', '2025-12-31'].map(day => formatDayHeading(day, now)))
      .toEqual(['今天', '昨天', '10月12日 周一', '2025年12月31日 周三']);
    await setLang('en');
    try {
      expect(['2026-10-16', '2026-10-15', '2026-10-12', '2025-12-31'].map(day => formatDayHeading(day, now)))
        .toEqual(['Today', 'Yesterday', 'Mon, Oct 12', 'Wed, Dec 31, 2025']);
    } finally {
      setLang('zh');
    }
  });
});
