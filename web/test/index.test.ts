import { describe, expect, it, resetZone } from '#test';

describe('resetZone (#1087)', () => {
  it('puts the process back in the time zone it started in', () => {
    const zone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;
    const started = zone();
    const offset = new Date(2026, 0, 1).getTimezoneOffset();
    // 换一个与测试所在时区不同的时区，不论测试在哪个时区运行
    process.env.TZ = offset === 480 ? 'Asia/Tokyo' : 'America/Los_Angeles';
    expect(new Date(2026, 0, 1).getTimezoneOffset()).not.toBe(offset);
    resetZone();
    expect(zone()).toBe(started);
    expect(new Date(2026, 0, 1).getTimezoneOffset()).toBe(offset);
  });
});
