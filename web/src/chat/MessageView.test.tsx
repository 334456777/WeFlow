import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from '#test';
import type { ParsedMessage } from '../api/messages';
import { MessageView, withGallery } from './MessageView';

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const message = (n: number, localType: number): ParsedMessage =>
  ({ _cursor: 'c' + n, localId: n, localType, createTime: 1_700_000_000 + n, isSend: 0, senderUsername: 'wxid_a', parsedContent: '' }) as ParsedMessage;
const video = (localId: number) => ({ _cursor: 'c' + localId, localId, localType: 43, createTime: 1_700_000_000, isSend: 0, parsedContent: '' }) as ParsedMessage;
const failed = (message: string) => new Response(JSON.stringify({ success: false, error: { code: 'runtime_error', message, details: { failureKind: 'not_found' } } }), { status: 404 });

/** 画出视频消息 `localId` 并让它的缩略图加载失败：1 号视频不在本机，其他视频能播放但没有缩略图。 */
function failedThumbnail(localId: number) {
  vi.stubGlobal('fetch', vi.fn(async (input: RequestInfo | URL) => {
    const url = new URL(String(input), 'http://localhost');
    if (url.searchParams.get('local-id') === '1') return failed('该视频不在本机：请先在微信中打开该视频');
    return url.searchParams.has('thumb') ? failed('该视频没有缩略图或封面') : new Response(new Uint8Array([0]), { status: 206 });
  }));
  const { container } = render(<MessageView sessionId="wxid_a" message={video(localId)} onPreview={vi.fn()} />);
  const button = screen.getByRole('button', { name: '播放视频' });
  // 叠在缩略图上：是按钮的直接子元素
  const badgeOver = () => [...button.children].some(child => child.classList.contains('play-badge'));
  expect(badgeOver()).toBe(true);
  fireEvent.error(container.querySelector('img')!);
  return { button, badgeOver };
}

describe('a video message whose thumbnail fails (#1073)', () => {
  it('draws no play button when the video is not on this computer', async () => {
    const { button } = failedThumbnail(1);
    expect(await screen.findByText('视频无法显示')).toBeTruthy();
    // 关于这个视频的回答已经到了，仍然没有播放按钮
    await waitFor(() => expect(fetch).toHaveBeenCalledTimes(1));
    await act(() => new Promise(resolve => setTimeout(resolve, 0)));
    expect(button.querySelector('.play-badge')).toBeNull();
  });

  it('draws the play button in place of the warning when the video plays', async () => {
    const { button, badgeOver } = failedThumbnail(2);
    expect(await screen.findByText('缩略图无法显示')).toBeTruthy();
    expect(button.querySelector('.media-missing')?.firstElementChild?.className).toBe('play-badge');
    expect(badgeOver()).toBe(false);
  });
});

/** 子类型为 `sub` 的 app 消息，服务端判定的种类为 `kind`。 */
const app = (sub: number, kind: string, extra: Partial<ParsedMessage>): ParsedMessage =>
  ({ ...message(9, sub * 4_294_967_296 + 49), appMsgKind: kind, ...extra }) as ParsedMessage;
const view = (m: ParsedMessage) => render(<MessageView sessionId="wxid_a" message={m} onPreview={vi.fn()} />).container;
const foot = (m: ParsedMessage) => { const shown = view(m).querySelector('.card-bubble-foot')?.textContent; cleanup(); return shown; };

