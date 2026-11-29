// 预览对话框（#194）：从聊天窗口的图片、视频打开，像 LiveMessages 那样带上会话里已经读到的图片和视频。
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ParsedMessage } from '../api/messages';
import { MessageView, withGallery } from '../chat/MessageView';
import { usePreview } from './PreviewDialog';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  Reflect.deleteProperty(document, 'startViewTransition');
});

const SESSION = 'wxid_lin';

const message = (localId: number, localType: number, parsedContent = ''): ParsedMessage =>
  ({ _cursor: SESSION + '.' + localId, localId, localType, createTime: 1_792_400_000 + localId * 60, isSend: 0, senderUsername: SESSION, parsedContent }) as ParsedMessage;

/** 会话里读到的消息：三张图片、一个视频，中间夹着一条文字。 */
const MESSAGES = [message(11, 3), message(12, 1, '刚拍的'), message(13, 43), message(14, 3), message(15, 3)];

/** 聊天窗口的这几条消息和整个网页共用的预览，像 LiveMessages 那样打开。 */
function Conversation({ messages = MESSAGES, reducedMotion = false, locate }: { messages?: ParsedMessage[]; reducedMotion?: boolean; locate?: () => void }) {
  const { open, dialog } = usePreview(reducedMotion);
  return <>
    {messages.map(m => <div key={m._cursor} className="message-row">
      <MessageView sessionId={SESSION} message={m} onPreview={preview => {
        const shown = withGallery(SESSION, messages, m) ?? preview;
        open(locate ? { ...shown, locate } : shown);
      }} />
    </div>)}
    {dialog}
  </>;
}

const ok = (data: unknown) => new Response(JSON.stringify({ success: true, data }), { headers: { 'Content-Type': 'application/json' } });
const failure = (status: number, text: string) => new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message: text } }), { status });

/**
 * 服务端：每张图片有没有原图看 local-id 的奇偶（偶数的有）；`missing` 里的 local-id 的文件读不到。
 * 返回请求过的地址（去掉主机）和请求头里的 Range。
 */
function serve(missing: number[] = []) {
  const asked: { url: string; range: string | null }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(String(input), 'http://localhost');
    const range = new Headers(init?.headers).get('Range');
    asked.push({ url: url.pathname + url.search, range });
    const localId = Number(url.searchParams.get('local-id'));
    if (url.pathname === '/api/chat/image-info') return ok({ thumb: true, normal: true, hd: localId % 2 === 0, hdBytes: 2_400_000 });
    if (missing.includes(localId)) return failure(404, url.pathname.endsWith('video-data') ? '该视频不在本机：请先在微信中打开该视频' : '图片文件不在本机');
    const type = url.pathname.endsWith('video-data') ? 'video/mp4' : 'image/jpeg';
    return new Response(new Uint8Array([1, 2, 3]), { status: range ? 206 : 200, headers: { 'Content-Type': type } });
  }));
  return asked;
}

const dialog = () => document.querySelector<HTMLDialogElement>('dialog.preview-dialog')!;
const place = () => dialog().querySelector('header .num')?.textContent?.trim();
const picture = () => dialog().querySelector<HTMLImageElement>('.zoom-frame img');
const video = () => dialog().querySelector<HTMLVideoElement>('video.preview-video');
const pictures = () => screen.getAllByRole('button', { name: '预览图片' });

