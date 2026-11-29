// 账号的配置（#216），分四步：微信数据目录和其中的账号、数据库密钥、图片密钥，以及验证能否打开数据库。
// 每一步都在服务端运行对应的命令，失败时显示原因。密钥用 `--save` 获取，网页只知道它们是否已设置。
import { useEffect, useState, useSyncExternalStore } from 'react';
import type { FormEvent, ReactNode } from 'react';
import { ArrowClockwise, Check, CircleNotch, FolderOpen, Key, X } from '@phosphor-icons/react';
import type { Health } from '../api/backend';
import { ApiError, sampling } from '../api/client';
import { isFinished, jobEventsUrl } from '../api/jobs';
import { onPresence, present } from '../api/presence';
import {
  detectDirs, findAccounts, isDatabaseKey, saveImageKeys, savedKey, setConfig, testDatabase,
  type Account, type Profile,
} from '../api/setup';
import { SteadyLabel } from '../Chip';
import { findJob, removeJob, runJob, type JobsState } from '../jobs/useJobs';
import { msg, t } from '../i18n';

/** 配置的各步，按顺序；名称用 `msg()` 标出。 */
export const STEPS = [
  // 显示时经过 t()
  { id: 'dir', label: msg('数据库目录') }, { id: 'key', label: msg('数据库密钥') },
  { id: 'image', label: msg('图片密钥') }, { id: 'test', label: msg('验证') },
] as const;
type Step = typeof STEPS[number]['id'];

const reason = (problem: unknown, fallback: string) =>
  problem instanceof ApiError && problem.message ? problem.message : fallback;

/** 列表里的一个选项：选中时的样子与页面上其他可选项相同（`as-option` 角色）。 */
function Choice({ on, onClick, children }: { on: boolean; onClick(): void; children: ReactNode }) {
  return <button type="button" className="setup-choice as-option" aria-pressed={on} onClick={onClick}>
    <span className="setup-choice-copy">{children}</span>{on && <Check size={14} weight="bold" aria-hidden="true" />}
  </button>;
}

function Note({ error, children }: { error?: boolean; children: ReactNode }) {
  return <p className={'setup-note' + (error ? ' error' : '')} role={error ? 'alert' : 'status'}>{children}</p>;
}

