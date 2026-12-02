// 设置页（#214、#776）：按内容保存在哪里分组的分区列表，旁边是打开的分区（手机上一次只显示一个）。
// 每个分区由几组设置行组成：连接和 token、账号、这个浏览器保存的设置、服务端的启动选项、AI 模型、缓存、
// 网页版本、命令行自带的工具和命令控制台（#217），以及未识别内容的报告（#1533）。
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode, RefObject } from 'react';
import { ArrowClockwise } from '@phosphor-icons/react';
import { WEB } from '../api/backend';
import { backendLabel } from '../shell/Connection';
import type { Page, Shell } from '../shell/page';
import { BrowserPanel } from '../shell/panels';
import type { Preferences } from '../shell/preferences';
import { SKINS, useSkin } from '../skin';
import { useTheme } from '../theme';
import { Accounts, AccountsSkeleton, profileState } from './Accounts';
import { AdvancedTools } from './AdvancedTools';
import { AppearanceSettings, THEMES } from './AppearanceSettings';
import { CommandConsole } from './CommandConsole';
import { ConnectionSettings } from './ConnectionSettings';
import { AiSetting } from './AiSettings';
import { NeedsServer, SettingRow, SettingsGroup, SettingsSection } from './layout';
import { CacheSetting } from './MoreSettings';
import { ServeOptions } from './ServeOptions';
import { SECTIONS, SettingsNav, sectionLabel, type SectionId } from './SettingsNav';
import { UnrecognizedReport } from './UnrecognizedReport';
import { VersionInUse, WebVersions } from './WebVersions';
import type { ProfilesState } from './useProfiles';
import type { UnrecognizedState } from './useUnrecognized';
import { t } from '../i18n';
import './settings.css';

/**
 * 打开设置以来打开过的分区：打开另一个分区时，它们保持原样（填了一半的表单、命令控制台）；
 * 分区第一次打开时读取要显示的内容，离开设置页再重新打开时再读一次。
 */
function Sections({ open, pane, children }: { open: SectionId; pane: RefObject<HTMLDivElement | null>; children(id: SectionId): ReactNode }) {
  const [opened, setOpened] = useState<SectionId[]>([open]);
  useEffect(() => {
    setOpened(old => (old.includes(open) ? old : [...old, open]));
    pane.current?.scrollTo?.({ top: 0, behavior: 'instant' });
  }, [open, pane]);
  return SECTIONS.filter(section => section.id === open || opened.includes(section.id)).map(({ id }) =>
    <div key={id} className="settings-detail" hidden={id !== open}>{children(id)}</div>);
}

