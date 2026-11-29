// `export messages` 的格式和附带的媒体（#342、#694）：可以多选的芯片、按下后选中的项和它们的名称。
// 聊天页和导出页的导出卡片都用它们，设置里默认附带的媒体也是。
import { Chip } from './Chip';
import { msg, t } from './i18n';

/** `export messages --format` 的格式和页面上显示的名称。 */
export const MESSAGE_FORMATS = [
  { value: 'html', label: 'HTML' }, { value: 'txt', label: 'TXT' }, { value: 'excel', label: 'Excel' },
  { value: 'json', label: 'JSON' }, { value: 'arkme-json', label: 'Arkme JSON' }, { value: 'chatlab', label: 'ChatLab' },
  { value: 'chatlab-jsonl', label: 'ChatLab JSONL' }, { value: 'weclone', label: 'WeClone' }, { value: 'sql', label: 'SQL' },
] as const;
/** `export messages` 的一种格式。 */
export type MessageFormat = typeof MESSAGE_FORMATS[number]['value'];

/** 写出的文件扩展名相同的格式，一次导出只能选其中一种。 */
const CLASHES: readonly MessageFormat[][] = [['json', 'arkme-json']];

/** 按下 `value` 后选中的格式（#342）：已选的取消选择；没选的按列表的顺序加上，同时取消写出相同扩展名的那一种。 */
export function toggleFormat(formats: readonly MessageFormat[], value: MessageFormat): MessageFormat[] {
  // 最后一个也取消：导出随后等待选择格式（#353）
  if (formats.includes(value)) return formats.filter(f => f !== value);
  const clash = CLASHES.find(c => c.includes(value)) ?? [];
  const next = new Set([...formats.filter(f => !clash.includes(f)), value]);
  return MESSAGE_FORMATS.map(f => f.value).filter(f => next.has(f));
}

/** 导出多个文件或者附带媒体时，服务端把它们打包成一个 zip（`--zip`）。 */
export const packed = (formats: readonly MessageFormat[], media: boolean) => formats.length > 1 || media;

/** 格式的名称。 */
export const formatLabel = (format: MessageFormat) => MESSAGE_FORMATS.find(f => f.value === format)!.label;

/** 把各格式的名称连成一串。 */
export const formatsLabel = (formats: readonly MessageFormat[]) => formats.map(formatLabel).join(t('、'));

/** 格式的芯片，可以多选（#342）。 */
export function FormatChips({ formats, onChange }: { formats: readonly MessageFormat[]; onChange(formats: MessageFormat[]): void }) {
  return <div className="choice-chips" role="group" aria-label={t('导出格式（可多选）')}>
    {MESSAGE_FORMATS.map(f => <Chip key={f.value} label={f.label} pressed={formats.includes(f.value)} onClick={() => onChange(toggleFormat(formats, f.value))} />)}
  </div>;
}

/** `export messages --media` 复制的媒体种类和页面上的名称；名称显示时经过 `t()`。 */
export const MEDIA_KINDS = [
  { value: 'image', label: msg('图片') }, { value: 'voice', label: msg('语音') }, { value: 'video', label: msg('视频') },
  { value: 'emoji', label: msg('表情') }, { value: 'file', label: msg('文件') }, { value: 'avatar', label: msg('头像') },
] as const;
/** `export messages --media` 复制的一种媒体。 */
export type MediaKind = typeof MEDIA_KINDS[number]['value'];

/** 按下 `value` 后选中的媒体：已选的取消，没选的按列表的顺序加上。 */
export function toggleMedia(kinds: readonly MediaKind[], value: MediaKind): MediaKind[] {
  const next = new Set(kinds.includes(value) ? kinds.filter(k => k !== value) : [...kinds, value]);
  return MEDIA_KINDS.map(k => k.value).filter(k => next.has(k));
}

/** 用页面的语言把各媒体的名称连成一串。 */
export const mediaLabel = (kinds: readonly MediaKind[]) => kinds.map(k => t(MEDIA_KINDS.find(m => m.value === k)!.label)).join(t('、'));

/** 媒体的芯片：与格式一样可以多选，也可以一个都不选。 */
export function MediaChips({ kinds, onChange, label }: { kinds: readonly MediaKind[]; onChange(kinds: MediaKind[]): void; label: string }) {
  return <div className="choice-chips" role="group" aria-label={label}>
    {MEDIA_KINDS.map(k => <Chip key={k.value} label={t(k.label)} pressed={kinds.includes(k.value)} onClick={() => onChange(toggleMedia(kinds, k.value))} />)}
  </div>;
}