/** 第 1 步：`db detect` 和 `db wxid`，然后 `config set db_path` 和 `config set wxid`。 */
function DirStep({ profile, onSaved }: { profile: Profile | undefined; onSaved(): void }) {
  const [dirs, setDirs] = useState<string[] | null>(null);
  const [root, setRoot] = useState(profile?.dbPath ?? '');
  const [typed, setTyped] = useState('');
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [wxid, setWxid] = useState(profile?.wxid ?? '');
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    detectDirs(controller.signal).then(found => {
      setDirs(found);
      setRoot(old => old || (found.length === 1 ? found[0] : ''));
    }, problem => { if (!controller.signal.aborted) { setDirs([]); setNote({ text: reason(problem, t('查找微信数据目录失败。')), error: true }); } });
    return () => controller.abort();
  }, []);

  useEffect(() => {
    setAccounts(null);
    if (!root) return;
    const controller = new AbortController();
    findAccounts(root, controller.signal).then(found => {
      setAccounts(found);
      setWxid(old => (found.some(a => a.wxid === old) ? old : found.length === 1 ? found[0].wxid : ''));
      setNote(null);
    }, problem => {
      if (controller.signal.aborted) return;
      setAccounts([]);
      setNote({ text: reason(problem, t('这个文件夹里没有找到微信账号。')) + ' ' + t('换一个文件夹试试，它应当是微信的数据目录（如 xwechat_files）。'), error: true });
    });
    return () => controller.abort();
  }, [root]);

  const useTyped = (event: FormEvent) => { event.preventDefault(); if (typed.trim()) setRoot(typed.trim()); };
  const save = async () => {
    setBusy(true);
    try {
      await setConfig('db_path', root);
      await setConfig('wxid', wxid);
      onSaved();
    } catch (problem) {
      setNote({ text: reason(problem, t('保存失败，请重试。')), error: true });
    } finally {
      setBusy(false);
    }
  };
  const shownDirs = dirs ? [...new Set([...dirs, ...(root ? [root] : [])])] : [];

  return <>
    <p className="setup-lead">{t('选择微信的数据目录和其中的账号。下面列出的是在运行 weflow serve 的电脑上找到的目录。')}</p>
    {dirs === null
      ? <p className="setup-note" aria-busy="true"><CircleNotch size={14} className="spin" /> {t('正在查找微信数据目录…')}</p>
      : <div className="setup-choices" role="group" aria-label={t('微信数据目录')}>
        {shownDirs.map(dir => <Choice key={dir} on={root === dir} onClick={() => setRoot(dir)}><span className="setup-path">{dir}</span></Choice>)}
        {!shownDirs.length && <p className="setup-note">{t('没有在常用位置找到微信数据目录，请在下面填写。')}</p>}
      </div>}
    <form className="token-form" onSubmit={useTyped}>
      <label className="token-input"><FolderOpen size={16} aria-hidden="true" />
        <input type="text" spellCheck={false} aria-label={t('其他文件夹')} placeholder={t('其他文件夹的完整路径')} value={typed} onChange={event => setTyped(event.target.value)} />
      </label>
      <button type="submit" className="secondary-button" disabled={!typed.trim()}>{t('查找账号')}</button>
    </form>
    {root && accounts === null && <p className="setup-note" aria-busy="true"><CircleNotch size={14} className="spin" /> {t('正在读取账号…')}</p>}
    {accounts && accounts.length > 0 && <div className="setup-choices" role="group" aria-label={t('账号')}>
      {accounts.map(a => <Choice key={a.wxid + a.path} on={wxid === a.wxid} onClick={() => setWxid(a.wxid)}><strong>{a.wxid}</strong><span className="setup-path">{a.path}</span></Choice>)}
    </div>}
    {note && <Note error={note.error}>{note.text}</Note>}
    <div className="setup-actions">
      <button type="button" className="primary-button" disabled={!root || !wxid || busy} onClick={save}>{busy ? t('正在保存…') : t('保存并继续')}</button>
    </div>
  </>;
}

interface KeyPhase { phase?: string; wasRunning?: boolean }

/**
 * `key db` 作业的 `key_phase` 事件：用户现在要在微信里做什么。离开的页面不保持事件流（#799，见 presence.ts）；
 * 回来后，作业重新发送它保留的事件，最新的阶段在最后。
 */
function useKeyPhase(id: string | null): KeyPhase | null {
  const [phase, setPhase] = useState<KeyPhase | null>(null);
  const here = useSyncExternalStore(onPresence, present);
  useEffect(() => { setPhase(null); }, [id]);
  useEffect(() => {
    // 示例的作业（#896）不发事件：完成之前一直显示「正在准备…」
    if (!id || !here || typeof EventSource === 'undefined' || sampling()) return;
    const source = new EventSource(jobEventsUrl(id));
    source.addEventListener('key_phase', event => { try { setPhase(JSON.parse((event as MessageEvent).data) as KeyPhase); } catch { /* 不是 JSON */ } });
    source.addEventListener('result', () => source.close());
    source.onerror = () => source.close();
    return () => source.close();
  }, [id, here]);
  return phase;
}

function phaseText(phase: KeyPhase | null): string {
  switch (phase?.phase) {
    case 'quit_wechat': return t('检测到微信正在运行。请先完全退出微信：托盘图标 → 右键 → 退出微信。');
    case 'open_wechat': return phase.wasRunning ? t('微信已退出，请重新打开微信。') : t('没有检测到微信，请打开微信。');
    case 'login': return t('请在微信的登录窗口点击「进入微信」。');
    default: return t('正在准备…');
  }
}

/**
 * `key db` 在服务端的平台上怎样取得密钥、要什么权限（Wiki「密钥获取」）。微信只在打开数据库时（登录时）用到数据库密钥，
 * 所以都要在登录窗口点「进入微信」：Windows 和 Linux 等用户退出并重新打开微信，macOS 直接挂钩停在登录窗口的微信。
 * 还不知道平台时只说共同的部分。
 */