/** 设置页。它没有自己的卡片：操作控制台继续显示之前浏览的页面的卡片。 */
export function useSettingsPage(shell: Shell, prefs: Preferences, { profiles: { profiles, failed, reload }, unrecognized, recheck, onSetup }: {
  profiles: ProfilesState; unrecognized: UnrecognizedState; recheck(): void; onSetup(): void;
}): Page & { openSection(id: SectionId): void } {
  // 保存在服务端的设置：由回答的服务端读写，没有服务端时由示例服务端代替（#896）；网页版本和命令控制台需要真的服务端
  const { backend, connected, sample, usable, health: acting, profile, mobileDetail, setMobileDetail } = shell;
  // 放在这里，因为这个页面一直存在：跟随系统的主题会一直跟随
  const [theme, setTheme] = useTheme();
  const [skin, setSkin] = useSkin();
  const [open, setOpen] = useState<SectionId>('connection');
  const pane = useRef<HTMLDivElement>(null);
  const go = useCallback((id: SectionId) => { setOpen(id); setMobileDetail(true); }, [setMobileDetail]);
  const [consolePick, setConsolePick] = useState<string | null>(null);
  const consolePicked = useCallback(() => setConsolePick(null), []);

  const health = 'health' in backend ? backend.health : null;
  const current = profiles?.find(p => p.current);
  // 每项几个字，最多两行
  const summaries: Record<SectionId, string> = {
    connection: [backendLabel(backend), health?.version].filter(Boolean).join(' · '),
    accounts: current ? [current.name, current.complete ? t('已配置') : profileState(current)].join(' · ') : failed ? t('读不到账号配置') : '',
    appearance: [SKINS.length > 1 ? t(skin.label) : '', t(THEMES.find(choice => choice.value === theme)!.label), prefs.realtime ? t('实时消息') : t('不接收实时消息')].filter(Boolean).join(' · '),
    serve: t('地址、端口和并发'),
    ai: profile?.aiKey ? t('已设置 API Key') : t('未设置 API Key'),
    cache: t('各部分的大小和清理'),
    web: t('正在使用 {version}', { version: WEB.version }),
    console: t('CLI 工具和任意命令'),
    unrecognized: !unrecognized.found ? '' : unrecognized.found.items.length ? t('{n} 种', { n: unrecognized.found.items.length }) : t('没有'),
  };
  const offline = <NeedsServer onConnect={() => go('connection')} />;

  const section = (id: SectionId): ReactNode => {
    switch (id) {
      case 'connection':
        // 各页连上 weflow serve 后读取本机记录；连接过再断开时保留已读到的记录（api/records.ts），
        // 从未连接时由示例服务端回答（src/mock/）。断开时「weflow serve」一行的 `backendDetail` 说明这一点，
        // 示例记录在各页标为示例数据
        return <SettingsSection title={sectionLabel(id)}>
          <ConnectionSettings backend={backend} recheck={recheck} />
        </SettingsSection>;
      case 'accounts':
        // 每个配置档案对应一个微信账号；切换档案后各页重新读取这个账号的记录，切换的结果里写明
        return <SettingsSection title={sectionLabel(id)}>
          {!usable ? offline
            : profiles ? <Accounts profiles={profiles} onChanged={reload} onSetup={onSetup} />
              // `config profiles` 失败，或者回答的不是档案列表
              : failed ? <SettingsGroup><SettingRow name={t('读不到账号配置')}>
                <button className="secondary-button" type="button" onClick={reload}><ArrowClockwise size={14} />{t('重试')}</button>
                <button className="secondary-button" type="button" onClick={onSetup}>{t('配置向导')}</button></SettingRow></SettingsGroup>
                : <SettingsGroup title={t('配置档案')}><AccountsSkeleton /></SettingsGroup>}
        </SettingsSection>;
      case 'appearance':
        return <SettingsSection title={sectionLabel(id)} lead={t('只保存在这个浏览器里。')}>
          <AppearanceSettings prefs={prefs} theme={theme} setTheme={setTheme} skin={skin} setSkin={setSkin} />
        </SettingsSection>;
      case 'serve':
        return <SettingsSection title={sectionLabel(id)} lead={t('weflow serve 启动时用的选项，保存在服务端的配置文件里，重启后生效；启动命令里给出的选项优先。')}>
          {usable ? <ServeOptions onAi={() => go('ai')} /> : offline}
        </SettingsSection>;
      case 'ai':
        // 这里的模型接口也用于我的足迹的 AI 总结（`insight footprint-summary`）
        return <SettingsSection title={sectionLabel(id)} lead={t('保存在当前档案里。')}>
          {usable ? <AiSetting profile={profile} engine={acting?.insight} onSaved={reload} onServe={() => go('serve')} /> : offline}
        </SettingsSection>;
      case 'cache':
        return <SettingsSection title={sectionLabel(id)} lead={t('WeFlow 为读得更快而保存的文件。清理不会动微信自己的文件，需要时会重新生成。')}>
          {usable ? <CacheSetting /> : offline}
        </SettingsSection>;
      case 'web':
        // 网页和 weflow 分开发布（#148），这里换网页的版本
        return <SettingsSection title={sectionLabel(id)}>
          {connected && acting ? <WebVersions health={acting} /> : <><VersionInUse />{offline}</>}
        </SettingsSection>;
      case 'console':
        // CLI 独有的工具和按 `/openapi.json` 运行任意命令的控制台，各是一组
        return <SettingsSection title={sectionLabel(id)}>
          {connected ? <>
            <SettingsGroup title={t('CLI 工具')}><AdvancedTools onOpen={setConsolePick} /></SettingsGroup>
            <SettingsGroup title={t('运行命令')}><CommandConsole pick={consolePick} onPicked={consolePicked} /></SettingsGroup>
          </> : offline}
        </SettingsSection>;
      case 'unrecognized':
        return <SettingsSection title={sectionLabel(id)}>
          {usable ? <UnrecognizedReport state={unrecognized} sample={sample} /> : offline}
        </SettingsSection>;
    }
  };

  const view = <BrowserPanel label={t('设置')} className="settings-browser" detail={mobileDetail} onBack={() => setMobileDetail(false)}
    back={t('返回设置')} title={sectionLabel(open)} paneLabel={sectionLabel(open)} pane={pane} detailKey={open}
    list={<SettingsNav open={open} summaries={summaries} marked={unrecognized.prompting ? 'unrecognized' : null} connected={connected} sample={sample} onOpen={go} />}>
    <Sections open={open} pane={pane}>{section}</Sections>
  </BrowserPanel>;
  return { view, openSection: go };
}
