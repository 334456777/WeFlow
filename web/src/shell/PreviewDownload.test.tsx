import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, resetZone, vi } from '#test';
import { downloadName, PreviewDownload } from './PreviewDownload';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); resetZone(); });

/** 2026-10-19 17:07:20（北京时间）的一条消息的媒体地址。 */
const IMAGE = '/api/chat/image-data?session-id=wxid_lin&local-id=14&create-time=1792400840&variant=normal';
const VIDEO = '/api/chat/video-data?session-id=wxid_lin&local-id=13&create-time=1792400840&access_token=abc';

describe('the name of a downloaded picture or video (#341)', () => {
  it('names the file by its kind and the time of its message in the page\'s time zone, marking an original', () => {
    process.env.TZ = 'Asia/Shanghai';
    expect(downloadName(IMAGE, 'image', 'image/jpeg', false)).toBe('微信图片_20261019_170720.jpg');
    expect(downloadName(IMAGE.replace('normal', 'hd'), 'image', 'image/jpeg', true)).toBe('微信图片_20261019_170720_原图.jpg');
    expect(downloadName(VIDEO, 'video', 'video/mp4', false)).toBe('微信视频_20261019_170720.mp4');
  });

  it('takes the extension from the type of the file the server sent, or from the kind when it is not known', () => {
    process.env.TZ = 'Asia/Shanghai';
    expect(downloadName(IMAGE, 'image', 'image/png', false)).toBe('微信图片_20261019_170720.png');
    expect(downloadName(IMAGE, 'image', 'image/heic', false)).toBe('微信图片_20261019_170720.heic');
    expect(downloadName(IMAGE, 'image', 'image/gif; charset=binary', false)).toBe('微信图片_20261019_170720.gif');
    expect(downloadName(IMAGE, 'image', 'application/octet-stream', false)).toBe('微信图片_20261019_170720.jpg');
    expect(downloadName(VIDEO, 'video', '', false)).toBe('微信视频_20261019_170720.mp4');
  });

  it('leaves the time out when the address has none', () => {
    expect(downloadName('/api/sns/media?url=x', 'image', 'image/webp', false)).toBe('微信图片.webp');
    expect(downloadName('/api/chat/image-data?create-time=0', 'image', 'image/jpeg', true)).toBe('微信图片_原图.jpg');
  });
});

describe('the download button of the preview (#341)', () => {
  it('saves the file shown under its name, says so when it fails, and tries again when pressed', async () => {
    process.env.TZ = 'Asia/Shanghai';
    const answers = [
      new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message: '图片文件不在本机' } }), { status: 404 }),
      new Response(new Uint8Array([1, 2, 3]), { headers: { 'Content-Type': 'image/png' } }),
    ];
    let release = () => {};
    const fetch = vi.fn(async () => { await new Promise<void>(resolve => { release = resolve; }); return answers.shift()!; });
    vi.stubGlobal('fetch', fetch);
    const made: Blob[] = [];
    vi.spyOn(URL, 'createObjectURL').mockImplementation(blob => { made.push(blob as Blob); return 'blob:saved'; });
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
    const clicked: { href: string; download: string; inPage: boolean }[] = [];
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      clicked.push({ href: this.href, download: this.download, inPage: this.isConnected });
    });
    render(<PreviewDownload src={IMAGE} kind="image" original={false} />);

    const button = screen.getByRole<HTMLButtonElement>('button', { name: '下载图片' });
    fireEvent.click(button);
    // 下载期间不能再按，转圈
    expect(button.disabled).toBe(true);
    expect(button.querySelector('.spin')).not.toBeNull();
    expect(fetch).toHaveBeenCalledWith(IMAGE);
    await act(async () => { release(); });
    const retry = await screen.findByRole<HTMLButtonElement>('button', { name: '下载失败，点此重试' });
    expect(retry.classList.contains('failed')).toBe(true);
    expect(retry.disabled).toBe(false);
    expect(clicked).toEqual([]);

    fireEvent.click(retry);
    await act(async () => { release(); });
    await waitFor(() => expect(clicked).toEqual([{ href: 'blob:saved', download: '微信图片_20261019_170720.png', inPage: true }]));
    expect(made[0].type).toBe('image/png');
    expect(screen.getByRole('button', { name: '下载图片' }).classList.contains('failed')).toBe(false);
    // 链接用完就移走，地址稍后释放
    expect(document.querySelector('a[download]')).toBeNull();
    await waitFor(() => expect(revoked).toHaveBeenCalledWith('blob:saved'), { timeout: 3000 });
  });

  it('names the button by what it saves', () => {
    vi.stubGlobal('fetch', vi.fn(() => new Promise(() => {})));
    const { rerender } = render(<PreviewDownload src={IMAGE} kind="image" original />);
    expect(screen.getByRole('button', { name: '下载高清原图' })).toBeTruthy();
    rerender(<PreviewDownload src={VIDEO} kind="video" original={false} />);
    expect(screen.getByRole('button', { name: '下载视频' })).toBeTruthy();
  });
});
