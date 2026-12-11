// 服务端遇到的、WeFlow 不认识的内容（#1533，命令 `db unrecognized`）：只有形状和次数，没有账号的数据。
// 报告的全文和提交它的链接由服务端生成，网页只显示。
import { get } from './client';
import type * as Contract from './contract.gen';

/** `db unrecognized` 的回答（契约的类型）。 */
export type Unrecognized = Contract.UnrecognizedSummary;
/** 一种未识别项。 */
export type UnrecognizedItem = Contract.UnrecognizedItem;

/** `db unrecognized`：服务端从启动到现在遇到的未识别项，以及它们的报告。 */
export const getUnrecognized = (signal?: AbortSignal) => get<Unrecognized>('db/unrecognized', {}, signal);

/** 未识别项的形状，次数和标签名不算：同一种形状总是同一个键。键存在 localStorage 里（关掉的提示），
 * 写法固定为种类、`localType`、空的一段、表名、列名五段，已经存下的键一直对得上。 */
export const shapeKey = (item: UnrecognizedItem): string =>
  [item.kind, item.localType, '', item.table, item.column].map(value => value ?? '').join(' ');