describe('a message drawn by its kind (#198)', () => {
  it('labels a card by where it comes from, or by its kind', () => {
    expect(foot(app(5, 'official-link', { linkTitle: '新拟态的阴影', appMsgSourceName: '界面设计观察' }))).toBe('界面设计观察');
    expect(foot(app(5, 'official-link', { linkTitle: '新拟态的阴影' }))).toBe('公众号文章');
    expect(foot(app(33, 'miniapp', { linkTitle: '点单', appMsgSourceName: '喜茶GO', appMsgAppName: '喜茶' }))).toBe('喜茶GO');
    expect(foot(app(33, 'miniapp', { linkTitle: '点单', appMsgAppName: '喜茶' }))).toBe('喜茶');
    expect(foot(app(33, 'miniapp', { linkTitle: '点单' }))).toBe('小程序');
    expect(foot(app(3, 'music', { linkTitle: '晴天', appMsgAppName: 'QQ音乐' }))).toBe('音乐');
    expect(foot(app(4, 'card', { linkTitle: '活动报名', appMsgAppName: '腾讯文档' }))).toBe('腾讯文档');
    expect(foot(app(4, 'card', { linkTitle: '活动报名' }))).toBe('卡片');
    expect(foot(app(5, 'link', { linkTitle: 'WeFlow', appMsgSourceName: 'GitHub' }))).toBe('GitHub');
    expect(foot(app(5, 'link', { linkTitle: 'WeFlow' }))).toBe('链接');
    expect(foot(app(2001, 'red-packet', { linkTitle: '恭喜发财' }))).toBe('红包');
    expect(foot(app(2000, 'transfer', { linkTitle: '¥28.00', appMsgDesc: '咖啡钱' }))).toBe('转账');
    expect(foot(app(2002, 'gift', { linkTitle: '一束花' }))).toBe('礼物');
  });

  it('links a card only to a web address, in a new tab without telling where from (#818)', () => {
    const shared = view(app(5, 'link', { linkTitle: 'WeFlow 的发布说明', linkUrl: 'https://github.com/334456777/WeFlow/releases' }));
    const link = shared.querySelector('a.card-bubble')!;
    expect([link.getAttribute('href'), link.getAttribute('target'), link.getAttribute('rel'), link.getAttribute('aria-label')])
      .toEqual(['https://github.com/334456777/WeFlow/releases', '_blank', 'noopener noreferrer', 'WeFlow 的发布说明']);
    cleanup();
    for (const linkUrl of ['javascript:alert(1)', 'file:///C:/Windows', 'weixin://dl/chat']) {
      const card = view(app(5, 'link', { linkTitle: '看看这个', linkUrl }));
      expect(card.querySelector('a')).toBeNull();
      expect(card.querySelector('.card-bubble')?.textContent).toContain('看看这个');
      cleanup();
    }
    // 红包和转账也一样
    expect(view(app(2000, 'transfer', { linkTitle: '¥28.00', linkUrl: 'javascript:void(0)' })).querySelector('a')).toBeNull();
  });

  it('opens and closes a chat record of more than three lines, and shows a short one whole', () => {
    const lines = ['顾南：我想把十年的聊天记录存下来', '周舟：用 WeFlow 导出成 HTML', '顾南：图片和语音也能导出吗', '周舟：都能'];
    const record = view(app(19, 'chat-record', { chatRecordTitle: '周舟和顾南的聊天记录', appMsgDesc: lines.join('\n') }));
    expect(record.querySelector('.card-bubble-title')?.textContent).toBe('周舟和顾南的聊天记录');
    expect(Array.from(record.querySelectorAll('.record-lines span'), line => line.textContent)).toEqual(lines);
    const toggle = screen.getByRole('button', { name: '展开' });
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    fireEvent.click(toggle);
    expect(record.querySelector('.record-lines')?.classList.contains('open')).toBe(true);
    expect(screen.getByRole('button', { name: '收起' }).getAttribute('aria-expanded')).toBe('true');
    fireEvent.click(screen.getByRole('button', { name: '收起' }));
    expect(record.querySelector('.record-lines')?.classList.contains('open')).toBe(false);
    cleanup();
    // 三行以内不用展开；没有标题时用链接的标题，都没有时叫「聊天记录」
    const short = view(app(19, 'chat-record', { linkTitle: '群聊的聊天记录', appMsgDesc: '甲：一\n\n乙：二' }));
    expect(screen.queryByRole('button', { name: '展开' })).toBeNull();
    expect(short.querySelectorAll('.record-lines span')).toHaveLength(2);
    expect(short.querySelector('.card-bubble-title')?.textContent).toBe('群聊的聊天记录');
    cleanup();
    expect(view(app(19, 'chat-record', {})).querySelector('.card-bubble-title')?.textContent).toBe('聊天记录');
  });

  it('shows a sticker from WeChat\'s server without telling it where from, its words when it has no address, and a mark when it fails', () => {
    const sticker = view({ ...message(3, 47), parsedContent: '[动画表情]', emojiCdnUrl: 'https://wxapp.tc.qq.com/sticker.gif' });
    const img = sticker.querySelector('img')!;
    expect([img.getAttribute('alt'), img.getAttribute('referrerpolicy'), img.getAttribute('loading')]).toEqual(['动画表情', 'no-referrer', 'lazy']);
    fireEvent.error(img);
    expect(sticker.querySelector('img')).toBeNull();
    expect(sticker.querySelector('.emoji-sticker .media-missing')).not.toBeNull();
    cleanup();
    expect(view({ ...message(4, 47), parsedContent: '[捂脸]' }).querySelector('.message-bubble')?.textContent).toBe('[捂脸]');
    cleanup();
    expect(view({ ...message(5, 47), parsedContent: '' }).querySelector('.message-bubble')?.textContent).toBe('[动画表情]');
  });

  it('puts a mark in place of a card\'s picture that fails', () => {
    const card = view(app(5, 'link', { linkTitle: 'WeFlow', appMsgDesc: '导出微信聊天记录', linkThumb: 'https://mmbiz.qpic.cn/thumb.jpg' }));
    fireEvent.error(card.querySelector('img.card-thumb')!);
    expect(card.querySelector('img')).toBeNull();
    expect(card.querySelector('.media-missing.card-thumb')).not.toBeNull();
    expect(card.querySelector('.card-bubble-body')?.textContent).toBe('导出微信聊天记录');
  });

  it('draws files, quotes, Channels videos, contact cards, places, calls and system lines with what they carry', () => {
    const file = view(app(6, 'file', { parsedContent: '[文件] 旅行计划.pdf', fileName: '旅行计划.pdf', fileExt: 'pdf', fileSize: 2_400_000 }));
    expect(file.querySelector('.file-bubble')?.textContent).toBe('旅行计划.pdf2.3 MB');
    cleanup();
    // 没有文件名时用去掉标签的文字，没有大小时写「文件」
    expect(view(app(6, 'file', { parsedContent: '[文件] 合同.docx' })).querySelector('.file-bubble')?.textContent).toBe('合同.docx文件');
    cleanup();
    const quote = view(app(57, 'quote', { parsedContent: '好的', quotedSender: '林沐', quotedContent: '晚上一起吃饭？' }));
    expect(quote.querySelector('.quote-block')?.textContent).toBe('林沐：晚上一起吃饭？');
    cleanup();
    const finder = view(app(51, 'finder', { parsedContent: '[视频号] 江南春色', finderNickname: '旅行日记', linkUrl: 'https://channels.weixin.qq.com/x' }));
    expect(finder.querySelector('.card-bubble-title')?.textContent).toBe('江南春色');
    expect(finder.querySelector('.card-bubble-foot')?.textContent).toBe('视频号 · 旅行日记');
    cleanup();
    const contact = view({ ...message(6, 42), parsedContent: '[名片] 阿杰', cardNickname: '阿杰' });
    expect(contact.querySelector('.avatar-initial')?.textContent).toBe('阿');
    expect(contact.querySelector('.card-bubble-foot')?.textContent).toBe('个人名片');
    cleanup();
    const place = view({ ...message(7, 48), parsedContent: '[位置] 西湖', locationPoiname: '西湖', locationLabel: '浙江省杭州市西湖区' });
    expect(place.querySelector('.location-bubble')?.textContent).toBe('西湖浙江省杭州市西湖区');
    cleanup();
    expect(view({ ...message(8, 50), parsedContent: '[语音通话] 通话时长 03:12' }).querySelector('.call-bubble')?.textContent).toBe('通话时长 03:12');
    cleanup();
    expect(view({ ...message(10, 10000), parsedContent: '林沐撤回了一条消息' }).querySelector('p.system-message')?.textContent).toBe('林沐撤回了一条消息');
    cleanup();
    // 不认识的 app 消息按文字显示
    expect(view(app(999, 'unknown', { parsedContent: '[新功能]' })).querySelector('.message-bubble')?.textContent).toBe('[新功能]');
  });
});

describe('the gallery of a conversation', () => {
  it('goes through the pictures and videos read so far, from the one opened', () => {
    const messages = [message(1, 3), message(2, 1), message(3, 43), message(4, 3)];
    const preview = withGallery('wxid_a', messages, messages[2])!;
    expect(preview.type).toBe('video');
    expect(preview.gallery?.index).toBe(1);
    expect(preview.gallery?.items.map(p => p.type)).toEqual(['image', 'video', 'image']);
    // 只有一张图片时没有可翻看的，文字消息没有预览
    expect(withGallery('wxid_a', [message(1, 3)], message(1, 3))).not.toHaveProperty('gallery');
    expect(withGallery('wxid_a', messages, messages[1])).toBeNull();
  });
});
