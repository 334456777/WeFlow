// 消息的种类，按消息类型和服务端给出的种类判定：聊天窗口按它画消息，双人报告按它称呼不是文字的消息（#1263）。
import { baseType, type ParsedMessage } from './api/messages';

/** 聊天窗口画一条消息的方式。 */
export type MessageKind =
  | 'text' | 'quote' | 'image' | 'emoji' | 'voice' | 'video' | 'file' | 'link' | 'finder' | 'record'
  | 'contact' | 'location' | 'call' | 'money' | 'system';

const APP_KINDS: Record<string, MessageKind> = {
  quote: 'quote', file: 'file', link: 'link', 'official-link': 'link', music: 'link', miniapp: 'link', announcement: 'text',
  solitaire: 'text', text: 'text', card: 'link', finder: 'finder', 'chat-record': 'record', 'red-packet': 'money', transfer: 'money',
  gift: 'money', location: 'location',
};

/** 拍一拍：子类型为 62 的 app 消息，导出时同样当作系统消息（#1200）。 */
const PAT = 62 * 4_294_967_296 + 49;

/** 系统消息的基本类型，高 32 位不为 0 的也是系统消息。 */
const SYSTEM: readonly number[] = [10000, 10002];

/** 消息的种类：按消息类型判定；app 消息和服务端不认识的类型（包括高 32 位不为 0 的图片等，#1638）按 `appMsgKind` 判定，
 * 没有种类的当作文字。内容说明它是系统消息的（`isSystem`，#1647）不论类型都是系统消息；API 版本相同的旧服务没有这一项，
 * 拍一拍仍按类型认。 */
export function kindOf(message: Pick<ParsedMessage, 'localType' | 'appMsgKind' | 'isSystem'>): MessageKind {
  if (message.isSystem || message.localType === PAT || SYSTEM.includes(baseType(message.localType))) return 'system';
  switch (message.localType) {
    case 1: return 'text';
    case 3: return 'image';
    case 34: return 'voice';
    // 42 是微信的名片，66、67 是企业微信的名片，与服务端的 `is_card_type` 相同（#1712）
    case 42: case 66: case 67: return 'contact';
    case 43: return 'video';
    case 47: return 'emoji';
    case 48: return 'location';
    case 50: return 'call';
    default: return APP_KINDS[message.appMsgKind ?? ''] ?? 'text';
  }
}