function keyLead(platform: Health['platform'] | undefined): string {
  if (platform === 'macos') return t('先让微信停在登录窗口：获取时直接挂钩正在运行的微信，准备好之后会请你点击「进入微信」，最多等待 180 秒。weflow serve 需要用 sudo 运行，Intel 芯片的 Mac 还要关闭系统完整性保护（SIP）。');
  const restart = t('获取时会请你退出并重新打开微信，再在登录窗口点击「进入微信」，最多等待 180 秒。');
  if (platform === 'windows') return restart + ' ' + t('weflow serve 需要以管理员身份运行。');
  if (platform === 'linux') return restart + ' ' + t('weflow serve 需要以 root 运行，或者系统允许 ptrace（/proc/sys/kernel/yama/ptrace_scope 为 0）。');
  return restart;
}

/**
 * 第 2 步：作为作业运行 `key db --save`，或者手动填写密钥并用 `config set decrypt_key` 保存。
 * 作业从共用的作业列表里查找，因为它运行期间可能离开这一步、关掉配置向导（#1138）；
 * 作业保存了密钥后，由 `useProfiles` 重新读取档案。
 */
function KeyStep({ profile, platform, jobs, onSaved, onNext }: {
  profile: Profile | undefined; platform: Health['platform'] | undefined; jobs: JobsState; onSaved(): void; onNext(): void;
}) {
  const [typed, setTyped] = useState('');
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const [starting, setStarting] = useState(false);
  // 另一个标签页又排了一个时，用先运行的那个（列表里最新的在前，所以取最后一个）
  const job = jobs.jobs.filter(j => savedKey(j) === 'db' && !isFinished(j.status)).at(-1);
  const running = Boolean(job);
  const phase = useKeyPhase(job?.id ?? null);
  // 看到在运行的作业，记下它，结束后说明结果
  const [watched, setWatched] = useState<string | null>(null);
  useEffect(() => { if (job) setWatched(job.id); }, [job?.id]);
  const ended = findJob(jobs, watched);

  useEffect(() => {
    if (!ended || !isFinished(ended.status)) return;
    if (ended.status === 'succeeded') setNote({ text: t('已获取数据库密钥，保存在服务端的当前档案里。') });
    else if (ended.status === 'failed') setNote({ text: (ended.result?.error?.message || t('获取密钥失败。')) + ' ' + t('可以重试，或者手动填写密钥。'), error: true });
    else setNote({ text: t('已取消。') });
    setWatched(id => (id === ended.id ? null : id));
  }, [ended?.status]);

  const start = async () => {
    setNote(null);
    setStarting(true);
    try { setWatched((await runJob(t('获取数据库密钥'), 'POST', 'key/db', { save: true }, false)).id); }
    catch (problem) { setNote({ text: reason(problem, t('没有开始，请重试。')), error: true }); }
    finally { setStarting(false); }
  };
  const cancel = () => { if (job) removeJob(job.id).catch(() => setNote({ text: t('取消失败，请重试。'), error: true })); };
  const saveTyped = async (event: FormEvent) => {
    event.preventDefault();
    try {
      await setConfig('decrypt_key', typed.trim());
      setTyped('');
      setNote({ text: t('已保存数据库密钥。') });
      onSaved();
    } catch (problem) {
      setNote({ text: reason(problem, t('保存失败，请重试。')), error: true });
    }
  };

  return <>
    <p className="setup-lead">{keyLead(platform)}</p>
    <p className="setup-state"><span className={'status-dot' + (profile?.decryptKey ? ' done' : '')} />{profile?.decryptKey ? t('当前档案已有数据库密钥。') : t('当前档案还没有数据库密钥。')}</p>
    {running
      ? <div className="setup-running" aria-live="polite">
        <p><CircleNotch size={14} className="spin" /> {job!.status === 'queued' ? t('排队中：前面的任务完成后开始。') : phaseText(phase)}</p>
        <button type="button" className="secondary-button" onClick={cancel}>{t('取消')}</button>
      </div>
      : <div className="setup-actions start">
        <button type="button" className="primary-button" disabled={starting} onClick={start}><Key size={16} />{profile?.decryptKey ? t('重新获取') : t('获取数据库密钥')}</button>
      </div>}
    {note && <Note error={note.error}>{note.text}</Note>}
    <details className="setup-manual">
      <summary>{t('手动填写密钥')}</summary>
      <form className="token-form" onSubmit={saveTyped}>
        <label className="token-input"><Key size={16} aria-hidden="true" />
          <input type="password" autoComplete="off" spellCheck={false} aria-label={t('数据库密钥')} placeholder={t('64 位十六进制')} value={typed} onChange={event => setTyped(event.target.value)} />
        </label>
        <button type="submit" className="secondary-button" disabled={!isDatabaseKey(typed)}>{t('保存')}</button>
      </form>
    </details>
    <div className="setup-actions">
      <button type="button" className="primary-button" disabled={!profile?.decryptKey || running} onClick={onNext}>{t('下一步')}</button>
    </div>
  </>;
}

