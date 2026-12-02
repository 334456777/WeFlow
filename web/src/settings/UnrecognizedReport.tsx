// 设置里的未识别内容（#1533）：服务端生成的报告的全文，复制它，打开填好它的 GitHub 新 issue（由用户在那里提交），
// 以及不再提示。网页不发送任何东西。
import { useEffect, useState } from 'react';
import { ArrowClockwise, ArrowSquareOut, BellSlash, Copy } from '@phosphor-icons/react';
import { safeUrl } from '../links';
import { GridSkeleton } from '../Skeleton';
import { NoteLine, SettingRow, SettingsGroup, type Note } from './layout';
import type { UnrecognizedState } from './useUnrecognized';
import { t } from '../i18n';

/** 报告和它的操作；`sample` 时是示例的报告，不能提交。 */
export function UnrecognizedReport({ state, sample }: { state: UnrecognizedState; sample: boolean }) {
  const { found, failed, prompting, dismiss, reload } = state;
  const [note, setNote] = useState<Note>(null);
  // 打开分区时重读：上一次读取之后可能又遇到了别的
  useEffect(() => { reload(); }, [reload]);

  const report = found?.report;
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(report!.body);
      setNote({ text: t('已复制报告的全文。') });
    } catch {
      // 浏览器拒绝写入，或者不是安全上下文、没有剪贴板
      setNote({ text: t('浏览器不允许复制，请在报告里选中全文再复制。'), error: true });
    }
  };
  const quiet = () => { dismiss(); setNote({ text: t('不再提示这些内容，出现别的未识别内容时再提示。') }); };

  if (!found) {
    return <SettingsGroup>{failed
      ? <SettingRow name={t('读不到未识别的内容')}>
        <button type="button" className="secondary-button" onClick={reload}><ArrowClockwise size={14} />{t('重试')}</button>
      </SettingRow>
      : <GridSkeleton label={t('正在读取未识别的内容')} />}
    </SettingsGroup>;
  }
  if (!report) return <SettingsGroup><SettingRow name={t('没有未识别的内容')} /></SettingsGroup>;
  const url = safeUrl(report.url);
  return <SettingsGroup title={t('报告')} note={t('{n} 种', { n: found.items.length })} actions={<>
    <button type="button" className="secondary-button" onClick={copy}><Copy size={12} />{t('复制全文')}</button>
    {sample || !url
      ? <button type="button" className="secondary-button" disabled title={t('这是示例数据，连接 weflow serve 后才能这样做。')}><ArrowSquareOut size={12} />{t('在 GitHub 上提交')}</button>
      : <a className="secondary-button" href={url} target="_blank" rel="noopener noreferrer"><ArrowSquareOut size={12} />{t('在 GitHub 上提交')}</a>}
  </>}>
    {report.truncated && <p className="setting-warning" role="note">{t('链接里只放得下报告的开头：打开后请把复制的全文粘贴进去。')}</p>}
    <pre className="console-output scroll-area" tabIndex={0} aria-label={t('报告的全文')}>{report.body}</pre>
    {prompting && <SettingRow name={t('在导航上提示')}>
      <button type="button" className="secondary-button" onClick={quiet}><BellSlash size={12} />{t('不再提示')}</button>
    </SettingRow>}
    <NoteLine note={note} />
  </SettingsGroup>;
}