describe('the preview of the pictures and videos of a conversation (#194)', () => {
  it('opens the picture pressed, steps through the media read so far with the buttons and arrow keys, and reads ahead', async () => {
    serve();
    // 预览提前读取当前这一个前后各两个的图片，视频读它的封面
    const ahead: string[] = [];
    vi.stubGlobal('Image', class { set src(value: string) { ahead.push(new URL(value, 'http://localhost').searchParams.get('local-id') + (value.includes('thumb=true') ? ' 封面' : '')); } });
    render(<Conversation />);
    fireEvent.click(pictures()[0]);
    expect(dialog().open).toBe(true);
    expect(dialog().getAttribute('aria-label')).toBe('图片');
    expect(place()).toBe('1 / 4');
    expect(picture()?.getAttribute('src')).toContain('local-id=11&create-time=1792400660&variant=normal');
    expect(picture()?.alt).toBe('图片');
    expect(ahead).toEqual(['11', '13 封面', '14']);
    const step = (name: string) => within(dialog()).getByRole<HTMLButtonElement>('button', { name });
    expect([step('上一个').disabled, step('下一个').disabled]).toEqual([true, false]);

    // 文字消息不在其中：下一个就是视频
    expect(fireEvent.keyDown(dialog(), { key: 'ArrowRight' })).toBe(false);
    expect(place()).toBe('2 / 4');
    expect(dialog().getAttribute('aria-label')).toBe('视频');
    expect(picture()).toBeNull();
    expect(video()?.getAttribute('src')).toContain('/api/chat/video-data?session-id=wxid_lin&local-id=13');
    expect(video()?.getAttribute('poster')).toContain('local-id=13&create-time=1792400780&thumb=true');
    expect(video()?.controls).toBe(true);
    // 视频获得焦点时，方向键归视频自己（快进快退），不翻到下一个
    expect(fireEvent.keyDown(video()!, { key: 'ArrowRight' })).toBe(true);
    expect(place()).toBe('2 / 4');

    fireEvent.click(step('下一个'));
    fireEvent.click(step('下一个'));
    expect(place()).toBe('4 / 4');
    expect(picture()?.getAttribute('src')).toContain('local-id=15&');
    expect([step('上一个').disabled, step('下一个').disabled]).toEqual([false, true]);
    // 到了最后一个，再往后什么都不做
    fireEvent.keyDown(dialog(), { key: 'ArrowRight' });
    expect(place()).toBe('4 / 4');
    expect(ahead.slice(3)).toEqual(['11', '13 封面', '14', '15', '11', '13 封面', '14', '15', '13 封面', '14', '15']);
    fireEvent.keyDown(dialog(), { key: 'ArrowLeft' });
    expect(place()).toBe('3 / 4');
    expect(picture()?.getAttribute('src')).toContain('local-id=14&');
    // 「原图」按钮按换到的这张图片自己的文件显示
    expect(await within(dialog()).findByRole('button', { name: '查看高清原图 2.3 MB' })).toBeTruthy();
  });

  it('opens a picture alone when it is the only medium of the conversation, without steps', async () => {
    serve();
    render(<Conversation messages={[message(12, 1, '刚拍的'), message(16, 3)]} />);
    fireEvent.click(pictures()[0]);
    expect(dialog().open).toBe(true);
    expect(place()).toBeUndefined();
    expect(within(dialog()).queryByRole('button', { name: '下一个' })).toBeNull();
    // 方向键没有可以翻到的
    expect(fireEvent.keyDown(dialog(), { key: 'ArrowRight' })).toBe(false);
    expect(picture()?.getAttribute('src')).toContain('local-id=16&');
    expect(await within(dialog()).findByRole('button', { name: '查看高清原图 2.3 MB' })).toBeTruthy();
  });

  it('zooms the picture by the keys + = - and 0, and leaves other keys alone', async () => {
    serve();
    render(<Conversation />);
    fireEvent.click(pictures()[0]);
    const scale = () => /scale\(([\d.]+)\)/.exec(picture()!.style.transform)?.[1];
    expect(scale()).toBe('1');
    expect(fireEvent.keyDown(dialog(), { key: '+' })).toBe(false);
    expect(scale()).toBe('1.25');
    fireEvent.keyDown(dialog(), { key: '=' });
    expect(scale()).toBe('1.5625');
    fireEvent.keyDown(dialog(), { key: '-' });
    expect(scale()).toBe('1.25');
    fireEvent.keyDown(dialog(), { key: '0' });
    expect(scale()).toBe('1');
    // 缩到比正好放进框里更小时停在 1 倍
    fireEvent.keyDown(dialog(), { key: '-' });
    expect(scale()).toBe('1');
    expect(fireEvent.keyDown(dialog(), { key: 'a' })).toBe(true);
    // 11 号图片的原图还没有下载
    expect(await within(dialog()).findByRole('button', { name: /^查看原图：高清原图（2\.3 MB）还没有下载到这台电脑/ })).toBeTruthy();
  });

  it('shows the original in place of the picture and back, and saves the one shown (#338, #341)', async () => {
    const asked = serve();
    vi.spyOn(URL, 'createObjectURL').mockImplementation(() => 'blob:saved');
    vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const saved: string[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) { saved.push(this.download); });
    render(<Conversation />);
    // 14 号图片有原图
    fireEvent.click(pictures()[1]);
    expect(place()).toBe('3 / 4');
    const original = await within(dialog()).findByRole('button', { name: '查看高清原图 2.3 MB' });
    expect(asked.map(a => a.url)).toContain('/api/chat/image-info?session-id=wxid_lin&local-id=14&create-time=1792400840');
    expect(within(dialog()).getByRole('button', { name: '下载图片' })).toBeTruthy();

    fireEvent.click(original);
    expect(picture()?.getAttribute('src')).toContain('local-id=14&create-time=1792400840&variant=hd');
    const loading = within(dialog()).getByRole('button', { name: '正在载入高清原图，点此换回点开时的图片' });
    expect(loading.querySelector('.spin')).not.toBeNull();
    // 原图到了：按钮停止转圈
    fireEvent.load(picture()!);
    const shown = within(dialog()).getByRole('button', { name: '正在显示高清原图，点此换回点开时的图片' });
    expect(shown.querySelector('.spin')).toBeNull();
    fireEvent.click(within(dialog()).getByRole('button', { name: '下载高清原图' }));
    await waitFor(() => expect(saved).toEqual(['微信图片_20261019_090720_原图.jpg']));
    expect(asked.at(-1)).toEqual({ url: expect.stringContaining('local-id=14&create-time=1792400840&variant=hd'), range: null });

    // 换回点开时的图片，下载的也是它
    fireEvent.click(shown);
    expect(picture()?.getAttribute('src')).toContain('local-id=14&create-time=1792400840&variant=normal');
    fireEvent.click(within(dialog()).getByRole('button', { name: '下载图片' }));
    await waitFor(() => expect(saved).toEqual(['微信图片_20261019_090720_原图.jpg', '微信图片_20261019_090720.jpg']));
  });

  it('closes from its button, from Escape and from a click beside the picture, not from one on it', async () => {
    serve();
    render(<Conversation />);
    const closed = () => waitFor(() => expect(dialog().open).toBe(false));

    fireEvent.click(pictures()[0]);
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    await closed();
    expect(dialog().textContent).toBe('');

    fireEvent.click(pictures()[0]);
    const cancel = new Event('cancel', { cancelable: true });
    fireEvent(dialog(), cancel);
    // 浏览器自己不关对话框：预览在退场动画之后才关
    expect(cancel.defaultPrevented).toBe(true);
    await closed();

    fireEvent.click(pictures()[0]);
    const content = dialog().querySelector('.preview-content')!;
    vi.spyOn(content, 'getBoundingClientRect').mockReturnValue(new DOMRect(400, 200, 960, 640));
    // 点在框里的对话框上（框还在飞进来时），或者点在框的内容上：都不关
    fireEvent.click(dialog(), { clientX: 800, clientY: 500 });
    fireEvent.click(content.querySelector('header')!, { clientX: 800, clientY: 500 });
    fireEvent.click(picture()!, { clientX: 800, clientY: 500 });
    await act(async () => {});
    expect(dialog().open).toBe(true);
    // 点在框外的背景上
    fireEvent.click(dialog(), { clientX: 100, clientY: 500 });
    await closed();
  });

  it('shows the message in the conversation, closing the preview', async () => {
    serve();
    const locate = vi.fn();
    render(<Conversation locate={locate} />);
    fireEvent.click(pictures()[0]);
    fireEvent.click(within(dialog()).getByRole('button', { name: '在会话中定位' }));
    expect(locate).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(dialog().open).toBe(false));
  });

  it('says why a picture or a video cannot be shown (#1073)', async () => {
    const asked = serve([13, 15]);
    render(<Conversation />);
    fireEvent.click(pictures()[2]);
    fireEvent.error(picture()!);
    expect(within(dialog()).getByRole('heading', { name: '图片无法显示' })).toBeTruthy();
    expect(within(dialog()).getByText('正在查找原因…')).toBeTruthy();
    expect(await within(dialog()).findByText('图片文件不在本机')).toBeTruthy();
    // 只问第一个字节
    expect(asked.at(-1)).toEqual({ url: expect.stringContaining('/api/chat/image-data?session-id=wxid_lin&local-id=15'), range: 'bytes=0-0' });

    // 换到下一个时重新显示，视频失败时同样说明原因
    fireEvent.keyDown(dialog(), { key: 'ArrowLeft' });
    fireEvent.keyDown(dialog(), { key: 'ArrowLeft' });
    expect(place()).toBe('2 / 4');
    fireEvent.error(video()!);
    expect(within(dialog()).getByRole('heading', { name: '视频无法显示' })).toBeTruthy();
    expect(await within(dialog()).findByText('该视频不在本机：请先在微信中打开该视频')).toBeTruthy();
    fireEvent.keyDown(dialog(), { key: 'ArrowLeft' });
    expect(picture()?.getAttribute('src')).toContain('local-id=11&');
    expect(within(dialog()).queryByRole('heading', { name: /无法显示/ })).toBeNull();
    expect(await within(dialog()).findByRole('button', { name: /^查看原图：高清原图（2\.3 MB）还没有下载到这台电脑/ })).toBeTruthy();
  });
});