/** `key image --save`（Windows、Linux 和 macOS）：从微信的缓存取得图片密钥，并用账号的图片验证。 */
async function fromCache(): Promise<{ text: string; error?: boolean }> {
  const saved = await saveImageKeys();
  return { text: saved.verified === false ? t('已获取图片密钥（只验证了 AES，XOR 尚未验证）。') : t('已获取图片密钥，并用本机的图片验证过。') };
}

/** 第 3 步：从微信的缓存取得图片密钥（`fromCache`）；在其他系统上只能跳过这一步。 */
function ImageStep({ profile, platform, onSaved, onNext }: {
  profile: Profile | undefined; platform: Health['platform']; onSaved(): void; onNext(): void;
}) {
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ text: string; error?: boolean } | null>(null);
  const fetchKeys = async () => {
    setBusy(true); setNote(null);
    try {
      setNote(await fromCache());
      onSaved();
    } catch (problem) {
      setNote({ text: reason(problem, t('获取图片密钥失败。')) + ' ' + t('先在微信里打开几张图片，再重试。'), error: true });
    } finally {
      setBusy(false);
    }
  };
  const supported = platform === 'windows' || platform === 'linux' || platform === 'macos';
  return <>
    <p className="setup-lead">{t('图片密钥用来解密聊天里的图片。没有它也能浏览文字记录，图片会显示为无法解密。')}</p>    <p className="setup-state"><span className={'status-dot' + (profile?.imageKeys ? ' done' : '')} />{profile?.imageKeys ? t('当前档案已有图片密钥。') : t('当前档案还没有图片密钥。')}</p>
    {platform === undefined
      ? <p className="setup-note" aria-busy="true"><CircleNotch size={14} className="spin" /> {t('正在检查…')}</p>
      : supported
        ? <div className="setup-actions start"><button type="button" className="primary-button" disabled={busy} onClick={fetchKeys}><Key size={16} />{busy ? t('正在获取…') : profile?.imageKeys ? t('重新获取') : t('获取图片密钥')}</button></div>
        : <p className="setup-note">{t('这个平台不能获取图片密钥，可以跳过这一步。')}</p>}
    {note && <Note error={note.error}>{note.text}</Note>}
    <div className="setup-actions">
      <button type="button" className={profile?.imageKeys ? 'primary-button' : 'secondary-button'} disabled={busy} onClick={onNext}>{profile?.imageKeys ? t('下一步') : t('跳过')}</button>
    </div>
  </>;
}

/** 用网页自己的话说明 `db test` 失败的原因，以及能改正它的那一步。 */
function testFailure(problem: unknown): { text: string; back: Step } {
  const message = reason(problem, t('打不开数据库。'));
  if (problem instanceof ApiError && problem.code === 'config_error') {
    if (/db_path|wxid/.test(message)) return { text: t('还没有设置数据库目录。'), back: 'dir' };
    if (/decrypt_key/.test(message)) return { text: t('还没有数据库密钥。'), back: 'key' };
    return { text: message, back: 'dir' };
  }
  return { text: message + ' ' + t('密钥可能与这个账号不符：重新获取数据库密钥，或者换一个账号。'), back: 'key' };
}

