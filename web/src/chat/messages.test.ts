import { describe, expect, it } from '#test';
import type { ParsedMessage } from '../api/messages';
import { appLabel, withoutLabel } from './messages';

const message = (localType: number, extra: Partial<ParsedMessage> = {}): ParsedMessage =>
  ({ _cursor: 'c', localId: 1, serverId: '1', localType, createTime: 0, isSend: 0, senderUsername: 'a', parsedContent: '', ...extra });
const app = (sub: number, kind: string, extra: Partial<ParsedMessage> = {}) => message(sub * 4_294_967_296 + 49, { appMsgKind: kind, ...extra });

describe('appLabel', () => {
  it('labels app cards by their source', () => {
    expect(appLabel(app(5, 'official-link', { appMsgSourceName: '设计观察' }))).toBe('设计观察');
    expect(appLabel(app(33, 'miniapp'))).toBe('小程序');
    expect(appLabel(app(5, 'link', { appMsgAppName: '哔哩哔哩' }))).toBe('哔哩哔哩');
  });
});

describe('withoutLabel', () => {
  it('drops a leading label', () => {
    expect(withoutLabel('[文件] 旅行计划.pdf')).toBe('旅行计划.pdf');
    expect(withoutLabel('[呲牙] 早')).toBe('早');
    expect(withoutLabel('早[呲牙]')).toBe('早[呲牙]');
  });
});
