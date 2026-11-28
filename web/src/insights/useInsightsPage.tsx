// 灵感信箱页（#210）：AI 见解的记录，可以看全部或一个会话的，按关键词搜索；在操作控制台里生成和删除。
import { useEffect, useState } from 'react';
import { markInsightRead } from '../api/insights';
import { getSetting } from '../api/settings';
import type { ChatWith, Page, Shell } from '../shell/page';
import { BrowserPanel, ConnectedList } from '../shell/panels';
import { InsightClear, InsightContacts, InsightList, InsightsSummary, InsightTrigger } from './InsightViews';
import { useInsights, type InsightFilter } from './useInsights';
import { t } from '../i18n';
import './insights.css';

/** 灵感信箱页：页面视图和操作控制台的卡片；`openAiSettings` 打开会话名单所在的设置。 */
export function useInsightsPage(shell: Shell, active: boolean, chatWith: ChatWith, openAiSettings: () => void): Page {
  const { backend, records, scope, setMobileDetail } = shell;
  const [filter, setFilter] = useState<InsightFilter>({ keyword: '', session: null });
  useEffect(() => { setFilter({ keyword: '', session: null }); }, [scope]);
  const insights = useInsights(active && records, scope, filter);
  const enabled = useInsightEnabled(active && records, scope);
  const page = insights.state.status === 'ready' ? insights.state.page : null;
  const name = filter.session ? page?.contacts.find(c => c.sessionId === filter.session)?.displayName ?? null : null;
  const count = page ? (filter.session ? page.contacts.find(c => c.sessionId === filter.session)?.count ?? 0 : page.contacts.reduce((n, c) => n + c.count, 0)) : 0;
  const read = (id: string) => { insights.markRead(id); markInsightRead(id).catch(() => {}); };
  const cards = [
    {
      id: 'insights-summary', title: t('见解概况'), summary: page ? t('{n} 条未读', { n: page.unreadCount }) : '',
      content: <InsightsSummary state={insights.state} engine={shell.health?.insight} enabled={enabled} aiReady={shell.profile?.aiKey} onSettings={openAiSettings} />,
    },
    { id: 'insights-trigger', title: t('生成见解'), summary: name ?? '', content: <InsightTrigger session={filter.session} name={name} onDone={insights.reload} onSettings={openAiSettings} /> },
    { id: 'insights-clear', title: t('删除见解'), content: <InsightClear session={filter.session} name={name} count={count} onDone={insights.reload} /> },
  ];
  const view = <BrowserPanel label={t('灵感信箱')} detail={shell.mobileDetail} onBack={() => setMobileDetail(false)} back={t('返回联系人')} title={t('见解')} paneLabel={t('见解')} detailKey={filter.session}
    list={<ConnectedList backend={backend} offline={t('连接 weflow serve 后，可以在这里查看 AI 见解。')}>
      <InsightContacts state={insights.state} selected={filter.session} onRetry={insights.reload}
        keyword={filter.keyword} onKeyword={keyword => setFilter(f => ({ ...f, keyword }))}
        onSelect={session => { setFilter(f => ({ ...f, session })); setMobileDetail(true); }} />
    </ConnectedList>}>
    {records && <InsightList state={insights.state} narrowed={Boolean(filter.keyword || filter.session)} onRead={read} onMore={insights.more}
      canChat={session => shell.sessionList.some(s => s.username === session)} onChat={chatWith} />}
  </BrowserPanel>;
  return { view, cards, shown: records ? cards.map(card => card.id) : [] };
}

/**
 * 档案的「开启 AI 见解」（`ai_insight_enabled`，没有设置时是关着的）；每次回到这一页或换档案时重读，
 * 因为它可能刚在设置里改过。还没读到或读不到时为 undefined。
 */
function useInsightEnabled(enabled: boolean, scope: number): boolean | undefined {
  const [on, setOn] = useState<boolean | undefined>();
  useEffect(() => {
    if (!enabled) return;
    const ask = new AbortController();
    getSetting('ai_insight_enabled', ask.signal).then(value => setOn(value === 'true'), () => setOn(undefined));
    return () => ask.abort();
  }, [enabled, scope]);
  return on;
}
