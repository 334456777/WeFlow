// 聊天分析页的读取（#207）：私聊的统计在打开页面时读取，换了服务端或账号、或者不统计的好友变了之后重读；
// 以及供选择的群聊列表。
import { t } from '../i18n';
import { getOverall, getRankings, getTimeSpread, type Overall, type Ranked, type TimeSpread } from '../api/analytics';
import { getGroups, type Group } from '../api/groups';
import { usePageRead, type PageRead } from '../usePageRead';

/** 排行列出的私聊个数。 */
export const RANKED = 20;

/** 私聊统计的读取状态：还没读、正在读、已读到，或者失败的原因。 */
export type AnalyticsState = PageRead<{ overall: Overall; rankings: Ranked[]; spread: TimeSpread }>;

/**
 * 私聊的统计：`enabled` 时读取，`scope` 变化后重读。每次读取都重新统计私聊，
 * 所以 `reload()` 能算上这期间收到的消息。
 */
export function useAnalytics(enabled: boolean, scope: number): [AnalyticsState, () => void] {
  return usePageRead(enabled, scope, signal => Promise.all([getOverall(signal), getRankings(RANKED, signal), getTimeSpread(signal)])
    .then(([overall, rankings, spread]) => ({ overall, rankings, spread })), t('读取聊天分析失败'));
}

/** 群聊列表的读取状态：还没读、正在读、已读到，或者失败的原因。 */
export type GroupsState = PageRead<{ groups: Group[] }>;

/** 群聊列表：打开群聊模式（`enabled`）时读取，换了服务端或账号（`scope`）后重读。 */
export function useGroups(enabled: boolean, scope: number): [GroupsState, () => void] {
  return usePageRead(enabled, scope, signal => getGroups(signal).then(groups => ({ groups })), t('读取群聊失败'));
}