/** 第 4 步：`db test`。 */
function TestStep({ onDone, onBack }: { onDone(): void; onBack(step: Step): void }) {
  const [result, setResult] = useState<{ ok: boolean; text: string; back?: Step } | null>(null);
  const [round, setRound] = useState(0);
  useEffect(() => {
    setResult(null);
    const controller = new AbortController();
    testDatabase(controller.signal).then(() => setResult({ ok: true, text: t('可以打开数据库，配置完成。') }), problem => {
      if (!controller.signal.aborted) setResult({ ok: false, ...testFailure(problem) });
    });
    return () => controller.abort();
  }, [round]);
  return <>
    <p className="setup-lead">{t('用当前档案的目录和密钥打开数据库。')}</p>
    {result === null
      ? <p className="setup-note" aria-busy="true"><CircleNotch size={14} className="spin" /> {t('正在打开数据库…')}</p>
      : <Note error={!result.ok}>{result.text}</Note>}
    <div className="setup-actions">
      {result?.ok
        ? <button type="button" className="primary-button" onClick={onDone}>{t('开始使用')}</button>
        : result && <><button type="button" className="secondary-button" onClick={() => onBack(result.back ?? 'key')}>{t('回到{label}', { label: t(STEPS.find(s => s.id === result.back)?.label ?? '') })}</button>
          <button type="button" className="primary-button" onClick={() => setRound(n => n + 1)}><ArrowClockwise size={16} />{t('重试')}</button></>}
    </div>
  </>;
}

/** 当前档案的配置向导，一次一步。 */
export function SetupWizard({ profile, jobs, platform, onChanged, onDone, onClose }: {
  /** `config profiles` 最近一次读到的当前档案；读取期间为 undefined。 */
  profile: Profile | undefined;
  jobs: JobsState;
  /** 服务端所在的系统，取自 `/health`；检查期间为 undefined。 */
  platform?: Health['platform'];
  /** 保存了一项设置：重新读取档案。 */
  onChanged(): void;
  onDone(): void;
  onClose(): void;
}) {
  const [step, setStep] = useState<Step>(profile?.dbPath && profile.wxid ? (profile.decryptKey ? 'image' : 'key') : 'dir');
  const index = STEPS.findIndex(s => s.id === step);
  const next = () => setStep(STEPS[Math.min(index + 1, STEPS.length - 1)].id);
  // 档案里有某一步设置的内容时，这一步就打勾，不论用户在哪一步
  const done: Record<Step, boolean> = {
    dir: Boolean(profile?.dbPath && profile.wxid), key: Boolean(profile?.decryptKey), image: Boolean(profile?.imageKeys), test: false,
  };
  return <div className="setup-content">
    <header><h2>{t('账号配置')}{profile ? <small>{t('档案 {name}', { name: profile.name })}</small> : null}</h2>
      <button type="button" className="icon-button" aria-label={t('关闭配置向导')} onClick={onClose}><X size={18} /></button></header>
    <ol className="setup-steps">
      {STEPS.map((s, i) => <li key={s.id}>
        <button type="button" className={'setup-step as-row' + (done[s.id] ? ' passed' : '')} aria-current={s.id === step ? 'step' : undefined} onClick={() => setStep(s.id)}>
          <span className="setup-step-number">{done[s.id] ? <Check size={12} weight="bold" aria-label={t('已完成')} /> : i + 1}</span><SteadyLabel text={t(s.label)} />
        </button>
      </li>)}
    </ol>
    <div className="setup-body" key={step}>
      {step === 'dir' && <DirStep profile={profile} onSaved={() => { onChanged(); next(); }} />}
      {step === 'key' && <KeyStep profile={profile} platform={platform} jobs={jobs} onSaved={onChanged} onNext={next} />}
      {step === 'image' && <ImageStep profile={profile} platform={platform} onSaved={onChanged} onNext={next} />}
      {step === 'test' && <TestStep onDone={onDone} onBack={setStep} />}
    </div>
  </div>;
}
