// 示例服务端遇到的未识别项（#1533）：几种虚构的形状，以及服务端会为它们写的报告。示例的报告不能提交，没有链接。
import type { ContentForm, UnrecognizedItem, UnrecognizedSummary } from '../api/contract.gen';

const items: UnrecognizedItem[] = [
  { kind: 'localType', localType: 90001, tags: ['msg', 'newcard'], forms: ['markup'], count: 2 },
  { kind: 'appType', appType: 2100, tags: ['appmsg', 'des', 'msg', 'title', 'type', 'url'], forms: ['markup'], count: 5 },
  { kind: 'missingColumn', table: 'Msg_*', column: 'packed_info_data', count: 1 },
];

/** 每种示例的说明，与服务端的说法相同。 */
const meanings = ['消息类型 90001，显示为「其他消息」', 'app 消息类型 2100，显示为「链接消息」', '表 Msg_* 缺少列 packed_info_data'];

/** 内容的形态在报告里的名字，与服务端的说法相同。 */
const formNames: Record<ContentForm, string> = { empty: '空', senderOnly: '只有发送者', binary: '二进制', markup: '标记', text: '文字' };

const shapes = items.map(item => [item.kind, item.localType, item.appType, item.table, item.column].filter(value => value !== undefined).join(' '));

const body = [
  'WeFlow 没有认出下面的内容。报告里只有它们的形状和次数，没有消息、账号、会话、时间和路径。', '',
  '- WeFlow：' + __WEFLOW_WEB__.minBackendVersion, '- 系统：windows x86_64', '',
  '| 形状 | 说明 | 次数 | 内容 | 标签 |', '| --- | --- | ---: | --- | --- |',
  ...items.map((item, i) => {
    const forms = (item.forms ?? []).map(form => formNames[form]).join('、');
    const tags = (item.tags ?? []).map(tag => '`' + tag + '`').join(' ');
    return `| \`${shapes[i]}\` | ${meanings[i]} | ${item.count} | ${forms} | ${tags} |`;
  }), '',
].join('\n');

/** `db unrecognized`：示例的未识别项和报告。 */
export const unrecognized = (): UnrecognizedSummary =>
  ({ items, report: { title: '未识别的内容：' + shapes.join('、'), body, url: 'about:blank', truncated: false } });
