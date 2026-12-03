import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ParsedMessage } from './api/messages';
import { setToken } from './api/client';
import { reasonOf, thumbFailure, videoPlays, Voice } from './MessageMedia';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); setToken(null); });

const voice = (localId: number, seconds?: number): ParsedMessage =>
  ({ _cursor: 'c' + localId, localId, serverId: '71000' + localId, localType: 34, createTime: 1_792_400_000 + localId, isSend: 0, senderUsername: 'wxid_lin', parsedContent: '[语音]', voiceDurationSeconds: seconds }) as ParsedMessage;

/** 浏览器的 `Audio`：记下每段声音的地址和是否在播放；`refuse` 时 `play()` 被拒绝（如浏览器不许自动播放）。 */
function audio({ refuse = false } = {}) {
  const sounds: { src: string; paused: boolean; element: { onplaying?: () => void; onerror?: () => void; onended?: () => void } }[] = [];
  vi.stubGlobal('Audio', class {
    currentTime = 3;
    onplaying?: () => void;
    onerror?: () => void;
    onended?: () => void;
    constructor(readonly src: string) { sounds.push({ src, paused: true, element: this }); }
    play() {
      const sound = sounds.find(s => s.element === this)!;
      if (refuse) return Promise.reject(new DOMException('不许自动播放', 'NotAllowedError'));
      sound.paused = false;
      return Promise.resolve();
    }
    pause() { sounds.find(s => s.element === this)!.paused = true; }
  });
  return sounds;
}

const button = (name: RegExp) => screen.getByRole('button', { name });

describe('a voice message (#198)', () => {
  it('plays the voice decoded by the server, its bubble longer the longer it is', () => {
    const sounds = audio();
    setToken('t0ken');
    render(<><Voice sessionId="wxid_lin" message={voice(1, 6)} /><Voice sessionId="wxid_lin" message={voice(2, 59)} /></>);
    expect(button(/^播放语音，6″$/).style.width).toBe('96px');
    expect(button(/^播放语音，59″$/).style.width).toBe('220px');
    fireEvent.click(button(/6″$/));
    expect(sounds[0].src).toBe('/api/chat/voice-data?session-id=wxid_lin&local-id=1&create-time=1792400001&server-id=710001&sender=wxid_lin&access_token=t0ken');
    expect(button(/6″$/).classList.contains('loading')).toBe(true);
    act(() => sounds[0].element.onplaying?.());
    expect(button(/^暂停语音，6″$/).classList.contains('playing')).toBe(true);
  });

  it('shows no duration for a voice without one', () => {
    const sounds = audio();
    render(<Voice sessionId="wxid_lin" message={voice(1)} />);
    expect(button(/^播放语音$/).textContent).toBe('');
    expect(button(/^播放语音$/).style.width).toBe('72px');
    fireEvent.click(button(/^播放语音$/));
    act(() => sounds[0].element.onplaying?.());
    expect(button(/^暂停语音$/).textContent).toBe('');
    act(() => sounds[0].element.onerror?.());
    expect(button(/^播放语音$/).textContent).toBe('无法播放');
  });

  it('plays one voice at a time across the page', () => {
    const sounds = audio();
    render(<><Voice sessionId="wxid_lin" message={voice(1, 6)} /><Voice sessionId="wxid_lin" message={voice(2, 12)} /></>);
    fireEvent.click(button(/6″$/));
    act(() => sounds[0].element.onplaying?.());
    fireEvent.click(button(/12″$/));
    expect(sounds[0].paused).toBe(true);
    expect(button(/^播放语音，6″$/).classList.contains('idle')).toBe(true);
    expect(sounds[1].paused).toBe(false);
    // 第二段从头播放
    act(() => sounds[1].element.onplaying?.());
    expect(button(/^暂停语音，12″$/)).toBeTruthy();
  });

  it('says it cannot play a voice the browser cannot decode or will not play, and stops one that goes away', async () => {
    const sounds = audio();
    const { unmount } = render(<Voice sessionId="wxid_lin" message={voice(1, 6)} />);
    fireEvent.click(button(/6″$/));
    act(() => sounds[0].element.onerror?.());
    expect(button(/6″$/).textContent).toBe('无法播放');
    expect(button(/6″$/).classList.contains('error')).toBe(true);
    // 再按一次重新试
    fireEvent.click(button(/6″$/));
    act(() => sounds[0].element.onplaying?.());
    expect(button(/^暂停语音/)).toBeTruthy();
    unmount();
    expect(sounds[0].paused).toBe(true);

    cleanup();
    audio({ refuse: true });
    render(<Voice sessionId="wxid_lin" message={voice(3, 6)} />);
    fireEvent.click(button(/6″$/));
    await act(async () => {});
    expect(button(/6″$/).textContent).toBe('无法播放');
  });
});

describe('why a picture or a video cannot be shown (#1073)', () => {
  const answer = (response: () => Response | Promise<Response>) => vi.stubGlobal('fetch', vi.fn(async () => response()));

  it('gives the server\'s reason, the HTTP status when it gives none, and says it cannot read when there is no answer', async () => {
    answer(() => new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message: '该视频没有缩略图或封面' } }), { status: 404 }));
    expect(await reasonOf('/api/chat/video-data?thumb=true')).toBe('该视频没有缩略图或封面');
    answer(() => new Response(JSON.stringify({ success: false }), { status: 503 }));
    expect(await reasonOf('/x')).toBe('无法读取（HTTP 503）');
    answer(() => new Response('<html>Bad Gateway</html>', { status: 502 }));
    expect(await reasonOf('/x')).toBe('无法读取');
    answer(() => { throw new TypeError('Failed to fetch'); });
    expect(await reasonOf('/x')).toBe('无法读取');
  });

  it('says whether a video plays by its first byte, and only then asks about its thumbnail', async () => {
    const asked: string[] = [];
    vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
      asked.push(url + ' ' + new Headers(init?.headers).get('Range'));
      if (url.includes('local-id=1&')) return new Response(JSON.stringify({ error: { message: '该视频不在本机：请先在微信中打开该视频' } }), { status: 404 });
      if (url.includes('thumb=true')) return new Response(JSON.stringify({ error: { message: '该视频没有缩略图或封面' } }), { status: 404 });
      return new Response(new Uint8Array([0]), { status: 206 });
    }));
    expect(await videoPlays('/api/chat/video-data?local-id=2&')).toEqual({ plays: true, reason: '' });
    // 视频不在本机：缩略图失败的原因就是它
    expect(await thumbFailure('/api/chat/video-data?local-id=1&thumb=true', '/api/chat/video-data?local-id=1&')).toEqual({ plays: false, reason: '该视频不在本机：请先在微信中打开该视频' });
    expect(asked.at(-1)).toBe('/api/chat/video-data?local-id=1& bytes=0-0');
    expect(await thumbFailure('/api/chat/video-data?local-id=2&thumb=true', '/api/chat/video-data?local-id=2&')).toEqual({ plays: true, reason: '该视频没有缩略图或封面' });
    // 图片的缩略图没有视频可问
    expect(await thumbFailure('/api/chat/image-data?local-id=3&thumb=true')).toEqual({ plays: false, reason: '该视频没有缩略图或封面' });
    vi.stubGlobal('fetch', vi.fn(async () => { throw new TypeError('Failed to fetch'); }));
    expect(await videoPlays('/api/chat/video-data?local-id=2&')).toEqual({ plays: false, reason: '无法读取' });
  });
});
