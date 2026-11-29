// 导出页的卡片（#211）：已选会话的导出方式，每个会话用 `export messages` 运行一个作业；
// 以及用 `export sessions` 导出会话列表本身。作业都列在任务中心。
import { useState } from 'react';
import { Check, DownloadSimple } from '@phosphor-icons/react';
import type { ChatSession } from '../api/chat';
import { DateRange } from '../calendar/DateRange';
import { FormatChips, formatsLabel, MediaChips, mediaLabel, packed, type MediaKind, type MessageFormat } from '../exportOptions';
import { runJob } from '../jobs/useJobs';
import { Segmented } from '../Segmented';
import { nameOf } from './ExportPicker';
import { msg, t } from '../i18n';

const NAMES = [{ value: 'group-nickname', label: msg('群昵称') }, { value: 'remark', label: msg('备注') }, { value: 'nickname', label: msg('昵称') }] as const;
type NameChoice = typeof NAMES[number]['value'];

/** 已选会话的导出选项：格式、日期范围、发送者名称、附带的媒体和 Excel 的精简列。 */
export interface BatchOptions {
  formats: MessageFormat[];
  from: string;
  to: string;
  names: NameChoice;
  media: MediaKind[];
  compact: boolean;
}

/** 默认的导出选项：HTML，不限日期，发送者用群昵称，不附带媒体。 */
export const DEFAULT_BATCH: BatchOptions = { formats: ['html'], from: '', to: '', names: 'group-nickname', media: [], compact: false };

/** 一个会话的 `export messages` 参数。 */
export function exportParams(session: string, options: BatchOptions) {
  return {
    'session-id': session, format: options.formats, start: options.from || undefined, end: options.to || undefined,
    'display-name': options.names === 'group-nickname' ? undefined : options.names,
    media: options.media.length ? options.media : undefined,
    'excel-compact': options.formats.includes('excel') && options.compact ? true : undefined,
    zip: packed(options.formats, options.media.length > 0) ? true : undefined,
  };
}

/** 卡片收起时标题栏上的批量导出摘要：会话数、格式和媒体。 */
export function batchSummary(picked: number, options: BatchOptions): string {
  return (picked ? t('{n} 个会话', { n: picked }) : t('未选会话')) + ' · ' + formatsLabel(options.formats) + (options.media.length ? ' · ' + t('含{kinds}', { kinds: mediaLabel(options.media) }) : '');
}

/** 设置已选会话怎样导出的卡片。 */
export function BatchExport({ picked, options, onChange }: {
  picked: ChatSession[];
  options: BatchOptions;
  onChange(options: BatchOptions): void;
}) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const set = (next: Partial<BatchOptions>) => { onChange({ ...options, ...next }); setNote(null); };
  const start = async () => {
    setBusy(true); setNote(null);
    let queued = 0;
    try {
      // 每个会话一个作业，按列表的顺序加入；服务端依次运行
      for (const session of picked) {
        await runJob(t('导出 {name} · {formats}', { name: nameOf(session), formats: formatsLabel(options.formats) }), 'POST', 'export/messages', exportParams(session.username, options));
        queued += 1;
      }
      setNote({ text: t('已加入 {n} 个导出任务，在任务中心查看进度和下载文件。', { n: queued }) });
    } catch (problem) {
      const why = problem instanceof Error && problem.message ? problem.message : t('请重试');
      setNote({ text: queued ? t('已加入 {n} 个，其余没有开始：{why}', { n: queued, why }) : t('导出没有开始：{why}', { why }), error: true });
    } finally {
      setBusy(false);
    }
  };
  return <>
    <div className="form-row format-row chips-below"><span className="field-label">{t('导出格式')}</span>
      <FormatChips formats={options.formats} onChange={formats => set({ formats })} />
    </div>
    <div className="form-row"><span className="field-label">{t('时间范围')}</span><DateRange label={t('批量导出的时间范围')} from={options.from} to={options.to} onChange={range => set(range)} /></div>
    <div className="form-row"><span className="field-label">{t('发送者名称')}</span>
      <Segmented className="format-group" count={NAMES.length} index={NAMES.findIndex(n => n.value === options.names)} role="group" aria-label={t('发送者名称')}>
        {NAMES.map(n => <button type="button" key={n.value} aria-pressed={options.names === n.value} onClick={() => set({ names: n.value })}>{t(n.label)}</button>)}
      </Segmented>
    </div>
    <div className="form-row format-row chips-below"><span className="field-label">{t('附带媒体')}</span>
      <MediaChips kinds={options.media} label={t('附带的媒体（可多选）')} onChange={media => set({ media })} />
    </div>
    {options.formats.includes('excel') && <label className="checkbox"><input type="checkbox" aria-label={t('Excel 精简列')} checked={options.compact} onChange={event => set({ compact: event.target.checked })} /><span className="checkbox-box" aria-hidden="true"><Check size={12} weight="bold" /></span><span>{t('精简列')} <small>{t('时间、发送者、类型、内容')}</small></span></label>}
    <button type="button" className="primary-button large export-pending" disabled={!options.formats.length || !picked.length || busy} onClick={start}><DownloadSimple size={18} />{!options.formats.length ? t('选择导出格式') : picked.length ? t('导出 {n} 个会话', { n: picked.length }) : t('先在左侧选择会话')}</button>
    {note && <p className="card-note" role={note.error ? 'alert' : 'status'}>{note.text}</p>}
  </>;
}

/** `export sessions`：导出已选会话的列表，没有选时导出全部会话的列表。 */
export function SessionsExport({ picked }: { picked: ChatSession[] }) {
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const start = () => {
    setNote(null);
    runJob(picked.length ? t('导出会话列表 · {n} 个', { n: picked.length }) : t('导出会话列表 · 全部'), 'POST', 'export/sessions', { session: picked.length ? picked.map(s => s.username) : undefined })
      .then(() => setNote({ text: t('已加入任务中心。') }), problem => setNote({ text: problem instanceof Error && problem.message ? problem.message : t('导出没有开始，请重试。'), error: true }));
  };
  return <>
    {/* 列表的每一项是会话表的一行，加上会话的显示名（服务端的 `sessions_with_names`） */}
    <p className="card-lead">{picked.length ? t('把已选的 {n} 个会话的列表导出为 JSON。', { n: picked.length }) : t('把全部会话的列表导出为 JSON。')}</p>
    <button type="button" className="secondary-button" onClick={start}><DownloadSimple size={14} />{t('导出会话列表')}</button>
    {note && <p className="card-note" role={note.error ? 'alert' : 'status'}>{note.text}</p>}
  </>;
}
