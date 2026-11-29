import { describe, expect, it } from '#test';
import { setLang } from './i18n';
import { formatSessionTime, kindOf } from './sessionKind';

const at = (iso: string) => Math.floor(new Date(iso).getTime() / 1000);

describe('kindOf', () => {
  it('tells private chats, groups and official accounts apart', () => {
    expect(kindOf('wxid_a')).toBe('private');
    expect(kindOf('123@chatroom')).toBe('group');
    expect(kindOf('gh_abc')).toBe('official');
  });
});

describe('formatSessionTime', () => {
  const now = new Date('2026-10-16T10:00:00');
  it('shows the time today, then 昨天, a weekday, the date and the year', () => {
    expect(formatSessionTime(at('2026-10-16T08:05:00'), now)).toBe('08:05');
    expect(formatSessionTime(at('2026-10-15T23:59:00'), now)).toBe('昨天');
    expect(formatSessionTime(at('2026-10-12T12:00:00'), now)).toBe('星期一');
    expect(formatSessionTime(at('2026-10-09T12:00:00'), now)).toBe('10/9');
    expect(formatSessionTime(at('2025-12-31T12:00:00'), now)).toBe('2025/12/31');
    expect(formatSessionTime(0, now)).toBe('');
  });

  it('writes them in the page\'s language', async () => {
    await setLang('en');
    try {
      expect(formatSessionTime(at('2026-10-15T23:59:00'), now)).toBe('Yesterday');
      expect(formatSessionTime(at('2026-10-12T12:00:00'), now)).toBe('Monday');
      expect(formatSessionTime(at('2026-10-09T12:00:00'), now)).toBe('10/9');
      expect(formatSessionTime(at('2025-12-31T12:00:00'), now)).toBe('12/31/2025');
    } finally {
      setLang('zh');
    }
  });
});
