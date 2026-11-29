// 设置的「外观与浏览」（#776）：皮肤和颜色主题、减少动画、实时消息和导出时默认附带的媒体。
import { useState } from 'react';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { MediaKind } from '../exportOptions';
import type { Preferences } from '../shell/preferences';
import { SKINS, type Skin } from '../skin';
import type { ThemeChoice } from '../theme';
import { AppearanceSettings } from './AppearanceSettings';

afterEach(() => { cleanup(); });

const NIGHT: Skin = { id: 'night', label: '夜', themes: ['dark'], sheet: async () => ({ default: '' }) };

/** 设置页里的这一组：偏好和主题、皮肤都由外面持有，就像 useSettingsPage 那样。 */
function Section({ media = [] as MediaKind[], onTheme = vi.fn() }) {
  const [kinds, setKinds] = useState(media);
  const [reduced, setReduced] = useState(false);
  const [live, setLive] = useState(true);
  const [theme, setTheme] = useState<ThemeChoice>('system');
  const [skin, setSkin] = useState(SKINS[0]);
  const prefs: Preferences = { realtime: live, setRealtime: setLive, media: kinds, setMedia: setKinds, reducedMotion: reduced, setReducedMotion: setReduced };
  return <AppearanceSettings prefs={prefs} theme={theme} setTheme={choice => { onTheme(choice); setTheme(choice); }}
    skin={skin} setSkin={id => setSkin(SKINS.find(s => s.id === id)!)} />;
}

const pressed = (group: string) => within(screen.getByRole('group', { name: group })).getAllByRole('button').filter(b => b.getAttribute('aria-pressed') === 'true').map(b => b.textContent);
const skinNote = () => screen.getByRole('group', { name: '皮肤' }).closest('.setting-row')!.querySelector('.setting-copy p')?.textContent;

describe('the appearance settings (#776)', () => {
  it('says a skin with one theme keeps it whatever theme is chosen, and says nothing of one with both', () => {
    SKINS.push(NIGHT);
    try {
      render(<Section />);
      expect(skinNote()).toBeUndefined();
      fireEvent.click(within(screen.getByRole('group', { name: '皮肤' })).getByRole('button', { name: '夜' }));
      expect(pressed('皮肤')).toEqual(['夜']);
      expect(skinNote()).toBe('「夜」只有深色，选另一种颜色主题时也是深色。');
      fireEvent.click(within(screen.getByRole('group', { name: '皮肤' })).getByRole('button', { name: '新拟态' }));
      expect(skinNote()).toBeUndefined();
    } finally {
      SKINS.splice(SKINS.indexOf(NIGHT), 1);
    }
  });

  it('picks the colour theme, less motion and live messages', () => {
    const onTheme = vi.fn();
    render(<Section onTheme={onTheme} />);
    expect(pressed('颜色主题')).toEqual(['跟随系统']);
    fireEvent.click(within(screen.getByRole('group', { name: '颜色主题' })).getByRole('button', { name: '深色' }));
    expect(onTheme).toHaveBeenCalledWith('dark');
    expect(pressed('颜色主题')).toEqual(['深色']);
    const reduced = screen.getByRole<HTMLInputElement>('checkbox', { name: '减少动画' });
    fireEvent.click(reduced);
    expect(reduced.checked).toBe(true);
    const live = screen.getByRole<HTMLInputElement>('checkbox', { name: '实时消息' });
    expect(live.checked).toBe(true);
    fireEvent.click(live);
    expect(live.checked).toBe(false);
  });

  it('picks the media an export takes along, each kind on its own and in the list order (#694)', () => {
    render(<Section media={['file']} />);
    const chips = () => within(screen.getByRole('group', { name: '默认附带的媒体' })).getAllByRole('button').map(b => [b.textContent, b.getAttribute('aria-pressed')]);
    expect(chips()).toEqual([['图片', 'false'], ['语音', 'false'], ['视频', 'false'], ['表情', 'false'], ['文件', 'true'], ['头像', 'false']]);
    fireEvent.click(within(screen.getByRole('group', { name: '默认附带的媒体' })).getByRole('button', { name: '图片' }));
    fireEvent.click(within(screen.getByRole('group', { name: '默认附带的媒体' })).getByRole('button', { name: '文件' }));
    expect(pressed('默认附带的媒体')).toEqual(['图片']);
    // 一个都不选也可以
    fireEvent.click(within(screen.getByRole('group', { name: '默认附带的媒体' })).getByRole('button', { name: '图片' }));
    expect(pressed('默认附带的媒体')).toEqual([]);
  });
});
