// 微信支付页的操作控制台卡片（#204）：要看的日期范围、选中的记录的合计，以及导出。收款方在列表里选。
import { useEffect, useState } from 'react';
import { CheckCircle, DownloadSimple, X } from '@phosphor-icons/react';
import { errorReason } from '../api/client';
import { formatMoney, type Payment } from '../api/pay';
import { DateRange } from '../calendar/DateRange';
import { Segmented } from '../Segmented';
import type { ExportFormat, ExportResult } from '../types';
import { exportPayments } from './payExport';
import { totalsOf, type PayFilter } from './usePayments';
import { GridSkeleton } from '../Skeleton';
import { locale, t } from '../i18n';

const FORMATS: ExportFormat[] = ['HTML', 'JSON', 'Excel'];

/** 卡片收起时标题栏上的筛选摘要：收款方和 `按日期`，都没有时为 `全部`。 */
export function payFilterSummary(filter: PayFilter): string {
  const parts = [filter.merchant, (filter.from || filter.to) && t('按日期')].filter(Boolean);
  return parts.length ? parts.join(' · ') : t('全部');
}

/** 设置日期范围的卡片，并显示选中的收款方。 */
export function PaymentsFilter({ filter, onChange }: { filter: PayFilter; onChange(filter: PayFilter): void }) {
  const narrowed = Boolean(filter.merchant || filter.from || filter.to);
  return <div className="filter-card">
    <div className="search-date-row"><span className="field-label">{t('时间范围')}</span>
      <DateRange label={t('支付记录的时间范围')} from={filter.from} to={filter.to} onChange={range => onChange({ ...filter, ...range })} /></div>
    {/* 商户在页面的商户列表里选（选「全部商户」不按商户筛选），这里只显示选中的那个，和时间范围排在一起 */}
    {filter.merchant && <div className="search-date-row"><span className="field-label">{t('商户')}</span><span className="pay-filter-merchant clamp-1">{filter.merchant}</span></div>}
    {narrowed && <button type="button" className="text-button filter-clear" onClick={() => onChange({ merchant: null, from: '', to: '' })}>
      <X size={12} />{t('清除筛选')}</button>}
  </div>;
}

/** 选中的支付记录的合计；读取期间显示骨架屏。 */
export function PaymentsSummary({ payments }: { payments: Payment[] | null }) {
  if (!payments) return <GridSkeleton label={t('正在读取支付记录')} cells={2} />;
  const totals = totalsOf(payments);
  return <dl className="info-grid">
    <div><dt>{t('笔数')}</dt><dd className="num">{t('{count} 笔', { count: totals.count.toLocaleString(locale()) })}</dd></div>
    <div><dt>{t('支出')}</dt><dd className="num">{formatMoney(totals.paid)}</dd></div>
    {totals.refunded > 0 && <div><dt>{t('退款')}</dt><dd className="num">{formatMoney(totals.refunded)}</dd></div>}
    {totals.refunded > 0 && <div><dt>{t('净支出')}</dt><dd className="num">{formatMoney(totals.paid - totals.refunded)}</dd></div>}
    {totals.unknown > 0 && <div><dt>{t('未写金额')}</dt><dd className="num">{t('{unknown} 笔', { unknown: totals.unknown })}</dd></div>}
  </dl>;
}

/** 把选中的记录保存成文件；每个筛选条件要给它不同的 `key`，免得给出按别的条件生成的文件。 */
export function PaymentsExport({ payments, filter }: { payments: Payment[] | null; filter: PayFilter }) {
  const [format, setFormat] = useState<ExportFormat>('Excel');
  const [result, setResult] = useState<ExportResult | null>(null);
  const [error, setError] = useState('');
  useEffect(() => () => { if (result) URL.revokeObjectURL(result.downloadUrl); }, [result]);
  const start = async () => {
    if (!payments) return;
    setError('');
    try { setResult(await exportPayments(payments, filter, format)); } catch (problem) { setResult(null); setError(errorReason(problem, t('导出失败，请重试。'))); }
  };
  return <>
    <p className="card-lead"><span className="clamp-1">{payments ? t('{n} 笔支付记录', { n: payments.length.toLocaleString(locale()) }) : t('支付记录')}</span></p>
    <div className="form-row format-row"><span className="field-label">{t('导出格式')}</span>
      <Segmented className="format-group" count={FORMATS.length} index={FORMATS.indexOf(format)} role="group" aria-label={t('导出格式')}>
        {FORMATS.map(value => <button type="button" key={value} aria-pressed={format === value} onClick={() => { setFormat(value); setResult(null); }}>{value}</button>)}
      </Segmented>
    </div>
    <button type="button" className="primary-button large" disabled={!payments?.length} onClick={start}><DownloadSimple size={18} />{t('导出筛选结果')}</button>
    {result && <p className="card-note" role="status"><CheckCircle size={14} /> {t('已保存 {fileName}，', { fileName: result.fileName })}<a href={result.downloadUrl} download={result.fileName}>{t('再次下载')}</a></p>}
    {error && <p className="card-note" role="alert">{error}</p>}
  </>;
}