describe('the preview flying from its thumbnail and back (#194)', () => {
  /** 浏览器的视图过渡：立即换成新状态，播放完成。 */
  function viewTransitions() {
    const flights = vi.fn((update: () => void) => { update(); return { finished: Promise.resolve() }; });
    Object.defineProperty(document, 'startViewTransition', { configurable: true, value: flights });
    return flights;
  }

  /** 第 `n` 张图片的缩略图已经加载完，在屏幕上的 `box` 处（happy-dom 不加载图片，也不排版）。 */
  function loadedThumb(n: number, box = new DOMRect(40, 300, 160, 120)) {
    const thumb = pictures()[n].querySelector('img')!;
    Object.defineProperties(thumb, { complete: { value: true }, naturalWidth: { value: 400 }, naturalHeight: { value: 300 } });
    const where = vi.spyOn(thumb, 'getBoundingClientRect').mockReturnValue(box);
    return { thumb, moveTo: (to: DOMRect) => where.mockReturnValue(to) };
  }

  /** 像指针那样按下并点击第 `n` 张图片。 */
  function press(n: number) {
    const button = pictures()[n];
    fireEvent.pointerDown(button.querySelector('img')!);
    fireEvent.click(button);
  }

  it('flies out of the thumbnail it opens from, sized by it, and back while the thumbnail is in sight', async () => {
    serve();
    const flights = viewTransitions();
    render(<Conversation />);
    const { moveTo } = loadedThumb(0);
    press(0);
    expect(flights).toHaveBeenCalledTimes(1);
    expect(dialog().open).toBe(true);
    expect(dialog().hasAttribute('data-flown')).toBe(true);
    // 图片到达之前，预览按缩略图的形状排版，并显示缩略图
    expect(parseFloat(picture()!.style.aspectRatio)).toBeCloseTo(4 / 3);
    expect(picture()!.style.background).toContain('local-id=11&create-time=1792400660&variant=thumb');

    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    expect(flights).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(dialog().open).toBe(false));
    await waitFor(() => expect(dialog().hasAttribute('data-flown')).toBe(false));

    // 缩略图已经滚出屏幕：淡出，不飞
    press(0);
    expect(flights).toHaveBeenCalledTimes(3);
    moveTo(new DOMRect(40, 1500, 160, 120));
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    expect(flights).toHaveBeenCalledTimes(3);
    await waitFor(() => expect(dialog().open).toBe(false));
    expect(dialog().hasAttribute('data-flown')).toBe(false);
  });

  it('flies back only to the picture it flew out of, not after stepping to another', async () => {
    serve();
    const flights = viewTransitions();
    render(<Conversation />);
    loadedThumb(0);
    press(0);
    fireEvent.keyDown(dialog(), { key: 'ArrowRight' });
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    expect(flights).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(dialog().open).toBe(false));
  });

  it('does not fly back to a thumbnail no longer on the page', async () => {
    serve();
    const flights = viewTransitions();
    const { rerender } = render(<Conversation />);
    loadedThumb(0);
    press(0);
    // 新的消息把它所在的一页换掉了
    rerender(<Conversation messages={MESSAGES.slice(1)} />);
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    expect(flights).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(dialog().open).toBe(false));
  });

  it('opens and closes without flying when less motion is asked for, in the page or by the system', async () => {
    serve();
    const flights = viewTransitions();
    const { unmount } = render(<Conversation reducedMotion />);
    loadedThumb(0);
    press(0);
    expect(dialog().open).toBe(true);
    // 仍按缩略图的形状排版
    expect(parseFloat(picture()!.style.aspectRatio)).toBeCloseTo(4 / 3);
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    await waitFor(() => expect(dialog().open).toBe(false));
    unmount();

    vi.stubGlobal('matchMedia', (query: string) => ({ matches: query === '(prefers-reduced-motion: reduce)', media: query, addEventListener() {}, removeEventListener() {} }));
    render(<Conversation />);
    loadedThumb(0);
    press(0);
    fireEvent.click(within(dialog()).getByRole('button', { name: '关闭预览' }));
    await waitFor(() => expect(dialog().open).toBe(false));
    expect(flights).not.toHaveBeenCalled();
  });
});
